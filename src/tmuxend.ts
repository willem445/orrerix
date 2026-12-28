// Ending a kept remote session, and the once-per-machine plain-mode notice (#3980).
//
// The typed bridge to `remote_tmux_end` (`src-tauri/src/tmuxend.rs`). Like `remotexfer.ts`,
// this is the one place that names the command; everything else calls the functions here,
// which call the seam (`transport.ts`).
//
// `endKeptSession` has ONE caller: `Pane.dispose(true)`, the explicit close (a pane close,
// a tab close, Back to launcher). It never throws and never waits, because `dispose` must
// do neither. When the machine cannot be reached, the human is told the session is still
// running there, and the id joins an in-memory list for that machine. The next successful
// launch or Reconnect to the machine sends the list (`flushPendingEnds`). The list is not
// saved: whatever it misses, the sweep in `KEEP_SCRIPT` ends after `KEEP_SWEEP_DAYS`.
//
// Design note: docs/design/remote-session-keep.md.

import { invoke } from "./transport.ts";
import { hostArgsFor } from "./remoteprobe";
import { sshProfilesStore } from "./sshstore";
import { showToast } from "./toast";
import {
  KEEP_ID_PATTERN,
  KEEP_SWEEP_DAYS,
  plainKeepNotice,
  type KeepReport,
} from "./tmuxkeep.ts";

/** What one end call did. Mirrors `TmuxEndResult` in `src-tauri/src/tmuxend.rs`. */
export type TmuxEndResult =
  | { kind: "ended"; ended: string[]; gone: string[] }
  | { kind: "noTmux" }
  | { kind: "refused"; detail: string }
  | { kind: "failed"; detail: string }
  | { kind: "timedOut" }
  | { kind: "noSsh" };

/** End the kept sessions `ids` on the machine reached by `hostArgs`. Resolves with what
 *  happened; never rejects for a machine that answered badly (that is data). */
export const remoteTmuxEnd = (hostArgs: string[], ids: string[]): Promise<TmuxEndResult> =>
  invoke<TmuxEndResult>("remote_tmux_end", { hostArgs, ids });

/** The ids whose end did not reach their machine, per machine id. In memory only. */
const pending = new Map<string, Set<string>>();

function addPending(machineId: string, ids: readonly string[]): void {
  let set = pending.get(machineId);
  if (!set) {
    set = new Set();
    pending.set(machineId, set);
  }
  for (const id of ids) set.add(id);
}

/** How many ends are waiting for a machine. For tests and the docs' claims. */
export function pendingEndCount(machineId: string): number {
  return pending.get(machineId)?.size ?? 0;
}

/** Whether `result` covers `id`: it was ended, or it was already gone. */
export function endReached(result: TmuxEndResult, id: string): boolean {
  return result.kind === "ended" && (result.ended.includes(id) || result.gone.includes(id));
}

async function machineName(machineId: string): Promise<string> {
  const store = await sshProfilesStore.read().catch(() => null);
  return store?.profiles.find((p) => p.id === machineId)?.name ?? "The machine";
}

/** The toast for an end that did not reach the machine. One paragraph. */
export function endFailedText(machine: string): string {
  return (
    `${machine}: the agent session is still running there, because the machine could not be reached. ` +
    `Orrerix ends it at the next connection to this machine, or the machine's next kept launch ends ` +
    `it after ${KEEP_SWEEP_DAYS} days without a client.`
  );
}

/** End one kept session, fire-and-forget. Never throws, never waits. */
export function endKeptSession(machineId: string, id: string): void {
  if (!KEEP_ID_PATTERN.test(id)) return;
  void (async () => {
    let reached = false;
    try {
      const hostArgs = await hostArgsFor(machineId);
      if (hostArgs !== null) reached = endReached(await remoteTmuxEnd(hostArgs, [id]), id);
    } catch {
      reached = false;
    }
    if (reached) return;
    addPending(machineId, [id]);
    showToast(endFailedText(await machineName(machineId)), "info", undefined, { durationMs: 10_000, wrap: true });
  })().catch(() => {});
}

/** Send the ends that failed earlier for `machineId`, after a launch or Reconnect to it
 *  succeeded. Silent: an id that still does not reach the machine stays in the list. */
export function flushPendingEnds(machineId: string): void {
  const set = pending.get(machineId);
  if (!set || set.size === 0) return;
  const ids = [...set].slice(0, 16);
  for (const id of ids) set.delete(id);
  if (set.size === 0) pending.delete(machineId);
  void (async () => {
    let result: TmuxEndResult | null = null;
    try {
      const hostArgs = await hostArgsFor(machineId);
      if (hostArgs !== null) result = await remoteTmuxEnd(hostArgs, ids);
    } catch {
      result = null;
    }
    const missed = ids.filter((id) => result === null || !endReached(result, id));
    if (missed.length) addPending(machineId, missed);
  })().catch(() => {});
}

/** Machines that have already shown the plain-mode notice in this app run. */
const noticed = new Set<string>();

/** A keep report arrived from a pane on `machineId`. A launch that ran without tmux says
 *  so once per machine per app run; every other report is only recorded by the pane. */
export function noteKeepReport(machineId: string, report: KeepReport): void {
  if (report !== "plain-missing" && report !== "plain-old") return;
  if (noticed.has(machineId)) return;
  noticed.add(machineId);
  void machineName(machineId)
    .then((name) => showToast(plainKeepNotice(name, report), "info", undefined, { durationMs: 12_000, wrap: true }))
    .catch(() => {});
}
