// The Antigravity hook plugin's wiring into one pane's spawn (#3919): the
// identity the spawned process is given, and the poll that learns the pane's
// conversation from the file the hook writes. The rules are in agyhook.ts and
// the backend calls in agyhookbridge.ts. This module is the glue to the pane,
// the visibility gate and the toast. It has no unit test: the pane and the DOM
// are checked by hand.
import { agyHookRead, agyPluginStatus } from "./agyhookbridge.ts";
import {
  AGY_POLL_START,
  agyHookIdentityFrom,
  agyPollLive,
  agyPollStep,
  copyFailedText,
  missingPluginText,
  newHookKey,
  reconcileMayBindPane,
  restoredConversationId,
  type AgyHookIdentity,
  type AgyPollState,
  type HookRead,
} from "./agyhook.ts";
import { writeClipboard } from "./clipboard.ts";
import type { Pane } from "./pane.ts";
import { PollGate, sharedVisibility, type Poll } from "./pollgate.ts";
import { SingleFlight } from "./singleflight.ts";
import { showToast } from "./toast.ts";

/** How often the pane's record is read while the window is visible. The gate stops
 *  this timer while the window is hidden. */
const AGY_POLL_MS = 1000;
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

/** One pane's conversation poll (#3919). The gate arms and disarms its timer with the
 *  window's visibility, and its reads are single-flighted: the two properties the INV-4
 *  manifest row declares. */
class AgyConversationPoll {
  private state: AgyPollState = AGY_POLL_START;
  private timer: ReturnType<typeof setInterval> | null = null;
  private flight = new SingleFlight();
  private gate: PollGate | null = null;
  private readonly pane: Pane;
  private readonly identity: AgyHookIdentity;
  private readonly forkOf: string | null;
  private readonly ptyId: number;

  constructor(pane: Pane, identity: AgyHookIdentity, forkOf: string | null, ptyId: number) {
    this.pane = pane;
    this.identity = identity;
    this.forkOf = forkOf;
    this.ptyId = ptyId;
  }

  /** Begin polling. The gate arms the timer now if the window is visible, and
   *  otherwise waits for it to be shown. */
  start(): void {
    this.gate = new PollGate(this.poll(), { visibility: sharedVisibility() });
    this.gate.enable();
  }

  private poll(): Poll {
    return {
      arm: () => this.arm(),
      disarm: () => this.disarm(),
      refresh: () => void this.readOnce(false),
    };
  }

  private arm(): void {
    if (this.timer === null) this.timer = setInterval(() => void this.readOnce(true), AGY_POLL_MS);
  }

  private disarm(): void {
    if (this.timer !== null) {
      clearInterval(this.timer);
      this.timer = null;
    }
  }

  private stop(): void {
    this.gate?.disable();
  }

  /** One read. `counted` is true on a timer tick, and false on the catch-up read. */
  private async readOnce(counted: boolean): Promise<void> {
    if (!agyPollLive(this.pane, this.ptyId)) return this.stop();
    const read = await this.flight.run(() =>
      agyHookRead(this.identity.key).catch((): HookRead => ({ state: "waiting" })),
    );
    if (read === undefined) return; // a read is already in flight
    if (!agyPollLive(this.pane, this.ptyId)) return this.stop();
    const step = agyPollStep(this.state, read, this.forkOf, counted);
    this.state = step.state;
    if (step.adopt !== null) {
      this.pane.adoptSessionId(step.adopt);
      this.stop();
      return;
    }
    if (step.notify) {
      this.pane.agyRecordMissing = true; // #3927: the reconciler may bind this pane by folder now
      showToast(
        missingPluginText(),
        "info",
        { label: "Copy install line", run: () => copyInstallLine(this.identity.installCommand) },
        { durationMs: MISSING_NOTICE_MS, wrap: true },
      );
    }
    if (step.giveUp) this.stop();
  }
}

/** Learn the conversation of the pane whose spawn carries `identity`. The poll runs
 *  only while the window is visible (`pollgate.ts`), and only visible ticks count
 *  toward the notice and the give-up. It stops once the pane has an id, when the pane
 *  closes or exits, when `ptyId` is no longer the pane's pty, or after 1800 visible
 *  ticks. A catch-up read runs when the window comes back. */
export function learnAgyConversation(pane: Pane, identity: AgyHookIdentity, forkOf: string | null, ptyId: number): void {
  if (pane.agentSessionId !== null) return; // restored with its conversation already
  new AgyConversationPoll(pane, identity, forkOf, ptyId).start();
}

/** Read the pane's own hook record now, and take the conversation it names (#3930).
 *  This is the point-of-use read: fork and restore call it, so the parent or the
 *  saved id is the conversation the pane is on. The key is read synchronously, so
 *  a respawn that starts before the read answers does not move the read to the
 *  new key. Returns the id the pane moved to, or null when it did not move. */
export async function followAgyConversation(pane: Pane): Promise<string | null> {
  const key = pane.agyHookKey;
  if (key === null) return null;
  const read = await agyHookRead(key).catch((): HookRead => ({ state: "waiting" }));
  if (read.state !== "found" || pane.agyHookKey !== key) return null;
  return pane.adoptHookSessionId(read.conversationId) ? read.conversationId : null;
}

/** The last read of a pane whose process has just exited (#3927). The record may hold
 *  an id the hook wrote while the window was hidden, and the poll stops at the exit,
 *  so this is the one read that can still learn it. Fire and forget: the follow
 *  applies its own result. */
export function readAgyRecordAtExit(pane: Pane): void {
  void followAgyConversation(pane);
}

/** The conversation a restored pane resumes (#3930), read before its resume line is
 *  built. A pane with no key keeps its saved id. A keyed pane resumes the conversation
 *  its record names, unless that is the fork's parent, and a read that fails keeps
 *  the saved id. */
export async function restoredAgyForPane(a: { agyHookKey?: string; sessionId: string; forkOf: string | null }): Promise<string> {
  if (a.agyHookKey === undefined) return a.sessionId;
  const read = await agyHookRead(a.agyHookKey).catch((): HookRead => ({ state: "waiting" }));
  return restoredConversationId(a.sessionId, read, a.forkOf);
}

/** Whether the reconciler may bind a session by folder to this pane (#3927). A pane
 *  with a hook key takes only its own record's conversation, so folder matching stays
 *  for it only when the record was reported missing. */
export function agyMayBindPane(p: Pane): boolean {
  return reconcileMayBindPane({ hookKey: p.agyHookKey, recordMissing: p.agyRecordMissing });
}
