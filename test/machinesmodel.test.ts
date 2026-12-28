// The Remote machines dialog's pure model (#3950): the draft shape and its
// pristine predicate, turning typed text into a saved profile through the
// store's own guards, the draft book, the wording of a write that did not
// land, and the connection-test classifier. DOM-free — the dialog is wiring
// over this and is validated by hand.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  MACHINE_DRAFT_FIELDS,
  MachineDrafts,
  NEW_MACHINE_KEY,
  classifySshTest,
  emptyMachineDraft,
  machineDraftFromProfile,
  machineDraftIsPristine,
  machineFromDraft,
  machineSubtitle,
  machineTestArgs,
  machineWriteFeedback,
  keepaliveHint,
  MACHINE_TEXT_FIELDS,
  type MachineDraft,
  type SshTestResult,
} from "../src/machinesmodel.ts";
import { SSH_NO_CLIENT } from "../src/panesetup.ts";
import type { SshProfile } from "../src/sshprofile.ts";

function profile(over: Partial<SshProfile> = {}): SshProfile {
  return {
    id: "p1",
    name: "build box",
    destination: "dev@build.example.net",
    port: 2222,
    identityFile: "~/.ssh/id_ed25519",
    proxyJump: "ops@bastion:2200",
    remoteCwd: "/srv/app",
    defaultCli: "claude",
    remoteShell: "posix",
    keepaliveSeconds: 30,
    extraArgs: ["-o", "StrictHostKeyChecking=ask"],
    ...over,
  };
}

/** A filled-in draft that is valid, so a test edits ONE field of it. */
function draft(over: Partial<MachineDraft> = {}): MachineDraft {
  return { ...machineDraftFromProfile(profile()), ...over };
}

// ---------- the draft and its pristine predicate ----------

test("the predicate's field list is exactly the draft's keys", () => {
  // The one-predicate rule: a field added to the draft but not to the list the
  // predicate reads is a field whose edits go undetected. Both directions.
  assert.deepEqual([...MACHINE_DRAFT_FIELDS].sort(), Object.keys(emptyMachineDraft()).sort());
  assert.equal(new Set(MACHINE_DRAFT_FIELDS).size, MACHINE_DRAFT_FIELDS.length, "no field listed twice");
});

test("an unchanged draft is pristine, and EVERY field's edit makes it not", () => {
  const seed = draft();
  assert.equal(machineDraftIsPristine({ ...seed }, seed), true, "the control: unchanged reads pristine");
  const edits: Record<keyof MachineDraft, string | boolean> = {
    name: "other name",
    destination: "other@host",
    port: "2223",
    identityFile: "~/.ssh/other",
    proxyJump: "other-bastion",
    remoteShell: "cmd",
    keepaliveSeconds: "31",
    extraArgs: "-v",
    remoteCwd: "/other",
    defaultCli: "copilot",
    powerPreset: "aws",
    powerStart: "start-it",
    powerStop: "stop-it",
    powerStatus: "status-it",
    resolveHost: "host-it",
    idleStopMinutes: "30",
    keepSessions: false,
  };
  // The loop must cover every field the draft has, or it certifies a subset.
  assert.deepEqual(Object.keys(edits).sort(), [...MACHINE_DRAFT_FIELDS].sort());
  for (const field of MACHINE_DRAFT_FIELDS) {
    assert.notEqual(edits[field], seed[field], `the ${field} edit must differ from the seed`);
    const edited = { ...seed, [field]: edits[field] } as MachineDraft;
    assert.equal(machineDraftIsPristine(edited, seed), false, `editing ${field} must read as not pristine`);
  }
});

test("a trailing space is an edit, because the human made it", () => {
  assert.equal(machineDraftIsPristine(draft({ name: "build box " }), draft()), false);
});

test("a draft built from a profile shows every field of it", () => {
  const d = machineDraftFromProfile(profile());
  assert.deepEqual(d, {
    name: "build box",
    destination: "dev@build.example.net",
    port: "2222",
    identityFile: "~/.ssh/id_ed25519",
    proxyJump: "ops@bastion:2200",
    remoteShell: "posix",
    keepaliveSeconds: "30",
    extraArgs: "-o StrictHostKeyChecking=ask",
    remoteCwd: "/srv/app",
    defaultCli: "claude",
    powerPreset: "",
    powerStart: "",
    powerStop: "",
    powerStatus: "",
    resolveHost: "",
    idleStopMinutes: "",
    keepSessions: true,
  });
  const bare = machineDraftFromProfile(
    profile({ port: null, identityFile: null, proxyJump: null, remoteCwd: null, defaultCli: null, keepaliveSeconds: null, extraArgs: [] })
  );
  assert.deepEqual({ ...emptyMachineDraft(), name: bare.name, destination: bare.destination }, bare);
});

// ---------- the draft book ----------

test("the book hands back a copy of the seed until something is set", () => {
  const book = new MachineDrafts();
  const seed = draft();
  const got = book.get("p1", seed);
  assert.deepEqual(got, seed);
  got.name = "mutated";
  assert.equal(book.get("p1", seed).name, "build box", "an edit reaches the book only through set");
  assert.equal(book.has("p1"), false);
});

test("a set draft is kept and handed back; one typed back to the seed is forgotten", () => {
  const book = new MachineDrafts();
  const seed = draft();
  book.set("p1", draft({ name: "renamed" }), seed);
  assert.equal(book.has("p1"), true);
  assert.equal(book.get("p1", seed).name, "renamed");
  book.set("p1", { ...seed }, seed);
  assert.equal(book.has("p1"), false, "pristine again, so no stale 'unsaved' mark");
  assert.equal(book.size, 0);
});

test("the book keeps one draft per machine, and prune drops the ones whose machine is gone", () => {
  const book = new MachineDrafts();
  const seed = draft();
  book.set("p1", draft({ name: "one" }), seed);
  book.set("p2", draft({ name: "two" }), seed);
  book.set(NEW_MACHINE_KEY, draft({ name: "fresh" }), emptyMachineDraft());
  assert.equal(book.size, 3, "the control: three held before the prune");
  book.prune(["p1"]);
  assert.equal(book.has("p1"), true);
  assert.equal(book.has("p2"), false, "a deleted machine's draft is dropped");
  assert.equal(book.has(NEW_MACHINE_KEY), true, "the new slot names no machine, so it survives");
  book.clear(NEW_MACHINE_KEY);
  assert.equal(book.has(NEW_MACHINE_KEY), false);
});

// ---------- turning typed text into a profile ----------

test("a valid draft becomes the profile the store would keep, with its id", () => {
  const built = machineFromDraft("p9", draft());
  assert.ok(built.ok);
  assert.deepEqual(built.profile, profile({ id: "p9" }));
});

test("blank optional fields become unset, and extra flags split on whitespace", () => {
  const built = machineFromDraft(
    "p9",
    draft({ port: " ", identityFile: "", proxyJump: "  ", remoteCwd: "", defaultCli: "", keepaliveSeconds: "", extraArgs: "  -v   -C " })
  );
  assert.ok(built.ok);
  assert.equal(built.profile.port, null);
  assert.equal(built.profile.identityFile, null);
  assert.equal(built.profile.proxyJump, null);
  assert.equal(built.profile.remoteCwd, null);
  assert.equal(built.profile.defaultCli, null);
  assert.equal(built.profile.keepaliveSeconds, null);
  assert.deepEqual(built.profile.extraArgs, ["-v", "-C"]);
});

test("each refusal names its field and says what to do", () => {
  const cases: Array<[Partial<MachineDraft>, keyof MachineDraft, RegExp]> = [
    [{ name: "  " }, "name", /name/i],
    [{ destination: "" }, "destination", /where to connect/i],
    [{ destination: "-oProxyCommand=calc.exe" }, "destination", /dash/i],
    [{ destination: "two words" }, "destination", /one word/i],
    [{ port: "99999" }, "port", /port/i],
    [{ port: "abc" }, "port", /port/i],
    [{ keepaliveSeconds: "0" }, "keepaliveSeconds", /keepalive/i],
    [{ identityFile: "-----BEGIN OPENSSH PRIVATE KEY-----\nabc" }, "identityFile", /PATH to a private key/],
    [{ proxyJump: "-oProxyCommand=calc.exe" }, "proxyJump", /jump host/i],
    [{ proxyJump: "ok,two words" }, "proxyJump", /jump host/i],
  ];
  for (const [over, field, message] of cases) {
    const built = machineFromDraft("p9", draft(over));
    assert.equal(built.ok, false, JSON.stringify(over));
    if (!built.ok) {
      assert.equal(built.field, field, JSON.stringify(over));
      assert.match(built.error, message, JSON.stringify(over));
    }
  }
  // Positive control for the loop: the unedited draft is accepted by the same call.
  assert.equal(machineFromDraft("p9", draft()).ok, true);
});

test("an unknown remote shell falls back to the default instead of being saved", () => {
  const built = machineFromDraft("p9", { ...draft(), remoteShell: "powershell" as never });
  assert.ok(built.ok);
  assert.equal(built.profile.remoteShell, "posix");
});

// ---------- listing and feedback ----------

test("a machine's subtitle says where it connects and through what", () => {
  assert.equal(machineSubtitle(profile({ port: null, proxyJump: null })), "dev@build.example.net");
  assert.equal(machineSubtitle(profile({ proxyJump: null })), "dev@build.example.net:2222");
  assert.equal(machineSubtitle(profile()), "dev@build.example.net:2222 · via ops@bastion:2200");
  assert.match(machineSubtitle(profile({ remoteShell: "cmd" })), /Windows/);
});

test("a write that did not land says what the human can do; a saved one says nothing", () => {
  assert.equal(machineWriteFeedback("saved"), null);
  const unread = machineWriteFeedback("declined-unread");
  assert.match(unread ?? "", /could not read/i);
  assert.match(unread ?? "", /nothing was changed/i);
  for (const outcome of ["failed", "threw"] as const) {
    const msg = machineWriteFeedback(outcome);
    assert.match(msg ?? "", /sshprofiles\.json/);
    assert.match(msg ?? "", /kept in this window/i, "the draft is not lost");
  }
});

// ---------- the test's argv ----------

test("a saved machine's test args are the pane's host options, the safe options and exit 0", () => {
  const args = machineTestArgs(profile());
  assert.deepEqual(args, [
    "-T",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=10",
    "-p",
    "2222",
    "-i",
    "~/.ssh/id_ed25519",
    "-J",
    "ops@bastion:2200",
    "-o",
    "ServerAliveInterval=30",
    "-o",
    "StrictHostKeyChecking=ask",
    "dev@build.example.net",
    "--",
    "exit 0",
  ]);
  assert.ok(!args.includes("ssh"), "no program: the backend resolves the client itself");
  assert.ok(!args.join(" ").includes("claude"), "the default CLI is not started");
});

// ---------- the classifier ----------

const exited = (code: number | null, stderrTail = ""): SshTestResult => ({ kind: "exited", code, stderrTail });

test("exit 0 is ok, and nothing else is", () => {
  const ok = classifySshTest(exited(0));
  assert.equal(ok.kind, "ok");
  assert.equal(ok.ok, true);
  // Every non-ok class below must report ok:false — checked per class.
});

test("OpenSSH's own wording maps to the right class", () => {
  const cases: Array<[string, string, string]> = [
    // [stderr, expected kind, what the message must tell the human]
    ["dev@h: Permission denied (publickey,password).", "auth", "ssh-agent"],
    ["Received disconnect: Too many authentication failures", "auth", "identity file"],
    [
      "Host key verification failed.",
      "host-key-unknown",
      "Connect once in a terminal",
    ],
    [
      "No ED25519 host key is known for h and you have requested strict checking.\nHost key verification failed.",
      "host-key-unknown",
      "accept it",
    ],
    [
      "@@@@@@@@\n@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\n@@@@@@@@\nOffending ECDSA key in /home/u/.ssh/known_hosts:4\nHost key verification failed.",
      "host-key-changed",
      "CHANGED",
    ],
    ["ssh: Could not resolve hostname nope.invalid: Name or service not known", "unreachable", "does not resolve"],
    ["ssh: connect to host h port 22: Connection timed out", "unreachable", "Could not reach"],
    ["ssh: connect to host h port 22: Connection refused", "unreachable", "Connection refused"],
    ["ssh: connect to host h port 22: No route to host", "unreachable", "jump host"],
  ];
  for (const [stderr, kind, mention] of cases) {
    const v = classifySshTest(exited(255, stderr));
    assert.equal(v.kind, kind, stderr);
    assert.equal(v.ok, false, stderr);
    assert.ok(v.message.includes(mention), `${stderr} -> message should mention ${JSON.stringify(mention)}: ${v.message}`);
  }
});

test("a CHANGED host key is never reported as merely unknown, though both end the same way", () => {
  // Both print "Host key verification failed." last. Telling the human a changed
  // key is "just unknown" invites them to accept it — the one wrong answer.
  const changed = classifySshTest(
    exited(255, "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\nHost key verification failed.")
  );
  const unknown = classifySshTest(exited(255, "Host key verification failed."));
  assert.equal(changed.kind, "host-key-changed");
  assert.equal(unknown.kind, "host-key-unknown");
  assert.notEqual(changed.message, unknown.message);
});

test("a timeout, a missing client and a spawn failure each say so", () => {
  const timeout = classifySshTest({ kind: "timedOut" });
  assert.equal(timeout.kind, "timeout");
  assert.equal(timeout.ok, false);
  // A bastion that waits at a prompt the test cannot answer looks like silence.
  assert.match(timeout.message, /jump host/i);
  const none = classifySshTest({ kind: "noSsh" });
  assert.equal(none.kind, "no-ssh");
  assert.equal(none.message, SSH_NO_CLIENT);
  const failed = classifySshTest({ kind: "failed", detail: "access denied" });
  assert.equal(failed.kind, "error");
  assert.match(failed.message, /access denied/);
  assert.equal(failed.ok, false);
});

test("an unrecognised failure says what ssh said, last line first, and invents no reason", () => {
  const v = classifySshTest(exited(255, "banner chatter\nssh: something new and strange"));
  assert.equal(v.kind, "error");
  assert.match(v.message, /something new and strange/);
  assert.ok(!v.message.includes("banner chatter"), "only the last line");
  const silent = classifySshTest(exited(255, ""));
  assert.equal(silent.kind, "error");
  assert.match(silent.message, /said nothing/);
});

test("a non-255 failure means ssh connected, and points at the remote shell setting", () => {
  const v = classifySshTest(exited(127, "bash: exit: command not found"));
  assert.equal(v.kind, "error");
  assert.match(v.message, /exit code 127/);
  assert.match(v.message, /remote shell/i);
});

test("a result killed by a signal has no code and is not mistaken for success", () => {
  const v = classifySshTest(exited(null, ""));
  assert.equal(v.ok, false);
});

test("the classifier pins one specimen per backend wire kind", () => {
  // `SshTestResult`'s kinds are what src-tauri/src/sshtest.rs serializes; the
  // Rust side pins its own JSON, this pins that every kind reaches a verdict.
  const kinds: SshTestResult["kind"][] = ["exited", "timedOut", "noSsh", "failed"];
  const specimens: Record<SshTestResult["kind"], SshTestResult> = {
    exited: exited(0),
    timedOut: { kind: "timedOut" },
    noSsh: { kind: "noSsh" },
    failed: { kind: "failed", detail: "x" },
  };
  for (const k of kinds) assert.ok(classifySshTest(specimens[k]).message.length > 0, k);
});

// ---------- machine power (#3952) ----------

const POWERED: Partial<SshProfile> = {
  powerPreset: "gcp",
  powerStart: ["gcloud", "compute", "instances", "start", "my vm", "--zone", "z1"],
  powerStop: ["gcloud", "compute", "instances", "stop", "my vm", "--zone", "z1"],
  powerStatus: ["gcloud", "compute", "instances", "describe", "my vm", "--format=value(status)"],
  resolveHost: ["gcloud", "describe", "it\u0027s"],
  idleStopMinutes: 45,
};

test("power fields survive profile to draft to profile, including words with spaces and quotes", () => {
  const p = profile(POWERED);
  const d = machineDraftFromProfile(p);
  assert.equal(d.idleStopMinutes, "45");
  assert.match(d.powerStart, /\u0027my vm\u0027/, "a word with a space is quoted in the text");
  const built = machineFromDraft(p.id, d);
  assert.ok(built.ok);
  assert.deepEqual(built.ok && built.profile, p);
});

test("a machine with no power config builds the same profile it did before the fields existed", () => {
  const built = machineFromDraft("p1", draft());
  assert.ok(built.ok);
  const kept = built.ok ? built.profile : null;
  for (const key of ["powerStart", "powerStop", "powerStatus", "resolveHost", "powerPreset", "idleStopMinutes"]) {
    assert.equal(kept !== null && key in kept, false, key);
  }
  // Positive control: a draft that carries one does build it.
  const withIdle = machineFromDraft("p1", draft({ powerStop: "halt", idleStopMinutes: "20" }));
  assert.ok(withIdle.ok && withIdle.profile.idleStopMinutes === 20);
});

test("a command that cannot be saved is refused by name, not saved as something else", () => {
  const cases: [Partial<MachineDraft>, keyof MachineDraft, RegExp][] = [
    [{ powerStart: "go \u0027unclosed" }, "powerStart", /single quote/],
    [{ powerStop: "stop \"unclosed" }, "powerStop", /double quote/],
    [{ powerStatus: "aws --region {region}" }, "powerStatus", /\{region\}/],
    [{ resolveHost: "x ".repeat(40) }, "resolveHost", /at most 32 words/],
    [{ powerStatus: "x " + "y".repeat(1025) }, "powerStatus", /under 1024/],
  ];
  for (const [over, field, why] of cases) {
    const built = machineFromDraft("p1", draft(over));
    assert.ok(!built.ok, JSON.stringify(over));
    assert.equal(!built.ok && built.field, field);
    assert.match(!built.ok ? built.error : "", why);
  }
});

test("the idle limit is range-checked and needs a stop command", () => {
  for (const bad of ["4", "1441", "2.5", "abc"]) {
    const built = machineFromDraft("p1", draft({ powerStop: "halt", idleStopMinutes: bad }));
    assert.ok(!built.ok && built.field === "idleStopMinutes", bad);
  }
  const noStop = machineFromDraft("p1", draft({ idleStopMinutes: "30" }));
  assert.ok(!noStop.ok && noStop.field === "powerStop");
  assert.ok(machineFromDraft("p1", draft({ powerStop: "halt", idleStopMinutes: "5" })).ok);
  assert.ok(machineFromDraft("p1", draft({ powerStop: "halt", idleStopMinutes: "1440" })).ok);
});

test("a preset id is kept only beside a command, and \"custom\" is not stored", () => {
  const withCmd = machineFromDraft("p1", draft({ powerPreset: "aws", powerStatus: "st" }));
  assert.ok(withCmd.ok && withCmd.profile.powerPreset === "aws");
  const bare = machineFromDraft("p1", draft({ powerPreset: "aws" }));
  assert.ok(bare.ok && bare.profile.powerPreset === undefined, "a preset with no command says nothing");
  const custom = machineFromDraft("p1", draft({ powerPreset: "custom", powerStatus: "st" }));
  assert.ok(custom.ok && custom.profile.powerPreset === undefined);
});

// ---------- #3980: the keep switch ----------

test("#3980 the text fields are every draft field but the checkbox", () => {
  assert.deepEqual([...MACHINE_TEXT_FIELDS, "keepSessions"].sort(), [...MACHINE_DRAFT_FIELDS].sort());
});

test("#3980 a draft goes not pristine when ONLY the checkbox changed", () => {
  const seed = draft();
  assert.equal(machineDraftIsPristine({ ...seed }, seed), true, "the control");
  assert.equal(machineDraftIsPristine({ ...seed, keepSessions: !seed.keepSessions }, seed), false);
});

test("#3980 the switch is shown as the default when absent, and written only when it differs", () => {
  assert.equal(machineDraftFromProfile(profile()).keepSessions, true, "absent shows the default (on)");
  assert.equal(machineDraftFromProfile(profile({ keepSessions: false })).keepSessions, false);
  const off = machineFromDraft("p1", draft({ keepSessions: false }));
  assert.ok(off.ok && off.profile.keepSessions === false);
  const on = machineFromDraft("p1", draft({ keepSessions: true }));
  assert.ok(on.ok && !("keepSessions" in on.profile), "the default is not written, so a change of default reaches it");
});

test("#3980 the keepalive hint shows only with the switch on, a POSIX machine and no keepalive", () => {
  const blank = draft({ keepaliveSeconds: "" });
  assert.notEqual(keepaliveHint(blank), "", "the control: the hint shows");
  assert.equal(keepaliveHint({ ...blank, keepSessions: false }), "");
  assert.equal(keepaliveHint({ ...blank, remoteShell: "cmd" }), "");
  assert.equal(keepaliveHint(draft({ keepaliveSeconds: "15" })), "");
  assert.ok(!keepaliveHint(blank).includes("\n"));
});
