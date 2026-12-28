import assert from "node:assert/strict";
import test from "node:test";
import { toolGroup, toolRuns } from "./tools.ts";

const call = (id, tool_name) => ({ id: `call-${id}`, seq: 0, role: "tool_call", text: "", created_at: 0, tool_name, tool_use_id: id });
const result = (id, is_error = false) => ({ id: `res-${id}`, seq: 0, role: "tool_result", text: "ok", created_at: 0, tool_use_id: id, is_error });
const say = (role, text) => ({ id: text, seq: 0, role, text, created_at: 0 });

test("consecutive tool calls group unless a code change, a question or text splits them", () => {
  const messages = [
    say("user", "go"),
    call("a", "Bash"),
    result("a"),
    call("b", "Read"),
    result("b"),
    say("assistant", "text"),
    call("c", "Bash"),
    result("c"),
    call("d", "Edit"),
    result("d"),
    call("e", "Bash"),
    call("f", "Bash"),
    say("assistant", "more"),
    call("g", "Bash"),
    call("h", "AskUserQuestion"),
    call("i", "Bash"),
  ];
  assert.deepEqual(toolRuns(messages), [
    [1, 4],
    [10, 11],
  ]);
});

test("the group line counts tools in first-use order, failures, and runs while any call runs", () => {
  const calls = [call("a", "Bash"), call("b", "Read"), call("c", "Bash"), call("d", "Bash")];
  const results = new Map([
    ["a", result("a")],
    ["b", result("b", true)],
    ["c", result("c")],
  ]);
  assert.deepEqual(toolGroup(calls, results), { total: 4, names: "Bash ×3 · Read", failed: 1, status: "running" });
  results.set("d", result("d"));
  assert.equal(toolGroup(calls, results).status, "done", "the last call's outcome once none runs");
  results.set("d", result("d", true));
  assert.equal(toolGroup(calls, results).status, "failed");
});
