// Offers to add the page to the phone's home screen as an app, where the browser lets a page ask
// (Chromium). Not on iPhone: its installed web apps keep their own storage, so one could not see
// the pairing made by scanning the QR code in the browser.

/// The browser's held-back install offer (`beforeinstallprompt`).
export interface InstallOffer extends Event {
  prompt(): Promise<unknown>;
}

const KEY = "xade-remote-install-dismissed";
let offer: InstallOffer | null = null;
const listeners = new Set<() => void>();

function set(next: InstallOffer | null): void {
  offer = next;
  for (const f of listeners) f();
}

function dismissed(): boolean {
  try {
    return localStorage.getItem(KEY) !== null;
  } catch {
    return false; // Storage blocked.
  }
}

export const installOffer = (): InstallOffer | null => offer;

export function onInstallOffer(f: () => void): () => void {
  listeners.add(f);
  return () => listeners.delete(f);
}

/// Listens from the start: the browser may offer before the page has mounted.
export function startInstall(): void {
  window.addEventListener("beforeinstallprompt", (e) => {
    // A computer's browser keeps its own install button.
    if (!matchMedia("(pointer: coarse)").matches) return;
    e.preventDefault();
    if (!dismissed()) set(e as InstallOffer);
  });
  window.addEventListener("appinstalled", () => set(null));
}

/// Shows the browser's install dialog; an offer can be used once.
export function install(): void {
  const current = offer;
  set(null);
  current?.prompt().catch((e) => console.warn("remote: install failed", e));
}

export function dismissInstall(): void {
  set(null);
  try {
    localStorage.setItem(KEY, "1");
  } catch {
    // Storage blocked: asked again after a reload.
  }
}
