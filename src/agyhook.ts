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

/** Poll a pane's hook file until it names a conversation, the pane closes, or the
 *  time runs out. `onMissing` fires once, when the file has been absent for
 *  `missingAfterMs`: the plugin is then probably not installed. A read that throws
 *  counts as waiting. */
export async function pollAgyHook(opts: {
  key: string;
  forkOf: string | null;
  read: (key: string) => Promise<HookRead>;
  onAdopt: (id: string) => void;
  onMissing: () => void;
  isLive: () => boolean;
  intervalMs: number;
  missingAfterMs: number;
  maxMs: number;
}): Promise<void> {
  const started = Date.now();
  let absentSince: number | null = null;
  let reported = false;
  while (opts.isLive() && Date.now() - started < opts.maxMs) {
    let read: HookRead;
    try {
      read = await opts.read(opts.key);
    } catch {
      read = { state: "waiting" };
    }
    if (read.state === "found") {
      const id = learnStep({ adopted: false, forkOf: opts.forkOf }, read.conversationId);
      if (id !== null) {
        opts.onAdopt(id);
        return;
      }
    }
    if (read.state === "absent") {
      absentSince ??= Date.now();
      if (!reported && Date.now() - absentSince >= opts.missingAfterMs) {
        reported = true;
        opts.onMissing();
      }
    } else {
      absentSince = null;
    }
    await new Promise((resolve) => setTimeout(resolve, opts.intervalMs));
  }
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

/** The poll's state between two reads (#3919). Stub on the red commit. */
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

/** One read's outcome. Stub on the red commit: it never notices or gives up. */
export function agyPollStep(state: AgyPollState, _read: HookRead, _forkOf: string | null, _counted: boolean): AgyPollStep {
  return { state, adopt: null, notify: false, giveUp: false };
}

/** Whether a pane's poll may still run. Stub on the red commit: always live. */
export function agyPollLive(_pane: { disposed: boolean; exited: boolean; ptyId: number | null }, _ptyId: number): boolean {
  return true;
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
