import type { CSSProperties, PointerEvent, ReactNode } from "react";
import { clis } from "./Clis";
import { downloadSizes } from "./benchmarks";

// Decorative art for the T3 Code alternative page. Everything here is hidden from screen readers
// except the download bars, which carry real numbers.

export function Card({ accent, className = "", children }: { accent: string; className?: string; children: ReactNode }) {
  const spotlight = (e: PointerEvent<HTMLElement>) => {
    const box = e.currentTarget.getBoundingClientRect();
    e.currentTarget.style.setProperty("--mx", `${e.clientX - box.left}px`);
    e.currentTarget.style.setProperty("--my", `${e.clientY - box.top}px`);
  };
  return (
    <div className={`fx-card ${className}`} style={{ "--accent": accent } as CSSProperties} onPointerMove={spotlight}>
      {children}
    </div>
  );
}

// Each CLI as a team member: the handle its model gets, and an accent colour.
const team = {
  claude: { ...clis.claude, handle: "@opus-1", color: "#fb923c" },
  codex: { ...clis.codex, handle: "@gpt-sol-1", color: "#a78bfa" },
  antigravity: { ...clis.antigravity, handle: "@neon-1", color: "#22d3ee" },
  opencode: { ...clis.opencode, handle: "@v4-flash-1", color: "#34d399" },
};

/** Two bars on one zero-based scale: Xade Code highlighted, the other in neutral grey. */
export function DownloadBars({ items }: { items: [name: string, megabytes: number][] }) {
  const max = Math.max(...items.map(([, mb]) => mb));
  return (
    <ul className="mt-3 space-y-2 text-left">
      {items.map(([name, mb], n) => (
        <li key={name}>
          <div className="flex justify-between font-mono text-xs text-slate-300">
            <span>{name}</span>
            <span>{mb} MB</span>
          </div>
          <div className="mt-1 h-2">
            <div className={`fx-bar h-full rounded-r ${n === 0 ? "bg-jade shadow-[0_0_18px_#10b981]" : "bg-slate-600"}`} style={{ width: `${(mb / max) * 100}%` }} />
          </div>
        </li>
      ))}
    </ul>
  );
}

/** Large faded rings with a slash, behind a "0". */
export function Crossed() {
  return (
    <svg aria-hidden="true" viewBox="0 0 120 120" className="absolute -right-5 -top-5 size-24 opacity-30" fill="none" stroke="var(--accent)" strokeWidth="2">
      <circle className="fx-pulse" cx="60" cy="60" r="52" />
      <circle className="fx-pulse" style={{ animationDelay: "-1s" }} cx="60" cy="60" r="36" />
      <circle className="fx-pulse" style={{ animationDelay: "-2s" }} cx="60" cy="60" r="20" />
      <path d="M22 98 98 22" strokeWidth="5" strokeLinecap="round" />
    </svg>
  );
}

function Art({ children, viewBox = "0 0 240 120" }: { children: ReactNode; viewBox?: string }) {
  return (
    <svg aria-hidden="true" viewBox={viewBox} className="h-32 w-full" fill="none" fontFamily="JetBrains Mono, ui-monospace, monospace">
      {children}
    </svg>
  );
}

function Team() {
  const members = [
    { ...team.claude, x: 130, y: 32 },
    { ...team.antigravity, x: 350, y: 32 },
    { ...team.codex, x: 130, y: 104 },
    { ...team.opencode, x: 350, y: 104 },
  ];
  return (
    <Art viewBox="0 0 480 136">
      <path className="fx-flow" d="M130 32Q240 -6 350 32Q386 68 350 104Q240 142 130 104Q94 68 130 32" stroke="var(--accent)" strokeWidth="2" opacity="0.7" />
      <path className="fx-flow" d="M130 32 206 58M350 32 274 58M130 104 206 78M350 104 274 78" stroke="#64748b" strokeWidth="1.5" />
      <rect x="204" y="48" width="72" height="40" rx="12" fill="#064e3b" stroke="var(--accent)" strokeWidth="2" />
      {[222, 240, 258].map((x, n) => (
        <circle key={x} className="fx-pulse" style={{ animationDelay: `${-n * 0.5}s` }} cx={x} cy="68" r="4" fill="#a7f3d0" />
      ))}
      {members.map(({ x, y, handle, icon, color }) => (
        <g key={handle}>
          <circle cx={x} cy={y} r="21" fill="#020617" stroke={color} strokeWidth="2.5" />
          <image href={icon} x={x - 13} y={y - 13} width="26" height="26" />
          <text x={x < 240 ? x - 30 : x + 30} y={y + 4} textAnchor={x < 240 ? "end" : "start"} fontSize="12" fill="#e2e8f0">{handle}</text>
        </g>
      ))}
    </Art>
  );
}

// Square areas are proportional to the two macOS download sizes.
function Small() {
  return (
    <Art>
      <rect x="116" y="8" width="100" height="100" rx="12" stroke="#64748b" strokeWidth="2" strokeDasharray="6 6" />
      <text x="166" y="63" textAnchor="middle" fontSize="13" fill="#94a3b8">{`${downloadSizes.mac.t3.toFixed(0)} MB`}</text>
      <g className="fx-float">
        <rect x="45" y="61" width="27" height="27" rx="6" fill="var(--accent)" />
        <text x="58" y="108" textAnchor="middle" fontSize="13" fill="#e2e8f0">{`${downloadSizes.mac.xade.toFixed(1)} MB`}</text>
      </g>
      <path d="M24 66h14M18 76h20M24 86h14" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" opacity="0.6" />
    </Art>
  );
}

function Private() {
  return (
    <Art>
      {[56, 42].map((r, n) => (
        <circle key={r} className="fx-pulse" style={{ animationDelay: `${-n * 1.4}s` }} cx="120" cy="60" r={r} stroke="var(--accent)" strokeWidth="1.5" opacity="0.45" />
      ))}
      <path d="M120 24 150 35v23c0 20-13 32-30 39-17-7-30-19-30-39V35Z" fill="#020617" stroke="var(--accent)" strokeWidth="3" strokeLinejoin="round" />
      <path d="m107 60 10 10 18-20" stroke="var(--accent)" strokeWidth="5" strokeLinecap="round" strokeLinejoin="round" />
    </Art>
  );
}

function Tiles() {
  return (
    <Art>
      {[0, 1, 2, 3, 4, 5].map((n) => {
        const x = 18 + (n % 3) * 70;
        const y = 10 + Math.floor(n / 3) * 54;
        return (
          <g key={n} className="fx-pop" style={{ animationDelay: `${n * 0.35}s` }}>
            <rect x={x} y={y} width="62" height="46" rx="7" fill="#020617" stroke="var(--accent)" strokeWidth="1.5" />
            <path d={`M${x} ${y + 12}h62`} stroke="var(--accent)" opacity="0.5" />
            <circle cx={x + 8} cy={y + 6} r="2.5" fill="var(--accent)" />
            <path d={`M${x + 8} ${y + 21}h${40 - (n % 3) * 8}M${x + 8} ${y + 29}h${24 + (n % 2) * 18}M${x + 8} ${y + 37}h30`} stroke="#64748b" strokeWidth="2.5" strokeLinecap="round" />
          </g>
        );
      })}
    </Art>
  );
}

function Diff() {
  const lines = [[16, "#64748b", 120], [36, "#fb7185", 96], [56, "#34d399", 132], [76, "#34d399", 104], [96, "#64748b", 80]] as const;
  return (
    <Art>
      {lines.map(([y, color, width]) => (
        <g key={y}>
          <rect x="14" y={y - 7} width="152" height="16" rx="4" fill={color} opacity={color === "#64748b" ? 0.08 : 0.2} />
          <path d={`M24 ${y + 1}h${width}`} stroke={color} strokeWidth="4" strokeLinecap="round" />
        </g>
      ))}
      <g className="fx-pop">
        <circle cx="204" cy="38" r="19" fill="#022c22" stroke="#34d399" strokeWidth="2.5" />
        <path d="m195 38 7 7 12-14" stroke="#34d399" strokeWidth="3.5" strokeLinecap="round" strokeLinejoin="round" />
      </g>
      <circle cx="204" cy="84" r="19" fill="#1f0a10" stroke="#fb7185" strokeWidth="2.5" />
      <path d="m197 77 14 14m0-14-14 14" stroke="#fb7185" strokeWidth="3.5" strokeLinecap="round" />
    </Art>
  );
}

function Switch() {
  return (
    <Art>
      <circle cx="48" cy="60" r="28" fill="#020617" stroke="#64748b" strokeWidth="2.5" />
      <image href={clis.claude.icon} x="30" y="42" width="36" height="36" />
      <path className="fx-flow" d="M74 40Q120 2 166 40" stroke="var(--accent)" strokeWidth="2.5" />
      <path d="m158 25 9 16-18 1" stroke="var(--accent)" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round" />
      <circle className="fx-pulse" cx="192" cy="60" r="34" stroke="var(--accent)" opacity="0.5" />
      <circle cx="192" cy="60" r="28" fill="#020617" stroke="var(--accent)" strokeWidth="2.5" />
      <image href={clis.opencode.icon} x="174" y="42" width="36" height="36" />
      <g className="fx-float">
        <rect x="104" y="46" width="32" height="42" rx="5" fill="#0f172a" stroke="var(--accent)" strokeWidth="2" />
        <path d="M111 57h18M111 66h18M111 75h11" stroke="#cbd5e1" strokeWidth="2.5" strokeLinecap="round" />
      </g>
    </Art>
  );
}

/** One look per reason, in the order of `reasons` in t3Content.ts. */
export const reasonStyles = [
  { Art: Team, accent: "#10b981", span: "sm:col-span-2" },
  { Art: Small, accent: "#22d3ee", span: "" },
  { Art: Private, accent: "#a78bfa", span: "" },
  { Art: Tiles, accent: "#38bdf8", span: "" },
  { Art: Diff, accent: "#34d399", span: "" },
  { Art: Switch, accent: "#fbbf24", span: "sm:col-span-2 lg:col-span-3 lg:flex-row lg:items-center lg:gap-10" },
];
