// The lifetime of the background ssh sessions (#3953): reference counting with a linger, the
// quiet time of a machine that cannot be read, and one open per machine. Fake I/O and a fake
// clock; nothing here opens a connection. `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  BACKOFF_BASE_MS,
  BACKOFF_BROKEN_BASE_MS,
  BACKOFF_CAP_MS,
  COOLDOWN_SLOW_MS,
  LINGER_MS,
  SWEEP_MS,
  backoffMs,
  ProbeHub,
  type ProbeClock,
  type ProbeIo,
} from "../src/remoteprobehub.ts";
import type { ProbeOpenResult, ProbeReply } from "../src/remoteprobemodel.ts";

class FakeClock implements ProbeClock {
  t = 1_000_000;
  private nextId = 1;
  timers = new Map<number, { at: number; fn: () => void }>();
  now(): number {
    return this.t;
  }
  setTimer(fn: () => void, ms: number): unknown {
    const id = this.nextId++;
    this.timers.set(id, { at: this.t + ms, fn });
    return id;
  }
  clearTimer(h: unknown): void {
    this.timers.delete(h as number);
  }
  /** Move time forward, firing every timer that comes due, in order. */
  advance(ms: number): void {
    const end = this.t + ms;
    for (;;) {
      const due = [...this.timers.entries()].filter(([, v]) => v.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
      if (!due) break;
      this.timers.delete(due[0]);
      this.t = Math.max(this.t, due[1].at);
      due[1].fn();
    }
    this.t = end;
  }
}

class FakeIo implements ProbeIo {
  opens: string[][] = [];
  requests: Array<{ id: string; op: string; arg: string; timeoutMs: number }> = [];
  closes: string[] = [];
  openAnswers: ProbeOpenResult[] = [];
  replies: ProbeReply[] = [];
  /** When set, `open` waits for it, so a test can hold an open in flight. */
  gate: Promise<void> | null = null;
  async open(id: string, args: string[]): Promise<ProbeOpenResult> {
    this.opens.push([id, ...args]);
    if (this.gate) await this.gate;
    return this.openAnswers.shift() ?? { kind: "ready", reused: false };
  }
  async request(id: string, op: string, arg: string, timeoutMs: number): Promise<ProbeReply> {
    this.requests.push({ id, op, arg, timeoutMs });
    return this.replies.shift() ?? { kind: "ok", code: 0, lines: ["Bmain"], truncated: false };
  }
  async close(id: string): Promise<void> {
    this.closes.push(id);
  }
}

function setup(hostArgs: string[] | null = ["-p", "22", "u@h"]) {
  const clock = new FakeClock();
  const io = new FakeIo();
  const hub = new ProbeHub(io, clock, async () => hostArgs);
  return { clock, io, hub };
}

test("the session opens on the first read, once, with the machine's host arguments", async () => {
  const { io, hub } = setup(["-p", "22", "u@h"]);
  const release = hub.acquire("m1");
  assert.equal(io.opens.length, 0, "nothing opens until something reads");
  assert.deepEqual(await hub.read("m1", "git-branch", "/srv"), { ok: true, lines: ["Bmain"], truncated: false });
  await hub.read("m1", "git-branch", "/srv");
  assert.deepEqual(io.opens, [["m1", "-p", "22", "u@h"]]);
  assert.equal(io.requests.length, 2);
  assert.equal(hub.state("m1"), "ready");
  release();
});

test("a read with no holder is refused and opens nothing", async () => {
  const { io, hub } = setup();
  assert.deepEqual(await hub.read("m1", "now", ""), { ok: false, reason: "not-held" });
  const release = hub.acquire("m1");
  release();
  assert.deepEqual(await hub.read("m1", "now", ""), { ok: false, reason: "not-held" }, "a released hold reads nothing");
  assert.equal(io.opens.length, 0);
});

test("the session closes after the last holder lets go and the linger passes, not before", async () => {
  const { clock, io, hub } = setup();
  const a = hub.acquire("m1");
  const b = hub.acquire("m1");
  await hub.read("m1", "now", "");
  assert.equal(hub.holders("m1"), 2);
  a();
  clock.advance(LINGER_MS * 3);
  assert.deepEqual(io.closes, [], "one holder is left");
  b();
  clock.advance(LINGER_MS - 1);
  assert.deepEqual(io.closes, [], "still lingering");
  clock.advance(1);
  await Promise.resolve();
  assert.deepEqual(io.closes, ["m1"], "closed once, at the end of the linger");
  assert.equal(hub.state("m1"), "idle");
  // Positive control: a read after that needs a new hold and then opens a new session.
  hub.acquire("m1");
  await hub.read("m1", "now", "");
  assert.equal(io.opens.length, 2);
});

test("a holder that arrives during the linger keeps the session", async () => {
  const { clock, io, hub } = setup();
  const a = hub.acquire("m1");
  await hub.read("m1", "now", "");
  a();
  clock.advance(LINGER_MS - 1_000);
  const b = hub.acquire("m1");
  clock.advance(LINGER_MS * 2);
  assert.deepEqual(io.closes, []);
  assert.equal(clock.timers.size, 0, "the linger timer was cancelled");
  await hub.read("m1", "now", "");
  assert.equal(io.opens.length, 1, "the same session answers");
  b();
  assert.equal(clock.timers.size, 1, "and letting go starts the linger again");
});

test("a holder that comes and goes inside the linger restarts the full linger, not the old one's remainder", async () => {
  const { clock, io, hub } = setup();
  const a = hub.acquire("m1");
  await hub.read("m1", "now", "");
  a();
  clock.advance(LINGER_MS - 1_000); // the first linger has 1 s left
  hub.acquire("m1")(); // a second holder arrives and leaves at once
  clock.advance(1_500); // the FIRST linger's end passes
  await Promise.resolve();
  assert.deepEqual(io.closes, [], "the old timer did not close the session");
  clock.advance(LINGER_MS - 1_501);
  assert.deepEqual(io.closes, [], "a full linger from the second release");
  clock.advance(1);
  await Promise.resolve();
  assert.deepEqual(io.closes, ["m1"]);
});

test("a release is safe to call twice", async () => {
  const { clock, hub } = setup();
  const a = hub.acquire("m1");
  hub.acquire("m1");
  a();
  a();
  assert.equal(hub.holders("m1"), 1);
  assert.equal(clock.timers.size, 0);
});

test("machines are independent", async () => {
  const { clock, io, hub } = setup();
  const a = hub.acquire("m1");
  hub.acquire("m2");
  await hub.read("m1", "now", "");
  await hub.read("m2", "now", "");
  a();
  clock.advance(LINGER_MS);
  await Promise.resolve();
  assert.deepEqual(io.closes, ["m1"]);
  assert.equal(hub.state("m2"), "ready");
});

const REFUSED = "user@gpu: Permission denied (publickey,password).";
const HOUR = 60 * 60_000;

test("a machine that refuses the login is never retried on a timer, only after a human acts", async () => {
  const { clock, io, hub } = setup();
  hub.acquire("m1");
  io.openAnswers.push({ kind: "unavailable", stderrTail: REFUSED });
  assert.deepEqual(await hub.read("m1", "git-branch", "/srv"), { ok: false, reason: "unavailable" });
  assert.equal(hub.state("m1"), "unavailable");
  // A pane open for a day: the 15 s and 20 s ticks keep reading, and not one of them connects.
  for (let hour = 0; hour < 24; hour++) {
    clock.advance(HOUR);
    assert.deepEqual(await hub.read("m1", "ls-dirs", "~"), { ok: false, reason: "unavailable" });
  }
  assert.equal(io.opens.length, 1, "one failed login in a day, not one every two minutes");
  assert.equal(io.requests.length, 0);
  assert.equal(hub.state("m1"), "unavailable");
  // A human acts (Reconnect, Start, a launch, editing or testing the machine): one read tries.
  hub.reset("m1");
  assert.equal((await hub.read("m1", "now", "")).ok, true);
  assert.equal(io.opens.length, 2);
});

test("a login refusal that is not recognised as a network problem is treated as the human's to fix", async () => {
  for (const tail of ["", "Host key verification failed.", "Too many authentication failures", "something new"]) {
    const { clock, io, hub } = setup();
    hub.acquire("m1");
    io.openAnswers.push({ kind: "unavailable", stderrTail: tail });
    await hub.read("m1", "now", "");
    clock.advance(1000 * HOUR);
    await hub.read("m1", "now", "");
    assert.equal(io.opens.length, 1, JSON.stringify(tail));
  }
});

test("a failure that may pass backs off: a minute, then double each time, never past an hour", async () => {
  const { clock, io, hub } = setup();
  hub.acquire("m1");
  const waits: number[] = [];
  for (let n = 1; n <= 9; n++) {
    io.openAnswers.push({ kind: "unavailable", stderrTail: "ssh: connect to host gpu port 22: Connection timed out" });
    await hub.read("m1", "now", ""); // fails at once
    const before = clock.now();
    // Find the quiet time by stepping a second at a time until a read opens again.
    let step = 0;
    while (hub.state("m1") === "unavailable") {
      clock.advance(1000);
      step += 1000;
      if (step > 2 * HOUR) break;
    }
    waits.push(clock.now() - before);
  }
  assert.deepEqual(waits.slice(0, 4), [60_000, 120_000, 240_000, 480_000]);
  assert.equal(waits[waits.length - 1], HOUR, "capped at an hour");
  assert.ok(waits.every((w) => w <= HOUR));
  // A success starts the sequence over.
  io.openAnswers.push({ kind: "unavailable", stderrTail: "Connection timed out" });
  await hub.read("m1", "now", "");
  assert.equal((await hub.read("m1", "now", "")).ok, false, "still quiet");
  clock.advance(HOUR);
  assert.equal((await hub.read("m1", "now", "")).ok, true, "an hour later one read connects");
  // And now that it connected, the next failure's wait is the FIRST one again.
  io.opens.length = 0;
  io.requests.length = 0;
  io.replies.push({ kind: "dead" });
  io.openAnswers.push({ kind: "unavailable", stderrTail: "Connection timed out" });
  await hub.read("m1", "now", "");
  clock.advance(60_000);
  assert.equal(hub.state("m1"), "idle", "60 s, not 120 s or an hour");
});

test("a success, and a human reset, start the backoff over", async () => {
  const { clock, io, hub } = setup();
  hub.acquire("m1");
  const timedOut = { kind: "timedOut" } as const;
  io.openAnswers.push(timedOut, timedOut, timedOut);
  await hub.read("m1", "now", ""); // 60 s
  clock.advance(60_000);
  await hub.read("m1", "now", ""); // 120 s
  clock.advance(120_000);
  await hub.read("m1", "now", ""); // 240 s
  assert.equal(hub.state("m1"), "unavailable");
  clock.advance(239_999);
  assert.equal(hub.state("m1"), "unavailable");
  hub.reset("m1");
  io.openAnswers.push(timedOut);
  await hub.read("m1", "now", "");
  clock.advance(60_000);
  assert.equal(hub.state("m1"), "idle", "after a reset the next wait is the first one again");
});

test("each kind of failed open has a first quiet time of its own, and none lasts forever but a refusal", async () => {
  const cases: Array<[ProbeOpenResult, number]> = [
    [{ kind: "unavailable", stderrTail: "Connection refused" }, BACKOFF_BASE_MS],
    [{ kind: "timedOut" }, BACKOFF_BASE_MS],
    [{ kind: "noSsh" }, BACKOFF_BROKEN_BASE_MS],
    [{ kind: "failed", detail: "x" }, BACKOFF_BROKEN_BASE_MS],
    [{ kind: "refused", detail: "x" }, BACKOFF_BROKEN_BASE_MS],
  ];
  assert.equal(new Set(cases.map((c) => c[1])).size, 2, "the specimens cover both first times");
  for (const [answer, quiet] of cases) {
    const { clock, io, hub } = setup();
    hub.acquire("m1");
    io.openAnswers.push(answer);
    await hub.read("m1", "now", "");
    clock.advance(quiet - 1);
    assert.equal(hub.state("m1"), "unavailable", `${answer.kind} just before`);
    clock.advance(1);
    assert.equal(hub.state("m1"), "idle", `${answer.kind} at the end`);
  }
});

test("the backoff arithmetic: doubles, and is capped at an hour", () => {
  assert.equal(backoffMs(1, BACKOFF_BASE_MS), 60_000);
  assert.equal(backoffMs(2, BACKOFF_BASE_MS), 120_000);
  assert.equal(backoffMs(7, BACKOFF_BASE_MS), HOUR, "64 minutes would be next: the cap holds");
  assert.equal(backoffMs(50, BACKOFF_BASE_MS), BACKOFF_CAP_MS);
  assert.equal(BACKOFF_CAP_MS, HOUR);
  assert.equal(backoffMs(1, BACKOFF_BROKEN_BASE_MS), 300_000);
});

test("a hold tied to an element is released by the sweep once the element is gone", async () => {
  const { clock, io, hub } = setup();
  let connected = true;
  const release = hub.acquire("m1", () => connected);
  await hub.read("m1", "now", "");
  clock.advance(SWEEP_MS * 3);
  assert.equal(hub.holders("m1"), 1, "still connected: still held");
  connected = false; // the form was removed with no blur
  clock.advance(SWEEP_MS);
  assert.equal(hub.holders("m1"), 0, "the sweep let go");
  clock.advance(LINGER_MS);
  await Promise.resolve();
  assert.deepEqual(io.closes, ["m1"], "and the session closed after the linger");
  release(); // a late call to the real release is harmless
  assert.equal(hub.holders("m1"), 0);
});

test("a swept hold leaves other holders alone, and a hold with no guard is never swept", async () => {
  const { clock, hub } = setup();
  const plain = hub.acquire("m1");
  let alive = true;
  hub.acquire("m1", () => alive);
  alive = false;
  clock.advance(SWEEP_MS);
  assert.equal(hub.holders("m1"), 1);
  clock.advance(SWEEP_MS * 10);
  assert.equal(hub.holders("m1"), 1, "the unguarded hold stays");
  plain();
  assert.equal(hub.holders("m1"), 0);
});

test("the sweep stops ticking when no guarded hold is left", () => {
  const { clock, hub } = setup();
  const release = hub.acquire("m1", () => true);
  assert.equal(clock.timers.size, 1, "one sweep timer");
  release();
  clock.advance(SWEEP_MS);
  assert.equal(clock.timers.size, 1, "only the linger timer remains");
  clock.advance(LINGER_MS);
  assert.equal(clock.timers.size, 0, "nothing left running");
});

test("a machine that is gone, or whose list cannot be read, is quiet and opens nothing", async () => {
  const { io, hub } = setup(null);
  hub.acquire("m1");
  assert.deepEqual(await hub.read("m1", "now", ""), { ok: false, reason: "unavailable" });
  assert.equal(io.opens.length, 0);
  const throwing = new ProbeHub(new FakeIo(), new FakeClock(), async () => {
    throw new Error("store unreadable");
  });
  throwing.acquire("m1");
  assert.deepEqual(await throwing.read("m1", "now", ""), { ok: false, reason: "unavailable" });
});

test("a human action resets a quiet machine, so the next read tries at once", async () => {
  const { io, hub } = setup();
  hub.acquire("m1");
  io.openAnswers.push({ kind: "unavailable", stderrTail: "" });
  await hub.read("m1", "now", "");
  assert.equal((await hub.read("m1", "now", "")).ok, false);
  hub.reset("m1");
  assert.equal((await hub.read("m1", "now", "")).ok, true);
  assert.equal(io.opens.length, 2);
});

test("reads that arrive while the session opens share the one open", async () => {
  const { io, hub } = setup();
  let open!: () => void;
  io.gate = new Promise<void>((r) => (open = r));
  hub.acquire("m1");
  const a = hub.read("m1", "git-branch", "/a");
  const b = hub.read("m1", "git-branch", "/b");
  const c = hub.read("m1", "now", "");
  assert.equal(hub.state("m1"), "opening");
  await Promise.resolve();
  open();
  const all = await Promise.all([a, b, c]);
  assert.equal(io.opens.length, 1);
  assert.deepEqual(all.map((r) => r.ok), [true, true, true]);
});

test("a session that died between two reads is replaced once, and the read still answers", async () => {
  const { io, hub } = setup();
  hub.acquire("m1");
  await hub.read("m1", "now", "");
  io.replies.push({ kind: "dead" });
  const r = await hub.read("m1", "git-branch", "/srv");
  assert.equal(r.ok, true);
  assert.equal(io.opens.length, 2, "reopened once");
  assert.equal(io.requests.length, 3);
});

test("a session that keeps dying is not reopened in a loop: the machine goes quiet", async () => {
  const { io, hub } = setup();
  hub.acquire("m1");
  await hub.read("m1", "now", "");
  io.replies.push({ kind: "dead" }, { kind: "notOpen" }, { kind: "dead" });
  const r = await hub.read("m1", "git-branch", "/srv");
  assert.deepEqual(r, { ok: false, reason: "unavailable" });
  assert.equal(io.opens.length, 2, "the first open and ONE reopen, then it gives up");
  assert.equal(io.replies.length, 1, "the third reply was never asked for");
  const before = io.opens.length;
  await hub.read("m1", "now", "");
  assert.equal(io.opens.length, before, "and then quiet");
});

test("a request that ran out of time ends the session, answers timed-out and waits a short while", async () => {
  const { clock, io, hub } = setup();
  hub.acquire("m1");
  await hub.read("m1", "now", "");
  io.replies.push({ kind: "timedOut" });
  assert.deepEqual(await hub.read("m1", "ls-dirs", "~", 5_000), { ok: false, reason: "timed-out" });
  assert.equal(io.requests[io.requests.length - 1].timeoutMs, 5_000, "the caller's deadline was passed on");
  assert.deepEqual(await hub.read("m1", "ls-dirs", "~"), { ok: false, reason: "unavailable" });
  clock.advance(COOLDOWN_SLOW_MS);
  assert.equal((await hub.read("m1", "ls-dirs", "~")).ok, true);
  assert.equal(io.opens.length, 2, "a new session, since the backend ended the old one");
});

test("a refused request is reported, and does not make the machine quiet", async () => {
  const { hub, io } = setup();
  hub.acquire("m1");
  io.replies.push({ kind: "refused", detail: "x" });
  assert.deepEqual(await hub.read("m1", "ls-dirs", "a\tb"), { ok: false, reason: "refused" });
  assert.equal((await hub.read("m1", "now", "")).ok, true);
});

test("an I/O call that throws is a failed read, never a throw", async () => {
  const clock = new FakeClock();
  const io = new FakeIo();
  io.request = async () => {
    throw new Error("ipc down");
  };
  const hub = new ProbeHub(io, clock, async () => ["h"]);
  hub.acquire("m1");
  assert.deepEqual(await hub.read("m1", "now", ""), { ok: false, reason: "failed" });
  const bad = new FakeIo();
  bad.open = async () => {
    throw new Error("ipc down");
  };
  const hub2 = new ProbeHub(bad, new FakeClock(), async () => ["h"]);
  hub2.acquire("m1");
  assert.deepEqual(await hub2.read("m1", "now", ""), { ok: false, reason: "unavailable" });
});

test("the last holder leaving while the session opens leaves no session behind", async () => {
  const { clock, io, hub } = setup();
  let open!: () => void;
  io.gate = new Promise<void>((r) => (open = r));
  const release = hub.acquire("m1");
  const pending = hub.read("m1", "now", "");
  await Promise.resolve();
  release();
  clock.advance(LINGER_MS);
  await Promise.resolve();
  open();
  await pending;
  await new Promise((r) => setTimeout(r, 0));
  assert.ok(io.closes.length >= 1, "a close was sent");
  assert.equal(hub.state("m1"), "idle");
});

test("closeAll ends every session", async () => {
  const { io, hub } = setup();
  hub.acquire("m1");
  hub.acquire("m2");
  await hub.read("m1", "now", "");
  await hub.read("m2", "now", "");
  await hub.closeAll();
  assert.deepEqual(io.closes.sort(), ["m1", "m2"]);
  assert.equal(hub.holders("m1"), 0);
});
