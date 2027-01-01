import { useEffect, useRef, useState } from "react";
import { CliIcon } from "./Providers.tsx";
import { useT } from "./useT.ts";
import { elapsed } from "./working.ts";
import type { Working } from "./working.ts";

/// A label stays this long before another replaces it, so quick tools do not flicker.
const HOLD = 1000;
/// Without streamed text this long before a line is drawn again.
const QUIET = 1000;
/// The last lines stay this long after the team's last turn ends, covering a hand-off.
const LINGER = 1000;

export type WorkingLine = Working & { id: string; provider?: string | null; handle?: string };

function Line({ line, index }: { line: WorkingLine; index: number }) {
  const t = useT();
  const waiting = line.doing.kind === "waiting";
  const text = line.doing.kind === "tool" ? line.doing.label : t(`working_${line.doing.kind}`);

  const [label, setLabel] = useState(text);
  const labelSince = useRef(Date.now());
  useEffect(() => {
    if (text === label) return;
    const show = () => {
      labelSince.current = Date.now();
      setLabel(text);
    };
    const left = waiting ? 0 : labelSince.current + HOLD - Date.now();
    if (left <= 0) return show();
    const timer = setTimeout(show, left);
    return () => clearTimeout(timer);
  }, [text, label, waiting]);

  const [wrote, setWrote] = useState(line.writing);
  useEffect(() => {
    if (line.writing) return setWrote(true);
    const timer = setTimeout(() => setWrote(false), QUIET);
    return () => clearTimeout(timer);
  }, [line.writing]);
  const hidden = !waiting && (line.writing || wrote);

  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (line.since === undefined || hidden) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [line.since, hidden]);

  return (
    <div className={`working-line${hidden ? " hidden" : ""}${waiting ? " waiting" : ""}`}>
      {/* Each line's hop trails the one above it. */}
      <span className="hopper" style={{ animationDelay: `${(index % 4) * 0.15 - 0.6}s` }}>
        <CliIcon provider={line.provider} size={20} />
      </span>
      {line.handle && <strong>{line.handle}</strong>}
      <span className="working-label">{waiting ? text : label}</span>
      {line.since !== undefined && <span className="muted small working-time">{elapsed(Math.max(0, Math.floor((now - line.since) / 1000)))}</span>}
    </div>
  );
}

/// One line per running turn at the end of a chat, keeping its space from start to end.
export function WorkingLines({ lines, linger = false }: { lines: WorkingLine[]; linger?: boolean }) {
  const last = useRef<WorkingLine[]>([]);
  const rows = useRef(0);
  const [, setExpired] = useState(0);
  const idle = lines.length === 0;
  if (!idle) last.current = lines;
  useEffect(() => {
    if (!idle || !linger || last.current.length === 0) return;
    const timer = setTimeout(() => {
      last.current = [];
      setExpired((n) => n + 1);
    }, LINGER);
    return () => clearTimeout(timer);
  }, [idle, linger]);
  const shown = !idle ? lines : linger ? last.current : [];
  rows.current = shown.length === 0 ? 0 : Math.max(rows.current, shown.length);
  if (rows.current === 0) return null;
  return (
    <div className="working">
      {shown.map((line, i) => (
        <Line key={`${line.id}:${line.since}`} line={line} index={i} />
      ))}
      {Array.from({ length: rows.current - shown.length }, (_, i) => (
        <div key={i} className="working-line" />
      ))}
    </div>
  );
}
