// Tool calls grouped under one row, as the app does (`transcript.rs::tool_runs`, `tool_card::group`).

import type { RemoteMessage } from "./types.ts";

/// Code changes keep their own row and a question shows what was answered, so both end a run.
const UNGROUPED = new Set(["Edit", "MultiEdit", "Write", "NotebookEdit", "edit_file", "AskUserQuestion"]);

function groupable(m: RemoteMessage): boolean {
  return m.role === "tool_call" && !UNGROUPED.has(m.tool_name ?? "");
}

/// Runs of two or more consecutive groupable tool calls (their results interleaved), as
/// `[first, last]` message indexes.
export function toolRuns(messages: RemoteMessage[]): [number, number][] {
  const runs: [number, number][] = [];
  let i = 0;
  while (i < messages.length) {
    if (!groupable(messages[i])) {
      i += 1;
      continue;
    }
    const start = i;
    let end = i;
    let calls = 0;
    while (i < messages.length && (groupable(messages[i]) || messages[i].role === "tool_result")) {
      if (groupable(messages[i])) calls += 1;
      end = i;
      i += 1;
    }
    if (calls >= 2) runs.push([start, end]);
  }
  return runs;
}

export type ToolStatus = "running" | "done" | "failed";

export interface ToolGroupInfo {
  total: number;
  /// Tool names in first-use order with their counts: "Bash ×3 · Read".
  names: string;
  failed: number;
  /// Running while any call runs; otherwise the outcome of the last call.
  status: ToolStatus;
}

export function toolStatus(result: RemoteMessage | undefined): ToolStatus {
  return result ? (result.is_error ? "failed" : "done") : "running";
}

export function toolGroup(calls: RemoteMessage[], results: Map<string, RemoteMessage>): ToolGroupInfo {
  const counts = new Map<string, number>();
  for (const c of calls) {
    const name = c.tool_name ?? "tool";
    counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  const names = [...counts].map(([name, k]) => (k > 1 ? `${name} ×${k}` : name)).join(" · ");
  const statuses = calls.map((c) => toolStatus(c.tool_use_id ? results.get(c.tool_use_id) : undefined));
  return {
    total: calls.length,
    names,
    failed: statuses.filter((s) => s === "failed").length,
    status: statuses.includes("running") ? "running" : (statuses.at(-1) ?? "done"),
  };
}
