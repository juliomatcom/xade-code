import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import type { ReactNode } from "react";
import { createPortal } from "react-dom";
import { NO_IMAGE_API } from "./images.ts";
import type { ImageApi, ImageState } from "./images.ts";
import { useT } from "./useT.ts";

export const ImageApiCtx = createContext<ImageApi>(NO_IMAGE_API);
/// Called when a loaded picture changes height, so the chat can keep its scroll position.
export const ImageLayoutCtx = createContext<((el: HTMLElement, delta: number) => void) | null>(null);

export function ImageProvider({ api, children }: { api: ImageApi; children: ReactNode }) {
  return <ImageApiCtx.Provider value={api}>{children}</ImageApiCtx.Provider>;
}

function useImageState(id: string, full: boolean): ImageState | undefined {
  const api = useContext(ImageApiCtx);
  return useSyncExternalStore(
    useCallback((cb) => api.subscribe(cb), [api]),
    useCallback(() => api.get(id, full), [api, id, full]),
    () => undefined,
  );
}

function ImageViewer({
  id,
  alt,
  previewUrl,
  onClose,
}: {
  id: string;
  alt: string;
  previewUrl?: string;
  onClose(): void;
}) {
  const t = useT();
  const api = useContext(ImageApiCtx);
  const full = useImageState(id, true);
  const closed = useRef(false);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;

  useEffect(() => {
    api.request(id, true);
  }, [api, id]);

  useEffect(() => {
    const closeByHistory = () => {
      if (window.history.state && (window.history.state as { xadeImage?: boolean }).xadeImage) {
        closed.current = true;
        window.history.back();
      } else {
        closeRef.current();
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        closeByHistory();
      }
    };
    const onPop = () => {
      closed.current = true;
      closeRef.current();
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("popstate", onPop);
    window.history.pushState({ ...(window.history.state ?? {}), xadeImage: true }, "");
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("popstate", onPop);
      if (!closed.current && (window.history.state as { xadeImage?: boolean } | null)?.xadeImage) {
        window.history.back();
      }
    };
  }, []);

  const close = () => {
    if (window.history.state && (window.history.state as { xadeImage?: boolean }).xadeImage) {
      closed.current = true;
      window.history.back();
    } else {
      closeRef.current();
    }
  };

  let body: ReactNode;
  if (full?.status === "ready" && full.url) {
    body = <img className="viewer-img" src={full.url} width={full.width} height={full.height} alt={alt} />;
  } else if (full?.status === "failed") {
    body = <span className="viewer-fail">{alt || t("image_failed")}</span>;
  } else if (previewUrl) {
    body = <img className="viewer-img viewer-preview" src={previewUrl} alt={alt} />;
  } else {
    body = (
      <span className="viewer-loading" role="status" aria-label={t("image_loading")}>
        <span className="spinner small-spinner" aria-hidden="true" />
      </span>
    );
  }
  const stop = (e: { preventDefault(): void; stopPropagation(): void }) => {
    e.preventDefault();
    e.stopPropagation();
  };
  // On the page itself: the chat fades its edges, which would fade the viewer too.
  return createPortal(
    <span
      className="img-viewer"
      role="dialog"
      aria-modal="true"
      aria-label={t("image_viewer")}
      onClick={(e) => {
        stop(e);
        close();
      }}
    >
      {body}
      <button
        type="button"
        className="viewer-close"
        aria-label={t("image_close")}
        title={t("image_close")}
        onClick={(e) => {
          stop(e);
          close();
        }}
      >
        <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
          <path d="M6 6l12 12M18 6L6 18" />
        </svg>
      </button>
    </span>,
    document.body,
  );
}

/// One picture: placeholder while it loads, the alt text on failure; tap opens the full view.
export function RemoteImage({ id, alt }: { id: string; alt: string }) {
  const t = useT();
  const api = useContext(ImageApiCtx);
  const layout = useContext(ImageLayoutCtx);
  const state = useImageState(id, false);
  const holder = useRef<HTMLSpanElement>(null);
  const lastHeight = useRef<number | null>(null);
  const [open, setOpen] = useState(false);

  useEffect(() => {
    if (state !== undefined) return;
    const el = holder.current;
    if (!el) return;
    const ask = () => api.request(id, false);
    if (typeof IntersectionObserver === "undefined") {
      ask();
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          ask();
          observer.disconnect();
        }
      },
      { root: null, rootMargin: "100% 0px 100% 0px" },
    );
    observer.observe(el);
    return () => observer.disconnect();
  }, [api, id, state]);

  useLayoutEffect(() => {
    const el = holder.current;
    if (!el) return;
    const height = el.offsetHeight;
    const prev = lastHeight.current;
    lastHeight.current = height;
    if (prev !== null && height !== prev) layout?.(el, height - prev);
  }, [layout, state?.status, state?.url]);

  return (
    <span className="rimg" ref={holder}>
      {state?.status === "ready" && state.url ? (
        <button
          type="button"
          className="rimg-btn"
          aria-label={t("image_open")}
          onClick={(e) => {
            e.preventDefault();
            e.stopPropagation();
            setOpen(true);
          }}
        >
          <img src={state.url} width={state.width} height={state.height} alt={alt} />
        </button>
      ) : state?.status === "failed" ? (
        <span className="rimg-fail">{alt || t("image_failed")}</span>
      ) : (
        <span className="rimg-loading" role="status" aria-label={t("image_loading")}>
          <span className="spinner small-spinner" aria-hidden="true" />
        </span>
      )}
      {open && (
        <ImageViewer
          id={id}
          alt={alt}
          previewUrl={state?.status === "ready" ? state.url : undefined}
          onClose={() => setOpen(false)}
        />
      )}
    </span>
  );
}

/// A result card's picture: one picture, or a Before/After pair with After shown first.
export function CardPicture({
  afterId,
  beforeId,
  alt,
}: {
  afterId: string;
  beforeId?: string | null;
  alt: string;
}) {
  const t = useT();
  const [side, setSide] = useState<"after" | "before">("after");
  const id = side === "before" && beforeId ? beforeId : afterId;
  return (
    <div className="card-pic">
      <RemoteImage id={id} alt={alt} />
      {beforeId && (
        <span className="pic-switch" role="group" aria-label={t("card_picture_switch")}>
          <button type="button" aria-pressed={side === "before"} onClick={() => setSide("before")}>
            {t("card_before")}
          </button>
          <span className="pic-switch-sep" aria-hidden="true">
            |
          </span>
          <button type="button" aria-pressed={side === "after"} onClick={() => setSide("after")}>
            {t("card_after")}
          </button>
        </span>
      )}
    </div>
  );
}
