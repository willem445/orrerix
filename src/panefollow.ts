// What main.ts and channels.ts ask about the session a pane is on now. Two CLIs
// move a pane to another session inside their own TUI: Antigravity, which its
// hook record names (agyhooklearn.ts), and omp, which its session store names
// (ompfollow.ts, #3983). This module is the one import for both, and the IPC
// half of the omp follow.

import { invoke } from "./transport.ts";
import { followOmpPane, followOmpPanes, restoredOmpSession, type LiveSessionReader, type OmpFollowable } from "./ompfollow.ts";

export { agyMayBindPane, followLiveAgyPanes, readAgyRecordAtExit, restoredAgyForPane } from "./agyhooklearn.ts";

const readOmp: LiveSessionReader = (sessionId, cwd) => invoke<string | null>("omp_live_session", { sessionId, cwd });

/** Move one omp pane onto the session it is on now. */
export const followOmp = (pane: OmpFollowable): Promise<string | null> => followOmpPane(pane, readOmp);

/** Follow every omp pane. */
export const followLiveOmpPanes = (panes: readonly OmpFollowable[]): Promise<void> => followOmpPanes(panes, readOmp);

/** The session a restored pane resumes, when it is an omp pane that moved. */
export const restoredOmp = (
  a: { command: string | null; argv: string[] | null; cwd: string | null },
  sessionId: string
): Promise<string> => restoredOmpSession(a, sessionId, readOmp);
