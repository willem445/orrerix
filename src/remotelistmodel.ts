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
import { openFailureIsTransient, REMOTE_ID_RE } from "./remoteprobemodel.ts";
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

export type MachinePhase = "loading" | "ready" | "off" | "noAddress" | "error";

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
}

export interface RemoteListIo {
  /** The saved machines, or null when the file could not be read. */
  machines(): Promise<SshProfile[] | null>;
  /** The machine's power state; `unknown` when it has no status command. Never starts it. */
  status(machine: SshProfile): Promise<MachineStatus>;
  /** The `ssh` host arguments, or null when the machine has no address to use. */
  hostArgs(machineId: string): Promise<string[] | null>;
  list(hostArgs: string[]): Promise<RemoteListResult>;
  now(): number;
}

export const MACHINES_UNREADABLE = "Could not read your saved SSH connections.";
const OFF_NOTE = "off";
const NO_ADDRESS_NOTE = "no address yet. Open a pane on this machine first.";
const TIMED_OUT_NOTE = "did not answer in time.";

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

  /** Read the machines and list each one. `force` is the Refresh button: it also retries a
   *  machine whose login was refused. A machine already being listed is not listed twice.
   *  Resolves when every listing has answered; never rejects. */
  async refresh(force: boolean): Promise<void> {
    const profiles = await this.io.machines().catch(() => null);
    if (profiles === null) {
      this.error = MACHINES_UNREADABLE;
      this.changed();
      return;
    }
    this.error = "";
    const machines = listableMachines(profiles);
    this.entries = machines.map((p) => {
      const old = this.entry(p.id);
      if (old) return { ...old, name: p.name };
      return { id: p.id, name: p.name, phase: "loading", note: "", listing: null, receivedMs: 0, quiet: false };
    });
    this.changed();
    await Promise.all(machines.map((p) => this.one(p, force)));
  }

  private one(machine: SshProfile, force: boolean): Promise<void> {
    const running = this.inflight.get(machine.id);
    if (running) return running;
    const current = this.entry(machine.id);
    if (current?.quiet && !force) return Promise.resolve();
    const work = this.list(machine)
      .catch((err) => this.set(machine.id, { phase: "error", note: String(err) }))
      .finally(() => this.inflight.delete(machine.id));
    this.inflight.set(machine.id, work);
    return work;
  }

  private set(id: string, patch: Partial<MachineEntry>): void {
    const i = this.entries.findIndex((e) => e.id === id);
    // A machine deleted while its listing ran keeps no entry.
    if (i < 0) return;
    this.entries[i] = { ...this.entries[i], ...patch };
    this.changed();
  }

  private async list(machine: SshProfile): Promise<void> {
    this.set(machine.id, { phase: "loading", note: "" });
    const status = await this.io.status(machine);
    if (status === "stopped" || status === "stopping" || status === "starting") {
      // Nothing runs on a machine that is not up, so old rows would be wrong.
      this.set(machine.id, { phase: "off", note: status === "starting" ? "starting" : OFF_NOTE, listing: null });
      return;
    }
    const hostArgs = await this.io.hostArgs(machine.id);
    if (hostArgs === null) {
      this.set(machine.id, { phase: "noAddress", note: NO_ADDRESS_NOTE, listing: null });
      return;
    }
    const result = await this.io.list(hostArgs);
    switch (result.kind) {
      case "listed": {
        const { kind: _kind, ...listing } = result;
        this.set(machine.id, { phase: "ready", note: "", listing, receivedMs: this.io.now(), quiet: false });
        return;
      }
      case "failed":
        this.set(machine.id, {
          phase: "error",
          note: result.detail,
          listing: null,
          quiet: !openFailureIsTransient(result.detail),
        });
        return;
      case "timedOut":
        this.set(machine.id, { phase: "error", note: TIMED_OUT_NOTE, listing: null });
        return;
      case "noSsh":
        this.set(machine.id, { phase: "error", note: SSH_NO_CLIENT, listing: null });
        return;
      case "refused":
        this.set(machine.id, { phase: "error", note: result.detail, listing: null });
        return;
    }
  }

  /** Take an ended kept session off its machine's list without a new listing. */
  removeKept(machineId: string, keepId: string): void {
    const e = this.entry(machineId);
    if (!e?.listing) return;
    this.set(machineId, { listing: { ...e.listing, kept: e.listing.kept.filter((k) => k.id !== keepId) } });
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

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

/** What an open pane (live, dropped or restored) says about the machine it is on. */
export interface PaneRef {
  /** The pane's key, so the view can ask for it to be shown. */
  key: string;
  machine: string;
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
}

/** A moment on the machine's clock, as the same moment on this PC's. The two clocks may
 *  differ, so only the distance from the machine's own `now` is used. 0 when unknown. */
export function localMs(remoteSec: number, nowSec: number, receivedMs: number): number {
  if (remoteSec <= 0) return 0;
  if (nowSec <= 0) return remoteSec * 1000;
  return receivedMs - Math.max(0, nowSec - remoteSec) * 1000;
}

/** The pane to show for one machine's row: a live one first. */
function paneFor(panes: readonly PaneRef[], match: (p: PaneRef) => boolean): PaneRef | null {
  return panes.find((p) => p.live && match(p)) ?? panes.find(match) ?? null;
}

export function keptViews(entry: MachineEntry, panes: readonly PaneRef[]): KeptView[] {
  const listing = entry.listing;
  if (!listing) return [];
  return listing.kept
    .filter((k) => KEEP_ID_PATTERN.test(k.id))
    .map((k) => {
      const pane = paneFor(panes, (p) => p.machine === entry.id && p.keepId === k.id);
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
    .map((h) => ({
      cli: h.cli,
      id: h.id,
      title: h.title,
      cwd: h.cwd,
      modifiedMs: localMs(h.modifiedSec, listing.nowSec, entry.receivedMs),
      resumable: isRemoteResumable(h.cli),
      pane: paneFor(panes, (p) => p.machine === entry.id && p.sessionId === h.id),
      kept: kept.find((k) => k.cli === h.cli && k.sessionId === h.id) ?? null,
    }))
    .sort((a, b) => b.modifiedMs - a.modifiedMs);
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
  if (target.kind === "resume" && !isRemoteResumable(target.row.cli)) {
    return { ok: false, error: `${target.row.cli} sessions cannot be resumed by id on a remote machine.` };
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
