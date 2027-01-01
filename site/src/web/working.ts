// What the working line of a running turn says, as on the desktop (`ui/working.rs`).
import type { Thread } from "./store.ts";

const LABEL_LIMIT = 48;

export type Doing = { kind: "waiting" | "thinking" | "working" } | { kind: "tool"; label: string };

export interface Working {
  doing: Doing;
  /** Text is streaming: the line keeps its space and draws nothing. */
  writing: boolean;
  /** When the turn's prompt arrived, unix milliseconds; absent when it is not loaded. */
  since?: number;
}

const clip = (s: string) => {
  const chars = Array.from(s);
  return chars.length > LABEL_LIMIT ? `${chars.slice(0, LABEL_LIMIT).join("")}\u2026` : s;
};

/** A command as typed, or the tool's name with its file's name. */
export function toolLabel(name: string, payload?: string | null): string {
  let input: Record<string, unknown> = {};
  try {
    input = JSON.parse(payload ?? "") ?? {};
  } catch {
    // Not JSON: the name alone.
  }
  const field = (...keys: string[]) =>
    keys.map((k) => input[k]).find((v): v is string => typeof v === "string" && v !== "");
  const command = field("command");
  if (command) return clip(command.split("\n").map((l) => l.trim()).find(Boolean) ?? "");
  const short = name.split("__").pop() ?? name;
  const path = field("file_path", "notebook_path", "path", "filePath", "Path");
  return clip(path ? `${short} ${path.split(/[/\\]/).filter(Boolean).pop() ?? path}` : short);
}

/** The working line of `thread`, or `null` when no turn runs. */
export function working(thread: Pick<Thread, "status" | "messages" | "liveText" | "liveThinking">): Working | null {
  const { status, messages } = thread;
  if (status !== "starting" && status !== "streaming" && status !== "needs_approval") return null;
  let start = messages.length - 1;
  while (start >= 0 && messages[start].role !== "user" && !messages[start].starts_turn) start--;
  const since = start >= 0 && status !== "starting" ? messages[start].created_at * 1000 : undefined;
  const writing = status === "streaming" && thread.liveText !== "";
  if (status === "needs_approval") return { doing: { kind: "waiting" }, writing, since };
  const ended = new Set<string>();
  for (let i = messages.length - 1; i > start; i--) {
    const m = messages[i];
    if (m.role === "tool_result" && m.tool_use_id) ended.add(m.tool_use_id);
    else if (m.role === "tool_call" && m.tool_use_id && !ended.has(m.tool_use_id)) {
      return { doing: { kind: "tool", label: toolLabel(m.tool_name ?? "", m.tool_payload) }, writing, since };
    }
  }
  return { doing: { kind: thread.liveThinking !== null ? "thinking" : "working" }, writing, since };
}

export function elapsed(secs: number): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  if (secs < 60) return `${secs}s`;
  if (secs < 3600) return `${Math.floor(secs / 60)}m ${pad(secs % 60)}s`;
  return `${Math.floor(secs / 3600)}h ${pad(Math.floor(secs / 60) % 60)}m`;
}
