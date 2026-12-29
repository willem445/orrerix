//! Listing what a saved SSH machine holds (#3987): the kept agent sessions on Orrerix's tmux
//! server, and the agent session history in the CLIs' own stores.
//!
//! ## The far side
//!
//! One short `ssh` child per machine, with the same no-prompt options as the remote reads
//! ([`PROBE_OPTIONS`]) and the same host-word checks ([`check_host_words`]). Its far command is
//! a constant ([`list_command`]): the account's login shell (`-l -i`, as a launch uses, so
//! `PATH`, the tmux socket folder and variables such as `CODEX_HOME` are the ones a launch saw)
//! runs `sh` on [`list_script`]. Nothing of a request goes into the script and nothing goes to
//! its stdin. The script reports, one tagged TAB line each, between a begin and an end marker:
//!
//! - `N` — the machine's clock in seconds, so ages are computed against it and not this PC's;
//! - `K` — one kept tmux session: id, created, attached clients, whether the agent process
//!   still runs, pane folder, pane start command;
//! - `F` then `L` lines — one session file (CLI, mtime, path) and the head of its text.
//!
//! The history stores are ONE table ([`STORES`]): a new CLI is one row and its head parser.
//! POSIX `sh` reads no JSON, so the heads are parsed on this side, with the parsers the local
//! session browser uses.
//!
//! ## Bounds and trust
//!
//! At most [`MAX_PER_CLI`] files per store, a byte-capped head per file, at most [`MAX_KEPT`]
//! kept sessions, at most [`MAX_OUTPUT_BYTES`] of reply and [`LIST_DEADLINE`] of time, in a
//! kill-on-close job. The reply is foreign text: ids are checked against the id rules, control
//! characters and terminal escapes are removed from the text that is shown, and lines that do
//! not have the expected shape are skipped. Nothing is logged but the variant name.
//!
//! Design note: docs/design/remote-sessions-list.md.

use crate::remoteprobe::{check_host_words, read_bounded_line, PROBE_OPTIONS};
use crate::remotexfer::one_paragraph;
use crate::sshtest::{drain_tail, enrol, no_console, release, resolve_ssh};
use crate::tmuxend::is_keep_id;
use loomux_engine::sessions::{
    codex_rollout_thread_id_of, scan_claude_lines, scan_codex_lines, scan_pi_lines, tidy_title, yaml_field,
};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How long one listing may take, login included.
pub const LIST_DEADLINE: Duration = Duration::from_secs(20);

/// The most session files listed for one CLI, newest first.
pub const MAX_PER_CLI: usize = 50;

/// The most kept sessions listed.
pub const MAX_KEPT: usize = 64;

/// The most reply text kept. The stores' head caps keep a full reply below this.
pub const MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

/// The longest line read. Above the largest head cap, so a head line is never cut twice.
const LINE_BYTES: usize = 72 * 1024;

/// The longest folder or title text a row carries, in characters.
const MAX_CWD_CHARS: usize = 1024;
const MAX_TITLE_CHARS: usize = 120;
const MAX_COMMAND_CHARS: usize = 2048;

/// The most characters of `ssh`'s own words a message carries.
const MAX_DETAIL_CHARS: usize = 300;

/// How often the wait looks at the child.
const POLL: Duration = Duration::from_millis(25);

const BEGIN: &str = "@@ORX-BEGIN";
const END: &str = "@@ORX-END";

/// What one session file's head says. An empty field is "the file does not say".
pub struct Head {
    pub id: String,
    pub title: String,
    pub cwd: String,
}

/// One CLI's session store on the far machine.
pub struct Store {
    /// The CLI's program name, which is also the row's `cli`.
    pub cli: &'static str,
    /// The store's folder, as a POSIX shell word without its double quotes.
    pub root: &'static str,
    /// The depth below `root` at which session files are.
    pub min_depth: u8,
    pub max_depth: u8,
    /// The `find -name` pattern of a session file, and one to leave out (`""` for none).
    pub name: &'static str,
    pub skip: &'static str,
    /// How many bytes of each file's head are sent.
    pub head_bytes: u32,
    /// Read the head of the file at `path`. `None` drops the row.
    pub parse: fn(path: &str, head: &[String]) -> Option<Head>,
}

/// The file name of a POSIX path.
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn parse_claude(path: &str, head: &[String]) -> Option<Head> {
    let id = file_name(path).strip_suffix(".jsonl")?.to_string();
    let (title, cwd, _) = scan_claude_lines(head.iter().cloned());
    Some(Head { id, title, cwd })
}

fn parse_pi(path: &str, head: &[String]) -> Option<Head> {
    let from_name = file_name(path).strip_suffix(".jsonl")?.rsplit_once('_')?.1.to_string();
    let scanned = scan_pi_lines(head.iter().cloned());
    // The header's id wins, as in the local listing: it is what a resume is matched against.
    let id = if scanned.id.is_empty() { from_name } else { scanned.id };
    Some(Head { id, title: scanned.title, cwd: scanned.cwd })
}

fn parse_codex(path: &str, head: &[String]) -> Option<Head> {
    // A compressed rollout has no head here: the id comes from the name, the rest is unknown.
    let from_name = codex_rollout_thread_id_of(file_name(path))?.to_string();
    let scanned = scan_codex_lines(head.iter().cloned());
    let id = if scanned.id.is_empty() { from_name } else { scanned.id };
    Some(Head { id, title: scanned.title, cwd: scanned.cwd })
}

fn parse_copilot(_path: &str, head: &[String]) -> Option<Head> {
    let text = head.join("\n");
    let id = yaml_field(&text, "id")?;
    let title = yaml_field(&text, "name").filter(|n| !n.is_empty()).unwrap_or_else(|| "Copilot session".to_string());
    let cwd = yaml_field(&text, "cwd").unwrap_or_default();
    Some(Head { id, title: tidy_title(&title, 90), cwd })
}

/// The stores, one row per CLI. The environment variables are read on the far machine, by the
/// same rules as the local listing.
pub const STORES: &[Store] = &[
    Store {
        cli: "claude",
        root: "$HOME/.claude/projects",
        min_depth: 2,
        max_depth: 2,
        name: "*.jsonl",
        skip: "agent-*",
        head_bytes: 32 * 1024,
        parse: parse_claude,
    },
    Store {
        cli: "pi",
        root: "${PI_CODING_AGENT_SESSION_DIR:-${PI_CODING_AGENT_DIR:-$HOME/.pi/agent}/sessions}",
        // Depth 1 is the flat layout of an override folder, depth 2 the default one.
        min_depth: 1,
        max_depth: 2,
        name: "*_*.jsonl",
        skip: "",
        head_bytes: 16 * 1024,
        parse: parse_pi,
    },
    Store {
        cli: "codex",
        root: "${CODEX_HOME:-$HOME/.codex}/sessions",
        min_depth: 1,
        max_depth: 6,
        name: "rollout-*.jsonl*",
        skip: "",
        // Codex's first line carries its instructions and is often tens of kilobytes.
        head_bytes: 64 * 1024,
        parse: parse_codex,
    },
    Store {
        cli: "copilot",
        root: "${COPILOT_HOME:-$HOME/.copilot}/session-state",
        min_depth: 2,
        max_depth: 2,
        name: "workspace.yaml",
        skip: "",
        head_bytes: 8 * 1024,
        parse: parse_copilot,
    },
];

/// The script's fixed part, one clause per line, joined by a space into ONE line. It holds no
/// single quote (it sits inside `'…'`), no line break and no doubled backslash.
///
/// Reading guide: `tm` is Orrerix's tmux server, `q` one format of the session `$n`, `cl`
/// removes control characters so a folder name cannot forge a row. `newest` prints
/// `mtime TAB path` for the newest files of a store (GNU `find`, GNU/busybox `stat`, or BSD
/// `stat`). `st` prints one store: an `F` line per file and `L` lines for its head.
/// `@MAX@` and `@KEPT@` are replaced with the caps.
const SCRIPT_LINES: &[&str] = &[
    r##"LC_ALL=C; export LC_ALL;"##,
    r##"T=$(printf "\t");"##,
    r##"printf "\n@@ORX-BEGIN\n";"##,
    r##"printf "N\t%s\n" "$(date +%s)";"##,
    r##"tm() { tmux -L orrerix -f /dev/null -u "$@" </dev/null 2>/dev/null; };"##,
    r##"q() { tm display-message -p -t "=$n:" "$1"; };"##,
    r##"cl() { printf "%s" "$1" | tr "[:cntrl:]" " " | head -c 2048; };"##,
    r##"if command -v tmux >/dev/null 2>&1; then"##,
    // The parent of every process, read once: the state of each session is looked up in it.
    r##"if k=$(ps -A -o ppid= 2>/dev/null); then kids=" $(printf "%s" "$k" | tr "\n" " ") "; else kids=""; fi;"##,
    r##"tm list-sessions -F "#{session_name}" | head -n @KEPT@ | while IFS= read -r n; do"##,
    r##"case $n in orx-*) ;; *) continue;; esac;"##,
    r##"case ${n#orx-} in ""|*[!0-9a-f]*) continue;; esac;"##,
    r##"[ ${#n} -eq 20 ] || continue;"##,
    // The launch wrapper is the pane's process and the CLI is its child. A wrapper with no
    // child is waiting at "the agent exited" for Enter.
    r##"s=unknown; pid=$(q "#{pane_pid}");"##,
    r##"if [ "$(q "#{pane_dead}")" = 1 ]; then s=ended;"##,
    r##"else case $pid in ""|*[!0-9]*) ;; *) if [ -n "$kids" ]; then"##,
    r##"case $kids in *" $pid "*) s=running;; *) s=ended;; esac; fi;; esac; fi;"##,
    r##"printf "K\t%s\t%s\t%s\t%s\t%s\t%s\n" "$n" "$(q "#{session_created}")" "$(q "#{session_attached}")" "$s" "##,
    r##""$(cl "$(q "#{pane_current_path}")")" "$(cl "$(q "#{pane_start_command}")")";"##,
    r##"done; fi;"##,
    r##"gnu=0; find / -maxdepth 0 -printf "" >/dev/null 2>&1 && gnu=1;"##,
    r##"bsd=0; stat -c %Y / >/dev/null 2>&1 || bsd=1;"##,
    r##"newest() { if [ $gnu = 1 ]; then"##,
    r##"find "$1/" -mindepth "$2" -maxdepth "$3" -name "$4" ! -name "$5" ! -path "*[[:cntrl:]]*" -printf "%T@\t%p\n";"##,
    r##"elif [ $bsd = 0 ]; then"##,
    r##"find "$1/" -mindepth "$2" -maxdepth "$3" -name "$4" ! -name "$5" ! -path "*[[:cntrl:]]*" -exec stat -c "%Y$T%n" {} +;"##,
    r##"else"##,
    r##"find "$1/" -mindepth "$2" -maxdepth "$3" -name "$4" ! -name "$5" ! -path "*[[:cntrl:]]*" -exec stat -f "%m$T%N" {} +;"##,
    r##"fi 2>/dev/null | sort -rn | head -n @MAX@; };"##,
    r##"st() { [ -d "$2" ] || return 0;"##,
    r##"newest "$2" "$3" "$4" "$5" "$6" | while IFS="$T" read -r m f; do"##,
    r##"[ -f "$f" ] || continue;"##,
    r##"printf "F\t%s\t%s\t%s\n" "$1" "$m" "$f";"##,
    // A compressed rollout is listed by its name; its bytes are not text.
    r##"case $f in *.zst) continue;; esac;"##,
    r##"head -c "$7" "$f" 2>/dev/null | head -n 60 | sed "s/^/L$T/"; printf "\n";"##,
    r##"done; };"##,
];

/// The listing script as one line of `sh`. A constant: built from [`SCRIPT_LINES`] and
/// [`STORES`] only.
pub fn list_script() -> String {
    let mut lines: Vec<String> = SCRIPT_LINES
        .iter()
        .map(|l| l.replace("@MAX@", &MAX_PER_CLI.to_string()).replace("@KEPT@", &MAX_KEPT.to_string()))
        .collect();
    for s in STORES {
        lines.push(format!(
            "st {} \"{}\" {} {} \"{}\" \"{}\" {};",
            s.cli, s.root, s.min_depth, s.max_depth, s.name, s.skip, s.head_bytes
        ));
    }
    lines.push(format!("printf \"{END}\\n\""));
    lines.join(" ")
}

/// POSIX single-quoting of one word.
fn posix_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The far command: the account's login shell runs `sh` on [`list_script`]. A constant.
pub fn list_command() -> String {
    let inner = format!("exec sh -c {}", posix_quote(&list_script()));
    format!("exec \"$SHELL\" -l -i -c {}", posix_quote(&inner))
}

/// Check the host arguments and build the `ssh` argument list: the fixed options, the host
/// arguments, `--`, the far command.
pub fn plan_list(host_args: &[String]) -> Result<Vec<String>, String> {
    check_host_words(host_args)?;
    let mut args: Vec<String> = PROBE_OPTIONS.iter().map(|s| (*s).to_string()).collect();
    args.extend(host_args.iter().cloned());
    args.push("--".to_string());
    args.push(list_command());
    Ok(args)
}

/// Whether a kept session's agent process still runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum KeptState {
    Running,
    /// The CLI has exited and the session waits for Enter.
    Ended,
    Unknown,
}

/// One kept tmux session. Mirrors `KeptWire` in `src/remotelistmodel.ts`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptRow {
    pub id: String,
    /// The machine's clock, seconds; 0 when not given.
    pub created_sec: u64,
    /// How many tmux clients are attached.
    pub attached: u32,
    pub state: KeptState,
    pub cwd: String,
    /// What tmux ran. The frontend reads the CLI's name out of it.
    pub start_command: String,
}

/// One session file of a CLI. Mirrors `HistoryWire` in `src/remotelistmodel.ts`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryRow {
    pub cli: String,
    pub id: String,
    pub title: String,
    pub cwd: String,
    /// The machine's clock, seconds.
    pub modified_sec: u64,
}

/// What one machine's listing holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    /// The machine's clock at the listing, seconds; 0 when not given.
    pub now_sec: u64,
    pub kept: Vec<KeptRow>,
    pub history: Vec<HistoryRow>,
    /// The reply stopped before its end marker: there may be more.
    pub truncated: bool,
}

/// The wire shape of [`remote_sessions_list`], mirrored by `RemoteListResult` in
/// `src/remotelistmodel.ts`. Tagged as `{kind, …}`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RemoteListResult {
    Listed(Listing),
    /// The request was refused before anything started.
    Refused { detail: String },
    /// `ssh` could not reach the machine or log in, or could not be started.
    Failed { detail: String },
    /// The deadline passed and the child was killed.
    TimedOut,
    /// No ssh client on this PC.
    NoSsh,
}

impl RemoteListResult {
    /// The variant name, and only that: the whole content of this module's one breadcrumb.
    pub fn variant(&self) -> &'static str {
        match self {
            RemoteListResult::Listed(_) => "listed",
            RemoteListResult::Refused { .. } => "refused",
            RemoteListResult::Failed { .. } => "failed",
            RemoteListResult::TimedOut => "timed-out",
            RemoteListResult::NoSsh => "no-ssh",
        }
    }
}

/// Whether `id` is a session id a resume command may carry. Mirrors `REMOTE_ID_RE` in
/// `src/remoteprobemodel.ts`.
pub fn is_session_id(id: &str) -> bool {
    (8..=64).contains(&id.len())
        && id.bytes().next().is_some_and(|b| b.is_ascii_hexdigit())
        && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// Text from the machine, made safe to show: terminal escape sequences and control and
/// direction-override characters are removed, and at most `max` characters are kept.
pub fn clean_text(raw: &str, max: usize) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    let mut kept = 0usize;
    while let Some(c) = chars.next() {
        if kept >= max {
            break;
        }
        match c {
            '\u{1b}' => match chars.next() {
                // CSI: parameters, then one final byte in `@`..`~`.
                Some('[') => {
                    for d in chars.by_ref() {
                        if ('@'..='~').contains(&d) {
                            break;
                        }
                    }
                }
                // OSC: up to BEL or ESC backslash.
                Some(']') => {
                    while let Some(d) = chars.next() {
                        if d == '\u{7}' {
                            break;
                        }
                        if d == '\u{1b}' {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {}
            c if c.is_control() => {
                out.push(' ');
                kept += 1;
            }
            c => {
                out.push(c);
                kept += 1;
            }
        }
    }
    out.trim().to_string()
}

/// A whole number of at most `digits` digits, or `None`. A fraction after a point is dropped
/// (`find -printf %T@` prints one).
fn number(text: &str, digits: usize) -> Option<u64> {
    let whole = text.split('.').next().unwrap_or("");
    if whole.is_empty() || whole.len() > digits || !whole.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    whole.parse().ok()
}

/// The file whose head lines are being collected.
struct Pending {
    store: &'static Store,
    modified_sec: u64,
    path: String,
    head: Vec<String>,
}

fn finish(pending: Option<Pending>, history: &mut Vec<HistoryRow>) {
    let Some(p) = pending else { return };
    if history.iter().filter(|r| r.cli == p.store.cli).count() >= MAX_PER_CLI {
        return;
    }
    let Some(head) = (p.store.parse)(&p.path, &p.head) else { return };
    if !is_session_id(&head.id) || history.iter().any(|r| r.cli == p.store.cli && r.id == head.id) {
        return;
    }
    history.push(HistoryRow {
        cli: p.store.cli.to_string(),
        id: head.id,
        title: clean_text(&head.title, MAX_TITLE_CHARS),
        cwd: clean_text(&head.cwd, MAX_CWD_CHARS),
        modified_sec: p.modified_sec,
    });
}

/// One `K` row's fields after the tag.
fn kept_row(rest: &str) -> Option<KeptRow> {
    let mut parts = rest.split('\t');
    let id = parts.next()?;
    let created = parts.next()?;
    let attached = parts.next()?;
    let state = parts.next()?;
    let cwd = parts.next()?;
    let command = parts.next()?;
    if parts.next().is_some() || !is_keep_id(id) {
        return None;
    }
    Some(KeptRow {
        id: id.to_string(),
        created_sec: number(created, 12).unwrap_or(0),
        attached: number(attached, 4).unwrap_or(0) as u32,
        state: match state {
            "running" => KeptState::Running,
            "ended" => KeptState::Ended,
            _ => KeptState::Unknown,
        },
        cwd: clean_text(cwd, MAX_CWD_CHARS),
        start_command: clean_text(command, MAX_COMMAND_CHARS),
    })
}

/// Read the reply's lines. `None` when the begin marker never came: a banner alone is not an
/// answer. Lines before the marker and lines with no known tag are ignored.
pub fn parse_listing(lines: &[String]) -> Option<Listing> {
    let start = lines.iter().position(|l| l.trim_end() == BEGIN)?;
    let mut out = Listing { truncated: true, ..Listing::default() };
    let mut pending: Option<Pending> = None;
    for line in &lines[start + 1..] {
        if line.trim_end() == END {
            out.truncated = false;
            break;
        }
        let Some((tag, rest)) = line.split_once('\t') else { continue };
        match tag {
            "L" => {
                if let Some(p) = pending.as_mut() {
                    p.head.push(rest.to_string());
                }
            }
            "N" => out.now_sec = number(rest, 12).unwrap_or(0),
            "K" => {
                if let Some(row) = kept_row(rest) {
                    if out.kept.len() < MAX_KEPT && !out.kept.iter().any(|k| k.id == row.id) {
                        out.kept.push(row);
                    }
                }
            }
            "F" => {
                finish(pending.take(), &mut out.history);
                let mut parts = rest.splitn(3, '\t');
                let (Some(cli), Some(mtime), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
                    continue;
                };
                let (Some(store), Some(modified_sec)) = (STORES.iter().find(|s| s.cli == cli), number(mtime, 12)) else {
                    continue;
                };
                pending = Some(Pending { store, modified_sec, path: path.to_string(), head: Vec::new() });
            }
            _ => {}
        }
    }
    finish(pending, &mut out.history);
    Some(out)
}

/// Run `program args…` as the listing child, read its lines and bound the wait. The seam a test
/// drives with a stand-in program. Never panics.
pub fn run_list(program: &Path, args: &[String], env: &[(String, String)], deadline: Duration) -> RemoteListResult {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_console(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            return RemoteListResult::Failed {
                detail: one_paragraph(&format!("could not start ssh: {e}"), MAX_DETAIL_CHARS),
            }
        }
    };
    let job = enrol(&child);
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        release(job);
        let _ = child.kill();
        let _ = child.wait();
        return RemoteListResult::Failed { detail: "could not open the pipes of ssh".to_string() };
    };
    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stdout);
        let mut total = 0usize;
        while let Ok(Some(line)) = read_bounded_line(&mut reader, LINE_BYTES) {
            total = total.saturating_add(line.len() + 1);
            // Past the cap the pipe is still read, so the child can end, and nothing is kept.
            if total > MAX_OUTPUT_BYTES {
                continue;
            }
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });
    let (err_tx, err_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || drain_tail(stderr, 2048, err_tx));

    let started = Instant::now();
    let mut lines: Vec<String> = Vec::new();
    let mut out_done = false;
    let status = loop {
        // Checked on every pass: a machine that prints without end never lets the queue drain.
        if started.elapsed() >= deadline {
            break None;
        }
        if !out_done {
            match line_rx.recv_timeout(POLL) {
                Ok(line) => {
                    lines.push(line);
                    continue;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => out_done = true,
            }
        } else {
            std::thread::sleep(POLL);
        }
        match child.try_wait() {
            Ok(Some(status)) if out_done => break Some(status),
            Ok(_) => {}
            Err(_) => break None,
        }
    };
    // The tree dies here, before anything waits on the stderr reader.
    release(job);
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        return RemoteListResult::TimedOut;
    };
    let tail = err_rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    match parse_listing(&lines) {
        Some(listing) if !listing.truncated || status.success() => RemoteListResult::Listed(listing),
        _ => {
            let words = one_paragraph(&last_lines(&tail, 3), MAX_DETAIL_CHARS);
            let detail = if !words.is_empty() {
                words
            } else if status.success() {
                "the machine did not answer the listing.".to_string()
            } else {
                match status.code() {
                    Some(c) => format!("ssh ended with code {c}."),
                    None => "ssh was stopped by a signal.".to_string(),
                }
            };
            RemoteListResult::Failed { detail }
        }
    }
}

/// The last `n` non-empty lines of `text`, joined by a space.
fn last_lines(text: &str, n: usize) -> String {
    let mut all: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let start = all.len().saturating_sub(n);
    all.split_off(start).join(" ")
}

/// Check the request, resolve the program and run it. `run` is the spawn seam: it is called at
/// most once, and never for a request that is refused or when there is no ssh client.
pub fn list_with<F>(host_args: &[String], program: Option<&Path>, run: F) -> RemoteListResult
where
    F: FnOnce(&Path, &[String]) -> RemoteListResult,
{
    let args = match plan_list(host_args) {
        Ok(args) => args,
        Err(detail) => return RemoteListResult::Refused { detail },
    };
    match program {
        Some(program) => run(program, &args),
        None => RemoteListResult::NoSsh,
    }
}

/// List the kept sessions and the session history of the machine reached by `host_args` (#3987).
///
/// Off-thread (`crate::blocking::run_blocking`) and **never sync**: it spawns a process and
/// waits up to [`LIST_DEADLINE`] for it. No panic path: every failure is a variant.
///
/// **Reentrancy.** Concurrent calls are independent child processes that share no orrerix state:
/// no lock, no map, no counter. The frontend runs one per machine at a time.
#[tauri::command]
pub async fn remote_sessions_list(host_args: Vec<String>) -> RemoteListResult {
    crate::blocking::run_blocking(move || {
        let program = resolve_ssh();
        let result = list_with(&host_args, program.as_deref(), |program, args| {
            run_list(program, args, &[], LIST_DEADLINE)
        });
        crate::obs::breadcrumb("remote-list", &format!("outcome={}", result.variant()));
        result
    })
    .await
}
