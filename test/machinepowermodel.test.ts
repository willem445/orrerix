// The pure rules of machine power (#3952) — machinepowermodel.ts. The launch flow is driven
// with fakes for every step (the runner, the ssh test, the clock, cancel), so each ending —
// ready, refused, timed out, cancelled — is reached without a process or a sleep.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  DEFAULT_PREPARE_LIMITS,
  GENERIC_STATUS_WORDS,
  IDLE_GRACE_MS,
  IdleTracker,
  MACHINE_STOPPED_NO_AUTO,
  idleWarningText,
  stopQuestionText,
  runIdleStop,
  argvToText,
  backoffMs,
  describeCommandFailure,
  fillPlaceholders,
  normalizeStatus,
  placeholderValueError,
  placeholdersIn,
  prepareMachine,
  resolvedHostOrNull,
  rewriteDestination,
  sshAnswered,
  stageText,
  statusChipText,
  textToArgv,
  type IdleMachine,
  type IdleStopDeps,
  type MachineStatus,
  type MachineCommandResult,
  type PrepareDeps,
  type PrepareStage,
} from "../src/machinepowermodel.ts";
import { MACHINE_PRESETS, statusWordsFor } from "../src/machinepresets.ts";
import type { SshTestResult } from "../src/machinesmodel.ts";
import type { SshProfile } from "../src/sshprofile.ts";

const out = (text: string, code = 0): MachineCommandResult => ({ kind: "exited", code, stdoutTail: text, stderrTail: "" });
const bad = (code: number, stderr: string): MachineCommandResult => ({ kind: "exited", code, stdoutTail: "", stderrTail: stderr });

// ---------------------------------------------------------------------------
// Status
// ---------------------------------------------------------------------------

test("each preset's own words read the states its CLI prints", () => {
  const samples: Record<string, [string, string][]> = {
    aws: [["running", "running"], ["stopped", "stopped"], ["pending", "starting"], ["stopping", "stopping"], ["shutting-down", "stopping"]],
    azure: [["VM running", "running"], ["VM deallocated", "stopped"], ["VM stopped", "stopped"], ["VM starting", "starting"], ["VM deallocating", "stopping"]],
    gcp: [["RUNNING", "running"], ["TERMINATED", "stopped"], ["STAGING", "starting"], ["PROVISIONING", "starting"], ["STOPPING", "stopping"]],
    hyperv: [["Running", "running"], ["Off", "stopped"], ["Starting", "starting"], ["Stopping", "stopping"], ["Saved", "stopped"]],
  };
  let n = 0;
  for (const p of MACHINE_PRESETS) {
    for (const [text, want] of samples[p.id]) {
      n += 1;
      assert.equal(normalizeStatus(out(`${text}\r\n`), statusWordsFor(p.id)), want, `${p.id}: ${text}`);
    }
  }
  assert.equal(n, 20, "every sample was reached");
});

test("the preset's table matters: GCP's TERMINATED is unknown without it", () => {
  assert.equal(normalizeStatus(out("TERMINATED"), null), "unknown");
  assert.equal(normalizeStatus(out("TERMINATED"), statusWordsFor("gcp")), "stopped");
});

test("the generic words read an unlisted cloud, and transitional words win", () => {
  assert.equal(normalizeStatus(out("Stopped")), "stopped");
  assert.equal(normalizeStatus(out("powered off\n")), "stopped");
  assert.equal(normalizeStatus(out("Active")), "running");
  assert.equal(normalizeStatus(out("deallocating")), "stopping", "never read as deallocated or running");
  for (const state of ["starting", "stopping", "running", "stopped"] as const) {
    assert.ok(GENERIC_STATUS_WORDS[state].length > 0);
  }
});

test("only a clean exit is read, and a doubtful line is unknown, never a guess", () => {
  assert.equal(normalizeStatus(out("running", 1)), "unknown", "a non-zero exit");
  assert.equal(normalizeStatus({ kind: "timedOut" }), "unknown");
  assert.equal(normalizeStatus({ kind: "noProgram" }), "unknown");
  assert.equal(normalizeStatus({ kind: "failed", detail: "x" }), "unknown");
  assert.equal(normalizeStatus(out("")), "unknown");
  assert.equal(normalizeStatus(out("the machine is not running")), "unknown", "a negation");
  assert.equal(normalizeStatus(out("something else")), "unknown");
  // Positive control: the same text without the negation is read.
  assert.equal(normalizeStatus(out("the machine is running")), "running");
});

test("the LAST line is the answer, so a banner above it does not matter", () => {
  assert.equal(normalizeStatus(out("WARNING: update available, restarting soon\nrunning\n")), "running");
});

test("a command that did not succeed is described in one sentence, with stderr cut short", () => {
  assert.match(describeCommandFailure("start", { kind: "noProgram" }), /not installed|PATH/);
  assert.match(describeCommandFailure("start", { kind: "timedOut" }), /did not finish in time/);
  assert.match(describeCommandFailure("start", { kind: "failed", detail: "refused" }), /refused/);
  const said = describeCommandFailure("stop", bad(2, `banner\n${"x".repeat(500)}`));
  assert.match(said, /exit code 2/);
  assert.ok(said.length < 300, "stderr is cut");
});

test("status chip text", () => {
  assert.equal(statusChipText("checking"), "checking…");
  assert.equal(statusChipText("unknown"), "status unknown");
  assert.equal(statusChipText("running"), "running");
});

// ---------------------------------------------------------------------------
// A command as text
// ---------------------------------------------------------------------------

test("a command survives the text form, including words with spaces, quotes and backslashes", () => {
  const cases: string[][] = [
    ["aws", "ec2", "start-instances"],
    ["powershell", "-Command", "(Get-VM -Name 'x').State"],
    ["prog", "has space", "it's", 'say "hi"', "back\\slash", 'both \' and "', "C:\\Program Files\\x.exe", ""],
    ["gcloud", "--format=value(status)"],
  ];
  for (const argv of cases) {
    const parsed = textToArgv(argvToText(argv));
    assert.deepEqual(parsed.ok && parsed.argv, argv, argvToText(argv));
  }
  // The round trip is not a no-op: the text really did need quoting.
  assert.notEqual(argvToText(["has space"]), "has space");
});

test("textToArgv reads single quotes, double quotes with two escapes, and quotes inside a word", () => {
  assert.deepEqual(textToArgv(`a 'b c' "d e" f\\g`), { ok: true, argv: ["a", "b c", "d e", "f\\g"] });
  assert.deepEqual(textToArgv(`--x='a b' "q\\"r" "s\\\\t" "u\\vw"`), { ok: true, argv: ["--x=a b", 'q"r', "s\\t", "u\\vw"] });
  assert.deepEqual(textToArgv("   "), { ok: true, argv: [] });
  assert.deepEqual(textToArgv("a\t b\n"), { ok: true, argv: ["a", "b"] });
  assert.equal(textToArgv("a 'b").ok, false);
  assert.equal(textToArgv('a "b').ok, false);
});

// ---------------------------------------------------------------------------
// Placeholders
// ---------------------------------------------------------------------------

test("a placeholder is filled in one pass, and a brace that is not one is left alone", () => {
  const argv = ["aws", "--region", "{region}", "{instanceId}", "{ $_ }", "{unknown}", "x{vmName}y"];
  assert.deepEqual(placeholdersIn(argv), ["instanceId", "region", "vmName"]);
  assert.deepEqual(fillPlaceholders(argv, { region: "eu-1", instanceId: "i-9" }), [
    "aws", "--region", "eu-1", "i-9", "{ $_ }", "{unknown}", "x{vmName}y",
  ]);
  // A value that looks like a placeholder is not expanded again.
  assert.deepEqual(fillPlaceholders(["{region}"], { region: "{instanceId}", instanceId: "NO" }), ["{instanceId}"]);
});

test("a placeholder value is one line", () => {
  assert.equal(placeholderValueError("us-east-1"), null);
  assert.notEqual(placeholderValueError("  "), null);
  assert.notEqual(placeholderValueError("a\nb"), null);
  assert.notEqual(placeholderValueError("x".repeat(257)), null);
});

// ---------------------------------------------------------------------------
// The resolved host
// ---------------------------------------------------------------------------

test("a resolved host is one clean word, or nothing", () => {
  for (const ok of ["ec2-1-2-3-4.compute-1.amazonaws.com", "10.0.0.7", "host_1.example.net", "2001:db8::1", "box"]) {
    assert.equal(resolvedHostOrNull(out(`${ok}\n`)), ok, ok);
  }
  assert.equal(resolvedHostOrNull(out("  box \r\n\r\n")), "box", "spaces and blank lines around it");
  for (const no of [
    "", "None", "null", "NONE", "-oProxyCommand=calc", "a b", "two\nlines", "host;rm", "$(x)", "a/b", "x".repeat(254), "ho st",
  ]) {
    assert.equal(resolvedHostOrNull(out(no)), null, JSON.stringify(no));
  }
  assert.equal(resolvedHostOrNull(out("box", 1)), null, "a failed command");
  assert.equal(resolvedHostOrNull({ kind: "timedOut" }), null);
});

test("a resolved host replaces the host part and keeps the user", () => {
  assert.equal(rewriteDestination("ubuntu@old.example.net", "new.example.net"), "ubuntu@new.example.net");
  assert.equal(rewriteDestination("alias", "10.0.0.7"), "10.0.0.7");
  assert.equal(rewriteDestination("a@b@old", "new"), "a@b@new", "ssh splits on the LAST @");
  assert.equal(rewriteDestination("ubuntu@old", "-bad"), null);
});

// ---------------------------------------------------------------------------
// The launch flow
// ---------------------------------------------------------------------------

const REFUSED: SshTestResult = { kind: "exited", code: 255, stderrTail: "ssh: connect to host h port 22: Connection refused" };
const OK: SshTestResult = { kind: "exited", code: 0, stderrTail: "" };
const AUTH: SshTestResult = { kind: "exited", code: 255, stderrTail: "dev@h: Permission denied (publickey)." };
const HOSTKEY: SshTestResult = { kind: "exited", code: 255, stderrTail: "Host key verification failed." };
const TIMEOUT: SshTestResult = { kind: "timedOut" };
const WEIRD: SshTestResult = { kind: "exited", code: 255, stderrTail: "" };
const NO_SSH: SshTestResult = { kind: "noSsh" };

function machine(over: Partial<SshProfile> = {}): SshProfile {
  return {
    id: "m1", name: "box", destination: "dev@old.example.net", port: null, identityFile: null, proxyJump: null,
    remoteCwd: null, defaultCli: null, remoteShell: "posix", keepaliveSeconds: null, extraArgs: [],
    powerStart: ["go"], powerStop: ["halt"], powerStatus: ["st"], ...over,
  };
}

interface Script {
  status?: MachineCommandResult[];
  start?: MachineCommandResult;
  resolve?: MachineCommandResult[];
  ssh?: SshTestResult[];
  /** Cancel once this many total steps ran. */
  cancelAfterSteps?: number;
}

/** A harness whose every step is scripted. The last entry of a list repeats. */
function harness(s: Script) {
  let clock = 0;
  let steps = 0;
  const calls: string[] = [];
  const stages: PrepareStage[] = [];
  const sshDestinations: string[] = [];
  const next = <T,>(list: T[], i: number): T => list[Math.min(i, list.length - 1)];
  const counts = { status: 0, resolve: 0, ssh: 0 };
  const deps: PrepareDeps = {
    now: () => clock,
    sleep: async (ms) => {
      clock += ms;
      steps += 1;
    },
    run: async (argv) => {
      steps += 1;
      const role = argv[0];
      calls.push(role);
      if (role === "st") return next(s.status ?? [out("running")], counts.status++);
      if (role === "go") return s.start ?? out("");
      if (role === "rh") return next(s.resolve ?? [out("new.example.net")], counts.resolve++);
      throw new Error(`unexpected command ${role}`);
    },
    testSsh: async (profile) => {
      steps += 1;
      calls.push("ssh");
      sshDestinations.push(profile.destination);
      return next(s.ssh ?? [OK], counts.ssh++);
    },
    progress: (stage) => stages.push(stage),
    isCancelled: () => s.cancelAfterSteps !== undefined && steps >= s.cancelAfterSteps,
  };
  return { deps, calls, stages, sshDestinations, clock: () => clock };
}

test("a machine with no power config comes back untouched, with nothing run", async () => {
  const h = harness({});
  const plain = machine({ powerStart: undefined, powerStop: undefined, powerStatus: undefined });
  const r = await prepareMachine(plain, h.deps);
  assert.deepEqual(r, { ok: true, machine: plain, started: false, host: null });
  assert.deepEqual(h.calls, []);
});

test("a running machine is not started, and ssh is checked once", async () => {
  const h = harness({ status: [out("running")], ssh: [OK] });
  const r = await prepareMachine(machine(), h.deps);
  assert.ok(r.ok && !r.started);
  assert.equal(r.ok && r.host, null, "no resolve command, no host");
  assert.deepEqual(h.calls, ["st", "ssh"]);
  assert.equal(r.ok && r.machine.destination, "dev@old.example.net");
  assert.equal(h.stages.at(-1)?.kind, "ready");
});

test("a stopped machine is started once, waited for, then ssh is polled until it answers", async () => {
  const h = harness({
    status: [out("stopped"), out("pending"), out("pending"), out("running")],
    ssh: [REFUSED, TIMEOUT, OK],
  });
  const r = await prepareMachine(machine(), h.deps);
  assert.ok(r.ok && r.started);
  assert.equal(h.calls.filter((c) => c === "go").length, 1, "started exactly once");
  assert.equal(h.calls.indexOf("go"), 1, "right after the first status read");
  assert.equal(h.calls.filter((c) => c === "ssh").length, 3);
  assert.ok(h.calls.indexOf("ssh") > h.calls.lastIndexOf("st"), "ssh is not tried before the status reads running");
  assert.ok(h.clock() > 0, "it waited between polls");
});

test("ssh counts as answering for a login or host-key problem, and for a code that is not 255", () => {
  assert.equal(sshAnswered(OK), true);
  assert.equal(sshAnswered(AUTH), true);
  assert.equal(sshAnswered(HOSTKEY), true);
  assert.equal(sshAnswered({ kind: "exited", code: 127, stderrTail: "bash: exit: not found" }), true);
  // Positive controls: these mean nothing answers yet.
  assert.equal(sshAnswered(REFUSED), false);
  assert.equal(sshAnswered(TIMEOUT), false);
  assert.equal(sshAnswered(WEIRD), false);
  assert.equal(sshAnswered({ kind: "failed", detail: "x" }), false);
  assert.equal(sshAnswered({ kind: "exited", code: 255, stderrTail: "Could not resolve hostname old" }), false);
});

test("a machine whose ssh needs a login still launches: the pane asks for it", async () => {
  for (const answer of [AUTH, HOSTKEY]) {
    const r = await prepareMachine(machine(), harness({ ssh: [answer] }).deps);
    assert.ok(r.ok);
  }
});

test("ssh that never answers fails at its deadline with ssh's own reason", async () => {
  const h = harness({ ssh: [REFUSED] });
  const r = await prepareMachine(machine(), h.deps);
  assert.ok(!r.ok && !r.cancelled);
  assert.match(!r.ok ? r.message : "", /ssh did not answer in time/);
  assert.match(!r.ok ? r.message : "", /Could not reach the machine/);
  assert.ok(h.clock() >= DEFAULT_PREPARE_LIMITS.sshWaitMs);
  assert.ok(h.calls.filter((c) => c === "ssh").length > 5, "it polled, not once");
});

test("no ssh client ends the wait at once", async () => {
  const h = harness({ ssh: [NO_SSH] });
  const r = await prepareMachine(machine(), h.deps);
  assert.ok(!r.ok);
  assert.equal(h.calls.filter((c) => c === "ssh").length, 1);
  assert.equal(h.clock(), 0);
});

test("a stopped machine with no start command is refused with a sentence, and nothing starts", async () => {
  const h = harness({ status: [out("stopped")] });
  const r = await prepareMachine(machine({ powerStart: undefined }), h.deps);
  assert.ok(!r.ok);
  assert.match(!r.ok ? r.message : "", /no start command/);
  assert.equal(h.calls.includes("go"), false);
});

test("a start command that fails ends the launch and names why", async () => {
  const h = harness({ status: [out("stopped")], start: bad(1, "AuthFailure: not signed in") });
  const r = await prepareMachine(machine(), h.deps);
  assert.ok(!r.ok);
  assert.match(!r.ok ? r.message : "", /start command failed.*AuthFailure/);
  assert.equal(h.calls.filter((c) => c === "st").length, 1, "no polling after a failed start");
  assert.equal(h.calls.includes("ssh"), false);
});

test("a machine that never reads running fails at the deadline, with waits that grow", async () => {
  const sleeps: number[] = [];
  const h = harness({ status: [out("stopped"), out("starting")] });
  const real = h.deps.sleep;
  h.deps.sleep = async (ms) => {
    sleeps.push(ms);
    await real(ms);
  };
  const r = await prepareMachine(machine(), h.deps);
  assert.ok(!r.ok && !r.cancelled);
  assert.match(!r.ok ? r.message : "", /still does not read as running/);
  assert.ok(h.clock() >= DEFAULT_PREPARE_LIMITS.powerWaitMs);
  assert.ok(sleeps[1] > sleeps[0], "backoff grows");
  assert.ok(Math.max(...sleeps) <= 10_000, "and is capped");
  assert.equal(h.calls.filter((c) => c === "go").length, 1);
});

test("a machine that is still stopping is waited out before it is started", async () => {
  const h = harness({ status: [out("stopping"), out("stopped"), out("running")] });
  const r = await prepareMachine(machine(), h.deps);
  assert.ok(r.ok && r.started);
  assert.deepEqual(h.calls.slice(0, 4), ["st", "st", "go", "st"]);
});

test("cancel before the start command ends the launch and never starts the machine", async () => {
  const h = harness({ status: [out("stopped")], cancelAfterSteps: 1 });
  const r = await prepareMachine(machine(), h.deps);
  assert.ok(!r.ok && r.cancelled);
  assert.equal(h.calls.includes("go"), false);
});

test("cancel while waiting for the machine or for ssh ends the wait", async () => {
  const waitingForPower = harness({ status: [out("stopped"), out("starting")], cancelAfterSteps: 4 });
  const a = await prepareMachine(machine(), waitingForPower.deps);
  assert.ok(!a.ok && a.cancelled);
  assert.ok(waitingForPower.clock() < 60_000, "it stopped waiting quickly");

  const waitingForSsh = harness({ ssh: [REFUSED], cancelAfterSteps: 5 });
  const b = await prepareMachine(machine(), waitingForSsh.deps);
  assert.ok(!b.ok && b.cancelled);
  assert.ok(waitingForSsh.clock() < 60_000);
});

test("a status that cannot be read does not block a machine that answers ssh", async () => {
  for (const status of [bad(1, "not signed in"), { kind: "noProgram" } as MachineCommandResult, out("???")]) {
    const h = harness({ status: [status], ssh: [OK] });
    const r = await prepareMachine(machine(), h.deps);
    assert.ok(r.ok && !r.started);
    assert.equal(h.calls.includes("go"), false, "an unreadable status never starts anything");
  }
});

test("a status that cannot be read and a machine that does not answer is refused with what the status said", async () => {
  const h = harness({ status: [bad(1, "Error: not signed in")], ssh: [REFUSED] });
  const r = await prepareMachine(machine(), h.deps);
  assert.ok(!r.ok);
  assert.match(!r.ok ? r.message : "", /status command failed.*not signed in/);
  assert.equal(h.calls.includes("go"), false);
  assert.equal(h.clock(), 0, "it did not wait out a five-minute deadline");
});

test("a resolve command gives this launch's host, and the saved destination is never tried or changed", async () => {
  const saved = machine({ resolveHost: ["rh"] });
  const before = JSON.stringify(saved);
  const h = harness({ status: [out("stopped"), out("running")], resolve: [out("new.example.net")], ssh: [OK] });
  const r = await prepareMachine(saved, h.deps);
  assert.ok(r.ok);
  assert.equal(r.ok && r.machine.destination, "dev@new.example.net", "the user part is kept");
  assert.equal(r.ok && r.host, "new.example.net", "the bare host is handed back for the caller to remember");
  assert.deepEqual(h.sshDestinations, ["dev@new.example.net"], "the stale address was never tested");
  assert.equal(JSON.stringify(saved), before, "the saved machine is untouched");
  assert.ok(h.calls.indexOf("rh") > h.calls.lastIndexOf("st"), "it resolves after the machine reads running");
});

test("a resolve output that is not a clean host is waited out, never handed to ssh", async () => {
  const h = harness({
    resolve: [out("None"), out("-oProxyCommand=calc"), out("a\nb"), bad(1, "throttled"), out("good.example.net")],
    ssh: [OK],
  });
  const r = await prepareMachine(machine({ resolveHost: ["rh"] }), h.deps);
  assert.ok(r.ok);
  assert.deepEqual(h.sshDestinations, ["dev@good.example.net"], "only the clean host reached ssh");
  assert.equal(h.calls.filter((c) => c === "rh").length, 5);
});

test("a resolve command that never prints a host fails at the deadline and says why", async () => {
  const h = harness({ resolve: [out("None")] });
  const r = await prepareMachine(machine({ resolveHost: ["rh"] }), h.deps);
  assert.ok(!r.ok);
  assert.match(!r.ok ? r.message : "", /resolve-host command did not print one address/);
  assert.equal(h.sshDestinations.length, 0);
});

test("a machine with only a resolve command resolves once, and a miss refuses the launch", async () => {
  const only = machine({ powerStatus: undefined, powerStart: undefined, powerStop: undefined, resolveHost: ["rh"] });
  const ok = await prepareMachine(only, harness({ resolve: [out("h.example.net")] }).deps);
  assert.ok(ok.ok);
  assert.equal(ok.ok && ok.machine.destination, "dev@h.example.net");
  const missed = harness({ resolve: [out("")] });
  const no = await prepareMachine(only, missed.deps);
  assert.ok(!no.ok);
  assert.equal(missed.calls.length, 1);
});

test("the progress line names each stage", () => {
  const lines = ([
    { kind: "checking" }, { kind: "starting" }, { kind: "waiting-start", elapsedMs: 12_000 },
    { kind: "resolving" }, { kind: "waiting-ssh", elapsedMs: 3000 }, { kind: "ready" },
  ] as PrepareStage[]).map((s) => stageText(s, "box"));
  assert.equal(new Set(lines).size, 6);
  assert.ok(lines.every((l) => l.includes("box")));
  assert.match(lines[2], /12 s/);
  assert.equal(backoffMs(0), 2000);
  assert.equal(backoffMs(30), 10_000);
});

// ---------------------------------------------------------------------------
// Idle stop
// ---------------------------------------------------------------------------

const MIN = 60_000;

/** A fixture whose pane counts the test sets by hand. */
function idleFixture(limit: number | null = 30, canStop = true) {
  const tracker = new IdleTracker();
  const panes = new Map<string, number>();
  const machines: IdleMachine[] = [{ id: "m1", idleStopMinutes: limit ?? undefined, canStop }];
  return {
    tracker,
    panes,
    tick: (now: number) => tracker.tick(now, machines, (id) => panes.get(id) ?? 0),
  };
}

test("a machine this app has never seen in use is never stopped, however long it sits idle", () => {
  const f = idleFixture(5);
  for (let t = 0; t <= 600 * MIN; t += MIN) assert.deepEqual(f.tick(t), []);
  // Positive control: the same fixture DOES act once the machine has been seen in use.
  f.panes.set("m1", 1);
  f.tick(601 * MIN);
  f.panes.set("m1", 0);
  const actions = Array.from({ length: 10 }, (_, i) => f.tick((602 + i) * MIN)).flat();
  assert.ok(actions.some((a) => a.kind === "warn"));
});

test("the clock starts when the last pane closes; the limit warns, and a grace later it stops", () => {
  const f = idleFixture(30);
  f.panes.set("m1", 2);
  assert.deepEqual(f.tick(0), []);
  f.panes.set("m1", 1);
  assert.deepEqual(f.tick(10 * MIN), [], "one pane is still open");
  f.panes.set("m1", 0);
  assert.deepEqual(f.tick(20 * MIN), [], "the clock starts here");
  assert.deepEqual(f.tick(49 * MIN), []);
  assert.deepEqual(f.tick(50 * MIN), [{ kind: "warn", id: "m1", minutes: 30, graceMs: IDLE_GRACE_MS }]);
  assert.deepEqual(f.tick(50 * MIN + IDLE_GRACE_MS - 1), [], "inside the grace");
  assert.deepEqual(f.tick(50 * MIN + IDLE_GRACE_MS), [{ kind: "stop", id: "m1" }]);
  assert.deepEqual(f.tick(60 * MIN), [], "one stop, not a stream of them");
  assert.deepEqual(f.tick(500 * MIN), [], "and not again until the machine is used again");
});

test("Keep running cancels the warning and restarts the clock", () => {
  const f = idleFixture(10);
  f.panes.set("m1", 1);
  f.tick(0);
  f.panes.set("m1", 0);
  f.tick(MIN);
  assert.equal(f.tick(11 * MIN)[0]?.kind, "warn");
  f.tracker.keepRunning("m1", 11 * MIN + 5000);
  assert.equal(f.tracker.isWarned("m1"), false);
  assert.deepEqual(f.tick(12 * MIN + 10_000), [], "the grace passes without a stop");
  assert.deepEqual(f.tick(20 * MIN), []);
  assert.equal(f.tick(22 * MIN)[0]?.kind, "warn", "the full limit runs again from Keep running");
});

test("a pane that opens during the grace cancels the stop", () => {
  const f = idleFixture(10);
  f.panes.set("m1", 1);
  f.tick(0);
  f.panes.set("m1", 0);
  f.tick(MIN);
  f.tick(11 * MIN); // warned
  f.panes.set("m1", 1);
  assert.deepEqual(f.tick(11 * MIN + IDLE_GRACE_MS), []);
  assert.equal(f.tracker.isWarned("m1"), false);
  f.panes.set("m1", 0);
  assert.deepEqual(f.tick(12 * MIN + IDLE_GRACE_MS), [], "and the clock starts over");
});

test("a machine with no idle setting, or no stop command, is never touched", () => {
  for (const f of [idleFixture(null), idleFixture(5, false)]) {
    f.panes.set("m1", 1);
    f.tick(0);
    f.panes.set("m1", 0);
    for (let t = MIN; t <= 100 * MIN; t += MIN) assert.deepEqual(f.tick(t), []);
  }
});

test("removing the idle setting forgets the machine, so it must be seen in use again", () => {
  const tracker = new IdleTracker();
  const panes = new Map<string, number>([["m1", 1]]);
  const on: IdleMachine[] = [{ id: "m1", idleStopMinutes: 5, canStop: true }];
  const off: IdleMachine[] = [{ id: "m1", canStop: true }];
  tracker.tick(0, on, (id) => panes.get(id) ?? 0);
  tracker.tick(MIN, off, () => 0); // setting removed while idle
  panes.set("m1", 0);
  for (let t = 2 * MIN; t <= 30 * MIN; t += MIN) assert.deepEqual(tracker.tick(t, on, () => 0), []);
});

test("each machine keeps its own clock", () => {
  const tracker = new IdleTracker();
  const ms: IdleMachine[] = [
    { id: "a", idleStopMinutes: 5, canStop: true },
    { id: "b", idleStopMinutes: 5, canStop: true },
  ];
  const open = new Map([["a", 1], ["b", 1]]);
  tracker.tick(0, ms, (id) => open.get(id) ?? 0);
  open.set("a", 0);
  tracker.tick(MIN, ms, (id) => open.get(id) ?? 0);
  const actions = tracker.tick(7 * MIN, ms, (id) => open.get(id) ?? 0);
  assert.deepEqual(actions.map((a) => a.id), ["a"], "b still has a pane");
});

// ---------------------------------------------------------------------------
// The idle stop, and what can make it stand down
// ---------------------------------------------------------------------------

/** An idle stop whose world the test moves between the steps. `inUse` is the machine's
 *  panes plus its launches in flight, as machinepower.ts counts them. */
function stopFixture(all: Partial<Omit<IdleStopDeps, "status">> & { status?: MachineStatus } = {}) {
  const { status: shown, ...over } = all;
  const log: string[] = [];
  let inUse = 0;
  const deps: IdleStopDeps = {
    inUse: () => inUse,
    hasStatus: true,
    status: async () => {
      log.push("status");
      return shown ?? "running";
    },
    stop: async () => {
      log.push("stop");
      return { ok: true, message: "" };
    },
    ...over,
  };
  return { deps, log, setInUse: (n: number) => void (inUse = n) };
}

test("an idle machine with a readable running status is stopped", async () => {
  const f = stopFixture();
  assert.deepEqual(await runIdleStop(f.deps), { kind: "stopped" });
  assert.deepEqual(f.log, ["status", "stop"]);
});

test("a launch in flight blocks the stop before anything runs", async () => {
  const f = stopFixture();
  f.setInUse(1); // a Reconnect is resolving its host: no pane yet, but in use
  assert.deepEqual(await runIdleStop(f.deps), { kind: "in-use" });
  assert.deepEqual(f.log, [], "neither the status read nor the stop ran");
});

test("a pane or launch that appears during the status read blocks the stop", async () => {
  const f = stopFixture();
  const slow = f.deps.status;
  f.deps.status = async () => {
    const s = await slow(); // the read takes a while...
    f.setInUse(1); // ...and a launch begins meanwhile
    return s;
  };
  assert.deepEqual(await runIdleStop(f.deps), { kind: "in-use" });
  assert.deepEqual(f.log, ["status"], "the stop command never ran");
  // Positive control: the same fixture, with nothing appearing, does stop.
  const control = stopFixture();
  assert.deepEqual(await runIdleStop(control.deps), { kind: "stopped" });
});

test("a machine that is already stopped or stopping is left alone, and an unreadable status does not hold the stop back", async () => {
  for (const status of ["stopped", "stopping"] as const) {
    const f = stopFixture({ status });
    assert.deepEqual(await runIdleStop(f.deps), { kind: "already-stopped" });
    assert.equal(f.log.includes("stop"), false);
  }
  const unreadable = stopFixture({ status: "unknown" });
  assert.deepEqual(await runIdleStop(unreadable.deps), { kind: "stopped" });
  const noStatus = stopFixture({ hasStatus: false });
  assert.deepEqual(await runIdleStop(noStatus.deps), { kind: "stopped" });
  assert.deepEqual(noStatus.log, ["stop"], "no status command, no status read");
});

test("a failed stop is reported with its message", async () => {
  const f = stopFixture({ stop: async () => ({ ok: false, message: "The stop command failed." }) });
  assert.deepEqual(await runIdleStop(f.deps), { kind: "failed", message: "The stop command failed." });
});

test("a lost warning is given again, and the machine then gets one more full grace", () => {
  const f = idleFixture(10);
  f.panes.set("m1", 1);
  f.tick(0);
  f.panes.set("m1", 0);
  f.tick(MIN);
  assert.equal(f.tick(11 * MIN)[0]?.kind, "warn");
  const stopAt = 11 * MIN + IDLE_GRACE_MS;
  assert.deepEqual(f.tick(stopAt), [{ kind: "stop", id: "m1" }]);
  // The runtime found the warning gone and re-warns instead of stopping.
  f.tracker.rewarn("m1", stopAt);
  assert.equal(f.tracker.isWarned("m1"), true);
  assert.deepEqual(f.tick(stopAt + IDLE_GRACE_MS - 1), [], "a full grace is given again");
  assert.deepEqual(f.tick(stopAt + IDLE_GRACE_MS), [{ kind: "stop", id: "m1" }]);
  // Positive control: without the re-warn the machine is forgotten, and nothing follows.
  const g = idleFixture(10);
  g.panes.set("m1", 1);
  g.tick(0);
  g.panes.set("m1", 0);
  g.tick(MIN);
  g.tick(11 * MIN);
  g.tick(11 * MIN + IDLE_GRACE_MS);
  assert.deepEqual(g.tick(11 * MIN + 2 * IDLE_GRACE_MS), []);
});

// ---------- #3980: an automatic reconnect never starts a machine ----------

test("#3980 mayStart false: a stopped machine is refused and the start command runs zero times", async () => {
  const h = harness({ status: [out("stopped")], ssh: [OK] });
  const r = await prepareMachine(machine(), h.deps, DEFAULT_PREPARE_LIMITS, { mayStart: false });
  assert.deepEqual(r, { ok: false, cancelled: false, message: MACHINE_STOPPED_NO_AUTO });
  assert.equal(h.calls.filter((c) => c === "go").length, 0, "no start command");
  assert.ok(!MACHINE_STOPPED_NO_AUTO.includes("\n"));
});

test("#3980 mayStart false on a running machine goes on (the control)", async () => {
  const h = harness({ status: [out("running")], ssh: [OK] });
  const r = await prepareMachine(machine(), h.deps, DEFAULT_PREPARE_LIMITS, { mayStart: false });
  assert.ok(r.ok && !r.started);
  // And with mayStart left out, the same stopped machine IS started: the option is the only difference.
  const human = harness({ status: [out("stopped"), out("running")], ssh: [OK] });
  const started = await prepareMachine(machine(), human.deps);
  assert.ok(started.ok && started.started);
  assert.equal(human.calls.filter((c) => c === "go").length, 1);
});

test("#3980 the idle warning names the kept sessions that may still run on a machine", () => {
  const text = idleWarningText(
    [
      { name: "gpu", minutes: 20, kept: 2 },
      { name: "box", minutes: 30, kept: 0 },
    ],
    60_000
  );
  assert.equal(text, "No open panes on gpu (20 min; 2 agent sessions may still be running there), box (30 min). Stopping in 60 seconds.");
  assert.equal(idleWarningText([{ name: "box", minutes: 30, kept: 0 }], 60_000), "No open panes on box (30 min). Stopping in 60 seconds.", "the control: no kept session, no phrase");
});

test("#3980 the Stop question counts open panes and kept sessions", () => {
  assert.equal(stopQuestionText("gpu", 1, 0), "Stop “gpu”? 1 pane is open on it and will lose the connection.");
  assert.equal(stopQuestionText("gpu", 0, 2), "Stop “gpu”? 2 agent sessions may still be running on it and will stop with it.");
  assert.equal(
    stopQuestionText("gpu", 2, 1),
    "Stop “gpu”? 2 panes are open on it and will lose the connection. 1 agent session may still be running on it and will stop with it."
  );
});
