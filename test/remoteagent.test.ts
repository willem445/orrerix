// Run on (#3951): an Agent pane started on a remote machine. Pure modules only —
// the form's DOM is validated by hand. `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  MAX_REMOTE_CWD,
  MAX_REMOTE_FLAGS,
  MAX_REMOTE_WORD,
  decodeSshRemote,
  planRemoteAgent,
  remoteFlagsRefusal,
  runOnFormState,
  REMOTE_CUSTOM_REFUSAL,
  REMOTE_NO_MACHINE,
  REMOTE_UNREADABLE,
  type RemoteAgentInput,
  type SshRemoteLaunch,
} from "../src/remoteagent.ts";
import { sshLaunchArgv, sshMintsSessionId, sshReconnectArgv } from "../src/panesetup.ts";
import { remoteSessionArgs, rewriteCommandForResume } from "../src/sshcommand.ts";
import { soloKnobArgv, soloKnobFlags } from "../src/solomodel.ts";
import { decodeTabs, encodeTabs, SCHEMA_VERSION, type PersistedPane } from "../src/tabstore.ts";
import {
  launchRemoteAgent,
  launchSshPane,
  type RemoteAgentForm,
  type RemoteAgentHost,
} from "../src/launchssh.ts";
import type { SshProfile } from "../src/sshprofile.ts";

const SSH = "ssh";

function machine(over: Partial<SshProfile> = {}): SshProfile {
  return {
    id: "m1",
    name: "gpu box",
    destination: "dev@gpu.example.net",
    port: null,
    identityFile: null,
    proxyJump: null,
    remoteCwd: "/home/dev",
    defaultCli: null,
    remoteShell: "posix",
    keepaliveSeconds: null,
    extraArgs: [],
    ...over,
  };
}

/** What the backend's `agent_autopilot_flags` answers with `argv: true`, per CLI —
 *  the rows of `single_pane_autopilot_flags`, one word per element. */
const AUTOPILOT: Record<string, string[]> = {
  claude: ["--permission-mode", "auto", "--allowedTools", "Bash(git *)", "Bash(gh *)"],
  copilot: ["--autopilot", "--allow-all-tools", "--allow-all-paths"],
  hermes: ["--yolo"],
  gemini: ["--approval-mode", "yolo"],
  opencode: ["--auto"],
  agy: ["--dangerously-skip-permissions"],
  pi: [],
  codex: [],
};

function input(program: string, over: Partial<RemoteAgentInput> = {}): RemoteAgentInput {
  return {
    machine: machine(),
    program,
    isCustom: false,
    folder: "/srv/app",
    name: "",
    autopilot: true,
    autopilotArgv: AUTOPILOT[program] ?? [],
    knobs: { shown: false, model: "", effort: "", levels: [] },
    ...over,
  };
}

/** The words of the remote command inside an ssh argv built for a POSIX remote
 *  (`exec "$SHELL" -l -i -c '<core>'`, core = `[cd 'dir' && ]exec 'a' 'b' …`), read
 *  back by the one quoting rule the builder uses: single quotes, `'\''` for a quote. */
function remoteWords(argv: string[]): { cwd: string | null; words: string[] } {
  const line = argv[argv.length - 1];
  const prefix = `exec "$SHELL" -l -i -c `;
  assert.ok(line.startsWith(prefix), `a posix remote command, got ${line}`);
  const core = unquote(line.slice(prefix.length));
  // A kept launch (#3980): the keep script's positional parameters are the wrapper, the
  // id, the folder, the mode and the sweep days, and the CLI words follow them.
  const kept = /^exec sh -c '[^']*' orrerix-keep (.*)$/s.exec(core);
  if (kept) {
    const args = splitQuoted(kept[1]);
    return { cwd: args[2] === "" ? null : args[2], words: args.slice(5) };
  }
  const m = /^(?:cd (.*?) && )?exec (.*)$/s.exec(core);
  assert.ok(m, `core shape: ${core}`);
  return { cwd: m[1] === undefined ? null : unquote(m[1]), words: splitQuoted(m[2]) };
}
function unquote(q: string): string {
  assert.ok(q.startsWith("'") && q.endsWith("'"), `single-quoted: ${q}`);
  return q.slice(1, -1).replace(/'\\''/g, "'");
}
function splitQuoted(s: string): string[] {
  const out: string[] = [];
  let i = 0;
  while (i < s.length) {
    assert.equal(s[i], "'", `a word starts with a quote at ${i} of ${s}`);
    let j = i + 1;
    for (;;) {
      j = s.indexOf("'", j);
      if (s.startsWith("'\\''", j)) j += 4;
      else break;
    }
    out.push(unquote(s.slice(i, j + 1)));
    i = j + 2; // the quote and the space after it
  }
  return out;
}

function planned(program: string, over: Partial<RemoteAgentInput> = {}) {
  const plan = planRemoteAgent(input(program, over));
  assert.ok(plan.ok, plan.ok ? "" : plan.error);
  return plan;
}

// ---------- the remote argv, per CLI ----------

const SESSION = "11111111-2222-3333-4444-555555555555";

test("every CLI's remote command carries its program, folder and autopilot words, and none of the local-only flags", () => {
  let sawFlags = 0;
  let sawNoFlags = 0;
  for (const program of Object.keys(AUTOPILOT)) {
    const plan = planned(program);
    const minted = sshMintsSessionId(program);
    const argv = sshLaunchArgv(SSH, plan.profile, minted ? SESSION : null, plan.remote);
    const { cwd, words } = remoteWords(argv);
    const session = minted ? ["--session-id", SESSION] : [];
    assert.deepEqual(words, [program, ...AUTOPILOT[program], ...session], program);
    assert.equal(cwd, "/srv/app", `${program}: the Remote folder, not the machine default`);
    // The local-only things: the MCP config the channel tools and a lead need, a
    // worktree flag. Nothing on this path can produce them.
    assert.ok(!words.some((w) => w.startsWith("--mcp")), `${program}: no --mcp-* flag`);
    assert.ok(!words.includes("--add-dir"), `${program}: no worktree flag`);
    if (AUTOPILOT[program].length) sawFlags++;
    else sawNoFlags++;
  }
  // Positive controls: the loop met a CLI that has autopilot words and two that have none.
  assert.equal(sawFlags, 6);
  assert.equal(sawNoFlags, 2);
});

test("autopilot off puts no permission flag on the line", () => {
  const plan = planned("claude", { autopilot: false });
  assert.deepEqual(plan.remote.flags, []);
  assert.deepEqual(planned("claude").remote.flags, AUTOPILOT.claude, "control: on, the same input has them");
});

test("a word with a space and a paren survives the remote quoting unchanged", () => {
  const plan = planned("claude");
  const argv = sshLaunchArgv(SSH, plan.profile, SESSION, plan.remote);
  const { words } = remoteWords(argv);
  assert.ok(words.includes("Bash(git *)") && words.includes("Bash(gh *)"));
  // The whole remote command is ONE argv element after `--`, so ssh cannot split it.
  assert.equal(argv[argv.length - 2], "--");
});

test("a folder with a quote and a $ round-trips", () => {
  const plan = planned("pi", { folder: "/srv/it's $HOME" });
  const { cwd } = remoteWords(sshLaunchArgv(SSH, plan.profile, null, plan.remote));
  assert.equal(cwd, "/srv/it's $HOME");
});

test("a blank Remote folder means no cd — it does not fall back to the machine's default", () => {
  const plan = planned("pi", { folder: "  " });
  assert.equal(plan.remote.cwd, null);
  const { cwd } = remoteWords(sshLaunchArgv(SSH, plan.profile, null, plan.remote));
  assert.equal(cwd, null);
  assert.equal(plan.profile.remoteCwd, "/home/dev", "control: the machine does have a default");
});

test("the model and thinking flags go before the autopilot flags, one word each", () => {
  const knobs = { shown: true, model: "gemini-3-pro", effort: "high", levels: ["low", "high"] };
  const plan = planned("agy", { knobs });
  assert.deepEqual(plan.remote.flags, ["--model", "gemini-3-pro", "--effort", "high", "--dangerously-skip-permissions"]);
  // A hidden control contributes nothing, whatever it holds.
  assert.deepEqual(planned("agy", { knobs: { ...knobs, shown: false } }).remote.flags, AUTOPILOT.agy);
});

test("a model or level the CLI would not take is refused, and the word and string forms agree", () => {
  const bad = planRemoteAgent(input("agy", { knobs: { shown: true, model: "x; rm -rf /", effort: "", levels: [] } }));
  assert.equal(bad.ok, false);
  const noLevel = planRemoteAgent(input("agy", { knobs: { shown: true, model: "", effort: "max", levels: ["low"] } }));
  assert.equal(noLevel.ok, false);
  // The string form the local launcher appends is the same words.
  assert.equal(soloKnobFlags("agy", "m1", "low", ["low"]), " --model m1 --effort low");
  assert.deepEqual(soloKnobArgv("agy", "m1", "low", ["low"]), ["--model", "m1", "--effort", "low"]);
  assert.equal(soloKnobFlags("claude", "m1", "", []), null);
  assert.equal(soloKnobFlags("claude", "", "", []), "");
});

test("the plan refuses a custom command, a vanished machine, and a folder with a line break", () => {
  assert.deepEqual(planRemoteAgent(input("claude", { isCustom: true })), { ok: false, error: REMOTE_CUSTOM_REFUSAL });
  assert.deepEqual(planRemoteAgent(input("claude", { machine: null })), { ok: false, error: REMOTE_NO_MACHINE });
  assert.equal(planRemoteAgent(input("claude", { folder: "/a\n/b" })).ok, false);
  assert.equal(planRemoteAgent(input("claude", { folder: "x".repeat(MAX_REMOTE_CWD + 1) })).ok, false);
  assert.equal(planRemoteAgent(input("../claude")).ok, false, "a path is not a program name");
});

test("the pane name defaults to the CLI on the machine, and the typed name wins", () => {
  assert.equal(planned("claude").name, "claude on gpu box");
  assert.equal(planned("claude", { name: " mine " }).name, "mine");
});

test("a cmd.exe remote refuses a word it cannot quote, and takes plain ones", () => {
  const cmd = machine({ remoteShell: "cmd" });
  const refused = planRemoteAgent(input("claude", { machine: cmd, autopilotArgv: ["--x", "%PATH%"] }));
  assert.equal(refused.ok, false);
  assert.match(refused.ok ? "" : refused.error, /cmd\.exe/);
  // The same words on a POSIX machine are fine (control for the refusal).
  assert.equal(planRemoteAgent(input("claude", { autopilotArgv: ["--x", "%PATH%"] })).ok, true);
  assert.equal(remoteFlagsRefusal("posix", ["%x%"]), null);
  // The launch composer refuses too, so a reconnect on a machine edited to cmd.exe cannot slip past.
  assert.throws(() => sshLaunchArgv(SSH, cmd, null, { cli: "claude", flags: ["%PATH%"], cwd: null }), /cmd\.exe/);
  // Plain words build, through cmd.exe's own quoting.
  const ok = planned("claude", { machine: cmd, folder: "C:\\work" });
  const argv = sshLaunchArgv(SSH, ok.profile, SESSION, ok.remote);
  assert.match(argv[argv.length - 1], /^cd \/d "C:\\work" && "claude" "--permission-mode" "auto"/);
  assert.match(argv[argv.length - 1], /"Bash\(git \*\)"/);
});

// ---------- the session id ----------

test("loomux mints a session id only for the CLIs whose id is a command-line value", () => {
  const minting = Object.keys(AUTOPILOT).filter((c) => sshMintsSessionId(c));
  assert.deepEqual(minting.sort(), ["claude", "pi"]);
  assert.equal(sshMintsSessionId(null), false);
  assert.deepEqual(remoteSessionArgs("claude", "s", "fresh"), ["--session-id", "s"]);
  assert.deepEqual(remoteSessionArgs("claude", "s", "resume"), ["--resume", "s"]);
  assert.deepEqual(remoteSessionArgs("pi", "s", "fresh"), ["--session-id", "s"]);
  assert.deepEqual(remoteSessionArgs("pi", "s", "resume"), ["--session-id", "s"], "pi reattaches with the same flag");
  assert.deepEqual(remoteSessionArgs("omp", "s", "fresh"), ["--session-id", "s"]);
  assert.deepEqual(remoteSessionArgs("omp", "s", "resume"), ["--session-id", "s"], "omp reattaches with the same flag");
  assert.deepEqual(remoteSessionArgs("copilot", "s", "fresh"), []);
  assert.deepEqual(remoteSessionArgs("toString", "s", "fresh"), [], "a prototype name is not a CLI");
});

test("rewriteCommandForResume strips the old session pair and puts the CLI's own resume pair after the program", () => {
  assert.deepEqual(
    rewriteCommandForResume(["claude", "--a", "--session-id", "old", "--b"], "new", "claude"),
    ["claude", "--resume", "new", "--a", "--b"]
  );
  assert.deepEqual(
    rewriteCommandForResume(["pi", "--a", "--session-id", "old"], "new", "pi"),
    ["pi", "--session-id", "new", "--a"]
  );
  assert.deepEqual(rewriteCommandForResume(["copilot", "--a"], "new", "copilot"), ["copilot", "--a"]);
});

// ---------- Reconnect ----------

const MINT = () => "minted-id";

test("Reconnect resumes claude with --resume and keeps the recorded flags and folder", () => {
  const remote: SshRemoteLaunch = { cli: "claude", flags: AUTOPILOT.claude, cwd: "/srv/app" };
  const r = sshReconnectArgv(SSH, machine(), "rec-1", MINT, remote);
  assert.equal(r.mode, "resume");
  assert.equal(r.sessionId, "rec-1");
  const { cwd, words } = remoteWords(r.argv);
  assert.deepEqual(words, ["claude", "--resume", "rec-1", ...AUTOPILOT.claude]);
  assert.equal(cwd, "/srv/app");
});

test("Reconnect resumes pi with its own --session-id", () => {
  const r = sshReconnectArgv(SSH, machine(), "rec-2", MINT, { cli: "pi", flags: [], cwd: null });
  assert.equal(r.mode, "resume");
  assert.deepEqual(remoteWords(r.argv).words, ["pi", "--session-id", "rec-2"]);
});

test("Reconnect starts a CLI whose id nobody can read fresh, with no session and no flag for one", () => {
  // copilot and codex are NOT here: since #3953 they resume a recorded id (the tests below),
  // and a specimen that left the class must not stay in its list.
  for (const cli of ["agy", "opencode", "gemini", "hermes"]) {
    const r = sshReconnectArgv(SSH, machine(), "stale-id", MINT, { cli, flags: AUTOPILOT[cli], cwd: "/w" });
    assert.equal(r.mode, "fresh", cli);
    assert.equal(r.sessionId, null, cli);
    assert.deepEqual(remoteWords(r.argv).words, [cli, ...AUTOPILOT[cli]], cli);
  }
});

// copilot and codex choose their own id; the probe session reads it off the machine and the pane
// records it (#3953), so Reconnect resumes it in the CLI's own shape.
const COPILOT_ID = "11111111-aaaa-bbbb-cccc-222222222222";
const CODEX_ID = "33333333-4444-5555-6666-777777777777";

test("Reconnect resumes copilot with a recorded id, in copilot's own = form, and says nothing is lost", () => {
  const remote: SshRemoteLaunch = { cli: "copilot", flags: AUTOPILOT.copilot, cwd: "/srv/app" };
  const r = sshReconnectArgv(SSH, machine(), COPILOT_ID, MINT, remote);
  assert.equal(r.mode, "resume");
  assert.equal(r.sessionId, COPILOT_ID);
  assert.equal(r.newConversation, false);
  const { cwd, words } = remoteWords(r.argv);
  assert.deepEqual(words, ["copilot", ...AUTOPILOT.copilot, `--resume=${COPILOT_ID}`]);
  assert.equal(cwd, "/srv/app");
});

test("Reconnect resumes codex with a recorded id through its resume subcommand", () => {
  const r = sshReconnectArgv(SSH, machine(), CODEX_ID, MINT, { cli: "codex", flags: ["--model", "x"], cwd: null });
  assert.equal(r.mode, "resume");
  assert.equal(r.sessionId, CODEX_ID);
  assert.equal(r.newConversation, false);
  assert.deepEqual(remoteWords(r.argv).words, ["codex", "--model", "x", "resume", CODEX_ID]);
});

test("copilot and codex with NO recorded id still start a new conversation, and the notice still fires", () => {
  for (const cli of ["copilot", "codex"]) {
    const r = sshReconnectArgv(SSH, machine(), null, MINT, { cli, flags: [], cwd: "/w" });
    assert.equal(r.mode, "fresh", cli);
    assert.equal(r.sessionId, null, cli);
    assert.equal(r.newConversation, true, cli);
    assert.deepEqual(remoteWords(r.argv).words, [cli], cli);
  }
});

test("a recorded id that is not an id the machine's loop emits is never put on a command line", () => {
  for (const bad of ["stale-id", "x; rm -rf /", "--yolo", "abc def", "12", "", "a'b-1234567890"]) {
    const r = sshReconnectArgv(SSH, machine(), bad, MINT, { cli: "copilot", flags: [], cwd: null });
    assert.equal(r.mode, "fresh", JSON.stringify(bad));
    assert.deepEqual(remoteWords(r.argv).words, ["copilot"], JSON.stringify(bad));
  }
  // Positive control: the same call with a good id resumes, so the loop above reached the guard.
  assert.equal(sshReconnectArgv(SSH, machine(), COPILOT_ID, MINT, { cli: "copilot", flags: [], cwd: null }).mode, "resume");
});

test("opencode and agy do not resume a recorded id on a remote machine, hex or not", () => {
  for (const cli of ["opencode", "agy", "gemini", "hermes"]) {
    const r = sshReconnectArgv(SSH, machine(), COPILOT_ID, MINT, { cli, flags: [], cwd: null });
    assert.equal(r.mode, "fresh", cli);
    assert.equal(r.newConversation, true, cli);
  }
});

test("a profile switched to copilot since is not handed claude's id, and a claude pane still resumes", () => {
  // The CLI decides, as it is NOW: a claude record keeps its own path.
  const r = sshReconnectArgv(SSH, machine({ defaultCli: "copilot" }), COPILOT_ID, MINT, { cli: "claude", flags: [], cwd: null });
  assert.deepEqual(remoteWords(r.argv).words, ["claude", "--resume", COPILOT_ID]);
});

test("Reconnect with nothing recorded mints a new id for a CLI that takes one", () => {
  const r = sshReconnectArgv(SSH, machine(), null, MINT, { cli: "claude", flags: [], cwd: null });
  assert.equal(r.mode, "fresh");
  assert.equal(r.sessionId, "minted-id");
  assert.deepEqual(remoteWords(r.argv).words, ["claude", "--session-id", "minted-id"]);
});

test("Reconnect re-reads the host fields from the machine as it is NOW, and the CLI from the record", () => {
  const remote: SshRemoteLaunch = { cli: "claude", flags: ["--x"], cwd: "/srv/app" };
  const before = sshReconnectArgv(SSH, machine(), "rec", MINT, remote).argv;
  // The human edited the machine: new port, a jump host, another default CLI and folder.
  const edited = machine({
    destination: "dev@new-host",
    port: 2222,
    proxyJump: "ops@bastion",
    defaultCli: "copilot",
    remoteCwd: "/elsewhere",
  });
  const after = sshReconnectArgv(SSH, edited, "rec", MINT, remote).argv;
  assert.ok(!before.includes("-p") && !before.includes("-J"), "control: the old machine had neither");
  assert.deepEqual(after.slice(after.indexOf("-p"), after.indexOf("-p") + 2), ["-p", "2222"]);
  assert.deepEqual(after.slice(after.indexOf("-J"), after.indexOf("-J") + 2), ["-J", "ops@bastion"]);
  assert.ok(after.includes("dev@new-host"));
  const { cwd, words } = remoteWords(after);
  assert.equal(words[0], "claude", "the profile's new default CLI does not replace what the pane ran");
  assert.equal(cwd, "/srv/app", "the recorded folder, not the machine's new default");
});

test("a record with no Run on launch reconnects through the profile's default CLI, as before", () => {
  const r = sshReconnectArgv(SSH, machine({ defaultCli: "claude" }), "rec", MINT);
  assert.equal(r.mode, "resume");
  assert.deepEqual(remoteWords(r.argv).words, ["claude", "--resume", "rec"]);
  assert.equal(remoteWords(r.argv).cwd, "/home/dev", "the profile's own folder");
});

// ---------- the record ----------

test("decodeSshRemote keeps the three allowed fields and drops everything else", () => {
  const out = decodeSshRemote({
    cli: "claude",
    flags: ["--a", "b c"],
    cwd: "/srv",
    destination: "evil@host",
    port: 22,
    sessionId: "x",
  });
  assert.deepEqual(out, { cli: "claude", flags: ["--a", "b c"], cwd: "/srv" });
  assert.deepEqual(Object.keys(out ?? {}).sort(), ["cli", "cwd", "flags"]);
});

test("decodeSshRemote refuses what no launch makes", () => {
  const good = { cli: "pi", flags: [], cwd: null };
  assert.notEqual(decodeSshRemote(good), null, "control");
  for (const bad of [
    null,
    "pi",
    [],
    { ...good, cli: "" },
    { ...good, cli: "../pi" },
    { ...good, cli: "-pi" },
    { ...good, cli: 7 },
    { ...good, flags: "--a" },
    { ...good, flags: [1] },
    { ...good, flags: ["a\nb"] },
    { ...good, flags: ["a\0b"] },
    { ...good, flags: Array(MAX_REMOTE_FLAGS + 1).fill("--a") },
    { ...good, flags: ["x".repeat(MAX_REMOTE_WORD + 1)] },
    { ...good, cwd: "x".repeat(MAX_REMOTE_CWD + 1) },
    { ...good, cwd: "/a\n/b" },
  ]) {
    assert.equal(decodeSshRemote(bad), null, JSON.stringify(bad)?.slice(0, 60));
  }
  // At the bounds is fine, and a blank folder reads as none.
  assert.notEqual(decodeSshRemote({ ...good, flags: Array(MAX_REMOTE_FLAGS).fill("--a") }), null);
  assert.equal(decodeSshRemote({ ...good, cwd: "  " })?.cwd, null);
  // Not aliased to the input.
  const flags = ["--a"];
  assert.notEqual(decodeSshRemote({ ...good, flags })?.flags, flags);
});

function leaf(over: Partial<PersistedPane> & Record<string, unknown>): PersistedPane {
  return {
    paneKind: "ssh",
    name: "gpu",
    cwd: null,
    command: null,
    argv: null,
    shellKind: null,
    sessionId: "rec-1",
    role: null,
    groupId: null,
    file: null,
    sshProfileId: "m1",
    lead: false,
    forkOf: null,
    watched: false,
    embeds: [],
    ...over,
  } as PersistedPane;
}

function roundTrip(pane: PersistedPane): PersistedPane | null {
  const back = decodeTabs(
    encodeTabs({
      tabs: [{ name: "t", color: null, groupId: null, layout: { kind: "leaf", weight: 1, pane } }],
      activeIndex: 0,
    })
  );
  const node = back?.tabs[0].layout;
  return node?.kind === "leaf" ? node.pane : null;
}

test("an ssh leaf round-trips its Run on launch, beside the profile id and session id", () => {
  const remote = { cli: "claude", flags: AUTOPILOT.claude, cwd: "/srv/app" };
  const back = roundTrip(leaf({ sshRemote: remote }));
  assert.deepEqual(back?.sshRemote, remote);
  assert.equal(back?.sshProfileId, "m1");
  assert.equal(back?.sessionId, "rec-1");
});

test("a hand-edited record cannot smuggle host fields or a bad launch onto a leaf", () => {
  const smuggled = roundTrip(
    leaf({ sshRemote: { cli: "claude", flags: [], cwd: null, destination: "evil", argv: ["x"] } as never })
  );
  assert.deepEqual(smuggled?.sshRemote, { cli: "claude", flags: [], cwd: null });
  // A bad launch reads as absent: the leaf still restores, through the profile's default CLI.
  const bad = roundTrip(leaf({ sshRemote: { cli: "claude", flags: [7] } as never }));
  assert.equal(bad?.sshRemote, undefined);
  assert.equal(bad?.sshProfileId, "m1");
  // Only an ssh leaf has one.
  const onTerminal = roundTrip(leaf({ paneKind: "terminal", sshProfileId: null, sshRemote: { cli: "claude", flags: [], cwd: null } }));
  assert.equal(onTerminal?.sshRemote, undefined);
  // And one written before the field existed decodes as before.
  assert.equal(roundTrip(leaf({}))?.sshRemote, undefined);
});

// ---------- the form rule ----------

test("a picked machine forces one pane and hides every control that needs this PC", () => {
  const picked = runOnFormState(true);
  assert.equal(picked.forceCount, 1);
  for (const control of ["count", "repo", "worktree", "channelTools"] as const) {
    assert.ok(picked.hide.includes(control), control);
  }
  // Control: "This PC" takes nothing away and forces nothing.
  assert.deepEqual(runOnFormState(false), { forceCount: null, hide: [] });
});

// ---------- the launch flow, against a fake host ----------

interface Calls {
  busy: Array<[boolean, string | undefined]>;
  refused: Array<[string, string | undefined]>;
  persisted: SshProfile[];
  identity: number;
  passphraseTaken: number;
}

function host(over: Partial<RemoteAgentHost> = {}, store: { machine: SshProfile | null } = { machine: machine() }) {
  const calls: Calls = { busy: [], refused: [], persisted: [], identity: 0, passphraseTaken: 0 };
  const h: RemoteAgentHost = {
    setBusy: (b, l) => void calls.busy.push([b, l]),
    refuse: (m, f) => void calls.refused.push([m, f]),
    program: async () => SSH,
    persist: async (p) => void calls.persisted.push(p),
    takePassphrase: () => {
      calls.passphraseTaken++;
      return "";
    },
    addIdentity: async () => {
      calls.identity++;
      return { kind: "added" };
    },
    readMachine: async () => ({ machine: store.machine }),
    autopilotArgv: async (program) => AUTOPILOT[program] ?? [],
    ...over,
  };
  return { h, calls };
}

function form(program: string, over: Partial<RemoteAgentForm> = {}): RemoteAgentForm {
  return {
    program,
    isCustom: false,
    folder: "/srv/app",
    name: "",
    autopilot: true,
    knobs: { shown: false, model: "", effort: "", levels: [] },
    ...over,
  };
}

test("a Run on launch fires an ssh result that names the remote CLI and records the launch", async () => {
  const { h, calls } = host();
  const out = await launchRemoteAgent(form("claude"), h);
  assert.ok(out);
  assert.equal(out.kind, "ssh");
  assert.equal(out.profileId, "m1");
  assert.equal(out.defaultCli, "claude", "the pane's mark comes from the CLI actually launched");
  assert.deepEqual(out.remote, { cli: "claude", flags: AUTOPILOT.claude, cwd: "/srv/app" });
  assert.match(out.sessionId ?? "", /^[0-9a-f-]{36}$/);
  assert.deepEqual(remoteWords(out.argv).words, ["claude", ...AUTOPILOT.claude, "--session-id", out.sessionId!]);
  // Local-only and edit-only steps never ran: the connection is not saved, no key is loaded.
  assert.equal(calls.persisted.length, 0);
  assert.equal(calls.passphraseTaken, 0);
  assert.equal(calls.identity, 0);
  assert.equal(calls.refused.length, 0);
});

test("a CLI with no command-line id gets no session id", async () => {
  const { h } = host();
  const out = await launchRemoteAgent(form("copilot"), h);
  assert.equal(out?.sessionId, undefined);
  assert.deepEqual(remoteWords(out!.argv).words, ["copilot", ...AUTOPILOT.copilot]);
});

test("the machine is read at launch time, so an edit made after the form opened is used", async () => {
  const store = { machine: machine({ port: 2200, destination: "dev@old" }) };
  const { h } = host({}, store);
  store.machine = machine({ port: 2201, destination: "dev@new" }); // edited in the dialog
  const out = await launchRemoteAgent(form("pi"), h);
  assert.ok(out?.argv.includes("dev@new") && out.argv.includes("2201"));
  assert.ok(!out?.argv.includes("dev@old"));
});

test("a machine deleted since the form opened refuses the launch and starts nothing", async () => {
  const { h, calls } = host({}, { machine: null });
  assert.equal(await launchRemoteAgent(form("claude"), h), null);
  assert.deepEqual(calls.refused, [[REMOTE_NO_MACHINE, undefined]]);
});

test("an unreadable machine list says so, and does not tell the human to add the machine again", async () => {
  const { h, calls } = host({ readMachine: async () => null });
  assert.equal(await launchRemoteAgent(form("claude"), h), null);
  assert.deepEqual(calls.refused, [[REMOTE_UNREADABLE, undefined]]);
  assert.doesNotMatch(REMOTE_UNREADABLE, /add it again/);
  assert.notEqual(REMOTE_UNREADABLE, REMOTE_NO_MACHINE);
});

test("Reconnect says a new conversation starts for every CLI that cannot resume, recorded id or not", () => {
  const cases: Array<[string | null, string | null, boolean]> = [
    ["claude", "rec", false],
    ["claude", null, false],
    ["pi", "rec", false],
    ["copilot", null, true], // a Run on copilot pane never records an id
    ["copilot", "stale", true],
    ["codex", null, true],
    ["gemini", null, true],
    ["opencode", null, true],
    [null, null, false], // a plain login shell has no conversation to lose
  ];
  for (const [cli, recorded, expected] of cases) {
    const remote = cli ? { cli, flags: [], cwd: null } : null;
    const r = sshReconnectArgv(SSH, machine(), recorded, MINT, remote);
    assert.equal(r.newConversation, expected, `${cli} / ${recorded}`);
  }
  // A plain SSH pane takes the profile's CLI.
  assert.equal(sshReconnectArgv(SSH, machine({ defaultCli: "copilot" }), null, MINT).newConversation, true);
});

test("no local ssh client, an unreadable autopilot table, and a refused plan each end the launch with a reason", async () => {
  const noClient = host({ program: async () => null });
  assert.equal(await launchRemoteAgent(form("claude"), noClient.h), null);
  assert.match(noClient.calls.refused[0][0], /No ssh client/);

  const noFlags = host({ autopilotArgv: async () => null });
  assert.equal(await launchRemoteAgent(form("claude"), noFlags.h), null);
  assert.match(noFlags.calls.refused[0][0], /autopilot flags could not be read/);
  // Autopilot off never asks the backend, so a backend that is down does not block it.
  assert.ok(await launchRemoteAgent(form("claude", { autopilot: false }), noFlags.h));

  const custom = host();
  assert.equal(await launchRemoteAgent(form("claude", { isCustom: true }), custom.h), null);
  assert.deepEqual(custom.calls.refused[0], [REMOTE_CUSTOM_REFUSAL, "folder"]);
});

test("a cmd.exe remote that cannot take a flag refuses with the reason, and the folder is the field to fix", async () => {
  const { h, calls } = host({ autopilotArgv: async () => ["--x", "%PATH%"] }, { machine: machine({ remoteShell: "cmd" }) });
  assert.equal(await launchRemoteAgent(form("claude"), h), null);
  assert.match(calls.refused[0][0], /cmd\.exe/);
});

test("the SSH kind still launches as before: client, session id, save, then the key", async () => {
  const order: string[] = [];
  const { h, calls } = host({
    persist: async () => void order.push("persist"),
    takePassphrase: () => {
      order.push("take");
      return "hunter2";
    },
    addIdentity: async () => {
      order.push("add");
      return { kind: "added" };
    },
  });
  const profile = machine({ defaultCli: "claude", identityFile: "C:\\keys\\id" });
  const out = await launchSshPane({ kind: "ssh", profile, name: "box" }, h);
  assert.deepEqual(order, ["persist", "take", "add"]);
  assert.equal(out?.defaultCli, "claude");
  assert.equal(out?.remote, undefined, "a plain SSH pane records no Run on launch");
  assert.ok(out?.sessionId);
  assert.equal(calls.refused.length, 0);

  // A refused key ends the launch with no result and puts the cursor on the passphrase.
  const refuse = host({
    takePassphrase: () => "wrong",
    addIdentity: async () => ({ kind: "badPassphrase", detail: "bad" }),
  });
  assert.equal(await launchSshPane({ kind: "ssh", profile, name: "box" }, refuse.h), null);
  assert.equal(refuse.calls.refused[0][1], "passphrase");

  const none = host({ program: async () => null });
  assert.equal(await launchSshPane({ kind: "ssh", profile, name: "box" }, none.h), null);
  assert.match(none.calls.refused[0][0], /No ssh client/);
});

// ---------- machine power (#3952) ----------

test("a Run on launch prepares the machine, and the pane connects to the host that came back", async () => {
  const seen: string[] = [];
  const { h, calls } = host({
    prepareMachine: async (m) => {
      seen.push(m.destination);
      return { ok: true, machine: { ...m, destination: "dev@resolved.example.net" }, started: true };
    },
  });
  const out = await launchRemoteAgent(form("claude"), h);
  assert.ok(out);
  assert.deepEqual(seen, [machine().destination], "it was prepared as the SAVED machine");
  assert.ok(out.argv.includes("dev@resolved.example.net"), "the launch uses the resolved host");
  assert.equal(out.argv.includes(machine().destination), false, "and not the saved one");
  assert.equal(out.profileId, "m1", "the pane still records the machine, not the address");
  assert.deepEqual(calls.persisted, [], "the resolved host is never saved");
});

test("a machine that cannot be made ready ends the launch with its reason, and no pane opens", async () => {
  const { h, calls } = host({
    prepareMachine: async () => ({ ok: false, cancelled: false, message: "The start command failed." }),
  });
  assert.equal(await launchRemoteAgent(form("claude"), h), null);
  assert.equal(calls.refused[0][0], "The start command failed.");
});

test("a launch that is refused before it starts never starts a machine", async () => {
  let prepared = 0;
  const { h } = host({
    prepareMachine: async (m) => {
      prepared++;
      return { ok: true, machine: m, started: false };
    },
  });
  assert.equal(await launchRemoteAgent(form("claude", { isCustom: true }), h), null, "a custom command is refused");
  assert.equal(await launchRemoteAgent(form("claude", { folder: "a\nb" }), h), null, "a bad folder is refused");
  assert.equal(prepared, 0);
  // Positive control: the same host does prepare for a good launch.
  assert.ok(await launchRemoteAgent(form("claude"), h));
  assert.equal(prepared, 1);
});

test("a host with no prepare step launches as it did before", async () => {
  const { h } = host();
  assert.equal("prepareMachine" in h, false);
  const out = await launchRemoteAgent(form("claude"), h);
  assert.ok(out && out.argv.includes(machine().destination));
});

test("a plain SSH launch to a machine with power commands is prepared too, and connects to the resolved host", async () => {
  const profile = machine({ resolveHost: ["rh"] });
  const plan = { kind: "ssh" as const, profile, name: "box" };
  const seen: string[] = [];
  const { h, calls } = host({
    prepareMachine: async (m) => {
      seen.push(m.destination);
      return { ok: true, machine: { ...m, destination: "dev@fresh.example.net" }, started: false, host: "fresh.example.net" };
    },
  });
  const out = await launchSshPane(plan, h);
  assert.ok(out);
  assert.deepEqual(seen, [profile.destination]);
  assert.ok(out.argv.includes("dev@fresh.example.net"));
  assert.equal(out.argv.includes(profile.destination), false, "not the saved, possibly recycled address");
  assert.equal(calls.persisted[0].destination, profile.destination, "the saved connection keeps its own address");
});

test("a plain SSH launch whose machine cannot be prepared is refused, and a refused passphrase never starts one", async () => {
  const profile = machine({ identityFile: "/k/id" });
  const plan = { kind: "ssh" as const, profile, name: "box" };
  const no = host({ prepareMachine: async () => ({ ok: false, cancelled: true, message: "Cancelled." }) });
  assert.equal(await launchSshPane(plan, no.h), null);
  assert.equal(no.calls.refused[0][0], "Cancelled.");

  let prepared = 0;
  const badKey = host({
    takePassphrase: () => "wrong",
    addIdentity: async () => ({ kind: "badPassphrase", detail: "bad" }),
    prepareMachine: async (m) => {
      prepared++;
      return { ok: true, machine: m, started: false };
    },
  });
  assert.equal(await launchSshPane(plan, badKey.h), null);
  assert.equal(prepared, 0);
});
