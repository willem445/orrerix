// Run an Agent pane on a remote machine (#3951, step 2 of #3949). Pure and DOM-free,
// like panesetup.ts and sshcommand.ts, so `node --test` loads it directly.
//
// A remote agent pane IS an SSH pane: the local process is the ssh client, and the
// agent CLI runs on the far host as one quoted remote command. This module decides
// WHAT that command carries. It owns three things:
//
//  1. The record a pane keeps so Reconnect can rebuild the same launch line
//     (`SshRemoteLaunch`), and the allowlisted decoder for it.
//  2. The plan of one launch (`planRemoteAgent`): the CLI, its flag words, the folder.
//  3. The form rule (`runOnFormState`): which launcher controls a picked machine
//     takes away.
//
// What never goes remote: `--mcp-config` (the channel tools and a lead's tools talk
// to a loopback server on THIS PC), worktree fan-out (local git), the local PATH
// probe, the launch-posture record, and the copilot autopilot watcher. Each needs
// something that exists only on the machine orrerix runs on. The flag words below
// come from two sources only (the model knobs and the autopilot table), and neither
// can carry one of them.

import { soloKnobArgv } from "./solomodel.ts";
import type { SshProfile } from "./sshprofile.ts";

/** What one remote launch ran, kept on the pane and on its saved record.
 *
 *  Not the whole command: the host fields (destination, port, jump host, key,
 *  shell) are NEVER here, because a reconnect re-reads them from the machine as it
 *  is now. The session id is not here either: the pane records it separately, and
 *  Reconnect decides between create and resume from it. */
export interface SshRemoteLaunch {
  /** The agent program, as the launcher's catalog names it (`claude`, `pi`, …). */
  cli: string;
  /** The words after the program: model and thinking flags, then autopilot flags.
   *  One word per element; the ssh command builder quotes each one. */
  flags: string[];
  /** The folder on the remote machine, or null for wherever ssh lands. */
  cwd: string | null;
}

/** Bounds on a recorded launch. A record comes from a file a human can edit, and
 *  its words reach a remote shell, so the decoder refuses what no launch makes. */
export const MAX_REMOTE_FLAGS = 64;
export const MAX_REMOTE_WORD = 512;
export const MAX_REMOTE_CWD = 1024;

/** A program name a launch line can carry: starts with a letter or digit, then
 *  letters, digits and `._-`. The catalog's names all match; a path or a flag does
 *  not. */
const PROGRAM = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;

/** A word with a NUL or a line break cannot be put on one remote command line
 *  safely (cmd.exe truncates at the break; a NUL ends a C string). */
const BAD_WORD = /[\0\r\n]/;

/** Decode one recorded launch, or null when it is absent or not a launch.
 *
 *  Allowlisted: only `cli`, `flags` and `cwd` are read, and anything else on the
 *  object is dropped. All-or-nothing on the words: a record with one bad word is
 *  refused whole, because dropping the word would reconnect with a launch line the
 *  human never ran. A null result sends Reconnect down the profile-default path,
 *  which is what a record from before this field gets. */
export function decodeSshRemote(v: unknown): SshRemoteLaunch | null {
  if (!v || typeof v !== "object" || Array.isArray(v)) return null;
  const r = v as Record<string, unknown>;
  if (typeof r.cli !== "string" || !PROGRAM.test(r.cli)) return null;
  if (!Array.isArray(r.flags) || r.flags.length > MAX_REMOTE_FLAGS) return null;
  for (const w of r.flags) {
    if (typeof w !== "string" || w.length > MAX_REMOTE_WORD || BAD_WORD.test(w)) return null;
  }
  let cwd: string | null = null;
  if (typeof r.cwd === "string" && r.cwd.trim()) {
    if (r.cwd.length > MAX_REMOTE_CWD || BAD_WORD.test(r.cwd)) return null;
    cwd = r.cwd;
  }
  return { cli: r.cli, flags: [...(r.flags as string[])], cwd };
}

/** The refusal for a remote shell that cannot carry these words, or null.
 *
 *  A POSIX remote quotes every word in single quotes, which nothing can break out
 *  of. cmd.exe expands `%VAR%` even inside double quotes, and no quoting fixes
 *  that, so a word with `%` is refused rather than guessed at. (The command builder
 *  already refuses a line break and a trailing backslash.) */
export function remoteFlagsRefusal(remoteShell: string, flags: readonly string[]): string | null {
  if (remoteShell !== "cmd") return null;
  const bad = flags.find((w) => w.includes("%"));
  return bad === undefined
    ? null
    : `This machine's remote shell is cmd.exe, which expands % even inside quotes, so the flag ${JSON.stringify(
        bad
      )} cannot be sent safely. Use a machine with a POSIX shell, or turn the option off.`;
}

export const REMOTE_NO_MACHINE =
  "That machine is no longer saved. Pick another machine, or add it again with Manage machines.";
export const REMOTE_UNREADABLE =
  "Could not read your saved SSH connections, so nothing was started. Try again.";
export const REMOTE_CUSTOM_REFUSAL =
  "A custom command cannot run on a remote machine. Pick one of the listed agents, or run it on this PC.";

/** What the launcher gathers for one remote launch. */
export interface RemoteAgentInput {
  /** The machine, read from the store at launch time — never from a form snapshot. */
  machine: SshProfile | null;
  /** The catalog program of the Agent picker (`claude`, …). */
  program: string;
  isCustom: boolean;
  /** The Remote folder field, as typed. */
  folder: string;
  /** The pane name field, as typed. */
  name: string;
  autopilot: boolean;
  /** The autopilot words from the backend (`agent_autopilot_flags` with `argv`). */
  autopilotArgv: readonly string[];
  /** The model and thinking controls; `shown` is false when the CLI has none. */
  knobs: { shown: boolean; model: string; effort: string; levels: readonly string[] };
}

export type RemoteAgentPlan =
  | { ok: true; profile: SshProfile; remote: SshRemoteLaunch; name: string }
  | { ok: false; error: string };

/** Plan one remote agent launch. The input has no field for a count, a worktree,
 *  a repository or a channel setting, which is how those stay local: there is
 *  nothing here to read them from. */
export function planRemoteAgent(input: RemoteAgentInput): RemoteAgentPlan {
  const machine = input.machine;
  if (!machine) return { ok: false, error: REMOTE_NO_MACHINE };
  if (input.isCustom || !PROGRAM.test(input.program)) return { ok: false, error: REMOTE_CUSTOM_REFUSAL };

  const folder = input.folder.trim();
  if (BAD_WORD.test(folder) || folder.length > MAX_REMOTE_CWD) {
    return { ok: false, error: "The remote folder must be one line of at most 1,024 characters." };
  }

  let knobs: string[] = [];
  if (input.knobs.shown) {
    const words = soloKnobArgv(input.program, input.knobs.model, input.knobs.effort, input.knobs.levels);
    if (words === null) return { ok: false, error: "This model or thinking level is not one the CLI accepts." };
    knobs = words;
  }
  const flags = [...knobs, ...(input.autopilot ? input.autopilotArgv : [])];
  if (flags.length > MAX_REMOTE_FLAGS || flags.some((w) => w.length > MAX_REMOTE_WORD || BAD_WORD.test(w))) {
    return { ok: false, error: "The launch flags are too long to send to a remote machine." };
  }
  const refusal = remoteFlagsRefusal(machine.remoteShell, flags);
  if (refusal) return { ok: false, error: refusal };

  return {
    ok: true,
    profile: machine,
    remote: { cli: input.program, flags, cwd: folder || null },
    name: input.name.trim() || `${input.program} on ${machine.name}`,
  };
}

/** The launcher controls a picked machine takes away, by name. */
export type RunOnLocalControl = "count" | "repo" | "worktree" | "channelTools" | "subagents" | "guardrails";

export interface RunOnFormState {
  /** The pane count the form must show, or null when the machine does not set it. */
  forceCount: number | null;
  /** The controls to hide. Empty when no machine is picked: the form then keeps
   *  what its own rules decided. */
  hide: readonly RunOnLocalControl[];
}

/** The rule: a picked machine opens exactly one pane, and the controls that need
 *  this PC are not shown. Each one is a local thing — worktrees are local git, the
 *  channel and subagent tools reach a loopback server on this PC, and the
 *  repository field names a local folder (the Remote folder field replaces it). */
export function runOnFormState(machinePicked: boolean): RunOnFormState {
  if (!machinePicked) return { forceCount: null, hide: [] };
  return { forceCount: 1, hide: ["count", "repo", "worktree", "channelTools", "subagents", "guardrails"] };
}
