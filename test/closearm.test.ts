import { test } from "node:test";
import assert from "node:assert/strict";
import { CLOSE_ARM_MIN_MS, CLOSE_ARM_WINDOW_MS, closeClickStep } from "../src/closearm.ts";

test("a first click arms and never closes", () => {
  assert.equal(closeClickStep(null, 0), "arm");
  assert.equal(closeClickStep(null, 123_456), "arm");
});

test("a fast double-click is ignored, so it cannot close", () => {
  // A typical OS double-click lands 100–400 ms apart.
  for (const gap of [0, 1, 100, 250, CLOSE_ARM_MIN_MS - 1]) {
    assert.equal(closeClickStep(1000, 1000 + gap), "ignore", `gap ${gap}`);
  }
});

test("a deliberate second click inside the window closes", () => {
  assert.equal(closeClickStep(1000, 1000 + CLOSE_ARM_MIN_MS), "close");
  assert.equal(closeClickStep(1000, 1000 + 1500), "close");
  assert.equal(closeClickStep(1000, 1000 + CLOSE_ARM_WINDOW_MS - 1), "close");
});

test("a click after the window runs out arms again instead of closing", () => {
  assert.equal(closeClickStep(1000, 1000 + CLOSE_ARM_WINDOW_MS), "arm");
  assert.equal(closeClickStep(1000, 1000 + 60_000), "arm");
});

test("a clock that went backwards never reads as a confirm", () => {
  assert.equal(closeClickStep(5000, 4000), "arm");
});

test("the ignore band is shorter than the confirm window", () => {
  // Otherwise no click could ever close.
  assert.ok(CLOSE_ARM_MIN_MS > 0 && CLOSE_ARM_MIN_MS < CLOSE_ARM_WINDOW_MS);
});
