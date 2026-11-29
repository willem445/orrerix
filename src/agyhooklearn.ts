// The Antigravity hook plugin's wiring into one pane's spawn (#3919): the
// identity the spawned process is given, and the poll that learns the pane's
// conversation from the file the hook writes. The rules are in agyhook.ts and
// the backend calls in agyhookbridge.ts. This module is the glue to the pane,
// the visibility gate and the toast. It has no unit test: the pane and the DOM
// are checked by hand.
import { agyHookRead, agyPluginStatus } from "./agyhookbridge.ts";
import { agyChildSeen, followPane, followLivePanes, restoredAgyId, type HookReader } from "./agyfollow.ts";
import {
  AGY_POLL_START,
  agyHookIdentityFrom,
  agyPollLive,
  agyPollStep,
  copyFailedText,
  missingPluginText,
  newHookKey,
  reconcileMayBindPane,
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
  /** A record that was read, of any kind, means the plugin reports for this pane (#3927).
   *  A failed read is not called here, so it is no evidence. */
  private seen(read: HookRead): HookRead {
    if (read.state !== "absent") this.pane.agyRecordSeen = true;
    return read;
  }

  private async readOnce(counted: boolean): Promise<void> {
    if (!agyPollLive(this.pane, this.ptyId)) return this.stop();
    const read = await this.flight.run(() =>
      agyHookRead(this.identity.key).then((r) => this.seen(r)).catch((): HookRead => ({ state: "waiting" })),
    );
    if (read === undefined) return; // a read is already in flight
    if (!agyPollLive(this.pane, this.ptyId)) return this.stop();
    const step = agyPollStep(this.state, read, this.forkOf, counted);
    this.state = step.state;
    if (step.adopt !== null) {
      this.pane.adoptHookSessionId(step.adopt);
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

/** The reader for the real app: one pane's record, by its key. */
const readRecord: HookReader = (key) => agyHookRead(key);

/** Read the pane's own hook record now, and take the conversation it names (#3930).
 *  Each call is one read at a point of use: Fork session, restore, exit and the
 *  Sessions refresh call it. The rule is in `agyfollow.ts`. */
export function followAgyConversation(pane: Pane): Promise<string | null> {
  return followPane(pane, readRecord);
}

/** Whether a typed fork's child is positively seen on this agy pane (#3930). The rule is in
 *  `agyfollow.ts`. */
export function agyChildSeenOnPane(pane: Pane): Promise<boolean> {
  return agyChildSeen(pane, readRecord);
}

/** Follow every keyed pane in `panes`, for the Sessions refresh and the Return gesture
 *  (#3930). */
export function followLiveAgyPanes(panes: readonly Pane[]): Promise<void> {
  return followLivePanes(panes, readRecord);
}

/** The last read of a pane whose process has just exited (#3927). The record may hold
 *  an id the hook wrote while the window was hidden, and the poll stops at the exit,
 *  so this is the one read that can still learn it. Fire and forget: the follow
 *  applies its own result. */
export function readAgyRecordAtExit(pane: Pane): void {
  void followAgyConversation(pane);
}

/** The conversation a restored pane resumes (#3930), read before its resume line is
 *  built. A pane with no key keeps its saved id, and so does a read that fails. */
export function restoredAgyForPane(a: { agyHookKey?: string; sessionId: string; forkOf: string | null }): Promise<string> {
  return restoredAgyId(a, readRecord);
}

/** Whether the reconciler may bind a session by folder to this pane (#3927). A keyed
 *  pane is bound by folder only while the plugin is not reporting: its poll reported the
 *  record missing, and no record was ever seen. */
export function agyMayBindPane(p: Pane): boolean {
  return reconcileMayBindPane({ hookKey: p.agyHookKey, recordMissing: p.agyRecordMissing, recordSeen: p.agyRecordSeen });
}
