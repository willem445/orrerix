// The automatic reconnect policy of a kept remote pane (#3980), on a fake clock.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  KEEP_RETRY_WAITS_MS,
  KeepRetry,
  RestoredAttempt,
  countdownText,
  secondsLeft,
  type KeepExit,
} from "../src/keepretry.ts";

const ID = "orx-0123456789abcdef";

function clock(start = 1_000_000): { now: () => number; advance(ms: number): void } {
  let t = start;
  return { now: () => t, advance: (ms) => (t += ms) };
}

const drop = (over: Partial<KeepExit> = {}): KeepExit => ({
  keepId: ID,
  code: 255,
  expected: false,
  report: "tmux-new",
  origin: "human",
  ...over,
});

test("after a drop: waits of 1, 3, 8, 20 and 45 seconds, then it stops", () => {
  const c = clock();
  const r = new KeepRetry(c.now);
  const waits: number[] = [];
  // The first exit is the drop itself; every later one is an attempt that could not connect.
  let exit = drop();
  for (;;) {
    const step = r.afterExit(exit);
    if (step.kind !== "wait") {
      assert.equal(step.kind, "exhausted");
      break;
    }
    waits.push(step.dueAt - c.now());
    assert.equal(step.of, 5);
    assert.equal(step.attempt, waits.length);
    c.advance(step.dueAt - c.now());
    exit = drop({ origin: "retry", report: null });
  }
  assert.deepEqual(waits, [1000, 3000, 8000, 20000, 45000]);
  assert.deepEqual([...KEEP_RETRY_WAITS_MS], waits);
});

test("an attempt that reports tmux-attached starts the count again", () => {
  const c = clock();
  const r = new KeepRetry(c.now);
  r.afterExit(drop());
  r.afterExit(drop({ origin: "retry", report: null }));
  const third = r.afterExit(drop({ origin: "retry", report: null }));
  assert.equal(third.kind === "wait" && third.attempt, 3);
  // Attempt 3 attached, worked for a while, then dropped again.
  const again = r.afterExit(drop({ origin: "retry", report: "tmux-attached" }));
  assert.equal(again.kind === "wait" && again.attempt, 1);
  assert.equal(again.kind === "wait" && again.dueAt - c.now(), 1000);
});

test("no attempt without a report", () => {
  assert.equal(new KeepRetry(clock().now).afterExit(drop({ report: null })).kind, "none");
});

test("no attempt after a plain-mode report", () => {
  const r = new KeepRetry(clock().now);
  assert.equal(r.afterExit(drop({ report: "plain-missing" })).kind, "none");
  assert.equal(r.afterExit(drop({ report: "plain-old" })).kind, "none");
  assert.equal(r.afterExit(drop({ report: "gone" })).kind, "none");
});

test("no attempt for an exit code other than 255", () => {
  const r = new KeepRetry(clock().now);
  for (const code of [0, 1, 75, 76, 130, null]) assert.equal(r.afterExit(drop({ code })).kind, "none", String(code));
  assert.equal(r.afterExit(drop()).kind, "wait", "the control: 255 does");
});

test("no attempt for an expected exit", () => {
  assert.equal(new KeepRetry(clock().now).afterExit(drop({ expected: true })).kind, "none");
});

test("no attempt for a pane with no keep id", () => {
  assert.equal(new KeepRetry(clock().now).afterExit(drop({ keepId: null })).kind, "none");
});

test("only a retry spawn may continue without a report; a restored or human one may not", () => {
  const r = new KeepRetry(clock().now);
  assert.equal(r.afterExit(drop({ origin: "restored", report: null })).kind, "none", "the restored attempt is one");
  assert.equal(r.afterExit(drop({ origin: "human", report: null })).kind, "none");
  assert.equal(r.afterExit(drop({ origin: "retry", report: null })).kind, "wait", "the control");
});

test("Stop retrying ends it, and so does a refusal; a human Reconnect starts it again", () => {
  const r = new KeepRetry(clock().now);
  assert.equal(r.afterExit(drop()).kind, "wait");
  r.stop();
  assert.equal(r.isStopped, true);
  assert.equal(r.afterExit(drop({ origin: "retry", report: null })).kind, "none");
  assert.equal(r.afterExit(drop()).kind, "none", "even a fresh drop, until a human acts");
  r.humanReconnect();
  const step = r.afterExit(drop());
  assert.equal(step.kind === "wait" && step.attempt, 1, "the count starts over");
});

test("a restored pane: one attempt, only when it is on screen, never a second", () => {
  const a = new RestoredAttempt();
  assert.equal(a.take(false), false, "off screen: wait");
  assert.equal(a.isSpent, false);
  assert.equal(a.take(true), true, "first on screen: go");
  assert.equal(a.take(true), false, "never a second");
  assert.equal(a.take(false), false);
});

test("the countdown counts whole seconds down to the attempt", () => {
  const c = clock();
  const step = { attempt: 2, of: 5, dueAt: c.now() + 3000 };
  assert.equal(secondsLeft(step.dueAt, c.now()), 3);
  assert.equal(countdownText(step, c.now()), "Attaching again in 3 s (attempt 2 of 5).");
  c.advance(2500);
  assert.equal(secondsLeft(step.dueAt, c.now()), 1);
  c.advance(1000);
  assert.equal(secondsLeft(step.dueAt, c.now()), 0);
  assert.match(countdownText(step, c.now()), /^Attaching again \(attempt 2 of 5\)/);
});
