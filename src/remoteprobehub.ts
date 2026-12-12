// The lifetime of the background ssh sessions (#3953): who holds one, when one opens, when
// one closes, and what happens when a machine cannot be read. Pure over injected I/O and a
// clock, so a test drives every rule with fakes. The real I/O is `remoteprobe.ts`.
//
// THE RULES
//
//  - **Reference counted per machine.** A holder is a live remote pane or the launcher's
//    folder browser. The first read after `acquire` opens the session (lazily: a machine
//    nobody reads costs nothing). When the last holder lets go, the session lingers for
//    `LINGER_MS` and then closes. A new holder inside the linger keeps it.
//  - **Reads need a holder.** A read with no holder is refused and opens nothing, so a
//    session cannot outlive the thing that wanted it.
//  - **A machine that cannot be read goes quiet, and stays quiet.** A login that needs a
//    prompt (password only, a locked key) or an unknown host key ends the open with an ssh
//    answer a retry cannot change. That machine is "unavailable" until a HUMAN acts on it
//    (`reset`: a Reconnect, a Start, a launch, editing or testing it in the dialog). It is
//    never retried on a timer: a server that bans repeated failed logins (fail2ban's default
//    is five in ten minutes) would otherwise ban the human's own reconnects too. A failure
//    that may pass (a timeout, an unreachable network, a missing client) backs off
//    exponentially, from one minute to a cap of one hour, and a success starts it over. While
//    quiet, every read answers at once with no new connection and never a prompt. The caller
//    shows nothing: no chip, no suggestions, no discovery.
//  - **A hold can be tied to something that may vanish.** `acquire(id, alive)` is released by
//    a sweep when `alive()` turns false, so a holder removed without a teardown (a form
//    closed by Enter, a pane that went away) cannot keep a session open until exit.
//  - **One open at a time per machine.** Reads that arrive while it opens share it.
//  - **A dead or timed-out session is gone.** The next read opens a new one, once: a read
//    never loops reopening.

import { openFailureIsTransient, type ProbeOp, type ProbeOpenResult, type ProbeReply } from "./remoteprobemodel.ts";

/** How long a session stays open after its last holder lets go. */
export const LINGER_MS = 30_000;

/** The first quiet time after a failure that may pass (a timeout, an unreachable network),
 *  and after a missing client or a refusal. Each failure in a row doubles it. */
export const BACKOFF_BASE_MS = 60_000;
export const BACKOFF_BROKEN_BASE_MS = 300_000;
/** The longest quiet time of a failure that may pass: one hour. */
export const BACKOFF_CAP_MS = 60 * 60_000;

/** The quiet time after the `failures`-th failure in a row (1 is the first). */
export function backoffMs(failures: number, baseMs: number): number {
  return Math.min(BACKOFF_CAP_MS, baseMs * 2 ** Math.max(0, failures - 1));
}

/** How often a hold tied to an element is checked (see `acquire`). */
export const SWEEP_MS = 10_000;
/** After a request that ran out of time, the machine is not asked again for this long. */
export const COOLDOWN_SLOW_MS = 15_000;

/** The default deadline of one read, in ms. */
export const READ_TIMEOUT_MS = 15_000;

export interface ProbeIo {
  open(machineId: string, hostArgs: string[]): Promise<ProbeOpenResult>;
  request(machineId: string, op: ProbeOp, arg: string, timeoutMs: number): Promise<ProbeReply>;
  close(machineId: string): Promise<void>;
}

export interface ProbeClock {
  now(): number;
  setTimer(fn: () => void, ms: number): unknown;
  clearTimer(handle: unknown): void;
}

/** The result of one read. A failure carries WHY, so a caller can tell "nothing here"
 *  (an `ok` with no lines) from "cannot tell" (`unavailable`). */
export type ProbeRead =
  | { ok: true; lines: string[]; truncated: boolean }
  | { ok: false; reason: "not-held" | "unavailable" | "no-host" | "timed-out" | "refused" | "failed" };

export type MachineState = "idle" | "opening" | "ready" | "unavailable";

interface Entry {
  holders: number;
  state: MachineState;
  /** Until when an unavailable machine stays quiet. Infinity: until a human acts. */
  quietUntil: number;
  /** Failures in a row, for the backoff. A success or a reset sets it to zero. */
  failures: number;
  /** Holds tied to something that may vanish, with the release of each. */
  guards: Map<() => boolean, () => void>;
  opening: Promise<boolean> | null;
  linger: unknown;
}

export class ProbeHub {
  private readonly machines = new Map<string, Entry>();
  // Explicit fields, not constructor parameter properties: `node --test` strips types and
  // does not compile that syntax.
  private readonly io: ProbeIo;
  private readonly clock: ProbeClock;
  /** The host arguments of a machine (`sshProbeArgs`), or null when the machine is gone. */
  private readonly hostArgsFor: (machineId: string) => Promise<string[] | null>;

  constructor(io: ProbeIo, clock: ProbeClock, hostArgsFor: (machineId: string) => Promise<string[] | null>) {
    this.io = io;
    this.clock = clock;
    this.hostArgsFor = hostArgsFor;
  }

  private entry(id: string): Entry {
    let e = this.machines.get(id);
    if (!e) {
      e = { holders: 0, state: "idle", quietUntil: 0, failures: 0, guards: new Map(), opening: null, linger: null };
      this.machines.set(id, e);
    }
    return e;
  }

  /** How many holders a machine has. */
  holders(id: string): number {
    return this.machines.get(id)?.holders ?? 0;
  }

  /** What the machine's session is doing. An unavailable machine whose quiet time has
   *  passed reads as idle; one that was refused stays unavailable until a reset. */
  state(id: string): MachineState {
    const e = this.machines.get(id);
    if (!e) return "idle";
    if (e.state === "unavailable" && this.clock.now() >= e.quietUntil) return "idle";
    return e.state;
  }

  /** Take a hold on a machine. Returns the release, which is safe to call twice. With
   *  `alive`, the hold is also released by a sweep once `alive()` is false (it is checked
   *  every `SWEEP_MS`), for a holder that can go away with no teardown call. */
  acquire(id: string, alive?: () => boolean): () => void {
    const e = this.entry(id);
    e.holders++;
    if (e.linger !== null) {
      this.clock.clearTimer(e.linger);
      e.linger = null;
    }
    let released = false;
    const release = () => {
      if (released) return;
      released = true;
      if (alive) e.guards.delete(alive);
      this.release(id);
    };
    if (alive) {
      e.guards.set(alive, release);
      this.armSweep();
    }
    return release;
  }

  private sweepTimer: unknown = null;

  private armSweep(): void {
    if (this.sweepTimer !== null) return;
    this.sweepTimer = this.clock.setTimer(() => {
      this.sweepTimer = null;
      let guarded = 0;
      for (const e of [...this.machines.values()]) {
        for (const [alive, release] of [...e.guards]) {
          let ok = true;
          try {
            ok = alive();
          } catch {
            ok = false;
          }
          if (ok) guarded++;
          else release();
        }
      }
      if (guarded > 0) this.armSweep();
    }, SWEEP_MS);
  }

  private release(id: string): void {
    const e = this.machines.get(id);
    if (!e || e.holders === 0) return;
    e.holders--;
    if (e.holders > 0 || e.linger !== null) return;
    e.linger = this.clock.setTimer(() => {
      e.linger = null;
      if (e.holders === 0) void this.shut(id);
    }, LINGER_MS);
  }

  /** Close a machine's session and forget what was learned about it. */
  private async shut(id: string): Promise<void> {
    const e = this.machines.get(id);
    if (!e) return;
    const wasOpen = e.state === "ready" || e.opening !== null;
    if (e.state !== "unavailable") e.state = "idle";
    if (wasOpen) await this.io.close(id).catch(() => undefined);
    if (e.holders === 0 && e.state === "idle" && e.linger === null) this.machines.delete(id);
  }

  /** Forget that a machine was unavailable, so the next read tries at once. For a human
   *  action that may have fixed it (an edit, a Reconnect, a Start). */
  reset(id: string): void {
    const e = this.machines.get(id);
    if (e) {
      e.failures = 0;
      if (e.state === "unavailable") {
        e.state = "idle";
        e.quietUntil = 0;
      }
    }
  }

  /** End every session now (the window is closing, or a test ends). */
  async closeAll(): Promise<void> {
    for (const [id, e] of [...this.machines]) {
      if (e.linger !== null) this.clock.clearTimer(e.linger);
      e.linger = null;
      e.holders = 0;
      await this.shut(id);
    }
  }

  private quiet(e: Entry, ms: number): void {
    e.state = "unavailable";
    e.quietUntil = this.clock.now() + ms;
  }

  /** An open failed. `baseMs` is the first backoff; `permanent` stays quiet until reset. */
  private failOpen(e: Entry, baseMs: number, permanent: boolean): void {
    e.failures++;
    this.quiet(e, permanent ? Infinity : backoffMs(e.failures, baseMs));
  }

  /** Open if needed. Resolves true when a session is ready. */
  private ensureOpen(id: string, e: Entry): Promise<boolean> {
    if (e.state === "ready") return Promise.resolve(true);
    if (e.opening) return e.opening;
    const run = async (): Promise<boolean> => {
      e.state = "opening";
      let hostArgs: string[] | null;
      try {
        hostArgs = await this.hostArgsFor(id);
      } catch {
        hostArgs = null;
      }
      if (hostArgs === null) {
        // The machine is gone, or its list could not be read: back off.
        this.failOpen(e, BACKOFF_BASE_MS, false);
        return false;
      }
      let result: ProbeOpenResult;
      try {
        result = await this.io.open(id, hostArgs);
      } catch {
        result = { kind: "failed", detail: "the open call failed" };
      }
      if (result.kind === "ready") {
        // The last holder may have left while this opened; the linger timer set then
        // found nothing to close. Close now rather than leave a session with no owner.
        e.state = "ready";
        e.failures = 0;
        if (e.holders === 0 && e.linger === null) void this.shut(id);
        return true;
      }
      if (result.kind === "unavailable") {
        // ssh ran and refused: a login that needs a prompt, a host key. Only a human changes that.
        this.failOpen(e, BACKOFF_BASE_MS, !openFailureIsTransient(result.stderrTail));
      } else if (result.kind === "timedOut") {
        this.failOpen(e, BACKOFF_BASE_MS, false);
      } else {
        this.failOpen(e, BACKOFF_BROKEN_BASE_MS, false);
      }
      return false;
    };
    e.opening = run().finally(() => {
      e.opening = null;
    });
    return e.opening;
  }

  /** One read. Never throws: every failure is a `ProbeRead` that says why. */
  async read(id: string, op: ProbeOp, arg: string, timeoutMs = READ_TIMEOUT_MS): Promise<ProbeRead> {
    const e = this.machines.get(id);
    if (!e || e.holders === 0) return { ok: false, reason: "not-held" };
    if (e.state === "unavailable") {
      if (this.clock.now() < e.quietUntil) return { ok: false, reason: "unavailable" };
      e.state = "idle";
    }
    // At most one reopen: a session that died between two reads is replaced once.
    for (let attempt = 0; attempt < 2; attempt++) {
      if (!(await this.ensureOpen(id, e))) return { ok: false, reason: "unavailable" };
      let reply: ProbeReply;
      try {
        reply = await this.io.request(id, op, arg, timeoutMs);
      } catch {
        return { ok: false, reason: "failed" };
      }
      switch (reply.kind) {
        case "ok":
          return { ok: true, lines: reply.lines, truncated: reply.truncated };
        case "refused":
          return { ok: false, reason: "refused" };
        case "timedOut":
          // The backend ended the session. Do not ask again at once.
          e.state = "idle";
          this.quiet(e, COOLDOWN_SLOW_MS);
          return { ok: false, reason: "timed-out" };
        case "notOpen":
        case "dead":
          e.state = "idle";
          continue;
      }
    }
    this.failOpen(e, BACKOFF_BASE_MS, false);
    return { ok: false, reason: "unavailable" };
  }
}
