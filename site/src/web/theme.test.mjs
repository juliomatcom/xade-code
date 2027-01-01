import { test } from "node:test";
import assert from "node:assert/strict";
import { loadTheme, saveTheme, startTheme } from "./theme.ts";

test("system until one is picked, and the pick is remembered", () => {
  const kept = new Map();
  globalThis.localStorage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, v) };
  globalThis.document = { documentElement: { dataset: {} }, querySelector: () => null };
  assert.equal(loadTheme(), "system");
  saveTheme("light");
  assert.equal(loadTheme(), "light");
  assert.equal(document.documentElement.dataset.theme, "light");
});

test("blocked storage follows the system without throwing", () => {
  globalThis.localStorage = { getItem: () => { throw new Error("blocked"); }, setItem: () => { throw new Error("blocked"); } };
  globalThis.document = { documentElement: { dataset: {} }, querySelector: () => null };
  assert.equal(loadTheme(), "system");
  saveTheme("light");
});

test("system follows the phone, also when it changes", () => {
  let dark = false;
  let changed;
  globalThis.matchMedia = () => ({ get matches() { return dark; }, addEventListener: (_, f) => (changed = f) });
  globalThis.localStorage = { getItem: () => "system", setItem: () => {} };
  globalThis.document = { documentElement: { dataset: {} }, querySelector: () => null };
  startTheme();
  assert.equal(document.documentElement.dataset.theme, "light");
  dark = true;
  changed();
  assert.equal(document.documentElement.dataset.theme, "dark");
});
