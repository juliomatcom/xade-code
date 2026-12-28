import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { APPS, bench, format, type MeasureKey } from "./benchmarks";

type Entry = { app: (typeof APPS)[number]; value: number; best: boolean };

// The apps that were measured, in the order of `APPS`.
const entries = (key: MeasureKey): Entry[] => {
  const { values } = bench[key];
  const low = Math.min(...values.filter((v) => v !== null));
  return values.flatMap((value, n) => (value === null ? [] : [{ app: APPS[n], value, best: value === low }]));
};
const low = (key: MeasureKey) => Math.min(...entries(key).map((e) => e.value));
const top = (key: MeasureKey) => Math.max(...entries(key).map((e) => e.value));
const show = (key: MeasureKey, value: number) => format(bench[key], value);

/** Prerendered finished; below the fold it is reset and plays once it scrolls into view. */
function useReveal() {
  const ref = useRef<HTMLElement>(null);
  const [on, setOn] = useState(true);
  // False while the card waits below the fold for its first play.
  const revealed = useRef(true);
  useEffect(() => {
    const el = ref.current;
    if (!el || matchMedia("(prefers-reduced-motion: reduce)").matches || el.getBoundingClientRect().top < innerHeight) return;
    revealed.current = false;
    setOn(false);
    const seen = new IntersectionObserver(([entry]) => {
      if (entry.isIntersecting) {
        revealed.current = true;
        setOn(true);
        seen.disconnect();
      }
    }, { threshold: 0.35 });
    seen.observe(el);
    return () => seen.disconnect();
  }, []);
  return { ref, on, setOn, revealed };
}

function Card({ title, note, wide, card, children }: { title: string; note?: string; wide?: boolean; card: ReturnType<typeof useReveal>; children: ReactNode }) {
  const { t } = useTranslation();
  return (
    <figure ref={card.ref} data-on={card.on} className={`chart flex flex-col rounded-2xl border border-edge bg-ink/85 p-5 ${wide ? "sm:col-span-2" : ""}`}>
      <figcaption className="flex items-start justify-between gap-3">
        <h3 className="font-semibold text-white">{title}</h3>
        <span className="shrink-0 whitespace-nowrap text-xs font-bold uppercase tracking-wider text-jade">↓ {t("compare.lowerIsBetter")}</span>
      </figcaption>
      {note && <p className="mt-1 text-xs text-slate-400">{note}</p>}
      <div className="mt-5 flex flex-1 flex-col justify-center">{children}</div>
    </figure>
  );
}

const Logo = ({ app, size = 18 }: { app: Entry["app"]; size?: number }) => <img src={app.logo} alt={app.name} width={size} height={size} loading="lazy" />;
const Value = ({ best, children }: { best: boolean; children: ReactNode }) => <span className={`font-mono text-sm tabular-nums ${best ? "font-bold text-jade" : "text-white"}`}>{children}</span>;

/** Every speed measure as bars, each group scaled to its own slowest app: the units differ. */
function Bars() {
  const { t } = useTranslation();
  const card = useReveal();
  const keys = ["warmStart", "typingEmpty", "typingLong", "scrollLong"] as const;
  return (
    <Card card={card} wide title={t("compare.groups.speed")}>
      <ul className="grid grid-cols-2 gap-x-4 gap-y-6 md:grid-cols-4">
        {keys.map((key) => (
          <li key={key} className="flex flex-col">
            <div className="flex h-44 items-end justify-center gap-2 border-b border-edge">
              {entries(key).map(({ app, value, best }) => (
                <span key={app.name} className="flex h-full w-14 flex-col items-center justify-end gap-1">
                  <Value best={best}>{show(key, value)}</Value>
                  <span aria-hidden="true" className="bar" style={{ "--c": app.color, "--h": `${(value / top(key)) * 82}%` } as CSSProperties} />
                  <span className="sr-only">{app.name}</span>
                </span>
              ))}
            </div>
            <p className="mt-2 text-center text-xs text-slate-300">{t(`compare.metrics.${key}`)}</p>
          </li>
        ))}
      </ul>
      <ul className="mt-4 flex justify-center gap-6">
        {APPS.map((app) => (
          <li key={app.name} className="flex items-center gap-2 text-xs text-slate-300">
            <span className="size-2.5 rounded-sm" style={{ background: app.color }} />
            <Logo app={app} />
            {app.name}
          </li>
        ))}
      </ul>
    </Card>
  );
}

/** Warm start as a race that runs at the measured speed. */
function Race() {
  const { t } = useTranslation();
  const card = useReveal();
  const { ref, setOn, revealed } = card;
  // Runs again and again while on screen, holding the finish for a moment.
  useEffect(() => {
    if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    let frame = 0;
    const lap = setInterval(() => {
      if (!revealed.current) return;
      const box = ref.current?.getBoundingClientRect();
      if (!box || box.bottom < 0 || box.top > innerHeight) return;
      setOn(false);
      // Two frames: the runners must be drawn back at the start before they can move again.
      frame = requestAnimationFrame(() => {
        frame = requestAnimationFrame(() => setOn(true));
      });
    }, (top("warmStart") + 1.5) * 1000);
    return () => {
      clearInterval(lap);
      cancelAnimationFrame(frame);
    };
  }, [ref, setOn, revealed]);
  return (
    <Card card={card} wide title={t("compare.metrics.warmStart")} note={t("compare.charts.realSpeed")}>
      <ul className="space-y-3">
        {entries("warmStart").map(({ app, value, best }) => (
          <li key={app.name} className="flex items-center gap-3">
            <span className="w-20 text-xs text-slate-300">{app.name}</span>
            <span className="relative h-8 flex-1 border-r-2 border-dashed border-slate-500/60">
              <span className="runner" style={{ "--c": app.color, "--t": `${value}s` } as CSSProperties}>
                <Logo app={app} size={28} />
              </span>
            </span>
            <span className="w-14 text-right"><Value best={best}>{show("warmStart", value)}</Value></span>
          </li>
        ))}
      </ul>
    </Card>
  );
}

/** Typing lag: where it starts (ring) and where it is after 30 turns (dot). */
function Dots() {
  const { t } = useTranslation();
  const card = useReveal();
  const x = (ms: number) => `${(ms / 30) * 100}%`;
  return (
    <Card card={card} title={t("compare.charts.typing")} note={`○ ${t("compare.charts.empty")}   ● ${t("compare.charts.after30")}`}>
      <ul className="space-y-5">
        {APPS.map((app, n) => {
          const empty = bench.typingEmpty.values[n]!;
          const long = bench.typingLong.values[n];
          return (
            <li key={app.name} className="flex items-center gap-3" style={{ "--c": app.color } as CSSProperties}>
              <Logo app={app} />
              <span className="relative h-px flex-1 bg-edge">
                {long !== null && <span className="link" style={{ left: x(Math.min(empty, long)), width: x(Math.abs(long - empty)) }} />}
                <span className="dot ring" style={{ left: x(empty) }} />
                {long !== null && <span className="dot" style={{ left: x(long) }} />}
              </span>
              <span className="w-24 text-right"><Value best={empty === low("typingEmpty") && (long === null || long === low("typingLong"))}>{long === null ? empty : `${empty} → ${long}`} ms</Value></span>
            </li>
          );
        })}
      </ul>
      <p className="mt-3 flex justify-between pl-8 pr-28 font-mono text-[10px] text-slate-500"><span>0</span><span>15</span><span>30 ms</span></p>
    </Card>
  );
}

/** Scroll lag on a speedometer dial. */
function Dial() {
  const { t } = useTranslation();
  const card = useReveal();
  const angle = (ms: number) => (ms / 40) * 180 - 90;
  return (
    <Card card={card} title={t("compare.metrics.scrollLong")}>
      <svg viewBox="0 0 200 112" className="mx-auto w-full max-w-xs" aria-hidden="true">
        <path d="M 15 100 A 85 85 0 0 1 185 100" fill="none" stroke="#1f3a30" strokeWidth="12" />
        {[0, 10, 20, 30, 40].map((ms) => (
          <g key={ms} transform={`rotate(${angle(ms)} 100 100)`}>
            <line x1="100" y1="22" x2="100" y2="28" stroke="#64748b" />
            <text x="100" y="37" textAnchor="middle" fontSize="7" fill="#64748b">{ms}</text>
          </g>
        ))}
        {entries("scrollLong").map(({ app, value }) => (
          <line key={app.name} className="needle" x1="100" y1="100" x2="100" y2="42" stroke={app.color} strokeWidth="3" strokeLinecap="round" style={{ "--a": `${angle(value)}deg` } as CSSProperties} />
        ))}
        <circle cx="100" cy="100" r="6" fill="#e2e8f0" />
      </svg>
      <ul className="mt-3 flex justify-center gap-6">
        {entries("scrollLong").map(({ app, value, best }) => (
          <li key={app.name} className="flex items-center gap-2"><Logo app={app} /><Value best={best}>{show("scrollLong", value)}</Value></li>
        ))}
      </ul>
    </Card>
  );
}

/** Idle memory: the area of each bubble is its memory. */
function Bubbles() {
  const { t } = useTranslation();
  const card = useReveal();
  return (
    <Card card={card} title={t("compare.metrics.idleMemory")}>
      <ul className="flex items-end justify-center gap-4">
        {entries("idleMemory").map(({ app, value, best }, i) => {
          const size = `${Math.sqrt(value / top("idleMemory")) * 9}rem`;
          return (
            <li key={app.name} className="flex flex-col items-center gap-2">
              <span className="bubble" style={{ "--c": app.color, width: size, height: size, transitionDelay: `${i * 0.15}s` } as CSSProperties}>
                <Logo app={app} size={28} />
              </span>
              <Value best={best}>{show("idleMemory", value)}</Value>
            </li>
          );
        })}
      </ul>
    </Card>
  );
}

/** Streaming memory as stacks of coins, 100 MB each. */
function Coins() {
  const { t } = useTranslation();
  const card = useReveal();
  return (
    <Card card={card} title={t("compare.metrics.streamMemory")} note={t("compare.charts.coin")}>
      <ul className="flex items-end justify-center gap-10">
        {entries("streamMemory").map(({ app, value, best }) => (
          <li key={app.name} className="flex flex-col items-center gap-2">
            <span aria-hidden="true" className="flex flex-col-reverse" style={{ "--c": app.color } as CSSProperties}>
              {Array.from({ length: Math.ceil(value / 100) }, (_, i) => (
                <span key={i} className="coin" style={{ height: `${Math.min(1, value / 100 - i) * 0.75}rem`, transitionDelay: `${i * 0.07}s` }} />
              ))}
            </span>
            <Logo app={app} />
            <Value best={best}>{show("streamMemory", value)}</Value>
          </li>
        ))}
      </ul>
    </Card>
  );
}

/** Memory as one chat grows, as lines. */
function Growth() {
  const { t } = useTranslation();
  const card = useReveal();
  const points = [[0, "idleMemory"], [12, "turns12Memory"], [30, "turns30Memory"]] as const;
  const x = (turns: number) => 40 + (turns / 30) * 520;
  const y = (mb: number) => 190 - (mb / 900) * 170;
  return (
    <Card card={card} wide title={t("compare.charts.growth")}>
      <svg viewBox="0 0 640 215" className="w-full" aria-hidden="true">
        {[0, 300, 600, 900].map((mb) => (
          <g key={mb}>
            <line x1="40" x2="560" y1={y(mb)} y2={y(mb)} stroke="#1f3a30" />
            <text x="32" y={y(mb) + 3} textAnchor="end" fontSize="10" fill="#64748b">{mb}</text>
          </g>
        ))}
        {points.map(([turns]) => (
          <text key={turns} x={x(turns)} y="208" textAnchor="middle" fontSize="11" fill="#94a3b8">{t("compare.charts.turns", { turns })}</text>
        ))}
        {APPS.map((app, n) => {
          const line = points.flatMap(([turns, key]) => {
            const value = bench[key].values[n];
            return value === null ? [] : [[x(turns), y(value), value]];
          });
          const [endX, endY, end] = line[line.length - 1];
          return (
            <g key={app.name}>
              <polyline className="trace" pathLength={1} points={line.map(([px, py]) => `${px},${py}`).join(" ")} fill="none" stroke={app.color} strokeWidth="3" />
              {line.map(([px, py]) => <circle key={px} cx={px} cy={py} r="4" fill={app.color} />)}
              <text x={endX + 10} y={endY + (n === 1 ? 12 : 0)} fontSize="12" fontWeight="700" fill={app.color}>{end} MB</text>
            </g>
          );
        })}
      </svg>
      <ul className="mt-2 flex justify-center gap-6">
        {APPS.map((app) => <li key={app.name} className="flex items-center gap-2 text-xs text-slate-300"><Logo app={app} />{app.name}</li>)}
      </ul>
    </Card>
  );
}

/** Parallel sessions as concentric rings, drawn for five sessions. */
function Rings() {
  const { t } = useTranslation();
  const card = useReveal();
  const keys = ["sessions1Memory", "sessions3Memory", "sessions5Memory"] as const;
  return (
    <Card card={card} title={t("compare.charts.sessions")}>
      <div className="flex flex-wrap items-center justify-center gap-5">
        <svg viewBox="0 0 120 120" className="w-36 -rotate-90" aria-hidden="true">
          {entries("sessions5Memory").map(({ app, value }, i) => (
            <g key={app.name} fill="none" strokeWidth="9">
              <circle cx="60" cy="60" r={28 + i * 13} stroke="#1f3a30" />
              <circle className="arc" cx="60" cy="60" r={28 + i * 13} stroke={app.color} pathLength={100} strokeLinecap="round" style={{ "--v": (value / top("sessions5Memory")) * 75 } as CSSProperties} />
            </g>
          ))}
        </svg>
        <table className="text-right font-mono text-xs tabular-nums text-slate-300">
          <thead>
            <tr className="text-slate-500">
              <th />
              {[1, 3, 5].map((count) => <th key={count} className="px-2 font-normal">{count}×</th>)}
            </tr>
          </thead>
          <tbody>
            {APPS.map((app, n) => (
              <tr key={app.name}>
                <th scope="row" className="py-1 pr-1"><Logo app={app} /></th>
                {keys.map((key) => <td key={key} className={`px-2 ${bench[key].values[n] === low(key) ? "font-bold text-jade" : ""}`}>{bench[key].values[n]}</td>)}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <p className="mt-3 text-center text-xs text-slate-500">MB</p>
    </Card>
  );
}

/** Idle CPU as a heartbeat: the busier the app, the taller the beat. */
function Pulse() {
  const { t } = useTranslation();
  const card = useReveal();
  return (
    <Card card={card} title={t("compare.metrics.idleCpu")}>
      <ul className="space-y-2">
        {entries("idleCpu").map(({ app, value, best }) => {
          const h = (value / top("idleCpu")) * 17;
          const beat = `h20 l4 ${-h} l6 ${h * 1.6} l5 ${-h * 0.6} h25`;
          return (
            <li key={app.name} className="flex items-center gap-3">
              <Logo app={app} />
              <svg viewBox="0 0 240 40" className="h-10 flex-1" preserveAspectRatio="none" aria-hidden="true">
                <path className="trace" pathLength={1} d={`M0 22 ${beat} ${beat} ${beat} ${beat}`} fill="none" stroke={app.color} strokeWidth="2" />
              </svg>
              <span className="w-12 text-right"><Value best={best}>{show("idleCpu", value)}</Value></span>
            </li>
          );
        })}
      </ul>
    </Card>
  );
}

/** Streaming CPU: one core as a hundred squares. */
function Cores() {
  const { t } = useTranslation();
  const card = useReveal();
  return (
    <Card card={card} title={t("compare.metrics.streamCpu")} note={t("compare.charts.cell")}>
      <ul className="grid grid-cols-3 gap-3">
        {entries("streamCpu").map(({ app, value, best }) => (
          <li key={app.name} className="flex flex-col items-center gap-2">
            <span aria-hidden="true" className="grid w-full max-w-28 grid-cols-10 gap-px" style={{ "--c": app.color } as CSSProperties}>
              {Array.from({ length: 100 }, (_, i) => (
                <span key={i} className={i >= 100 - value ? "cell lit" : "cell"} style={{ transitionDelay: `${(99 - i) * 12}ms` }} />
              ))}
            </span>
            <Logo app={app} />
            <Value best={best}>{show("streamCpu", value)}</Value>
          </li>
        ))}
      </ul>
    </Card>
  );
}

/** Downloads running side by side at one connection speed. */
function Downloads() {
  const { t } = useTranslation();
  const card = useReveal();
  return (
    <Card card={card} title={t("compare.metrics.download")} note={t("compare.charts.sameSpeed")}>
      <ul className="space-y-4">
        {entries("download").map(({ app, value, best }) => (
          <li key={app.name}>
            <p className="flex items-center gap-2 text-xs text-slate-300">
              <Logo app={app} />
              {app.name}
              <span className="ml-auto"><Value best={best}>{show("download", value)}</Value></span>
            </p>
            <span className="mt-1.5 block h-2 rounded-full bg-slate-500/15">
              <span className="progress" style={{ "--c": app.color, "--w": `${(value / top("download")) * 100}%`, "--t": `${(value / top("download")) * 4}s` } as CSSProperties} />
            </span>
          </li>
        ))}
      </ul>
    </Card>
  );
}

/** Installed size as nested squares: the area is the size on disk. */
function Squares() {
  const { t } = useTranslation();
  const card = useReveal();
  return (
    <Card card={card} title={t("compare.metrics.installed")}>
      <div className="flex items-end justify-center gap-5">
        <div aria-hidden="true" className="relative size-44">
          {entries("installed").reverse().map(({ app, value }) => {
            const size = `${Math.sqrt(value / top("installed")) * 100}%`;
            return <span key={app.name} className="square" style={{ "--c": app.color, width: size, height: size } as CSSProperties} />;
          })}
        </div>
        <ul className="space-y-2">
          {entries("installed").map(({ app, value, best }) => (
            <li key={app.name} className="flex items-center gap-2">
              <span className="size-2.5 rounded-sm" style={{ background: app.color }} />
              <Logo app={app} />
              <Value best={best}>{show("installed", value)}</Value>
            </li>
          ))}
        </ul>
      </div>
    </Card>
  );
}

export const GROUPS = [
  ["size", [Downloads, Squares]],
  ["cpu", [Pulse, Cores]],
  ["speed", [Bars, Race, Dots, Dial]],
  ["memory", [Bubbles, Coins, Growth, Rings]],
] as const;
