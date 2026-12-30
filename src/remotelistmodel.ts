// The remote section of the Sessions tab (#3987): the pure half. DOM-free and I/O-free, so
// `node --test` drives it. The DOM is `remotesessionsview.ts`, the IPC is `remotelist.ts`.
//
// What this decides: which saved machines are listed, what one machine's state is, how a
// reply of `remote_sessions_list` (`src-tauri/src/remotelist.rs`) becomes rows, which row has
// an open pane, and the launch a row's button runs. Design note:
// docs/design/remote-sessions-list.md.
//
// A reply is text from another machine. The backend checks ids and removes control characters;
// this module checks the ids again before any of them reaches a command line.

import { AGENTS } from "./agents.ts";
import { posixCwdKey, REMOTE_ID_RE } from "./remoteprobemodel.ts";
import { isRemoteDiscoverable } from "./remotesessions.ts";
import { sshReconnectArgv, SSH_NO_CLIENT } from "./panesetup.ts";
import { remoteCliTakesSessionId } from "./sshcommand.ts";
import type { MachineStatus } from "./machinepowermodel.ts";
import type { SshRemoteLaunch } from "./remoteagent.ts";
import type { SshProfile } from "./sshprofile.ts";
import { KEEP_ID_PATTERN } from "./tmuxkeep.ts";

// ---------------------------------------------------------------------------
// The wire
// ---------------------------------------------------------------------------

/** Mirrors `KeptRow` in `remotelist.rs`. Seconds are the MACHINE'S clock. */
export interface KeptWire {
  id: string;
  createdSec: number;
  attached: number;
  state: "running" | "ended" | "unknown";
  cwd: string;
  startCommand: string;
}

/** Mirrors `HistoryRow` in `remotelist.rs`. */
export interface HistoryWire {
  cli: string;
  id: string;
  title: string;
  cwd: string;
  modifiedSec: number;
}

export interface RemoteListing {
  nowSec: number;
  kept: KeptWire[];
  history: HistoryWire[];
  truncated: boolean;
}

/** Mirrors the Rust `RemoteListResult`. */
export type RemoteListResult =
  | ({ kind: "listed" } & RemoteListing)
  | { kind: "refused"; detail: string }
  | { kind: "failed"; detail: string }
  | { kind: "timedOut" }
  | { kind: "noSsh" };

// ---------------------------------------------------------------------------
// Machines
// ---------------------------------------------------------------------------

/** The machines the section lists: POSIX shells only. The listing script is `sh`, and a
 *  `cmd` machine has no tmux. A machine with power commands but no address is still listed,
 *  and says why it has no rows. */
export function listableMachines(profiles: readonly SshProfile[]): SshProfile[] {
  return profiles.filter((p) => p.remoteShell === "posix");
}

export type MachinePhase = "loading" | "ready" | "off" | "noAddress" | "error" | "unsupported";

/** A few words for a machine's group header. */
export function machineStateLabel(phase: MachinePhase, note: string): string {
  switch (phase) {
    case "loading":
      return "listing…";
    case "ready":
      return "";
    case "off":
      return note;
    case "noAddress":
      return "no address";
    case "error":
      return "error";
    case "unsupported":
      return "not listed";
  }
}

/** One machine's state in the section. */
export interface MachineEntry {
  id: string;
  name: string;
  phase: MachinePhase;
  /** What a phase other than `ready` says, in a few words. */
  note: string;
  /** The last listing, kept while a new one loads. Null for a machine that has none. */
  listing: RemoteListing | null;
  /** This PC's clock when `listing` arrived. */
  receivedMs: number;
  /** A login that only a human can change: skipped until the human presses Refresh, so a
   *  tab switch never repeats a refused login (it can get the human's address banned). */
  quiet: boolean;
  /** When the machine last answered or failed, on this PC's clock; 0 when never asked. */
  checkedMs: number;
  /** The saved machine as it was listed: an edit makes the next tab show ask again. */
  profileKey: string;
  /** `RemoteListIo.changes` when the machine was listed. */
  checkedChanges: string;
}

/** How long an answer stands before a tab show asks the machine again. A listing is a login,
 *  and the tab is shown often. Refresh asks at once. */
export const LIST_FRESH_MS = 60_000;

/** `ssh`'s words for a login or a host key that stays refused until a human changes
 *  something. Any other failure (a reset, a timeout, a restarting sshd) may pass by itself. */
const NEEDS_HUMAN =
  /permission denied|host key verification failed|too many authentication failures|remote host identification has changed/i;

export function loginNeedsHuman(detail: string): boolean {
  return NEEDS_HUMAN.test(detail);
}

export interface RemoteListIo {
  /** The saved machines, or null when the file could not be read. */
  machines(): Promise<SshProfile[] | null>;
  /** The machine's power state; `unknown` when it has no status command. Never starts it.
   *  Asked only after a listing failed, to say "off": it is often a slow cloud command. */
  status(machine: SshProfile): Promise<MachineStatus>;
  /** The `ssh` host arguments, or null when the machine has no address to use. */
  hostArgs(machineId: string): Promise<string[] | null>;
  list(hostArgs: string[]): Promise<RemoteListResult>;
  now(): number;
  /** A word that changes when this app starts or ends a kept session. An answer from before
   *  the change is not fresh. */
  changes(): string;
}

export const MACHINES_UNREADABLE = "Could not read your saved SSH connections.";
const OFF_NOTE = "off";
const NO_ADDRESS_NOTE = "No address yet. Open a pane on this machine first.";
const TIMED_OUT_NOTE = "The machine did not answer in time.";
const UNSUPPORTED_NOTE = "Its remote shell is cmd. Only machines with a POSIX shell are listed.";

/** The state of every listed machine, and the fetch that fills it. Fetches only when asked:
 *  no timer. Machines are fetched in parallel, so one that does not answer delays no other. */
export class RemoteListStore {
  /** In the order of the saved machines. */
  entries: MachineEntry[] = [];
  /** Set when the machines could not be read. */
  error = "";
  private readonly io: RemoteListIo;
  private readonly inflight = new Map<string, Promise<void>>();
  private readonly listeners = new Set<() => void>();

  constructor(io: RemoteListIo) {
    this.io = io;
  }

  onChange(cb: () => void): () => void {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  }

  private changed(): void {
    for (const cb of this.listeners) cb();
  }

  private entry(id: string): MachineEntry | undefined {
    return this.entries.find((e) => e.id === id);
  }

  /** Read the machines and list each one. Without `force` (a tab show), a machine that
   *  answered within `LIST_FRESH_MS` or refused a login is left as it is. `force` is the
   *  Refresh button. A machine already being listed is not listed twice. Resolves when every
   *  listing has answered; never rejects. */
  async refresh(force: boolean): Promise<void> {
    const profiles = await this.io.machines().catch(() => null);
    if (profiles === null) {
      this.error = MACHINES_UNREADABLE;
      this.changed();
      return;
    }
    this.error = "";
    const machines = listableMachines(profiles);
    // Every saved machine has a group, the ones that cannot be listed too: a machine that
    // is silently absent reads as a machine with no sessions.
    this.entries = profiles.map((p): MachineEntry => {
      const profileKey = JSON.stringify(p);
      const old = this.entry(p.id);
      if (old?.profileKey === profileKey) return { ...old, name: p.name };
      // A new or edited machine is asked again, whatever the old answer was.
      const kept = old ?? { phase: "loading" as const, note: "", listing: null, receivedMs: 0 };
      const entry = { ...kept, id: p.id, name: p.name, quiet: false, checkedMs: 0, profileKey, checkedChanges: "" };
      if (machines.includes(p)) return entry;
      return { ...entry, phase: "unsupported", note: UNSUPPORTED_NOTE, listing: null };
    });
    this.changed();
    await Promise.all(machines.map((p) => this.one(p, force)));
  }

  private one(machine: SshProfile, force: boolean): Promise<void> {
    const running = this.inflight.get(machine.id);
    if (running) return running;
    const current = this.entry(machine.id);
    if (!force && current && (current.quiet || this.fresh(current))) return Promise.resolve();
    const work = this.list(machine)
      .catch((err) => this.set(machine.id, { phase: "error", note: String(err), checkedMs: this.io.now() }))
      .finally(() => this.inflight.delete(machine.id));
    this.inflight.set(machine.id, work);
    return work;
  }

  private fresh(entry: MachineEntry): boolean {
    if (entry.checkedMs <= 0 || entry.checkedChanges !== this.io.changes()) return false;
    return this.io.now() - entry.checkedMs < LIST_FRESH_MS;
  }

  private set(id: string, patch: Partial<MachineEntry>): void {
    const i = this.entries.findIndex((e) => e.id === id);
    // A machine deleted while its listing ran keeps no entry.
    if (i < 0) return;
    this.entries[i] = { ...this.entries[i], ...patch };
    this.changed();
  }

  private async list(machine: SshProfile): Promise<void> {
    // Read before the listing: a session started while it runs must not be taken as seen.
    this.set(machine.id, { phase: "loading", note: "", checkedChanges: this.io.changes() });
    const hostArgs = await this.io.hostArgs(machine.id);
    if (hostArgs === null) {
      this.set(machine.id, { phase: "noAddress", note: NO_ADDRESS_NOTE, listing: null, checkedMs: 0 });
      return;
    }
    const result = await this.io.list(hostArgs);
    if (result.kind === "listed") {
      const { kind: _kind, ...listing } = result;
      const now = this.io.now();
      this.set(machine.id, { phase: "ready", note: "", listing, receivedMs: now, checkedMs: now, quiet: false });
      return;
    }
    const failed = (phase: MachinePhase, note: string, quiet = false) =>
      this.set(machine.id, { phase, note, listing: null, quiet, checkedMs: this.io.now() });
    if (result.kind === "noSsh") return failed("error", SSH_NO_CLIENT);
    if (result.kind === "refused") return failed("error", result.detail);
    // It did not answer. A machine that is not up says why better than ssh does.
    const status = await this.io.status(machine);
    if (status === "starting") return failed("off", "starting");
    if (status === "stopped" || status === "stopping") return failed("off", OFF_NOTE);
    if (result.kind === "timedOut") return failed("error", TIMED_OUT_NOTE);
    failed("error", result.detail, loginNeedsHuman(result.detail));
  }

  /** Take an ended kept session off every list that has it (two saved machines can reach one
   *  account), without a new listing. */
  removeKept(keepId: string): void {
    for (const e of [...this.entries]) {
      if (!e.listing?.kept.some((k) => k.id === keepId)) continue;
      this.set(e.id, { listing: { ...e.listing, kept: e.listing.kept.filter((k) => k.id !== keepId) } });
    }
  }
}

// ---------------------------------------------------------------------------
// What tmux ran
// ---------------------------------------------------------------------------

/** The `$0` the launch gives its wrapper, so the words after it are the CLI and its flags. */
const WRAPPER_ARGV0 = "orrerix-run";

/** The program names a kept session may be read as. The catalog's, minus the custom entry. */
const KNOWN_CLIS: ReadonlySet<string> = new Set(AGENTS.filter((a) => a.id !== "custom").map((a) => a.command));

/** The CLI and, when it is on the line, the conversation id of a kept session, read from
 *  what tmux says it ran. tmux joins and quotes the words differently by version, so each
 *  word loses its quotes and backslashes. A program that is not one of the known names, or
 *  a line without the wrapper, reads as `null`: nothing is guessed. */
export function readStartCommand(command: string): { cli: string | null; sessionId: string | null } {
  const at = command.lastIndexOf(WRAPPER_ARGV0);
  if (at < 0) return { cli: null, sessionId: null };
  const words = command
    .slice(at + WRAPPER_ARGV0.length)
    .split(/\s+/)
    .map((w) => w.replace(/^["'\\]+|["'\\]+$/g, ""))
    .filter((w) => w !== "");
  const program = words[0]?.split("/").pop() ?? "";
  if (!KNOWN_CLIS.has(program)) return { cli: null, sessionId: null };
  let sessionId: string | null = null;
  for (let i = 1; i < words.length && sessionId === null; i++) {
    const word = words[i];
    const eq = word.indexOf("=");
    const flag = eq < 0 ? word : word.slice(0, eq);
    const resumes = flag === "--session-id" || flag === "--resume" || (program === "codex" && word === "resume");
    if (!resumes) continue;
    const value = eq < 0 ? words[i + 1] : word.slice(eq + 1);
    if (value !== undefined && REMOTE_ID_RE.test(value)) sessionId = value;
  }
  return { cli: program, sessionId };
}

/** Whether a History row of `cli` can be resumed by id on the machine: the CLIs that take an
 *  id on the command line, and the ones whose own resume form names one. */
export function isRemoteResumable(cli: string): boolean {
  return remoteCliTakesSessionId(cli) || isRemoteDiscoverable(cli);
}

/** Whether this row can be resumed. claude and pi look a conversation up under the folder they
 *  start in (pi would start a new one), so a row of theirs with no known folder cannot be.
 *  claude's project folder name is not decoded: it writes every separator as `-`, so the name
 *  does not give the folder back. */
export function canResume(cli: string, cwd: string): boolean {
  return isRemoteResumable(cli) && (cwd !== "" || !remoteCliTakesSessionId(cli));
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

/** What an open pane (live, dropped or restored) on a saved machine holds. It does not say
 *  which machine: two saved machines can reach one account, and keep ids and conversation ids
 *  are random, so an id alone names one session. */
export interface PaneRef {
  /** The pane's key, so the view can ask for it to be shown. */
  key: string;
  keepId: string | null;
  sessionId: string | null;
  /** Its ssh client is running. */
  live: boolean;
}

export interface KeptView {
  id: string;
  cli: string | null;
  sessionId: string | null;
  cwd: string;
  /** On this PC's clock; 0 when unknown. */
  createdMs: number;
  state: KeptWire["state"];
  /** The pane that holds this session, or null. */
  pane: PaneRef | null;
  /** A tmux client is attached and it is not a live pane of this app. */
  attachedElsewhere: boolean;
}

export interface HistoryView {
  cli: string;
  id: string;
  title: string;
  cwd: string;
  modifiedMs: number;
  resumable: boolean;
  /** The pane that runs this conversation, or null. */
  pane: PaneRef | null;
  /** The kept session that runs this conversation, or null. */
  kept: KeptView | null;
  /** A running kept session that may run it: a copilot or codex session whose tmux command
   *  names no conversation, in the same folder, started before the row last changed. */
  maybeKept: KeptView | null;
}

/** A moment on the machine's clock, as the same moment on this PC's. The two clocks may
 *  differ, so only the distance from the machine's own `now` is used. 0 when unknown. */
export function localMs(remoteSec: number, nowSec: number, receivedMs: number): number {
  if (remoteSec <= 0) return 0;
  if (nowSec <= 0) return remoteSec * 1000;
  return receivedMs - Math.max(0, nowSec - remoteSec) * 1000;
}

/** The pane to show for a row: a live one first. */
function paneFor(panes: readonly PaneRef[], match: (p: PaneRef) => boolean): PaneRef | null {
  return panes.find((p) => p.live && match(p)) ?? panes.find(match) ?? null;
}

export function keptViews(entry: MachineEntry, panes: readonly PaneRef[]): KeptView[] {
  const listing = entry.listing;
  if (!listing) return [];
  return listing.kept
    .filter((k) => KEEP_ID_PATTERN.test(k.id))
    .map((k) => {
      const pane = paneFor(panes, (p) => p.keepId === k.id);
      return {
        id: k.id,
        ...readStartCommand(k.startCommand),
        cwd: k.cwd,
        createdMs: localMs(k.createdSec, listing.nowSec, entry.receivedMs),
        state: k.state,
        pane,
        attachedElsewhere: k.attached > 0 && !pane?.live,
      };
    })
    .sort((a, b) => b.createdMs - a.createdMs);
}

export function historyViews(entry: MachineEntry, panes: readonly PaneRef[], kept: readonly KeptView[]): HistoryView[] {
  const listing = entry.listing;
  if (!listing) return [];
  return listing.history
    .filter((h) => REMOTE_ID_RE.test(h.id))
    .map((h) => {
      const modifiedMs = localMs(h.modifiedSec, listing.nowSec, entry.receivedMs);
      const own = kept.find((k) => k.cli === h.cli && k.sessionId === h.id) ?? null;
      return {
        cli: h.cli,
        id: h.id,
        title: h.title,
        cwd: h.cwd,
        modifiedMs,
        resumable: canResume(h.cli, h.cwd),
        pane: paneFor(panes, (p) => p.sessionId === h.id),
        kept: own,
        maybeKept: own ? null : (kept.find((k) => mayRun(k, h.cli, h.cwd, modifiedMs)) ?? null),
      };
    })
    .sort((a, b) => b.modifiedMs - a.modifiedMs);
}

/** Whether the unnamed running session `k` may be the one that writes a row. Errs towards
 *  yes (an unknown folder or start time matches): a wrong yes hides Resume, a wrong no starts
 *  a second agent on one conversation. */
function mayRun(k: KeptView, cli: string, cwd: string, modifiedMs: number): boolean {
  if (!isRemoteDiscoverable(cli) || k.cli !== cli || k.sessionId !== null || k.state === "ended") return false;
  const sameFolder = cwd === "" || k.cwd === "" || posixCwdKey(k.cwd) === posixCwdKey(cwd);
  return sameFolder && k.createdMs <= modifiedMs;
}

/** The filter box, over a remote row: the machine, the CLI, the title and the folder. */
export function remoteRowMatches(query: string, fields: readonly (string | null)[]): boolean {
  const q = query.trim().toLowerCase();
  return q === "" || fields.some((f) => f !== null && f.toLowerCase().includes(q));
}

// ---------------------------------------------------------------------------
// The launch a button runs
// ---------------------------------------------------------------------------

export type RemoteOpenTarget =
  | { kind: "attach"; row: KeptView }
  | { kind: "resume"; row: HistoryView };

/** The pane that already holds the row's session, or null. Attaching again would detach it
 *  (`attach -d`), and resuming again would start a second agent on one conversation. */
export function paneHolding(panes: readonly PaneRef[], target: RemoteOpenTarget): PaneRef | null {
  return paneFor(panes, (p) => (target.kind === "attach" ? p.keepId : p.sessionId) === target.row.id);
}

/** The program an attach names when tmux gave no known one. The attach never runs it: an
 *  attach-only launch attaches or ends. A shell, so no pane claims an agent it may not be. */
export const UNKNOWN_CLI_STAND_IN = "sh";

export interface RemoteOpenPlan {
  name: string;
  argv: string[];
  /** The conversation id the pane records, or null. */
  sessionId: string | null;
  keepId: string | null;
  cli: string;
  remote: SshRemoteLaunch;
}

export interface RemoteOpenMints {
  /** A new conversation id (never used by a resume or an attach, but the builder asks). */
  session: () => string;
  keep: () => string;
}

/** The pane that opens a row. `attach` only attaches: the session is there or the pane ends.
 *  `resume` resumes the conversation, in a kept session when the machine keeps them. */
export function planRemoteOpen(
  program: string,
  machine: SshProfile,
  target: RemoteOpenTarget,
  mints: RemoteOpenMints
): { ok: true; plan: RemoteOpenPlan } | { ok: false; error: string } {
  const row = target.row;
  if (target.kind === "resume") {
    if (!canResume(target.row.cli, target.row.cwd)) {
      return { ok: false, error: `This ${target.row.cli} session cannot be resumed on a remote machine.` };
    }
    if (target.row.kept || target.row.maybeKept) {
      return { ok: false, error: "A kept session may be running this conversation. Attach to it instead." };
    }
  }
  const cli = row.cli ?? UNKNOWN_CLI_STAND_IN;
  const remote: SshRemoteLaunch = { cli, flags: [], cwd: row.cwd || null };
  const attach = target.kind === "attach";
  const sessionId = target.kind === "attach" ? target.row.sessionId : target.row.id;
  try {
    const launch = sshReconnectArgv(program, machine, sessionId, mints.session, remote, {
      recordedId: target.kind === "attach" ? target.row.id : null,
      attachOnly: attach,
      mint: mints.keep,
    });
    const name =
      target.kind === "attach"
        ? `${row.cli ?? "kept session"} on ${machine.name}`
        : `${cli} on ${machine.name}: ${target.row.title}`.slice(0, 60);
    return { ok: true, plan: { name, argv: launch.argv, sessionId, keepId: launch.keepId, cli, remote } };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}
