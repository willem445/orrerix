// The Antigravity hook plugin's rules (#3919). The plugin's record script
// (src-tauri/agy-plugin/record-conversation.cjs) writes one file per pane. This
// module decides what Orrerix does with what it reads back.

/** What one read of a pane's hook file found. */
export type HookRead = { state: "absent" } | { state: "waiting" } | { state: "found"; conversationId: string };

/** The two variables a pane of a hook CLI gets for the record script. */
export const HOOK_ENV_DIR = "ORRERIX_AGY_HOOK_DIR";
export const HOOK_ENV_KEY = "ORRERIX_AGY_HOOK_KEY";

/** The CLIs whose panes get the hook identity. An explicit per-CLI fact. */
const HOOK_CLIS: readonly string[] = ["agy"];

/** One plain name: a letter or digit, then letters, digits, `-` and `_`, at most 64 characters. */
const PLAIN = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/;

/** An absolute path on Windows (`C:\` or `C:/`) or on POSIX (`/`). */
const ABSOLUTE = /^([A-Za-z]:[\\/]|\/)/;

/** Whether an id a hook reports is a plain name, so it can name a file and a flag. */
export function isPlainConversationId(id: string): boolean {
  return PLAIN.test(id);
}

/** The environment pairs a pane of `program` gets, or null when the CLI has no hook or a value is unsafe. */
export function hookEnvPairs(program: string, dir: string, key: string): [string, string][] | null {
  if (!HOOK_CLIS.includes(program)) return null;
  if (!ABSOLUTE.test(dir) || !PLAIN.test(key)) return null;
  return [
    [HOOK_ENV_DIR, dir],
    [HOOK_ENV_KEY, key],
  ];
}

/** A fresh key for one pane's hook file: a random UUID, which is a plain name. */
export function newHookKey(): string {
  return crypto.randomUUID();
}

/** One learning step. Returns the id to adopt, or null. A pane adopts once. A fork
 *  ignores its parent's id, which its own resume reports first. */
export function learnStep(state: { adopted: boolean; forkOf: string | null }, observed: string | null): string | null {
  if (state.adopted || observed === null || !isPlainConversationId(observed)) return null;
  if (state.forkOf !== null && observed === state.forkOf) return null;
  return observed;
}

/** The wire record the reader returns over IPC. Mirrors `AgyHookRecord` in src-tauri. */
export type WireHookRecord = { state: string; conversationId?: string | null };

/** Maps the reader's wire record to a `HookRead`. A `found` id that is not plain,
 *  and any state this module does not know, read as waiting. */
export function hookReadFromWire(w: WireHookRecord): HookRead {
  if (w.state === "absent") return { state: "absent" };
  if (w.state === "found" && typeof w.conversationId === "string" && isPlainConversationId(w.conversationId)) {
    return { state: "found", conversationId: w.conversationId };
  }
  return { state: "waiting" };
}

/** The poll's state between two reads (#3919). */
export interface AgyPollState {
  ticks: number;
  absentTicks: number;
  reported: boolean;
}

export const AGY_POLL_START: AgyPollState = { ticks: 0, absentTicks: 0, reported: false };

/** Visible ticks of absence before the notice, and before the poll gives up. The
 *  glue ticks once a second, so these are 30 s and 30 min of visible time (#3919). */
export const AGY_MISSING_TICKS = 30;
export const AGY_GIVE_UP_TICKS = 1800;

export interface AgyPollStep {
  state: AgyPollState;
  adopt: string | null;
  notify: boolean;
  giveUp: boolean;
}

/** One read's outcome. Only a visible tick counts toward the notice and the give-up (#3919). */
export function agyPollStep(state: AgyPollState, read: HookRead, forkOf: string | null, counted: boolean): AgyPollStep {
  // A catch-up read after the window comes back counts no tick, so hidden time adds nothing.
  let s: AgyPollState = counted ? { ...state, ticks: state.ticks + 1 } : state;
  if (read.state === "found") {
    const id = learnStep({ adopted: false, forkOf }, read.conversationId);
    if (id !== null) return { state: s, adopt: id, notify: false, giveUp: false };
  }
  if (counted) {
    s = read.state === "absent" ? { ...s, absentTicks: s.absentTicks + 1 } : { ...s, absentTicks: 0 };
  }
  const notify = counted && !s.reported && s.absentTicks >= AGY_MISSING_TICKS;
  if (notify) s = { ...s, reported: true };
  return { state: s, adopt: null, notify, giveUp: counted && s.ticks >= AGY_GIVE_UP_TICKS };
}

/** Whether a pane's poll may still run. A kept-open pane whose process exited still has
 *  its ptyId, so `exited` is checked too (#3919). */
export function agyPollLive(pane: { disposed: boolean; exited: boolean; ptyId: number | null }, ptyId: number): boolean {
  return !pane.disposed && !pane.exited && pane.ptyId === ptyId;
}

/** The identity one spawn of an agy pane carries (#3919). */
export interface AgyHookIdentity {
  key: string;
  env: [string, string][];
  installCommand: string;
}

/** The identity for one spawn, or null when the CLI has no hook, the folder is not
 *  absolute, or the key is not one plain name (#3919). */
export function agyHookIdentityFrom(
  status: { hookDir: string; installCommand: string } | null,
  key: string,
  program: string,
): AgyHookIdentity | null {
  if (status === null) return null;
  const env = hookEnvPairs(program, status.hookDir, key);
  return env === null ? null : { key, env, installCommand: status.installCommand };
}

/** The one-line notice for a pane whose plugin has not recorded it (#3919). The
 *  install line is not printed here. The toast's Copy action carries it, so the
 *  notice fits the toast on a narrow window. */
export function missingPluginText(): string {
  return "Antigravity has not reported this pane's conversation. If the Orrerix plugin is missing, install it.";
}

/** The notice when the install line could not be copied (#3919). It names the plugin
 *  folder, because the line itself is not on screen. */
export function copyFailedText(): string {
  return "Copy failed. Install the plugin from the plugin folder in Orrerix's data directory.";
}

/** Where a learned conversation id came from (#3930). */
export type IdSource = "hook" | "other";

/** Whether `_key` names one pane's hook file (#3930). Stub: not implemented yet. */
export function isPlainHookKey(_key: string): boolean {
  return true;
}

/** Whether a pane may take `_incoming` as its conversation id (#3930). Stub: not implemented yet. */
export function mayTakeSessionId(
  _state: { hookKey: string | null; current: string | null; forkOf: string | null },
  _incoming: string,
  _source: IdSource,
): boolean {
  return false;
}

/** The conversation a restored agy pane resumes (#3930). Stub: not implemented yet. */
export function restoredConversationId(recorded: string, _read: HookRead, _forkOf: string | null): string {
  return recorded;
}

/** Whether the reconciler may bind a session to this pane (#3930, #3927). Stub: not implemented yet. */
export function reconcileMayBindPane(_state: { hookKey: string | null; recordMissing: boolean }): boolean {
  return true;
}
