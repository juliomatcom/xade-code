import { test } from "node:test";
import assert from "node:assert/strict";
import { dismissInstall, install, installOffer, startInstall } from "./install.ts";

test("a phone is offered the app until it is dismissed, a computer is not", () => {
  const kept = new Map();
  const on = {};
  let coarse = false;
  let held = 0;
  let prompted = 0;
  globalThis.localStorage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, v) };
  globalThis.matchMedia = () => ({ matches: coarse });
  globalThis.window = { addEventListener: (name, f) => (on[name] = f) };
  startInstall();
  const offer = () => on.beforeinstallprompt({ preventDefault: () => held++, prompt: async () => prompted++ });

  offer();
  assert.equal(installOffer(), null);
  assert.equal(held, 0);

  coarse = true;
  offer();
  assert.ok(installOffer());
  install();
  assert.equal(prompted, 1);
  assert.equal(installOffer(), null);

  offer();
  dismissInstall();
  offer();
  assert.equal(installOffer(), null);
});
