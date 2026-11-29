// The Antigravity pane's record follow (#3930), as pure rules with the reader
// injected, so each point where a pane takes its record can be tested without
// the app. The glue in agyhooklearn.ts supplies the real reader. The rule that
// decides a replacement is `Pane.adoptHookSessionId`, which calls
// `mayTakeSessionId` in agyhook.ts.
import type { HookRead } from "./agyhook.ts";

/** The part of a pane the follow reads and writes. `Pane` satisfies it. */
export interface AgyFollowable {
  agyHookKey: string | null;
  agyRecordSeen: boolean;
  agentSessionId: string | null;
  forkOf: string | null;
  adoptHookSessionId(id: string): boolean;
}

/** Reads one pane's record by its key. A rejected read is not evidence of a record. */
export type HookReader = (key: string) => Promise<HookRead>;

/** Take the conversation a keyed pane's record names. Stub: not implemented yet. */
export async function followPane(_pane: AgyFollowable, _read: HookReader): Promise<string | null> {
  return null;
}

/** Follow every keyed pane in `panes`. Stub: not implemented yet. */
export async function followLivePanes(_panes: readonly AgyFollowable[], _read: HookReader): Promise<void> {}

/** The conversation a restored agy pane resumes. Stub: not implemented yet. */
export async function restoredAgyId(
  a: { agyHookKey?: string; sessionId: string; forkOf: string | null },
  _read: HookReader,
): Promise<string> {
  return a.sessionId;
}
