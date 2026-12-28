import assert from "node:assert/strict";
import test from "node:test";
import { initialState, reduce } from "./store.ts";

const snapshot = (over = {}) => ({
  type: "session_snapshot",
  id: "s1",
  kind: "single",
  messages: [],
  ...over,
});

test("Auto mode comes from the single and member snapshots, off when absent", () => {
  let state = reduce(initialState, snapshot({ auto_mode: true }));
  assert.equal(state.opened.thread.autoMode, true);
  state = reduce(initialState, snapshot());
  assert.equal(state.opened.thread.autoMode, false);

  const multi = reduce(
    initialState,
    snapshot({
      id: "m1",
      kind: "multi",
      auto_mode: false,
      member_snapshots: [
        { session_id: "a", handle: "neon", status: "idle", messages: [], pending_permissions: [], auto_mode: true },
        { session_id: "b", handle: "opus", status: "idle", messages: [], pending_permissions: [] },
      ],
    }),
  );
  assert.equal(multi.opened.members.a.thread.autoMode, true);
  assert.equal(multi.opened.members.b.thread.autoMode, false);
});

test("an auto_mode_changed delta updates the right thread only", () => {
  let state = reduce(
    initialState,
    snapshot({
      id: "m1",
      kind: "multi",
      member_snapshots: [
        { session_id: "a", handle: "neon", status: "idle", messages: [], pending_permissions: [], auto_mode: false },
        { session_id: "b", handle: "opus", status: "idle", messages: [], pending_permissions: [], auto_mode: false },
      ],
    }),
  );
  state = reduce(state, {
    type: "session_event",
    id: "m1",
    kind: "multi",
    event: { type: "auto_mode_changed", member_id: "b", auto_mode: true },
  });
  assert.equal(state.opened.members.a.thread.autoMode, false);
  assert.equal(state.opened.members.b.thread.autoMode, true);
});
