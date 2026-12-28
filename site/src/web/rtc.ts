// The browser end of the pairing: answers the desktop's offer over a negotiated DataChannel and
// speaks the chunked JSON protocol on it. The only outside call is one STUN lookup of this
// device's public address; no session data goes through any server.

import { formatSas, packAnswerBytes, b64urlEncode, sasCode } from "./codec.ts";
import type { Candidate, Offer } from "./codec.ts";
import { Chunker, Reassembler } from "./chunk.ts";
import { offerToSdp, parseAnswerSdp } from "./sdp.ts";
import type { ClientMsg, HostMsg } from "./types.ts";

const GATHER_CAP_MS = 1500;
/// A reconnect waits this long for the phone's public address: a mobile radio that just took over
/// needs longer, and without that address the desktop has nowhere to dial.
const GATHER_PUBLIC_CAP_MS = 6_000;
const BUFFER_HIGH = 1 << 20;
/// How long the desktop has to answer before the pairing is given up.
const OPEN_TIMEOUT_MS = 5 * 60 * 1000;
/// The page pings after this much quiet and the desktop answers at once, so a live link is
/// never silent much longer than this.
export const HEARTBEAT_MS = 3_000;
/// Quiet this long shows "Reconnecting" while the link may still heal on its own.
export const STALE_MS = 5_000;
/// This long without any traffic means the link is dead; a new one is opened.
export const LIVENESS_MS = 10_000;
/// After being hidden at least this long, probe the desktop immediately on resume.
const RESUME_HIDE_MS = 15_000;
/// How long to wait for the desktop's reply to a resume probe before offering Reconnect.
const RESUME_PROBE_MS = 4_000;
/// How long a stalled connection (ICE "failed") gets to come back on its own before a new one
/// is opened. Reusing it keeps the phone's public port, which a new connection would lose.
export const RESUME_GRACE_MS = 12_000;
/// After a resume, how long the link waits for the desktop's data while the connection itself is
/// up. The desktop's SCTP backs off its retransmissions during a pause (up to 60 s), so its first
/// replies can lag well behind the connection coming back; closing early would lose the port.
export const RESUME_MAX_MS = 65_000;

const CERT_DB = "xade_remote";
const CERT_STORE = "certs";
const CERT_KEY = "dtls";
const CERT_MARGIN_MS = 60_000;
/// Request a 1-year cert (the WebRTC spec cap) so pinned reconnects do not silently expire after 30 days.
const CERT_LIFETIME_MS = 365 * 24 * 60 * 60 * 1000;

/// IndexedDB can stall right after iOS resumes a tab; never wait on it longer than this.
const CERT_DB_MS = 3_000;

let cachedCert: RTCCertificate | null = null;
let cachedCertPersisted = false;

function openCertDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(CERT_DB, 1);
    req.onupgradeneeded = () => {
      if (!req.result.objectStoreNames.contains(CERT_STORE)) {
        req.result.createObjectStore(CERT_STORE);
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

/** Rejects with "timeout" if `work` takes longer than `ms`. */
function withTimeout<T>(work: Promise<T>, ms: number): Promise<T> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("timeout")), ms);
    work.then(
      (v) => {
        clearTimeout(timer);
        resolve(v);
      },
      (e) => {
        clearTimeout(timer);
        reject(e);
      },
    );
  });
}

/** The stored cert, `null` when there is none, or "unavailable" when IndexedDB failed or stalled. */
async function loadCertFromDb(): Promise<RTCCertificate | null | "unavailable"> {
  if (typeof indexedDB === "undefined") return null;
  try {
    return await withTimeout(readCert(), CERT_DB_MS);
  } catch {
    return "unavailable";
  }
}

async function readCert(): Promise<RTCCertificate | null> {
  const db = await openCertDb();
  try {
    return await new Promise((resolve, reject) => {
      const tx = db.transaction(CERT_STORE, "readonly");
      const req = tx.objectStore(CERT_STORE).get(CERT_KEY);
      req.onsuccess = () => resolve((req.result as RTCCertificate | undefined) ?? null);
      req.onerror = () => reject(req.error);
    });
  } finally {
    db.close();
  }
}

/** Saves `cert` to IndexedDB and reads it back to confirm it will survive a tab kill. */
async function saveCertToDb(cert: RTCCertificate): Promise<boolean> {
  if (typeof indexedDB === "undefined") return false;
  try {
    await withTimeout(writeCert(cert), CERT_DB_MS);
    const readBack = await loadCertFromDb();
    return readBack !== "unavailable" && Boolean(readBack && readBack.expires === cert.expires);
  } catch {
    return false;
  }
}

async function writeCert(cert: RTCCertificate): Promise<void> {
  const db = await openCertDb();
  try {
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction(CERT_STORE, "readwrite");
      tx.objectStore(CERT_STORE).put(cert, CERT_KEY);
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
    });
  } finally {
    db.close();
  }
}

async function generateCert(): Promise<RTCCertificate> {
  try {
    return await RTCPeerConnection.generateCertificate({
      name: "ECDSA",
      namedCurve: "P-256",
      expires: CERT_LIFETIME_MS,
    } as AlgorithmIdentifier);
  } catch {
    // Fallback if a browser rejects an explicit `expires` value.
    return await RTCPeerConnection.generateCertificate({ name: "ECDSA", namedCurve: "P-256" } as EcKeyGenParams);
  }
}

/** Returns a stable DTLS certificate persisted in IndexedDB so reconnects prove the same device. */
async function getPinnedCert(): Promise<{ cert: RTCCertificate | null; persisted: boolean }> {
  const now = Date.now();
  if (cachedCert && cachedCert.expires > now + CERT_MARGIN_MS) {
    return { cert: cachedCert, persisted: cachedCertPersisted };
  }
  const stored = await loadCertFromDb();
  if (stored === "unavailable") {
    // Never mint a new cert here: it would replace the pinned one and the desktop would refuse it.
    throw new Error("certificate store unavailable");
  }
  if (stored && stored.expires > now + CERT_MARGIN_MS) {
    cachedCert = stored;
    cachedCertPersisted = true;
    return { cert: stored, persisted: true };
  }
  if (typeof RTCPeerConnection === "undefined" || typeof RTCPeerConnection.generateCertificate !== "function") {
    return { cert: null, persisted: false };
  }
  try {
    const cert = await generateCert();
    const persisted = await saveCertToDb(cert);
    cachedCert = cert;
    cachedCertPersisted = persisted;
    return { cert, persisted };
  } catch {
    return { cert: null, persisted: false };
  }
}

export interface IceCreds {
  ufrag: string;
  pwd: string;
}

export interface Prepared {
  pc: RTCPeerConnection;
  dc: RTCDataChannel;
  packedAnswer: string;
  /// The same answer as raw bytes, what the worker relay seals.
  answerBytes: Uint8Array;
  /// The 4 digits both screens must show.
  sas: string;
  /// True when the DTLS certificate was persisted to IndexedDB and will survive a tab kill.
  certPersisted: boolean;
  /// True when the next connection from this tab can present the same certificate.
  certReusable: boolean;
  iceUfrag: string;
  icePwd: string;
  /// True when the answer SDP reused saved ICE credentials so the browser is dialing back on its own.
  autoDialing: boolean;
}

let loggedSdpFallback = false;

function replaceIceCreds(sdp: string, creds: IceCreds): string {
  return sdp
    .replace(/^a=ice-ufrag:[^\r\n]*/gm, `a=ice-ufrag:${creds.ufrag}`)
    .replace(/^a=ice-pwd:[^\r\n]*/gm, `a=ice-pwd:${creds.pwd}`);
}

const hasPublicAddress = (pc: RTCPeerConnection): boolean => / typ srflx/.test(pc.localDescription?.sdp ?? "");

/** Resolves when gathering ends or its cap passes; with `needPublic`, the cap stretches until a public address is known. */
export function iceGathered(pc: RTCPeerConnection, needPublic: boolean): Promise<void> {
  return new Promise((resolve) => {
    if (pc.iceGatheringState === "complete") return resolve();
    const done = () => {
      clearTimeout(timer);
      pc.removeEventListener("icegatheringstatechange", onChange);
      pc.removeEventListener("icecandidate", onCandidate);
      resolve();
    };
    const onChange = () => {
      if (pc.iceGatheringState === "complete") done();
    };
    let capped = false;
    const onCandidate = () => {
      if (capped && hasPublicAddress(pc)) done();
    };
    let timer = setTimeout(() => {
      if (!needPublic || hasPublicAddress(pc)) return done();
      capped = true;
      timer = setTimeout(done, GATHER_PUBLIC_CAP_MS - GATHER_CAP_MS);
    }, GATHER_CAP_MS);
    pc.addEventListener("icegatheringstatechange", onChange);
    pc.addEventListener("icecandidate", onCandidate);
  });
}

/** Builds the connection and the answer to hand to the desktop. */
export async function prepare(offer: Offer, tokenOverride?: string, savedCreds?: IceCreds): Promise<Prepared> {
  // A reconnect must present the pinned cert, so a stalled store fails the attempt (it is retried);
  // a fresh pairing goes on with a throwaway cert and simply saves no session.
  const reconnecting = savedCreds !== undefined || tokenOverride !== undefined;
  const { cert, persisted: certPersisted } = await getPinnedCert().catch((e: unknown) => {
    if (reconnecting) throw e;
    return { cert: null, persisted: false };
  });
  const pc = new RTCPeerConnection({
    iceServers: [{ urls: "stun:stun.cloudflare.com:3478" }],
    ...(cert ? { certificates: [cert] } : {}),
  });
  // Negotiated on both sides (the host never announces it), and made before the answer so the
  // SDP carries the application section either way.
  const dc = pc.createDataChannel("xade-v1", { negotiated: true, id: 0 });
  dc.binaryType = "arraybuffer";
  await pc.setRemoteDescription({ type: "offer", sdp: offerToSdp(offer) });
  const rawAnswer = await pc.createAnswer();
  let autoDialing = false;
  if (savedCreds && rawAnswer.sdp) {
    try {
      await pc.setLocalDescription({ type: "answer", sdp: replaceIceCreds(rawAnswer.sdp, savedCreds) });
      autoDialing = true;
    } catch (e) {
      if (!loggedSdpFallback) {
        loggedSdpFallback = true;
        console.warn("remote: browser refused saved ICE credentials; reconnecting through the relay only:", e);
      }
      await pc.setLocalDescription(rawAnswer);
    }
  } else {
    await pc.setLocalDescription(rawAnswer);
  }
  await iceGathered(pc, reconnecting);
  const sdp = pc.localDescription?.sdp;
  if (!sdp) throw new Error("no local description");
  const answer = parseAnswerSdp(sdp);
  const answerBytes = packAnswerBytes(answer);
  const packedAnswer = b64urlEncode(answerBytes);
  const sas = formatSas(await sasCode(offer.fingerprint, answer.fingerprint));
  return {
    pc,
    dc,
    packedAnswer,
    answerBytes,
    sas,
    certPersisted,
    certReusable: cert !== null,
    iceUfrag: answer.ufrag,
    icePwd: answer.pwd,
    autoDialing,
  };
}

/** Has the browser also try the desktop at `addrs`, where it is now rather than where the QR said. */
export function addHostAddrs(pc: RTCPeerConnection, addrs: Candidate[]): void {
  if (pc.signalingState === "closed") return;
  addrs.forEach(({ ip, port }, i) => {
    pc.addIceCandidate({
      candidate: `candidate:${100 + i} 1 udp ${1_694_498_814 - i} ${ip} ${port} typ srflx raddr 0.0.0.0 rport 0`,
      sdpMid: "0",
      sdpMLineIndex: 0,
    }).catch((e: unknown) => console.warn("remote: the desktop's new address was not usable:", e));
  });
}

/**
 * Inspects `pc.getStats()` after a dial-back attempt times out:
 * - `responsesReceived === 0` across all candidate pairs -> `"no_reply"` (keep retrying).
 * - `responsesReceived > 0` and `transport.dtlsState === "failed"` -> `"refused"` (active rejection).
 * - `responsesReceived > 0` and DTLS did not finish yet -> `"slow"` (keep retrying, don't count as no-reply).
 */
export async function inspectReconnectStats(pc: RTCPeerConnection): Promise<"no_reply" | "slow" | "refused"> {
  try {
    const stats = await pc.getStats();
    let responses = 0;
    let dtlsFailed = false;
    stats.forEach((report) => {
      if (report.type === "candidate-pair") {
        const r = (report as { responsesReceived?: number }).responsesReceived;
        if (typeof r === "number") responses += r;
      } else if (report.type === "transport") {
        const dtls = (report as { dtlsState?: string }).dtlsState;
        if (dtls === "failed") dtlsFailed = true;
      }
    });
    if (responses > 0 && dtlsFailed) return "refused";
    if (responses > 0) return "slow";
    return "no_reply";
  } catch {
    return "no_reply";
  }
}

export interface LinkHandlers {
  onOpen(): void;
  onMessage(msg: HostMsg): void;
  onClose(): void;
  /** Called when the desktop explicitly ended sharing (instead of an unexpected drop). */
  onHostDisconnect?(): void;
  /** The link went quiet (or the device went offline), or traffic came back. */
  onStale?(stale: boolean): void;
}

export interface LinkOptions {
  /** Override the initial open timeout, or pass `null` to disable it (used on the Reconnect screen). */
  openTimeoutMs?: number | null;
}

/** The protocol over the open channel: chunk out, reassemble in. */
export class Link {
  private readonly chunker = new Chunker();
  private readonly reasm = new Reassembler();

  /** How far the largest frame still arriving has come, and when its last chunk arrived. */
  incoming(): { received: number; count: number; at: number } | null {
    return this.reasm.progress;
  }
  /// The page was told the link ended (at most once per life of the link).
  private closed = false;
  /// `close()` was called here: the only state that makes `send` refuse by itself.
  private manuallyClosed = false;
  private opened = false;
  private hiddenAt: number | null = null;
  /// Set after a pause: until this time a silent watchdog keeps waiting while the connection is up.
  private resumeUntil: number | null = null;
  private giveUp: ReturnType<typeof setTimeout> | undefined;
  private watchdog: ReturnType<typeof setTimeout> | undefined;
  private heartbeat: ReturnType<typeof setTimeout> | undefined;
  private staleTimer: ReturnType<typeof setTimeout> | undefined;
  private stale = false;
  private readonly p: Prepared;
  private readonly end: () => void;
  private readonly onVisibility: () => void;
  private readonly onOffline: () => void;
  private readonly onOnline: () => void;
  private readonly h: LinkHandlers;

  private setStale(stale: boolean): void {
    if (this.stale === stale) return;
    this.stale = stale;
    this.h.onStale?.(stale);
  }

  private stopTimers(): void {
    clearTimeout(this.watchdog);
    clearTimeout(this.heartbeat);
    clearTimeout(this.staleTimer);
  }

  /** Re-arms the liveness timers: a ping after a short quiet, "Reconnecting" after a longer one,
   * and silence for `ms` while visible ends the link. */
  private alive(ms: number = LIVENESS_MS): void {
    this.stopTimers();
    if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
    this.heartbeat = setTimeout(() => this.send({ type: "ping" }), Math.min(HEARTBEAT_MS, ms));
    this.staleTimer = setTimeout(() => this.setStale(true), Math.min(STALE_MS, ms));
    this.watchdog = setTimeout(() => {
      const waiting = this.resumeUntil !== null && Date.now() < this.resumeUntil;
      if (waiting && this.p.pc.connectionState === "connected") {
        this.alive(Math.min(2_000, (this.resumeUntil ?? 0) - Date.now()));
        return;
      }
      this.end();
      this.close();
    }, ms);
  }

  /** Waiting out a pause: the desktop's replies may lag behind the connection coming back. */
  private resuming(ms: number): void {
    this.resumeUntil = Date.now() + RESUME_MAX_MS;
    this.alive(ms);
  }

  constructor(p: Prepared, h: LinkHandlers, options?: LinkOptions) {
    this.p = p;
    this.h = h;
    // Airplane mode or a lost network shows at once; coming back probes at once instead of
    // waiting out the watchdog, so a dead link is replaced within seconds.
    this.onOffline = () => {
      if (this.opened && !this.closed) this.setStale(true);
    };
    this.onOnline = () => {
      if (!this.opened || this.closed || this.manuallyClosed) return;
      this.send({ type: "ping" });
      this.alive(RESUME_PROBE_MS);
    };
    this.onVisibility = () => {
      if (!this.opened || this.closed || this.manuallyClosed) return;
      if (document.visibilityState === "hidden") {
        this.hiddenAt = Date.now();
        this.stopTimers();
        // Tell the desktop before the browser freezes the tab: it stops sending at once, so
        // nothing unacknowledged backs off its retransmissions and the link is quick to resume.
        this.send({ type: "pause" });
        return;
      }
      const hiddenMs = this.hiddenAt !== null ? Date.now() - this.hiddenAt : 0;
      this.hiddenAt = null;
      // The desktop answers with its hello and the session list on this same connection.
      if (this.p.dc.readyState === "open") this.send({ type: "resume" });
      const state = this.p.pc.connectionState;
      if (this.p.dc.readyState !== "open" || state === "closed") {
        this.end();
        this.close();
        return;
      }
      if (state === "failed" || state === "disconnected") {
        this.setStale(true);
        // Keep the old connection: the desktop is still answering on it, and it holds the
        // phone's public port. Only if it stays silent is a new connection opened.
        this.send({ type: "ping" });
        this.resuming(RESUME_GRACE_MS);
        return;
      }
      if (hiddenMs >= RESUME_HIDE_MS) {
        // After a long hide (e.g. past the desktop's 15 s pause), probe immediately instead of
        // waiting a full 25 s on a dead link. Until it answers, the link is not known to be up.
        this.setStale(true);
        this.send({ type: "ping" });
        this.resuming(RESUME_PROBE_MS);
        return;
      }
      this.alive();
    };
    const end = (hostEnded = false) => {
      this.stopTimers();
      this.unlisten();
      if (this.closed) return;
      this.closed = true;
      if (hostEnded && h.onHostDisconnect) h.onHostDisconnect();
      else h.onClose();
    };
    this.end = () => end(false);
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", this.onVisibility);
    }
    if (typeof window !== "undefined" && typeof window.addEventListener === "function") {
      window.addEventListener("offline", this.onOffline);
      window.addEventListener("online", this.onOnline);
    }
    p.dc.onopen = () => {
      if (this.manuallyClosed) return;
      this.opened = true;
      this.closed = false;
      clearTimeout(this.giveUp);
      this.alive();
      h.onOpen();
    };
    // Until the channel has opened, a failure is not final: pasting the answer by hand can take
    // longer than the browser's ICE checks last, and they resume once the desktop answers.
    p.dc.onclose = () => this.opened && end(false);
    p.dc.onerror = () => this.opened && end(false);
    p.pc.onconnectionstatechange = () => {
      // "disconnected" and "failed" can heal (a Wi-Fi blip, a frozen app waking up) on the same
      // connection and port; only "closed" ends at once. A failed link gets a grace period.
      const state = p.pc.connectionState;
      if (state === "closed") end(false);
      else if (state === "failed" && this.opened) this.resuming(RESUME_GRACE_MS);
      else if (state === "disconnected" && this.opened && !this.closed) {
        // The path dropped (a network switch, airplane mode): ask now and give the reply a few
        // seconds, rather than waiting out the full watchdog on a link that may be gone.
        this.setStale(true);
        this.send({ type: "ping" });
        this.alive(RESUME_PROBE_MS);
      }
    };
    const openTimeoutMs = options?.openTimeoutMs === undefined ? OPEN_TIMEOUT_MS : options.openTimeoutMs;
    if (openTimeoutMs !== null) {
      this.giveUp = setTimeout(() => this.opened || end(false), openTimeoutMs);
    }
    p.dc.onmessage = (ev: MessageEvent) => {
      if (!(ev.data instanceof ArrayBuffer)) return;
      // Any traffic, even half a large frame, shows the link is alive.
      if (this.opened) {
        this.resumeUntil = null;
        this.setStale(false);
        this.alive();
      }
      try {
        const frame = this.reasm.push(new Uint8Array(ev.data));
        if (!frame) return;
        const msg = JSON.parse(new TextDecoder().decode(frame)) as HostMsg;
        if (msg.type === "ping") return;
        if (msg.type === "disconnect") {
          // The desktop ended it on purpose: no waiting for the transport to notice.
          end(true);
          this.close();
          return;
        }
        h.onMessage(msg);
      } catch (e) {
        // A frame that does not parse is skipped, like an unknown field on the desktop.
        console.warn("remote rx error:", e);
      }
    };
    if (p.dc.readyState === "open") queueMicrotask(() => p.dc.onopen?.(new Event("open")));
  }

  /** Resolves once the send buffer is under `BUFFER_HIGH`, so a large upload does not overfill it. */
  async drain(): Promise<void> {
    while (this.p.dc.readyState === "open" && !this.manuallyClosed && this.p.dc.bufferedAmount > BUFFER_HIGH) {
      await new Promise((r) => setTimeout(r, 30));
    }
    if (this.manuallyClosed || this.p.dc.readyState !== "open") throw new Error("the link closed");
  }

  send(msg: ClientMsg): void {
    // The channel itself is the truth: a flag set while it was still connecting must not mute it.
    if (this.manuallyClosed || this.p.dc.readyState !== "open") {
      console.warn("remote: message not sent, the channel is", this.manuallyClosed ? "closed" : this.p.dc.readyState);
      return;
    }
    for (const c of this.chunker.split(new TextEncoder().encode(JSON.stringify(msg)))) {
      this.p.dc.send(c as Uint8Array<ArrayBuffer>);
    }
    // Large sends queue in the browser; the next send waits behind them in order.
    if (this.p.dc.bufferedAmount > BUFFER_HIGH) console.debug("remote: send buffer is large");
  }

  private unlisten(): void {
    if (typeof document !== "undefined") {
      document.removeEventListener("visibilitychange", this.onVisibility);
    }
    if (typeof window !== "undefined" && typeof window.removeEventListener === "function") {
      window.removeEventListener("offline", this.onOffline);
      window.removeEventListener("online", this.onOnline);
    }
  }

  close(): void {
    this.manuallyClosed = true;
    this.closed = true;
    clearTimeout(this.giveUp);
    this.stopTimers();
    this.unlisten();
    this.p.dc.close();
    this.p.pc.close();
  }
}

