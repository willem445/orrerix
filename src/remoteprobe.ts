// The real I/O under the remote reads (#3953): the hub of `remoteprobehub.ts` wired to the
// backend commands, the window clock and the saved machines. Everything it decides lives in
// the pure modules and is tested there; what is left is wiring that is validated by hand.
//
// Nothing here prompts. A machine that needs a password or an unlocked key fails to open
// (the backend sets BatchMode) and the hub keeps it quiet until a human acts on it. Nothing
// is logged: not a path, not a reply.

import { resolvedHostOf } from "./machinepower";
import { remoteProbeClose, remoteProbeOpen, remoteProbeRequest } from "./pty";
import { onProbeReset } from "./proberesets";
import { ProbeHub, type ProbeClock, type ProbeIo, type ProbeRead } from "./remoteprobehub";
import { probeHostArgs } from "./remoteprobehost";
import type { ProbeOp } from "./remoteprobemodel";
import { sshProfilesStore } from "./sshstore";

/** The ssh host arguments of a machine, from the stored machine as it is NOW and the address
 *  its last launch resolved (`probeHostArgs` has the rules). Null when the machine is gone or
 *  has no address to use. */
export async function hostArgsFor(machineId: string): Promise<string[] | null> {
  const store = await sshProfilesStore.read();
  const profile = store?.profiles.find((p) => p.id === machineId);
  if (!profile) return null;
  return probeHostArgs(profile, resolvedHostOf(machineId)?.host ?? null);
}

const io: ProbeIo = {
  open: (id, args) => remoteProbeOpen(id, args),
  request: (id, op, arg, timeoutMs) => remoteProbeRequest(id, op, arg, timeoutMs),
  close: (id) => remoteProbeClose(id),
};

const clock: ProbeClock = {
  now: () => Date.now(),
  setTimer: (fn, ms) => window.setTimeout(fn, ms),
  clearTimer: (h) => window.clearTimeout(h as number),
};

const hub = new ProbeHub(io, clock, hostArgsFor);
onProbeReset((id) => hub.reset(id));

/** Hold a machine's session for as long as something needs it. Returns the release. With
 *  `alive`, the hold is also dropped once it returns false (a form that was removed). */
export const acquireProbe = (machineId: string, alive?: () => boolean): (() => void) =>
  hub.acquire(machineId, alive);

/** One read on a machine's session. Needs a hold (`acquireProbe`). Never throws. */
export const probeRead = (machineId: string, op: ProbeOp, arg: string, timeoutMs?: number): Promise<ProbeRead> =>
  hub.read(machineId, op, arg, timeoutMs);
