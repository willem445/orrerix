// The pure rules of machine power (#3952, step 3 of #3949). DOM-free and unit-tested
// (test/machinepowermodel.test.ts); `machinepower.ts` is the thin runtime over it and
// `machinesdialog.ts` the view.
//
// A machine may carry four commands in its profile (`sshprofile.ts`): start, stop, status
// and "resolve host". The backend runs one command and reports what happened
// (`run_machine_command`); it knows no cloud. This module is everything else:
//
//  1. turning a command's output into a state (`normalizeStatus`);
//  2. the text form of a command the dialog edits (`argvToText` / `textToArgv`) and
//     the preset placeholders (`fillPlaceholders`);
//  3. the validated host a resolve command printed, and the destination it rewrites;
//  4. the launch flow — status, start, wait, resolve, wait for ssh (`prepareMachine`),
//     with every step injected so a test drives it with fakes, a fake clock and a cancel;
//  5. the idle-stop decision (`IdleTracker`), clock-injected.
//
// NOTHING SECRET passes through here. A command is an argv the human typed. The output
// of a command is foreign text: it is matched against keyword tables and shown to the
// human, and it is never logged.

import { classifySshTest, type SshTestResult } from "./machinesmodel.ts";
import { PLACEHOLDER_NAMES, statusWordsFor, type PlaceholderName, type StatusWords } from "./machinepresets.ts";
import { sshDestinationOrNull, type SshProfile } from "./sshprofile.ts";

/** What `run_machine_command` returns — the wire shape, mirrored from
 *  `src-tauri/src/machinecmd.rs`. */
export type MachineCommandResult =
  | { kind: "exited"; code: number | null; stdoutTail: string; stderrTail: string }
  | { kind: "timedOut" }
  | { kind: "noProgram" }
  | { kind: "failed"; detail: string };

export type MachineStatus = "running" | "stopped" | "starting" | "stopping" | "unknown";

/** The words on a status chip. */
export function statusChipText(status: MachineStatus | "checking"): string {
  switch (status) {
    case "checking":
      return "checking…";
    case "unknown":
      return "status unknown";
    default:
      return status;
  }
}

// ---------------------------------------------------------------------------
// Status
// ---------------------------------------------------------------------------

/** The words every cloud uses, tried after a preset's own. Checked in the order
 *  starting, stopping, running, stopped: a transitional word wins, so "deallocating"
 *  never reads as a settled state. */
export const GENERIC_STATUS_WORDS: StatusWords = {
  starting: ["starting", "pending", "staging", "provisioning", "booting"],
  stopping: ["stopping", "deallocating", "shutting", "suspending"],
  running: ["running", "started", "online", "active"],
  stopped: ["stopped", "off", "halted", "deallocated", "shutoff", "poweredoff"],
};

const STATUS_ORDER = ["starting", "stopping", "running", "stopped"] as const;

/** The last non-blank line of `text`, trimmed. */
export function lastNonBlankLine(text: string): string {
  const lines = text
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean);
  return lines.length ? lines[lines.length - 1] : "";
}

/** Turn one status command's result into a state.
 *
 *  Only a clean exit is read at all: a failed, timed-out or missing command is
 *  `unknown`, never a guess. The state comes from the LAST line of output, split into
 *  whole lowercase words, and the preset's own words are tried before the generic ones.
 *  A line that says "not" anything is `unknown` — "not running" must never read as
 *  running. An unrecognised line is `unknown` too. */
export function normalizeStatus(result: MachineCommandResult, words: StatusWords | null = null): MachineStatus {
  if (result.kind !== "exited" || result.code !== 0) return "unknown";
  const tokens = lastNonBlankLine(result.stdoutTail)
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean);
  if (tokens.length === 0 || tokens.includes("not")) return "unknown";
  for (const table of words ? [words, GENERIC_STATUS_WORDS] : [GENERIC_STATUS_WORDS]) {
    for (const state of STATUS_ORDER) {
      if (table[state].some((w) => tokens.includes(w))) return state;
    }
  }
  return "unknown";
}

/** One sentence for a command that did not succeed, for the human. `what` is the
 *  command's role ("start", "status", …). The tail of stderr is foreign text and is
 *  shown, cut to one short line; it is not logged. */
export function describeCommandFailure(what: string, result: MachineCommandResult): string {
  switch (result.kind) {
    case "noProgram":
      return `The ${what} command could not run: its program is not installed or is not on your PATH.`;
    case "timedOut":
      return `The ${what} command did not finish in time, so it was stopped.`;
    case "failed":
      return `The ${what} command could not run: ${result.detail || "unknown error"}`;
    case "exited": {
      if (result.code === 0) return `The ${what} command finished.`;
      const said = lastNonBlankLine(result.stderrTail) || lastNonBlankLine(result.stdoutTail);
      const code = result.code === null ? "no exit code" : `exit code ${result.code}`;
      return `The ${what} command failed (${code})${said ? `: ${said.slice(0, 200)}` : "."}`;
    }
  }
}

/** Whether the command ran and exited with 0. */
export function commandSucceeded(result: MachineCommandResult): boolean {
  return result.kind === "exited" && result.code === 0;
}

// ---------------------------------------------------------------------------
// A command as text, and the preset placeholders
// ---------------------------------------------------------------------------

/** One word as the text field shows it: bare when it can be, otherwise quoted. The
 *  parser below reads exactly this, so a saved command round-trips. */
function quoteWord(word: string): string {
  if (word !== "" && !/[\s"']/.test(word)) return word;
  if (!word.includes("'")) return `'${word}'`;
  return `"${word.replace(/(["\\])/g, "\\$1")}"`;
}

/** A command as one line of text: words separated by spaces, a word with a space or a
 *  quote wrapped in quotes. */
export function argvToText(argv: readonly string[]): string {
  return argv.map(quoteWord).join(" ");
}

export type ArgvParse = { ok: true; argv: string[] } | { ok: false; error: string };

/** Read one line of text as a command's words.
 *
 *  Words are separated by whitespace. `'…'` keeps everything inside literally.
 *  `"…"` keeps everything inside too, except that `\"` and `\\` are an escaped quote
 *  and an escaped backslash. A backslash anywhere else is an ordinary character, so a
 *  Windows path needs no doubling. Quotes may sit inside a word (`--x='a b'`). No
 *  variable or command expansion exists: the words reach the program as written. */
export function textToArgv(text: string): ArgvParse {
  const argv: string[] = [];
  let word = "";
  let inWord = false;
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    if (/\s/.test(c)) {
      if (inWord) argv.push(word);
      word = "";
      inWord = false;
      i += 1;
    } else if (c === "'") {
      const end = text.indexOf("'", i + 1);
      if (end < 0) return { ok: false, error: "A single quote is not closed." };
      word += text.slice(i + 1, end);
      inWord = true;
      i = end + 1;
    } else if (c === '"') {
      let j = i + 1;
      let closed = false;
      while (j < text.length) {
        const d = text[j];
        if (d === "\\" && (text[j + 1] === '"' || text[j + 1] === "\\")) {
          word += text[j + 1];
          j += 2;
        } else if (d === '"') {
          closed = true;
          break;
        } else {
          word += d;
          j += 1;
        }
      }
      if (!closed) return { ok: false, error: "A double quote is not closed." };
      inWord = true;
      i = j + 1;
    } else {
      word += c;
      inWord = true;
      i += 1;
    }
  }
  if (inWord) argv.push(word);
  return { ok: true, argv };
}

const PLACEHOLDER_RE = new RegExp(`\\{(${PLACEHOLDER_NAMES.join("|")})\\}`, "g");

/** The placeholders a set of commands uses, in the canonical order. */
export function placeholdersIn(...argvs: readonly (readonly string[] | null | undefined)[]): PlaceholderName[] {
  const used = new Set<string>();
  for (const argv of argvs) {
    for (const word of argv ?? []) for (const m of word.matchAll(PLACEHOLDER_RE)) used.add(m[1]);
  }
  return PLACEHOLDER_NAMES.filter((n) => used.has(n));
}

/** Why a typed placeholder value is not acceptable, or null. It becomes part of one
 *  argv word, so a line break or NUL is refused, and so is an empty value. */
export function placeholderValueError(value: string): string | null {
  if (!value.trim()) return "Fill in every value the preset asks for.";
  if (/[\0\r\n]/.test(value) || value.length > 256) return "A value must be one line of at most 256 characters.";
  return null;
}

/** `argv` with each `{name}` replaced by its value. One pass, so a value that holds
 *  `{region}` is not expanded again. A name with no value stays as written. */
export function fillPlaceholders(
  argv: readonly string[],
  values: Partial<Record<PlaceholderName, string>>
): string[] {
  return argv.map((word) => word.replace(PLACEHOLDER_RE, (m, name: PlaceholderName) => values[name] ?? m));
}

/** The placeholders still written in `argv`. A command with one cannot be saved. */
export function unfilledPlaceholders(argv: readonly string[]): PlaceholderName[] {
  return placeholdersIn(argv);
}

// ---------------------------------------------------------------------------
// The resolved host
// ---------------------------------------------------------------------------

/** What a printed word may be to count as a host: a name or an address, starting with
 *  a letter or digit (so it can never be an ssh option), made of letters, digits and
 *  `. : -` and `_`. */
const HOST_RE = /^[A-Za-z0-9][A-Za-z0-9._:-]*$/;
const NOT_A_HOST = new Set(["none", "null", "nil", "undefined", "n/a"]);

/** The host a resolve command printed, or null.
 *
 *  Strict, because the value goes to ssh as a destination: the command must exit 0 and
 *  print exactly ONE non-blank line, that line one word with no whitespace, not starting
 *  with `-`, made only of host characters, at most 253 long. The words cloud CLIs print
 *  for "no value yet" (`None`, `null`) are refused. */
export function resolvedHostOrNull(result: MachineCommandResult): string | null {
  if (result.kind !== "exited" || result.code !== 0) return null;
  const lines = result.stdoutTail
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean);
  if (lines.length !== 1) return null;
  const host = lines[0];
  if (host.length > 253 || !HOST_RE.test(host) || NOT_A_HOST.has(host.toLowerCase())) return null;
  return host;
}

/** `destination` with its host part replaced by `host`, keeping a `user@` prefix, or
 *  null when the result is not a destination ssh may take. Never written to the
 *  profile: the caller uses it for one launch. */
export function rewriteDestination(destination: string, host: string): string | null {
  const at = destination.lastIndexOf("@");
  const next = at >= 0 ? `${destination.slice(0, at + 1)}${host}` : host;
  return sshDestinationOrNull(next);
}

// ---------------------------------------------------------------------------
// The launch flow
// ---------------------------------------------------------------------------

/** Where a launch has got to, for the progress line. */
export type PrepareStage =
  | { kind: "checking" }
  | { kind: "starting" }
  | { kind: "waiting-start"; elapsedMs: number }
  | { kind: "resolving" }
  | { kind: "waiting-ssh"; elapsedMs: number }
  | { kind: "ready" };

function seconds(ms: number): string {
  return `${Math.max(0, Math.round(ms / 1000))} s`;
}

/** The progress line for a stage. */
export function stageText(stage: PrepareStage, machine: string): string {
  switch (stage.kind) {
    case "checking":
      return `Checking ${machine}…`;
    case "starting":
      return `Starting ${machine}…`;
    case "waiting-start":
      return `Waiting for ${machine} to start… ${seconds(stage.elapsedMs)}`;
    case "resolving":
      return `Finding the address of ${machine}…`;
    case "waiting-ssh":
      return `Waiting for ssh on ${machine}… ${seconds(stage.elapsedMs)}`;
    case "ready":
      return `${machine} is ready.`;
  }
}

/** Every step a launch needs, injected. The runtime supplies the real ones and a test
 *  supplies fakes with a fake clock. */
export interface PrepareDeps {
  now(): number;
  /** Wait `ms`. A fake advances its clock. */
  sleep(ms: number): Promise<void>;
  /** Run one command through the backend runner. */
  run(argv: string[], timeoutMs: number): Promise<MachineCommandResult>;
  /** One non-interactive ssh test against `profile` (its destination may be rewritten). */
  testSsh(profile: SshProfile): Promise<SshTestResult>;
  progress(stage: PrepareStage): void;
  isCancelled(): boolean;
}

export interface PrepareLimits {
  /** How long to wait for the status to read `running`, counted from the start command. */
  powerWaitMs: number;
  /** How long to wait for ssh to answer, counted from `running`. */
  sshWaitMs: number;
  /** The deadline of the start command itself. */
  startTimeoutMs: number;
  /** The deadline of a status or resolve command. */
  queryTimeoutMs: number;
}

export const DEFAULT_PREPARE_LIMITS: PrepareLimits = {
  powerWaitMs: 5 * 60_000,
  sshWaitMs: 5 * 60_000,
  startTimeoutMs: 180_000,
  queryTimeoutMs: 60_000,
};

export type PrepareResult =
  | { ok: true; machine: SshProfile; started: boolean }
  | { ok: false; cancelled: boolean; message: string };

/** The wait between two polls: 2 s, growing by half each time, never over 10 s. */
export function backoffMs(attempt: number): number {
  return Math.min(10_000, Math.round(2000 * 1.5 ** attempt));
}

/** Whether a connection test shows that something answers on the port. A refused,
 *  unreachable or timed-out test means nothing answers yet. A login or host-key problem
 *  means the port IS up — the human fixes that in the pane. So does ssh exiting with a
 *  code other than 255 (it connected, and the test command ran badly). */
export function sshAnswered(result: SshTestResult): boolean {
  const kind = classifySshTest(result).kind;
  if (kind === "ok" || kind === "auth" || kind === "host-key-unknown" || kind === "host-key-changed") return true;
  return kind === "error" && result.kind === "exited" && result.code !== null && result.code !== 255;
}

function cancelledResult(): PrepareResult {
  return { ok: false, cancelled: true, message: "Cancelled. The launch did not go ahead." };
}

function failure(message: string): PrepareResult {
  return { ok: false, cancelled: false, message };
}

/** Get a machine ready for a launch, and return the machine to connect to.
 *
 *  A machine with no status command behaves as it did before this step — the same profile
 *  comes back untouched — unless it has a resolve command, which is still run.
 *
 *  With a status command:
 *   1. read the status. `running` goes on to step 3. `stopped` runs the start command
 *      (refused with a sentence when there is none) and then polls the status until it
 *      reads `running`, with growing waits, for at most `powerWaitMs`. `starting` and
 *      `stopping` are waited out. A status that cannot be read is not a reason to
 *      refuse: if ssh answers right now the launch goes ahead, and otherwise the launch
 *      is refused with what the status command said.
 *   2. (inside the poll of step 3, below.)
 *   3. poll until ssh answers, for at most `sshWaitMs`. Each round first runs the resolve
 *      command, when there is one — a cloud machine's address usually changes when it
 *      starts, so the saved destination is stale until now — and takes its host for this
 *      launch only. Then it runs one connection test against that destination. A login
 *      or host-key problem counts as "up" (`sshAnswered`).
 *
 *  Cancel is checked after every step. A start command already running cannot be taken
 *  back; the flow stops waiting for it. */
export async function prepareMachine(
  profile: SshProfile,
  deps: PrepareDeps,
  limits: PrepareLimits = DEFAULT_PREPARE_LIMITS
): Promise<PrepareResult> {
  const statusCmd = profile.powerStatus;
  const resolveCmd = profile.resolveHost;
  if (!statusCmd && !resolveCmd) return { ok: true, machine: profile, started: false };

  const words = statusWordsFor(profile.powerPreset);
  let machine = profile;
  let started = false;
  /** Why the status could not be read, when it could not. */
  let statusProblem: string | null = null;

  const resolveOnce = async (): Promise<{ host: string | null; why: string }> => {
    if (!resolveCmd) return { host: null, why: "" };
    deps.progress({ kind: "resolving" });
    const r = await deps.run([...resolveCmd], limits.queryTimeoutMs);
    const host = resolvedHostOrNull(r);
    if (host === null) {
      return {
        host: null,
        why: commandSucceeded(r)
          ? "The resolve-host command did not print one address."
          : describeCommandFailure("resolve-host", r),
      };
    }
    const dest = rewriteDestination(profile.destination, host);
    if (dest === null) return { host: null, why: "The resolve-host command printed an address ssh cannot use." };
    machine = { ...profile, destination: dest };
    return { host, why: "" };
  };

  if (statusCmd) {
    deps.progress({ kind: "checking" });
    let known = false;
    let waitStart = deps.now();
    let attempt = 0;
    for (;;) {
      const r = await deps.run([...statusCmd], limits.queryTimeoutMs);
      if (deps.isCancelled()) return cancelledResult();
      const status = normalizeStatus(r, words);
      if (status === "running") {
        statusProblem = null;
        break;
      }
      if (status === "unknown") {
        statusProblem = commandSucceeded(r)
          ? `The status command printed "${lastNonBlankLine(r.kind === "exited" ? r.stdoutTail : "").slice(0, 80)}", which orrerix does not recognise as a state.`
          : describeCommandFailure("status", r);
        // Nothing known yet: do not wait on a status that may never read. Try ssh.
        if (!known && !started) break;
      } else {
        statusProblem = null;
        known = true;
      }
      if (status === "stopped" && !started) {
        if (!profile.powerStart) {
          return failure("This machine is stopped, and it has no start command. Add one in Remote machines, or start it yourself.");
        }
        deps.progress({ kind: "starting" });
        const s = await deps.run([...profile.powerStart], limits.startTimeoutMs);
        if (deps.isCancelled()) return cancelledResult();
        if (!commandSucceeded(s)) return failure(describeCommandFailure("start", s));
        started = true;
        waitStart = deps.now();
        attempt = 0;
      }
      const elapsed = deps.now() - waitStart;
      if (elapsed >= limits.powerWaitMs) {
        return failure(
          started
            ? "The start command ran, but the machine still does not read as running. Check it in your cloud console."
            : `The machine did not become ready in time (${statusProblem ?? "its status never read as running"}).`
        );
      }
      deps.progress({ kind: "waiting-start", elapsedMs: elapsed });
      await deps.sleep(backoffMs(attempt));
      attempt += 1;
      if (deps.isCancelled()) return cancelledResult();
    }
  }

  // The machine is running, or its status could not be read, or it has no status command.
  if (!statusCmd) {
    // Only a resolve command: one try, no waiting. With no status there is no way to know
    // the machine is coming up, so a miss is a refusal.
    const once = await resolveOnce();
    if (deps.isCancelled()) return cancelledResult();
    return once.host === null ? failure(`${once.why} The launch did not go ahead.`) : { ok: true, machine, started };
  }
  const sshStart = deps.now();
  let attempt = 0;
  let lastWhy = "";
  for (;;) {
    const resolved = await resolveOnce();
    if (deps.isCancelled()) return cancelledResult();
    if (resolved.host === null && resolveCmd) lastWhy = resolved.why;
    if (resolved.host !== null || !resolveCmd) {
      const test = await deps.testSsh(machine);
      if (deps.isCancelled()) return cancelledResult();
      const verdict = classifySshTest(test);
      if (verdict.kind === "no-ssh") return failure(verdict.message);
      if (sshAnswered(test)) {
        deps.progress({ kind: "ready" });
        return { ok: true, machine, started };
      }
      lastWhy = verdict.message;
    }
    if (statusProblem !== null && !started) {
      // The status was unreadable and ssh does not answer: say what the status said.
      return failure(`${statusProblem} The machine did not answer ssh either, so it was not started.`);
    }
    const elapsed = deps.now() - sshStart;
    if (elapsed >= limits.sshWaitMs) {
      return failure(`The machine is running, but ssh did not answer in time. ${lastWhy}`.trim());
    }
    deps.progress({ kind: "waiting-ssh", elapsedMs: elapsed });
    await deps.sleep(backoffMs(attempt));
    attempt += 1;
    if (deps.isCancelled()) return cancelledResult();
  }
}

// ---------------------------------------------------------------------------
// Idle stop
// ---------------------------------------------------------------------------

/** What the idle tracker asks the runtime to do. */
export type IdleAction =
  | { kind: "warn"; id: string; minutes: number; graceMs: number }
  | { kind: "stop"; id: string };

/** The part of a machine the idle rule reads. */
export interface IdleMachine {
  id: string;
  idleStopMinutes?: number;
  /** Whether the machine has a stop command. */
  canStop: boolean;
}

export const IDLE_GRACE_MS = 60_000;

/** The idle-stop rule, with the clock passed in.
 *
 *  A machine is in use while any live pane is on it. Only a machine with an idle limit
 *  and a stop command is looked at, and only after orrerix has SEEN it in use since the
 *  app started — so opening orrerix never stops a machine you are using from another
 *  place. When the last pane closes the clock starts. At the limit the tracker asks for a
 *  warning; the human may answer `keepRunning`. A grace later it asks for the stop. A
 *  pane that opens meanwhile cancels both. After a stop the machine must be seen in use
 *  again before it can be stopped again.
 *
 *  The clock starts at the first tick that sees the machine empty, so the limit can run
 *  up to one tick late. The runtime ticks every minute. */
export class IdleTracker {
  private readonly seen = new Set<string>();
  private readonly emptySince = new Map<string, number>();
  private readonly warnedAt = new Map<string, number>();
  private readonly graceMs: number;

  constructor(graceMs: number = IDLE_GRACE_MS) {
    this.graceMs = graceMs;
  }

  /** One look at every machine. `livePanes(id)` counts the live panes on a machine. */
  tick(now: number, machines: readonly IdleMachine[], livePanes: (id: string) => number): IdleAction[] {
    const actions: IdleAction[] = [];
    const eligible = new Set(
      machines.filter((m) => m.idleStopMinutes !== undefined && m.canStop).map((m) => m.id)
    );
    for (const id of [...this.seen, ...this.emptySince.keys(), ...this.warnedAt.keys()]) {
      if (!eligible.has(id)) this.forget(id);
    }
    for (const m of machines) {
      if (!eligible.has(m.id) || m.idleStopMinutes === undefined) continue;
      if (livePanes(m.id) > 0) {
        this.seen.add(m.id);
        this.emptySince.delete(m.id);
        this.warnedAt.delete(m.id);
        continue;
      }
      if (!this.seen.has(m.id)) continue;
      if (!this.emptySince.has(m.id)) this.emptySince.set(m.id, now);
      const warned = this.warnedAt.get(m.id);
      if (warned !== undefined) {
        if (now - warned >= this.graceMs) {
          this.forget(m.id);
          actions.push({ kind: "stop", id: m.id });
        }
      } else if (now - (this.emptySince.get(m.id) ?? now) >= m.idleStopMinutes * 60_000) {
        this.warnedAt.set(m.id, now);
        actions.push({ kind: "warn", id: m.id, minutes: m.idleStopMinutes, graceMs: this.graceMs });
      }
    }
    return actions;
  }

  /** The human chose "Keep running": cancel the warning and start the clock again. */
  keepRunning(id: string, now: number): void {
    this.warnedAt.delete(id);
    if (this.seen.has(id)) this.emptySince.set(id, now);
  }

  private forget(id: string): void {
    this.seen.delete(id);
    this.emptySince.delete(id);
    this.warnedAt.delete(id);
  }

  /** Whether a warning is pending for `id`. For the runtime and for tests. */
  isWarned(id: string): boolean {
    return this.warnedAt.has(id);
  }
}
