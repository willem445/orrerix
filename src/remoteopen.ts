// Open a pane for a row of the remote section of the Sessions tab (#3987): Attach to a kept
// session, or Resume a conversation from a machine's history. The argv is planned in
// `remotelistmodel.ts` (`planRemoteOpen`); this module does the I/O around it, in the order a
// Reconnect does it (`sshreconnect.ts`).

import { discoverSsh } from "./pty";
import { prepareMachineForLaunch } from "./machinepower";
import { SSH_NO_CLIENT, SSH_PROFILE_GONE } from "./panesetup";
import type { PaneOptions } from "./pane";
import { planRemoteOpen, type PaneRef, type RemoteOpenTarget } from "./remotelistmodel.ts";
import { sshProfilesStore } from "./sshstore";
import { flushPendingEnds } from "./tmuxend";
import { mintKeepId } from "./tmuxkeep.ts";
import { showToast } from "./toast";

/** What the section needs from the rest of the window (`remotehost.ts` supplies it). */
export interface RemoteSectionHost {
  /** Every pane that is on a saved machine, in every tab. */
  panes(): PaneRef[];
  /** Show the pane with this key. */
  showPane(key: string): void;
  /** Open a pane in the active tab. */
  openPane(opts: PaneOptions): Promise<void>;
}

/** The pane that already runs this row, or null. Attaching again would detach it
 *  (`attach -d`), and resuming again would start a second agent on one conversation. */
function holder(host: RemoteSectionHost, machineId: string, target: RemoteOpenTarget): PaneRef | null {
  const match = (p: PaneRef) =>
    p.machine === machineId &&
    (target.kind === "attach" ? p.keepId === target.row.id : p.sessionId === target.row.id);
  const panes = host.panes();
  return panes.find((p) => p.live && match(p)) ?? panes.find(match) ?? null;
}

/** Rows whose pane is being opened, so a second click cannot open a second one. */
const opening = new Set<string>();

/** Show the pane that has this row, or open one. Never throws: a failure is a toast. */
export async function openRemoteRow(
  machineId: string,
  target: RemoteOpenTarget,
  host: RemoteSectionHost
): Promise<void> {
  const key = `${machineId}/${target.kind}/${target.row.id}`;
  if (opening.has(key)) return;
  const held = holder(host, machineId, target);
  if (held) return host.showPane(held.key);
  opening.add(key);
  try {
    const program = await discoverSsh().catch(() => null);
    if (!program) return showToast(SSH_NO_CLIENT, "error");
    const store = await sshProfilesStore.read();
    const profile = store?.profiles.find((p) => p.id === machineId);
    if (!profile) return showToast(SSH_PROFILE_GONE, "error");
    // Attach never starts a machine: a session on a stopped machine is gone. Resume is a
    // launch a human asked for, so it starts the machine like any launch.
    const ready = await prepareMachineForLaunch(profile, {}, { mayStart: target.kind === "resume" });
    if (!ready.ok) return showToast(ready.message, "error");
    // The wait above can be long: a pane may have taken the row in the meantime.
    const taken = holder(host, machineId, target);
    if (taken) return host.showPane(taken.key);
    const planned = planRemoteOpen(program, ready.machine, target, {
      session: () => crypto.randomUUID(),
      keep: () => mintKeepId(),
    });
    if (!planned.ok) return showToast(planned.error, "error");
    const { name, argv, sessionId, keepId, cli, remote } = planned.plan;
    await host.openPane({
      name,
      argv,
      sessionId: sessionId ?? undefined,
      ssh: { profileId: profile.id, defaultCli: cli, remote, keepId },
    });
    flushPendingEnds(profile.id);
  } catch (err) {
    showToast(String(err instanceof Error ? err.message : err), "error");
  } finally {
    opening.delete(key);
  }
}
