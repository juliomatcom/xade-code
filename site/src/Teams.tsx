import { useTranslation } from "react-i18next";
import { Footer, GitHubIcon, Header, REPO, TeamsIcon } from "./Layout";
import Backdrop from "./Backdrop";
import MarkdownBlock from "./MarkdownBlock";
import { docsUrl, example, manage, questions, rows, steps, workflow } from "./teamsContent";
import { href } from "./i18n";

function TeamContrastFigure() {
  const { t } = useTranslation();
  const layers = [
    ["01", "instructions"],
    ["02", "roster"],
    ["03", "memory"],
    ["04", "prompt"],
  ] as const;
  const today = ["window", "roles", "amnesia"] as const;

  return (
    <figure className="mt-10 overflow-hidden rounded-2xl border border-edge bg-ink/85">
      <div className="grid divide-y divide-edge lg:grid-cols-2 lg:divide-x lg:divide-y-0">
        <div className="p-6 sm:p-8">
          <p className="pb-5 font-mono text-sm uppercase tracking-widest text-slate-500">{t("teams.figure.todayTitle")}</p>
          <ul className="space-y-4 text-sm leading-relaxed text-slate-400">
            {today.map((id) => (
              <li key={id} className="border-l border-edge pl-4">
                <span className="block font-medium text-slate-200">{t(`teams.figure.today.${id}.title`)}</span>
                {t(`teams.figure.today.${id}.text`)}
              </li>
            ))}
          </ul>
        </div>

        <div className="bg-slab/35 p-6 sm:p-8">
          <p className="pb-5 font-mono text-sm uppercase tracking-widest text-jade">{t("teams.figure.teamTitle")}</p>
          <ol className="divide-y divide-edge/80 border-t border-edge/80">
            {layers.map(([num, id]) => (
              <li key={num} className="flex items-start gap-4 py-3.5 first:pt-3.5 last:pb-0">
                <span className="font-mono text-base font-semibold tabular-nums text-jade">{num}</span>
                <div className="min-w-0 text-sm leading-relaxed">
                  <span className="font-medium text-white">{t(`teams.figure.layers.${id}.title`)}</span>
                  <p className="mt-0.5 text-slate-400">{t(`teams.figure.layers.${id}.text`)}</p>
                </div>
              </li>
            ))}
          </ol>
        </div>
      </div>
      <figcaption className="border-t border-edge bg-slab/50 px-6 py-3 text-center text-xs text-slate-400">
        {t("teams.figure.caption")}
      </figcaption>
    </figure>
  );
}

export default function Teams() {
  const { t } = useTranslation();
  return (
    <div className="relative overflow-x-clip">
      <Backdrop />
      <Header />
      <main className="relative mx-auto max-w-6xl px-3 sm:px-6">
        <section data-toc={t("toc.teams.hero")} className="relative pb-4 pt-8 text-center md:pb-4 md:pt-12">
          <p className="mb-5 inline-flex items-center justify-center gap-2.5 font-mono text-base font-medium uppercase tracking-[0.2em] text-jade sm:text-xl">
            <TeamsIcon className="size-5 sm:size-6" />
            <span>{t("teams.hero.eyebrow")}</span>
          </p>
          <h1 className="mx-auto max-w-2xl text-balance text-4xl font-semibold leading-[1.08] tracking-tight text-white sm:text-6xl">
            {t("teams.hero.heading")}{" "}
            <span className="bg-gradient-to-r from-emerald-300 to-jade-deep bg-clip-text text-transparent">{t("teams.hero.headingAccent")}</span>
          </h1>
          <p className="mx-auto mt-6 max-w-5xl text-balance text-lg text-slate-300">{t("teams.hero.intro")}</p>
          <div className="mt-8 flex flex-wrap justify-center gap-3">
            <a href={href("/#install")} className="rounded-lg bg-jade-deep px-6 py-3 text-sm font-semibold text-white shadow-[0_6px_22px_rgb(0_0_0/0.65)] ring-1 ring-emerald-400/40 transition hover:bg-emerald-600">{t("teams.hero.cta")}</a>
            <a href={REPO} rel="noopener" className="flex items-center gap-2 rounded-lg border border-edge bg-ink/85 px-6 py-3 text-sm font-semibold text-white shadow-[0_6px_22px_rgb(0_0_0/0.65)] transition hover:border-slate-500">
              <GitHubIcon /> {t("teams.hero.github")}
            </a>
          </div>
        </section>

        <section className="pb-20" aria-label={t("teams.figure.label")}>
          <TeamContrastFigure />
          <div className="mt-14 grid items-start gap-8 lg:grid-cols-[1.45fr_1fr]">
            <MarkdownBlock title={example.title} code={example.file} />
            <div>
              <h3 className="text-base font-semibold text-white">{t("teams.manageTitle")}</h3>
              <dl className="mt-3 divide-y divide-edge border-t border-edge">
                {manage.map((id) => (
                  <div key={id} className="py-3.5">
                    <dt className="text-sm font-medium text-emerald-200">{t(`teams.manage.${id}.what`)}</dt>
                    <dd className="mt-1 text-sm leading-relaxed text-slate-400">{t(`teams.manage.${id}.how`)}</dd>
                  </div>
                ))}
              </dl>
            </div>
          </div>
          <dl className="mt-14 grid gap-x-10 divide-y divide-edge border-y border-edge md:grid-cols-2">
            {steps.map((id) => (
              <div key={id} className="py-5">
                <dt className="text-base font-semibold text-white">{t(`teams.steps.${id}.title`)}</dt>
                <dd className="mt-1.5 text-sm leading-relaxed text-slate-400">{t(`teams.steps.${id}.text`)}</dd>
              </div>
            ))}
          </dl>
        </section>

        <section data-toc={t("toc.teams.workflow")} className="pb-20" aria-labelledby="workflow">
          <h2 id="workflow" className="text-3xl font-semibold tracking-tight text-white">{t("teams.workflow.title")}</h2>
          <p className="mt-3 max-w-2xl leading-relaxed text-slate-400">{t("teams.workflow.intro")}</p>
          <dl className="mt-8 grid gap-x-10 divide-y divide-edge border-y border-edge md:grid-cols-2">
            {workflow.map((id) => (
              <div key={id} className="py-5">
                <dt className="text-base font-semibold text-white">{t(`teams.workflow.items.${id}.title`)}</dt>
                <dd className="mt-1.5 text-sm leading-relaxed text-slate-400">{t(`teams.workflow.items.${id}.text`)}</dd>
              </div>
            ))}
          </dl>
        </section>

        <section data-toc={t("toc.teams.keeps")} className="pb-20" aria-labelledby="keeps">
          <h2 id="keeps" className="text-3xl font-semibold tracking-tight text-white">{t("teams.table.title")}</h2>
          <div className="mt-8 overflow-x-auto rounded-2xl border border-edge bg-ink/85">
            <table className="w-full min-w-[36rem] text-left text-sm leading-relaxed">
              <thead className="bg-slab text-white">
                <tr>
                  {(["item", "saved", "notes"] as const).map((column) => (
                    <th key={column} scope="col" className="p-4 font-semibold">{t(`teams.table.${column}`)}</th>
                  ))}
                </tr>
              </thead>
              <tbody className="divide-y divide-edge">
                {rows.map(({ id, saved }) => (
                  <tr key={id} className="align-top">
                    <th scope="row" className="p-4 font-medium text-white">{t(`teams.table.rows.${id}.item`)}</th>
                    <td className={`p-4 ${saved ? "text-jade" : "text-slate-400"}`}>{saved ? t("teams.table.yes") : t("teams.table.no")}</td>
                    <td className="p-4 text-slate-400">{t(`teams.table.rows.${id}.note`)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>

        <section data-toc={t("toc.teams.memory")} className="mb-20 border-y border-edge py-12" aria-labelledby="memory-link">
          <div className="grid items-center gap-10 lg:grid-cols-[1.2fr_1fr]">
            <div>
              <p className="font-mono text-sm uppercase tracking-widest text-jade">{t("teams.memoryLink.eyebrow")}</p>
              <h2 id="memory-link" className="mt-2 text-2xl font-semibold tracking-tight text-white">{t("teams.memoryLink.title")}</h2>
              <p className="mt-3 max-w-xl text-sm leading-relaxed text-slate-400">{t("teams.memoryLink.body")}</p>
              <div className="mt-6 flex flex-wrap items-center gap-6 text-sm">
                <a href={href("/shared-memory/")} className="font-medium text-jade underline decoration-jade/40 underline-offset-4 hover:text-emerald-300">{t("teams.memoryLink.link")} →</a>
                <a href={docsUrl} rel="noopener" className="text-slate-300 underline underline-offset-4 hover:text-white">{t("teams.memoryLink.guide")}</a>
              </div>
            </div>
            <dl className="divide-y divide-edge border-y border-edge font-mono text-xs">
              {[
                ["global.md", t("teams.memoryLink.global"), "4 KB"],
                ["workspace.md", t("teams.memoryLink.workspace"), "4 KB"],
                ["team.md", t("teams.memoryLink.team"), "4 KB"],
              ].map(([file, scope, cap]) => (
                <div key={file} className="flex items-center justify-between gap-4 py-3">
                  <dt className={file === "team.md" ? "font-semibold text-jade" : "text-slate-200"}>{file}</dt>
                  <dd className="flex items-center gap-4 text-slate-400">
                    <span>{scope}</span>
                    <span className="text-slate-500">{cap}</span>
                  </dd>
                </div>
              ))}
            </dl>
          </div>
        </section>

        <section data-toc={t("toc.teams.questions")} className="pb-20" aria-labelledby="questions">
          <h2 id="questions" className="text-3xl font-semibold tracking-tight text-white">{t("teams.faq.title")}</h2>
          <div className="mt-8 divide-y divide-edge rounded-2xl border border-edge bg-ink/85">
            {questions.map((id) => (
              <article key={id} className="p-6">
                <h3 className="text-lg font-medium text-white">{t(`teams.faq.items.${id}.q`)}</h3>
                <p className="mt-2 leading-relaxed text-slate-400">{t(`teams.faq.items.${id}.a`)}</p>
              </article>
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
      </main>
      <Footer />
    </div>
  );
}
