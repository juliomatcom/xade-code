import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import Backdrop from "./Backdrop";
import { APPS, bench, format, measured, times, type MeasureKey } from "./benchmarks";
import { GROUPS } from "./CompareCharts";
import { href } from "./i18n";
import { Footer, GitHubIcon, Header, REPO } from "./Layout";

const TABLE: MeasureKey[] = ["warmStart", "idleMemory", "idleCpu", "streamMemory", "streamCpu", "turns12Memory", "turns30Memory", "typingEmpty", "typingLong", "scrollLong", "sessions1Memory", "sessions3Memory", "sessions5Memory", "cliMemory", "download", "installed"];

const best = (key: MeasureKey) => Math.min(...bench[key].values.filter((v) => v !== null));

/** The benchmark film. It plays muted, and a click pauses or resumes it. */
function Film() {
  const { t } = useTranslation();
  const video = useRef<HTMLVideoElement>(null);
  const [playing, setPlaying] = useState(false);
  useEffect(() => {
    if (!matchMedia("(prefers-reduced-motion: reduce)").matches) video.current?.play().catch(() => {});
  }, []);
  const toggle = () => {
    const v = video.current;
    if (!v) return;
    if (v.paused) v.play().catch(() => {});
    else v.pause();
  };
  return (
    <button type="button" onClick={toggle} aria-label={playing ? t("home.carousel.pause") : t("home.carousel.play")} className="group relative block w-full cursor-pointer overflow-hidden rounded-2xl border border-emerald-500/40 bg-black shadow-[0_30px_120px_-30px_#10b981]">
      <video ref={video} src="/compare/benchmark.mp4" poster="/compare/benchmark.webp" width={1280} height={720} muted loop playsInline preload="metadata" aria-label={t("compare.videoAlt")} onPlay={() => setPlaying(true)} onPause={() => setPlaying(false)} className="aspect-video w-full" />
      {!playing && (
        <span aria-hidden="true" className="absolute left-1/2 top-1/2 flex size-16 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full border border-emerald-400/50 bg-ink/80 text-white">
          <svg className="size-6 translate-x-0.5" viewBox="0 0 24 24" fill="currentColor">
            <polygon points="6 4 20 12 6 20 6 4" />
          </svg>
        </span>
      )}
    </button>
  );
}

// The questions people search for, answered from the same numbers as the charts.
function useFaq() {
  const { t } = useTranslation();
  const [xade, t3, orca] = bench.idleMemory.values.map((v) => format(bench.idleMemory, v!));
  const [xadeStream, t3Stream, orcaStream] = bench.streamMemory.values.map((v) => format(bench.streamMemory, v!));
  const start = bench.warmStart.values.map((v) => format(bench.warmStart, v!));
  const [xadeVersion, t3Version, orcaVersion] = APPS.map((app) => app.version);
  return [
    [t("compare.faq.altQ"), t("compare.faq.altA")],
    [t("compare.faq.memoryQ"), t("compare.faq.memoryA", { xade, t3, orca, xadeStream, t3Stream, orcaStream })],
    [t("compare.faq.startQ"), t("compare.faq.startA", { xade: start[0], t3: start[1], orca: start[2] })],
    [t("compare.faq.behindQ"), t("compare.faq.behindA")],
    [t("compare.faq.howQ"), t("compare.faq.howA", { measured, xadeVersion, t3Version, orcaVersion })],
  ];
}

/** Rich results for the film and the questions, rendered with the page so they match its language. */
function StructuredData({ faq }: { faq: string[][] }) {
  const { t } = useTranslation();
  const data = {
    "@context": "https://schema.org",
    "@graph": [
      {
        "@type": "VideoObject",
        name: t("meta.compare.ogTitle"),
        description: t("compare.videoAlt"),
        thumbnailUrl: "https://xadecode.com/compare/benchmark.webp",
        contentUrl: "https://xadecode.com/compare/benchmark.mp4",
        uploadDate: "2026-12-26T00:00:00Z",
        duration: "PT49S",
      },
      {
        "@type": "FAQPage",
        mainEntity: faq.map(([name, text]) => ({ "@type": "Question", name, acceptedAnswer: { "@type": "Answer", text } })),
      },
    ],
  };
  return <script type="application/ld+json" dangerouslySetInnerHTML={{ __html: JSON.stringify(data).replace(/</g, "\\u003c") }} />;
}

export default function Comparison() {
  const { t } = useTranslation();
  const faq = useFaq();
  const verdict = [
    [`${times("warmStart", 1)}×`, t("compare.verdict.start")],
    [`${times("idleMemory", 1)}×`, t("compare.verdict.memory")],
    [`${times("download", 1)}×`, t("compare.verdict.download")],
  ];
  return (
    <div className="relative overflow-x-clip">
      <Backdrop />
      <Header />
      <main className="relative mx-auto max-w-6xl px-3 sm:px-6">
        <section data-toc={t("toc.compare.video")} className="pb-12 pt-10 text-center md:pt-14">
          <h1 className="text-balance text-3xl font-semibold tracking-tight text-white sm:text-5xl">Xade Code vs T3 Code vs Orca</h1>
          <p className="mx-auto mt-4 max-w-2xl text-lg text-slate-300">{t("compare.intro")}</p>
          <div className="mt-8">
            <Film />
          </div>
          <dl className="mt-8 grid gap-3 sm:grid-cols-3">
            {verdict.map(([value, label]) => (
              <div key={label} className="flex flex-col-reverse rounded-2xl border border-edge bg-ink/85 p-5">
                <dt className="mt-1 text-sm text-slate-300">{label}</dt>
                <dd className="text-4xl font-bold text-jade">{value}</dd>
              </div>
            ))}
          </dl>
        </section>

        {GROUPS.map(([group, charts]) => (
          <section key={group} data-toc={t(`compare.groups.${group}`)} className="pb-14" aria-labelledby={group}>
            <h2 id={group} className="text-3xl font-semibold tracking-tight text-white">{t(`compare.groups.${group}`)}</h2>
            <div className="mt-6 grid gap-4 sm:grid-cols-2">
              {charts.map((Chart) => (
                <Chart key={Chart.name} />
              ))}
            </div>
          </section>
        ))}

        <section data-toc={t("toc.compare.table")} className="pb-14" aria-labelledby="results">
          <h2 id="results" className="text-3xl font-semibold tracking-tight text-white">{t("compare.table.title")}</h2>
          <p className="mt-2 text-sm text-slate-400">{t("compare.table.note")}</p>
          <div className="mt-6 overflow-x-auto rounded-2xl border border-edge bg-ink/85">
            <table className="w-full min-w-[36rem] text-left text-sm">
              <caption className="sr-only">{t("meta.compare.title")}</caption>
              <thead className="bg-slab text-white">
                <tr>
                  <th scope="col" className="p-3 font-semibold">{t("compare.table.metric")}</th>
                  {APPS.map((app) => (
                    <th key={app.name} scope="col" className="p-3 font-semibold">{app.name} <span className="font-normal text-slate-400">{app.version}</span></th>
                  ))}
                </tr>
              </thead>
              <tbody className="divide-y divide-edge">
                {TABLE.map((key) => (
                  <tr key={key}>
                    <th scope="row" className="p-3 font-medium text-slate-200">{t(`compare.metrics.${key}`)}</th>
                    {bench[key].values.map((value, n) => (
                      <td key={n} className={`p-3 font-mono tabular-nums ${value === best(key) ? "bg-emerald-500/10 font-bold text-jade" : value === null ? "text-slate-500" : "text-slate-300"}`}>
                        {value === null ? "—" : format(bench[key], value)}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>

        <section data-toc="FAQ" className="pb-14" aria-labelledby="faq">
          <h2 id="faq" className="text-3xl font-semibold tracking-tight text-white">{t("compare.faq.title")}</h2>
          <div className="mt-6 divide-y divide-edge rounded-2xl border border-edge bg-ink/85 px-6">
            {faq.map(([question, answer]) => (
              <div key={question} className="py-5">
                <h3 className="font-semibold text-white">{question}</h3>
                <p className="mt-2 text-sm leading-relaxed text-slate-300">{answer}</p>
              </div>
            ))}
          </div>
          <StructuredData faq={faq} />
        </section>

        <section data-toc={t("toc.compare.method")} className="grid gap-4 pb-14 md:grid-cols-2" aria-label={t("toc.compare.method")}>
          {(
            [
              ["method", ["machine", "isolation", "memory", "startup", "runs", "lag"]],
              ["limits", ["behind", "history", "screens", "daemon", "single"]],
            ] as const
          ).map(([block, items]) => (
            <div key={block} className="rounded-2xl border border-edge bg-ink/85 p-6">
              <h2 className="text-xl font-semibold text-white">{t(`compare.${block}.title`)}</h2>
              <ul className="mt-4 list-disc space-y-2 pl-5 text-sm leading-relaxed text-slate-400">
                {items.map((item) => (
                  <li key={item}>{t(`compare.${block}.${item}` as "compare.method.machine")}</li>
                ))}
              </ul>
            </div>
          ))}
        </section>

        <section className="pb-16 text-center">
          <div className="flex flex-wrap justify-center gap-3">
            <a href={href("/#install")} className="rounded-lg bg-jade-deep px-6 py-3 text-sm font-semibold text-white ring-1 ring-emerald-400/40 transition hover:bg-emerald-600">{t("compare.install")}</a>
            <a href={REPO} rel="noopener" className="flex items-center gap-2 rounded-lg border border-edge bg-ink/85 px-6 py-3 text-sm font-semibold text-white transition hover:border-slate-500">
              <GitHubIcon /> {t("compare.github")}
            </a>
          </div>
          <p className="mx-auto mt-6 max-w-3xl text-xs leading-relaxed text-slate-400">{t("compare.disclaimer", { measured })}</p>
          <p className="mt-2 flex justify-center gap-4 text-xs text-slate-400">
            {APPS.map((app) => (
              <a key={app.name} href={app.releases} rel="noopener nofollow" className="underline hover:text-white">{app.name}</a>
            ))}
          </p>
        </section>
      </main>
      <Footer />
    </div>
  );
}
