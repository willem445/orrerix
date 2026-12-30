// The IPC half of the remote section of the Sessions tab (#3987): the typed bridge to
// `remote_sessions_list` (`src-tauri/src/remotelist.rs`) and the store's real I/O. What the
// section decides is in `remotelistmodel.ts`.

import { invoke } from "./transport.ts";
import { readMachineStatus } from "./machinepower";
import { RemoteListStore, type RemoteListResult } from "./remotelistmodel.ts";
import { hostArgsFor } from "./remoteprobe";
import { sshProfilesStore } from "./sshstore";

/** What the machine reached by `hostArgs` holds. Resolves with what happened; never rejects
 *  for a machine that answered badly (that is data). */
export const remoteSessionsList = (hostArgs: string[]): Promise<RemoteListResult> =>
  invoke<RemoteListResult>("remote_sessions_list", { hostArgs });

/** The section's store. A listing never starts a machine and is not a pane, so it does not
 *  count as use for the idle stop. */
export function createRemoteListStore(changes: () => string): RemoteListStore {
  return new RemoteListStore({
    machines: async () => (await sshProfilesStore.read())?.profiles ?? null,
    status: readMachineStatus,
    hostArgs: hostArgsFor,
    list: remoteSessionsList,
    now: () => Date.now(),
    changes,
  });
}
