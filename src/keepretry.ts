// The automatic reconnect policy of a kept remote pane (#3980). Pure and DOM-free, with the
// clock injected, so the schedule is tested with a fake clock (test/keepretry.test.ts).
//
// Two triggers, and both only ever ATTACH (the launch is attach-only, so it exits 76 when
// the session is gone and never starts a new agent), and neither ever starts a machine:
//
//  - After a drop. The pane has a keep id, the spawn that dropped reported that it was inside
//    tmux, and ssh exited 255 unexpectedly. The pane waits 1, 3, 8, 20 and 45 seconds before
//    its five attempts, then stops and leaves the card. An attempt that comes back attached
//    (`tmux-attached`) starts the count again. A pane with no report (plain mode, or a report
//    that did not arrive) never retries: it shows today's card.
//  - After an app restart. A restored kept pane makes ONE attempt, when it is first on screen.
//    A failure leaves the card with the reason.
//
// Bounded and attach-only answer the two objections an earlier decision recorded against an
// automatic reconnect (docs/design/ssh-panes.md): a surprise reconnect can no longer enter a
// new conversation, and a server that bans repeated logins sees a bounded number of tries.
// The report is untrusted (any program on the machine can print it), and a forged one buys at
// most this bounded run of attach-only attempts.

import { reportIsTmux, SSH_EXIT_CONNECTION, type KeepReport } from "./tmuxkeep.ts";

/** The waits before each automatic attempt after a drop, in order. Five attempts. */
export const KEEP_RETRY_WAITS_MS: readonly number[] = [1_000, 3_000, 8_000, 20_000, 45_000];

/** How the spawn that just ended was started. Only a `retry` spawn may continue a run of
 *  attempts without a report of its own: a spawn that could not connect prints nothing. */
export type SpawnOrigin = "human" | "retry" | "restored";

/** What the policy reads about one exit. */
export interface KeepExit {
  keepId: string | null;
  code: number | null;
  /** A loomux-initiated kill. */
  expected: boolean;
  /** The report the ended spawn printed, or null. */
  report: KeepReport | null;
  origin: SpawnOrigin;
}

/** What to do after one exit. */
export type RetryStep =
  /** Wait until `dueAt`, then make attempt `attempt` of `of`. */
  | { kind: "wait"; attempt: number; of: number; dueAt: number }
  /** The attempts are used up. The card stays, with Reconnect. */
  | { kind: "exhausted" }
  /** This exit does not start or continue a run of attempts. */
  | { kind: "none" };

/** The policy for one pane. Created on the pane's first drop and kept for its life. */
export class KeepRetry {
  private used = 0;
  private stopped = false;
  private readonly now: () => number;
  private readonly waits: readonly number[];

  constructor(now: () => number, waits: readonly number[] = KEEP_RETRY_WAITS_MS) {
    this.now = now;
    this.waits = waits;
  }

  /** What to do after `exit`. Counts the attempt it schedules. */
  afterExit(exit: KeepExit): RetryStep {
    if (this.stopped || exit.keepId === null || exit.expected) return { kind: "none" };
    if (exit.code !== SSH_EXIT_CONNECTION) return { kind: "none" };
    // A spawn that came back attached shows the link works again: a new drop starts over.
    if (exit.report === "tmux-attached") this.used = 0;
    const inTmux = reportIsTmux(exit.report);
    const continuing = exit.origin === "retry" && exit.report === null;
    if (!inTmux && !continuing) return { kind: "none" };
    if (this.used >= this.waits.length) return { kind: "exhausted" };
    const wait = this.waits[this.used];
    this.used += 1;
    return { kind: "wait", attempt: this.used, of: this.waits.length, dueAt: this.now() + wait };
  }

  /** Stop retrying: the human said so, or an attempt was refused (a stopped machine, a
   *  missing connection). Only a human Reconnect starts it again. */
  stop(): void {
    this.stopped = true;
  }

  /** A human Reconnect: the human is in charge again, so the count and the stop reset. */
  humanReconnect(): void {
    this.stopped = false;
    this.used = 0;
  }

  get isStopped(): boolean {
    return this.stopped;
  }
}

/** Whole seconds left until `dueAt`, never below zero, for the countdown line. */
export function secondsLeft(dueAt: number, now: number): number {
  return Math.max(0, Math.ceil((dueAt - now) / 1000));
}

/** The countdown line of the Reconnect card. One paragraph. */
export function countdownText(step: { attempt: number; of: number; dueAt: number }, now: number): string {
  const left = secondsLeft(step.dueAt, now);
  return left > 0
    ? `Attaching again in ${left} s (attempt ${step.attempt} of ${step.of}).`
    : `Attaching again (attempt ${step.attempt} of ${step.of})…`;
}

/** The one automatic attempt of a restored kept pane: taken only when the pane is on
 *  screen, and never a second time. */
export class RestoredAttempt {
  private spent = false;

  /** True exactly once: the first call made while `onScreen` is true. */
  take(onScreen: boolean): boolean {
    if (this.spent || !onScreen) return false;
    this.spent = true;
    return true;
  }

  get isSpent(): boolean {
    return this.spent;
  }
}
