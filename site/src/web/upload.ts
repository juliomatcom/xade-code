// Attaching a file from the phone: it is sent to the desktop in pieces, saved there, and comes
// back as a `#path` mention for the message. Pure apart from the link it is given.

import type { ClientMsg, HostMsg } from "./types.ts";

/// Raw bytes per piece; base64 makes each frame a third larger, well under the 4 MiB frame cap.
export const UPLOAD_PIECE = 512 * 1024;
/// Largest file the desktop accepts (it checks too).
export const MAX_UPLOAD = 50 * 1024 * 1024;
/// How long the desktop has to answer once the last piece is sent.
const REPLY_MS = 30_000;

export interface UploadLink {
  send(m: ClientMsg): void;
  /** Resolves once the channel's send buffer has room again; rejects when the channel closed. */
  drain(): Promise<void>;
}

export function toBase64(bytes: Uint8Array): string {
  let s = "";
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(s);
}

/** Pending uploads, settled by the desktop's `uploaded` / `upload_failed` replies. */
export class Uploads {
  private readonly waiting = new Map<string, { resolve(m: string): void; reject(e: Error): void }>();

  /** Feeds a host message; true when it was an upload reply. */
  settle(m: HostMsg): boolean {
    if (m.type !== "uploaded" && m.type !== "upload_failed") return false;
    const w = this.waiting.get(m.upload_id);
    this.waiting.delete(m.upload_id);
    if (w) m.type === "uploaded" ? w.resolve(m.mention) : w.reject(new Error(m.error));
    return true;
  }

  /** Fails every pending upload (the link ended). */
  failAll(reason: string): void {
    for (const w of this.waiting.values()) w.reject(new Error(reason));
    this.waiting.clear();
  }

  /** Sends `bytes` as `name` and resolves with its mention. */
  async upload(link: UploadLink, name: string, bytes: Uint8Array, id: string = crypto.randomUUID()): Promise<string> {
    if (bytes.length > MAX_UPLOAD) throw new Error(`over ${MAX_UPLOAD / (1024 * 1024)} MB`);
    const reply = new Promise<string>((resolve, reject) => this.waiting.set(id, { resolve, reject }));
    // A failure before the last piece is sent must not leave an unhandled rejection behind.
    reply.catch(() => {});
    const total = Math.max(1, Math.ceil(bytes.length / UPLOAD_PIECE));
    try {
      for (let index = 0; index < total; index++) {
        await link.drain();
        if (!this.waiting.has(id)) break; // the desktop refused an earlier piece
        const data = toBase64(bytes.subarray(index * UPLOAD_PIECE, (index + 1) * UPLOAD_PIECE));
        link.send({ type: "upload", upload_id: id, name, index, total, data });
      }
    } catch (e) {
      this.waiting.delete(id);
      throw e;
    }
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timeout = new Promise<never>((_, reject) => {
      timer = setTimeout(() => {
        this.waiting.delete(id);
        reject(new Error("no answer from the computer"));
      }, REPLY_MS);
    });
    try {
      return await Promise.race([reply, timeout]);
    } finally {
      clearTimeout(timer);
    }
  }
}
