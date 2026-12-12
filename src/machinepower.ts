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
  IdleTracker,
  commandSucceeded,
  describeCommandFailure,
  normalizeStatus,
  prepareMachine,
  stageText,
  type MachineCommandResult,
  type MachineStatus,
  type PrepareResult,
  type PrepareStage,
} from "./machinepowermodel";
import { statusWordsFor } from "./machinepresets";
import { runMachineCommand, sshTestConnection } from "./pty";
import type { SshProfile } from "./sshprofile";
import { sshProfilesStore } from "./sshstore";
import { hideToast, showToast } from "./toast";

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
}

let allPanes: () => readonly PaneOnMachine[] = () => [];

/** How many live panes are open on a machine, across every tab. */
export function livePanesOnMachine(machineId: string): number {
  return allPanes().filter((p) => p.sshProfile === machineId && !p.isDormant && !p.exited && p.ptyId !== null).length;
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
export async function prepareMachineForLaunch(machine: SshProfile, ui: PrepareUi = {}): Promise<PrepareResult> {
  if (!machine.powerStatus && !machine.resolveHost) return { ok: true, machine, started: false };
  let cancelled = false;
  let shown = false;
  const isCancelled = (): boolean => cancelled;
  const progress = (stage: PrepareStage): void => {
    if (cancelled || stage.kind === "ready") return;
    const text = stageText(stage, machine.name);
    shown = true;
    ui.onProgress?.(text);
    // A start can take minutes, so the toast outlives the default five seconds. It is
    // replaced by the next stage, and cleared below.
    showToast(text, "info", { label: "Cancel", run: () => (cancelled = true) }, { durationMs: 600_000 });
  };
  try {
    return await prepareMachine(machine, {
      now: () => Date.now(),
      sleep: (ms) => cancellableSleep(ms, isCancelled),
      run: (argv, timeoutMs) => run(argv, timeoutMs),
      testSsh: async (p) => {
        try {
          return await sshTestConnection(machineTestArgs(p));
        } catch (err) {
          return { kind: "failed", detail: err instanceof Error ? err.message : String(err) };
        }
      },
      progress,
      isCancelled,
    });
  } finally {
    if (shown) hideToast();
  }
}

// ---------------------------------------------------------------------------
// The idle watch
// ---------------------------------------------------------------------------

const tracker = new IdleTracker();
let watching = false;
let ticking = false;

async function idleTick(): Promise<void> {
  if (ticking) return;
  ticking = true;
  try {
    const store = await sshProfilesStore.read();
    if (!store) return;
    const machines = store.profiles.map((p) => ({ id: p.id, idleStopMinutes: p.idleStopMinutes, canStop: !!p.powerStop }));
    for (const action of tracker.tick(Date.now(), machines, livePanesOnMachine)) {
      const p = store.profiles.find((m) => m.id === action.id);
      if (!p) continue;
      if (action.kind === "warn") {
        showToast(
          `${p.name} has had no open panes for ${action.minutes} minutes. It will be stopped in ${Math.round(action.graceMs / 1000)} seconds.`,
          "info",
          { label: "Keep running", run: () => tracker.keepRunning(p.id, Date.now()) },
          { durationMs: action.graceMs, wrap: true }
        );
        continue;
      }
      // A machine that already stopped needs no second stop. A status that cannot be read
      // does not hold a stop back: the limit was the human's own setting.
      if (p.powerStatus) {
        const status = await readMachineStatus(p);
        if (status === "stopped" || status === "stopping") continue;
      }
      const outcome = await stopMachine(p);
      showToast(
        outcome.ok ? `${p.name} was stopped: no panes for ${p.idleStopMinutes ?? "?"} minutes.` : outcome.message,
        outcome.ok ? "info" : "error",
        undefined,
        { durationMs: 8000, wrap: true }
      );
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
