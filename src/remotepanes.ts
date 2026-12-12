// The remote reads of the open SSH panes (#3953): the branch chip and session-id discovery.
// Runtime glue; every rule it applies is pure and tested (`remoteprobemodel.ts`,
// `remotesessions.ts`, `remoteprobehub.ts`). Validated by hand.
//
// WHAT THIS DOES, and what it never does:
//  - It reads a REMOTE folder's branch and a machine's copilot and codex session files, over
//    the background session of `remoteprobe.ts`. Nothing is asked of a local path, and the
//    pane's remote folder never reaches `cwdRaw`, `refreshDir`, `dirInfo`, `setGitWatch` or
//    a file API (CLAUDE.md, SSH pane exclusions).
//  - It never prompts. A machine that cannot be read silently shows no chip and discovers
//    no ids.
//  - It holds one session per machine while an SSH pane on it is open (`acquireProbe`), and
//    lets go when the last one closes; the hub closes the session 30 seconds later.
//
// ONE TIMER. A single interval walks the panes: it keeps the holds, re-reads each visible
// pane's branch (a `git checkout` shows within a tick) and looks for session ids. The
// interval runs only while the window is visible (`PollGate`, the repo's poll policy), and a
// pane that is not on screen is skipped. A folder change reads at once, without waiting for
// the tick.

import type { Pane } from "./pane";
import { PollGate, sharedVisibility } from "./pollgate";
import { acquireProbe, probeRead } from "./remoteprobe";
import {
  branchChip,
  branchProbeDue,
  parseBranch,
  parseLsDirs,
  parseNow,
  parseSessions,
  type BranchMemo,
  type RemoteSessionRow,
} from "./remoteprobemodel";
import { remoteLaunchedAt, setRemoteCwdListener, setRemotePaneGoneListener } from "./remotecwd";
import {
  clockSkewMs,
  isRemoteDiscoverable,
  planRemoteAdoptions,
  sinceSeconds,
  type RemoteDiscoverable,
  type RemotePaneForAdoption,
} from "./remotesessions";

/** How often the walk runs while the window is visible. */
export const REMOTE_TICK_MS = 15_000;

/** The same folder's branch is read again after this long. */
const BRANCH_INTERVAL_MS = 15_000;
/** A folder change is read at once, but no pane is read more often than this. */
const BRANCH_MIN_GAP_MS = 2_000;
/** A machine's session files are listed at most this often. */
const DISCOVERY_INTERVAL_MS = 20_000;
/** A pane that has had no session file in this long since its first input stops looking. */
const DISCOVERY_GIVE_UP_MS = 2 * 60 * 60_000;
/** The deadline of a branch or discovery read. */
const READ_MS = 12_000;

export interface RemotePanesHost {
  panes(): readonly Pane[];
  /** Save the layout after a session id was adopted. */
  persist(): void;
  /** Every session id already recorded on a pane, live or dormant. */
  claimed(): Set<string>;
}

/** A pane with an SSH connection that is open or opening. */
function holdsMachine(p: Pane): boolean {
  return p.isSshPane && p.sshProfile !== null && !p.isDormant && !p.exited && !p.disposed;
}

/** Whether the pane is on screen: its tab is shown and it has a box. */
function onScreen(p: Pane): boolean {
  return p.el.isConnected && p.el.getClientRects().length > 0;
}

/** The far-end CLI of a pane, lower case. */
function remoteCli(p: Pane): string | null {
  return (p.sshRemote?.cli ?? p.sshDefaultCli)?.toLowerCase() ?? null;
}

const holds = new Map<string, () => void>();
const memos = new WeakMap<Pane, BranchMemo>();
const lastDiscovery = new Map<string, number>();
const resolvedCwd = new Map<string, string>();
let running = false;
let host: RemotePanesHost | null = null;

/** Keep one hold per machine that has an SSH pane open, and none for one that has not. */
function syncHolds(): void {
  if (!host) return;
  const wanted = new Set<string>();
  for (const p of host.panes()) if (holdsMachine(p)) wanted.add(p.sshProfile!);
  for (const id of wanted) if (!holds.has(id)) holds.set(id, acquireProbe(id));
  for (const [id, release] of [...holds]) {
    if (wanted.has(id)) continue;
    release();
    holds.delete(id);
    lastDiscovery.delete(id);
    for (const key of [...resolvedCwd.keys()]) if (key.startsWith(`${id}\u0000`)) resolvedCwd.delete(key);
  }
}

async function readBranch(p: Pane): Promise<void> {
  const machine = p.sshProfile;
  const cwd = p.remoteCwd;
  if (!machine || cwd === null || !holdsMachine(p)) return;
  const now = Date.now();
  if (!branchProbeDue(memos.get(p), cwd, now, BRANCH_INTERVAL_MS, BRANCH_MIN_GAP_MS)) return;
  memos.set(p, { at: now, cwd });
  syncHolds();
  const r = await probeRead(machine, "git-branch", cwd, READ_MS);
  // The pane may have closed or moved on while the machine answered.
  if (p.disposed || p.remoteCwd !== cwd) return;
  if (r.ok) {
    const chip = branchChip(parseBranch(r.lines));
    p.setRemoteBranch(chip.label, chip.tip);
  } else if (r.reason === "unavailable") {
    p.setRemoteBranch(null, null);
  }
}

/** The panes that could learn a session id: a copilot or codex pane on a machine, with no
 *  id, typed into, with a known folder, past the point of giving up. */
function discoveryCandidates(panes: readonly Pane[], now: number): Pane[] {
  return panes.filter(
    (p) =>
      holdsMachine(p) &&
      p.ptyId !== null &&
      isRemoteDiscoverable(remoteCli(p)) &&
      p.sessionId === null &&
      p.remoteCwd !== null &&
      p.firstInputAt !== null &&
      now - p.firstInputAt < DISCOVERY_GIVE_UP_MS
  );
}

/** The absolute folder of a pane, asking the machine to resolve a `~` or a relative form. */
async function absoluteCwd(machine: string, cwd: string): Promise<string | null> {
  if (cwd.startsWith("/")) return cwd;
  const key = `${machine}\u0000${cwd}`;
  const known = resolvedCwd.get(key);
  if (known !== undefined) return known;
  const r = await probeRead(machine, "ls-dirs", cwd, READ_MS);
  if (!r.ok) return null;
  const path = parseLsDirs(r.lines).path;
  if (path !== null) resolvedCwd.set(key, path);
  return path;
}

async function discoverIds(): Promise<void> {
  if (!host) return;
  const now = Date.now();
  const byMachine = new Map<string, Pane[]>();
  for (const p of discoveryCandidates(host.panes(), now)) {
    const list = byMachine.get(p.sshProfile!) ?? [];
    list.push(p);
    byMachine.set(p.sshProfile!, list);
  }
  for (const [machine, panes] of byMachine) {
    if (now - (lastDiscovery.get(machine) ?? 0) < DISCOVERY_INTERVAL_MS) continue;
    lastDiscovery.set(machine, now);
    const sent = Date.now();
    const clockRead = await probeRead(machine, "now", "", READ_MS);
    const received = Date.now();
    if (!clockRead.ok) continue;
    const remoteSec = parseNow(clockRead.lines);
    if (remoteSec === null) continue;
    const skew = clockSkewMs(remoteSec, sent, received);
    const keyed = new Map<string, Pane>();
    const forPlan: RemotePaneForAdoption[] = [];
    for (const p of panes) {
      const cwd = await absoluteCwd(machine, p.remoteCwd!);
      if (cwd === null || p.firstInputAt === null) continue;
      const key = String(p.ptyId);
      keyed.set(key, p);
      // The process start, not the first input: copilot makes its session when it starts.
      const startedAt = remoteLaunchedAt(p) ?? p.firstInputAt;
      forPlan.push({ key, cli: remoteCli(p) as RemoteDiscoverable, cwd, startedAt });
    }
    const since = sinceSeconds(forPlan, skew);
    if (since === null) continue;
    const rows: Record<RemoteDiscoverable, RemoteSessionRow[]> = { copilot: [], codex: [] };
    for (const cli of new Set(forPlan.map((p) => p.cli))) {
      const r = await probeRead(machine, "sessions", `${cli} ${since}`, READ_MS);
      if (r.ok) rows[cli] = parseSessions(r.lines);
    }
    const adoptions = planRemoteAdoptions(forPlan, rows, host.claimed(), skew);
    let adopted = false;
    for (const a of adoptions) {
      const pane = keyed.get(a.key);
      // Still the same pane, still without an id: another pass may have given it one.
      if (pane && !pane.disposed && pane.sessionId === null) {
        pane.adoptSessionId(a.sessionId);
        adopted = true;
      }
    }
    if (adopted) host.persist();
  }
}

async function tick(): Promise<void> {
  if (running || !host) return;
  running = true;
  try {
    syncHolds();
    const live = host.panes().filter(holdsMachine);
    for (const p of live) if (onScreen(p)) await readBranch(p);
    await discoverIds();
  } catch {
    // A read that threw is a read that did not happen. The next tick tries again.
  } finally {
    running = false;
  }
}

/** Start the remote reads. Called once, after the first panes exist. */
export function startRemotePanes(h: RemotePanesHost): void {
  if (host) return;
  host = h;
  setRemoteCwdListener<Pane>((p) => void readBranch(p));
  // A closed pane lets its machine go now: the tick below does not run in a hidden window.
  setRemotePaneGoneListener(() => syncHolds());
  let timer: number | undefined;
  const gate = new PollGate(
    {
      arm: () => {
        window.clearInterval(timer);
        timer = window.setInterval(() => void tick(), REMOTE_TICK_MS);
      },
      disarm: () => window.clearInterval(timer),
      refresh: () => void tick(),
    },
    { visibility: sharedVisibility() }
  );
  gate.enable();
}
