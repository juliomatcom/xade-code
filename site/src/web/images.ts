// Pictures the phone loads from the desktop by opaque id. The page never fetches a URL itself:
// it asks for at most two loads at once when a picture comes within one screen, keeps the
// newest 40 blob URLs and revokes the rest.

import type { ClientMsg, HostMsg } from "./types.ts";

export const XADE_IMAGE_PREFIX = "xade-image:";
export const MAX_IMAGE_LOADS = 2;
export const MAX_IMAGE_URLS = 40;

/** Protocol 6 is the first desktop that answers image ids with `load_image`. */
export const canLoadImages = (protocol: number): boolean => protocol >= 6;

/** Only short opaque ids cross the wire; a path or URL is never sent as an image id. */
export function isOpaqueImageId(id: string): boolean {
  return /^[A-Za-z0-9_-]+$/.test(id);
}

/** The image id of an `xade-image:` URL, or null for anything else (remote URLs never load). */
export function xadeImageId(src: string | null | undefined): string | null {
  if (typeof src !== "string" || !src.startsWith(XADE_IMAGE_PREFIX)) return null;
  const id = src.slice(XADE_IMAGE_PREFIX.length);
  return isOpaqueImageId(id) ? id : null;
}

export type ImageStatus = "queued" | "loading" | "ready" | "failed";

export interface ImageState {
  id: string;
  full: boolean;
  status: ImageStatus;
  url?: string;
  width?: number;
  height?: number;
}

export interface ImageApi {
  get(id: string, full?: boolean): ImageState | undefined;
  request(id: string, full?: boolean): void;
  subscribe(listener: () => void): () => void;
}

export const NO_IMAGE_API: ImageApi = {
  get: () => undefined,
  request: () => {},
  subscribe: () => () => {},
};

const imageKey = (id: string, full: boolean): string => `${full ? "full" : "preview"}:${id}`;

export function base64Bytes(data: string): Uint8Array {
  const raw = atob(data);
  const out = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
  return out;
}

export interface ImageLoaderOptions {
  createObjectURL?: (blob: Blob) => string;
  revokeObjectURL?: (url: string) => void;
  canLoad?: () => boolean;
}

export class ImageLoader implements ImageApi {
  private readonly entries = new Map<string, ImageState>();
  private queue: { key: string; id: string; full: boolean }[] = [];
  private readonly active = new Set<string>();
  private lru: string[] = [];
  private readonly listeners = new Set<() => void>();
  private readonly send: (m: ClientMsg) => void;
  private readonly createUrl: (blob: Blob) => string;
  private readonly revokeUrl: (url: string) => void;
  private readonly canLoad: () => boolean;

  constructor(send: (m: ClientMsg) => void, opts: ImageLoaderOptions = {}) {
    this.send = send;
    this.createUrl = opts.createObjectURL ?? ((blob) => URL.createObjectURL(blob));
    this.revokeUrl = opts.revokeObjectURL ?? ((url) => URL.revokeObjectURL(url));
    this.canLoad = opts.canLoad ?? (() => true);
  }

  get(id: string, full = false): ImageState | undefined {
    return this.entries.get(imageKey(id, full));
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  private emit(): void {
    for (const listener of this.listeners) listener();
  }

  request(id: string, full = false): void {
    const key = imageKey(id, full);
    const existing = this.entries.get(key);
    if (existing) return; // ready, loading, queued or failed: never spin on a failure
    if (!isOpaqueImageId(id) || !this.canLoad()) {
      // Never send a path or URL, and never send an older desktop a message it does not know.
      this.entries.set(key, { id, full, status: "failed" });
      this.emit();
      return;
    }
    this.entries.set(key, { id, full, status: "queued" });
    this.queue.push({ key, id, full });
    this.pump();
    this.emit();
  }

  private pump(): void {
    while (this.active.size < MAX_IMAGE_LOADS && this.queue.length > 0) {
      const item = this.queue.shift();
      if (!item) return;
      const entry = this.entries.get(item.key);
      if (!entry || entry.status !== "queued") continue;
      this.entries.set(item.key, { ...entry, status: "loading" });
      this.active.add(item.key);
      this.send({ type: "load_image", image_id: item.id, full: item.full });
    }
  }

  /** Feeds a host message; true when it was an image reply. */
  settle(m: HostMsg): boolean {
    if (m.type === "image") {
      const key = imageKey(m.image_id, m.full);
      this.active.delete(key);
      const prior = this.entries.get(key);
      if (!prior || prior.status !== "loading") {
        // An answer to a cleared or never-asked request: do not keep a blob URL alive.
        this.pump();
        return true;
      }
      const bytes = base64Bytes(m.data);
      const blob = new Blob([bytes as unknown as BlobPart], { type: m.mime });
      const url = this.createUrl(blob);
      this.entries.set(key, {
        id: m.image_id,
        full: m.full,
        status: "ready",
        url,
        width: m.width,
        height: m.height,
      });
      this.noteUrl(key);
      this.pump();
      this.emit();
      return true;
    }
    if (m.type === "image_failed") {
      const key = imageKey(m.image_id, m.full);
      this.active.delete(key);
      const entry = this.entries.get(key);
      if (entry && (entry.status === "queued" || entry.status === "loading")) {
        this.entries.set(key, { ...entry, status: "failed" });
        this.queue = this.queue.filter((item) => item.key !== key);
        this.emit();
      }
      this.pump();
      return true;
    }
    return false;
  }

  private noteUrl(key: string): void {
    this.lru = this.lru.filter((k) => k !== key);
    this.lru.push(key);
    while (this.lru.length > MAX_IMAGE_URLS) {
      const old = this.lru.shift();
      if (!old) break;
      const entry = this.entries.get(old);
      if (entry?.url) this.revokeUrl(entry.url);
      this.entries.delete(old);
    }
  }

  /** Marks anything still loading failed (a lost link); ready blobs stay until cleared. */
  failAll(): void {
    let changed = false;
    for (const [key, entry] of [...this.entries]) {
      if (entry.status !== "queued" && entry.status !== "loading") continue;
      this.entries.set(key, { ...entry, status: "failed" });
      changed = true;
    }
    this.queue = [];
    this.active.clear();
    if (changed) this.emit();
  }

  /** Forgets every picture and blob URL (a new link or subscription). */
  clear(): void {
    for (const entry of this.entries.values()) {
      if (entry.url) this.revokeUrl(entry.url);
    }
    this.entries.clear();
    this.queue = [];
    this.active.clear();
    this.lru = [];
    this.emit();
  }
}
