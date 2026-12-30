import { useTranslation } from "react-i18next";
import { Footer, GitHubIcon, Header, REPO, TeamsIcon } from "./Layout";
import Backdrop from "./Backdrop";
import { CliRow } from "./Clis";
import TeamFlow from "./TeamFlow";
import { docsUrl, features, lineups, questions } from "./teamsContent";
import { href } from "./i18n";

function Lineup({ members }: { members: (typeof lineups)[number]["members"] }) {
  return (
    <div aria-hidden="true" className="flex h-24 items-end justify-center">
      {members.map((m, i) => (
        <span key={i} className={`relative flex size-14 shrink-0 items-center justify-center rounded-full border-2 bg-[#0b1224] ${i ? "-ml-4" : ""}`} style={{ borderColor: m.color, boxShadow: `0 0 28px -8px ${m.color}`, zIndex: members.length - i }}>
          {m.crown && (
            <svg viewBox="0 0 60 44" className="absolute -top-5 w-8" fill="#fbbf24">
              <path d="M4 36 L2 8 L18 22 L30 2 L42 22 L58 8 L56 36 Z M5 39 H55 V44 H5 Z" />
            </svg>
          )}
          <img src={m.icon} alt="" width={32} height={32} loading="lazy" className="size-8 object-contain" />
        </span>
      ))}
    </div>
  );
}

function CreateButton() {
  const { t } = useTranslation();
  return (
    <a href={href("/#install")} className="rounded-lg bg-jade-deep px-6 py-3 text-sm font-semibold text-white shadow-[0_6px_22px_rgb(0_0_0/0.65)] ring-1 ring-emerald-400/40 transition hover:bg-emerald-600">{t("teams.hero.cta")}</a>
  );
}

export default function Teams() {
  const { t } = useTranslation();
  return (
    <div className="relative overflow-x-clip">
      <Backdrop />
      <Header />
      <main className="relative mx-auto max-w-6xl px-3 sm:px-6">
        <section data-toc={t("toc.teams.hero")} className="pb-24 pt-8 text-center">
          <p className="mb-4 inline-flex items-center justify-center gap-2.5 font-mono text-base font-medium uppercase tracking-[0.2em] text-jade sm:text-xl">
            <TeamsIcon className="size-5 sm:size-6" />
            <span>{t("teams.hero.eyebrow")}</span>
          </p>
          <h1 className="text-balance text-4xl font-semibold leading-[1.08] tracking-tight text-white sm:text-6xl">
            {t("teams.hero.heading")}{" "}
            <span className="bg-gradient-to-r from-emerald-300 to-cyan-400 bg-clip-text text-transparent">{t("teams.hero.headingAccent")}</span>
          </h1>
          <p className="mx-auto mt-5 max-w-2xl text-balance text-lg text-slate-300">{t("teams.hero.intro")}</p>
          <div className="my-6 flex flex-wrap justify-center gap-3">
            <CreateButton />
            <a href={REPO} rel="noopener" className="flex items-center gap-2 rounded-lg border border-edge bg-ink/85 px-6 py-3 text-sm font-semibold text-white transition hover:border-slate-500">
              <GitHubIcon /> {t("teams.hero.github")}
            </a>
          </div>
          <TeamFlow />
        </section>

        <section data-toc={t("toc.teams.lineups")} className="pb-24 text-center" aria-labelledby="lineups">
          <h2 id="lineups" className="text-3xl font-semibold tracking-tight text-white sm:text-4xl">{t("teams.lineups.title")}</h2>
          <ul className="mt-10 grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
            {lineups.map(({ id, members }) => (
              <li key={id} className="rounded-2xl border border-edge bg-ink/85 px-4 pb-6 pt-5 transition hover:-translate-y-1 hover:border-jade-deep">
                <Lineup members={members} />
                <h3 className="mt-5 font-semibold text-white">{t(`teams.lineups.${id}.name`)}</h3>
                <p className="mt-1 text-sm text-slate-400">{t(`teams.lineups.${id}.text`)}</p>
              </li>
            ))}
          </ul>
        </section>

        <section data-toc={t("toc.teams.why")} className="pb-24" aria-labelledby="why">
          <h2 id="why" className="mx-auto max-w-3xl text-balance text-center text-3xl font-semibold tracking-tight text-white sm:text-4xl">{t("teams.why.title")}</h2>
          <p className="mx-auto mt-4 max-w-2xl text-balance text-center text-lg text-slate-400">{t("teams.why.intro")}</p>
          <ul className="mt-10 grid gap-x-10 gap-y-8 sm:grid-cols-2 lg:grid-cols-3">
            {features.map((id) => (
              <li key={id} className="border-t-2 border-jade-deep/70 pt-4">
                <h3 className="text-lg font-semibold text-white">{t(`teams.why.items.${id}.title`)}</h3>
                <p className="mt-2 leading-relaxed text-slate-400">{t(`teams.why.items.${id}.text`)}</p>
              </li>
            ))}
          </ul>
        </section>

        <section data-toc={t("toc.teams.questions")} className="mx-auto max-w-3xl pb-24" aria-labelledby="questions">
          <h2 id="questions" className="text-center text-3xl font-semibold tracking-tight text-white sm:text-4xl">{t("teams.faq.title")}</h2>
          <div className="mt-8 divide-y divide-edge border-y border-edge">
            {questions.map((id) => (
              <details key={id} className="group">
                <summary className="flex cursor-pointer list-none items-center justify-between gap-4 py-4 text-left [&::-webkit-details-marker]:hidden">
                  <h3 className="font-medium text-white">{t(`teams.faq.items.${id}.q`)}</h3>
                  <span aria-hidden="true" className="text-xl text-jade transition group-open:rotate-45">+</span>
                </summary>
                <p className="pb-5 leading-relaxed text-slate-400">{t(`teams.faq.items.${id}.a`)}</p>
              </details>
            ))}
          </div>
          <script
            type="application/ld+json"
            dangerouslySetInnerHTML={{
              __html: JSON.stringify({
                "@context": "https://schema.org",
                "@type": "FAQPage",
                mainEntity: questions.map((id) => ({ "@type": "Question", name: t(`teams.faq.items.${id}.q`), acceptedAnswer: { "@type": "Answer", text: t(`teams.faq.items.${id}.a`) } })),
              }),
            }}
          />
        </section>

        <section data-toc={t("toc.teams.yours")} className="mb-20 border-t border-edge pt-16 text-center" aria-labelledby="yours">
          <h2 id="yours" className="text-balance text-3xl font-semibold tracking-tight text-white sm:text-4xl">{t("teams.yours.title")}</h2>
          <p className="mx-auto mt-4 max-w-xl text-balance text-lg text-slate-400">{t("teams.yours.text")}</p>
          <CliRow swap />
          <div className="mt-8 flex flex-wrap items-center justify-center gap-x-6 gap-y-4 text-sm">
            <CreateButton />
            <a href={docsUrl} rel="noopener" className="text-slate-300 underline underline-offset-4 hover:text-white">{t("teams.yours.guide")}</a>
            <a href={href("/shared-memory/")} className="text-slate-300 underline underline-offset-4 hover:text-white">{t("teams.yours.memory")}</a>
          </div>
        </section>
      </main>
      <Footer />
    </div>
  );
}
