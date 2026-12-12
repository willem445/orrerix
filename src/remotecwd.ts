// The folder an SSH pane is in on the REMOTE machine (#3953) — a leaf with no imports of
// the pane, the transport or the DOM, so `pane.ts` can call it from `onCwdReported` and
// `panelifecycle.ts` can seed it without a cycle.
//
// An SSH pane's shell reports REMOTE paths over OSC 7. Nothing local may act on one: not the
// git watch, not `dir_info`, not the folder chip. `Pane.remoteCwd` is where that path lives
// instead, as a POSIX path (`posixOscCwd`, never `normalizeOscPath`, which knows Windows
// drives). Only the remote reads (`remotepanes.ts`) use it, and they send it to the machine
// as data.

import { posixOscCwd, remoteCwdSeed } from "./remoteprobemodel.ts";

/** What this module needs of a pane. */
export interface RemoteCwdHolder {
  remoteCwd: string | null;
}

let listener: ((pane: RemoteCwdHolder) => void) | null = null;

/** Be told when a pane's remote folder is set or changes. One listener: the remote reads. */
export function setRemoteCwdListener<T extends RemoteCwdHolder>(fn: ((pane: T) => void) | null): void {
  listener = fn as ((pane: RemoteCwdHolder) => void) | null;
}

/** An OSC 7 report from the remote shell. A payload that is not an absolute POSIX path is
 *  ignored, and so is a repeat of the folder already held. */
export function reportRemoteCwd(pane: RemoteCwdHolder, payload: string): void {
  const path = posixOscCwd(payload);
  if (path === null || path === pane.remoteCwd) return;
  pane.remoteCwd = path;
  listener?.(pane);
}

/** The folder a launch started in (a Run on launch's folder, blank for where ssh lands).
 *  Null for a launch with no remote record, such as a plain SSH pane: its folder is
 *  unknown until the shell reports one. */
export function seedRemoteCwd(pane: RemoteCwdHolder, remote: { cwd: string | null } | null | undefined): void {
  pane.remoteCwd = remote ? remoteCwdSeed(remote.cwd) : null;
  if (pane.remoteCwd !== null) listener?.(pane);
}
