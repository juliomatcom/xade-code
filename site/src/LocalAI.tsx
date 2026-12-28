import { useTranslation } from "react-i18next";
import { Footer, GitHubIcon, Header, REPO } from "./Layout";
import Backdrop from "./Backdrop";
import { href } from "./i18n";

const steps = ["open", "install", "start"] as const;

const fits = [
  ["compatible", "text-jade"],
  ["slower", "text-amber-300"],
  ["tooLarge", "text-slate-400"],
] as const;

const hardware = ["Apple Silicon", "NVIDIA", "AMD", "CPU"];

const limits = ["oneModel", "platforms", "safety", "hardware"] as const;

const questions = ["what", "leave", "models", "fit", "mix", "platforms"] as const;

export default function LocalAI() {
  const { t } = useTranslation();
  return (
    <div className="relative overflow-x-clip">
      <Backdrop />
      <Header />
      <main className="relative mx-auto max-w-6xl px-3 sm:px-6">
        <section data-toc={t("toc.localAi.hero")} className="relative pb-4 pt-8 text-center md:pb-4 md:pt-12">
          <p className="mb-5 font-mono text-base font-medium uppercase tracking-[0.2em] text-jade sm:text-xl">{t("localAi.hero.eyebrow")}</p>
          <h1 className="mx-auto max-w-4xl text-balance text-4xl font-semibold leading-[1.08] tracking-tight text-white sm:text-6xl">
            {t("localAi.hero.heading")}{" "}
            <span className="bg-gradient-to-r from-emerald-300 to-jade-deep bg-clip-text text-transparent">{t("localAi.hero.headingAccent")}</span>
          </h1>
          <p className="mx-auto mt-6 max-w-5xl text-balance text-lg text-slate-300">{t("localAi.hero.intro")}</p>
          <div className="mt-8 flex flex-wrap justify-center gap-3">
            <a href={href("/#install")} className="rounded-lg bg-jade-deep px-6 py-3 text-sm font-semibold text-white shadow-[0_6px_22px_rgb(0_0_0/0.65)] ring-1 ring-emerald-400/40 transition hover:bg-emerald-600">{t("localAi.hero.cta")}</a>
            <a href={REPO} rel="noopener" className="flex items-center gap-2 rounded-lg border border-edge bg-ink/85 px-6 py-3 text-sm font-semibold text-white shadow-[0_6px_22px_rgb(0_0_0/0.65)] transition hover:border-slate-500">
              <GitHubIcon /> {t("localAi.hero.github")}
            </a>
          </div>
        </section>

        <section data-toc={t("toc.localAi.how")} className="pb-20" aria-labelledby="how">
          <h2 id="how" className="text-3xl font-semibold tracking-tight text-white">{t("localAi.how.title")}</h2>
          <ol className="mt-8 grid gap-px overflow-hidden rounded-2xl border border-edge bg-edge md:grid-cols-3">
            {steps.map((id, n) => (
              <li key={id} className="bg-ink p-6 sm:p-8">
                <span className="font-mono text-base font-semibold tabular-nums text-jade">{`0${n + 1}`}</span>
                <h3 className="mt-2 text-lg font-semibold text-white">{t(`localAi.how.steps.${id}.title`)}</h3>
                <p className="mt-2 text-sm leading-relaxed text-slate-400">{t(`localAi.how.steps.${id}.text`)}</p>
              </li>
            ))}
          </ol>
        </section>

        <section data-toc={t("toc.localAi.hardware")} className="pb-20" aria-labelledby="hardware">
          <div className="grid items-start gap-10 lg:grid-cols-2">
            <div>
              <p className="font-mono text-sm uppercase tracking-widest text-jade">{t("localAi.hardware.eyebrow")}</p>
              <h2 id="hardware" className="mt-2 text-3xl font-semibold tracking-tight text-white">{t("localAi.hardware.title")}</h2>
              <p className="mt-3 text-sm leading-relaxed text-slate-400">
                {t("localAi.hardware.body")}
              </p>
              <ul aria-label={t("localAi.hardware.detected")} className="mt-5 flex flex-wrap gap-2 font-mono text-xs">
                {hardware.map((h) => (
                  <li key={h} className="rounded-md border border-edge bg-ink/85 px-3 py-1.5 text-slate-300">{h}</li>
                ))}
              </ul>
            </div>
            <dl className="divide-y divide-edge rounded-2xl border border-edge bg-ink/85">
              {fits.map(([id, tone]) => (
                <div key={id} className="flex items-baseline justify-between gap-6 p-5">
                  <dt className={`font-mono text-sm font-semibold ${tone}`}>{t(`localAi.hardware.fits.${id}.state`)}</dt>
                  <dd className="text-right text-sm text-slate-400">{t(`localAi.hardware.fits.${id}.text`)}</dd>
                </div>
              ))}
            </dl>
          </div>
        </section>

        <section data-toc={t("toc.localAi.gguf")} className="mb-20 border-y border-edge py-12" aria-labelledby="gguf">
          <div className="grid items-center gap-10 lg:grid-cols-[1.2fr_1fr]">
            <div>
              <p className="font-mono text-sm uppercase tracking-widest text-jade">{t("localAi.gguf.eyebrow")}</p>
              <h2 id="gguf" className="mt-2 text-2xl font-semibold tracking-tight text-white">{t("localAi.gguf.title")}</h2>
              <p className="mt-3 max-w-xl text-sm leading-relaxed text-slate-400">
                {t("localAi.gguf.body")}
              </p>
            </div>
            <dl className="divide-y divide-edge border-y border-edge font-mono text-xs">
              {[
                ["owner/repo", t("localAi.gguf.repoNote")],
                ["https://huggingface.co/…", t("localAi.gguf.urlNote")],
              ].map(([what, note]) => (
                <div key={what} className="flex items-center justify-between gap-4 py-3">
                  <dt className="text-jade">{what}</dt>
                  <dd className="text-slate-400">{note}</dd>
                </div>
              ))}
            </dl>
          </div>
        </section>

        <section data-toc={t("toc.localAi.hybrid")} className="pb-20" aria-labelledby="hybrid">
          <div className="grid gap-px overflow-hidden rounded-2xl border border-edge bg-edge md:grid-cols-2">
            <article className="bg-ink p-6 sm:p-8">
              <p className="font-mono text-sm uppercase tracking-widest text-jade">{t("localAi.hybrid.eyebrow")}</p>
              <h2 id="hybrid" className="mt-2 text-2xl font-semibold tracking-tight text-white">{t("localAi.hybrid.title")}</h2>
              <p className="mt-3 text-sm leading-relaxed text-slate-400">
                {t("localAi.hybrid.body")}
              </p>
              <p className="mt-4 text-sm">
                <a href={href("/teams/")} className="font-medium text-jade underline decoration-jade/40 underline-offset-4 hover:text-emerald-300">{t("localAi.hybrid.teamsLink")}</a>
              </p>
            </article>
            <article className="bg-ink p-6 sm:p-8">
              <p className="font-mono text-sm uppercase tracking-widest text-jade">{t("localAi.hybrid.privateEyebrow")}</p>
              <h2 className="mt-2 text-2xl font-semibold tracking-tight text-white">{t("localAi.hybrid.privateTitle")}</h2>
              <p className="mt-3 text-sm leading-relaxed text-slate-400">
                {t("localAi.hybrid.privateBody")}
              </p>
            </article>
          </div>
        </section>

        <section data-toc={t("toc.localAi.limits")} className="pb-20" aria-labelledby="limits">
          <h2 id="limits" className="text-3xl font-semibold tracking-tight text-white">{t("localAi.limits.title")}</h2>
          <dl className="mt-8 grid gap-x-10 divide-y divide-edge border-y border-edge md:grid-cols-2">
            {limits.map((id) => (
              <div key={id} className="py-5">
                <dt className="text-base font-semibold text-white">{t(`localAi.limits.items.${id}.title`)}</dt>
                <dd className="mt-1.5 text-sm leading-relaxed text-slate-400">{t(`localAi.limits.items.${id}.text`)}</dd>
              </div>
            ))}
          </dl>
        </section>

        <section data-toc={t("toc.localAi.questions")} className="pb-20" aria-labelledby="questions">
          <h2 id="questions" className="text-3xl font-semibold tracking-tight text-white">{t("localAi.faq.title")}</h2>
          <div className="mt-8 divide-y divide-edge rounded-2xl border border-edge bg-ink/85">
            {questions.map((id) => (
              <article key={id} className="p-6">
                <h3 className="text-lg font-medium text-white">{t(`localAi.faq.items.${id}.q`)}</h3>
                <p className="mt-2 leading-relaxed text-slate-400">{t(`localAi.faq.items.${id}.a`)}</p>
              </article>
            ))}
          </div>
          <script
            type="application/ld+json"
            dangerouslySetInnerHTML={{
              __html: JSON.stringify({
                "@context": "https://schema.org",
                "@type": "FAQPage",
                mainEntity: questions.map((id) => ({ "@type": "Question", name: t(`localAi.faq.items.${id}.q`), acceptedAnswer: { "@type": "Answer", text: t(`localAi.faq.items.${id}.a`) } })),
              }),
            }}
          />
        </section>

        <section data-toc={t("toc.localAi.cta")} className="mb-20 rounded-2xl border border-edge bg-ink/85 px-6 py-12 text-center" aria-labelledby="cta">
          <h2 id="cta" className="text-3xl font-semibold tracking-tight text-white">{t("localAi.cta.title")}</h2>
          <p className="mx-auto mt-3 max-w-xl text-sm leading-relaxed text-slate-400">{t("localAi.cta.body")}</p>
          <div className="mt-6 flex flex-wrap justify-center gap-3">
            <a href={href("/#install")} className="rounded-lg bg-jade-deep px-6 py-3 text-sm font-semibold text-white shadow-[0_6px_22px_rgb(0_0_0/0.65)] ring-1 ring-emerald-400/40 transition hover:bg-emerald-600">{t("localAi.hero.cta")}</a>
            <a href={REPO} rel="noopener" className="flex items-center gap-2 rounded-lg border border-edge bg-ink/85 px-6 py-3 text-sm font-semibold text-white transition hover:border-slate-500">
              <GitHubIcon /> {t("localAi.hero.github")}
            </a>
          </div>
        </section>
      </main>
      <Footer />
    </div>
  );
}
