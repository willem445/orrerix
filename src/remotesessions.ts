// Session ids on a remote machine (#3953): which pane owns which session file, and how a
// recorded id turns into a resume. Pure and DOM-free; the runtime is `remotepanes.ts`.
//
// WHY THIS EXISTS. Claude and pi take a session id ON THE COMMAND LINE, so the app mints
// it and knows it (`sshMintsSessionId`). copilot and codex choose their own id and write
// it to a file on the machine they run on. For a remote pane that file is on another
// computer, so the local scan (`listSessions`) cannot see it. The probe session reads the
// two stores there (`remoteprobe.rs`), and this module reuses the local matcher
// (`planSessionAdoption`) on what it returns, with three changes that a remote needs:
//
//  - **Folders compare as POSIX.** `/srv/App` and `/srv/app` are two folders, so the
//    comparison keeps case (`posixCwdKey`).
//  - **Times are the machine's.** A session file's modification time is on the machine's
//    clock, and the pane's "first input" is on this PC's. `clockSkewMs` measures the gap
//    and `eligibleRemoteMs` moves the pane's time onto the machine's clock. Without it a
//    machine whose clock runs a few minutes behind never matches (the file looks older
//    than the input), and a machine that runs ahead matches a stranger's file.
//  - **The refusal on ambiguity stays.** Two panes in one folder that both match one file
//    adopt nothing, as for a local pane. A wrong id would resume somebody else's
//    conversation, which is worse than none.

import { agentResumeCommand } from "./panerestore.ts";
import { posixCwdKey, REMOTE_ID_RE, type RemoteSessionRow } from "./remoteprobemodel.ts";
import { planSessionAdoption, type ReconcilePane, type SessionAdoption, type SessionRecord } from "./sessionreconcile.ts";

/** The CLIs whose session id is READ from the machine and can be resumed by it. opencode
 *  keeps sessions in SQLite and agy has its own records; both are left out (#3953). */
export const REMOTE_DISCOVERABLE = ["copilot", "codex"] as const;
export type RemoteDiscoverable = (typeof REMOTE_DISCOVERABLE)[number];

export function isRemoteDiscoverable(cli: string | null | undefined): cli is RemoteDiscoverable {
  return cli === "copilot" || cli === "codex";
}

/** Whether a Reconnect may resume `cli` with a recorded `id`. True only for a CLI whose id
 *  discovery reads from the machine, and only for an id of the shape the machine's loop
 *  emits. The id comes back INTO a command line here, so its shape is checked again. A
 *  separate question from `sshMintsSessionId` (claude and pi), which is about ids the app
 *  mints. */
export function sshCanResumeRecordedId(cli: string | null | undefined, id: string | null | undefined): id is string {
  return isRemoteDiscoverable(cli) && typeof id === "string" && REMOTE_ID_RE.test(id);
}

/** The remote command words of a resume: the CLI's own shape (`copilot --resume=<id>`,
 *  `codex … resume <id>`), from the same function the local restore uses, so the two
 *  cannot drift. `words` is the CLI and its flags. */
export function resumeWords(words: readonly string[], id: string): string[] {
  return agentResumeCommand(null, [...words], id).argv ?? [...words];
}

/** The machine's clock minus this PC's, in ms, from one `now` read. `remoteSec` is whole
 *  seconds, so the true time is up to 999 ms later: half a second is added to centre the
 *  error. `sentMs` and `receivedMs` bracket the read on this PC, and their middle is when
 *  the machine read its clock. What remains is about half a second plus half the round
 *  trip. */
export function clockSkewMs(remoteSec: number, sentMs: number, receivedMs: number): number {
  return remoteSec * 1000 + 500 - (sentMs + receivedMs) / 2;
}

/** A moment on this PC's clock, as the same moment on the machine's clock, rounded down
 *  to a whole second because a session file's time is a whole second. */
export function eligibleRemoteMs(localMs: number, skewMs: number): number {
  return Math.floor((localMs + skewMs) / 1000) * 1000;
}

/** A live remote pane that could learn its session id. */
export interface RemotePaneForAdoption {
  key: string;
  cli: RemoteDiscoverable;
  /** The folder the pane runs in, as an ABSOLUTE POSIX path (`~` already resolved). */
  cwd: string;
  /** When the human first typed into the pane, on THIS PC's clock. */
  firstInputAt: number;
}

/** The earliest `since` (whole far-clock seconds) to ask the machine for: the earliest
 *  pane's eligible time. Zero panes need no read. */
export function sinceSeconds(panes: readonly RemotePaneForAdoption[], skewMs: number): number | null {
  if (panes.length === 0) return null;
  const earliest = Math.min(...panes.map((p) => p.firstInputAt));
  return Math.max(0, Math.floor(eligibleRemoteMs(earliest, skewMs) / 1000));
}

/** Which pane adopts which id. `rows` are the session files the machine reported for each
 *  CLI. `claimed` is every id already spoken for, on any pane. */
export function planRemoteAdoptions(
  panes: readonly RemotePaneForAdoption[],
  rows: Readonly<Record<RemoteDiscoverable, readonly RemoteSessionRow[]>>,
  claimed: ReadonlySet<string>,
  skewMs: number
): SessionAdoption[] {
  const records: SessionRecord[] = [];
  for (const cli of REMOTE_DISCOVERABLE) {
    for (const r of rows[cli]) {
      records.push({ id: r.id, cli, cwd: r.cwd, modifiedMs: r.modifiedMs, title: "", resumeCommand: "" });
    }
  }
  const forPlan: ReconcilePane[] = panes.map((p) => ({
    key: p.key,
    cli: p.cli,
    cwd: p.cwd,
    eligibleSinceMs: eligibleRemoteMs(p.firstInputAt, skewMs),
  }));
  return planSessionAdoption(forPlan, records, claimed, posixCwdKey);
}
