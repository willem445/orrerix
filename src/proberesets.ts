// A leaf that tells the remote reads a HUMAN acted on a machine (#3953).
//
// A machine whose background ssh session was refused (a login that needs a prompt, a host
// key) is never retried on a timer. Only a person changes that, and these are the gestures
// that count: a Reconnect, a Start, a launch onto it, editing it, testing it. Each calls
// `resetProbe`; the hub (`remoteprobe.ts`) registers the one listener. A leaf with no
// imports, so the dialog, the power module and Reconnect can all call it without a cycle.

const listeners = new Set<(machineId: string) => void>();

/** Register a listener. The remote reads do, once. */
export function onProbeReset(fn: (machineId: string) => void): void {
  listeners.add(fn);
}

/** A human acted on this machine: let the remote reads try it again. */
export function resetProbe(machineId: string): void {
  for (const fn of listeners) fn(machineId);
}
