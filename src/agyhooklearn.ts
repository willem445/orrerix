// The Antigravity hook plugin's wiring into one pane's spawn (#3919): the
// identity the spawned process is given, and the poll that learns the pane's
// conversation from the file the hook writes. The rules are in agyhook.ts and
// the backend calls in agyhookbridge.ts. This module is the glue to the pane and
// the toast. It has no unit test: the pane and the DOM are checked by hand.
import { agyHookRead, agyPluginStatus } from "./agyhookbridge.ts";
import {
  agyHookIdentityFrom,
  copyFailedText,
  missingPluginText,
  newHookKey,
  pollAgyHook,
  type AgyHookIdentity,
} from "./agyhook.ts";
import { writeClipboard } from "./clipboard.ts";
import type { Pane } from "./pane.ts";
import { showToast } from "./toast.ts";

/** How often the pane's record is read. */
const POLL_MS = 1000;
/** How long the record may stay absent before the notice appears. */
const MISSING_AFTER_MS = 30_000;
/** How long the poll runs at most. A first turn can start late, for example a
 *  kickoff queued behind a busy pane, so the poll outlasts the notice. */
const GIVE_UP_MS = 30 * 60_000;
/** How long the notice stays up, long enough to read it and press Copy. */
const MISSING_NOTICE_MS = 60_000;

type PluginStatus = { hookDir: string; installCommand: string };
let pluginStatus: Promise<PluginStatus | null> | null = null;

/** The install status, read once per session. A failed read is not kept, so the
 *  next spawn asks again. */
function readPluginStatus(): Promise<PluginStatus | null> {
  if (pluginStatus === null) {
    pluginStatus = agyPluginStatus().then(
      (status) => status,
      () => {
        pluginStatus = null;
        return null;
      },
    );
  }
  return pluginStatus;
}

/** The hook identity for one spawn of `program`, or null when none applies. */
export async function agyHookIdentity(program: string): Promise<AgyHookIdentity | null> {
  return agyHookIdentityFrom(await readPluginStatus(), newHookKey(), program);
}

/** Copy the install line. A refused write is said aloud, because a silent failure
 *  leaves the user pasting whatever the clipboard held before. */
function copyInstallLine(installCommand: string): void {
  void writeClipboard(installCommand).then((ok) => {
    if (!ok) showToast(copyFailedText(), "error", undefined, { wrap: true });
  });
}

/** Learn the conversation of the pane whose spawn carries `identity`. The poll
 *  stops once the pane has an id, when the pane closes, or when `ptyId` is no
 *  longer the pane's pty (a respawn starts its own poll). */
export function learnAgyConversation(pane: Pane, identity: AgyHookIdentity, forkOf: string | null, ptyId: number): void {
  if (pane.agentSessionId !== null) return; // restored with its conversation already
  void pollAgyHook({
    key: identity.key,
    forkOf,
    read: agyHookRead,
    onAdopt: (id) => pane.adoptSessionId(id),
    onMissing: () =>
      showToast(
        missingPluginText(),
        "info",
        { label: "Copy install line", run: () => copyInstallLine(identity.installCommand) },
        { durationMs: MISSING_NOTICE_MS, wrap: true },
      ),
    isLive: () => !pane.disposed && pane.ptyId === ptyId,
    intervalMs: POLL_MS,
    missingAfterMs: MISSING_AFTER_MS,
    maxMs: GIVE_UP_MS,
  });
}
