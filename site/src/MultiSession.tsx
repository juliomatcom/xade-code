import { useTranslation } from "react-i18next";
import { REPO } from "./Layout";
import TeamFlow from "./TeamFlow";
import { href } from "./i18n";

// The home page's Teams section: the Teams page's headline and animation, then four short points.
const points = ["pick", "talk", "share", "charge"] as const;

export default function MultiSession() {
  const { t } = useTranslation();

  return (
    <section data-toc={t("toc.home.teams")} id="multi-session" aria-labelledby="multi-session-title" className="scroll-mt-24 pb-24">
      <div className="mx-auto max-w-3xl text-center">
        <p className="font-mono text-sm uppercase tracking-[0.2em] text-jade">{t("multi.eyebrow")}</p>
        <h2 id="multi-session-title" className="mt-3 text-balance text-4xl font-bold tracking-tight text-white sm:text-5xl">
          {t("teams.hero.heading")}{" "}
          <span className="block bg-gradient-to-r from-emerald-300 to-cyan-400 bg-clip-text text-transparent">{t("teams.hero.headingAccent")}</span>
        </h2>
        <p className="mx-auto mt-4 max-w-2xl text-balance text-lg text-slate-400">{t("teams.hero.intro")}</p>
      </div>

      <div className="mt-10">
        <TeamFlow />
      </div>

      <ul className="mt-10 grid gap-x-8 gap-y-7 sm:grid-cols-2 lg:grid-cols-4">
        {points.map((id) => (
          <li key={id} className="border-t-2 border-jade-deep/70 pt-4">
            <h3 className="font-semibold text-white">{t(`multi.steps.${id}.title`)}</h3>
            <p className="mt-2 text-sm leading-relaxed text-slate-400">{t(`multi.steps.${id}.text`)}</p>
          </li>
        ))}
      </ul>

      <div className="mt-8 flex flex-wrap items-center justify-center gap-x-6 gap-y-2 text-sm text-slate-400">
        <span>{t("multi.openWith")}</span>
        <a href={href("/teams/")} className="font-medium text-jade underline decoration-jade/40 underline-offset-4 hover:text-emerald-300">{t("multi.teamsLink")}</a>
        <a href={href("/shared-memory/")} className="font-medium text-jade underline decoration-jade/40 underline-offset-4 hover:text-emerald-300">{t("multi.memoryLink")}</a>
        <a href={`${REPO}/blob/main/docs/teams.md`} rel="noopener" className="underline underline-offset-4 hover:text-white">{t("multi.guideLink")}</a>
      </div>
    </section>
  );
}
