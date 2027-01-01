import assert from "node:assert/strict";
import test from "node:test";
import { elapsed, toolLabel, working } from "./working.ts";

const thread = (over) => ({ status: "streaming", messages: [], liveText: "", liveThinking: null, ...over });
const message = (role, over) => ({ role, created_at: 10, ...over });

test("a running turn says what it is doing, from its own open tool calls", () => {
  const old = message("tool_call", { tool_use_id: "a", tool_name: "Bash", tool_payload: '{"command":"old"}' });
  const prompt = message("user", { created_at: 20 });
  const call = message("tool_call", { tool_use_id: "b", tool_name: "Read", tool_payload: '{"file_path":"/x/feed.rs"}' });
  const messages = [old, prompt, call];
  assert.deepEqual(working(thread({ messages })), { doing: { kind: "tool", label: "Read feed.rs" }, writing: false, since: 20000 });
  const done = [...messages, message("tool_result", { tool_use_id: "b" })];
  assert.equal(working(thread({ messages: done })).doing.kind, "working");
  assert.equal(working(thread({ messages: done, liveThinking: 5 })).doing.kind, "thinking");
  assert.equal(working(thread({ liveText: "Hi" })).writing, true);
  assert.equal(working(thread({ status: "needs_approval", messages })).doing.kind, "waiting");
  assert.equal(working(thread({ status: "idle", messages })), null);
});

test("a tool is named by its command or file", () => {
  assert.equal(toolLabel("Bash", '{"command":"\\n cargo test\\n-q"}'), "cargo test");
  assert.equal(toolLabel("mcp__x__deploy", '{"env":"a"}'), "deploy");
  assert.equal(toolLabel("Edit", "not json"), "Edit");
  assert.equal(toolLabel("Bash", JSON.stringify({ command: "x".repeat(60) })), `${"x".repeat(48)}\u2026`);
});

test("elapsed time matches the desktop", () => {
  assert.deepEqual([5, 65, 3720].map(elapsed), ["5s", "1m 05s", "1h 02m"]);
});
