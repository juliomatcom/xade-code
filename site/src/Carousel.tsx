import type { TFunction } from "i18next";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { activeLocale, href } from "./i18n";
import Phone from "./Phone";
import RemoteSlide from "./RemoteSlide";

// A video slide shows `src` until it plays: keep that still small, it is the largest paint of the page.
type SlideIcon = "intro" | "themes" | "multi" | "terminals" | "sessions" | "usage" | "anywhere";
// A slide without `src` is drawn in HTML (RemoteSlide). A video with `phone` plays in front of that
// capture of the same session on a phone. A `full` video fills the frame by itself: MP4 only, no captions.
// A slide with `frames` shows each of them in turn.
type Slide = { label: string; src?: string; alt: string; icon: SlideIcon; video?: string; phone?: string; full?: boolean; frames?: string[] };

const THEMES = ["abyss", "sunset", "blood", "circuit", "dark", "light"];

const getSlides = (t: TFunction): Slide[] => [
  { label: t("home.carousel.intro.label"), src: "/intro-poster.webp", icon: "intro", video: "/intro", full: true, alt: t("home.carousel.intro.alt") },
  { label: t("home.carousel.themes.label"), src: `/app-theme-${THEMES[0]}.webp`, icon: "themes", frames: THEMES.map((theme) => `/app-theme-${theme}.webp`), alt: t("home.carousel.themes.alt") },
  { label: t("home.carousel.multi.label"), src: "/app-poster.webp", icon: "multi", video: "/multi-session", phone: "/app-team-phone.webp", alt: t("home.carousel.multi.alt") },
  { label: t("home.carousel.anywhere.label"), icon: "anywhere", alt: t("home.carousel.anywhere.alt") },
  { label: t("home.carousel.terminals.label"), src: "/app-terminals.webp", icon: "terminals", alt: t("home.carousel.terminals.alt") },
  { label: t("home.carousel.usage.label"), src: "/app-usage.webp", icon: "usage", alt: t("home.carousel.usage.alt") },
  { label: t("home.carousel.sessions.label"), src: "/app-home.webp", icon: "sessions", alt: t("home.carousel.sessions.alt") },
];

export function ChartIcon() {
  return (
    <svg className="size-4 shrink-0" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="3" y="12" width="5" height="9" />
      <rect x="9.5" y="3" width="5" height="18" />
      <rect x="16" y="8" width="5" height="13" />
    </svg>
  );
}

function TabIcon({ kind }: { kind: SlideIcon }) {
  const props = { className: "size-4 shrink-0", viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", strokeWidth: 2, strokeLinecap: "round" as const, strokeLinejoin: "round" as const, "aria-hidden": true as const };
  if (kind === "intro") {
    return (
      <svg {...props}>
        <circle cx="12" cy="12" r="9" />
        <path d="m10 8.5 5.5 3.5-5.5 3.5z" />
      </svg>
    );
  }
  if (kind === "themes") {
    return (
      <svg {...props}>
        <circle cx="12" cy="12" r="9" />
        <path d="M12 3a9 9 0 0 1 0 18z" fill="currentColor" />
      </svg>
    );
  }
  if (kind === "multi") {
    return (
      <svg {...props}>
        <path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2" />
        <circle cx="9" cy="7" r="3" />
        <path d="M22 21v-2a4 4 0 0 0-3-3.87" />
        <path d="M16 4.13a3 3 0 0 1 0 5.74" />
      </svg>
    );
  }
  if (kind === "anywhere") {
    return (
      <svg {...props}>
        <rect x="7" y="2.5" width="10" height="19" rx="2" />
        <path d="M11 18.5h2" />
      </svg>
    );
  }
  if (kind === "terminals") {
    return (
      <svg {...props}>
        <polyline points="4 17 10 11 4 5" />
        <line x1="12" y1="19" x2="20" y2="19" />
      </svg>
    );
  }
  if (kind === "usage") {
    return <ChartIcon />;
  }
  return (
    <svg {...props}>
      <path d="m12 3 9 5-9 5-9-5 9-5z" />
      <path d="m3 12.5 9 5 9-5" />
      <path d="m3 17 9 5 9-5" />
    </svg>
  );
}

const WIDTH = 2960;
const HEIGHT = 1665;
const STILL_MS = 6000;
const FRAME_MS = 2000;

const reducedMotion = () => matchMedia("(prefers-reduced-motion: reduce)").matches;

// The demo video plays through, then the screenshots advance. Every slide stays in the DOM for crawlers.
export default function Carousel() {
  const { t } = useTranslation();
  const locale = activeLocale();
  const vttLang = locale.toLowerCase();
  const slides = getSlides(t);
  const [i, setI] = useState(0);
  const [hovered, setHovered] = useState(false);
  const [playing, setPlaying] = useState(false);
  const [frameAt, setFrameAt] = useState(0); // the picture shown by a slide with `frames`
  const videos = useRef<Record<number, HTMLVideoElement | null>>({});
  const stopped = useRef(false); // the visitor pressed pause
  const tabs = useRef<HTMLDivElement>(null);
  const bar = useRef<HTMLSpanElement>(null); // the active slide's progress
  const shown = useRef(0); // how long the active still has been up, in ms

  const go = (n: number) => setI((n + slides.length) % slides.length);

  // Only the active video slide plays; it never starts by itself under reduced motion.
  useEffect(() => {
    for (const [idx, el] of Object.entries(videos.current)) {
      if (!el) continue;
      if (Number(idx) !== i) {
        el.pause();
        el.currentTime = 0;
      } else if (!stopped.current && !reducedMotion()) {
        el.muted = true;
        el.play().catch(() => {});
      }
    }
    if (!slides[i].video) setPlaying(false);
  }, [i]);

  // Keeps the active tab in view on narrow screens, without scrolling the page.
  useEffect(() => {
    const list = tabs.current;
    const tab = list?.children[i] as HTMLElement | undefined;
    if (list && tab) list.scrollTo({ left: tab.offsetLeft - (list.clientWidth - tab.offsetWidth) / 2, behavior: "smooth" });
  }, [i]);

  useEffect(() => {
    shown.current = 0;
    setFrameAt(0);
  }, [i]);

  // Draws the progress bar from the video's own time, or from how long a still has been up, and
  // advances a finished still. Hovering the picture holds a still where it is.
  useEffect(() => {
    let frame = 0;
    let last = performance.now();
    const tick = (now: number) => {
      let progress: number;
      if (slides[i].video) {
        const v = videos.current[i];
        progress = v?.duration ? v.currentTime / v.duration : 0;
      } else {
        if (!hovered && !reducedMotion()) shown.current += now - last;
        const frames = slides[i].frames;
        progress = Math.min(shown.current / (frames ? frames.length * FRAME_MS : STILL_MS), 1);
        if (frames) setFrameAt(Math.min(Math.floor(shown.current / FRAME_MS), frames.length - 1));
      }
      last = now;
      if (bar.current) bar.current.style.scale = `${progress} 1`;
      if (!slides[i].video && progress >= 1) go(i + 1);
      else frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [i, hovered]);

  const toggle = () => {
    const v = videos.current[i];
    if (!v) return;
    stopped.current = !v.paused;
    if (v.paused) v.play().catch(() => {});
    else v.pause();
  };

  const ended = (idx: number) => {
    if (idx !== i) return;
    if (hovered) videos.current[idx]?.play().catch(() => {});
    else go(i + 1);
  };

  const layer = (n: number) =>
    `absolute inset-0 size-full transition-opacity ${n === i ? "opacity-100 delay-300 duration-500" : "pointer-events-none opacity-0 duration-300"}`;

  return (
    <div
      role="region"
      aria-roledescription="carousel"
      aria-label={t("home.carousel.region")}
      className="group relative"
      onFocus={(e) => e.target.matches(":focus-visible") && setHovered(true)}
      onBlur={() => setHovered(false)}
    >
      <div className="mx-auto mb-4 flex w-fit max-w-full items-center gap-1 rounded-2xl border border-edge bg-ink/85 p-1.5 shadow-[0_6px_22px_rgb(0_0_0/0.65)]">
        <div ref={tabs} className="relative flex min-w-0 gap-1 overflow-x-auto [scrollbar-width:none]" role="tablist" aria-label={t("home.carousel.choose")}>
          {slides.map((s, n) => (
            <button
              key={s.label}
              role="tab"
              aria-selected={n === i}
              onClick={() => setI(n)}
              className={`inline-flex shrink-0 items-center gap-2 rounded-xl px-3 py-2 text-sm font-medium transition sm:px-4 ${
                n === i ? "bg-slab text-white" : "text-slate-400 hover:bg-slab/60 hover:text-white"
              }`}
            >
              <span className={n === i ? "text-jade" : ""}>
                <TabIcon kind={s.icon} />
              </span>
              <span className="whitespace-nowrap">{s.label}</span>
            </button>
          ))}
        </div>
        {slides[i].video && (
          <button
            onClick={toggle}
            aria-label={playing ? t("home.carousel.pause") : t("home.carousel.play")}
            title={playing ? t("home.carousel.pause") : t("home.carousel.play")}
            className="inline-flex size-9 shrink-0 items-center justify-center rounded-lg text-slate-400 transition hover:bg-slab hover:text-white"
          >
            {playing ? (
              <svg className="size-4" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                <rect x="6" y="5" width="4" height="14" rx="1" />
                <rect x="14" y="5" width="4" height="14" rx="1" />
              </svg>
            ) : (
              <svg className="size-4 translate-x-0.5" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                <polygon points="6 4 20 12 6 20 6 4" />
              </svg>
            )}
          </button>
        )}
      </div>

      <div className="relative" onMouseEnter={() => setHovered(true)} onMouseLeave={() => setHovered(false)}>
        <div className="relative w-full overflow-hidden rounded-xl border border-edge shadow-[0_30px_120px_-20px_rgb(16_185_129/0.3)]" style={{ aspectRatio: `${WIDTH} / ${HEIGHT}` }}>
          {slides.map((s, n) =>
            !s.src ? (
              <RemoteSlide key={s.label} alt={s.alt} hidden={n !== i} className={layer(n)} />
            ) : s.video ? (
              <div key={s.label} aria-hidden={n !== i} className={`${layer(n)} bg-[radial-gradient(120%_100%_at_15%_50%,#064e3b_0%,#020617_62%)] [container-type:inline-size]`}>
                {s.phone && (
                  <div aria-hidden="true">
                    <Phone src={s.phone} eager className="absolute left-[2cqw] top-[4.9cqw] origin-top-left scale-[0.9]" />
                  </div>
                )}
                <video
                  ref={(el) => {
                    videos.current[n] = el;
                  }}
                  poster={s.src}
                  width={WIDTH}
                  height={HEIGHT}
                  muted
                  playsInline
                  preload="metadata"
                  aria-label={s.alt}
                  onPlay={() => n === i && setPlaying(true)}
                  onPause={() => n === i && setPlaying(false)}
                  onEnded={() => ended(n)}
                  onClick={toggle}
                  className={s.full ? "size-full cursor-pointer bg-black object-contain" : "absolute cursor-pointer right-[1.5%] top-1/2 w-[86%] -translate-y-1/2 rounded-lg border border-white/15 shadow-2xl"}
                >
                  {!s.full && <source src={`${s.video}.webm`} type="video/webm" />}
                  <source src={`${s.video}.mp4`} type="video/mp4" />
                  {!s.full && <track kind="captions" src={`/captions${s.video}.${vttLang}.vtt`} srcLang={locale} label={s.label} default />}
                  <img src={s.src} alt={s.alt} width={WIDTH} height={HEIGHT} />
                </video>
              </div>
            ) : s.frames ? (
              <div key={s.label} role="img" aria-label={s.alt} aria-hidden={n !== i} className={layer(n)}>
                {s.frames.map((src, f) => (
                  <img key={src} src={src} alt="" width={WIDTH} height={HEIGHT} loading="lazy" className={`absolute inset-0 size-full transition-opacity duration-300 ${f === frameAt ? "opacity-100" : "opacity-0"}`} />
                ))}
              </div>
            ) : (
              <img key={s.label} src={s.src} alt={s.alt} width={WIDTH} height={HEIGHT} loading="lazy" aria-hidden={n !== i} className={layer(n)} />
            ),
          )}
        </div>

        <button
          onClick={() => go(i - 1)}
          aria-label={t("home.carousel.previous")}
          className="absolute left-3 top-1/2 flex size-10 -translate-y-1/2 items-center justify-center rounded-full border border-edge bg-ink/70 text-white opacity-0 backdrop-blur transition hover:border-jade focus-visible:opacity-100 group-hover:opacity-100"
        >
          ‹
        </button>
        <button
          onClick={() => go(i + 1)}
          aria-label={t("home.carousel.next")}
          className="absolute right-3 top-1/2 flex size-10 -translate-y-1/2 items-center justify-center rounded-full border border-edge bg-ink/70 text-white opacity-0 backdrop-blur transition hover:border-jade focus-visible:opacity-100 group-hover:opacity-100"
        >
          ›
        </button>
      </div>

      <div aria-hidden="true" className="mt-4 h-1 overflow-hidden rounded-full bg-edge">
        <span ref={bar} className="block h-full origin-left scale-x-0 bg-gradient-to-r from-jade-deep to-jade" />
      </div>
      <a href={href("/xade-vs-t3-vs-orca/")} className={`mt-3 inline-block text-sm font-medium text-jade underline decoration-jade/40 underline-offset-4 hover:text-emerald-300 ${slides[i].full ? "" : "invisible"}`}>
        {t("home.carousel.intro.link")} →
      </a>
    </div>
  );
}
