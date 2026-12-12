// The real I/O under the remote reads (#3953): the hub of `remoteprobehub.ts` wired to the
// backend commands, the window clock and the saved machines. Everything it decides lives in
// the pure modules and is tested there; what is left is wiring that is validated by hand.
//
// Nothing here prompts. A machine that needs a password or an unlocked key fails to open
// (the backend sets BatchMode) and the hub keeps it quiet for a while. Nothing is logged:
// not a path, not a reply.

import { resolvedHostOf } from "./machinepower";
import { rewriteDestination } from "./machinepowermodel";
import { sshLaunchParams } from "./panesetup";
import { remoteProbeClose, remoteProbeOpen, remoteProbeRequest } from "./pty";
import { ProbeHub, type ProbeClock, type ProbeIo, type ProbeRead } from "./remoteprobehub";
import type { ProbeOp } from "./remoteprobemodel";
import { sshProbeArgs } from "./sshcommand";
import { sshProfilesStore } from "./sshstore";

/** How long a resolved host (the address a cloud machine had when it last started) is
 *  trusted for a read. The launch step resolved it moments before; a stop drops it. */
export const RESOLVED_HOST_FRESH_MS = 30 * 60_000;

/** The ssh host arguments of a machine, from the stored machine as it is NOW, with its
 *  freshly resolved address when there is one. Null when the machine is gone or its
 *  arguments are refused. */
async function hostArgsFor(machineId: string): Promise<string[] | null> {
  const store = await sshProfilesStore.read();
  const profile = store?.profiles.find((p) => p.id === machineId);
  if (!profile) return null;
  let machine = profile;
  const resolved = resolvedHostOf(machineId);
  if (resolved && Date.now() - resolved.resolvedAt < RESOLVED_HOST_FRESH_MS) {
    const destination = rewriteDestination(profile.destination, resolved.host);
    if (destination) machine = { ...profile, destination };
  }
  try {
    return sshProbeArgs(sshLaunchParams(machine, null));
  } catch {
    return null;
  }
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

/** Hold a machine's session for as long as something needs it. Returns the release. */
export const acquireProbe = (machineId: string): (() => void) => hub.acquire(machineId);

/** One read on a machine's session. Needs a hold (`acquireProbe`). Never throws. */
export const probeRead = (machineId: string, op: ProbeOp, arg: string, timeoutMs?: number): Promise<ProbeRead> =>
  hub.read(machineId, op, arg, timeoutMs);

/** Forget that a machine was unreachable: a human just did something that may have fixed
 *  it (a Reconnect, a Start). */
export const resetProbe = (machineId: string): void => hub.reset(machineId);
