// The remote section of the Sessions tab (#3987): the pure half. No ssh runs: the store's I/O
// is faked here, and `src-tauri/tests/remotelist.rs` drives the listing script itself.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  canResume,
  historyViews,
  isRemoteResumable,
  LIST_FRESH_MS,
  loginNeedsHuman,
  machineStateLabel,
  paneHolding,
  keptViews,
  listableMachines,
  localMs,
  planRemoteOpen,
  readStartCommand,
  remoteRowMatches,
  RemoteListStore,
  UNKNOWN_CLI_STAND_IN,
  type KeptView,
  type MachineEntry,
  type PaneRef,
  type RemoteListIo,
  type RemoteListResult,
  type RemoteListing,
} from "../src/remotelistmodel.ts";
import type { MachineStatus } from "../src/machinepowermodel.ts";
import type { SshProfile } from "../src/sshprofile.ts";

const ID = "orx-0123456789abcdef";
const ID2 = "orx-fedcba9876543210";
const UUID = "0f0e0d0c-1234-4abc-8def-000000000001";
const UUID2 = "0f0e0d0c-1234-4abc-8def-000000000002";

function machine(id: string, over: Partial<SshProfile> = {}): SshProfile {
  return {
    id,
    name: `machine ${id}`,
    destination: `dev@${id}.example.net`,
    port: null,
    identityFile: null,
    proxyJump: null,
    remoteCwd: null,
    defaultCli: null,
    remoteShell: "posix",
    keepaliveSeconds: null,
    extraArgs: [],
    ...over,
  };
}

const listing = (over: Partial<RemoteListing> = {}): RemoteListing => ({
  nowSec: 1000,
  kept: [],
  history: [],
  truncated: false,
  ...over,
});

const ok = (over: Partial<RemoteListing> = {}): RemoteListResult => ({ kind: "listed", ...listing(over) });

interface Fake {
  io: RemoteListIo;
  calls: string[];
  results: Map<string, RemoteListResult | Promise<RemoteListResult>>;
  status: Map<string, MachineStatus>;
  machines: SshProfile[] | null;
  noAddress: Set<string>;
  time: number;
  changes: string;
}

function fake(machines: SshProfile[] | null): Fake {
  const f: Fake = {
    calls: [],
    results: new Map(),
    status: new Map(),
    machines,
    noAddress: new Set(),
    time: 5_000_000,
    changes: "",
    io: null as unknown as RemoteListIo,
  };
  f.io = {
    machines: async () => f.machines,
    status: async (m) => {
      f.calls.push(`status ${m.id}`);
      return f.status.get(m.id) ?? "unknown";
    },
    hostArgs: async (id) => {
      f.calls.push(`hostArgs ${id}`);
      return f.noAddress.has(id) ? null : [id];
    },
    list: async (args) => {
      f.calls.push(`list ${args[0]}`);
      return f.results.get(args[0]) ?? ok();
    },
    now: () => f.time,
    changes: () => f.changes,
  };
  return f;
}

const count = (f: Fake, call: string) => f.calls.filter((c) => c === call).length;

const phases = (s: RemoteListStore) => s.entries.map((e) => `${e.id}:${e.phase}`);

test("only posix machines are listed", () => {
  const got = listableMachines([machine("a"), machine("b", { remoteShell: "cmd" })]);
  assert.deepEqual(got.map((m) => m.id), ["a"]);
});

test("a machine's state is asked only after ssh fails, and a stopped one says off", async () => {
  const f = fake([machine("a"), machine("b"), machine("c")]);
  f.status.set("a", "stopped");
  f.status.set("b", "starting");
  f.status.set("c", "stopped");
  f.results.set("a", { kind: "timedOut" });
  f.results.set("b", { kind: "failed", detail: "Permission denied (publickey)." });
  const store = new RemoteListStore(f.io);
  await store.refresh(false);
  assert.deepEqual(phases(store), ["a:off", "b:off", "c:ready"]);
  assert.equal(store.entries[1].note, "starting");
  assert.equal(store.entries[1].quiet, false, "a machine that is not up is not a refused login");
  assert.equal(count(f, "status c"), 0, "a machine that answered is not asked for its state");
  assert.deepEqual([count(f, "status a"), count(f, "status b")], [1, 1]);
});

test("a machine with no address to use says so and is not listed", async () => {
  const f = fake([machine("a")]);
  f.noAddress.add("a");
  const store = new RemoteListStore(f.io);
  await store.refresh(false);
  assert.equal(store.entries[0].phase, "noAddress");
  assert.deepEqual(f.calls, ["hostArgs a"]);
});

test("a machine that does not answer delays no other, and is not listed twice", async () => {
  const f = fake([machine("slow"), machine("fast")]);
  let answer!: (r: RemoteListResult) => void;
  f.results.set("slow", new Promise<RemoteListResult>((r) => (answer = r)));
  const store = new RemoteListStore(f.io);
  const first = store.refresh(false);
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(phases(store), ["slow:loading", "fast:ready"]);
  const second = store.refresh(true);
  await new Promise((r) => setImmediate(r));
  assert.equal(f.calls.filter((c) => c === "list slow").length, 1, "one listing per machine at a time");
  answer({ kind: "timedOut" });
  await Promise.all([first, second]);
  assert.deepEqual(phases(store), ["slow:error", "fast:ready"]);
});

test("a tab show does not ask a machine that answered a moment ago; Refresh does", async () => {
  const f = fake([machine("a")]);
  const store = new RemoteListStore(f.io);
  await store.refresh(false);
  f.time += LIST_FRESH_MS - 1;
  await store.refresh(false);
  assert.equal(count(f, "list a"), 1);
  assert.equal(store.entries[0].phase, "ready", "the answer stays on screen");
  await store.refresh(true);
  assert.equal(count(f, "list a"), 2);
  f.time += LIST_FRESH_MS;
  await store.refresh(false);
  assert.equal(count(f, "list a"), 3);
  // An edited machine is asked again at once: the old answer is for the old settings.
  f.machines = [machine("a", { destination: "dev@moved.example.net" })];
  await store.refresh(false);
  assert.equal(count(f, "list a"), 4);
});

test("a kept session started or ended here makes the last answer stale", async () => {
  const f = fake([machine("a")]);
  const store = new RemoteListStore(f.io);
  await store.refresh(false);
  await store.refresh(false);
  assert.equal(count(f, "list a"), 1);
  f.changes = ID;
  await store.refresh(false);
  assert.equal(count(f, "list a"), 2, "a new kept session is looked for at the next show");
});

test("every saved machine has a group, and one that cannot be listed says why", async () => {
  const f = fake([machine("win", { remoteShell: "cmd" }), machine("a")]);
  const store = new RemoteListStore(f.io);
  await store.refresh(true);
  assert.deepEqual(phases(store), ["win:unsupported", "a:ready"]);
  assert.match(store.entries[0].note, /POSIX/);
  assert.deepEqual(f.calls, ["hostArgs a", "list a"], "nothing is run for it");
});

test("a failed listing always leaves a group that says so", async () => {
  for (const result of [
    { kind: "failed", detail: "Connection refused" },
    { kind: "timedOut" },
    { kind: "noSsh" },
    { kind: "refused", detail: "no destination" },
  ] as RemoteListResult[]) {
    const f = fake([machine("a")]);
    f.results.set("a", result);
    const store = new RemoteListStore(f.io);
    await store.refresh(false);
    const [entry] = store.entries;
    assert.equal(entry.phase, "error", result.kind);
    assert.ok(entry.note.length > 0, result.kind);
    assert.equal(machineStateLabel(entry.phase, entry.note), "error");
  }
  const f = fake([machine("a")]);
  f.io.list = async () => {
    throw new Error("boom");
  };
  const store = new RemoteListStore(f.io);
  await store.refresh(false);
  assert.match(store.entries[0].note, /boom/);
  assert.equal(machineStateLabel("loading", ""), "listing…");
  assert.equal(machineStateLabel("off", "starting"), "starting");
});

test("only a login or host-key failure waits for Refresh", async () => {
  for (const detail of [
    "dev@box: Permission denied (publickey,password).",
    "Host key verification failed.",
    "Received disconnect: Too many authentication failures",
    "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @",
  ]) {
    assert.ok(loginNeedsHuman(detail), detail);
  }
  for (const detail of [
    "connect to host x port 22: Connection refused",
    "Connection reset by peer",
    "Connection closed by 10.0.0.1 port 22",
    "kex_exchange_identification: read: Connection reset",
    "ssh ended with code 255.",
    "the machine did not answer the listing.",
  ]) {
    assert.ok(!loginNeedsHuman(detail), detail);
  }
  const f = fake([machine("auth"), machine("net")]);
  f.results.set("auth", { kind: "failed", detail: "Permission denied (publickey)." });
  f.results.set("net", { kind: "failed", detail: "Connection reset by peer" });
  const store = new RemoteListStore(f.io);
  await store.refresh(false);
  f.time += 10 * LIST_FRESH_MS;
  await store.refresh(false);
  assert.deepEqual([count(f, "list auth"), count(f, "list net")], [1, 2], "a tab switch never repeats a refused login");
  assert.match(store.entries[0].note, /Permission denied/);
  f.results.set("auth", ok());
  await store.refresh(true);
  assert.equal(count(f, "list auth"), 2);
  assert.equal(store.entries[0].phase, "ready");
});

test("an unreadable machines file is said, not read as no machines", async () => {
  const f = fake([machine("a")]);
  const store = new RemoteListStore(f.io);
  await store.refresh(false);
  f.machines = null;
  await store.refresh(false);
  assert.match(store.error, /Could not read/);
  assert.equal(store.entries.length, 1, "the rows already shown stay");
  f.machines = [];
  await store.refresh(false);
  assert.equal(store.error, "");
  assert.equal(store.entries.length, 0, "a deleted machine goes");
});

test("an ended kept session leaves every list that has it", async () => {
  const f = fake([machine("lan"), machine("vpn")]);
  const kept = (id: string) => ({ id, createdSec: 1, attached: 0, state: "running" as const, cwd: "/w", startCommand: "" });
  f.results.set("lan", ok({ kept: [kept(ID), kept(ID2)] }));
  f.results.set("vpn", ok({ kept: [kept(ID)] }));
  const store = new RemoteListStore(f.io);
  let changes = 0;
  store.onChange(() => changes++);
  await store.refresh(false);
  const before = changes;
  store.removeKept(ID);
  assert.deepEqual(store.entries.map((e) => e.listing?.kept.map((k) => k.id)), [[ID2], []]);
  assert.ok(changes > before);
});

test("the CLI and conversation of a kept session come from what tmux ran", () => {
  const wrap = `sh -c "\\"$@\\"; s=$?; exit $s" orrerix-run`;
  assert.deepEqual(readStartCommand(`${wrap} claude --session-id ${UUID} --model x`), { cli: "claude", sessionId: UUID });
  assert.deepEqual(readStartCommand(`${wrap} "claude" "--resume" "${UUID}"`), { cli: "claude", sessionId: UUID });
  assert.deepEqual(readStartCommand(`${wrap} copilot --resume=${UUID}`), { cli: "copilot", sessionId: UUID });
  assert.deepEqual(readStartCommand(`${wrap} codex resume ${UUID}`), { cli: "codex", sessionId: UUID });
  assert.deepEqual(readStartCommand(`${wrap} /usr/bin/pi`), { cli: "pi", sessionId: null });
  assert.deepEqual(readStartCommand(`${wrap} claude --session-id $(rm)`), { cli: "claude", sessionId: null });
  // Nothing is guessed: an unknown program, or a line without the wrapper.
  assert.deepEqual(readStartCommand(`${wrap} evil-tool --resume ${UUID}`), { cli: null, sessionId: null });
  assert.deepEqual(readStartCommand(`claude --resume ${UUID}`), { cli: null, sessionId: null });
  assert.deepEqual(readStartCommand(""), { cli: null, sessionId: null });
});

test("times are the machine's, moved onto this PC's clock", () => {
  // The machine's clock is years off: only the distance from its own `now` counts.
  assert.equal(localMs(900, 1000, 5_000_000), 4_900_000);
  assert.equal(localMs(1005, 1000, 5_000_000), 5_000_000, "never in the future");
  assert.equal(localMs(0, 1000, 5_000_000), 0);
});

function entry(over: Partial<RemoteListing>, id = "a"): MachineEntry {
  return {
    id,
    name: "box",
    phase: "ready",
    note: "",
    listing: listing(over),
    receivedMs: 5_000_000,
    quiet: false,
    checkedMs: 5_000_000,
    profileKey: "",
    checkedChanges: "",
  };
}

const pane = (over: Partial<PaneRef>): PaneRef => ({ key: "pane-1", keepId: null, sessionId: null, live: true, ...over });

const keptWire = (id: string, attached: number, cli = `claude --session-id ${UUID}`) => ({
  id,
  createdSec: 900,
  attached,
  state: "running" as const,
  cwd: "/w",
  startCommand: `x orrerix-run ${cli}`,
});

test("a kept session is matched to the pane that holds it", () => {
  const e = entry({ kept: [keptWire(ID, 1), keptWire(ID2, 1), keptWire("orx-bad", 0)] });
  const views = keptViews(e, [pane({ keepId: ID })]);
  assert.deepEqual(views.map((v) => v.id).sort(), [ID, ID2], "a bad id is dropped");
  const mine = views.find((v) => v.id === ID)!;
  const orphan = views.find((v) => v.id === ID2)!;
  assert.equal(mine.pane?.key, "pane-1");
  assert.equal(mine.attachedElsewhere, false, "the attached client is our own pane");
  assert.equal(orphan.pane, null);
  assert.equal(orphan.attachedElsewhere, true);
  // A dormant card holds the session and attaches no client, so a client is someone else's.
  const dormant = keptViews(e, [pane({ keepId: ID, live: false })]).find((v) => v.id === ID)!;
  assert.equal(dormant.pane?.live, false);
  assert.equal(dormant.attachedElsewhere, true);
});

test("two saved machines that reach one account both see the pane, so neither can detach it", () => {
  // One pane, opened through the first profile. Both profiles list the same server.
  const panes = [pane({ keepId: ID, sessionId: UUID })];
  const wire = { kept: [keptWire(ID, 1)], history: [{ cli: "claude", id: UUID, title: "t", cwd: "/w", modifiedSec: 950 }] };
  for (const e of [entry(wire, "lan"), entry(wire, "vpn")]) {
    const kept = keptViews(e, panes);
    assert.equal(kept[0].pane?.key, "pane-1", e.id);
    assert.equal(paneHolding(panes, { kind: "attach", row: kept[0] })?.key, "pane-1", e.id);
    const [row] = historyViews(e, panes, kept);
    assert.equal(row.pane?.key, "pane-1", e.id);
    assert.equal(paneHolding(panes, { kind: "resume", row })?.key, "pane-1", e.id);
  }
});

test("a fresh codex or copilot session that may be writing a row hides Resume", () => {
  const rows = (cli: string, cwd = "/w") => [{ cli, id: UUID2, title: "t", cwd, modifiedSec: 950 }];
  const unnamed = (cli: string, over: object = {}) => ({ ...keptWire(ID, 0, cli), ...over });
  const maybe = (wire: Partial<RemoteListing>) => {
    const e = entry(wire);
    return historyViews(e, [], keptViews(e, []))[0].maybeKept?.id ?? null;
  };
  for (const cli of ["codex", "copilot"]) {
    assert.equal(maybe({ kept: [unnamed(cli)], history: rows(cli) }), ID, `${cli}: same folder, started before`);
    assert.equal(maybe({ kept: [unnamed(cli)], history: rows(cli, "/w/") }), ID, "one folder, two spellings");
    assert.equal(maybe({ kept: [unnamed(cli, { state: "unknown" })], history: rows(cli) }), ID);
    assert.equal(maybe({ kept: [unnamed(cli, { state: "ended" })], history: rows(cli) }), null, "its agent has stopped");
    assert.equal(maybe({ kept: [unnamed(cli)], history: rows(cli, "/other") }), null);
    assert.equal(maybe({ kept: [unnamed(cli, { createdSec: 990 })], history: rows(cli) }), null, "started after the row");
    assert.equal(maybe({ kept: [unnamed(cli, { cwd: "" })], history: rows(cli) }), ID, "an unknown folder may be it");
    const named = cli === "codex" ? `${cli} resume ${UUID}` : `${cli} --resume=${UUID}`;
    assert.equal(maybe({ kept: [unnamed(named)], history: rows(cli) }), null, "it names another one");
  }
  assert.equal(maybe({ kept: [unnamed("copilot")], history: rows("codex") }), null, "another CLI");
  assert.equal(maybe({ kept: [unnamed("claude")], history: rows("claude") }), null, "claude names its conversation");
  const e = entry({ kept: [unnamed("codex")], history: rows("codex") });
  const [row] = historyViews(e, [], keptViews(e, []));
  assert.equal(planRemoteOpen("ssh", machine("a"), { kind: "resume", row }, MINTS).ok, false);
});

test("a claude or pi row with no known folder cannot be resumed", () => {
  for (const cli of ["claude", "pi"]) {
    assert.equal(canResume(cli, ""), false, cli);
    assert.equal(canResume(cli, "/w"), true, cli);
  }
  for (const cli of ["codex", "copilot"]) assert.equal(canResume(cli, ""), true, `${cli} finds its session from anywhere`);
  const e = entry({ history: [{ cli: "claude", id: UUID, title: "t", cwd: "", modifiedSec: 950 }] });
  const [row] = historyViews(e, [], []);
  assert.equal(row.resumable, false);
  assert.equal(planRemoteOpen("ssh", machine("a"), { kind: "resume", row }, MINTS).ok, false);
});

test("history rows carry their pane, their kept session and whether they can resume", () => {
  const row = (cli: string, id: string, modifiedSec: number) => ({ cli, id, title: "t", cwd: "/w", modifiedSec });
  const e = entry({
    kept: [keptWire(ID, 0)],
    history: [row("claude", UUID, 100), row("codex", UUID2, 200), row("claude", "x; rm", 300)],
  });
  const kept = keptViews(e, []);
  const views = historyViews(e, [pane({ sessionId: UUID2 })], kept);
  assert.deepEqual(views.map((v) => v.id), [UUID2, UUID], "newest first, bad id dropped");
  assert.equal(views[0].pane?.key, "pane-1");
  assert.equal(views[0].resumable, true);
  assert.equal(views[1].kept?.id, ID, "the conversation runs in a kept session");
  assert.equal(isRemoteResumable("pi"), true);
  assert.equal(isRemoteResumable("copilot"), true);
  assert.equal(isRemoteResumable("opencode"), false);
});

test("the filter box matches the machine, the CLI, the title and the folder", () => {
  assert.ok(remoteRowMatches("", [null]));
  assert.ok(remoteRowMatches("BOX", ["box", null]));
  assert.ok(remoteRowMatches("app", ["box", "claude", "/work/app"]));
  assert.ok(!remoteRowMatches("zzz", ["box", "claude"]));
});

/** The launch line without the quoting of its two shell layers. */
const plain = (argv: string[]) => argv.join(" ").replace(/['\\]/g, "");

const MINTS = { session: () => "11111111-1111-4111-8111-111111111111", keep: () => ID2 };

function keptRow(over: Partial<KeptView> = {}): KeptView {
  return {
    id: ID,
    cli: "claude",
    sessionId: UUID,
    cwd: "/srv/app",
    createdMs: 0,
    state: "running",
    pane: null,
    attachedElsewhere: false,
    ...over,
  };
}

test("Attach only attaches to the session, and records what it knows", () => {
  const res = planRemoteOpen("ssh", machine("a", { keepSessions: false }), { kind: "attach", row: keptRow() }, MINTS);
  assert.ok(res.ok);
  assert.equal(res.plan.keepId, ID, "the recorded session, whatever the switch says");
  assert.ok(plain(res.plan.argv).includes(`orrerix-keep "$@"`), "a kept launch");
  assert.match(plain(res.plan.argv), new RegExp(`${ID} /srv/app attach `));
  assert.equal(res.plan.sessionId, UUID);
  assert.equal(res.plan.cli, "claude");
});

test("Attach with an unknown program claims no agent and records no conversation", () => {
  const row = keptRow({ cli: null, sessionId: null });
  const res = planRemoteOpen("ssh", machine("a"), { kind: "attach", row }, MINTS);
  assert.ok(res.ok);
  assert.equal(res.plan.cli, UNKNOWN_CLI_STAND_IN);
  assert.equal(res.plan.sessionId, null);
  assert.match(plain(res.plan.argv), new RegExp(`${ID} /srv/app attach 7 ${UNKNOWN_CLI_STAND_IN}`));
});

test("Resume runs the CLI's own resume form, kept when the machine keeps sessions", () => {
  const history = (cli: string) => ({
    cli,
    id: UUID,
    title: "t",
    cwd: "/srv/app",
    modifiedMs: 0,
    resumable: true,
    pane: null,
    kept: null,
    maybeKept: null,
  });
  const claude = planRemoteOpen("ssh", machine("a"), { kind: "resume", row: history("claude") }, MINTS);
  assert.ok(claude.ok);
  assert.equal(claude.plan.keepId, ID2);
  assert.equal(claude.plan.sessionId, UUID);
  const argv = plain(claude.plan.argv);
  assert.match(argv, new RegExp(`${ID2} /srv/app create 7 claude --resume ${UUID}$`));
  const codex = planRemoteOpen("ssh", machine("a", { keepSessions: false }), { kind: "resume", row: history("codex") }, MINTS);
  assert.ok(codex.ok);
  assert.equal(codex.plan.keepId, null);
  assert.match(plain(codex.plan.argv), new RegExp(`codex resume ${UUID}$`));
  assert.ok(!plain(codex.plan.argv).includes("orrerix-keep"), "no kept session when the switch is off");
  const refused = planRemoteOpen("ssh", machine("a"), { kind: "resume", row: history("opencode") }, MINTS);
  assert.equal(refused.ok, false);
});
