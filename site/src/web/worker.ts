// The phone's half of the blind relay: the answer is sealed with a key only this page and the
// desktop can derive from the pairing (or reconnect) token, then posted to the worker named in the
// offer. On a reconnect the desktop answers the same way with its current public addresses, on a
// second channel derived from the same token. The byte layout matches the Rust crate's remote channel code; the worker only sees ciphertext.

import type { Candidate } from "./codec.ts";
import { b64urlDecode, b64urlEncode } from "./codec.ts";

const SALT = new TextEncoder().encode("xade-mailbox-v1");
const NONCE_LEN = 12;
/// AAD suffix for the phone-to-desktop direction.
const TO_DESKTOP = 0x01;
/// AAD suffix for the desktop-to-phone direction.
const TO_PHONE = 0x02;
const POST_TIMEOUT_MS = 8_000;
/// Waits before posting again when a post failed: the network may still be switching.
const POST_RETRY_MS = [1_000, 3_000];
/// A desktop address older or newer than this is dropped (clock skew allowance included).
const MAX_AGE_MS = 5 * 60_000;
const SOCKET_RETRY_MS = 2_000;

const enc = new TextEncoder();
const hex = (b: Uint8Array): string => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");

/** The channel ids (public; `replyId` carries the desktop's replies) and the AES-256-GCM key (secret), all derived from `token`. */
export async function workerChannel(token: Uint8Array): Promise<{ id: string; replyId: string; key: CryptoKey }> {
  const ikm = await crypto.subtle.importKey("raw", token as Uint8Array<ArrayBuffer>, "HKDF", false, ["deriveBits"]);
  const derive = (info: string) =>
    crypto.subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt: SALT, info: enc.encode(info) }, ikm, 256);
  const id = hex(new Uint8Array(await derive("channel")));
  const replyId = hex(new Uint8Array(await derive("reply")));
  const raw = await derive("key");
  const key = await crypto.subtle.importKey("raw", raw, "AES-GCM", false, ["encrypt", "decrypt"]);
  return { id, replyId, key };
}

/** The wire body: base64url of nonce || AES-GCM(u64 BE `tsMs` || answer) with its tag. */
export async function sealAnswer(
  token: Uint8Array,
  answer: Uint8Array,
  tsMs: number,
  nonce: Uint8Array = crypto.getRandomValues(new Uint8Array(NONCE_LEN)),
): Promise<string> {
  const { id, key } = await workerChannel(token);
  const plain = new Uint8Array(8 + answer.length);
  new DataView(plain.buffer).setBigUint64(0, BigInt(tsMs), false);
  plain.set(answer, 8);
  const aad = new Uint8Array([...enc.encode(id), TO_DESKTOP]);
  const ct = new Uint8Array(
    await crypto.subtle.encrypt({ name: "AES-GCM", iv: nonce as Uint8Array<ArrayBuffer>, additionalData: aad }, key, plain),
  );
  const sealed = new Uint8Array(nonce.length + ct.length);
  sealed.set(nonce, 0);
  sealed.set(ct, nonce.length);
  return b64urlEncode(sealed);
}

/** The 16 token bytes of a reconnect token saved as 32 hex chars, or null when it is not one. */
export function tokenFromHex(text: string): Uint8Array | null {
  if (!/^[0-9a-f]{32}$/i.test(text)) return null;
  return Uint8Array.from(text.match(/../g) ?? [], (h) => parseInt(h, 16));
}

/** Posts the sealed answer to the worker at `base`; true only when it accepted it (202). Never throws. */
export async function postAnswer(base: string, token: Uint8Array, answer: Uint8Array): Promise<boolean> {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), POST_TIMEOUT_MS);
  try {
    const { id } = await workerChannel(token);
    const body = await sealAnswer(token, answer, Date.now());
    // text/plain keeps this a CORS "simple request": no preflight.
    const res = await fetch(`${base.replace(/\/+$/, "")}/m/${id}`, {
      method: "POST",
      headers: { "Content-Type": "text/plain" },
      body,
      keepalive: true,
      signal: ctl.signal,
    });
    return res.status === 202;
  } catch {
    return false;
  } finally {
    clearTimeout(timer);
  }
}

/** `postAnswer`, tried again after a failure until `stopped()`: right after a network switch the first post often fails. */
export async function postAnswerRetrying(
  base: string,
  token: Uint8Array,
  answer: Uint8Array,
  stopped: () => boolean,
): Promise<boolean> {
  for (const wait of [0, ...POST_RETRY_MS]) {
    if (wait > 0) await new Promise((r) => setTimeout(r, wait));
    if (stopped()) return false;
    if (await postAnswer(base, token, answer)) return true;
  }
  return false;
}

/** The desktop's current public addresses in a reply body, or null when it is not one, is stale or was tampered with. */
export async function openHostAddrs(token: Uint8Array, body: string, nowMs: number): Promise<Candidate[] | null> {
  try {
    const { replyId, key } = await workerChannel(token);
    const sealed = b64urlDecode(body);
    const plain = new Uint8Array(
      await crypto.subtle.decrypt(
        {
          name: "AES-GCM",
          iv: sealed.slice(0, NONCE_LEN),
          additionalData: new Uint8Array([...enc.encode(replyId), TO_PHONE]),
        },
        key,
        sealed.slice(NONCE_LEN),
      ),
    );
    const view = new DataView(plain.buffer);
    if (Math.abs(Number(view.getBigUint64(0, false)) - nowMs) > MAX_AGE_MS) return null;
    const count = view.getUint8(8);
    if (plain.length !== 9 + count * 6) return null;
    return Array.from({ length: count }, (_, i) => {
      const at = 9 + i * 6;
      return { ip: plain.slice(at, at + 4).join("."), port: view.getUint16(at + 4, false) };
    });
  } catch {
    return null;
  }
}

/**
 * Hears the desktop's current public addresses until the returned function is called. The worker
 * holds a reply that came first, so opening this late loses nothing.
 */
export function hearHostAddrs(base: string, token: Uint8Array, onAddrs: (addrs: Candidate[]) => void): () => void {
  let stopped = false;
  let ws: WebSocket | null = null;
  let retry: ReturnType<typeof setTimeout> | undefined;
  const open = (url: string) => {
    if (stopped) return;
    ws = new WebSocket(url);
    ws.onmessage = (ev: MessageEvent) => {
      if (typeof ev.data !== "string") return;
      void openHostAddrs(token, ev.data, Date.now()).then((addrs) => {
        if (addrs && !stopped) onAddrs(addrs);
      });
    };
    ws.onclose = () => {
      if (!stopped) retry = setTimeout(() => open(url), SOCKET_RETRY_MS);
    };
  };
  workerChannel(token)
    .then(({ replyId }) => open(`${base.replace(/\/+$/, "").replace(/^http/, "ws")}/m/${replyId}`))
    .catch((e: unknown) => console.warn("remote: cannot hear the desktop's address:", e));
  return () => {
    stopped = true;
    clearTimeout(retry);
    ws?.close();
  };
}
