// The launch half of an SSH pane, out of the welcome form (#887 S3, #3951).
//
// Two launches share this module and one result shape: the SSH kind (a saved
// connection, edited in the form) and Run on (an Agent pane started on a machine
// picked from the saved list). Both end in the same pane: a local `ssh` client
// carrying one quoted remote command. The form gives this module a `host` for
// the few things that need its DOM (busy state, the error line, focus), so the
// order of steps below can be read, and tested, without a DOM.

import {
  sshKeepIdFor,
  sshLaunchArgv,
  sshMintsSessionId,
  SSH_NO_CLIENT,
  type SshPlan,
} from "./panesetup.ts";
import { mintKeepId } from "./tmuxkeep.ts";
import type { PrepareResult } from "./machinepowermodel.ts";
import { planRemoteAgent, REMOTE_NO_MACHINE, REMOTE_UNREADABLE, type RemoteAgentInput, type SshRemoteLaunch } from "./remoteagent.ts";
import { sshAddRefusal, sshPassphraseGate, type SshAddOutcome } from "./sshagent.ts";
import type { SshProfile } from "./sshprofile.ts";

/** The one result an SSH launch fires into the grid.
 *
 *  `argv` is the fully-composed local ssh command line — the resolved `ssh.exe` path,
 *  the profile's option flags, the destination, and (for a remote CLI) one quoted
 *  remote-command string. Composed HERE rather than by the caller because everything
 *  it needs — the resolved client, the saved profile, the minted session id — is
 *  what this launch just did.
 *
 *  No `cwd`: the pane's LOCAL directory stays home (the repo is on the far end).
 *  `profileId` is what the pane records — the connection, not its contents.
 *
 *  `defaultCli` is the far-end CLI, carried alongside the argv because the argv
 *  cannot express it: `argv[0]` is the local ssh client and the remote command is
 *  one opaque quoted string after `--`. The pane's header mark needs the real agent
 *  (#992). `remote` is set by a Run on launch only: what it ran, kept so Reconnect
 *  rebuilds the same line. `keepId` is the kept session the launch runs in (#3980),
 *  set when the machine's switch is on and the launch has a remote command. */
export interface SshWelcomeResult {
  kind: "ssh";
  name: string;
  argv: string[];
  profileId: string;
  defaultCli: string | null;
  sessionId?: string;
  remote?: SshRemoteLaunch;
  keepId?: string;
}

/** What a launch needs from the form. */
export interface SshLaunchHost {
  /** Show or clear the busy state on the submit button. */
  setBusy(busy: boolean, label?: string): void;
  /** End the attempt without a pane: show `message`, clear the busy state, release
   *  the submit latch, and put the cursor on the named field when there is one. */
  refuse(message: string, focus?: "folder" | "passphrase"): void;
  /** The local ssh client, or null when this PC has none. */
  program(): Promise<string | null>;
  /** Save the launched connection, best-effort. */
  persist(profile: SshProfile): Promise<void>;
  /** Read the Key passphrase field and clear it in the same step. */
  takePassphrase(): string;
  addIdentity(program: string, identityFile: string, passphrase: string): Promise<SshAddOutcome>;
  /** Start the machine, wait for ssh and resolve its host, when it has power commands
   *  (#3952). Absent or a machine with none = the machine as it is. The result's
   *  machine may carry a different destination, for THIS launch only. */
  prepareMachine?(machine: SshProfile): Promise<PrepareResult>;
}

/** Launch one SSH pane from a planned connection (#887 S3). Order matters:
 *
 *   1. resolve the LOCAL ssh client — no client, no launch, said once and legibly
 *      instead of a pane that flashes an error and dies;
 *   2. mint a session id, but only for a CLI whose identity travels on the command
 *      line (`sshMintsSessionId`);
 *   3. compose the argv, catching the one class of refusal the builder raises (a
 *      remote-command token cmd.exe cannot be handed safely, which is a fixable
 *      data problem, not a bug);
 *   4. save the connection, best-effort;
 *   5. load the key into the user's own ssh-agent when a Key passphrase was typed
 *      (#2368 slice A) — a refusal there ends the launch.
 *
 *  Returns the result to fire, or null when the launch was refused (the host has
 *  already said why). */
export async function launchSshPane(
  plan: SshPlan,
  host: SshLaunchHost
): Promise<SshWelcomeResult | null> {
  host.setBusy(true, "Connecting…");
  const program = await host.program();
  if (!program) {
    host.refuse(SSH_NO_CLIENT);
    return null;
  }
  // Web Crypto, NOT a getrandom crate — constraint 2 governs the src-tauri
  // dependency graph, not the webview (same call the agent path makes).
  const sessionId = sshMintsSessionId(plan.profile.defaultCli) ? crypto.randomUUID() : undefined;
  // The kept session (#3980), minted with the same Web Crypto; null when not kept.
  const keepId = sshKeepIdFor(plan.profile, null, null, () => mintKeepId());
  const keep = keepId ? { id: keepId, attachOnly: false } : null;
  let argv: string[];
  try {
    argv = sshLaunchArgv(program, plan.profile, sessionId ?? null, null, keep);
  } catch (err) {
    host.refuse(String(err instanceof Error ? err.message : err), "folder");
    return null;
  }
  await host.persist(plan.profile);
  // #2368 slice A — read and CLEARED in one step: from here on the only copy
  // orrerix holds is this local, which dies with the call. It is deliberately not
  // on `plan`, on `PaneSetupInput`, or on the result — those types have no field
  // for it, which is what makes "the passphrase cannot reach a pane" structural
  // rather than a habit.
  //
  // A refusal ends the launch: no pane is spawned, and the message says how to get
  // in anyway (blank the field and let ssh ask inside the pane).
  const passphrase = host.takePassphrase();
  if (sshPassphraseGate({ identityFile: plan.profile.identityFile, passphrase }) === "add") {
    let refusal: string | null;
    try {
      refusal = sshAddRefusal(await host.addIdentity(program, plan.profile.identityFile ?? "", passphrase));
    } catch (err) {
      // The command itself could not run. Same shape as a refusal: say so, spawn
      // nothing, and leave the blank-field escape open.
      refusal = sshAddRefusal({ kind: "failed", detail: String(err instanceof Error ? err.message : err) });
    }
    if (refusal) {
      host.refuse(refusal, "passphrase");
      return null;
    }
  }
  // A saved connection that has power commands is started and resolved like a Run on launch,
  // so a recycled address is never the one connected to. Last, so a refused passphrase above
  // never starts a machine. The connection saved above keeps its own destination.
  const ready = host.prepareMachine ? await host.prepareMachine(plan.profile) : null;
  if (ready && !ready.ok) {
    host.refuse(ready.message);
    return null;
  }
  if (ready && ready.machine.destination !== plan.profile.destination) {
    argv = sshLaunchArgv(program, ready.machine, sessionId ?? null, null, keep);
  }
  return {
    kind: "ssh",
    name: plan.name,
    argv,
    profileId: plan.profile.id,
    defaultCli: plan.profile.defaultCli,
    sessionId,
    ...(keepId ? { keepId } : {}),
  };
}

/** What a Run on launch needs beyond a plain SSH launch. */
export interface RemoteAgentHost extends SshLaunchHost {
  /** The picked machine, read from the saved list NOW. Never a snapshot taken when
   *  the form opened: the Remote machines dialog may have edited or deleted it
   *  since, and a launch must use the machine as it is. */
  readMachine(): Promise<{ machine: SshProfile | null } | null>;
  /** The autopilot words for `program` (`agent_autopilot_flags` with `argv`), or
   *  null when the backend could not answer. */
  autopilotArgv(program: string): Promise<string[] | null>;
}

/** What the form hands a Run on launch. */
export type RemoteAgentForm = Omit<RemoteAgentInput, "machine" | "autopilotArgv">;

/** Launch one Agent pane on a remote machine (#3951).
 *
 *  The pane is an SSH pane, so it takes none of the local paths: no worktree, no
 *  `--mcp-config`, no local PATH probe, no launch-posture record, no connection
 *  save (the machine is not edited here) and no Key passphrase (ssh asks inside the
 *  pane, as it does for any pane whose key an agent does not hold). Returns the
 *  result to fire, or null when refused. */
export async function launchRemoteAgent(
  form: RemoteAgentForm,
  host: RemoteAgentHost
): Promise<SshWelcomeResult | null> {
  host.setBusy(true, "Connecting…");
  const read = await host.readMachine();
  if (!read) {
    // A file that could not be read says nothing about the machine: do not tell
    // the human to add it again.
    host.refuse(REMOTE_UNREADABLE);
    return null;
  }
  const machine = read.machine;
  if (!machine) {
    host.refuse(REMOTE_NO_MACHINE);
    return null;
  }
  const program = await host.program();
  if (!program) {
    host.refuse(SSH_NO_CLIENT);
    return null;
  }
  let autopilotArgv: string[] = [];
  if (form.autopilot && !form.isCustom) {
    const words = await host.autopilotArgv(form.program);
    if (words === null) {
      host.refuse("The autopilot flags could not be read, so nothing was started. Try again, or turn Autopilot off.");
      return null;
    }
    autopilotArgv = words;
  }
  const plan = planRemoteAgent({ ...form, machine, autopilotArgv });
  if (!plan.ok) {
    host.refuse(plan.error, "folder");
    return null;
  }
  const sessionId = sshMintsSessionId(plan.remote.cli) ? crypto.randomUUID() : undefined;
  const keepId = sshKeepIdFor(plan.profile, plan.remote, null, () => mintKeepId());
  const keep = keepId ? { id: keepId, attachOnly: false } : null;
  let argv: string[];
  try {
    argv = sshLaunchArgv(program, plan.profile, sessionId ?? null, plan.remote, keep);
  } catch (err) {
    host.refuse(String(err instanceof Error ? err.message : err), "folder");
    return null;
  }
  // Only after the plan is known good, so a refusal above never starts a cloud machine.
  const ready = host.prepareMachine ? await host.prepareMachine(plan.profile) : null;
  if (ready && !ready.ok) {
    host.refuse(ready.message);
    return null;
  }
  // The same words with the destination this launch resolved. The saved machine is not touched.
  if (ready && ready.machine.destination !== plan.profile.destination) {
    argv = sshLaunchArgv(program, ready.machine, sessionId ?? null, plan.remote, keep);
  }
  return {
    kind: "ssh",
    name: plan.name,
    argv,
    profileId: plan.profile.id,
    defaultCli: plan.remote.cli,
    sessionId,
    remote: plan.remote,
    ...(keepId ? { keepId } : {}),
  };
}
