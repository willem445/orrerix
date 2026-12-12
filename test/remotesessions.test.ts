// Session ids on a remote machine (#3953): the clock skew, the adoption rules with a POSIX
// folder, and the resume predicate. Pure modules only. `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  clockSkewMs,
  eligibleRemoteMs,
  isRemoteDiscoverable,
  planRemoteAdoptions,
  resumeWords,
  sinceSeconds,
  sshCanResumeRecordedId,
  type RemotePaneForAdoption,
} from "../src/remotesessions.ts";
import { posixCwdKey, type RemoteSessionRow } from "../src/remoteprobemodel.ts";
import { sshMintsSessionId } from "../src/panesetup.ts";
import { planSessionAdoption } from "../src/sessionreconcile.ts";

const ID_A = "11111111-aaaa-bbbb-cccc-222222222222";
const ID_B = "33333333-4444-5555-6666-777777777777";
const T0 = 1_700_000_000_000; // the pane's process start, on THIS PC's clock

function pane(over: Partial<RemotePaneForAdoption> = {}): RemotePaneForAdoption {
  return { key: "p1", cli: "copilot", cwd: "/srv/app", startedAt: T0, ...over };
}
/** A session row. `startMs` is when the session began; its mtime defaults to that, and a test
 *  that needs them apart passes it. */
function row(id: string, startMs: number | null, cwd = "/srv/app", modifiedMs = startMs ?? 0): RemoteSessionRow {
  return { id, modifiedMs, startMs, cwd };
}
const NONE = { copilot: [] as RemoteSessionRow[], codex: [] as RemoteSessionRow[] };

// ---------- the clock ----------

test("the skew is the machine's clock minus ours, centred on the second and the round trip", () => {
  // The machine is three minutes ahead. The read left at T0 and came back 200 ms later.
  const skew = clockSkewMs((T0 + 180_000) / 1000, T0, T0 + 200);
  assert.ok(Math.abs(skew - (180_000 + 400)) <= 1, `skew ${skew}`);
  // A machine that is exact reads as about half a second ahead (the second is truncated),
  // never as minutes.
  assert.ok(Math.abs(clockSkewMs(T0 / 1000, T0, T0)) <= 500);
  // And a machine that is behind reads negative.
  assert.ok(clockSkewMs((T0 - 300_000) / 1000, T0, T0 + 100) < -299_000);
});

test("a moment on our clock moves onto the machine's clock and rounds down to a whole second", () => {
  assert.equal(eligibleRemoteMs(T0 + 999, 0), T0);
  assert.equal(eligibleRemoteMs(T0, 180_400), T0 + 180_000);
  assert.equal(eligibleRemoteMs(T0, -180_400), T0 - 181_000);
});

test("the earliest pane decides what to ask the machine for, and no pane asks for nothing", () => {
  assert.equal(sinceSeconds([], 0), null);
  const later = pane({ key: "p2", startedAt: T0 + 60_000 });
  assert.equal(sinceSeconds([later, pane()], 0), T0 / 1000);
  assert.equal(sinceSeconds([pane()], 180_400), T0 / 1000 + 180);
  assert.equal(sinceSeconds([pane({ startedAt: 1_000 })], -50_000), 0, "never negative");
});

// ---------- adoption ----------

test("a pane adopts the one session its machine wrote in its folder after its first input", () => {
  const out = planRemoteAdoptions([pane()], { ...NONE, copilot: [row(ID_A, T0 + 10_000)] }, new Set(), 0);
  assert.deepEqual(out, [{ key: "p1", sessionId: ID_A }]);
});

test("a machine whose clock is BEHIND still matches, because the pane's time is moved onto it", () => {
  const skew = -180_000;
  // The file was written ten seconds after the first input, on a clock three minutes behind.
  const rows = { ...NONE, copilot: [row(ID_A, T0 + 10_000 + skew)] };
  assert.deepEqual(planRemoteAdoptions([pane()], rows, new Set(), skew), [{ key: "p1", sessionId: ID_A }]);
  // The divergence is the point: with the skew ignored the same file looks older than the input.
  assert.deepEqual(planRemoteAdoptions([pane()], rows, new Set(), 0), []);
});

test("a machine whose clock is AHEAD does not hand a pane a stranger's older session", () => {
  const skew = 180_000;
  // A session written a minute BEFORE the first input, on a clock three minutes ahead.
  const stranger = { ...NONE, copilot: [row(ID_B, T0 - 60_000 + skew)] };
  assert.deepEqual(planRemoteAdoptions([pane()], stranger, new Set(), skew), []);
  // Control: ignoring the skew would have adopted it, which is the failure this prevents.
  assert.deepEqual(planRemoteAdoptions([pane()], stranger, new Set(), 0), [{ key: "p1", sessionId: ID_B }]);
});

test("a session that began in the very second the pane started is not lost to rounding", () => {
  // The start has milliseconds; the pane's time is rounded down to a whole second on the
  // machine's clock, so a session begun 700 ms into that second is still after it.
  const rows = { ...NONE, copilot: [row(ID_A, T0 + 700)] };
  assert.equal(planRemoteAdoptions([pane({ startedAt: T0 + 400 })], rows, new Set(), 0).length, 1);
});

test("a session another terminal still writes to is not ours: its start is older than the pane, however fresh its mtime", () => {
  // Another PC (or tmux) has had a copilot session in this folder for an hour and just wrote to it.
  const outsider = row(ID_B, T0 - 3_600_000, "/srv/app", T0 + 30_000);
  assert.deepEqual(planRemoteAdoptions([pane()], { ...NONE, copilot: [outsider] }, new Set(), 0), []);
  // Control: a matcher fed the file's mtime (the old rule) would have adopted it.
  const byMtime = { ...outsider, startMs: outsider.modifiedMs };
  assert.deepEqual(planRemoteAdoptions([pane()], { ...NONE, copilot: [byMtime] }, new Set(), 0), [{ key: "p1", sessionId: ID_B }]);
  // With ours beside it, ours is the one.
  const ours = row(ID_A, T0 + 5_000);
  assert.deepEqual(planRemoteAdoptions([pane()], { ...NONE, copilot: [outsider, ours] }, new Set(), 0), [{ key: "p1", sessionId: ID_A }]);
});

test("codex: a pane that was typed into long before its rollout exists does not take an older conversation", () => {
  // The pane started at T0 and the human typed a password at T0+2s; codex wrote its own rollout
  // only at the first prompt, T0+60s. A rollout begun at T0-10min (another conversation in the
  // folder, still active) is older than the pane and is refused; only ours matches.
  const other = row(ID_A, T0 - 600_000, "/srv/app", T0 + 50_000);
  const mine = row(ID_B, T0 + 60_000);
  const p = pane({ cli: "codex", startedAt: T0 });
  assert.deepEqual(planRemoteAdoptions([p], { ...NONE, codex: [other] }, new Set(), 0), [], "alone, the old one is refused");
  assert.deepEqual(planRemoteAdoptions([p], { ...NONE, codex: [other, mine] }, new Set(), 0), [{ key: "p1", sessionId: ID_B }]);
});

test("a session with no start time is never adopted, even when everything else matches", () => {
  const bare = { ...NONE, copilot: [row(ID_A, null, "/srv/app", T0 + 5_000)] };
  assert.deepEqual(planRemoteAdoptions([pane()], bare, new Set(), 0), []);
  assert.equal(planRemoteAdoptions([pane()], { ...NONE, copilot: [row(ID_A, T0 + 5_000)] }, new Set(), 0).length, 1, "control: with a start it matches");
});

test("two panes in one folder: staggered launches adopt in turn, and neither is blocked for good", () => {
  const a = pane({ key: "a", startedAt: T0 });
  const b = pane({ key: "b", startedAt: T0 + 60_000 });
  const sa = row(ID_A, T0 + 5_000);
  const sb = row(ID_B, T0 + 65_000);
  // Pass 1: pane a started first and sees both sessions as later than itself; pane b sees
  // only its own. sb is wanted by both, so it is contested and refused; sa is wanted by a alone.
  const first = planRemoteAdoptions([a, b], { ...NONE, copilot: [sa, sb] }, new Set(), 0);
  assert.deepEqual(first, [{ key: "a", sessionId: ID_A }]);
  // Pass 2: a has its id (claimed), so b has one candidate and nobody to share it with.
  const second = planRemoteAdoptions([b], { ...NONE, copilot: [sa, sb] }, new Set([ID_A]), 0);
  assert.deepEqual(second, [{ key: "b", sessionId: ID_B }]);
  // Two panes launched together with two sessions after both stay refused: nothing tells
  // them apart, and a wrong id would resume somebody else's conversation.
  const both = planRemoteAdoptions([pane({ key: "x" }), pane({ key: "y" })], { ...NONE, copilot: [row(ID_A, T0 + 5_000), row(ID_B, T0 + 6_000)] }, new Set(), 0);
  assert.deepEqual(both, []);
});

test("folders are compared as POSIX: a folder that differs only in case is another folder", () => {
  const rows = { ...NONE, copilot: [row(ID_A, T0 + 5_000, "/srv/app")] };
  assert.deepEqual(planRemoteAdoptions([pane({ cwd: "/srv/App" })], rows, new Set(), 0), []);
  // Control: the LOCAL matcher, case-insensitive, would have matched the same pair — so
  // the specimen really is one the POSIX comparison changes.
  const local = planSessionAdoption(
    [{ key: "p1", cli: "copilot", cwd: "/srv/App", eligibleSinceMs: T0 }],
    [{ id: ID_A, cli: "copilot", cwd: "/srv/app", modifiedMs: T0 + 5_000, title: "", resumeCommand: "" }],
    new Set()
  );
  assert.equal(local.length, 1);
  // A trailing slash or a doubled one is the same folder, as it is on the machine.
  assert.equal(planRemoteAdoptions([pane({ cwd: "/srv//app/" })], rows, new Set(), 0).length, 1);
  assert.equal(posixCwdKey("/srv//app/"), posixCwdKey("/srv/app"));
});

test("two panes in one folder that both match one file adopt nothing, and so does a pane with two files", () => {
  const one = { ...NONE, copilot: [row(ID_A, T0 + 5_000)] };
  assert.deepEqual(planRemoteAdoptions([pane(), pane({ key: "p2" })], one, new Set(), 0), []);
  const two = { ...NONE, copilot: [row(ID_A, T0 + 5_000), row(ID_B, T0 + 6_000)] };
  assert.deepEqual(planRemoteAdoptions([pane()], two, new Set(), 0), []);
});

test("an id already on another pane is never adopted, and the CLI must match", () => {
  const rows = { ...NONE, copilot: [row(ID_A, T0 + 5_000)] };
  assert.deepEqual(planRemoteAdoptions([pane()], rows, new Set([ID_A]), 0), []);
  assert.deepEqual(planRemoteAdoptions([pane({ cli: "codex" })], rows, new Set(), 0), [], "copilot's file is not codex's");
  const codexRows = { ...NONE, codex: [row(ID_B, T0 + 5_000)] };
  assert.deepEqual(planRemoteAdoptions([pane({ cli: "codex" })], codexRows, new Set(), 0), [{ key: "p1", sessionId: ID_B }]);
});

test("a session with no recorded folder is never a match", () => {
  const rows = { ...NONE, copilot: [row(ID_A, T0 + 5_000, "")] };
  assert.deepEqual(planRemoteAdoptions([pane({ cwd: "" })], rows, new Set(), 0), []);
  assert.deepEqual(planRemoteAdoptions([pane()], rows, new Set(), 0), []);
});

test("a session in another folder, or written before the first input, is not a match", () => {
  assert.deepEqual(planRemoteAdoptions([pane()], { ...NONE, copilot: [row(ID_A, T0 + 5_000, "/srv/other")] }, new Set(), 0), []);
  assert.deepEqual(planRemoteAdoptions([pane()], { ...NONE, copilot: [row(ID_A, T0 - 5_000)] }, new Set(), 0), []);
});

// ---------- the resume predicate ----------

test("only copilot and codex resume a discovered id, and only an id of the shape the machine emits", () => {
  assert.equal(sshCanResumeRecordedId("copilot", ID_A), true);
  assert.equal(sshCanResumeRecordedId("codex", ID_B), true);
  for (const cli of ["claude", "pi", "opencode", "agy", "gemini", "hermes", "", null, undefined, "Copilot"]) {
    assert.equal(sshCanResumeRecordedId(cli, ID_A), false, String(cli));
  }
  for (const id of [null, undefined, "", "x", "stale-id", "--yolo", "abc def", "a;b-12345678", "'; rm -rf / '", ID_A + " "]) {
    assert.equal(sshCanResumeRecordedId("copilot", id), false, JSON.stringify(id));
  }
  assert.equal(isRemoteDiscoverable("copilot"), true);
  assert.equal(isRemoteDiscoverable("claude"), false);
});

test("the two predicates ask different questions: minting an id is claude and pi, resuming a discovered one is copilot and codex", () => {
  for (const cli of ["claude", "pi"]) {
    assert.equal(sshMintsSessionId(cli), true, cli);
    assert.equal(sshCanResumeRecordedId(cli, ID_A), false, cli);
  }
  for (const cli of ["copilot", "codex"]) {
    assert.equal(sshMintsSessionId(cli), false, cli);
    assert.equal(sshCanResumeRecordedId(cli, ID_A), true, cli);
  }
});

test("the resume words come from the one local restore function", () => {
  assert.deepEqual(resumeWords(["copilot", "--autopilot"], ID_A), ["copilot", "--autopilot", `--resume=${ID_A}`]);
  assert.deepEqual(resumeWords(["codex", "--model", "x"], ID_B), ["codex", "--model", "x", "resume", ID_B]);
  // An earlier resume on the line is replaced, not doubled.
  assert.deepEqual(resumeWords(["copilot", `--resume=${ID_B}`], ID_A), ["copilot", `--resume=${ID_A}`]);
});
