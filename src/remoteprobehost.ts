// The ssh host arguments of a machine's background session (#3953). Pure, so a test pins
// the rules; `remoteprobe.ts` feeds it the stored machine and the resolved host.
//
// THE RULE FOR A MACHINE WITH A RESOLVE-HOST COMMAND. Its stored destination is out of date
// by design: a cloud machine gets a new address each time it starts, and an address it left
// behind can belong to a stranger's machine by now. A session that used it could log in to
// that stranger (and, with `StrictHostKeyChecking accept-new`, trust it and offer keys). So
// such a machine is read ONLY at the address its last launch resolved, which a stop and a
// failed launch drop. No resolved address means no session: `null`. There is no age limit:
// what makes the address wrong is the machine stopping, and that already drops it.

import { rewriteDestination } from "./machinepowermodel.ts";
import { sshLaunchParams } from "./panesetup.ts";
import { sshProbeArgs } from "./sshcommand.ts";
import type { SshProfile } from "./sshprofile.ts";

/** The host arguments for `machine`, or null when no session may be opened for it.
 *  `resolvedHost` is the address of its last launch, or null. */
export function probeHostArgs(machine: SshProfile, resolvedHost: string | null): string[] | null {
  let target = machine;
  if (resolvedHost !== null) {
    const destination = rewriteDestination(machine.destination, resolvedHost);
    if (destination === null) return null;
    target = { ...machine, destination };
  } else if (machine.resolveHost && machine.resolveHost.length > 0) {
    return null;
  }
  try {
    return sshProbeArgs(sshLaunchParams(target, null));
  } catch {
    return null;
  }
}
