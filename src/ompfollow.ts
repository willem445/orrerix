// The omp pane's live-session follow (#3983), as pure rules with the reader
// injected, so each point where a pane takes a new id can be tested without the
// app. The glue in panefollow.ts supplies the real reader.
//
// A rewind, edit or retry in omp moves the pane to a new session file with a new
// id. The backend reads omp's store and answers where the recorded id went
// (`omp_live_session`, docs/design/omp.md).
import { programFromRestore } from "./panerestore.ts";

/** The id the session recorded as `sessionId` is on now, or null when this
 *  machine's store holds no file for it. */
export type LiveSessionReader = (sessionId: string, cwd: string | null) => Promise<string | null>;

/** The part of a pane the follow reads and writes. `Pane` satisfies it. An SSH
 *  pane names no local CLI, so it is never followed: its store is not here. */
export interface OmpFollowable {
  readonly agentCli: string | null;
  readonly sessionId: string | null;
  readonly workdir: string | null;
  adoptMovedSessionId(id: string): boolean;
}

/** A read that failed is no evidence of a move. */
const readOrNull = (read: LiveSessionReader, id: string, cwd: string | null): Promise<string | null> =>
  read(id, cwd).catch((): null => null);

/** Move an omp pane onto the session it is on now. Returns that id when the pane
 *  moved, else null. */
export async function followOmpPane(pane: OmpFollowable, read: LiveSessionReader): Promise<string | null> {
  const recorded = pane.sessionId;
  if (pane.agentCli !== "omp" || recorded === null) return null;
  const live = await readOrNull(read, recorded, pane.workdir);
  // The pane can respawn onto another session while the read is in flight.
  if (live === null || live === recorded || pane.sessionId !== recorded) return null;
  return pane.adoptMovedSessionId(live) ? live : null;
}

/** Follow every omp pane in `panes`. */
export async function followOmpPanes(panes: readonly OmpFollowable[], read: LiveSessionReader): Promise<void> {
  await Promise.all(panes.map((pane) => followOmpPane(pane, read)));
}

/** The session a restored pane resumes, read before its resume line is built.
 *  Every other CLI keeps `sessionId`, and so does an omp pane whose store cannot
 *  answer. */
export async function restoredOmpSession(
  a: { command: string | null; argv: string[] | null; cwd: string | null },
  sessionId: string,
  read: LiveSessionReader
): Promise<string> {
  if (programFromRestore(a.command, a.argv) !== "omp") return sessionId;
  return (await readOrNull(read, sessionId, a.cwd)) ?? sessionId;
}
