import { useEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

// The animated hero of the Teams page: a Lead and a Reviewer on your folder's line, then three
// Builders branch upward into their own worktrees, build, and land back. Times are in seconds.

const DURATION = 15;
const STILL = 13.5; // the finished picture: what is prerendered and what reduced motion keeps
const BASE = 560; // y of your folder's line
const LEAD = { color: "#f59e0b", icon: "/cli/claude-code.svg" };
const REVIEWER = { color: "#a78bfa", icon: "/cli/grok.png" };
const BUILDERS = [
  { handle: "@neon", color: "#34d399", icon: "/cli/antigravity.svg", y: 430, add: 214, del: 18, checks: 4 },
  { handle: "@gpt-sol", color: "#22d3ee", icon: "/cli/openai.svg", y: 300, add: 96, del: 4, checks: 3 },
  { handle: "@flash", color: "#f472b6", icon: "/cli/opencode.svg", y: 170, add: 131, del: 9, checks: 5 },
];

// The x positions: phones get the same story drawn narrower, so it stays legible.
// `split` is where a branch turns flat, `ends` where each leaves its lane, `drop` the way down.
const WIDE = { width: 1200, lead: 190, split: 380, avatar: 430, dots: [560, 620, 680], ends: [700, 750, 800], drop: 160, reviewer: 1090 };
const NARROW = { width: 600, lead: 105, split: 185, avatar: 235, dots: [305, 335], ends: [345, 365, 385], drop: 95, reviewer: 545 };

const clamp = (v: number) => Math.min(1, Math.max(0, v));
const between = (t: number, from: number, to: number) => clamp((t - from) / (to - from));
const ease = (p: number) => p * p * (3 - 2 * p);
const overshoot = (p: number) => (p <= 0 ? 0 : 1 + 2.7 * (p - 1) ** 3 + 1.7 * (p - 1) ** 2);

function Pop({ x, y, p, children }: { x: number; y: number; p: number; children: ReactNode }) {
  if (p <= 0) return null;
  const s = overshoot(p);
  return (
    <g opacity={clamp(p * 2)} transform={`translate(${x} ${y}) scale(${s}) translate(${-x} ${-y})`}>
      {children}
    </g>
  );
}

function Line({ d, color, p, width = 4 }: { d: string; color: string; p: number; width?: number }) {
  if (p <= 0) return null;
  const dash = { pathLength: 1, strokeDasharray: "1 1", strokeDashoffset: 1 - p, fill: "none", strokeLinecap: "round" as const };
  return (
    <>
      <path d={d} stroke={color} strokeWidth={width * 4.5} opacity={0.13} {...dash} />
      <path d={d} stroke={color} strokeWidth={width} {...dash} />
    </>
  );
}

function Medallion({ x, y, r, color, icon }: { x: number; y: number; r: number; color: string; icon: string }) {
  return (
    <>
      <circle cx={x} cy={y} r={r + 8} fill={color} opacity={0.14} />
      <circle cx={x} cy={y} r={r} fill="#0b1224" stroke={color} strokeWidth={3} />
      <image href={icon} x={x - r * 0.58} y={y - r * 0.58} width={r * 1.16} height={r * 1.16} />
    </>
  );
}

// An HTML pill inside the drawing, so it sizes itself to any language. Hidden on phones.
function Chip({ x, y, color, p, align = "start", children }: { x: number; y: number; color: string; p: number; align?: "start" | "center"; children: ReactNode }) {
  if (p <= 0) return null;
  return (
    <foreignObject x={align === "center" ? x - 200 : x} y={y + (1 - ease(p)) * 8} width={400} height={44} opacity={p} >
      <div className={`flex ${align === "center" ? "justify-center" : ""}`}>
        <span className="whitespace-nowrap rounded-xl border bg-slab/95 px-3 py-1.5 font-mono text-sm text-slate-200" style={{ borderColor: `${color}66` }}>
          {children}
        </span>
      </div>
    </foreignObject>
  );
}

function useNarrow() {
  const [narrow, setNarrow] = useState(false);
  useEffect(() => {
    const query = matchMedia("(max-width: 639px)");
    const update = () => setNarrow(query.matches);
    update();
    query.addEventListener("change", update);
    return () => query.removeEventListener("change", update);
  }, []);
  return narrow;
}

function useTimeline() {
  const ref = useRef<HTMLDivElement>(null);
  const [time, setTime] = useState(STILL);
  const [playing, setPlaying] = useState(false);
  const [visible, setVisible] = useState(false);
  const at = useRef(0);

  useEffect(() => {
    if (!matchMedia("(prefers-reduced-motion: reduce)").matches) {
      setTime(0);
      setPlaying(true);
    }
    const node = ref.current;
    if (!node) return;
    const seen = new IntersectionObserver(([entry]) => setVisible(entry.isIntersecting));
    seen.observe(node);
    return () => seen.disconnect();
  }, []);

  useEffect(() => {
    if (!playing || !visible) return;
    let frame = 0;
    let last = performance.now();
    const tick = (now: number) => {
      at.current = (at.current + Math.min(now - last, 100) / 1000) % DURATION;
      last = now;
      setTime(at.current);
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [playing, visible]);

  const toggle = () => {
    if (!playing) at.current = time % DURATION;
    setPlaying(!playing);
  };
  return { ref, time, playing, toggle };
}

export default function TeamFlow() {
  const { t } = useTranslation();
  const { ref, time, playing, toggle } = useTimeline();
  const narrow = useNarrow();
  const at = narrow ? NARROW : WIDE;
  const label = narrow ? "font-mono text-[25px]" : "font-mono text-[17px]";
  const prompt = t("teams.flow.prompt");
  const typed = prompt.slice(0, Math.round(prompt.length * between(time, 0.8, 2.2)));
  const phase = time < 2.4 ? "plan" : time < 5.8 ? "branch" : time < 8.8 ? "build" : time < 11.4 ? "land" : "review";
  const fade = 1 - between(time, DURATION - 0.6, DURATION);
  const reviewing = time > 11.4 && time < 12.6;
  const pulse = (Math.sin(time * 4) + 1) / 2;

  return (
    <div ref={ref} className="rounded-3xl border border-edge bg-ink/90 px-2 pb-4 pt-2 sm:px-5">
      <svg viewBox={narrow ? `0 40 ${at.width} 650` : `0 80 ${at.width} 610`} role="img" aria-label={t("teams.flow.label")} className="w-full">
        <g opacity={fade}>
          <Line d={`M20 ${BASE} H${at.width - 20}`} color="#475569" p={ease(between(time, 0, 1.2))} />

          {BUILDERS.map((b, i) => {
            const start = 2.4 + i * 1.1;
            const done = 7.4 + i * 0.35;
            const work = between(time, start + 0.9, done);
            const down = ease(between(time, 8.8 + i * 0.45, 9.8 + i * 0.45));
            const end = at.ends[i];
            const merge = end + at.drop;
            const rise = at.split - at.lead;
            const checked = between(time, done + 0.1, done + 0.5);
            return (
              <g key={b.handle}>
                <Line d={`M${at.lead} ${BASE} C${at.lead + rise * 0.58} ${BASE} ${at.lead + rise * 0.42} ${b.y} ${at.split} ${b.y}`} color={b.color} p={ease(between(time, start, start + 0.9))} />
                <Line d={`M${at.split} ${b.y} H${end}`} color={b.color} p={work} />
                <Line d={`M${end} ${b.y} C${end + at.drop * 0.625} ${b.y} ${end + at.drop * 0.375} ${BASE} ${merge} ${BASE}`} color={b.color} p={down} />
                {at.dots.map((x) => (
                  <Pop key={x} x={x} y={b.y} p={between(at.split + (end - at.split) * work, x, x + 30)}>
                    <circle cx={x} cy={b.y} r={7} fill="#020617" stroke={b.color} strokeWidth={3} />
                  </Pop>
                ))}
                {work > 0 && work < 1 && (
                  <circle cx={at.split + (end - at.split) * work} cy={b.y} r={6 + pulse * 4} fill={b.color} />
                )}
                <Pop x={merge} y={BASE} p={between(down, 0.9, 1)}>
                  <circle cx={merge} cy={BASE} r={11} fill="#020617" stroke={b.color} strokeWidth={4} />
                </Pop>
                <Pop x={at.avatar} y={b.y} p={between(time, start + 0.7, start + 1.2)}>
                  <Medallion x={at.avatar} y={b.y} r={36} color={b.color} icon={b.icon} />
                </Pop>
                <text x={at.avatar + 48} y={narrow ? b.y - 18 : b.y + 33} className={label} fill={b.color} opacity={between(time, start + 0.9, start + 1.3)}>
                  {b.handle}
                  {!narrow && <tspan fill="#94a3b8"> · {t("teams.flow.worktree")}</tspan>}
                </text>
                <Chip x={at.avatar + 60} y={b.y - 50} color={b.color} p={narrow ? 0 : checked}>
                  <span className="text-emerald-400">+{b.add}</span> <span className="text-rose-400">−{b.del}</span> ·{" "}
                  <span className="text-emerald-400">✓ {t("teams.flow.checks", { n: b.checks })}</span>
                </Chip>
              </g>
            );
          })}

          {/* The Lead, crowned. */}
          <Pop x={at.lead} y={BASE} p={between(time, 0.2, 0.8)}>
            {[14, 28, 44].map((gap, i) => (
              <circle key={gap} cx={at.lead} cy={BASE} r={58 + gap} fill="none" stroke={LEAD.color} strokeWidth={1.5} opacity={(0.5 - i * 0.18) * (0.6 + pulse * 0.4)} />
            ))}
            <Medallion x={at.lead} y={BASE} r={58} color={LEAD.color} icon={LEAD.icon} />
            <path transform={`translate(${at.lead - 30} ${BASE - 98})`} d="M4 36 L2 8 L18 22 L30 2 L42 22 L58 8 L56 36 Z M5 39 H55 V44 H5 Z" fill="#fbbf24" />
            <text x={at.lead} y={BASE + 102} textAnchor="middle" className={label} fill={LEAD.color}>
              @opus{!narrow && <tspan fill="#94a3b8"> · {t("teams.flow.lead")}</tspan>}
            </text>
          </Pop>

          {/* The Reviewer waits, dimmed, until the work lands. */}
          <Pop x={at.reviewer} y={BASE} p={between(time, 0.7, 1.3)}>
            <g opacity={0.45 + 0.55 * between(time, 11.2, 11.6)}>
              {reviewing && <circle cx={at.reviewer} cy={BASE} r={50 + pulse * 18} fill="none" stroke={REVIEWER.color} strokeWidth={2} />}
              <Medallion x={at.reviewer} y={BASE} r={44} color={REVIEWER.color} icon={REVIEWER.icon} />
              <text x={at.reviewer} y={BASE + 86} textAnchor="middle" className={label} fill={REVIEWER.color}>
                @grok
              </text>
              {!narrow && (
                <text x={at.reviewer} y={BASE + 108} textAnchor="middle" className="font-mono text-[15px]" fill="#94a3b8">
                  {t("teams.flow.reviewer")}
                </text>
              )}
            </g>
          </Pop>

          {!narrow && (
            <text x={20} y={BASE - 16} className="font-mono text-[14px]" fill="#64748b" opacity={between(time, 0.6, 1.2)}>
              {t("teams.flow.folder")}
            </text>
          )}
          <Chip x={at.ends[1] + at.drop} y={BASE + 30} align="center" color="#34d399" p={narrow ? 0 : between(time, 10.9, 11.3)}>
            ⤓ {t("teams.flow.landed")}
          </Chip>
          <Chip x={at.reviewer - 10} y={BASE - 100} align="center" color={REVIEWER.color} p={narrow ? 0 : between(time, 12.5, 12.9)}>
            <span className="text-emerald-400">✓</span> {t("teams.flow.reviewed")}
          </Chip>

          {typed && (
            <foreignObject x={20} y={narrow ? 48 : 104} width={580} height={54}>
              <div className="flex">
                <span className={`whitespace-nowrap rounded-xl border border-amber-500/40 bg-slab/95 px-4 py-2 font-mono text-white ${narrow ? "text-[22px]" : "text-base"}`}>
                  <span className="text-amber-400">@opus</span> {typed}
                </span>
              </div>
            </foreignObject>
          )}
        </g>
      </svg>

      <div className="flex items-center justify-center gap-4">
        <p className="min-h-6 text-center text-base text-slate-300 sm:text-lg">{t(`teams.flow.caption.${phase}`)}</p>
        <button
          type="button"
          onClick={toggle}
          aria-label={t(playing ? "teams.flow.pause" : "teams.flow.play")}
          title={t(playing ? "teams.flow.pause" : "teams.flow.play")}
          className="flex size-8 shrink-0 items-center justify-center rounded-full border border-edge text-slate-400 transition hover:border-slate-500 hover:text-white"
        >
          <svg viewBox="0 0 12 12" className="size-3" fill="currentColor" aria-hidden="true">
            {playing ? <path d="M2 1h3v10H2zM7 1h3v10H7z" /> : <path d="M2 1l9 5-9 5z" />}
          </svg>
        </button>
      </div>
    </div>
  );
}
