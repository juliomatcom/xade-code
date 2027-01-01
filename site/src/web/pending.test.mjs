import { test } from "node:test";
import assert from "node:assert/strict";
import { addPending, applyEvent, initialState, reduce, stillThere } from "./store.ts";

const open = (kind) => reduce(initialState, { type: "session_snapshot", id: "s", kind, messages: [] }).opened;
const user = (id) => ({ id, seq: 0, role: "user", text: "hi", created_at: 0 });

test("a sent text is held until the desktop echoes it, one echo per send", () => {
  let o = addPending(addPending(open("single"), "one"), "two");
  o = applyEvent(o, { type: "status_changed", status: "starting" });
  assert.deepEqual(o.pending, ["one", "two"]);
  o = applyEvent(o, { type: "message_added", message: user("a") });
  assert.deepEqual(o.pending, ["two"]);
  // A repeat of the same message is not a second echo.
  o = applyEvent(o, { type: "message_added", message: user("a") });
  assert.deepEqual(o.pending, ["two"]);
});

test("a team send settles on the feed's user entry, not the members' copies", () => {
  let o = addPending(open("multi"), "hi");
  o = applyEvent(o, { type: "message_added", member_id: "m", message: user("a") });
  assert.deepEqual(o.pending, ["hi"]);
  o = applyEvent(o, { type: "team_message_added", message: { id: "t", seq: 0, sender_handle: null, targets: [], text: "hi", created_at: 0 } });
  assert.deepEqual(o.pending, []);
});

test("a refusal drops what was waiting", () => {
  const o = applyEvent(addPending(open("single"), "hi"), { type: "error", message: "no" });
  assert.deepEqual(o.pending, []);
});

test("a new chat with no message is followed again after a resume, a removed one is not", () => {
  const chat = { id: "s", kind: "single" };
  assert.equal(stillThere([], chat, new Set()), true);
  assert.equal(stillThere([chat], chat, new Set(["s"])), true);
  assert.equal(stillThere([], chat, new Set(["s"])), false);
});
