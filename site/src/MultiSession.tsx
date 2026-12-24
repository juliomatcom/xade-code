import { useState, type CSSProperties, type KeyboardEvent } from "react";
import { Trans, useTranslation } from "react-i18next";
import { clis } from "./Clis";
import { REPO } from "./Layout";
import { href } from "./i18n";

// The three team members shown in the live stage, in tones of jade.
const opus = { ...clis.claude, handle: "@opus-1", color: "#6ee7b7" };
const neon = { ...clis.antigravity, handle: "@neon-1", color: "#34d399" };
const sol = { ...clis.codex, handle: "@gpt-sol-1", color: "#10b981" };
type Member = typeof opus;

function Avatar({ member, className = "size-9" }: { member: Member; className?: string }) {
  return (
    <span className={`flex shrink-0 items-center justify-center rounded-full border bg-ink ${className}`} style={{ borderColor: member.color }}>
      <img src={member.icon} alt="" width={20} height={20} loading="lazy" className="size-1/2" />
    </span>
  );
}

function Handle({ member }: { member: Member }) {
  return (
    <span className="whitespace-nowrap" style={{ color: member.color }}>
      {member.handle}
    </span>
  );
}

const panel = "border border-edge bg-ink/85";

function PickArt() {
  const { t } = useTranslation();
  return (
    <div className="w-full space-y-2.5">
      <div className="flex flex-wrap items-center justify-between gap-2 border border-jade-deep/60 bg-emerald-950/50 px-3 py-1.5 text-[11px]">
        <span className="font-semibold text-emerald-200">{t("multi.art.teamName")}</span>
        <span className="text-slate-400">{t("multi.art.teamFiles")}</span>
      </div>
      {(
        [
          [opus, "Opus 5.5"],
          [neon, "Gemini 4 Neon"],
          [sol, "GPT-6.2-Sol"],
        ] as const
      ).map(([m, model]) => (
        <div key={m.handle} className={`${panel} flex items-center gap-3 p-3`}>
          <Avatar member={m} />
          <div className="min-w-0">
            <Handle member={m} />
            <p className="mt-0.5 text-slate-400">{model}</p>
          </div>
          <span className="ml-auto border border-jade-deep bg-jade/10 px-2 py-1 text-jade">{t("multi.art.level")}</span>
        </div>
      ))}
    </div>
  );
}

function TalkArt() {
  const { t } = useTranslation();
  return (
    <div className="w-full">
      <div className="flex justify-center gap-8">
        {[neon, opus, sol].map((m) => (
          <div key={m.handle} className={`flex flex-col items-center gap-2 ${m === opus ? "" : "opacity-40"}`}>
            <span className="rounded-full" style={m === opus ? { boxShadow: `0 0 32px -2px ${m.color}` } : undefined}>
              <Avatar member={m} className="size-14" />
            </span>
            <Handle member={m} />
          </div>
        ))}
      </div>
      <div className="mx-auto h-8 w-px" style={{ background: `linear-gradient(transparent, ${opus.color})` }} />
      <div className={`${panel} flex items-center gap-3 p-3`}>
        <span className="min-w-0 flex-1 text-slate-200">
          <span style={{ color: opus.color }}>{opus.handle}:</span> {t("multi.art.prompt")}
          <span className="ml-0.5 inline-block h-4 w-px translate-y-0.5 animate-pulse bg-white motion-reduce:animate-none" />
        </span>
        <span className="bg-jade-deep px-3 py-1.5 text-white">{t("multi.art.send")}</span>
      </div>
    </div>
  );
}

function ShareArt() {
  const { t } = useTranslation();
  return (
    <div className="w-full space-y-3">
      {(
        [
          [opus, t("multi.art.msgApi"), ""],
          [neon, t("multi.art.msgForm"), "sm:pl-8"],
          [sol, t("multi.art.msgTests"), "sm:pl-16"],
        ] as const
      ).map(([m, text, indent]) => (
        <div key={m.handle} className={`flex items-start gap-2.5 ${indent}`}>
          <Avatar member={m} />
          <div className={`${panel} min-w-0 px-3 py-2.5`}>
            <Handle member={m} /> <span className="text-slate-500">{t("multi.art.broadcast")}</span>
            <p className="mt-0.5 text-slate-200">{text}</p>
          </div>
        </div>
      ))}
    </div>
  );
}

function ChargeArt() {
  const { t } = useTranslation();
  return (
    <div className={`${panel} w-full p-4`}>
      <div className="flex items-center justify-between border-b border-edge pb-3">
        <span className="text-white">{t("multi.art.feed")}</span>
        <span className="flex items-center gap-2 border border-rose-500/60 bg-rose-500/15 px-3 py-1.5 text-rose-300">
          <span className="size-2 bg-rose-400" /> {t("multi.art.stopAll")}
        </span>
      </div>
      {(
        [
          [opus, t("multi.art.statusReview"), true],
          [neon, t("multi.art.statusEdit"), true],
          [sol, t("multi.art.statusDone"), false],
        ] as const
      ).map(([m, status, busy]) => (
        <div key={m.handle} className="flex items-center gap-3 pt-3.5">
          <Avatar member={m} className="size-8" />
          <Handle member={m} />
          <span className="ml-auto text-slate-400">{status}</span>
          <span className={`size-2 rounded-full ${busy ? "animate-pulse motion-reduce:animate-none" : ""}`} style={{ background: busy ? m.color : "#475569" }} />
        </div>
      ))}
    </div>
  );
}

const steps = [
  { id: "pick", accent: "#34d399", Art: PickArt },
  { id: "talk", accent: "#10b981", Art: TalkArt },
  { id: "share", accent: "#059669", Art: ShareArt },
  { id: "charge", accent: "#047857", Art: ChargeArt },
] as const;

export default function MultiSession() {
  const { t } = useTranslation();
  const [active, setActive] = useState(0);
  const current = steps[active];
  const ActiveArt = current.Art;

  const handleKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "ArrowDown" || e.key === "ArrowRight") {
      e.preventDefault();
      setActive((cur) => (cur + 1) % steps.length);
    } else if (e.key === "ArrowUp" || e.key === "ArrowLeft") {
      e.preventDefault();
      setActive((cur) => (cur - 1 + steps.length) % steps.length);
    }
  };

  return (
    <section data-toc={t("toc.home.teams")} id="multi-session" aria-labelledby="multi-session-title" className="scroll-mt-24 pb-24">
      <div className="max-w-3xl">
        <p className="font-mono text-sm uppercase tracking-[0.2em] text-jade">{t("multi.eyebrow")}</p>
        <h2 id="multi-session-title" className="mt-3 text-balance text-4xl font-bold tracking-tight text-white sm:text-5xl">
          <Trans i18nKey="multi.title" components={{ accent: <span className="bg-gradient-to-r from-emerald-300 to-jade-deep bg-clip-text text-transparent" /> }} />
        </h2>
        <p className="mt-4 max-w-2xl text-lg text-slate-400">{t("multi.intro")}</p>
      </div>

      {/* Interactive hairline split: steps rail left, live stage right — zero cards */}
      <div
        role="region"
        aria-label={t("multi.carouselLabel")}
        onKeyDown={handleKeyDown}
        className="mt-12 grid border-y border-edge lg:grid-cols-12"
      >
        <ol role="tablist" aria-label={t("multi.chooseStep")} className="divide-y divide-edge border-b border-edge lg:col-span-5 lg:border-b-0 lg:border-r">
          {steps.map(({ id }, n) => {
            const selected = n === active;
            return (
              <li key={id}>
                <button
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  onClick={() => setActive(n)}
                  onMouseEnter={() => setActive(n)}
                  className={`flex w-full items-start gap-4 border-l-2 py-5 pl-4 pr-4 text-left transition ${
                    selected
                      ? "border-jade bg-jade/5"
                      : "border-transparent hover:border-slate-700 hover:bg-slab/30"
                  }`}
                >
                  <span className={`font-mono text-base font-semibold tabular-nums ${selected ? "text-jade" : "text-slate-500"}`}>
                    {`0${n + 1}`}
                  </span>
                  <div className="min-w-0">
                    <h3 className={`text-lg font-semibold transition ${selected ? "text-white" : "text-slate-300"}`}>
                      {t(`multi.steps.${id}.title`)}
                    </h3>
                    <p className={`mt-1.5 text-sm leading-relaxed transition ${selected ? "text-slate-300" : "text-slate-500"}`}>
                      {t(`multi.steps.${id}.text`)}
                    </p>
                  </div>
                </button>
              </li>
            );
          })}
        </ol>

        <div
          aria-hidden="true"
          style={{ "--accent": current.accent } as CSSProperties}
          className="flex min-h-80 items-center justify-center bg-[radial-gradient(ellipse_at_50%_0%,color-mix(in_srgb,var(--accent)_18%,transparent),transparent_70%)] p-6 font-mono text-xs sm:p-10 lg:col-span-7"
        >
          <div className="w-full max-w-lg">
            <ActiveArt />
          </div>
        </div>
      </div>

      <div className="mt-8 flex flex-wrap items-center gap-x-6 gap-y-2 text-sm text-slate-400">
        <span>{t("multi.openWith")}</span>
        <a href={href("/teams/")} className="font-medium text-jade underline decoration-jade/40 underline-offset-4 hover:text-emerald-300">{t("multi.teamsLink")}</a>
        <a href={href("/shared-memory/")} className="font-medium text-jade underline decoration-jade/40 underline-offset-4 hover:text-emerald-300">{t("multi.memoryLink")}</a>
        <a href={`${REPO}/blob/main/docs/teams.md`} rel="noopener" className="underline underline-offset-4 hover:text-white">{t("multi.guideLink")}</a>
      </div>
    </section>
  );
}
