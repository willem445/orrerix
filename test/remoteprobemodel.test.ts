// Remote reads (#3953), the pure half: reply parsing, the remote (POSIX) path, the folder
// browser's rules and the branch throttle. Pure modules only; the DOM and the backend are
// validated by hand and by `src-tauri/tests/remoteprobe.rs`. `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  Debounce,
  LatestOnly,
  ListingCache,
  MAX_DIRS,
  MAX_QUERY_CHARS,
  MAX_SUGGESTIONS,
  branchChip,
  branchProbeDue,
  folderSuggestions,
  parseBranch,
  parseLsDirs,
  openFailureIsTransient,
  parseNow,
  parseSessions,
  parseStart,
  planFolderQuery,
  posixCwdKey,
  posixOscCwd,
  remoteCwdSeed,
} from "../src/remoteprobemodel.ts";
import {
  noteRemotePaneGone,
  remoteLaunchedAt,
  reportRemoteCwd,
  seedRemoteCwd,
  setRemoteCwdListener,
  setRemotePaneGoneListener,
} from "../src/remotecwd.ts";
import { sshProbeArgs } from "../src/sshcommand.ts";

// ---------- parsing a reply ----------

test("now reads whole seconds and refuses anything else", () => {
  assert.equal(parseNow(["1700000000"]), 1700000000);
  assert.equal(parseNow(["", " 1700000000 "]), 1700000000);
  for (const bad of [[], [""], ["soon"], ["17"], ["1700000000.5"], ["-1700000000"], ["1700000000 x"]]) {
    assert.equal(parseNow(bad), null, JSON.stringify(bad));
  }
});

test("a listing keeps the resolved folder and the visible subfolder names", () => {
  const l = parseLsDirs(["P/home/dev/proj", "Dalpha", "Dwith space", "Dzeta"]);
  assert.equal(l.path, "/home/dev/proj");
  assert.deepEqual(l.dirs, ["alpha", "with space", "zeta"]);
});

test("a listing drops a name that cannot be a folder name, and a folder that is not absolute", () => {
  const l = parseLsDirs(["Prelative", "P/ok", "P/second", "D", "Da/b", "Dtab\there", "Dnew\nline", "Dgood", "Dbell\u0007", "Xnoise"]);
  assert.equal(l.path, "/ok", "the first absolute P wins; a relative one is not a folder");
  assert.deepEqual(l.dirs, ["good"]);
  // Positive control: the same shape with clean names keeps all of them.
  assert.equal(parseLsDirs(["P/ok", "Da", "Db"]).dirs.length, 2);
  assert.equal(parseLsDirs([]).path, null);
});

test("a listing is bounded", () => {
  const many = Array.from({ length: MAX_DIRS + 50 }, (_, i) => `Dd${i}`);
  assert.equal(parseLsDirs(many).dirs.length, MAX_DIRS);
});

test("a branch read names the branch, or the hash when detached, or nothing", () => {
  assert.deepEqual(parseBranch(["Bfeat/x"]), { kind: "branch", name: "feat/x" });
  assert.deepEqual(parseBranch(["Habc1234"]), { kind: "detached", hash: "abc1234" });
  assert.equal(parseBranch([]), null);
  assert.equal(parseBranch(["B"]), null);
  assert.equal(parseBranch(["Hnot a hash"]), null);
  assert.equal(parseBranch(["Bbad\u001bname"]), null);
  assert.equal(parseBranch(["B" + "x".repeat(300)]), null);
});

test("the chip shows the branch, a bracketed hash for a detached head, and hides for nothing", () => {
  assert.deepEqual(branchChip({ kind: "branch", name: "main" }).label, "main");
  assert.equal(branchChip({ kind: "detached", hash: "abc1234" }).label, "(abc1234)");
  assert.match(branchChip({ kind: "detached", hash: "abc1234" }).tip ?? "", /Detached at abc1234/);
  assert.deepEqual(branchChip(null), { label: null, tip: null });
});

test("session rows are checked field by field", () => {
  const good = "S\t11111111-aaaa-bbbb-cccc-222222222222\t1700000000\t2023-11-14T22:13:00Z\t/srv/app";
  assert.deepEqual(parseSessions([good]), [
    { id: "11111111-aaaa-bbbb-cccc-222222222222", modifiedMs: 1700000000000, startMs: Date.parse("2023-11-14T22:13:00Z"), cwd: "/srv/app" },
  ]);
  const bad = [
    "S\tnot an id\t1700000000\t2023-11-14T22:13:00Z\t/x",
    "S\t11111111-aaaa-bbbb-cccc-222222222222\tsoon\t/x",
    "S\t--flag-1234\t1700000000\t2023-11-14T22:13:00Z\t/x",
    "S\t11111111-aaaa-bbbb-cccc-222222222222\t1700000000\t2023-11-14T22:13:00Z\t/x\u001b[31m",
    "X\t11111111-aaaa-bbbb-cccc-222222222222\t1700000000\t2023-11-14T22:13:00Z\t/x",
    "S\t11111111-aaaa-bbbb-cccc-222222222222",
  ];
  assert.deepEqual(parseSessions(bad), []);
  // A row with no folder is kept with an empty one (the matcher refuses an unknown folder).
  assert.equal(parseSessions(["S\t11111111-aaaa-bbbb-cccc-222222222222\t1700000000\t\t"])[0].cwd, "");
});

test("a session's start is an ISO time with a zone, or nothing", () => {
  assert.equal(parseStart("2026-12-12T10:05:00.500Z"), Date.parse("2026-12-12T10:05:00.500Z"));
  assert.equal(parseStart("2026-12-12T10:05:00+02:00"), Date.parse("2026-12-12T08:05:00Z"));
  assert.equal(parseStart(" 2026-12-12T10:05Z "), Date.parse("2026-12-12T10:05:00Z"));
  // A time with no zone would be read in THIS PC's zone, which is not the machine's.
  for (const bad of ["", "2026-12-12T10:05:00", "2026-12-12 10:05:00Z", "yesterday", "1700000000", "2026-13-45T99:99:99Z"]) {
    assert.equal(parseStart(bad), null, JSON.stringify(bad));
  }
  const row = parseSessions(["S\t11111111-aaaa-bbbb-cccc-222222222222\t1700000000\t\t/srv/app"])[0];
  assert.equal(row.startMs, null, "a file that names no start still lists, with a null start");
  assert.equal(row.cwd, "/srv/app");
});

test("only a network-level ssh failure counts as one that may pass", () => {
  for (const t of [
    "ssh: connect to host gpu port 22: Connection timed out",
    "ssh: connect to host gpu port 22: No route to host",
    "ssh: connect to host gpu port 22: Connection refused",
    "ssh: Could not resolve hostname gpu: Name or service not known",
    "connect to host x port 22: Network is unreachable",
  ]) {
    assert.equal(openFailureIsTransient(t), true, t);
  }
  // A refusal by the server is the human's to fix, and trying again is what a ban counts.
  for (const t of [
    "user@gpu: Permission denied (publickey,password).",
    "Host key verification failed.",
    "@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@",
    "Too many authentication failures",
    "",
    "something nobody has seen before",
  ]) {
    assert.equal(openFailureIsTransient(t), false, JSON.stringify(t));
  }
});

// ---------- the remote path ----------

test("a POSIX folder key keeps case, collapses slashes and dots, and never invents a home", () => {
  assert.equal(posixCwdKey("/srv//app/./x/../"), "/srv/app");
  assert.equal(posixCwdKey("/"), "/");
  assert.equal(posixCwdKey("/srv/App"), "/srv/App", "case is kept");
  assert.notEqual(posixCwdKey("/srv/App"), posixCwdKey("/srv/app"));
  assert.equal(posixCwdKey("~"), "~");
  assert.equal(posixCwdKey("~/a/../b/"), "~/b");
  assert.equal(posixCwdKey("~/.."), "~");
  assert.equal(posixCwdKey("rel/./x"), "rel/x");
  assert.equal(posixCwdKey("/../.."), "/");
  for (const empty of ["", "   ", "a\u0000b", "a\nb"]) assert.equal(posixCwdKey(empty), "", JSON.stringify(empty));
});

test("an OSC 7 report is read as a POSIX path and a Windows drive path is refused", () => {
  assert.equal(posixOscCwd("/srv/app"), "/srv/app");
  assert.equal(posixOscCwd("file://gpu-box/srv/my%20app/"), "/srv/my app");
  assert.equal(posixOscCwd("file:///srv/app"), "/srv/app");
  for (const bad of ["C:\\Users\\me", "C:/Users/me", "relative/path", "", "file://host", "file:///%E0%A4%A", "~/x"]) {
    assert.equal(posixOscCwd(bad), null, bad);
  }
});

test("the launch folder seeds the pane's remote folder, with blank meaning where ssh lands", () => {
  assert.equal(remoteCwdSeed("/srv/app/"), "/srv/app");
  assert.equal(remoteCwdSeed(null), "~");
  assert.equal(remoteCwdSeed("  "), "~");
  assert.equal(remoteCwdSeed("~/proj"), "~/proj");
  assert.equal(remoteCwdSeed("proj/sub"), "~/proj/sub", "a relative folder is read from home, as the machine does");
  assert.equal(remoteCwdSeed("a\u0000b"), null);
});

test("the pane's remote folder is set by an OSC 7 report and by the seed, and the listener hears each change once", () => {
  const pane = { remoteCwd: null as string | null };
  const heard: Array<string | null> = [];
  setRemoteCwdListener<typeof pane>((p) => heard.push(p.remoteCwd));
  try {
    reportRemoteCwd(pane, "file://h/srv/app");
    reportRemoteCwd(pane, "file://h/srv/app"); // a repeat
    reportRemoteCwd(pane, "C:\\local\\path"); // never a Windows path
    reportRemoteCwd(pane, "/srv/other");
    assert.deepEqual(heard, ["/srv/app", "/srv/other"]);
    assert.equal(pane.remoteCwd, "/srv/other");
    seedRemoteCwd(pane, { cwd: null });
    assert.equal(pane.remoteCwd, "~");
    seedRemoteCwd(pane, null); // a plain SSH pane has no launch record
    assert.equal(pane.remoteCwd, null);
    assert.deepEqual(heard, ["/srv/app", "/srv/other", "~"], "an unknown folder is not announced");
  } finally {
    setRemoteCwdListener(null);
  }
});

test("the probe's ssh arguments are the host arguments only: no -t, no --, no command, no program word", () => {
  const args = sshProbeArgs({
    destination: "dev@gpu",
    port: 2222,
    identityFile: "/k/id",
    proxyJump: "ops@bastion",
    keepaliveSeconds: 30,
    extraArgs: ["-o", "StrictHostKeyChecking=yes"],
    remoteShell: "posix",
    remoteCwd: "/srv/app",
    remoteCommand: ["claude", "--x"],
  });
  assert.deepEqual(args, [
    "-p", "2222", "-i", "/k/id", "-J", "ops@bastion", "-o", "ServerAliveInterval=30",
    "-o", "StrictHostKeyChecking=yes", "dev@gpu",
  ]);
  assert.ok(!args.includes("-t") && !args.includes("--") && !args.includes("ssh"));
  assert.ok(!args.join(" ").includes("claude") && !args.join(" ").includes("/srv/app"));
  assert.deepEqual(sshProbeArgs({ destination: "h", remoteShell: "posix" }), ["h"]);
  // A destination ssh would read as an option is still refused by the builder.
  assert.throws(() => sshProbeArgs({ destination: "-oProxyCommand=x", remoteShell: "posix" }));
});

// ---------- the folder browser ----------

test("what to ask for a typed folder", () => {
  const q = (t: string) => planFolderQuery(t);
  assert.deepEqual(q(""), { parentArg: "~", prefix: "~/", fragment: "" });
  assert.deepEqual(q("~"), { parentArg: "~", prefix: "~/", fragment: "" });
  assert.deepEqual(q("~/pro"), { parentArg: "~/", prefix: "~/", fragment: "pro" });
  assert.deepEqual(q("/srv/ap"), { parentArg: "/srv/", prefix: "/srv/", fragment: "ap" });
  assert.deepEqual(q("/srv/app/"), { parentArg: "/srv/app/", prefix: "/srv/app/", fragment: "" });
  assert.deepEqual(q("/"), { parentArg: "/", prefix: "/", fragment: "" });
  assert.deepEqual(q("proj"), { parentArg: "~/", prefix: "~/", fragment: "proj" }, "relative reads from home");
  assert.deepEqual(q("  /srv/x"), { parentArg: "/srv/", prefix: "/srv/", fragment: "x" });
  assert.equal(q("a\tb"), null);
  assert.equal(q("a\nb"), null);
  assert.equal(q("x".repeat(MAX_QUERY_CHARS + 1)), null);
  assert.notEqual(q("x".repeat(MAX_QUERY_CHARS)), null);
});

test("suggestions start with what was typed, keep case, and end with a slash to go one level deeper", () => {
  const query = planFolderQuery("/srv/ap")!;
  assert.deepEqual(folderSuggestions(query, ["app", "apple", "Apt", "other"]), ["/srv/app/", "/srv/apple/"]);
  // Positive control: an empty fragment keeps every name.
  assert.equal(folderSuggestions(planFolderQuery("/srv/")!, ["a", "b", "c"]).length, 3);
  assert.deepEqual(folderSuggestions(planFolderQuery("~/")!, ["x"]), ["~/x/"]);
  const many = Array.from({ length: 40 }, (_, i) => `d${i}`);
  assert.equal(folderSuggestions(planFolderQuery("/")!, many).length, MAX_SUGGESTIONS);
});

test("only the newest answer repaints", () => {
  const latest = new LatestOnly();
  const first = latest.begin();
  const second = latest.begin();
  assert.equal(latest.isCurrent(first), false);
  assert.equal(latest.isCurrent(second), true);
  latest.cancel();
  assert.equal(latest.isCurrent(second), false, "a closed list ignores a late answer");
});

test("a listing is reused inside its time and asked for again after it", () => {
  const cache = new ListingCache(20_000, 2);
  cache.set("m1", "/srv/", 1_000, ["a"]);
  assert.deepEqual(cache.get("m1", "/srv/", 20_999), ["a"]);
  assert.equal(cache.get("m1", "/srv/", 21_001), null);
  assert.equal(cache.get("m2", "/srv/", 2_000), null, "another machine has its own listing");
  cache.set("m1", "/a/", 1, ["1"]);
  cache.set("m1", "/b/", 1, ["2"]);
  cache.set("m1", "/c/", 1, ["3"]);
  assert.equal(cache.get("m1", "/a/", 2), null, "the oldest entry is dropped past the limit");
  assert.deepEqual(cache.get("m1", "/c/", 2), ["3"]);
  cache.clear();
  assert.equal(cache.get("m1", "/c/", 2), null);
});

test("the debounce runs only the last call, and cancel stops it", () => {
  const timers = new Map<number, () => void>();
  let next = 1;
  const d = new Debounce(
    (fn) => {
      timers.set(next, fn);
      return next++;
    },
    (h) => void timers.delete(h as number),
    250
  );
  const ran: string[] = [];
  d.schedule(() => ran.push("a"));
  d.schedule(() => ran.push("b"));
  d.schedule(() => ran.push("c"));
  assert.equal(timers.size, 1, "each call replaced the one before");
  assert.equal(d.pending, true);
  const [key, fire] = [...timers.entries()][0];
  timers.delete(key); // a timer that has fired is gone
  fire();
  assert.deepEqual(ran, ["c"]);
  assert.equal(d.pending, false);
  d.schedule(() => ran.push("never"));
  d.cancel();
  assert.equal(timers.size, 0);
  assert.deepEqual(ran, ["c"]);
});

// ---------- the branch throttle ----------

test("a branch is read at once for a new folder and again after the interval, never inside the minimum gap", () => {
  const due = (memo: { at: number; cwd: string } | undefined, cwd: string, now: number) =>
    branchProbeDue(memo, cwd, now, 15_000, 2_000);
  assert.equal(due(undefined, "/a", 0), true, "never read");
  assert.equal(due({ at: 0, cwd: "/a" }, "/a", 10_000), false, "same folder, inside the interval");
  assert.equal(due({ at: 0, cwd: "/a" }, "/a", 15_000), true, "same folder, interval passed");
  assert.equal(due({ at: 0, cwd: "/a" }, "/b", 5_000), true, "a new folder reads at once");
  assert.equal(due({ at: 0, cwd: "/a" }, "/b", 1_999), false, "but never inside the minimum gap");
  assert.equal(due({ at: 0, cwd: "/a" }, "/a", 1_000), false);
});

// ---------- no remote path reaches local-path code ----------

const read = (p: string) => readFileSync(new URL(`../src/${p}`, import.meta.url), "utf8");

test("the remote reads never name a local-path function, and the pane returns before its local cwd on an SSH report", () => {
  const LOCAL = /\b(cwdRaw|refreshDir|dirInfo|dir_info|setGitWatch|git_watch|pickDirectory|changeDir|openInEditor|admitRoot|fileapi|listDir)\b/;
  for (const file of ["remotepanes.ts", "remotefolders.ts", "remotecwd.ts", "remoteprobe.ts", "remoteprobemodel.ts", "remoteprobehub.ts", "remotesessions.ts"]) {
    const code = read(file)
      .split("\n")
      .filter((l) => !/^\s*(\/\/|\*|\/\*)/.test(l))
      .join("\n");
    assert.ok(code.length > 500, `${file}: the scan read the file`);
    assert.doesNotMatch(code, LOCAL, `${file} names a local-path function`);
  }
  // Positive control: the same scan finds them where they live.
  assert.match(read("pane.ts"), LOCAL);
  // And the pane's OSC 7 handler hands an SSH report to the remote field BEFORE it touches
  // its local folder.
  const pane = read("pane.ts");
  const handler = pane.slice(pane.indexOf("private onCwdReported"));
  const ssh = handler.indexOf("if (this.isSshPane) return void reportRemoteCwd(this, payload)");
  assert.ok(ssh > 0, "the SSH branch hands off to reportRemoteCwd");
  assert.ok(ssh < handler.indexOf("this.cwdRaw = path"), "and it returns before the local cwd is set");
  assert.ok(ssh < handler.indexOf("setGitWatch(this.ptyId, path)"));
});

test("the launch time is stamped on every seed, and a closed pane is announced", () => {
  const pane = { remoteCwd: null as string | null };
  assert.equal(remoteLaunchedAt(pane), null);
  const before = Date.now();
  seedRemoteCwd(pane, { cwd: "/srv" });
  const first = remoteLaunchedAt(pane);
  assert.ok(first !== null && first >= before, "a launch stamps the process start");
  seedRemoteCwd(pane, null); // a Reconnect with no record is still a new process
  assert.ok((remoteLaunchedAt(pane) ?? 0) >= (first ?? 0));
  let gone = 0;
  setRemotePaneGoneListener(() => gone++);
  try {
    noteRemotePaneGone();
    noteRemotePaneGone();
    assert.equal(gone, 2);
  } finally {
    setRemotePaneGoneListener(null);
  }
  noteRemotePaneGone(); // no listener: harmless
  assert.equal(gone, 2);
});

test("the wiring that lets a machine go: pane close, hidden window and the launcher's field", () => {
  const code = (f: string) => read(f);
  // A closed SSH pane tells the remote reads at once (the tick does not run while hidden).
  const pane = code("pane.ts");
  const dispose = pane.slice(pane.indexOf("  dispose(killBackend = true): void {"));
  assert.ok(dispose.indexOf("noteRemotePaneGone()") > 0, "Pane.dispose announces a gone SSH pane");
  assert.ok(dispose.indexOf("noteRemotePaneGone()") < dispose.indexOf("this.term.dispose()"));
  const panes = code("remotepanes.ts");
  assert.match(panes, /setRemotePaneGoneListener\(\(\) => syncHolds\(\)\)/);
  assert.match(panes, /!p\.exited && !p\.disposed/, "a disposed pane holds nothing");
  // Discovery measures from the process start (copilot creates its session when it starts),
  // not from the first keystroke.
  assert.match(panes, /const startedAt = remoteLaunchedAt\(p\) \?\? p\.firstInputAt;/);
  // The folder field's hold is tied to its input, so removal with no blur still lets go.
  assert.match(code("remotefolders.ts"), /acquireProbe\(id, \(\) => this\.input\.isConnected\)/);
  // The humans' gestures that reset a refused machine.
  for (const [file, call] of [
    ["sshreconnect.ts", "resetProbe(profile.id)"],
    ["machinepower.ts", "resetProbe(p.id)"],
    ["machinepower.ts", "resetProbe(machine.id)"],
    ["machinesdialog.ts", "resetProbe(profile.id)"],
    ["machinesdialog.ts", "resetProbe(built.profile.id)"],
  ]) {
    assert.ok(code(file).includes(call), `${file} calls ${call}`);
  }
});
