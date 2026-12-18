// Reconnect for an SSH pane (#887 S4), shared by both reconnect cards: the dormant
// card a restored pane mounts and the card that floats over a dropped connection.
// Moved out of main.ts by #3951, which needed room there and gave this logic a
// second input (the Run on launch record).

import { showToast } from "./toast";
import { discoverSsh, loadSshProfiles } from "./pty";
import {
  SubmitLatch,
  withSubmitLatch,
  sshReconnectArgv,
  SSH_NO_CLIENT,
  SSH_PROFILE_GONE,
} from "./panesetup";
import { decodeSshProfiles } from "./sshprofile";
import type { SshRemoteLaunch } from "./remoteagent";
import { prepareMachineForLaunch } from "./machinepower";
import { resetProbe } from "./proberesets";
import type { Pane } from "./pane";

/** What a reconnect card shows: it worked, or why not. Same shape as main.ts's
 *  restore-card result, so one flows into the other. */
export type SshReconnectResult = { ok: true } | { ok: false; message: string };

/** What the caller needs to restart the pane: the `ssh` option the pane takes. */
export interface SshPaneIdentity {
  profileId: string;
  defaultCli: string | null;
  remote: SshRemoteLaunch | null;
}

/** How the caller (re)starts the pane itself, which is the one thing that differs
 *  between the two cards. */
export type SshRelaunch = (
  argv: string[],
  sessionId: string | null,
  ssh: SshPaneIdentity
) => Promise<void>;

/** Shown to a second reconnect click that arrives while one is already in
 *  flight. Phrased as a state of the world rather than a refusal: the human's
 *  click DID something (the connection they asked for is being made), it just
 *  isn't a second connection. */
export const SSH_RECONNECT_IN_FLIGHT =
  "Already reconnecting — one attempt is in flight. Wait for it to finish (or fail) before starting another.";

/** One reconnect at a time, PER PANE (PR #926 review round 2 B1).
 *
 *  Per pane rather than global because two different SSH panes reconnecting at
 *  once is fine and normal; two attempts against the SAME pane is the defect —
 *  the pane can bind only one pty, so the other ssh client and the remote agent
 *  CLI behind it are orphaned: unrouted output, an unclaimed exit, and no way to
 *  kill it, since a kill goes through the pane's own `ptyId`.
 *
 *  A WeakMap rather than a field on `Pane`: this is the restore wiring's, not
 *  a property of a terminal pane, and a WeakMap keyed on the pane cannot outlive
 *  it or leak one. Created on first use, so a pane that never reconnects never
 *  gets one. */
const sshReconnectLatches = new WeakMap<Pane, SubmitLatch>();
function sshReconnectLatch(pane: Pane): SubmitLatch {
  let latch = sshReconnectLatches.get(pane);
  if (!latch) {
    latch = new SubmitLatch();
    sshReconnectLatches.set(pane, latch);
  }
  return latch;
}

/** Reconnect one SSH pane — the shared body of BOTH reconnect affordances (#887
 *  S4): the dormant card a restored pane mounts, and the card that floats over a
 *  pane whose connection dropped mid-session. One implementation, because the
 *  two must not be able to reconnect differently; the caller supplies only how
 *  the pane itself is (re)started, which is the one thing that genuinely differs
 *  (a dormant placeholder has no terminal yet; a disconnected pane has one, full
 *  of the output explaining why it is here).
 *
 *  Everything is resolved AT CLICK TIME, deliberately:
 *   - the local ssh client is re-probed, so a machine that has gained (or lost)
 *     one since boot is answered honestly rather than from a stale capture;
 *   - the PROFILE is re-read from `sshprofiles.json`, so an edited connection
 *     reconnects with the edit and a deleted one reconnects with nothing. That
 *     is the contract `SshProfile.id` states: a pane records the connection, not
 *     its contents.
 *
 *  Every failure returns a card-renderable message rather than throwing, so a
 *  reconnect that cannot happen says which of the three reasons it is — no
 *  client, no such connection, or a value the argv builder refuses — instead of
 *  landing on a spinner or a bare stack string. */
export async function reconnectSshPane(
  pane: Pane,
  profileId: string | null,
  recordedSessionId: string | null,
  remote: SshRemoteLaunch | null,
  launch: SshRelaunch
): Promise<SshReconnectResult> {
  return withSubmitLatch(
    sshReconnectLatch(pane),
    () => ({ ok: false as const, message: SSH_RECONNECT_IN_FLIGHT }),
    () => reconnectSshPaneOnce(profileId, recordedSessionId, remote, launch)
  );
}

/** One reconnect attempt, already known to be the only one in flight. Split from
 *  the gate above so the gate is impossible to skip: every caller reaches this
 *  through `reconnectSshPane`, and nothing else calls it. */
async function reconnectSshPaneOnce(
  profileId: string | null,
  recordedSessionId: string | null,
  remote: SshRemoteLaunch | null,
  launch: SshRelaunch
): Promise<SshReconnectResult> {
  if (!profileId) return { ok: false, message: SSH_PROFILE_GONE };
  const program = await discoverSsh().catch(() => null);
  if (!program) return { ok: false, message: SSH_NO_CLIENT };
  let profile;
  try {
    profile = decodeSshProfiles(await loadSshProfiles())?.profiles.find((p) => p.id === profileId);
  } catch (err) {
    // A store we could not READ is not a store that says the connection is gone
    // — it is a different failure and it names itself, so the human can tell a
    // deleted profile from an unreadable file.
    return { ok: false, message: `Could not read your saved SSH connections: ${String(err)}` };
  }
  if (!profile) return { ok: false, message: SSH_PROFILE_GONE };
  // A machine with power commands is started and waited for first (#3952); one without
  // returns at once. The machine that comes back may carry this launch's resolved host.
  const ready = await prepareMachineForLaunch(profile);
  if (!ready.ok) return { ok: false, message: ready.message };
  profile = ready.machine;
  resetProbe(profile.id); // a human acted: a machine that was unreadable may be readable now (#3953)
  let plan;
  try {
    // Web Crypto — the webview's, never a getrandom crate (constraint 2 governs
    // the Rust graph); the same mint the launch form makes for a fresh connect.
    plan = sshReconnectArgv(program, profile, recordedSessionId, () => crypto.randomUUID(), remote);
  } catch (err) {
    // The one refusal the builder raises: a remote-command token cmd.exe cannot
    // be handed safely (a newline, a trailing backslash). A fixable data problem
    // in the saved connection, so it is shown as one.
    return { ok: false, message: String(err instanceof Error ? err.message : err) };
  }
  try {
    // The profile is in hand right here and nowhere downstream — the pane only records a
    // profile ID, and resolving it back costs an async store read the header mark cannot
    // wait for. So the far-end CLI travels with the argv (#992 review B1). A Run on
    // launch names its own CLI and keeps its record; the profile's default is for the
    // panes that have none.
    await launch(plan.argv, plan.sessionId, {
      profileId: profile.id,
      defaultCli: remote?.cli ?? profile.defaultCli,
      remote,
    });
  } catch (err) {
    return { ok: false, message: String(err) };
  }
  // A reconnect into a new conversation is the one outcome the human would
  // otherwise misread: the pane comes back looking exactly like a resume, on a
  // conversation the far host has never seen. It happens for every CLI whose
  // session identity loomux has no id for: not one it mints (`sshMintsSessionId`) and
  // not one the probe session found (`sshCanResumeRecordedId`, copilot and codex).
  // Say so rather than let them discover it by asking the agent about work it has no
  // memory of.
  if (plan.newConversation) {
    showToast(
      `${profile.name}: reconnected with a NEW remote session — orrerix has no session id ` +
        `to resume for this pane, so the earlier conversation is not the one on screen.`,
      "info"
    );
  }
  return { ok: true };
}
