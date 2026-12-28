// The kept remote session (#3980): the keep id, the rule that decides a kept launch, the
// constant launch script and what its report and exit code mean.
//
// Three instruments, cheapest first:
//
//  - pure assertions over `src/tmuxkeep.ts`;
//  - the WHOLE remote command a pane would send, run under a real local `sh` the way sshd runs
//    it, with a stub `tmux` and a stub CLI on PATH (two small scripts this file writes). The
//    stub tmux logs its arguments and answers `-V`, `has-session` and `list-sessions` from
//    files; the stub CLI records its arguments and its folder. Gated like `SH_AVAILABLE` in
//    test/sshcommand.test.ts;
//  - the real tmux, on a scratch socket folder (`TMUX_TMPDIR`), killed in `after`. Gated on
//    tmux being found, and the gate is honest: on a Linux CI runner tmux MUST be found.
//
// No test starts a real agent CLI, a real ssh, or contacts a host.
import { after, test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import {
  KEEP_ARGV0,
  KEEP_ID_PATTERN,
  KEEP_OPTIONS,
  KEEP_REPORT_OSC,
  KEEP_SCRIPT,
  KEEP_SESSIONS_DEFAULT,
  KEEP_SWEEP_DAYS,
  RUN_WRAPPER,
  classifyKeptExit,
  decodeKeepId,
  endReached,
  keepFor,
  keepOptionWords,
  keepScriptArgs,
  keepSessionsOn,
  keptSessionsPhrase,
  mintKeepId,
  parseKeepReport,
  plainKeepNotice,
  type KeepReport,
} from "../src/tmuxkeep.ts";
import { buildSshArgv } from "../src/sshcommand.ts";

const ID = "orx-0123456789abcdef";

// ---------- the id ----------

test("a minted id matches the pattern, and two mints differ", () => {
  const a = mintKeepId();
  const b = mintKeepId();
  assert.match(a, /^orx-[0-9a-f]{16}$/);
  assert.match(b, KEEP_ID_PATTERN);
  assert.notEqual(a, b);
  // Upper-case and dashed UUID text still makes a lower-case id.
  assert.equal(mintKeepId(() => "ABCDEF01-2345-4678-9ABC-DEF012345678"), "orx-abcdef0123454678");
});

test("a UUID source with too few hex digits is refused, not padded", () => {
  assert.throws(() => mintKeepId(() => "abc"), /too few hex digits/);
});

test("decodeKeepId keeps an id and refuses every near miss", () => {
  assert.equal(decodeKeepId(ID), ID, "the control: a real id survives");
  for (const bad of [
    "orz-0123456789abcdef", // wrong prefix
    "ORX-0123456789abcdef",
    "orx-0123456789ABCDEF", // an upper-case letter
    "orx-0123456789abcde.", // a dot
    "orx-0123456789abcde:", // a colon
    "orx-0123456789abc def", // a space
    "orx-0123456789abcdef0", // a 17th digit
    "orx-0123456789abcde", // a 15th
    "",
  ]) {
    assert.equal(decodeKeepId(bad), null, `${JSON.stringify(bad)} must read as absent`);
  }
  for (const v of [null, undefined, 42, {}, ["orx-0123456789abcdef"]]) assert.equal(decodeKeepId(v), null);
});

// ---------- the switch and keepFor ----------

test("the default is ONE constant and it is on", () => {
  assert.equal(KEEP_SESSIONS_DEFAULT, true);
  assert.equal(keepSessionsOn({}), KEEP_SESSIONS_DEFAULT, "absent reads the default");
  assert.equal(keepSessionsOn({ keepSessions: false }), false);
  assert.equal(keepSessionsOn({ keepSessions: true }), true);
});

test("keepFor: every crossing of shell x command x switch x recorded id", () => {
  const shells = ["posix", "cmd"] as const;
  const switches = [true, false, undefined] as const;
  let yes = 0;
  let no = 0;
  for (const remoteShell of shells) {
    for (const hasCommand of [true, false]) {
      for (const keepSessions of switches) {
        for (const recorded of [ID, null]) {
          const got = keepFor({ remoteShell, ...(keepSessions === undefined ? {} : { keepSessions }) }, hasCommand, recorded);
          let want: boolean;
          if (remoteShell === "cmd" || !hasCommand) want = false; // cmd never; no command never
          else if (recorded !== null) want = true; // a recorded id wins, whatever the switch says
          else want = keepSessions ?? KEEP_SESSIONS_DEFAULT; // absent reads the default
          assert.equal(got, want, `${remoteShell} cmd=${hasCommand} switch=${keepSessions} recorded=${recorded}`);
          if (got) yes++;
          else no++;
        }
      }
    }
  }
  // Neither "always" nor "never" can pass: both answers occur.
  assert.ok(yes > 0 && no > 0, `both answers must occur (${yes} yes, ${no} no)`);
  assert.equal(keepFor({ remoteShell: "posix", keepSessions: false }, true, ID), true, "recorded wins over off");
  assert.equal(keepFor({ remoteShell: "posix", keepSessions: false }, true, null), false, "the control: off with no id");
});

// ---------- the script text ----------

test("the script is one line, has no single quote, no backslash before a quote or at the end, no doubled backslash, and is short", () => {
  assert.ok(!/[\r\n\0]/.test(KEEP_SCRIPT), "one line");
  assert.ok(!KEEP_SCRIPT.includes("'"), "a single quote would end the quoted word");
  assert.ok(!/\\"/.test(KEEP_SCRIPT), "a backslash before a double quote is the CommandLineToArgvW hazard");
  assert.ok(!KEEP_SCRIPT.endsWith("\\"), "no trailing backslash");
  assert.ok(!KEEP_SCRIPT.includes("\\\\"), "fish reads a doubled backslash inside single quotes as one");
  assert.ok(KEEP_SCRIPT.length < 6000, `under 6,000 characters (${KEEP_SCRIPT.length})`);
  // The wrapper rides the same path, so it obeys the same rules.
  for (const rule of [/'/, /\\"/, /\\\\/, /[\r\n]/]) assert.ok(!rule.test(RUN_WRAPPER), `wrapper breaks ${rule}`);
});

test("every tmux call goes to our own server with no config file", () => {
  // A tmux call is `tmux` and a space, then a flag or a command word. The report states
  // (`tmux-new`) and the version patterns (`"tmux "[0-2]`) are neither.
  const flagged = [...KEEP_SCRIPT.matchAll(/\btmux (-\S+)( orrerix -f \/dev\/null -u)?/g)];
  assert.ok(flagged.length >= 2, "the control: the scan sees the tmux calls");
  for (const m of flagged) {
    if (m[1] === "-V") continue; // the version read talks to no server
    assert.ok(m[1] === "-L" && m[2] !== undefined, `a tmux call off our server: ${m[0]}`);
  }
  assert.equal(flagged.filter((m) => m[1] === "-L").length, 1, "one place builds the call: the tm() function");
  assert.ok(!/\btmux [a-z]/.test(KEEP_SCRIPT), "no bare `tmux <command>` anywhere");
  // And every server command goes through that function.
  for (const cmd of ["has-session", "list-sessions", "kill-session", "capture-pane", "attach-session", "new-session"]) {
    const uses = KEEP_SCRIPT.split(cmd).length - 1;
    const viaTm = KEEP_SCRIPT.split(new RegExp(`\\btm ${cmd}`)).length - 1;
    assert.ok(uses > 0, `the control: ${cmd} is used`);
    if (cmd === "new-session") assert.equal(uses, 2, "new-session: one with options, one without");
    else assert.equal(viaTm, uses, `${cmd} must go through tm()`);
  }
});

test("the option list: appends with -a, newer options with -q, and only default-terminal reads a variable", () => {
  const overrides = KEEP_OPTIONS.filter((o) => o.name === "terminal-overrides" || o.name === "terminal-features");
  assert.ok(overrides.length >= 2);
  for (const o of overrides) assert.equal(o.append, true, `${o.name} must append, or tmux's default OSC 52 entry is lost (Ms in terminal-overrides on 3.0 and 3.1, the clipboard feature in terminal-features on 3.2 and later)`);
  for (const name of ["extended-keys", "terminal-features", "allow-passthrough"]) {
    assert.equal(KEEP_OPTIONS.find((o) => o.name === name)?.quiet, true, `${name} is newer than 3.0`);
  }
  for (const o of KEEP_OPTIONS) {
    if (o.name === "default-terminal") assert.equal(o.value, "$dt");
    else assert.ok(!/[$"\\`]/.test(o.value), `${o.name} must be a literal`);
  }
  // `window-size latest` arrived in tmux 3.1, above the 3.0 floor, and a value 3.0 refuses
  // would end the whole chain before the session exists.
  assert.ok(!KEEP_OPTIONS.some((o) => o.name === "window-size"));
  const words = keepOptionWords();
  assert.match(words, /set -g "status" "off" ";"/);
  assert.match(words, /set -gqa "terminal-features" ",xterm\*:extkeys" ";"/);
  assert.match(KEEP_SCRIPT, /new-session -s "\$id" sh -c "\$w" orrerix-run "\$@"/);
  // No folder reaches tmux as -c: tmux expands that value as a format, and #(...) runs a command.
  assert.ok(!/ -c "\$PWD"/.test(KEEP_SCRIPT) && !/new-session -s "\$id" -c/.test(KEEP_SCRIPT));
  // The wrapper rides through tmux's argument split too, so it must not end in a semicolon.
  assert.ok(!RUN_WRAPPER.trimEnd().endsWith(";"));
});

test("keepScriptArgs puts the wrapper, id, folder, mode and sweep days before the CLI words", () => {
  assert.deepEqual(keepScriptArgs({ id: ID, attachOnly: false }, "/srv/app", ["claude", "--resume", "x"]), [
    RUN_WRAPPER,
    ID,
    "/srv/app",
    "create",
    String(KEEP_SWEEP_DAYS),
    "claude",
    "--resume",
    "x",
  ]);
  assert.equal(keepScriptArgs({ id: ID, attachOnly: true }, undefined, ["c"])[3], "attach");
  assert.equal(keepScriptArgs({ id: ID, attachOnly: true }, undefined, ["c"])[2], "");
  assert.throws(() => keepScriptArgs({ id: "orx-bad", attachOnly: false }, undefined, ["c"]), /not a keep id/);
  assert.throws(() => keepScriptArgs({ id: ID, attachOnly: false }, undefined, []), /needs a remote command/);
});

// ---------- the report ----------

test("parseKeepReport: the five states pass; another word, prefix or extra field fails", () => {
  for (const s of ["tmux-new", "tmux-attached", "plain-missing", "plain-old", "gone"] as KeepReport[]) {
    assert.equal(parseKeepReport(`orrerix-keep;${s}`), s);
  }
  for (const bad of ["orrerix-keep;tmux", "orrerix-keep;", "other;tmux-new", "tmux-new", "orrerix-keep;tmux-new;x", "orrerix-keep;gone ", ""]) {
    assert.equal(parseKeepReport(bad), null, JSON.stringify(bad));
  }
});

test("classifyKeptExit follows the table, row by row", () => {
  const k = (code: number | null, report: KeepReport | null = "tmux-new", expected = false, keepId: string | null = ID) =>
    classifyKeptExit({ keepId, code, expected, report });
  assert.equal(k(0), "ended");
  assert.equal(k(75), "detached");
  assert.equal(k(76, "gone"), "gone");
  assert.equal(k(75, null), "detached", "75 is read on the keep id alone");
  assert.equal(k(255, "tmux-new"), "dropped");
  assert.equal(k(255, "tmux-attached"), "dropped");
  assert.equal(k(255, null), "other", "no report: no attempts");
  assert.equal(k(255, "plain-missing"), "other");
  assert.equal(k(1), "other");
  assert.equal(k(null), "other");
  assert.equal(k(255, "tmux-new", true), "other", "a loomux-initiated kill is not a drop");
  assert.equal(k(255, "tmux-new", false, null), "other", "no keep id: today's behaviour");
});

test("the human-facing texts are one paragraph", () => {
  const texts = [plainKeepNotice("box", "plain-missing"), plainKeepNotice("box", "plain-old"), keptSessionsPhrase(2)];
  for (const t of texts) assert.ok(!t.includes("\n") && !t.includes("          "), t);
  assert.equal(keptSessionsPhrase(0), "");
  assert.match(keptSessionsPhrase(1), /^1 agent session may/);
});

// ---------- the script under a real sh, with stubs ----------

function shAvailable(): boolean {
  const probe = spawnSync("sh", ["-c", "exit 0"], { encoding: "utf8" });
  return probe.error === undefined && probe.status === 0;
}
const SH_AVAILABLE = shAvailable();
if (!SH_AVAILABLE) test("kept-launch script under sh — SKIPPED (no sh on PATH here)", { skip: true }, () => {});

const SCRATCH: string[] = [];
after(() => {
  for (const d of SCRATCH) rmSync(d, { recursive: true, force: true });
});

const STUB_TMUX = `#!/bin/sh
d="$STUB_DIR"
if [ "$1" = "-V" ]; then
  if [ -f "$d/version" ]; then cat "$d/version"; exit 0; fi
  exit 1
fi
for a in "$@"; do printf '[%s]' "$a"; done >> "$d/tmux.log"; echo >> "$d/tmux.log"
while [ $# -gt 0 ]; do case $1 in -L|-f) shift 2;; -u) shift;; *) break;; esac; done
cmd=$1; shift
case $cmd in
  has-session) [ -f "$d/alive" ] && exit 0; exit 1;;
  list-sessions) if [ -f "$d/sessions" ]; then cat "$d/sessions"; exit 0; fi; exit 1;;
  kill-session) echo "kill $2" >> "$d/kills"; exit 0;;
  capture-pane) echo "HISTORY-LINE"; exit 0;;
  display-message) if [ -f "$d/hsize" ]; then cat "$d/hsize"; else echo 5; fi; exit 0;;
  attach-session) echo attach >> "$d/attaches"; [ -f "$d/attach-ends" ] && rm -f "$d/alive"; exit 0;;
esac
if [ "$cmd" != new-session ]; then
  while [ $# -gt 0 ] && [ "$1" != new-session ]; do shift; done
  shift
fi
id=""
while [ $# -gt 0 ]; do case $1 in -s) id=$2; shift 2;; -c) shift 2;; *) break;; esac; done
echo "new $id" >> "$d/news"
# tmux's own argument rule (cmd-parse.y): a word ending in ";" splits the command list,
# and a word ending in "\\;" loses the backslash. Emulated so the stub sees what tmux sees.
n=$#
while [ "$n" -gt 0 ]; do
  a=$1; shift
  case $a in *'\\;') a="\${a%??};";; *';') echo "split at [$a]" >> "$d/split";; esac
  set -- "$@" "$a"; n=$((n - 1))
done
"$@"
[ -f "$d/alive-after-new" ] && touch "$d/alive"
exit 0
`;

const STUB_CLI = `#!/bin/sh
d="$STUB_DIR"
pwd > "$d/cli.pwd"
for a in "$@"; do printf '%s\\n' "$a"; done > "$d/cli.args"
exit 0
`;

interface Stub {
  dir: string;
  work: string;
  file(name: string): string;
  read(name: string): string;
  has(name: string): boolean;
  set(name: string, text?: string): void;
}

function makeStub(): Stub {
  const root = mkdtempSync(path.join(os.tmpdir(), "orrerix-keep-"));
  SCRATCH.push(root);
  const dir = path.join(root, "bin");
  const work = path.join(root, "work");
  mkdirSync(dir);
  mkdirSync(work);
  writeFileSync(path.join(dir, "tmux"), STUB_TMUX);
  writeFileSync(path.join(dir, "fakecli"), STUB_CLI);
  chmodSync(path.join(dir, "tmux"), 0o755);
  chmodSync(path.join(dir, "fakecli"), 0o755);
  const file = (name: string): string => path.join(dir, name);
  return {
    dir,
    work,
    file,
    read: (name) => (existsSync(file(name)) ? readFileSync(file(name), "utf8") : ""),
    has: (name) => existsSync(file(name)),
    set: (name, text = "") => writeFileSync(file(name), text),
  };
}

/** The remote command string a kept pane sends, built by the real builder. */
function keptCommand(words: string[], opts: { cwd?: string; attachOnly?: boolean } = {}): string {
  const argv = buildSshArgv("ssh", {
    destination: "h",
    remoteShell: "posix",
    remoteCwd: opts.cwd,
    remoteCommand: words,
    keep: { id: ID, attachOnly: !!opts.attachOnly },
  });
  return argv[argv.length - 1];
}

/** Run a remote command string as sshd does (`<shell> -c <string>`), with the stubs first
 *  on PATH. HOME and ENV are cleared so no startup file of the developer's runs. */
function runRemote(stub: Stub, cmd: string): { status: number | null; stdout: string } {
  const env: Record<string, string | undefined> = { ...process.env, SHELL: "/bin/sh", STUB_DIR: stub.dir.split(path.sep).join("/") };
  delete env.ENV;
  delete env.HOME;
  const pathKey = Object.keys(env).find((k) => k.toUpperCase() === "PATH") ?? "PATH";
  env[pathKey] = `${stub.dir}${path.delimiter}${env[pathKey] ?? ""}`;
  const r = spawnSync("sh", ["-c", cmd], { encoding: "utf8", env, cwd: stub.work, timeout: 20_000 });
  return { status: r.status, stdout: r.stdout ?? "" };
}

const OSC = (state: string): string => `\x1b]${KEEP_REPORT_OSC};orrerix-keep;${state}\x07`;

const HOSTILE = ["a b", "$(touch pwned)", "`touch pwned`", ";", "a;", "b\\;", "run-shell", '"', "'", "*"];

test("sh + stubs: hostile CLI words arrive exactly through tmux, and nothing is injected", { skip: !SH_AVAILABLE }, () => {
  // Both create branches: a fresh server (the options go first) and a running one.
  for (const running of [false, true]) {
    const stub = makeStub();
    stub.set("version", "tmux 3.2a\n");
    if (running) stub.set("sessions", "work 1 1 1\n");
    const r = runRemote(stub, keptCommand(["fakecli", ...HOSTILE]));
    assert.equal(r.status, 0, r.stdout);
    assert.ok(r.stdout.includes(OSC("tmux-new")), "the tmux path was taken");
    assert.equal(stub.read("tmux.log").includes("[set]"), !running, "the branch under test was the one taken");
    assert.equal(stub.read("cli.args"), HOSTILE.map((w) => `${w}\n`).join(""), `every word arrives as one argument (running=${running})`);
    assert.ok(!stub.has("split"), `no word splits tmux's command list: ${stub.read("split")}`);
    assert.ok(!existsSync(path.join(stub.work, "pwned")) && !existsSync(path.join(stub.dir, "pwned")), "no injection");
  }
});

test("sh + stubs: a hostile folder is entered as one name, and nothing is injected", { skip: !SH_AVAILABLE }, () => {
  const stub = makeStub();
  stub.set("version", "tmux 3.0\n");
  const name = "a b'c$(touch pwned);d";
  const folder = path.join(stub.work, name);
  mkdirSync(folder);
  const r = runRemote(stub, keptCommand(["fakecli", "x"], { cwd: folder.split(path.sep).join("/") }));
  assert.equal(r.status, 0, r.stdout);
  assert.equal(path.posix.basename(stub.read("cli.pwd").trim()), name, "the CLI ran inside the hostile folder");
  assert.ok(!existsSync(path.join(stub.work, "pwned")) && !existsSync(path.join(folder, "pwned")), "no injection");
});

test("sh + stubs: no usable tmux runs the CLI directly in the folder and reports plain-missing", { skip: !SH_AVAILABLE }, () => {
  const stub = makeStub(); // no version file: `tmux -V` fails, as a missing tmux does
  const folder = path.join(stub.work, "proj");
  mkdirSync(folder);
  const r = runRemote(stub, keptCommand(["fakecli", "--flag"], { cwd: folder.split(path.sep).join("/") }));
  assert.equal(r.status, 0);
  assert.ok(r.stdout.includes(OSC("plain-missing")), r.stdout);
  assert.equal(stub.read("cli.args"), "--flag\n");
  assert.equal(path.posix.basename(stub.read("cli.pwd").trim()), "proj");
  assert.ok(!stub.has("news"), "no session was created");
});

test("sh + stubs: version detection — 2.7 is plain-old; 3.0, 3.2a, next-3.4 and master take tmux", { skip: !SH_AVAILABLE }, () => {
  const old = makeStub();
  old.set("version", "tmux 2.7\n");
  const r = runRemote(old, keptCommand(["fakecli"]));
  assert.ok(r.stdout.includes(OSC("plain-old")), r.stdout);
  assert.ok(!old.has("news"));
  assert.equal(old.read("cli.args"), "", "the CLI ran with no words");
  assert.ok(old.has("cli.pwd"), "the control: the CLI ran directly");
  for (const v of ["tmux 3.0", "tmux 3.2a", "tmux next-3.4", "tmux master"]) {
    const stub = makeStub();
    stub.set("version", `${v}\n`);
    const out = runRemote(stub, keptCommand(["fakecli"]));
    assert.ok(out.stdout.includes(OSC("tmux-new")), `${v}: ${out.stdout}`);
    assert.equal(stub.read("news"), `new ${ID}\n`, v);
  }
});

test("sh + stubs: attach-only with no session reports gone, exits 76 and starts nothing", { skip: !SH_AVAILABLE }, () => {
  const stub = makeStub();
  stub.set("version", "tmux 3.4\n");
  const r = runRemote(stub, keptCommand(["fakecli"], { attachOnly: true }));
  assert.equal(r.status, 76);
  assert.ok(r.stdout.includes(OSC("gone")));
  assert.ok(!stub.has("news"), "no new-session");
  assert.ok(!stub.read("tmux.log").includes("[new-session]"));
  assert.ok(!stub.has("cli.pwd"), "the CLI did not run");
  // The positive control: the same launch in mode create does call new-session.
  const ctl = makeStub();
  ctl.set("version", "tmux 3.4\n");
  runRemote(ctl, keptCommand(["fakecli"]));
  assert.equal(ctl.read("news"), `new ${ID}\n`);
  assert.ok(ctl.read("tmux.log").includes("[new-session]"));
});

test("sh + stubs: attach-only never starts the CLI on a machine without tmux either", { skip: !SH_AVAILABLE }, () => {
  const stub = makeStub();
  const r = runRemote(stub, keptCommand(["fakecli"], { attachOnly: true }));
  assert.equal(r.status, 76);
  // The report says why: no tmux, not a session that ended. The pane then drops its keep id.
  assert.ok(r.stdout.includes(OSC("plain-missing")), r.stdout);
  assert.ok(!r.stdout.includes(OSC("gone")));
  assert.ok(!stub.has("cli.pwd"));
});

test("sh + stubs: the options go first only when our server has no session", { skip: !SH_AVAILABLE }, () => {
  const fresh = makeStub();
  fresh.set("version", "tmux 3.4\n");
  runRemote(fresh, keptCommand(["fakecli"]));
  const freshLog = fresh.read("tmux.log");
  assert.match(freshLog, /\[set\]\[-g\]\[status\]\[off\]\[;\].*\[new-session\]/, "options then the session, one invocation");
  assert.match(freshLog, /\[set\]\[-gqa\]\[terminal-features\]\[,xterm\*:extkeys\]/);
  assert.match(freshLog, /\[default-terminal\]\[(tmux|screen)-256color\]/, "the variable was expanded");
  const running = makeStub();
  running.set("version", "tmux 3.4\n");
  running.set("sessions", "work 1 1 1\n");
  runRemote(running, keptCommand(["fakecli"]));
  assert.ok(!running.read("tmux.log").includes("[set]"), "a running server keeps its options; the list is not grown");
  assert.equal(running.read("news"), `new ${ID}\n`);
});

test("sh + stubs: an existing session is attached; still there afterwards is 75, gone is 0", { skip: !SH_AVAILABLE }, () => {
  const alive = makeStub();
  alive.set("version", "tmux 3.4\n");
  alive.set("alive");
  const r = runRemote(alive, keptCommand(["fakecli"], { attachOnly: true }));
  assert.equal(r.status, 75);
  assert.ok(r.stdout.includes(OSC("tmux-attached")));
  assert.ok(r.stdout.includes("HISTORY-LINE"), "the session history is replayed first");
  assert.ok(r.stdout.indexOf("\x1b[3J") >= 0 && r.stdout.indexOf("\x1b[3J") < r.stdout.indexOf("HISTORY-LINE"), "the screen and scrollback are cleared just before the replay");
  assert.ok(alive.has("attaches") && !alive.has("news") && !alive.has("cli.pwd"), "attached, nothing created");
  assert.match(alive.read("tmux.log"), /\[attach-session\]\[-d\]\[-t\]\[=orx-0123456789abcdef\]/);
  const ends = makeStub();
  ends.set("version", "tmux 3.4\n");
  ends.set("alive");
  ends.set("attach-ends");
  assert.equal(runRemote(ends, keptCommand(["fakecli"])).status, 0);
  // A created session that outlives its client is 75 too.
  const created = makeStub();
  created.set("version", "tmux 3.4\n");
  created.set("alive-after-new");
  assert.equal(runRemote(created, keptCommand(["fakecli"])).status, 75);
});

test("sh + stubs: the sweep ends exactly the old, unattached session of ours", { skip: !SH_AVAILABLE }, () => {
  const stub = makeStub();
  stub.set("version", "tmux 3.4\n");
  const now = Math.floor(Date.now() / 1000);
  const old = now - (KEEP_SWEEP_DAYS + 1) * 86400;
  stub.set(
    "sessions",
    [
      `orx-aaaaaaaaaaaaaaaa 0 ${old} ${old}`, // ours, old, no client: ended
      `orx-bbbbbbbbbbbbbbbb 1 ${old} ${old}`, // ours, old, attached
      `orx-cccccccccccccccc 0 ${now - 60} ${now - 120}`, // ours, recent
      `${ID} 0 ${old} ${old}`, // this session, old
      `work 0 ${old} ${old}`, // another name, old
      `orx-dddddddddddddddd0 0 ${old} ${old}`, // a longer name
      `not a row`,
    ].join("\n") + "\n"
  );
  runRemote(stub, keptCommand(["fakecli"]));
  assert.equal(stub.read("kills"), "kill =orx-aaaaaaaaaaaaaaaa\n");
});

test("sh + stubs: a never-attached old session is swept by its creation time", { skip: !SH_AVAILABLE }, () => {
  const stub = makeStub();
  stub.set("version", "tmux 3.4\n");
  const old = Math.floor(Date.now() / 1000) - (KEEP_SWEEP_DAYS + 1) * 86400;
  stub.set("sessions", `orx-eeeeeeeeeeeeeeee 0 0 ${old}\norx-ffffffffffffffff 0  ${Math.floor(Date.now() / 1000)}\n`);
  runRemote(stub, keptCommand(["fakecli"]));
  assert.equal(stub.read("kills"), "kill =orx-eeeeeeeeeeeeeeee\n");
});

test("sh + stubs: a wrong id or mode reaching the script starts nothing (exit 64)", { skip: !SH_AVAILABLE }, () => {
  const stub = makeStub();
  stub.set("version", "tmux 3.4\n");
  const q = (t: string) => `'${t.replace(/'/g, `'\\''`)}'`;
  for (const args of [
    [RUN_WRAPPER, "orx-xyz", "", "create", "7", "fakecli"],
    [RUN_WRAPPER, ID, "", "spawn", "7", "fakecli"],
    [RUN_WRAPPER, ID, "", "create", "x", "fakecli"],
    [RUN_WRAPPER, ID, "", "create", "7"],
  ]) {
    const cmd = `exec sh -c ${q(KEEP_SCRIPT)} ${KEEP_ARGV0} ${args.map(q).join(" ")}`;
    assert.equal(runRemote(stub, cmd).status, 64, args.join(" | "));
  }
  assert.ok(!stub.has("tmux.log") && !stub.has("cli.pwd"));
});

// ---------- the real tmux ----------

function tmuxAvailable(): boolean {
  const r = spawnSync("tmux", ["-V"], { encoding: "utf8" });
  return r.error === undefined && r.status === 0;
}
const TMUX = tmuxAvailable();

test("the real-tmux gate is honest: a Linux CI runner has tmux", () => {
  if (process.env.CI && process.platform === "linux") assert.ok(TMUX, "tmux must be installed on the Linux CI leg");
  else assert.ok(true);
});

const TMUX_DIR = TMUX ? mkdtempSync(path.join(os.tmpdir(), "orrerix-tmux-")) : "";
if (TMUX) SCRATCH.push(TMUX_DIR);
const TMUX_ENV = { ...process.env, TMUX_TMPDIR: TMUX_DIR, TERM: "xterm-256color" };
delete (TMUX_ENV as Record<string, string | undefined>).TMUX;
after(() => {
  if (TMUX) spawnSync("tmux", ["-L", "orrerix", "-f", "/dev/null", "kill-server"], { env: TMUX_ENV });
});

function tm(...args: string[]): { status: number | null; stdout: string; stderr: string } {
  const r = spawnSync("tmux", ["-L", "orrerix", "-f", "/dev/null", "-u", ...args], { encoding: "utf8", env: TMUX_ENV, timeout: 15_000 });
  return { status: r.status, stdout: r.stdout ?? "", stderr: r.stderr ?? "" };
}

test("real tmux: the option list and a detached session start, and the options read back", { skip: !TMUX }, () => {
  const sh = `dt=screen-256color; tmux -L orrerix -f /dev/null -u ${keepOptionWords()} new-session -d -s ${ID} sleep 60`;
  const r = spawnSync("sh", ["-c", sh], { encoding: "utf8", env: TMUX_ENV, timeout: 15_000 });
  assert.equal(r.status, 0, r.stderr);
  assert.equal(tm("show-options", "-g", "status").stdout.trim(), "status off");
  assert.equal(tm("show-options", "-g", "prefix").stdout.trim(), "prefix None");
  assert.match(tm("show-options", "-s", "terminal-overrides").stdout, /smcup@:rmcup@:indn@/);
  // The default that OSC 52 needs survived the append. Where it lives depends on the
  // version: tmux 3.0 and 3.1 carry `Ms=` in the default terminal-overrides, and 3.2 and
  // later carry the `clipboard` feature in the default terminal-features instead.
  const version = spawnSync("tmux", ["-V"], { encoding: "utf8" }).stdout;
  const m = /(\d+)\.(\d+)/.exec(version);
  const atLeast32 = !m || Number(m[1]) > 3 || (Number(m[1]) === 3 && Number(m[2]) >= 2);
  if (atLeast32) {
    const features = tm("show-options", "-s", "terminal-features").stdout;
    assert.match(features, /xterm\*:clipboard/, `the default clipboard feature survived: ${features}`);
    assert.match(features, /xterm\*:extkeys/, "and ours was appended");
  } else {
    assert.match(tm("show-options", "-s", "terminal-overrides").stdout, /Ms=/, "the default Ms entry survived");
  }
});

test("real tmux: the sweep's format prints a number in each time field", { skip: !TMUX }, () => {
  const out = tm("list-sessions", "-F", "#{session_name} #{session_attached} #{session_last_attached} #{session_created}");
  assert.equal(out.status, 0, out.stderr);
  const row = out.stdout.split("\n").find((l) => l.startsWith(`${ID} `));
  assert.ok(row, out.stdout);
  const [, attached, , created] = row!.split(" ");
  assert.match(attached, /^\d+$/);
  assert.match(created, /^\d+$/);
});

test("real tmux: capture-pane with the script's flags exits 0", { skip: !TMUX }, () => {
  const out = tm("capture-pane", "-p", "-e", "-J", "-S", "-", "-E", "-1", "-t", `=${ID}:`);
  assert.equal(out.status, 0, out.stderr);
});

test("real tmux: =<id> matches the id exactly and not a longer name that starts with it", { skip: !TMUX }, () => {
  const longer = "orx-fedcba98765432100";
  const prefix = "orx-fedcba9876543210";
  assert.equal(tm("new-session", "-d", "-s", longer, "sleep", "60").status, 0);
  assert.equal(tm("has-session", "-t", `=${ID}`).status, 0, "the id itself");
  assert.notEqual(tm("has-session", "-t", `=${prefix}`).status, 0, "= refuses the longer name");
  assert.equal(tm("has-session", "-t", prefix).status, 0, "the control: without = tmux takes the prefix");
  tm("kill-session", "-t", `=${longer}`);
});

function scriptAvailable(): boolean {
  if (process.platform !== "linux") return false;
  const r = spawnSync("script", ["--version"], { encoding: "utf8" });
  return r.error === undefined && r.status === 0;
}
const SCRIPT = TMUX && scriptAvailable();

test("real tmux under script(1): the whole kept launch runs and exits 0 when the CLI ends", { skip: !SCRIPT }, () => {
  const root = mkdtempSync(path.join(os.tmpdir(), "orrerix-keep-tty-"));
  SCRATCH.push(root);
  writeFileSync(path.join(root, "fakecli"), `#!/bin/sh\necho "$@" > "${root}/ran"\nexit 0\n`);
  chmodSync(path.join(root, "fakecli"), 0o755);
  const id = "orx-1111111111111111";
  const argv = buildSshArgv("ssh", {
    destination: "h",
    remoteShell: "posix",
    remoteCommand: ["fakecli", "hello world"],
    keep: { id, attachOnly: false },
  });
  const env = { ...TMUX_ENV, SHELL: "/bin/sh", PATH: `${root}:${process.env.PATH ?? ""}` };
  delete (env as Record<string, string | undefined>).ENV;
  writeFileSync(path.join(root, "cmd.txt"), argv[argv.length - 1]);
  const r = spawnSync("script", ["-qec", `sh -c "$(cat '${root}/cmd.txt')"`, "/dev/null"], {
    encoding: "utf8",
    env,
    timeout: 30_000,
  });
  assert.equal(readFileSync(path.join(root, "ran"), "utf8").trim(), "hello world", r.stdout);
  assert.equal(r.status, 0, r.stdout);
  assert.notEqual(tm("has-session", "-t", `=${id}`).status, 0, "the session ended with its CLI");
});

test("sh + stubs: a session with no history is attached without a replay", { skip: !SH_AVAILABLE }, () => {
  // capture-pane clamps -E -1 to visible row 0 when the history is empty, which would
  // print that row twice. With history_size 0 the script skips the replay.
  const stub = makeStub();
  stub.set("version", "tmux 3.4\n");
  stub.set("alive");
  stub.set("hsize", "0\n");
  const r = runRemote(stub, keptCommand(["fakecli"], { attachOnly: true }));
  assert.equal(r.status, 75);
  assert.ok(!r.stdout.includes("HISTORY-LINE"));
  assert.ok(!stub.read("tmux.log").includes("[capture-pane]"));
  assert.match(stub.read("tmux.log"), /\[display-message\]\[-p\]\[-t\]\[=orx-0123456789abcdef:\]\[#\{history_size\}\]/);
  assert.ok(r.stdout.includes("\x1b[3J"), "the clear still happens");
});

test("real tmux under script(1): words ending in ';', format-looking words and a #( folder reach the CLI exactly, and run nothing", { skip: !SCRIPT }, () => {
  const root = mkdtempSync(path.join(os.tmpdir(), "orrerix-keep-split-"));
  SCRATCH.push(root);
  const folder = path.join(root, "x#(touch pwned)y##z");
  mkdirSync(folder);
  writeFileSync(path.join(root, "fakecli"), `#!/bin/sh\npwd > "${root}/pwd"\nfor a in "$@"; do printf '%s\\n' "$a"; done > "${root}/args"\nexit 0\n`);
  chmodSync(path.join(root, "fakecli"), 0o755);
  const words = ["a;", "b\\;", ";", "run-shell", "touch pwned", "#(touch pwned)", "#{pane_id}", "##"];
  const argv = buildSshArgv("ssh", {
    destination: "h",
    remoteShell: "posix",
    remoteCwd: folder,
    remoteCommand: ["fakecli", ...words],
    keep: { id: "orx-2222222222222222", attachOnly: false },
  });
  writeFileSync(path.join(root, "cmd.txt"), argv[argv.length - 1]);
  const env = { ...TMUX_ENV, SHELL: "/bin/sh", HOME: root, PATH: `${root}:${process.env.PATH ?? ""}` };
  delete (env as Record<string, string | undefined>).ENV;
  const r = spawnSync("script", ["-qec", `sh -c "$(cat '${root}/cmd.txt')"`, "/dev/null"], { encoding: "utf8", env, cwd: root, timeout: 30_000 });
  assert.equal(readFileSync(path.join(root, "args"), "utf8"), words.map((w) => `${w}\n`).join(""), r.stdout);
  assert.equal(readFileSync(path.join(root, "pwd"), "utf8").trim(), folder, "the CLI ran in the folder, by its literal name");
  for (const dir of [root, folder, process.cwd()]) assert.ok(!existsSync(path.join(dir, "pwned")), `nothing ran in ${dir}`);
  assert.equal(r.status, 0, r.stdout);
});

test("endReached: ended, already gone and no tmux reach the session; everything else waits", () => {
  const id = ID;
  assert.equal(endReached({ kind: "ended", ended: [id], gone: [] }, id), true);
  assert.equal(endReached({ kind: "ended", ended: [], gone: [id] }, id), true);
  assert.equal(endReached({ kind: "noTmux" }, id), true, "a machine with no tmux has no kept session to end");
  assert.equal(endReached({ kind: "ended", ended: ["orx-1111111111111111"], gone: [] }, id), false, "another id is not this one");
  for (const r of [{ kind: "failed", detail: "x" }, { kind: "timedOut" }, { kind: "noSsh" }, { kind: "refused", detail: "x" }] as const) {
    assert.equal(endReached(r, id), false, r.kind);
  }
});
