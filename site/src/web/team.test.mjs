import assert from "node:assert/strict";
import test from "node:test";
import { composeTeamText, effectiveTarget, parseTarget, stripTarget } from "./team.ts";

const handles = ["neon", "Opus-1"];

test("parsing an inline target keeps only known handles, case-insensitively", () => {
  assert.equal(parseTarget("@neon: fix it", handles), "neon");
  assert.equal(parseTarget("  @opus-1:  hi", handles), "Opus-1");
  assert.equal(parseTarget("@unknown: hi", handles), null);
  assert.equal(parseTarget("hi @neon: there", handles), null);
  assert.equal(parseTarget("@neon hi", handles), null);
});

test("stripping a known leading target removes its prefix and following spaces", () => {
  assert.equal(stripTarget("@neon:   fix it", handles), "fix it");
  assert.equal(stripTarget("@unknown: fix it", handles), "@unknown: fix it");
  assert.equal(stripTarget("fix it", handles), "fix it");
});

test("a typed @prefix is stripped when a handle is picked", () => {
  assert.equal(stripTarget("@ne", handles), "");
  assert.equal(stripTarget("  @ne", handles), "");
  assert.equal(stripTarget("@ne ", handles), "");
  assert.equal(stripTarget("@", handles), "");
});

test("the effective target prefers an inline target, then a still-valid sticky one", () => {
  assert.equal(effectiveTarget("@neon: hi", handles, "Opus-1"), "neon");
  assert.equal(effectiveTarget("hi", handles, "Opus-1"), "Opus-1");
  assert.equal(effectiveTarget("hi", handles, "gone"), null);
  assert.equal(effectiveTarget("hi", handles, null), null);
});

test("sticky target composes the outgoing message, and old desktops get the wire form", () => {
  assert.equal(composeTeamText("hi", handles, null, 8), "hi");
  assert.equal(composeTeamText(" hi ", handles, "neon", 8), "@neon: hi");
  assert.equal(composeTeamText("@Opus-1: hi", handles, "neon", 8), "@Opus-1: hi");
  assert.equal(composeTeamText("hi", handles, "neon", 4), "#neon: hi");
  assert.equal(composeTeamText("hi", handles, "gone", 8), "hi");
});
