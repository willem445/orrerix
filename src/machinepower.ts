// Machine power at runtime (#3952, step 3 of #3949): the thin layer that runs the pure
// rules of `machinepowermodel.ts` against the real runner, the real clock, the toast and
// the open panes. Everything it decides lives in the model and is tested there; what is
// left here is wiring that is validated by hand.
//
// Four jobs:
//
//  1. `prepareMachineForLaunch` — before a Run on launch or a Reconnect, start the machine
//     if it is stopped, wait for ssh, and resolve its current host. Progress is a toast
//     with a Cancel button; the form's own button label follows it when the launcher asks.
//  2. `readMachineStatus`, `startMachine`, `stopMachine` — the Remote machines dialog's
//     status chip and Start/Stop button.
//  3. `startMachinePower` — the idle-stop watch: one interval, started once. It counts
//     live panes per machine and asks `IdleTracker` what to do.
//  4. The live-pane count itself, which the dialog also reads to warn before a Stop.
//
// THE RUNNER IS THE BACKEND'S, AND IT KNOWS NO CLOUD. Every command here is an argv from
// the machine's profile. Nothing in this file names a cloud CLI. Nothing is logged: not an
// argv, not an output.

import { machineTestArgs } from "./machinesmodel";
import {
  DEFAULT_PREPARE_LIMITS,
  IDLE_GRACE_MS,
  IdleTracker,
  commandSucceeded,
  idleWarningText,
  runIdleStop,
  describeCommandFailure,
  normalizeStatus,
  prepareMachine,
  stageText,
  type MachineCommandResult,
  type MachineStatus,
  type PrepareOptions,
  type PrepareResult,
  type PrepareStage,
} from "./machinepowermodel";
import { statusWordsFor } from "./machinepresets";
import { resetProbe } from "./proberesets";
import { runMachineCommand, sshTestConnection } from "./pty";
import type { SshProfile } from "./sshprofile";
import { sshProfilesStore } from "./sshstore";
import { hideToast, showToast, toastShowing } from "./toast";

/** How often the idle watch looks. The rule counts from the first look that sees the
 *  machine empty, so a limit can run up to one interval late. */
export const IDLE_TICK_MS = 60_000;

/** The deadline of a stop, a status read or a resolve, and of a start. The backend
 *  clamps to its own range as well. */
const QUERY_TIMEOUT_MS = DEFAULT_PREPARE_LIMITS.queryTimeoutMs;
const START_TIMEOUT_MS = DEFAULT_PREPARE_LIMITS.startTimeoutMs;
const STOP_TIMEOUT_MS = 180_000;

/** What a pane must show for the idle rule and the Stop warning to count it. A
 *  structural type, so this module needs no import of the pane. A dormant pane (a
 *  restored card nobody has reconnected) and an exited one hold no connection. */
export interface PaneOnMachine {
  sshProfile: string | null;
  isDormant: boolean;
  exited: boolean;
  ptyId: number | null;
  /** The kept tmux session the pane runs in, and its machine, or null (#3980). Read from
   *  the ids this app set, so a dormant pane counts too. */
  keptSession: { machine: string; id: string } | null;
}

let allPanes: () => readonly PaneOnMachine[] = () => [];

/** How many live panes are open on a machine, across every tab. */
export function livePanesOnMachine(machineId: string): number {
  return allPanes().filter((p) => p.sshProfile === machineId && !p.isDormant && !p.exited && p.ptyId !== null).length;
}

/** How many panes may have a kept agent session on a machine (#3980), connected or not.
 *  A detached session does not hold the machine up (it is not a connected pane), so the
 *  idle warning and the Stop question name this count instead of staying silent. */
export function keptSessionsOnMachine(machineId: string): number {
  return allPanes().filter((p) => p.keptSession?.machine === machineId).length;
}

/** Launches and Reconnects in flight per machine. They have no pane yet while they start
 *  the machine and resolve its host, and the idle rule must count them as use. */
const preparing = new Map<string, number>();

/** What keeps a machine from being stopped for idleness: a live pane or a launch in flight. */
export function machineInUse(machineId: string): number {
  return livePanesOnMachine(machineId) + (preparing.get(machineId) ?? 0);
}

// The host each machine's resolve command last gave, in memory only. A later step's probes
// may read it instead of running a cloud CLI again. It is never written to the profile, and
// a stop or a failed launch drops it, because a stopped machine's address can be recycled.
const resolvedHosts = new Map<string, { host: string; resolvedAt: number }>();

/** The last resolved host of a machine, or null once it has been stopped or a launch to it
 *  failed. `resolvedAt` is a `Date.now()` value, so the caller decides how fresh is fresh. */
export function resolvedHostOf(machineId: string): { host: string; resolvedAt: number } | null {
  return resolvedHosts.get(machineId) ?? null;
}

export function invalidateResolvedHost(machineId: string): void {
  resolvedHosts.delete(machineId);
}

// ---------------------------------------------------------------------------
// One command
// ---------------------------------------------------------------------------

/** Run one command; the backend's refusal to run it comes back as data, never a throw. */
async function run(argv: readonly string[], timeoutMs: number): Promise<MachineCommandResult> {
  try {
    return await runMachineCommand([...argv], timeoutMs);
  } catch (err) {
    return { kind: "failed", detail: err instanceof Error ? err.message : String(err) };
  }
}

/** One power command per machine at a time. A second click while one runs is told so
 *  rather than run beside it. */
const busy = new Set<string>();

export const POWER_BUSY = "A power command is already running for this machine. Wait for it to finish.";

async function exclusive<T>(id: string, work: () => Promise<T>, whenBusy: T): Promise<T> {
  if (busy.has(id)) return whenBusy;
  busy.add(id);
  try {
    return await work();
  } finally {
    busy.delete(id);
  }
}

/** The machine's state, from its status command. `unknown` when it has none, or it
 *  failed, or its output is not one orrerix reads. */
export async function readMachineStatus(p: SshProfile): Promise<MachineStatus> {
  if (!p.powerStatus) return "unknown";
  return normalizeStatus(await run(p.powerStatus, QUERY_TIMEOUT_MS), statusWordsFor(p.powerPreset));
}

export interface PowerOutcome {
  ok: boolean;
  /** One sentence for the human. */
  message: string;
}

/** Run the start command and report. The command returning is not the machine being
 *  ready: the caller reads the status after it. */
export function startMachine(p: SshProfile): Promise<PowerOutcome> {
  resetProbe(p.id); // a human acted on this machine (#3953)
  const command = p.powerStart;
  if (!command) return Promise.resolve({ ok: false, message: "This machine has no start command." });
  return exclusive(
    p.id,
    async () => {
      const r = await run(command, START_TIMEOUT_MS);
      return commandSucceeded(r)
        ? { ok: true, message: `Start sent to ${p.name}. It can take a minute or two to come up.` }
        : { ok: false, message: describeCommandFailure("start", r) };
    },
    { ok: false, message: POWER_BUSY }
  );
}

/** Run the stop command and report. */
export function stopMachine(p: SshProfile): Promise<PowerOutcome> {
  const command = p.powerStop;
  if (!command) return Promise.resolve({ ok: false, message: "This machine has no stop command." });
  return exclusive(
    p.id,
    async () => {
      invalidateResolvedHost(p.id);
      const r = await run(command, STOP_TIMEOUT_MS);
      return commandSucceeded(r)
        ? { ok: true, message: `Stop sent to ${p.name}.` }
        : { ok: false, message: describeCommandFailure("stop", r) };
    },
    { ok: false, message: POWER_BUSY }
  );
}

// ---------------------------------------------------------------------------
// A launch
// ---------------------------------------------------------------------------

/** A wait that ends early when `cancelled()` turns true, so a Cancel is felt at once
 *  and not at the end of a ten-second backoff. */
async function cancellableSleep(ms: number, cancelled: () => boolean): Promise<void> {
  const end = Date.now() + ms;
  while (!cancelled() && Date.now() < end) {
    await new Promise((resolve) => setTimeout(resolve, Math.min(300, Math.max(0, end - Date.now()))));
  }
}

export interface PrepareUi {
  /** The progress line, as it changes. The launcher puts it on its Create button. */
  onProgress?: (text: string) => void;
}

/** Get `machine` ready for a launch (see `prepareMachine`), showing progress in a toast
 *  that carries a Cancel button. A machine with no power config returns at once and shows
 *  nothing. The caller shows a refusal: this clears its own toast on every ending. */
export async function prepareMachineForLaunch(
  machine: SshProfile,
  ui: PrepareUi = {},
  opts: PrepareOptions = {}
): Promise<PrepareResult> {
  resetProbe(machine.id); // a launch is a human acting on this machine (#3953)
  if (!machine.powerStatus && !machine.resolveHost) return { ok: true, machine, started: false };
  let cancelled = false;
  let shown = false;
  const isCancelled = (): boolean => cancelled;
  const owner = `prepare:${machine.id}`;
  // From now on the machine is in use, and a pending idle stop is called off.
  preparing.set(machine.id, (preparing.get(machine.id) ?? 0) + 1);
  tracker.keepRunning(machine.id, Date.now());
  dropWarned(machine.id);
  // The start command shares the stop command's exclusivity: they never overlap.
  const exclusiveRun = async (argv: string[], timeoutMs: number, role?: "start"): Promise<MachineCommandResult> => {
    if (role !== "start") return run(argv, timeoutMs);
    while (busy.has(machine.id)) await new Promise((resolve) => setTimeout(resolve, 500));
    return exclusive(machine.id, () => run(argv, timeoutMs), { kind: "failed", detail: POWER_BUSY } as MachineCommandResult);
  };
  const progress = (stage: PrepareStage): void => {
    if (cancelled || stage.kind === "ready") return;
    const text = stageText(stage, machine.name);
    shown = true;
    ui.onProgress?.(text);
    // A start can take minutes, so the toast outlives the default five seconds. It is
    // replaced by the next stage, and cleared below.
    showToast(text, "info", { label: "Cancel", run: () => (cancelled = true) }, { durationMs: 600_000, owner });
  };
  try {
    const result = await prepareMachine(machine, {
      now: () => Date.now(),
      sleep: (ms) => cancellableSleep(ms, isCancelled),
      run: exclusiveRun,
      testSsh: async (p) => {
        try {
          return await sshTestConnection(machineTestArgs(p));
        } catch (err) {
          return { kind: "failed", detail: err instanceof Error ? err.message : String(err) };
        }
      },
      progress,
      isCancelled,
    }, undefined, opts);
    if (result.ok && result.host) resolvedHosts.set(machine.id, { host: result.host, resolvedAt: Date.now() });
    if (!result.ok) invalidateResolvedHost(machine.id);
    return result;
  } finally {
    if (shown) hideToast(owner);
    const left = (preparing.get(machine.id) ?? 1) - 1;
    if (left > 0) preparing.set(machine.id, left);
    else preparing.delete(machine.id);
    // A pane that opens from this launch counts from now on; the clock restarts either way.
    tracker.keepRunning(machine.id, Date.now());
  }
}

// ---------------------------------------------------------------------------
// The idle watch
// ---------------------------------------------------------------------------

const tracker = new IdleTracker();
let watching = false;
let ticking = false;

/** The one owner of the idle warning toast. */
const WARN_OWNER = "idle-warning";

/** Machines whose warning is on screen, by id. ONE toast lists them all: the toast is a
 *  single slot, so a toast per machine would replace its neighbour. */
const warned = new Map<string, { id: string; name: string; minutes: number }>();

function dropWarned(id: string): void {
  if (warned.delete(id) && warned.size === 0) hideToast(WARN_OWNER);
}

function showWarning(graceMs: number): void {
  if (warned.size === 0) return;
  const entries = [...warned.values()].map((w) => ({ name: w.name, minutes: w.minutes, kept: keptSessionsOnMachine(w.id) }));
  showToast(
    idleWarningText(entries, graceMs),
    "info",
    {
      label: "Keep running",
      run: () => {
        for (const id of warned.keys()) tracker.keepRunning(id, Date.now());
        warned.clear();
      },
    },
    // Longer than the grace by a margin, so the stop tick one grace later still finds it up.
    { durationMs: graceMs + WARN_MARGIN_MS, wrap: true, owner: WARN_OWNER }
  );
}

/** The slack between the grace and the toast's end. A tick is up to a few seconds late. */
const WARN_MARGIN_MS = 20_000;

async function idleTick(): Promise<void> {
  if (ticking) return;
  ticking = true;
  try {
    const store = await sshProfilesStore.read();
    if (!store) return;
    const machines = store.profiles.map((p) => ({ id: p.id, idleStopMinutes: p.idleStopMinutes, canStop: !!p.powerStop }));
    const actions = tracker.tick(Date.now(), machines, machineInUse);
    // A machine whose warning the tracker has since called off (a pane opened) is no longer listed.
    const stopping = new Set(actions.filter((a) => a.kind === "stop").map((a) => a.id));
    const before = warned.size;
    for (const id of [...warned.keys()]) if (!tracker.isWarned(id) && !stopping.has(id)) warned.delete(id);
    if (warned.size < before) {
      if (warned.size === 0) hideToast(WARN_OWNER);
      else showWarning(IDLE_GRACE_MS);
    }
    let graceMs = 0;
    for (const action of actions) {
      const p = store.profiles.find((m) => m.id === action.id);
      if (!p) continue;
      if (action.kind === "warn") {
        warned.set(p.id, { id: p.id, name: p.name, minutes: action.minutes });
        graceMs = action.graceMs;
      }
    }
    if (graceMs > 0) showWarning(graceMs);
    // Read once, before any stop: a stop's own result toast would replace the warning for the next machine.
    const warningUp = toastShowing(WARN_OWNER);
    for (const action of actions) {
      if (action.kind !== "stop") continue;
      const p = store.profiles.find((m) => m.id === action.id);
      if (!p) continue;
      // The human may never have seen the warning: another toast replaced it, or they
      // dismissed it. Warn again and give one more grace instead of stopping.
      if (!warningUp) {
        tracker.rewarn(p.id, Date.now());
        warned.set(p.id, { id: p.id, name: p.name, minutes: p.idleStopMinutes ?? 0 });
        showWarning(IDLE_GRACE_MS);
        continue;
      }
      dropWarned(p.id);
      const result = await runIdleStop({
        inUse: () => machineInUse(p.id),
        hasStatus: !!p.powerStatus,
        status: () => readMachineStatus(p),
        stop: () => stopMachine(p),
      });
      if (result.kind === "stopped" || result.kind === "failed") {
        showToast(
          result.kind === "stopped" ? `${p.name} was stopped: no panes for ${p.idleStopMinutes ?? "?"} minutes.` : result.message,
          result.kind === "stopped" ? "info" : "error",
          undefined,
          { durationMs: 8000, wrap: true }
        );
      }
    }
  } finally {
    ticking = false;
  }
}

/** Start the idle watch, once, over the window's panes. One line in `main.ts`. */
export function startMachinePower(panes: () => readonly PaneOnMachine[]): void {
  allPanes = panes;
  if (watching) return;
  watching = true;
  window.setInterval(() => void idleTick(), IDLE_TICK_MS);
}
