import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Trans, useTranslation } from "react-i18next";
import PageToc from "./PageToc";
import { install, installOffer, onInstallOffer } from "./web/install.ts";
import { activeLocale, href, LOCALE_LABEL, LOCALE_NAME, LOCALE_TAGS, LOCALES, pageIn, saveLocale } from "./i18n";

// Legal name shown in the footer.
const OWNER = "Julio César Martín Cabrera";
export const REPO = "https://github.com/juliomatcom/xade-code";
export const X_PROFILE = "https://x.com/xadecode";
export const RELEASES = `${REPO}/releases/latest`;
export const INSTALL = `curl -fsSL https://raw.githubusercontent.com/juliomatcom/xade-code/main/scripts/install.sh | sh`;
export const INSTALL_WIN = `irm https://raw.githubusercontent.com/juliomatcom/xade-code/main/scripts/install.ps1 | iex`;

const RELEASES_API = "https://api.github.com/repos/juliomatcom/xade-code/releases?per_page=100";
const CACHE_KEY = "xade:release-downloads";
const CACHE_TTL_MS = 15 * 60 * 1000;
const MAX_PAGES = 5;
// The count only shows once it is a number worth showing.
const MIN_SHOWN_DOWNLOADS = 1000;

export function TeamsIcon({ className = "size-4" }: { className?: string }) {
  return (
    <svg viewBox="0 0 16 16" className={className} fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="6" cy="5.5" r="2.3" />
      <path d="M1.8 13a4.2 4.2 0 0 1 8.4 0" />
      <circle cx="11.2" cy="6.2" r="1.8" />
      <path d="M11.6 9.5a3.3 3.3 0 0 1 2.7 3.5" />
    </svg>
  );
}

export function DownloadIcon({ className = "size-4" }: { className?: string }) {
  return (
    <svg viewBox="0 0 16 16" className={className} fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M8 2.5v7.5m0 0-3-3m3 3 3-3M2.5 12.5h11" />
    </svg>
  );
}

function formatDownloads(n: number): string {
  if (n < 50) return `${n}`;
  if (n < 1000) return `${Math.floor(n / 50) * 50}+`;
  if (n < 1_000_000) {
    const k = Math.floor(n / 100) / 10;
    return `${Number.isInteger(k) ? k : k.toFixed(1)}k`;
  }
  const m = Math.floor(n / 100_000) / 10;
  return `${Number.isInteger(m) ? m : m.toFixed(1)}m`;
}

function nextPageUrl(link: string | null): string | null {
  if (!link) return null;
  const match = link.match(/<([^>]+)>;\s*rel="next"/);
  return match ? match[1] : null;
}

function useReleaseDownloads(): number | null {
  const [total, setTotal] = useState<number | null>(null);

  useEffect(() => {
    try {
      const raw = sessionStorage.getItem(CACHE_KEY);
      if (raw) {
        const cached = JSON.parse(raw) as { total?: unknown; ts?: unknown };
        if (typeof cached.total === "number" && typeof cached.ts === "number" && Date.now() - cached.ts < CACHE_TTL_MS) {
          setTotal(cached.total);
          return;
        }
      }
    } catch {
      // sessionStorage may be unavailable; continue without cache.
    }

    const controller = new AbortController();
    (async () => {
      try {
        let url: string | null = RELEASES_API;
        let sum = 0;
        for (let page = 0; page < MAX_PAGES && url; page++) {
          const res = await fetch(url, {
            signal: controller.signal,
            headers: { Accept: "application/vnd.github+json" },
          });
          if (!res.ok) return;
          const releases = (await res.json()) as Array<{ assets?: Array<{ download_count?: number }> }>;
          for (const rel of releases) {
            for (const asset of rel.assets ?? []) {
              if (typeof asset.download_count === "number") sum += asset.download_count;
            }
          }
          url = nextPageUrl(res.headers.get("Link"));
        }
        setTotal(sum);
        try {
          sessionStorage.setItem(CACHE_KEY, JSON.stringify({ total: sum, ts: Date.now() }));
        } catch {
          // Ignore storage quota / privacy mode errors.
        }
      } catch {
        // Non-blocking: silently omit the count if offline or rate-limited.
      }
    })();

    return () => controller.abort();
  }, []);

  return total !== null && total >= MIN_SHOWN_DOWNLOADS ? total : null;
}

export function GitHubIcon({ className = "size-5" }: { className?: string }) {
  return (
    <svg viewBox="0 0 16 16" className={className} fill="currentColor" aria-hidden="true">
      <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27s1.36.09 2 .27c1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.01 8.01 0 0 0 16 8c0-4.42-3.58-8-8-8z" />
    </svg>
  );
}

// `href` defaults to rust-lang.org; the header points it at the home page's Powered by Rust section.
function RustBadge({ className, logo, href }: { className: string; logo?: string; href?: string }) {
  const { t } = useTranslation();
  return (
    <a href={href ?? "https://www.rust-lang.org"} {...(href ? {} : { rel: "noopener" })} title={t("layout.rust")} className={`items-center gap-2 text-xs font-medium text-slate-400 transition hover:text-white ${className}`}>
      {/* The official logo is black, so it is inverted for the dark background. */}
      {logo && <img src="/rust-logo.svg" alt="" width={144} height={144} className={`invert ${logo}`} />}
      <span className="whitespace-nowrap">{t("layout.rust")}</span>
    </a>
  );
}

function MenuIcon({ open }: { open: boolean }) {
  return open ? (
    <svg viewBox="0 0 20 20" className="size-4" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
      <path d="M5 5l10 10M15 5L5 15" />
    </svg>
  ) : (
    <svg viewBox="0 0 20 20" className="size-4" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
      <path d="M3.5 5.5h13M3.5 10h13M3.5 14.5h13" />
    </svg>
  );
}

function GlobeIcon({ className = "size-3.5" }: { className?: string }) {
  return (
    <svg viewBox="0 0 16 16" className={className} fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="8" cy="8" r="6" />
      <path d="M2.2 8h11.6M8 2a9.5 9.5 0 0 1 0 12M8 2a9.5 9.5 0 0 0 0 12" />
    </svg>
  );
}

// Navbar language dropdown button; each language is a menu item linking to this page in that locale.
function LanguageMenu({ className }: { className: string }) {
  const { t } = useTranslation();
  const current = activeLocale();
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    const onDown = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    window.addEventListener("keydown", onKey);
    document.addEventListener("mousedown", onDown);
    return () => {
      window.removeEventListener("keydown", onKey);
      document.removeEventListener("mousedown", onDown);
    };
  }, [open]);

  return (
    <div ref={ref} className={`relative ${className}`}>
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={t("layout.language")}
        className="flex items-center gap-1.5 whitespace-nowrap rounded-lg border border-edge px-2.5 py-1.5 text-xs font-medium text-slate-300 transition hover:border-slate-500 hover:text-white"
      >
        <GlobeIcon className="size-3.5 text-slate-400" />
        <span>{LOCALE_LABEL[current]}</span>
        <svg viewBox="0 0 12 12" className={`size-3 text-slate-400 transition-transform ${open ? "rotate-180" : ""}`} fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M3 4.5 6 7.5 9 4.5" />
        </svg>
      </button>
      {open && (
        <div
          role="menu"
          aria-label={t("layout.language")}
          className="absolute right-0 mt-2 min-w-36 rounded-lg border border-edge bg-ink/95 py-1 shadow-xl backdrop-blur-md"
        >
          {LOCALES.map((l) =>
            l === current ? (
              <span
                key={l}
                role="menuitem"
                aria-current="true"
                className="flex items-center justify-between px-3 py-1.5 text-xs font-medium text-jade"
              >
                <span>{LOCALE_NAME[l]}</span>
                <span aria-hidden="true">✓</span>
              </span>
            ) : (
              <a
                key={l}
                role="menuitem"
                href={pageIn(l)}
                hrefLang={LOCALE_TAGS[l].lang}
                lang={LOCALE_TAGS[l].lang}
                onClick={() => {
                  saveLocale(l);
                  setOpen(false);
                }}
                className="block px-3 py-1.5 text-xs font-medium text-slate-300 transition hover:bg-slab hover:text-white"
              >
                {LOCALE_NAME[l]}
              </a>
            ),
          )}
        </div>
      )}
    </div>
  );
}

// Inline language list used inside the mobile drawer.
function LanguageSwitcher({ className }: { className: string }) {
  const { t } = useTranslation();
  const current = activeLocale();
  return (
    <nav aria-label={t("layout.language")} className={`items-center gap-1 text-xs font-medium ${className}`}>
      {LOCALES.map((l) =>
        l === current ? (
          <span key={l} aria-current="true" className="rounded px-1.5 py-1 text-jade">
            {LOCALE_NAME[l]}
          </span>
        ) : (
          <a key={l} href={pageIn(l)} hrefLang={LOCALE_TAGS[l].lang} lang={LOCALE_TAGS[l].lang} onClick={() => saveLocale(l)} className="rounded px-1.5 py-1 text-slate-400 transition hover:text-white">
            {LOCALE_NAME[l]}
          </a>
        ),
      )}
    </nav>
  );
}

function useFeatureMenuItems() {
  const { t } = useTranslation();
  return [
    {
      href: href("/teams/"),
      title: t("layout.header.teams"),
      desc: t("layout.featuresMenu.teams"),
      icon: <TeamsIcon className="size-4 shrink-0 text-jade" />,
    },
    {
      href: href("/evaluation-and-proof/"),
      title: t("layout.header.proof"),
      desc: t("layout.featuresMenu.proof"),
      icon: (
        <svg viewBox="0 0 16 16" className="size-4 shrink-0 text-jade" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M8 1.8 13.2 4v3.8c0 3.3-2.2 5.4-5.2 6.4-3-1-5.2-3.1-5.2-6.4V4L8 1.8z" />
          <path d="m5.8 8.1 1.5 1.5 3-3.2" />
        </svg>
      ),
    },
    {
      href: href("/local-ai/"),
      title: t("layout.header.localAi"),
      desc: t("layout.featuresMenu.localAi"),
      icon: (
        <svg viewBox="0 0 16 16" className="size-4 shrink-0 text-jade" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <rect x="4" y="4" width="8" height="8" rx="1.2" />
          <path d="M6.5 2v2M9.5 2v2M6.5 12v2M9.5 12v2M2 6.5h2M2 9.5h2M12 6.5h2M12 9.5h2" />
        </svg>
      ),
    },
    {
      href: href("/rewind/"),
      title: t("layout.header.rewind"),
      desc: t("layout.featuresMenu.rewind"),
      icon: (
        <svg viewBox="0 0 16 16" className="size-4 shrink-0 text-jade" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M3.2 5.2A5.5 5.5 0 1 1 2.5 8" />
          <path d="M2.5 2.5v3h3" />
          <path d="M8 5.2V8l2 1.2" />
        </svg>
      ),
    },
    {
      href: href("/schedules/"),
      title: t("layout.header.schedules"),
      desc: t("layout.featuresMenu.schedules"),
      icon: (
        <svg viewBox="0 0 16 16" className="size-4 shrink-0 text-jade" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <circle cx="8" cy="8" r="5.6" />
          <path d="M8 4.8V8l2.2 1.4" />
        </svg>
      ),
    },
    {
      href: href("/shared-memory/"),
      title: t("layout.footer.sharedMemory"),
      desc: t("layout.featuresMenu.sharedMemory"),
      icon: (
        <svg viewBox="0 0 16 16" className="size-4 shrink-0 text-jade" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M8 4.2C6.8 3.3 5.2 3 3 3v9.2c2.2 0 3.8.3 5 1.3 1.2-1 2.8-1.3 5-1.3V3c-2.2 0-3.8.3-5 1.2z" />
          <path d="M8 4.2v9.3" />
        </svg>
      ),
    },
  ];
}

function FeaturesMenu({ className }: { className: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const items = useFeatureMenuItems();

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    const onDown = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    window.addEventListener("keydown", onKey);
    document.addEventListener("mousedown", onDown);
    return () => {
      window.removeEventListener("keydown", onKey);
      document.removeEventListener("mousedown", onDown);
    };
  }, [open]);

  return (
    <div ref={ref} className={`relative ${className}`}>
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        aria-haspopup="menu"
        aria-expanded={open}
        className="flex items-center gap-1 whitespace-nowrap text-sm font-medium text-white transition hover:text-jade"
      >
        <span>{t("layout.header.features")}</span>
        <svg viewBox="0 0 12 12" className={`size-3 text-slate-400 transition-transform ${open ? "rotate-180" : ""}`} fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M3 4.5 6 7.5 9 4.5" />
        </svg>
      </button>
      {open && (
        <div
          role="menu"
          aria-label={t("layout.header.features")}
          className="absolute right-0 mt-2.5 w-72 rounded-xl border border-edge bg-ink/95 p-1.5 shadow-2xl backdrop-blur-md"
        >
          {items.map((item) => (
            <a
              key={item.href}
              role="menuitem"
              href={item.href}
              onClick={() => setOpen(false)}
              className="flex items-start gap-3 rounded-lg px-3 py-2.5 transition hover:bg-slab"
            >
              <span className="mt-0.5">{item.icon}</span>
              <span className="min-w-0">
                <span className="block text-xs font-semibold text-white">{item.title}</span>
                <span className="mt-0.5 block text-[11px] leading-snug text-slate-400">{item.desc}</span>
              </span>
            </a>
          ))}
          <div className="my-1 border-t border-edge/80" />
          <a
            role="menuitem"
            href={href("/xade-vs-t3-vs-orca/")}
            onClick={() => setOpen(false)}
            className="flex items-center justify-between rounded-lg px-3 py-2 text-xs font-medium text-slate-300 transition hover:bg-slab hover:text-white"
          >
            <span>{t("layout.footer.t3")}</span>
            <span aria-hidden="true" className="text-slate-500">→</span>
          </a>
        </div>
      )}
    </div>
  );
}

function RemoteIcon({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <rect x="7" y="2.5" width="10" height="19" rx="2" />
      <path d="M11 18.5h2" />
    </svg>
  );
}

export function Header() {
  const { t } = useTranslation();
  const downloads = useReleaseDownloads();
  const [menuOpen, setMenuOpen] = useState(false);
  const featureItems = useFeatureMenuItems();
  // Set only where a phone or tablet browser offers to install the remote page as an app.
  const installable = useSyncExternalStore(onInstallOffer, installOffer, () => null);

  useEffect(() => {
    if (!menuOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [menuOpen]);

  const downloadTitle = downloads !== null ? t("layout.header.downloadTitleCount") : t("layout.header.downloadTitle");

  return (
    <>
    <header className="sticky top-0 z-50 border-b border-edge/60 bg-ink/70 backdrop-blur-md">
      <div className="mx-auto flex max-w-6xl items-center justify-between gap-4 px-3 py-4 sm:px-6">
        <div className="flex shrink-0 items-center gap-4">
          <a href={href("/")} className="flex items-center gap-2.5 text-lg font-semibold text-white">
            <img src="/favicon.svg" alt={t("layout.logoAlt")} width={28} height={28} className="size-7" /> Xade Code
          </a>
          <RustBadge href={href("/#powered-by-rust")} className="hidden border-l border-edge pl-4 sm:flex" />
        </div>

        <nav aria-label={t("layout.nav.main")} className="flex items-center gap-3 text-sm font-medium text-white md:gap-5">
          <a href={href("/remote/")} aria-label={t("layout.header.remote")} className="flex items-center gap-1.5 whitespace-nowrap transition hover:text-jade">
            <RemoteIcon className="size-4 text-jade" />
            <span className="hidden sm:inline">{t("layout.header.remote")}</span>
          </a>
          {installable && (
            <button type="button" onClick={install} className="hidden items-center gap-1.5 whitespace-nowrap transition hover:text-jade md:flex">
              <DownloadIcon className="size-4 text-jade" />
              <span>{t("layout.header.installApp")}</span>
            </button>
          )}
          <FeaturesMenu className="hidden md:block" />
          <a
            href={href("/#install")}
            title={downloadTitle}
            className="hidden items-center gap-2 whitespace-nowrap rounded-lg border border-edge px-3 py-1.5 text-white transition hover:border-slate-500 md:flex"
          >
            <DownloadIcon className="size-4 text-jade" />
            <span>{t("layout.header.download")}</span>
            {downloads !== null && (
              <span className="border-l border-edge pl-2 font-mono text-xs tabular-nums text-slate-300">
                {formatDownloads(downloads)}
              </span>
            )}
          </a>
          <LanguageMenu className="hidden md:block" />
          <button
            type="button"
            onClick={() => setMenuOpen((o) => !o)}
            aria-expanded={menuOpen}
            aria-controls="mobile-nav"
            aria-label={menuOpen ? t("layout.header.closeMenu") : t("layout.header.openMenu")}
            className="flex size-9 items-center justify-center rounded-lg border border-edge text-white transition hover:border-slate-500 md:hidden"
          >
            <MenuIcon open={menuOpen} />
          </button>
        </nav>
      </div>

      {menuOpen && (
        <nav
          id="mobile-nav"
          aria-label={t("layout.nav.mobile")}
          className="border-t border-edge/60 bg-ink/95 px-3 py-4 backdrop-blur-md sm:px-6 md:hidden"
        >
          <div className="flex flex-col gap-1 text-sm font-medium text-white">
            <a href={href("/remote/")} onClick={() => setMenuOpen(false)} className="flex items-center gap-2 rounded-lg px-3 py-2 transition hover:bg-slab hover:text-jade">
              <RemoteIcon className="size-4 text-jade" />
              <span>{t("layout.header.remote")}</span>
            </a>
            {installable && (
              <button
                type="button"
                onClick={() => {
                  install();
                  setMenuOpen(false);
                }}
                className="flex items-center gap-2 rounded-lg px-3 py-2 text-left transition hover:bg-slab hover:text-jade"
              >
                <DownloadIcon className="size-4 text-jade" />
                <span>{t("layout.header.installApp")}</span>
              </button>
            )}
            {featureItems.map((item) => (
              <a
                key={item.href}
                href={item.href}
                onClick={() => setMenuOpen(false)}
                className="flex items-center gap-2 rounded-lg px-3 py-2 transition hover:bg-slab hover:text-jade"
              >
                {item.icon}
                <span>{item.title}</span>
              </a>
            ))}
            <a
              href={href("/#install")}
              title={downloadTitle}
              onClick={() => setMenuOpen(false)}
              className="mt-2 flex items-center justify-center gap-2 rounded-lg border border-edge px-3 py-2 text-white transition hover:border-slate-500"
            >
              <DownloadIcon className="size-4 text-jade" />
              <span>{t("layout.header.download")}</span>
              {downloads !== null && (
                <span className="border-l border-edge pl-2 font-mono text-xs tabular-nums text-slate-300">
                  {formatDownloads(downloads)}
                </span>
              )}
            </a>
          </div>
          <LanguageSwitcher className="mt-3 flex justify-center" />
        </nav>
      )}
    </header>
    <PageToc />
    </>
  );
}

export function Footer() {
  const { t } = useTranslation();
  return (
    <footer className="relative border-t border-edge bg-ink/80">
      <div className="mx-auto max-w-6xl px-3 py-14 sm:px-6">
        <div className="grid gap-10 sm:grid-cols-2 lg:grid-cols-5">
          <div className="lg:col-span-2">
            <a href={href("/")} className="flex items-center gap-2.5 text-lg font-semibold text-white">
              <img src="/favicon.svg" alt="" width={28} height={28} className="size-7" /> Xade Code
            </a>
            <p className="mt-4 max-w-sm text-sm leading-relaxed text-slate-400">
              {t("layout.footer.tagline")}
            </p>
            <a href={REPO} rel="noopener" className="mt-5 inline-flex items-center gap-2 rounded-lg border border-edge px-4 py-2 text-sm font-medium text-white transition hover:border-slate-500">
              <GitHubIcon className="size-4" /> {t("layout.footer.viewOnGithub")}
            </a>
          </div>
          <RustBadge className="flex flex-col self-start justify-self-start lg:justify-self-center" logo="-mt-2 size-20" />
          <nav aria-label={t("layout.nav.product")}>
            <h2 className="text-sm font-semibold text-white">{t("layout.nav.product")}</h2>
            <ul className="mt-4 space-y-3 text-sm text-slate-400">
              <li><a href={href("/teams/")} className="hover:text-white">{t("layout.footer.teams")}</a></li>
              <li><a href={href("/evaluation-and-proof/")} className="hover:text-white">{t("layout.footer.proof")}</a></li>
              <li><a href={href("/local-ai/")} className="hover:text-white">{t("layout.footer.localAi")}</a></li>
              <li><a href={href("/rewind/")} className="hover:text-white">{t("layout.footer.rewind")}</a></li>
              <li><a href={href("/schedules/")} className="hover:text-white">{t("layout.footer.schedules")}</a></li>
              <li><a href={href("/shared-memory/")} className="hover:text-white">{t("layout.footer.sharedMemory")}</a></li>
              <li><a href={href("/#why")} className="hover:text-white">{t("layout.footer.why")}</a></li>
              <li><a href={href("/#install")} className="hover:text-white">{t("layout.footer.install")}</a></li>
              <li><a href={href("/#faq")} className="hover:text-white">{t("layout.footer.faq")}</a></li>
              <li><a href={href("/xade-vs-t3-vs-orca/")} className="hover:text-white">{t("layout.footer.t3")}</a></li>
            </ul>
          </nav>
          <nav aria-label={t("layout.nav.project")}>
            <h2 className="text-sm font-semibold text-white">{t("layout.nav.project")}</h2>
            <ul className="mt-4 space-y-3 text-sm text-slate-400">
              <li><a href={REPO} rel="noopener" className="hover:text-white">{t("layout.footer.github")}</a></li>
              <li><a href={X_PROFILE} rel="noopener" className="hover:text-white">{t("layout.footer.x")}</a></li>
              <li><a href={RELEASES} rel="noopener" className="hover:text-white">{t("layout.footer.releases")}</a></li>
              <li><a href={`${REPO}/issues`} rel="noopener" className="hover:text-white">{t("layout.footer.reportIssue")}</a></li>
              <li><a href={href("/privacy/")} className="hover:text-white">{t("layout.footer.privacy")}</a></li>
              <li><a href={href("/terms/")} className="hover:text-white">{t("layout.footer.terms")}</a></li>
              <li><a href={`${REPO}/blob/main/LICENSE`} rel="noopener" className="hover:text-white">{t("layout.footer.license")}</a></li>
            </ul>
          </nav>
        </div>
        <div className="mt-12 space-y-2 border-t border-edge pt-8 text-xs leading-relaxed text-slate-400">
          <p>{t("layout.footer.rights", { year: new Date().getFullYear(), owner: OWNER })}</p>
          <p>
            <Trans
              i18nKey="layout.footer.licenseNote"
              values={{ owner: OWNER }}
              components={{ license: <a href={`${REPO}/blob/main/LICENSE`} rel="noopener" className="underline hover:text-white" /> }}
            />
          </p>
        </div>
      </div>
    </footer>
  );
}
