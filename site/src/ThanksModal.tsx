import { useEffect, useRef, type ReactNode } from "react";
import { Trans, useTranslation } from "react-i18next";
import { GitHubIcon, REPO, X_PROFILE } from "./Layout";

function XIcon({ className = "size-5" }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" className={className} fill="currentColor" aria-hidden="true">
      <path d="M18.9 1.15h3.68l-8.04 9.19L24 22.85h-7.41l-5.8-7.58-6.64 7.58H.47l8.6-9.83L0 1.15h7.59l5.24 6.93 6.07-6.93zm-1.29 19.5h2.04L6.49 3.24H4.3l13.31 17.41z" />
    </svg>
  );
}

function Card({ icon, title, desc, cta, url }: { icon: ReactNode; title: string; desc: string; cta: string; url: string }) {
  return (
    <div className="flex flex-col rounded-2xl border border-edge bg-ink/70 p-5">
      <span className="text-white">{icon}</span>
      <h3 className="mt-3 font-semibold text-white">{title}</h3>
      <p className="mt-1 flex-1 text-sm leading-relaxed text-slate-400">{desc}</p>
      <a href={url} target="_blank" rel="noopener" className="mt-4 self-start rounded-lg border border-edge bg-slab px-3.5 py-2 text-sm font-semibold text-white transition hover:border-jade">
        {cta} →
      </a>
    </div>
  );
}

// A page is not told when a download from another origin starts, so this waits long enough for the
// browser's own download popup to have appeared and been seen.
const DELAY_MS = 4000;

// Shown a moment after a download link was followed; `url` is that file, to retry it.
export default function ThanksModal({ url, onClose }: { url: string | null; onClose: () => void }) {
  const { t } = useTranslation();
  const ref = useRef<HTMLDialogElement>(null);

  useEffect(() => {
    if (!url || ref.current?.open) return;
    const id = setTimeout(() => ref.current?.showModal(), DELAY_MS);
    return () => clearTimeout(id);
  }, [url]);

  return (
    <dialog
      ref={ref}
      onClose={onClose}
      // A click on the backdrop lands on the dialog itself.
      onClick={(e) => e.target === e.currentTarget && ref.current?.close()}
      aria-labelledby="thanks-title"
      className="m-auto w-[min(40rem,calc(100%-1.5rem))] rounded-3xl border border-edge bg-slab text-slate-300 shadow-2xl backdrop:bg-black/70 backdrop:backdrop-blur-sm"
    >
      <div className="relative p-5 text-center sm:p-8">
        <button
          type="button"
          onClick={() => ref.current?.close()}
          aria-label={t("home.thanks.close")}
          className="absolute right-3 top-3 flex size-9 items-center justify-center rounded-lg text-xl text-slate-400 transition hover:bg-ink hover:text-white"
        >
          ×
        </button>
        <img src="/logo-matrix.webp" alt="" width={352} height={352} loading="lazy" className="mx-auto size-44" />
        <h2 id="thanks-title" className="mt-4 text-2xl font-bold tracking-tight text-white sm:text-3xl">{t("home.thanks.title")}</h2>
        <p className="mt-2 text-sm text-slate-400">
          <Trans i18nKey="home.thanks.retry" components={{ retry: <a href={url ?? undefined} className="text-slate-200 underline underline-offset-4 hover:text-jade" /> }} />
        </p>
        <div className="mt-6 grid gap-3 text-left sm:grid-cols-2">
          <Card icon={<GitHubIcon />} title={t("home.thanks.star.title")} desc={t("home.thanks.star.desc")} cta={t("home.thanks.star.cta")} url={REPO} />
          <Card icon={<XIcon />} title={t("home.thanks.follow.title")} desc={t("home.thanks.follow.desc")} cta={t("home.thanks.follow.cta")} url={X_PROFILE} />
        </div>
      </div>
    </dialog>
  );
}
