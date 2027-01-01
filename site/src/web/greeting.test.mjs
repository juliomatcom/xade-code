import assert from "node:assert/strict";
import { test } from "node:test";
import { initialState, isBlank, reduce } from "./store.ts";

const open = (over) => reduce(initialState, { type: "session_snapshot", id: "s", kind: "single", messages: [], ...over }).opened;

test("a new chat knows its CLI before the desktop lists it, and greets until something is said", () => {
  const chat = open({ provider: "codex" });
  assert.equal(chat.provider, "codex");
  assert.ok(isBlank(chat.thread));
  const message = { id: "u", seq: 1, role: "user", text: "hi", created_at: 1 };
  assert.ok(!isBlank(open({ messages: [message] }).thread));
  assert.ok(!isBlank(open({ live_text: "On it" }).thread));
  assert.ok(!isBlank(open({ has_older: true }).thread));
  for (const status of ["starting", "streaming", "needs_approval", "error"]) assert.ok(!isBlank({ ...chat.thread, status }), status);
  assert.ok(!isBlank({ ...chat.thread, liveThinking: 12 }));
  assert.ok(isBlank({ ...chat.thread, status: "closed" }), "an unused team from Recent");
  assert.equal(open({}).provider, undefined, "an older desktop leaves it out");
});

test("team members carry their CLI and role, in the team's order", () => {
  const member = (session_id, provider, role) => ({ session_id, handle: session_id, status: "idle", messages: [], pending_permissions: [], provider, role });
  const { members } = open({ kind: "multi", member_snapshots: [member("b", "claude", "Lead"), member("a", "codex")] });
  assert.deepEqual(Object.values(members).map((m) => [m.provider, m.role]), [["claude", "Lead"], ["codex", undefined]]);
});
