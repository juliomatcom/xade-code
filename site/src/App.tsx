import type { TFunction } from "i18next";
import { useEffect, useState, type CSSProperties, type ReactNode } from "react";
import { Trans, useTranslation } from "react-i18next";
import Carousel, { ChartIcon } from "./Carousel";
import Backdrop from "./Backdrop";
import ScrollArrows from "./ScrollArrows";
import SpeedCharts from "./SpeedCharts";
import MultiSession from "./MultiSession";
import ThanksModal from "./ThanksModal";
import { CliRow } from "./Clis";
import { getFaq } from "./faq";
import { DownloadIcon, Footer, GitHubIcon, Header, INSTALL, INSTALL_WIN, RELEASES, REPO } from "./Layout";
import { href } from "./i18n";


function TeamIcon() {
  return (
    <svg viewBox="0 0 24 24" className="size-5" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2" />
      <circle cx="9" cy="7" r="4" />
      <path d="M22 21v-2a4 4 0 0 0-3-3.87" />
      <path d="M16 3.13a4 4 0 0 1 0 7.75" />
    </svg>
  );
}

function TerminalIcon({ className = "size-5" }: { className?: string } = {}) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <polyline points="4 17 10 11 4 5" />
      <line x1="12" y1="19" x2="20" y2="19" />
    </svg>
  );
}

function ForkIcon() {
  return (
    <svg viewBox="0 0 24 24" className="size-5" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="12" cy="18" r="3" />
      <circle cx="6" cy="6" r="3" />
      <circle cx="18" cy="6" r="3" />
      <path d="M18 9v2c0 .6-.4 1-1 1H7c-.6 0-1-.4-1-1V9" />
      <path d="M12 12v3" />
    </svg>
  );
}

const getPillars = (t: TFunction): [title: string, desc: string, icon: () => ReactNode][] => [
  [t("home.why.pillars.teams.title"), t("home.why.pillars.teams.desc"), TeamIcon],
  [t("home.why.pillars.proof.title"), t("home.why.pillars.proof.desc"), () => <CheckCircleIcon className="size-5" />],
  [t("home.why.pillars.fork.title"), t("home.why.pillars.fork.desc"), ForkIcon],
  [t("home.why.pillars.free.title"), t("home.why.pillars.free.desc"), () => <ShieldIcon className="size-5" />],
];

function GridIcon({ className = "size-4 shrink-0" }: { className?: string } = {}) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="3" y="3" width="7" height="7" rx="1" />
      <rect x="14" y="3" width="7" height="7" rx="1" />
      <rect x="3" y="14" width="7" height="7" rx="1" />
      <rect x="14" y="14" width="7" height="7" rx="1" />
    </svg>
  );
}

function BoltIcon({ className = "size-4 shrink-0" }: { className?: string } = {}) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <polygon points="13 2 3 14 12 14 11 22 21 10 12 10 13 2" />
    </svg>
  );
}

function DiffIcon({ className = "size-4 shrink-0" }: { className?: string } = {}) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M12 3v14" />
      <path d="M5 10h14" />
      <path d="M5 21h14" />
    </svg>
  );
}

function SearchIcon({ className = "size-4 shrink-0" }: { className?: string } = {}) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="11" cy="11" r="7" />
      <line x1="21" y1="21" x2="16.65" y2="16.65" />
    </svg>
  );
}

function SlidersIcon({ className = "size-4 shrink-0" }: { className?: string } = {}) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <line x1="4" y1="21" x2="4" y2="14" />
      <line x1="4" y1="10" x2="4" y2="3" />
      <line x1="12" y1="21" x2="12" y2="12" />
      <line x1="12" y1="8" x2="12" y2="3" />
      <line x1="20" y1="21" x2="20" y2="16" />
      <line x1="20" y1="12" x2="20" y2="3" />
      <line x1="1" y1="14" x2="7" y2="14" />
      <line x1="9" y1="8" x2="15" y2="8" />
      <line x1="17" y1="16" x2="23" y2="16" />
    </svg>
  );
}

function RewindIcon({ className = "size-4 shrink-0" }: { className?: string } = {}) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M3 12a9 9 0 1 0 3-6.7" />
      <polyline points="3 4 3 9 8 9" />
    </svg>
  );
}

function ClockIcon({ className = "size-4 shrink-0" }: { className?: string } = {}) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="12" cy="12" r="9" />
      <polyline points="12 7 12 12 15.5 14" />
    </svg>
  );
}

function MicIcon({ className = "size-4 shrink-0" }: { className?: string } = {}) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="9" y="3" width="6" height="11" />
      <path d="M5 11a7 7 0 0 0 14 0" />
      <line x1="12" y1="18" x2="12" y2="21" />
    </svg>
  );
}

function GitBranchIcon({ className = "size-4 shrink-0" }: { className?: string } = {}) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <line x1="6" y1="3" x2="6" y2="15" />
      <circle cx="18" cy="6" r="3" />
      <circle cx="6" cy="18" r="3" />
      <path d="M18 9a9 9 0 0 1-9 9" />
    </svg>
  );
}

// The fourth entry, when there is one, is the feature's own page.
const getFeatures = (t: TFunction): [string, string, () => ReactNode, string?][] => [
  [t("home.features.proof.title"), t("home.features.proof.desc"), () => <CheckCircleIcon />, "/evaluation-and-proof/"],
  [t("home.features.sideBySide.title"), t("home.features.sideBySide.desc"), () => <GridIcon />],
  [t("home.features.terminal.title"), t("home.features.terminal.desc"), () => <TerminalIcon className="size-4 shrink-0" />],
  [t("home.features.setup.title"), t("home.features.setup.desc"), () => <BoltIcon />],
  [t("home.features.review.title"), t("home.features.review.desc"), () => <DiffIcon />],
  [t("home.features.search.title"), t("home.features.search.desc"), () => <SearchIcon />],
  [t("home.features.model.title"), t("home.features.model.desc"), () => <SlidersIcon />],
  [t("home.features.git.title"), t("home.features.git.desc"), () => <GitBranchIcon />],
  [t("home.features.usage.title"), t("home.features.usage.desc"), () => <ChartIcon />],
  [t("home.features.rewind.title"), t("home.features.rewind.desc"), () => <RewindIcon />, "/rewind/"],
  [t("home.features.schedules.title"), t("home.features.schedules.desc"), () => <ClockIcon />, "/schedules/"],
  [t("home.features.direct.title"), t("home.features.direct.desc"), () => <GridIcon />, "/teams/"],
  [t("home.features.voice.title"), t("home.features.voice.desc"), () => <MicIcon />],
];

const downloads = [
  ["macOS", "Apple Silicon", "Xade-macos-arm64.zip"],
  ["macOS", "Intel", "Xade-macos-x86_64.zip"],
  ["Linux", "x86_64", "Xade-linux-x86_64.tar.gz"],
  ["Linux", "aarch64", "Xade-linux-aarch64.tar.gz"],
  ["Windows", "x86_64", "Xade-windows-x86_64.zip"],
];

function AppleIcon({ className = "size-6" }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="currentColor" aria-hidden="true">
      <path d="M16.4 12.6c0-2.3 1.9-3.4 2-3.5-1.1-1.6-2.8-1.8-3.4-1.8-1.4-.15-2.8.85-3.5.85-.73 0-1.85-.83-3.04-.8-1.56.02-3 .91-3.8 2.3-1.63 2.8-.42 7 1.16 9.3.78 1.12 1.7 2.38 2.9 2.33 1.17-.05 1.6-.75 3-.75s1.8.75 3.03.72c1.25-.02 2.05-1.13 2.8-2.27.9-1.3 1.27-2.56 1.29-2.63-.03-.01-2.47-.95-2.5-3.76zM14.1 5.8c.64-.78 1.07-1.85.95-2.93-.92.04-2.04.61-2.7 1.39-.59.69-1.1 1.8-.97 2.85 1.03.08 2.08-.52 2.72-1.31z" />
    </svg>
  );
}

function LinuxIcon({ className = "size-6" }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="currentColor" aria-hidden="true">
      <path d="M12 2c-2 0-3.2 1.6-3.2 4 0 1.2-.5 2.2-1.2 3.4C6.5 11 5 13 5 15.5c0 1 .3 1.8.9 2.4-.5.6-1.6 1.1-1.6 2 0 1.2 1.7 1.6 3 1.9 1 .2 1.6.9 2.5.9 1 0 1.6-.4 2.2-.4s1.2.4 2.2.4c.9 0 1.5-.7 2.5-.9 1.3-.3 3-.7 3-1.9 0-.9-1.1-1.4-1.6-2 .6-.6.9-1.4.9-2.4 0-2.5-1.5-4.5-2.6-6.1-.7-1.2-1.2-2.2-1.2-3.4 0-2.4-1.2-4-3.2-4zm-1.4 4.2c.4 0 .7.5.7 1.1s-.3 1.1-.7 1.1-.7-.5-.7-1.1.3-1.1.7-1.1zm2.8 0c.4 0 .7.5.7 1.1s-.3 1.1-.7 1.1-.7-.5-.7-1.1.3-1.1.7-1.1zM12 8.4c.8 0 1.6.5 1.6 1s-.8 1-1.6 1-1.6-.5-1.6-1 .8-1 1.6-1z" />
    </svg>
  );
}

function WindowsIcon({ className = "size-6" }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="currentColor" aria-hidden="true">
      <path d="M3 5.5 10.8 4.4v7.1H3V5.5zm8.8-1.2L21 3v8.5h-9.2V4.3zM3 12.5h7.8v7.1L3 18.5v-6zm8.8 0H21V21l-9.2-1.3v-7.2z" />
    </svg>
  );
}

function ShieldIcon({ className = "size-4 shrink-0" }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z" />
      <path d="m9 12 2 2 4-4" />
    </svg>
  );
}

function AlertIcon({ className = "size-5" }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z" />
      <path d="M12 9v4" />
      <path d="M12 17h.01" />
    </svg>
  );
}

function CheckCircleIcon({ className = "size-4 shrink-0" }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="12" cy="12" r="10" />
      <path d="m8 12 3 3 5-6" />
    </svg>
  );
}

const ACCOUNT_SAFETY_CARDS = ["cli", "protocol", "credentials", "usage"] as const;

function Copy({ text }: { text: string }) {
  const { t } = useTranslation();
  const [done, setDone] = useState(false);
  return (
    <button
      onClick={() => {
        navigator.clipboard?.writeText(text).then(() => {
          setDone(true);
          setTimeout(() => setDone(false), 1500);
        });
      }}
      className="shrink-0 rounded-md border border-edge px-2.5 py-1 font-mono text-xs text-slate-400 transition hover:border-jade hover:text-jade"
    >
      {done ? t("home.install.copied") : t("home.install.copy")}
    </button>
  );
}

type DetectedOs = "macOS" | "Linux" | "Windows" | null;

function detectOs(): DetectedOs {
  if (typeof navigator === "undefined") return null;
  const nav = navigator as Navigator & { userAgentData?: { platform?: string } };
  const ua = navigator.userAgent ?? "";
  if (/android|iphone|ipad|ipod/i.test(ua)) return null;
  const platform = (nav.userAgentData?.platform || navigator.platform || ua).toLowerCase();
  if (platform.includes("mac")) return "macOS";
  if (platform.includes("win")) return "Windows";
  if (platform.includes("linux") || platform.includes("x11")) return "Linux";
  return null;
}

export default function App() {
  const { t } = useTranslation();
  const faq = getFaq(t);
  const pillars = getPillars(t);
  const features = getFeatures(t);
  const [os, setOs] = useState<DetectedOs>(null);
  const [downloadUrl, setDownloadUrl] = useState<string | null>(null);
  useEffect(() => {
    setOs(detectOs());
  }, []);

  return (
    <div className="relative overflow-x-clip">
      <Backdrop />

      <Header />

      <main className="relative mx-auto max-w-6xl px-3 sm:px-6">
        <section data-toc={t("toc.home.hero")} className="pb-20 pt-10 text-center md:pt-16">
          <p style={{ "--d": "0ms" } as CSSProperties} className="rise mb-5 font-mono text-base font-medium uppercase tracking-[0.2em] text-jade sm:text-xl">{t("home.hero.eyebrow")}</p>
          <h1 style={{ "--d": "70ms" } as CSSProperties} className="rise mx-auto max-w-6xl text-3xl font-bold leading-[1.1] tracking-tight text-white sm:whitespace-nowrap sm:text-4xl md:text-5xl">
            <Trans
              i18nKey="home.hero.title"
              components={{ gradient: <span className="bg-gradient-to-r from-emerald-300 to-jade-deep bg-clip-text text-transparent" /> }}
            />
          </h1>
          <p style={{ "--d": "140ms" } as CSSProperties} className="rise mx-auto mt-6 max-w-2xl text-lg text-slate-400">
            {t("home.hero.subtitle")}
          </p>
          <div className="relative">
            <CliRow swap delay={210} />
            <div style={{ "--d": "280ms" } as CSSProperties} className="rise mt-8 flex flex-wrap justify-center gap-3">
              <a href="#install" className="group relative flex items-center gap-2 rounded-lg bg-jade-deep px-6 py-3 text-sm font-semibold text-white shadow-[0_6px_22px_rgb(0_0_0/0.65)] ring-1 ring-emerald-400/40 transition hover:bg-emerald-600">
                {os === "macOS" && <AppleIcon className="size-5" />}
                {os === "Linux" && <LinuxIcon className="size-5" />}
                {os === "Windows" && <WindowsIcon className="size-5" />}
                <span>{os ? t("home.hero.installIn", { os }) : t("home.hero.installXade")}</span>
                <span
                  role="tooltip"
                  className="pointer-events-none absolute bottom-full left-1/2 z-20 mb-2.5 -translate-x-1/2 whitespace-nowrap rounded-lg border border-edge bg-ink/95 px-3 py-1.5 text-xs font-medium text-slate-200 opacity-0 shadow-lg transition group-hover:opacity-100 group-focus-visible:opacity-100"
                >
                  {t("home.hero.installTip")}
                </span>
              </a>
              <a href={REPO} rel="noopener" className="flex items-center gap-2 rounded-lg border border-edge bg-ink/85 px-6 py-3 text-sm font-semibold text-white shadow-[0_6px_22px_rgb(0_0_0/0.65)] transition hover:border-slate-500">
                <GitHubIcon /> {t("home.hero.viewOnGithub")}
              </a>
            </div>
            <div style={{ "--d": "350ms" } as CSSProperties} className="rise mt-5 flex flex-col items-center gap-1.5 text-sm text-slate-400">
              <p className="inline-flex items-center gap-2">
                <ShieldIcon className="size-4 shrink-0 text-jade" />
                <span>{t("home.hero.privacy")}</span>
              </p>
              <a href="#account-safety" className="inline-flex items-center gap-2 transition hover:text-white">
                <CheckCircleIcon className="size-4 shrink-0 text-jade" />
                <span>{t("home.hero.accountSafe")}</span>
              </a>
            </div>
          </div>

          <figure style={{ "--d": "420ms" } as CSSProperties} className="rise mx-auto mt-8 max-w-6xl">
            <Carousel />
          </figure>
        </section>

        <MultiSession />

        <section data-toc={t("toc.home.proof")} id="evaluation-and-proof" aria-labelledby="proof-title" className="scroll-mt-24 pb-24">
          <div className="grid items-center gap-8 rounded-3xl border border-edge bg-gradient-to-br from-slab to-ink p-4 sm:p-8 md:grid-cols-2 md:p-12">
            <div>
              <p className="font-mono text-sm uppercase tracking-widest text-jade">{t("home.proof.eyebrow")}</p>
              <h2 id="proof-title" className="mt-3 text-3xl font-semibold tracking-tight text-white sm:text-4xl">{t("home.proof.title")}</h2>
              <p className="mt-3 leading-relaxed text-slate-400">
                {t("home.proof.text")}
              </p>
              <a href={href("/evaluation-and-proof/")} className="mt-6 inline-flex items-center gap-2 text-sm font-medium text-jade underline decoration-jade/40 underline-offset-4 transition hover:text-emerald-300">
                {t("home.proof.cta")} →
              </a>
            </div>
            <a href={href("/evaluation-and-proof/")} className="block overflow-hidden rounded-2xl border border-emerald-500/40 shadow-[0_24px_80px_-28px_#10b981] transition hover:border-emerald-400/70">
              <img src="/evaluation-and-proof.webp" alt={t("proof.hero.imageAlt")} width={1344} height={756} loading="lazy" className="w-full" />
            </a>
          </div>
        </section>

        <section data-toc={t("toc.home.rust")} id="powered-by-rust" aria-labelledby="speed" className="scroll-mt-24 pb-24">
          <div className="grid items-center gap-8 rounded-3xl border border-edge bg-gradient-to-br from-slab to-ink p-4 sm:p-8 md:grid-cols-2 md:p-12">
            <div>
              <p className="font-mono text-sm uppercase tracking-widest text-jade">{t("home.speed.eyebrow")}</p>
              <h2 id="speed" className="mt-3 text-3xl font-semibold tracking-tight text-white sm:text-4xl">{t("home.speed.title")}</h2>
              <p className="mt-3 leading-relaxed text-slate-400">
                {t("home.speed.text")}
              </p>
              <dl className="mt-8 grid grid-cols-3 gap-3 text-center">
                {[
                  ["100%", "Rust"],
                  ["0", "Electron"],
                  ["GPU", t("home.speed.rendered")],
                ].map(([v, l]) => (
                  <div key={l} className="rounded-xl border border-edge bg-ink/60 p-3 sm:p-4">
                    <dt className="text-sm text-slate-400">{l}</dt>
                    <dd className="mt-1 text-2xl font-semibold text-jade">{v}</dd>
                  </div>
                ))}
              </dl>
            </div>
            <SpeedCharts />
          </div>
        </section>

        <section data-toc={t("toc.home.agents")} id="why" className="scroll-mt-24 pb-24">
          <h2 className="mx-auto max-w-3xl text-center text-3xl font-semibold tracking-tight text-white sm:text-4xl">{t("home.why.title")}</h2>
          <p className="mx-auto mt-3 max-w-2xl text-center text-slate-400">
            {t("home.why.text")}
          </p>
          <div className="mt-12 grid gap-px overflow-hidden rounded-2xl border border-edge bg-edge md:grid-cols-2">
            {pillars.map(([title, d, Icon]) => (
              <article key={title} className="bg-ink p-5 sm:p-8">
                <div className="flex items-center gap-3.5">
                  <span className="flex size-10 shrink-0 items-center justify-center rounded-xl border border-jade-deep/50 bg-jade/10 text-jade">
                    <Icon />
                  </span>
                  <h3 className="text-xl font-semibold text-white">{title}</h3>
                </div>
                <p className="mt-4 leading-relaxed text-slate-400">{d}</p>
              </article>
            ))}
          </div>
        </section>

        <section data-toc={t("toc.home.features")} className="pb-24" aria-labelledby="features">
          <h2 id="features" className="text-3xl font-semibold tracking-tight text-white">{t("home.features.title")}</h2>
          <p className="mt-3 max-w-2xl text-slate-400">
            {t("home.features.text")}
          </p>
          <dl className="mt-10 divide-y divide-edge border-y border-edge">
            {features.map(([title, d, Icon, page]) => (
              <div key={title} className="grid gap-1.5 py-5 sm:grid-cols-12 sm:items-baseline sm:gap-8">
                <dt className="flex items-center gap-3 font-medium text-white sm:col-span-4">
                  <span className="flex size-7 shrink-0 items-center justify-center border border-jade-deep/50 bg-jade/10 text-jade">
                    <Icon />
                  </span>
                  {page ? (
                    <a href={href(page)} className="underline decoration-jade/40 underline-offset-4 hover:text-jade">{title}</a>
                  ) : (
                    <span>{title}</span>
                  )}
                </dt>
                <dd className="text-sm leading-relaxed text-slate-400 sm:col-span-8 sm:text-base">{d}</dd>
              </div>
            ))}
          </dl>
        </section>

        <section data-toc={t("toc.home.accountSafety")} id="account-safety" aria-labelledby="account-safety-title" className="scroll-mt-24 pb-24">
          <div className="rounded-3xl border border-edge bg-gradient-to-br from-slab to-ink p-4 sm:p-8 md:p-12">
            <p className="font-mono text-sm uppercase tracking-widest text-jade">{t("home.accountSafety.eyebrow")}</p>
            <h2 id="account-safety-title" className="mt-3 text-3xl font-semibold tracking-tight text-white">{t("home.accountSafety.title")}</h2>
            <p className="mt-3 max-w-3xl text-slate-400">{t("home.accountSafety.intro")}</p>
            <div className="mt-8 grid gap-4 md:grid-cols-2">
              {ACCOUNT_SAFETY_CARDS.map((key) => (
                <div key={key} className="rounded-2xl border border-edge bg-ink/70 p-5">
                  <div className="flex items-center gap-2.5">
                    <CheckCircleIcon className="size-5 shrink-0 text-jade" />
                    <h3 className="font-medium text-white">{t(`home.accountSafety.cards.${key}.title`)}</h3>
                  </div>
                  <p className="mt-2.5 text-sm leading-relaxed text-slate-400">{t(`home.accountSafety.cards.${key}.text`)}</p>
                </div>
              ))}
            </div>
            <div className="mt-6 rounded-2xl border border-jade-deep/50 bg-jade/5 p-5 sm:p-6">
              <h3 className="font-medium text-white">{t("home.accountSafety.example.title")}</h3>
              <p className="mt-2 text-sm leading-relaxed text-slate-300 sm:text-base">
                <Trans
                  i18nKey="home.accountSafety.example.prohibits"
                  components={{ terms: <a href="https://antigravity.google/terms/" target="_blank" rel="noopener noreferrer" className="text-jade transition hover:text-emerald-300" /> }}
                />
              </p>
              <p className="mt-3 text-sm leading-relaxed text-slate-300 sm:text-base">
                <Trans i18nKey="home.accountSafety.example.permits" components={{ code: <code className="font-mono" /> }} />
              </p>
              <p className="mt-3 text-sm leading-relaxed text-slate-400">
                <Trans
                  i18nKey="home.accountSafety.example.verify"
                  components={{ repo: <a href={REPO} rel="noopener" className="text-jade transition hover:text-emerald-300" /> }}
                />
              </p>
            </div>
          </div>
        </section>

        <section data-toc={t("toc.home.install")} id="install" className="scroll-mt-24 pb-24">
          <div className="rounded-3xl border border-edge bg-gradient-to-br from-slab to-ink p-4 sm:p-8 md:p-12">
            <h2 className="flex flex-wrap items-center gap-3 text-3xl font-semibold tracking-tight text-white">
              <TerminalIcon className="size-7 text-jade" /> {t("home.install.title")}
              <span className="rounded-full border border-jade-deep/60 bg-jade/15 px-3 py-0.5 font-mono text-xs font-medium tracking-normal text-jade">{t("home.install.recommended")}</span>
            </h2>
            <p className="mt-3 text-slate-400">{t("home.install.text")}</p>
            <div className="mt-6 space-y-3">
              <div>
                <div className="mb-1.5 font-mono text-xs text-slate-400">macOS &amp; Linux</div>
                <div className="flex items-center gap-3 rounded-xl border border-jade-deep bg-ink p-4">
                  <code className="min-w-0 flex-1 overflow-x-auto whitespace-nowrap font-mono text-sm text-emerald-200">$ {INSTALL}</code>
                  <Copy text={INSTALL} />
                </div>
              </div>
              <div>
                <div className="mb-1.5 font-mono text-xs text-slate-400">Windows (PowerShell)</div>
                <div className="flex items-center gap-3 rounded-xl border border-edge bg-ink p-4">
                  <code className="min-w-0 flex-1 overflow-x-auto whitespace-nowrap font-mono text-sm text-emerald-200">PS&gt; {INSTALL_WIN}</code>
                  <Copy text={INSTALL_WIN} />
                </div>
              </div>
            </div>
            <p className="mt-4 text-sm text-slate-400">
              <Trans i18nKey="home.install.requires" components={{ code: <code className="font-mono" /> }} />
            </p>

            <div id="download" className="mt-8 scroll-mt-24 border-t border-edge pt-8">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <h3 className="flex items-center gap-2.5 text-xl font-semibold text-white">
                  <DownloadIcon className="size-5 text-slate-400" /> {t("home.install.orDownload")}
                </h3>
                <a href={RELEASES} className="flex items-center gap-2 rounded-lg border border-edge px-3.5 py-1.5 text-sm font-medium text-slate-200 transition hover:border-slate-500 hover:text-white">
                  <GitHubIcon className="size-4" /> {t("home.install.allReleases")}
                </a>
              </div>
              <p className="mt-2 text-slate-400">{t("home.install.builds")}</p>
              <div className="mt-5 rounded-2xl border border-amber-500/35 bg-amber-500/[0.06] p-5">
                <div className="flex items-start gap-3">
                  <AlertIcon className="mt-0.5 size-5 shrink-0 text-amber-400" />
                  <div>
                    <div className="text-sm font-semibold text-amber-200">{t("home.install.unsignedTitle")}</div>
                    <p className="mt-1 text-sm text-slate-300">
                      <Trans i18nKey="home.install.unsignedHint" components={{ install: <a href="#install" className="font-medium text-jade underline decoration-jade/40 underline-offset-4 transition hover:text-emerald-300" /> }} />
                    </p>
                  </div>
                </div>
                <div className="mt-4 grid gap-3 sm:grid-cols-2">
                  <div className="rounded-xl border border-edge/80 bg-ink/80 p-4">
                    <div className="flex items-center gap-2 text-sm font-semibold text-white"><AppleIcon className="size-4 text-slate-200" /> macOS (Xade.app)</div>
                    <ol className="mt-2.5 list-decimal space-y-1.5 pl-5 text-sm leading-relaxed text-slate-300 marker:text-amber-400/80">
                      <li className="pl-1"><Trans i18nKey="home.install.unsignedMac1" components={{ strong: <strong className="font-medium text-white" /> }} /></li>
                      <li className="pl-1"><Trans i18nKey="home.install.unsignedMac2" components={{ strong: <strong className="font-medium text-white" /> }} /></li>
                      <li className="pl-1"><Trans i18nKey="home.install.unsignedMac3" components={{ strong: <strong className="font-medium text-white" /> }} /></li>
                    </ol>
                  </div>
                  <div className="rounded-xl border border-edge/80 bg-ink/80 p-4">
                    <div className="flex items-center gap-2 text-sm font-semibold text-white"><WindowsIcon className="size-4 text-slate-200" /> Windows (xade.exe)</div>
                    <ol className="mt-2.5 list-decimal space-y-1.5 pl-5 text-sm leading-relaxed text-slate-300 marker:text-amber-400/80">
                      <li className="pl-1"><Trans i18nKey="home.install.unsignedWin1" components={{ strong: <strong className="font-medium text-white" /> }} /></li>
                      <li className="pl-1"><Trans i18nKey="home.install.unsignedWin2" components={{ strong: <strong className="font-medium text-white" /> }} /></li>
                    </ol>
                  </div>
                </div>
              </div>
              <div className="mt-5 grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
                {downloads.map(([os, arch, file]) => (
                  <a key={file} href={`${REPO}/releases/latest/download/${file}`} onClick={(e) => setDownloadUrl(e.currentTarget.href)} className="group rounded-xl border border-edge bg-ink/60 p-5 transition hover:border-jade">
                    <div className="flex items-center gap-3 text-white">
                      {os === "macOS" ? <AppleIcon /> : os === "Windows" ? <WindowsIcon /> : <LinuxIcon />}
                      <span className="text-lg font-semibold">{os}</span>
                    </div>
                    <div className="mt-1 text-sm text-slate-400">{arch}</div>
                    <div className="mt-4 font-mono text-xs text-slate-400 group-hover:text-jade">{file} ↓</div>
                  </a>
                ))}
              </div>
            </div>
          </div>
        </section>

        <section data-toc={t("toc.home.faq")} id="faq" className="scroll-mt-24 pb-24" aria-labelledby="faq-title">
          <h2 id="faq-title" className="text-3xl font-semibold tracking-tight text-white">{t("home.faq.title")}</h2>
          <div className="mt-8 divide-y divide-edge rounded-2xl border border-edge">
            {faq.map(([q, a]) => (
              <details key={q} className="group p-4 sm:p-6" open>
                <summary className="cursor-pointer list-none text-lg font-medium text-white">
                  <h3 className="inline">{q}</h3>
                </summary>
                <p className="mt-2 leading-relaxed text-slate-400">{a}</p>
              </details>
            ))}
          </div>
          <p className="mt-4 text-sm text-slate-400">
            <Trans i18nKey="home.faq.t3" components={{ t3: <a href={href("/t3-code-alternative/")} className="underline hover:text-white" /> }} />
          </p>
          <script
            type="application/ld+json"
            dangerouslySetInnerHTML={{
              __html: JSON.stringify({
                "@context": "https://schema.org",
                "@type": "FAQPage",
                mainEntity: faq.map(([q, a]) => ({ "@type": "Question", name: q, acceptedAnswer: { "@type": "Answer", text: a } })),
              }),
            }}
          />
        </section>

        <section data-toc={t("toc.home.openSource")} className="pb-24" aria-label={t("home.openSource.label")}>
          <div className="grid items-center gap-6 overflow-hidden rounded-3xl border border-edge bg-gradient-to-br from-slab to-ink p-4 sm:p-8 md:grid-cols-2 md:p-12">
            <div>
              <h2 className="text-3xl font-semibold tracking-tight text-white">{t("home.openSource.title")}</h2>
              <p className="mt-3 text-slate-400">{t("home.openSource.text")}</p>
              <div className="mt-6 flex flex-wrap gap-3">
                <a href={REPO} rel="noopener" className="flex items-center gap-2 rounded-lg bg-jade px-5 py-2.5 text-sm font-semibold text-ink transition hover:bg-emerald-300">
                  <GitHubIcon /> {t("home.openSource.viewOnGithub")}
                </a>
                <a href={`${REPO}/issues`} className="rounded-lg border border-edge px-5 py-2.5 text-sm font-semibold text-white transition hover:border-slate-500">{t("home.openSource.reportIssue")}</a>
              </div>
            </div>
            <img src="/xade-matrix.gif" alt="Xade Code logo assembling from falling jade matrix code" width={480} height={480} loading="lazy" decoding="async" className="mx-auto aspect-square w-full max-w-xs rounded-3xl" />
          </div>
        </section>
      </main>

      <ThanksModal url={downloadUrl} onClose={() => setDownloadUrl(null)} />
      <Footer />
      <ScrollArrows />
    </div>
  );
}
