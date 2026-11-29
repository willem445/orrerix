// The Antigravity pane's record follow (#3930), as pure rules with the reader
// injected, so each point where a pane takes its record can be tested without
// the app. The glue in agyhooklearn.ts supplies the real reader. The rule that
// decides a replacement is `Pane.adoptHookSessionId`, which calls
// `mayTakeSessionId` in agyhook.ts.
import { restoredConversationId, type HookRead } from "./agyhook.ts";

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

/** A read that failed is no evidence of a record, so it reads as absent. */
function readOrAbsent(read: HookReader, key: string): Promise<HookRead> {
  return read(key).catch((): HookRead => ({ state: "absent" }));
}

/** Take the conversation a keyed pane's record names. Returns the conversation the pane
 *  moved onto, or null when it did not move. A record of any kind counts as seen, since
 *  the plugin is then reporting for this pane. */
export async function followPane(pane: AgyFollowable, read: HookReader): Promise<string | null> {
  const key = pane.agyHookKey;
  if (key === null) return null;
  const record = await readOrAbsent(read, key);
  if (record.state !== "absent") pane.agyRecordSeen = true;
  // The key can change while the read is in flight, when the pane respawns. The record
  // then belongs to a process that is gone, so it moves nothing.
  if (record.state !== "found" || pane.agyHookKey !== key) return null;
  return pane.adoptHookSessionId(record.conversationId) ? record.conversationId : null;
}

/** Follow every keyed pane in `panes`, each read once. Unkeyed panes are not read. */
export async function followLivePanes(panes: readonly AgyFollowable[], read: HookReader): Promise<void> {
  await Promise.all(panes.filter((pane) => pane.agyHookKey !== null).map((pane) => followPane(pane, read)));
}

/** The conversation a restored agy pane resumes: the record under the key its last spawn
 *  was given, unless that is the fork's parent. A pane with no key keeps its saved id. */
export async function restoredAgyId(
  a: { agyHookKey?: string; sessionId: string; forkOf: string | null },
  read: HookReader,
): Promise<string> {
  if (a.agyHookKey === undefined) return a.sessionId;
  return restoredConversationId(a.sessionId, await readOrAbsent(read, a.agyHookKey), a.forkOf);
}
