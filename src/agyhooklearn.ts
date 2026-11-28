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
