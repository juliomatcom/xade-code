import assert from "node:assert/strict";
import { test } from "node:test";
import { soloChoice } from "./solo.ts";

const claude = {
  id: "claude",
  name: "Claude",
  models: [
    { id: "opus", label: "Opus", efforts: ["default", "low", "high"] },
    { id: "haiku", label: "Haiku" },
  ],
  next_model: "opus",
  next_effort: "high",
};

test("the desktop's next model and thinking level are the start", () => {
  const c = soloChoice(claude, null, null);
  assert.deepEqual([c.model, c.label, c.effort], ["opus", "Opus", "high"]);
});

test("a pick wins, and a level the model does not take falls back", () => {
  assert.equal(soloChoice(claude, null, "low").effort, "low");
  assert.equal(soloChoice(claude, null, "max").effort, "default");
  const haiku = soloChoice(claude, "haiku", "high");
  assert.deepEqual([haiku.model, haiku.effort, haiku.efforts], ["haiku", "default", []]);
});

test("an older desktop says neither, so it decides", () => {
  const old = { id: "claude", name: "Claude", models: [{ id: "opus", label: "Opus" }] };
  assert.equal(soloChoice(old, null, null).model, "");
  assert.equal(soloChoice(undefined, null, null).model, "");
});
