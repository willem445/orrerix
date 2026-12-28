// Keep a remote agent running when the connection drops (#3980). Pure and DOM-free,
// so `node --test` loads it directly (test/tmuxkeep.test.ts).
//
// A remote agent pane runs its CLI on the tty that `ssh -t` allocated. When the local
// `ssh` dies (a Wi-Fi drop, a laptop lid, an app restart), sshd closes that tty and the
// agent gets SIGHUP. With the machine's `keepSessions` switch on, the launch instead
// runs the CLI inside a named tmux session on Orrerix's own tmux server, so the agent
// keeps running and the pane can attach to it again.
//
// This module holds every part of that decision that is text or a rule:
//
//  - the session name (the "keep id") and its one validating pattern;
//  - the switch's default (`KEEP_SESSIONS_DEFAULT`, ONE constant) and `keepFor`, the one
//    rule that says whether a launch is kept;
//  - the tmux options, as data, and `KEEP_SCRIPT`, the constant `sh` script generated
//    from them, which the remote command runs;
//  - the in-band report the script prints, and how the pane reads it;
//  - what an ssh exit code means for a kept pane.
//
// Every tmux command line is built here or in `src-tauri/src/tmuxend.rs`; the rest of the
// app holds only the id, the report and the exit. The design note is
// docs/design/remote-session-keep.md.

import type { RemoteShell } from "./sshcommand.ts";

/** The switch's value when a machine does not set it. ONE constant, so a change of
 *  default is a one-line edit. A machine records `keepSessions` only when it differs
 *  from this value (see `machineFromDraft`), so a change here reaches every machine
 *  whose owner never changed the box. */
export const KEEP_SESSIONS_DEFAULT = true;

/** A detached session that no client has attached for this many days is ended by the
 *  next launch on the same machine (the sweep in `KEEP_SCRIPT`). It catches what an end
 *  that could not reach the machine missed. */
export const KEEP_SWEEP_DAYS = 7;

/** The OSC number of the in-band report. The script and the pane's handler both read
 *  this one constant. Chosen from the private range no terminal assigns. */
export const KEEP_REPORT_OSC = 7979;

/** The tag that opens every report payload, so another program's OSC 7979 (if one ever
 *  exists) is not read as ours. */
export const KEEP_REPORT_TAG = "orrerix-keep";

/** `orx-` and 16 lowercase hex digits. tmux refuses `.` and `:` in a session name; this
 *  alphabet has neither. Opaque on purpose: no CLI name and no host in it. */
export const KEEP_ID_PATTERN = /^orx-[0-9a-f]{16}$/;

/** A new keep id from a UUID. `uuid` is injected so the rule is testable; the runtime
 *  passes the webview's `crypto.randomUUID` (never a getrandom crate: CLAUDE.md
 *  constraint 2 governs the Rust graph). The first 16 hex digits of a v4 UUID carry 60
 *  random bits, which is far more than one account's sessions need. */
export function mintKeepId(uuid: () => string = () => crypto.randomUUID()): string {
  const hex = uuid().toLowerCase().replace(/[^0-9a-f]/g, "");
  const id = `orx-${hex.slice(0, 16)}`;
  if (!KEEP_ID_PATTERN.test(id)) throw new Error("mintKeepId: the UUID source gave too few hex digits");
  return id;
}

/** A keep id read from disk or from another module, or null when it is not one. The
 *  same shape check as `agyHookKey`: a value that is not an id reads as absent. */
export function decodeKeepId(v: unknown): string | null {
  return typeof v === "string" && KEEP_ID_PATTERN.test(v) ? v : null;
}

/** The part of a machine `keepFor` reads. Structural, so this module needs no import
 *  of the profile store. */
export interface KeepMachine {
  remoteShell: RemoteShell;
  keepSessions?: boolean;
}

/** Whether the machine's switch is on: its own value, or the default when it has none. */
export function keepSessionsOn(machine: { keepSessions?: boolean }): boolean {
  return machine.keepSessions ?? KEEP_SESSIONS_DEFAULT;
}

/** Whether one launch on `machine` runs inside a kept session.
 *
 *  - Only a POSIX machine. A `cmd` machine has no tmux and the cmd builder ignores
 *    `keep`.
 *  - Only with a remote command. A plain login shell is out of scope.
 *  - A RECORDED id wins over the switch. Attaching to a session that exists is the only
 *    way not to start a second agent beside the first, so a pane that has one keeps
 *    using it even after the human turns the switch off.
 *  - Otherwise the switch decides. */
export function keepFor(machine: KeepMachine, hasCommand: boolean, recordedId: string | null): boolean {
  if (machine.remoteShell !== "posix" || !hasCommand) return false;
  if (recordedId !== null) return true;
  return keepSessionsOn(machine);
}

// ---------------------------------------------------------------------------
// The tmux options
// ---------------------------------------------------------------------------

/** One `set-option` the script applies before the first session. */
export interface KeepOption {
  name: string;
  /** The value. Written into the script inside double quotes. Only `default-terminal`
   *  holds a shell variable (`$dt`, which the script sets from `infocmp`); every other
   *  value is a literal, and a test pins that. */
  value: string;
  /** `-a`: append to the option rather than replace it. */
  append?: boolean;
  /** `-q`: an option this tmux does not know is not an error. For the options newer
   *  than the 3.0 floor. */
  quiet?: boolean;
  /** Why the option is set. Shown nowhere; it is the reason a reader needs. */
  why: string;
}

/** The options that make tmux invisible inside the pane. They are set in the SAME tmux
 *  invocation that creates the first session, so no session ever starts under the
 *  defaults. Our server reads no config file (`-f /dev/null`), so these are the whole
 *  of its configuration, and the human's own tmux server is never touched. Each fact is
 *  cited in docs/design/remote-session-keep.md. */
export const KEEP_OPTIONS: readonly KeepOption[] = [
  { name: "status", value: "off", why: "Every row belongs to the CLI." },
  { name: "prefix", value: "None", why: "No key is taken. Ctrl+B reaches the CLI." },
  { name: "prefix2", value: "None", why: "No second prefix key either." },
  { name: "mouse", value: "off", why: "xterm keeps its own selection and wheel." },
  { name: "escape-time", value: "10", why: "A lone Esc is not held. 10 ms is tmux's own default since 3.5." },
  { name: "default-terminal", value: "$dt", why: "tmux requires a screen or tmux terminal type inside." },
  {
    name: "terminal-overrides",
    value: ",*:smcup@:rmcup@:indn@",
    append: true,
    why: "Keep the outer terminal on its main screen and scroll with line feeds, so output enters xterm's scrollback.",
  },
  { name: "terminal-overrides", value: ",*:Tc", append: true, why: "24-bit colour passes through." },
  { name: "set-clipboard", value: "on", why: "A CLI's OSC 52 copy reaches the app's clipboard handler." },
  { name: "focus-events", value: "on", why: "Claude Code's tmux page asks for it." },
  { name: "history-limit", value: "20000", why: "What a reattach can replay into the pane." },
  { name: "allow-rename", value: "off", why: "No window renames." },
  { name: "extended-keys", value: "on", quiet: true, why: "Claude Code's tmux page asks for it (tmux 3.2)." },
  {
    name: "terminal-features",
    value: ",xterm*:extkeys",
    append: true,
    quiet: true,
    why: "Claude Code's tmux page asks for it (tmux 3.2).",
  },
  { name: "allow-passthrough", value: "on", quiet: true, why: "Claude Code's tmux page asks for it (tmux 3.3)." },
];

/** The option list as tmux command words for the script: `set -g "status" "off" ";" …`.
 *  Every word is double-quoted, and the list ends with a `";"` so the session command
 *  follows in the same invocation. */
export function keepOptionWords(options: readonly KeepOption[] = KEEP_OPTIONS): string {
  return options
    .map((o) => `set -g${o.quiet ? "q" : ""}${o.append ? "a" : ""} "${o.name}" "${o.value}" ";"`)
    .join(" ");
}

// ---------------------------------------------------------------------------
// The script
// ---------------------------------------------------------------------------

/** What runs inside the tmux session: the CLI, and when it fails, a line with its
 *  status and a wait for Enter. tmux closes the window when its program exits, and an
 *  error that flashes past is no error at all. Passed to the script as a positional
 *  parameter (so it needs no quoting inside the script), and from there to tmux as an
 *  argument of `sh -c`. */
export const RUN_WRAPPER =
  `"$@"; s=$?; if [ "$s" -ne 0 ]; then ` +
  `printf "\\norrerix: the agent exited with status %s. Press Enter to close this session.\\n" "$s"; ` +
  `read -r x; fi; exit "$s"`;

/** One clause per line, joined by a space into ONE line. Reading guide:
 *
 *   1. Check the arguments. A wrong one exits 64 and starts nothing.
 *   2. Detect tmux: missing, or a major version below 3, is plain mode. Plain mode is
 *      today's launch (`cd` then `exec`), after one report. An attach-only launch never
 *      starts the CLI: with no tmux it reports the plain state and exits 76.
 *   3. Sweep: end every session of ours that is not this one, has no client and was
 *      last attached (or created, when never attached) more than the sweep days ago.
 *   4. Attach or create. An existing session: report, clear the screen and the
 *      scrollback (an automatic attempt does not reset the terminal itself, so a failed
 *      one leaves the pane's history alone), print the session's history when it has
 *      any, push it into the outer scrollback with one line feed per row, attach. None
 *      and mode `attach`: report `gone`, exit 76. None and mode `create`: report, `cd`,
 *      and create it with the wrapper and the CLI words as separate arguments.
 *
 *      Separate arguments are NOT taken verbatim by tmux. tmux splits its whole argument
 *      list into commands at every argument whose last character is `;`, unless that
 *      `;` follows a backslash, and then it removes the backslash (`cmd_parse_from_arguments`
 *      in cmd-parse.y, the same rule in 3.0 and 3.4). So a CLI word `x;` followed by
 *      `run-shell` would run a tmux command on the machine. The script therefore puts a
 *      backslash before the final `;` of every such word, which tmux takes back off:
 *      `a;` is sent as `a\;`, and `b\;` as `b\\;`. The backslash is made with
 *      `printf "\134"` so the script text holds no doubled backslash. The session's
 *      folder is the client's (the script `cd`s first) and is never passed as `-c`,
 *      whose value tmux expands as a format (`#(…)` runs a command).
 *
 *      The options go first in the same invocation, but only when our server has no
 *      session yet.
 *   5. Say how it ended: the session still exists is 75 (detached, alive); otherwise
 *      the tmux client's own status.
 *
 *  Every tmux call is `tmux -L orrerix -f /dev/null -u`: our own server on our own
 *  socket, with no config file read. */
const KEEP_LINES: readonly string[] = [
  `w=$1; id=$2; dir=$3; mode=$4; days=$5; shift 5;`,
  `case $id in orx-*) ;; *) exit 64;; esac;`,
  `case \${id#orx-} in *[!0-9a-f]*) exit 64;; esac;`,
  `[ \${#id} -eq 20 ] || exit 64;`,
  `case $mode in create|attach) ;; *) exit 64;; esac;`,
  `case $days in ""|*[!0-9]*) exit 64;; esac;`,
  `[ $# -gt 0 ] || exit 64;`,
  `rep() { printf "\\033]${KEEP_REPORT_OSC};${KEEP_REPORT_TAG};%s\\007" "$1"; };`,
  `tm() { tmux -L orrerix -f /dev/null -u "$@"; };`,
  `v=$(tmux -V 2>/dev/null) || v="";`,
  `case $v in "tmux "[0-2]|"tmux "[0-2].*) k=plain-old;; "tmux "?*) k=tmux;; *) k=plain-missing;; esac;`,
  `if [ "$k" != tmux ]; then`,
  `rep "$k";`,
  `if [ "$mode" = attach ]; then exit 76; fi;`,
  `if [ -n "$dir" ]; then cd -- "$dir" || exit 1; fi;`,
  `exec "$@"; fi;`,
  `now=$(date +%s 2>/dev/null); case $now in ""|*[!0-9]*) now=0;; esac;`,
  `if [ "$now" -gt 0 ]; then`,
  `tm list-sessions -F "#{session_name} #{session_attached} #{session_last_attached} #{session_created}" </dev/null 2>/dev/null |`,
  `while read -r n a l c; do`,
  `case $n in orx-*) ;; *) continue;; esac;`,
  `case \${n#orx-} in *[!0-9a-f]*) continue;; esac;`,
  `[ \${#n} -eq 20 ] || continue;`,
  `[ "$n" = "$id" ] && continue;`,
  `[ "$a" = 0 ] || continue;`,
  `case $l in ""|0|*[!0-9]*) l=$c;; esac;`,
  `case $l in ""|*[!0-9]*) continue;; esac;`,
  `if [ $((now - l)) -gt $((days * 86400)) ]; then tm kill-session -t "=$n" </dev/null >/dev/null 2>&1; fi;`,
  `done; fi;`,
  `if tm has-session -t "=$id" 2>/dev/null; then`,
  `rep tmux-attached;`,
  `printf "\\033[H\\033[2J\\033[3J\\033[!p";`,
  `r=$(stty size 2>/dev/null); r=\${r%% *}; case $r in ""|*[!0-9]*) r=24;; esac;`,
  `h=$(tm display-message -p -t "=$id:" "#{history_size}" 2>/dev/null); case $h in ""|*[!0-9]*) h=0;; esac;`,
  `if [ "$h" -gt 0 ]; then tm capture-pane -p -e -J -S - -E -1 -t "=$id:" 2>/dev/null;`,
  `i=0; while [ "$i" -lt "$r" ]; do printf "\\n"; i=$((i + 1)); done; fi;`,
  `tm attach-session -d -t "=$id"; s=$?;`,
  `elif [ "$mode" = attach ]; then rep gone; exit 76;`,
  `else rep tmux-new;`,
  `if [ -n "$dir" ]; then cd -- "$dir" || exit 1; fi;`,
  `b=$(printf "\\134"); n=$#;`,
  `while [ "$n" -gt 0 ]; do a=$1; shift; case $a in *";") a=\${a%";"}$b";";; esac; set -- "$@" "$a"; n=$((n - 1)); done;`,
  `if tm list-sessions >/dev/null 2>&1; then`,
  `tm new-session -s "$id" sh -c "$w" orrerix-run "$@"; s=$?;`,
  `else if infocmp tmux-256color >/dev/null 2>&1; then dt=tmux-256color; else dt=screen-256color; fi;`,
  `tm ${keepOptionWords()} new-session -s "$id" sh -c "$w" orrerix-run "$@"; s=$?; fi; fi;`,
  `if tm has-session -t "=$id" 2>/dev/null; then exit 75; fi;`,
  `exit "$s"`,
];

/** The script, as one line of `sh`. A constant: every value reaches it as a positional
 *  parameter. Its text rules are pinned by tests: one line, no single quote (it sits
 *  inside `'…'`), no backslash before a double quote and none at the end (the Windows
 *  argv hazard `cmdQuote` documents), no doubled backslash (fish reads `\\` inside
 *  single quotes as one backslash, and the account's shell parses the wrap), and short. */
export const KEEP_SCRIPT: string = KEEP_LINES.join(" ");

/** The name the script sees as `$0`. */
export const KEEP_ARGV0 = "orrerix-keep";

/** A kept launch: the session id, and whether this launch may only attach. */
export interface KeepLaunch {
  id: string;
  /** True for an automatic attempt: attach to the session, or exit 76. Never create. */
  attachOnly: boolean;
}

/** The positional parameters of one kept launch (the wrapper, the id, the folder, the
 *  mode, the sweep days), then the CLI
 *  words. Throws on an id that is not one: the id is spliced into nothing, but a wrong
 *  one would name a session the end command cannot reach. */
export function keepScriptArgs(keep: KeepLaunch, remoteCwd: string | undefined, command: readonly string[]): string[] {
  if (!KEEP_ID_PATTERN.test(keep.id)) throw new Error(`keepScriptArgs: not a keep id: ${JSON.stringify(keep.id)}`);
  if (command.length === 0) throw new Error("keepScriptArgs: a kept launch needs a remote command");
  return [RUN_WRAPPER, keep.id, remoteCwd ?? "", keep.attachOnly ? "attach" : "create", String(KEEP_SWEEP_DAYS), ...command];
}

// ---------------------------------------------------------------------------
// The report and the exit
// ---------------------------------------------------------------------------

/** How the script entered (or did not enter) the session. */
export type KeepReport = "tmux-new" | "tmux-attached" | "plain-missing" | "plain-old" | "gone";

const KEEP_REPORTS: readonly KeepReport[] = ["tmux-new", "tmux-attached", "plain-missing", "plain-old", "gone"];

/** The report in an OSC 7979 payload (`orrerix-keep;<state>`), or null. Any program on
 *  the machine can print one, so nothing that costs anything reads it alone: it allows
 *  at most the bounded attach-only attempts, and the end decision never reads it. */
export function parseKeepReport(payload: string): KeepReport | null {
  const prefix = `${KEEP_REPORT_TAG};`;
  if (!payload.startsWith(prefix)) return null;
  const state = payload.slice(prefix.length);
  return (KEEP_REPORTS as readonly string[]).includes(state) ? (state as KeepReport) : null;
}

/** Whether a report says the launch is inside tmux. */
export function reportIsTmux(report: KeepReport | null): boolean {
  return report === "tmux-new" || report === "tmux-attached";
}

/** How long a Reconnect waits for the report before it shows the "new conversation"
 *  notice anyway (#3980): the report may never arrive (an old ConPTY drops the OSC). */
export const KEEP_REPORT_WAIT_MS = 10_000;

/** Exit codes the script returns. */
export const KEEP_EXIT_DETACHED = 75;
export const KEEP_EXIT_GONE = 76;
/** ssh's own code for a connection that failed or dropped. */
export const SSH_EXIT_CONNECTION = 255;

/** What a kept pane's ssh exit means.
 *
 *  - `ended`: exit 0. The agent ended, or plain mode ended cleanly. The pane closes.
 *  - `detached`: 75. The tmux client left and the session is alive.
 *  - `gone`: 76. An attach-only launch found no session.
 *  - `dropped`: 255 after a tmux report. The connection dropped under a running session.
 *  - `other`: anything else, a loomux-initiated kill, or a pane with no keep id. The
 *    pane does what it does today.
 *
 *  75 and 76 are read on the keep id alone, since a report can be lost on the way (an
 *  old ConPTY); they only choose a card's text. `dropped` needs the report, because it
 *  is what allows automatic attempts. */
export type KeptExit = "ended" | "detached" | "gone" | "dropped" | "other";

export function classifyKeptExit(e: {
  keepId: string | null;
  code: number | null;
  expected: boolean;
  report: KeepReport | null;
}): KeptExit {
  if (e.keepId === null || e.expected) return "other";
  if (e.code === 0) return "ended";
  if (e.code === KEEP_EXIT_DETACHED) return "detached";
  if (e.code === KEEP_EXIT_GONE) return "gone";
  if (e.code === SSH_EXIT_CONNECTION && reportIsTmux(e.report)) return "dropped";
  return "other";
}

// ---------------------------------------------------------------------------
// Words for the human
// ---------------------------------------------------------------------------

/** The once-per-machine notice for a launch that ran without tmux. One paragraph. */
export function plainKeepNotice(machine: string, report: "plain-missing" | "plain-old"): string {
  const why = report === "plain-missing" ? "has no tmux" : "has a tmux older than 3.0";
  return (
    `${machine} ${why}, so this agent runs without a kept session: it stops if the connection drops. ` +
    `Install tmux 3.0 or later on the machine to keep agents running.`
  );
}

/** The card body for exit 75. */
export const KEPT_DETACHED_BODY =
  "The agent is still running on the machine. Reconnect attaches to it again.";

/** The card body for exit 76. */
export const KEPT_GONE_BODY =
  "The kept session is no longer running on the machine (it ended, or the machine restarted). " +
  "Reconnect starts the agent again and resumes the conversation when it can.";

/** The machine-dialog hint when the switch is on and no keepalive is set. */
export const KEEPALIVE_HINT =
  "Tip: set a keepalive (for example 15 s) so a dropped connection is noticed quickly and the pane " +
  "can attach again. Blank leaves it to your ssh config.";

/** The phrase the idle warning and the Stop question add for kept sessions, or "". */
export function keptSessionsPhrase(count: number): string {
  if (count <= 0) return "";
  return count === 1
    ? "1 agent session may still be running there."
    : `${count} agent sessions may still be running there.`;
}

// ---------------------------------------------------------------------------
// The end of a session
// ---------------------------------------------------------------------------

/** What one `remote_tmux_end` call did. Mirrors `TmuxEndResult` in
 *  `src-tauri/src/tmuxend.rs`; the bridge is `src/tmuxend.ts`. */
export type TmuxEndResult =
  | { kind: "ended"; ended: string[]; gone: string[] }
  | { kind: "noTmux" }
  | { kind: "refused"; detail: string }
  | { kind: "failed"; detail: string }
  | { kind: "timedOut" }
  | { kind: "noSsh" };

/** Whether `result` covers `id`: it was ended, it was already gone, or the machine has
 *  no tmux and so cannot be running it. Anything else did not reach the session, and the
 *  id waits for the next connection to that machine. */
export function endReached(result: TmuxEndResult, id: string): boolean {
  if (result.kind === "noTmux") return true;
  return result.kind === "ended" && (result.ended.includes(id) || result.gone.includes(id));
}
