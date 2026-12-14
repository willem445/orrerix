//! Remote reads over one background ssh session per machine (#3953, step 4 of #3949).
//!
//! A remote agent pane runs on another computer, so three things the app reads
//! from a LOCAL disk have no answer there: the folders of the "Remote folder"
//! field, the git branch of the pane's folder, and the session id of a CLI that
//! stores it in a file. This module answers them with one question-and-answer
//! channel per machine: a long-lived, NON-PTY `ssh` child that runs a fixed
//! `sh` request loop on the far side. Nothing is installed on the far side.
//!
//! ## The channel
//!
//! - **The command is a constant.** The backend refuses a host-argument list with a word
//!   after the destination ([`check_host_shape`]; ssh reads such a word as a command), then
//!   appends `--` and
//!   [`remote_command`] after the caller's host arguments. The loop is text baked
//!   into this file, so what runs far away is read here and nowhere else.
//! - **Requests are data.** One line, `<id> TAB <op> TAB <arg>`. The loop reads
//!   it with `read -r`, picks the op with a fixed `case`, and hands the argument
//!   to a function as `"$1"`. An argument is never spliced into code and never
//!   reaches `eval`. [`check_request`] refuses a tab, a line break, a NUL or any
//!   other control character before a byte is written, and refuses an op that is
//!   not in [`OPS`].
//! - **Replies are framed.** Each reply is `@@B <nonce> <id>`, the lines, then
//!   `@@E <nonce> <id> <code>`. The nonce is 128 bits from std's OS-seeded
//!   `RandomState` (constraint 2: no getrandom crate), is sent to the loop on
//!   stdin as its first line and never appears in an argument list, so another
//!   user on the far machine cannot read it out of `ps`. A file name that looks
//!   like a marker cannot forge one: it does not know the nonce, and the parser
//!   treats a marker with another nonce or id as plain text. Lines before the
//!   begin marker (a stale reply, a banner) are dropped.
//! - **Every wait is bounded.** A reply keeps at most [`MAX_REPLY_BYTES`] and a
//!   line at most [`MAX_LINE_BYTES`] (the rest is counted and dropped, and
//!   `truncated` says so). A request has a deadline; at the deadline the whole
//!   session is torn down rather than left half-read, and the next request opens
//!   a new one. The far loop also caps each op's own output.
//! - **It cannot prompt.** The backend puts `-T`, `BatchMode=yes`, a ten-second
//!   `ConnectTimeout` and a keepalive in front of the caller's arguments (ssh keeps
//!   the FIRST value of an option). A machine that needs a password or an unlocked
//!   key therefore fails at once; the answer is [`ProbeOpenResult::Unavailable`] and
//!   the app degrades without a prompt. As for the connection test, a jump host's hop
//!   does not inherit those options, so the open has its own deadline.
//! - **The child dies with the app.** It runs in a kill-on-close job object
//!   (`sshtest::enrol`), `ProbeManager::kill_all` is called where
//!   `PtyManager::kill_all` is, and a session's `Drop` kills it too.
//!
//! ## Ops
//!
//! | op | argument | answer |
//! | --- | --- | --- |
//! | `now` | none | the far clock in seconds, for the skew |
//! | `ls-dirs` | a folder | `P<resolved folder>`, then `D<name>` per visible subfolder (at most 500) |
//! | `ls` | a folder | `P<resolved folder>`, then `E TAB type TAB size TAB mtime TAB name` per entry, hidden ones too (at most [`LS_MAX_ENTRIES`] plus one, so the app can tell a full folder from a cut one). Type is `f` file, `d` folder, `l` link or `o` other |
//! | `git-branch` | a folder | `B<branch>`, or `H<short hash>` when detached; nothing when it is no repository or `git` is missing |
//! | `sessions` | `<cli> <since>` | `S TAB id TAB mtime TAB start TAB cwd` per session file whose far-clock mtime is at or after `since` seconds (copilot, codex; at most 300). `start` is the session's own start time as ISO text (copilot `created_at`, codex first-line `timestamp`), empty when the file has none |
//!
//! A missing `git`, a missing store or a missing folder gives an EMPTY answer,
//! never an error: the app treats "nothing here" and "cannot tell" alike and
//! shows nothing. opencode keeps sessions in SQLite and agy has its own records;
//! both are left out.
//!
//! ## What this does not do
//!
//! The ssh arguments are the caller's, so `-o ProxyCommand=…` and friends run
//! local commands, as for `ssh_test_connection`. The webview is trusted, and the
//! three commands are **disabled on the remote-engine roster**
//! (`docs/design/remote-engine-protocol.md` §5.4). Nothing is logged but a
//! variant name: not an argument, not a path, not a reply.

use crate::obs::LockExt;
use crate::sshtest::{drain_tail, enrol, no_console, release, resolve_ssh, Job};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::Manager;

/// The ops the loop knows. Anything else is refused before it is written.
pub const OPS: [&str; 5] = ["now", "ls-dirs", "git-branch", "sessions", "ls"];

/// The most entries an `ls` reply carries. The far loop prints one more than this, so the
/// frontend can tell "exactly this many" from "more than this many" and say so.
pub const LS_MAX_ENTRIES: usize = 1000;

/// The longest argument, in bytes.
pub const MAX_ARG_BYTES: usize = 1024;

/// The most reply text one request keeps. The rest is counted and dropped.
pub const MAX_REPLY_BYTES: usize = 256 * 1024;

/// The longest line kept. A longer line is cut, and the rest of it is dropped.
pub const MAX_LINE_BYTES: usize = 8 * 1024;

/// The default and the largest request deadline.
pub const DEFAULT_REQUEST_MS: u64 = 15_000;
pub const MAX_REQUEST_MS: u64 = 60_000;
pub const MIN_REQUEST_MS: u64 = 200;

/// How long the open waits for the first reply: the connect, the key exchange, the
/// login, and a jump host doing the same.
pub const OPEN_DEADLINE: Duration = Duration::from_secs(25);

/// How much of ssh's stderr an `Unavailable` answer carries: the end, where ssh
/// puts its reason.
pub const STDERR_TAIL_BYTES: usize = 1024;

/// How long the open waits for the stderr reader once the child is gone.
const STDERR_GRACE: Duration = Duration::from_secs(2);

/// How many lines the reader may hold ahead of a request. Past this the reader
/// blocks, which stops reading ssh's pipe: back pressure, not memory.
const LINE_QUEUE: usize = 256;

/// Options placed before the caller's, so a machine's own flags cannot switch them
/// off (ssh keeps the first value it reads).
pub const PROBE_OPTIONS: [&str; 9] = [
    "-T",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=10",
    "-o",
    "ServerAliveInterval=30",
    "-o",
    "ServerAliveCountMax=3",
];

/// The loop, one clause per line, joined by a space into ONE line so a login shell
/// that is not POSIX still carries it as a single quoted word. It holds no single
/// quote (it sits inside `'…'`) and no line break. Every line ends in a separator the
/// next line may follow.
///
/// Reading guide: `n` is the nonce (stdin, line 1). `rp` makes a path absolute.
/// Each op runs in a command substitution, so a `cd` never leaks into the loop, with
/// stdin from `/dev/null` so a command cannot swallow the next request.
const LOOP_LINES: &[&str] = &[
    r#"PATH="$PATH:/usr/local/bin:/opt/homebrew/bin:$HOME/.local/bin";"#,
    r#"export PATH GIT_TERMINAL_PROMPT=0 GIT_OPTIONAL_LOCKS=0;"#,
    r#"T=$(printf "\t");"#,
    r#"IFS= read -r n || exit 1;"#,
    r#"case $n in ""|*[!0-9a-f]*) exit 1;; esac;"#,
    // A path: absolute, "~", "~/x", or relative to the home folder.
    r#"rp() { case $1 in"#,
    r#"/*) printf "%s" "$1";;"#,
    r#""~") printf "%s" "$HOME";;"#,
    r#""~/"*) printf "%s/%s" "$HOME" "${1#"~/"}";;"#,
    r#"*) printf "%s/%s" "$HOME" "$1";;"#,
    r#"esac; };"#,
    r#"op_now() { date +%s; };"#,
    // The folder itself, then its visible subfolders.
    r#"op_ls() { p=$(rp "$1"); cd -- "$p" || return 0;"#,
    r#"printf "P%s\n" "$(pwd -P)";"#,
    r#"for d in ./*/; do if [ -d "$d" ]; then d=${d#./}; printf "D%s\n" "${d%/}"; fi; done | head -n 500;"#,
    r#"return 0; };"#,
    // The files and folders of one folder: `P<folder>`, then `E TAB type TAB size TAB mtime TAB
    // name` per entry (type f, d, l or o; mtime in seconds, maybe with a fraction). GNU find
    // prints the rows in one process. A find without -printf (BSD, busybox) takes the loop, which
    // asks stat once per entry. Hidden entries are listed: the app decides what to show. A name
    // with a control character (a line break or a tab would forge a row) is left out. At most
    // one more row than LS_MAX_ENTRIES leaves the loop.
    r#"op_files() { p=$(rp "$1"); cd -- "$p" || return 0;"#,
    r#"printf "P%s\n" "$(pwd -P)";"#,
    r#"if find . -maxdepth 0 -printf "" >/dev/null 2>&1; then"#,
    r#"find . -mindepth 1 -maxdepth 1 ! -name "*[[:cntrl:]]*" -printf "E\t%y\t%s\t%T@\t%f\n" 2>/dev/null;"#,
    r#"else for f in ./* ./.[!.]* ./..?*; do"#,
    r#"[ -e "$f" ] || [ -L "$f" ] || continue;"#,
    r#"case $f in *[[:cntrl:]]*) continue;; esac;"#,
    r#"if [ -L "$f" ]; then t=l; elif [ -d "$f" ]; then t=d; elif [ -f "$f" ]; then t=f; else t=o; fi;"#,
    r#"sm=$(stat -c "%s %Y" "$f" 2>/dev/null || stat -f "%z %m" "$f" 2>/dev/null) || sm="0 0";"#,
    r#"printf "E\t%s\t%s\t%s\t%s\n" "$t" "${sm% *}" "${sm#* }" "${f#./}"; done; fi | head -n 1001;"#,
    r#"return 0; };"#,
    // The branch, or the short hash when detached. Nothing when git or the repository is absent.
    r#"op_branch() { p=$(rp "$1"); [ -d "$p" ] || return 0;"#,
    r#"command -v git >/dev/null 2>&1 || return 0;"#,
    r#"b=$(git -C "$p" symbolic-ref --short -q HEAD) && { printf "B%s\n" "$b"; return 0; };"#,
    r#"b=$(git -C "$p" rev-parse --short HEAD) && printf "H%s\n" "$b";"#,
    r#"return 0; };"#,
    // copilot: one folder per session, with workspace.yaml inside.
    r#"sess_copilot() { root="$HOME/.copilot/session-state"; [ -d "$root" ] || return 0;"#,
    r#"find "$root" -maxdepth 2 -name workspace.yaml -mmin "-$mins" 2>/dev/null | head -n 300 | while IFS= read -r f; do"#,
    r#"d=${f%/workspace.yaml}; id=${d##*/};"#,
    r#"case $id in ""|*[!0-9a-fA-F-]*) continue;; esac;"#,
    r#"mt=$(stat -c %Y "$f" 2>/dev/null || stat -f %m "$f" 2>/dev/null) || continue;"#,
    r#"case $mt in ""|*[!0-9]*) continue;; esac;"#,
    r#"[ "$mt" -ge "$since" ] || continue;"#,
    r#"cwd=$(sed -n "s/^cwd:[ ]*//p" "$f" | head -n 1);"#,
    r#"case $cwd in \"*\") cwd=${cwd#\"}; cwd=${cwd%\"};; esac;"#,
    // The session's START time (ISO text; the app parses it), not the file's mtime: an
    // old session that is still active has a fresh mtime but an old start.
    r#"st=$(sed -n "s/^created_at:[ ]*//p" "$f" | head -n 1); case $st in \"*\") st=${st#\"}; st=${st%\"};; esac;"#,
    r#"printf "S\t%s\t%s\t%s\t%s\n" "$id" "$mt" "$st" "$cwd"; done; };"#,
    // codex: rollout-<time>-<uuid>.jsonl; the first line names the folder.
    r#"sess_codex() { root="$HOME/.codex/sessions"; [ -d "$root" ] || return 0;"#,
    r#"find "$root" -name "rollout-*.jsonl" -mmin "-$mins" 2>/dev/null | head -n 300 | while IFS= read -r f; do"#,
    r#"b=${f##*/}; b=${b%.jsonl}; id=${b#"${b%????????-????-????-????-????????????}"};"#,
    r#"case $id in ""|"$b"|*[!0-9a-fA-F-]*) continue;; esac;"#,
    r#"mt=$(stat -c %Y "$f" 2>/dev/null || stat -f %m "$f" 2>/dev/null) || continue;"#,
    r#"case $mt in ""|*[!0-9]*) continue;; esac;"#,
    r#"[ "$mt" -ge "$since" ] || continue;"#,
    r#"cwd=$(head -c 65536 "$f" | head -n 1 | grep -o "\"cwd\":\"[^\"]*\"" | head -n 1);"#,
    r#"cwd=${cwd#\"cwd\":\"}; cwd=${cwd%\"};"#,
    r#"st=$(head -c 65536 "$f" | head -n 1 | grep -o "\"timestamp\":\"[^\"]*\"" | head -n 1);"#,
    r#"st=${st#\"timestamp\":\"}; st=${st%\"};"#,
    r#"printf "S\t%s\t%s\t%s\t%s\n" "$id" "$mt" "$st" "$cwd"; done; };"#,
    // "<cli> <since>": session files changed since that far-clock second.
    r#"op_sessions() { cli=${1%% *}; since=${1#* };"#,
    r#"case $since in ""|*[!0-9]*) since=0;; esac;"#,
    r#"now=$(date +%s); mins=$(( (now - since) / 60 + 2 )); [ "$mins" -ge 1 ] || mins=1;"#,
    r#"case $cli in copilot) sess_copilot;; codex) sess_codex;; esac;"#,
    r#"return 0; };"#,
    // The loop: one request in, one framed reply out.
    r#"while IFS="$T" read -r id op arg; do"#,
    r#"case $id in ""|*[!0-9]*) continue;; esac;"#,
    r#"printf "@@B %s %s\n" "$n" "$id";"#,
    r#"case $op in"#,
    r#"now) out=$(op_now </dev/null 2>/dev/null); code=$?;;"#,
    r#"ls-dirs) out=$(op_ls "$arg" </dev/null 2>/dev/null); code=$?;;"#,
    r#"git-branch) out=$(op_branch "$arg" </dev/null 2>/dev/null); code=$?;;"#,
    r#"sessions) out=$(op_sessions "$arg" </dev/null 2>/dev/null); code=$?;;"#,
    r#"ls) out=$(op_files "$arg" </dev/null 2>/dev/null); code=$?;;"#,
    r#"*) out=""; code=2;;"#,
    r#"esac;"#,
    r#"if [ -n "$out" ]; then printf "%s\n" "$out" | head -n 4000; fi;"#,
    r#"printf "@@E %s %s %s\n" "$n" "$id" "$code";"#,
    r#"done"#,
];

/// The loop as one line of text, with no single quote and no line break.
pub fn loop_script() -> String {
    LOOP_LINES.join(" ")
}

/// The far command: one `sh` that runs [`loop_script`]. A constant. `exec` so no
/// login shell stays between ssh and the loop.
pub fn remote_command() -> String {
    format!("exec sh -c '{}'", loop_script())
}

/// The full ssh argument list: the fixed options, the caller's host arguments, `--`
/// and the far command. Refuses an empty list, a bare `--` (it would end the host
/// arguments early), a NUL or a line break.
pub fn probe_args(host_args: &[String]) -> Result<Vec<String>, String> {
    check_host_words(host_args)?;
    let mut out: Vec<String> = PROBE_OPTIONS.iter().map(|s| (*s).to_string()).collect();
    out.extend(host_args.iter().cloned());
    out.push("--".to_string());
    out.push(remote_command());
    Ok(out)
}

/// What every ssh child of the remote features checks before it spawns: the host arguments
/// are not empty, hold no bare `--` (it would end them early), no NUL and no line break, and
/// have the destination as the last word ([`check_host_shape`]). Shared by the probe session,
/// the folder listing of a download and the transfer (`remotexfer.rs`), so the three cannot
/// drift apart.
pub fn check_host_words(host_args: &[String]) -> Result<(), String> {
    if host_args.is_empty() {
        return Err("no host arguments".to_string());
    }
    for a in host_args {
        if a == "--" {
            return Err("a bare -- in the host arguments".to_string());
        }
        if a.chars().any(|c| c == '\0' || c == '\n' || c == '\r') {
            return Err("a control character in the host arguments".to_string());
        }
    }
    check_host_shape(host_args)
}

/// The ssh options that take their value as the NEXT word when written alone (`-p 22`).
/// `-p22` and `-oX=y` carry the value and are one word.
const OPTIONS_WITH_VALUE: &str = "BbcDEeFIiJLlmOoPpQRSWw";

/// Refuses host arguments in which a word follows the destination. ssh reads the first
/// word that is neither an option nor an option's value as the destination, and every
/// word after it as a REMOTE COMMAND, which would then run before our own. The frontend
/// builds host arguments only (options, then the destination last), so this holds for it;
/// the check is what makes "the caller never chooses what runs on the far side" true
/// instead of a hope. It needs a destination, and it must be the last word.
pub fn check_host_shape(host_args: &[String]) -> Result<(), String> {
    let mut i = 0;
    while i < host_args.len() {
        let word = host_args[i].as_str();
        if let Some(flag) = word.strip_prefix('-') {
            let mut chars = flag.chars();
            let single = chars.next().filter(|_| chars.next().is_none());
            i += if single.is_some_and(|c| OPTIONS_WITH_VALUE.contains(c)) { 2 } else { 1 };
            continue;
        }
        return if i + 1 == host_args.len() {
            Ok(())
        } else {
            Err("a word follows the destination".to_string())
        };
    }
    Err("no destination in the host arguments".to_string())
}

/// Why a request is refused, or `Ok`. Runs before anything is written.
pub fn check_request(op: &str, arg: &str) -> Result<(), String> {
    if !OPS.contains(&op) {
        return Err(format!("unknown op {op:?}"));
    }
    if arg.len() > MAX_ARG_BYTES {
        return Err("the argument is too long".to_string());
    }
    if arg.chars().any(char::is_control) {
        return Err("the argument holds a control character".to_string());
    }
    match op {
        "now" if !arg.is_empty() => Err("`now` takes no argument".to_string()),
        "ls-dirs" | "git-branch" | "ls" if arg.trim().is_empty() => {
            Err("the folder is empty".to_string())
        }
        "sessions" => {
            let mut parts = arg.split(' ');
            let cli = parts.next().unwrap_or("");
            let since = parts.next().unwrap_or("");
            let ok = (cli == "copilot" || cli == "codex")
                && !since.is_empty()
                && since.len() <= 12
                && since.bytes().all(|b| b.is_ascii_digit())
                && parts.next().is_none();
            if ok {
                Ok(())
            } else {
                Err("`sessions` takes `<cli> <since seconds>`".to_string())
            }
        }
        _ => Ok(()),
    }
}

/// The request line the loop reads.
pub fn encode_request(id: u64, op: &str, arg: &str) -> String {
    format!("{id}\t{op}\t{arg}\n")
}

/// A 128-bit hex nonce from std's OS-seeded `RandomState` mixed with the time.
/// Deliberately not getrandom-based (CLAUDE.md constraint 2).
pub fn new_nonce() -> String {
    use std::hash::{BuildHasher, Hasher};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut out = String::with_capacity(32);
    for i in 0..2u64 {
        let mut h = std::hash::RandomState::new().build_hasher();
        h.write_u64(nanos);
        h.write_u64(i);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// Move `n` into the range a request deadline may take.
pub fn clamp_deadline(ms: u64) -> Duration {
    Duration::from_millis(ms.clamp(MIN_REQUEST_MS, MAX_REQUEST_MS))
}

/// Read one line of at most `max` bytes. The rest of a longer line is read and
/// dropped. `Ok(None)` at the end of the stream. A `\r` before the line break goes.
pub fn read_bounded_line<R: BufRead>(r: &mut R, max: usize) -> std::io::Result<Option<String>> {
    let mut buf: Vec<u8> = Vec::new();
    let mut saw_any = false;
    loop {
        let (done, used) = {
            let available = match r.fill_buf() {
                Ok(a) => a,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if available.is_empty() {
                break;
            }
            saw_any = true;
            let end = available.iter().position(|b| *b == b'\n');
            let chunk = match end {
                Some(i) => &available[..i],
                None => available,
            };
            let room = max.saturating_sub(buf.len());
            let take = chunk.len().min(room);
            buf.extend_from_slice(&chunk[..take]);
            (end.is_some(), end.map_or(available.len(), |i| i + 1))
        };
        r.consume(used);
        if done {
            return Ok(Some(finish_line(buf)));
        }
    }
    if saw_any {
        Ok(Some(finish_line(buf)))
    } else {
        Ok(None)
    }
}

fn finish_line(mut buf: Vec<u8>) -> String {
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// What a finished frame holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub code: i32,
    pub lines: Vec<String>,
    pub truncated: bool,
}

/// Reads one reply out of the line stream. Pure, so a test feeds it text.
pub struct FrameParser {
    begin: String,
    end_prefix: String,
    in_body: bool,
    lines: Vec<String>,
    bytes: usize,
    truncated: bool,
}

impl FrameParser {
    pub fn new(nonce: &str, id: u64) -> Self {
        Self {
            begin: format!("@@B {nonce} {id}"),
            end_prefix: format!("@@E {nonce} {id} "),
            in_body: false,
            lines: Vec::new(),
            bytes: 0,
            truncated: false,
        }
    }

    /// Take one line. `Some` when the end marker arrives. A line before the begin
    /// marker is dropped. A marker line with another nonce or id is plain text.
    pub fn feed(&mut self, line: &str) -> Option<Frame> {
        if !self.in_body {
            if line == self.begin {
                self.in_body = true;
            }
            return None;
        }
        if let Some(rest) = line.strip_prefix(&self.end_prefix) {
            return Some(Frame {
                code: rest.trim().parse::<i32>().unwrap_or(-1),
                lines: std::mem::take(&mut self.lines),
                truncated: self.truncated,
            });
        }
        if self.bytes + line.len() + 1 > MAX_REPLY_BYTES {
            self.truncated = true;
        } else {
            self.bytes += line.len() + 1;
            self.lines.push(line.to_string());
        }
        None
    }
}

/// How one request on a session ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done(Frame),
    /// The session ended before the reply did.
    Dead,
    /// The deadline passed.
    TimedOut,
}

struct SessionIo {
    stdin: ChildStdin,
    rx: Receiver<String>,
}

/// One ssh child and its request loop.
pub struct ProbeSession {
    io: Mutex<SessionIo>,
    child: Mutex<Option<Child>>,
    job: Mutex<Option<Job>>,
    alive: AtomicBool,
    next_id: AtomicU64,
    nonce: String,
    stderr_rx: Mutex<Receiver<String>>,
}

impl ProbeSession {
    /// Start `program args…` with piped stdin, stdout and stderr, send the nonce, and
    /// start the readers. Does not wait for the loop: [`ProbeSession::request`] does.
    pub fn spawn(program: &Path, args: &[String]) -> Result<ProbeSession, String> {
        Self::spawn_with(program, args, &[])
    }

    /// [`ProbeSession::spawn`] with extra environment, for a test that points the far
    /// loop at a scratch home folder.
    pub fn spawn_with(
        program: &Path,
        args: &[String],
        env: &[(String, String)],
    ) -> Result<ProbeSession, String> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        no_console(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let job = enrol(&child);
        let (Some(mut stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            release(job);
            let _ = child.kill();
            let _ = child.wait();
            return Err("no pipe".to_string());
        };
        let nonce = new_nonce();
        // A write that fails means ssh already ended (a login that needs a prompt can
        // end it before the first byte goes). That is not a spawn failure: the session
        // starts dead, the first request says so, and the open reports ssh's stderr.
        let wrote = stdin
            .write_all(format!("{nonce}\n").as_bytes())
            .and_then(|_| stdin.flush())
            .is_ok();
        let (line_tx, line_rx) = mpsc::sync_channel::<String>(LINE_QUEUE);
        std::thread::spawn(move || {
            let mut reader = std::io::BufReader::new(stdout);
            while let Ok(Some(line)) = read_bounded_line(&mut reader, MAX_LINE_BYTES) {
                if line_tx.send(line).is_err() {
                    break;
                }
            }
            // The sender drops here: the receiver reads the end of the stream.
        });
        let (err_tx, err_rx) = mpsc::channel::<String>();
        std::thread::spawn(move || drain_tail(stderr, STDERR_TAIL_BYTES, err_tx));
        Ok(ProbeSession {
            io: Mutex::new(SessionIo { stdin, rx: line_rx }),
            child: Mutex::new(Some(child)),
            job: Mutex::new(job),
            alive: AtomicBool::new(wrote),
            next_id: AtomicU64::new(1),
            nonce,
            stderr_rx: Mutex::new(err_rx),
        })
    }

    /// Whether the session can still take a request.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Send one request and wait for its reply, at most `timeout`. One request at a
    /// time: a second caller waits for the first. The caller checked it with
    /// [`check_request`].
    pub fn request(&self, op: &str, arg: &str, timeout: Duration) -> Outcome {
        let mut guard = self.io.lock_safe();
        let io = &mut *guard;
        if !self.is_alive() {
            return Outcome::Dead;
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let line = encode_request(id, op, arg);
        if io
            .stdin
            .write_all(line.as_bytes())
            .and_then(|_| io.stdin.flush())
            .is_err()
        {
            self.alive.store(false, Ordering::SeqCst);
            return Outcome::Dead;
        }
        let deadline = Instant::now() + timeout;
        let mut parser = FrameParser::new(&self.nonce, id);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match io.rx.recv_timeout(left) {
                Ok(text) => {
                    if let Some(frame) = parser.feed(&text) {
                        return Outcome::Done(frame);
                    }
                }
                Err(RecvTimeoutError::Timeout) => return Outcome::TimedOut,
                Err(RecvTimeoutError::Disconnected) => {
                    self.alive.store(false, Ordering::SeqCst);
                    return Outcome::Dead;
                }
            }
        }
    }

    /// End the session: the job dies (and the whole process tree with it), then the
    /// child. Safe to call twice, and from any thread.
    pub fn kill(&self) {
        self.alive.store(false, Ordering::SeqCst);
        release(self.job.lock_safe().take());
        if let Some(mut child) = self.child.lock_safe().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// The end of the child's stderr, once it has ended. Empty when it has not
    /// within `grace`.
    pub fn stderr_tail(&self, grace: Duration) -> String {
        self.stderr_rx
            .lock_safe()
            .recv_timeout(grace)
            .unwrap_or_default()
    }
}

impl Drop for ProbeSession {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The answer to opening a machine's session. The wire shape of
/// `remote_probe_open`, mirrored by `ProbeOpenResult` in `src/remoteprobemodel.ts`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProbeOpenResult {
    /// The loop answered. `reused` is true when the machine already had a session.
    Ready { reused: bool },
    /// ssh ended before the loop answered: a login that needs a prompt, an unknown
    /// host key, an unreachable host. `stderr_tail` is the end of what it printed.
    Unavailable {
        #[serde(rename = "stderrTail")]
        stderr_tail: String,
    },
    /// ssh ran and said nothing before the deadline.
    TimedOut,
    /// No ssh client on this machine.
    NoSsh,
    /// The arguments were refused before anything ran.
    Refused { detail: String },
    /// The process could not be started or watched.
    Failed { detail: String },
}

impl ProbeOpenResult {
    /// The variant name, and only that: the whole content of the breadcrumb.
    pub fn variant(&self) -> &'static str {
        match self {
            ProbeOpenResult::Ready { .. } => "ready",
            ProbeOpenResult::Unavailable { .. } => "unavailable",
            ProbeOpenResult::TimedOut => "timed-out",
            ProbeOpenResult::NoSsh => "no-ssh",
            ProbeOpenResult::Refused { .. } => "refused",
            ProbeOpenResult::Failed { .. } => "failed",
        }
    }
}

/// The answer to one request. The wire shape of `remote_probe_request`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProbeReply {
    /// The loop answered. `code` is the op's exit code (`0` is normal).
    Ok {
        code: i32,
        lines: Vec<String>,
        truncated: bool,
    },
    /// The machine has no open session.
    NotOpen,
    /// The session ended during the request. It is gone.
    Dead,
    /// The deadline passed. The session was torn down.
    TimedOut,
    /// The request was refused before it was written.
    Refused { detail: String },
}

impl ProbeReply {
    pub fn variant(&self) -> &'static str {
        match self {
            ProbeReply::Ok { .. } => "ok",
            ProbeReply::NotOpen => "not-open",
            ProbeReply::Dead => "dead",
            ProbeReply::TimedOut => "timed-out",
            ProbeReply::Refused { .. } => "refused",
        }
    }
}

/// One session per machine, keyed by the machine's id. Managed state, like
/// `PtyManager`. Every lock here is taken with `lock_safe` and held for a map
/// access only, never across a wait or a process operation.
#[derive(Default)]
pub struct ProbeManager {
    sessions: Mutex<HashMap<String, Arc<ProbeSession>>>,
}

fn machine_ok(machine: &str) -> bool {
    !machine.is_empty() && machine.len() <= 128 && !machine.chars().any(char::is_control)
}

impl ProbeManager {
    fn live(&self, machine: &str) -> Option<Arc<ProbeSession>> {
        let found = self.sessions.lock_safe().get(machine).cloned();
        found.filter(|s| s.is_alive())
    }

    /// Drop `session` from the map when it is still the one stored for `machine`.
    fn forget(&self, machine: &str, session: &Arc<ProbeSession>) {
        let mut map = self.sessions.lock_safe();
        if map.get(machine).is_some_and(|s| Arc::ptr_eq(s, session)) {
            map.remove(machine);
        }
    }

    /// How many machines hold a session.
    pub fn len(&self) -> usize {
        self.sessions.lock_safe().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Open `machine`'s session with the real ssh client and `host_args`.
    pub fn open(&self, machine: &str, host_args: &[String]) -> ProbeOpenResult {
        let args = match probe_args(host_args) {
            Ok(args) => args,
            Err(detail) => return ProbeOpenResult::Refused { detail },
        };
        if !machine_ok(machine) {
            return ProbeOpenResult::Refused {
                detail: "bad machine id".to_string(),
            };
        }
        let Some(program) = resolve_ssh() else {
            return ProbeOpenResult::NoSsh;
        };
        self.open_with(machine, &program, &args, &[])
    }

    /// Open `machine`'s session by running `program args…` and waiting for the loop's
    /// first answer. The seam a test drives with a stand-in program.
    pub fn open_with(
        &self,
        machine: &str,
        program: &Path,
        args: &[String],
        env: &[(String, String)],
    ) -> ProbeOpenResult {
        self.open_with_deadline(machine, program, args, env, OPEN_DEADLINE)
    }

    /// [`ProbeManager::open_with`] with its own open deadline, so a test need not wait
    /// [`OPEN_DEADLINE`] to see a child that never answers.
    pub fn open_with_deadline(
        &self,
        machine: &str,
        program: &Path,
        args: &[String],
        env: &[(String, String)],
        deadline: Duration,
    ) -> ProbeOpenResult {
        if self.live(machine).is_some() {
            return ProbeOpenResult::Ready { reused: true };
        }
        let session = match ProbeSession::spawn_with(program, args, env) {
            Ok(s) => s,
            Err(detail) => return ProbeOpenResult::Failed { detail },
        };
        match session.request("now", "", deadline) {
            Outcome::Done(frame) if frame.code == 0 => {}
            Outcome::Done(_) => {
                session.kill();
                return ProbeOpenResult::Failed {
                    detail: "the far loop refused the first request".to_string(),
                };
            }
            Outcome::TimedOut => {
                session.kill();
                return ProbeOpenResult::TimedOut;
            }
            Outcome::Dead => {
                session.kill();
                let stderr_tail = session.stderr_tail(STDERR_GRACE);
                return ProbeOpenResult::Unavailable { stderr_tail };
            }
        }
        let session = Arc::new(session);
        let displaced = {
            let mut map = self.sessions.lock_safe();
            let taken = map.get(machine).is_some_and(|e| e.is_alive());
            if taken {
                Some(Arc::clone(&session))
            } else {
                map.insert(machine.to_string(), Arc::clone(&session));
                None
            }
        };
        match displaced {
            // Another open won the race: end ours (outside the lock) and share theirs.
            Some(extra) => {
                extra.kill();
                ProbeOpenResult::Ready { reused: true }
            }
            None => ProbeOpenResult::Ready { reused: false },
        }
    }

    /// Run one request on `machine`'s session.
    pub fn request(&self, machine: &str, op: &str, arg: &str, timeout_ms: u64) -> ProbeReply {
        if let Err(detail) = check_request(op, arg) {
            return ProbeReply::Refused { detail };
        }
        let found = self.sessions.lock_safe().get(machine).cloned();
        let Some(session) = found else {
            return ProbeReply::NotOpen;
        };
        match session.request(op, arg, clamp_deadline(timeout_ms)) {
            Outcome::Done(frame) => ProbeReply::Ok {
                code: frame.code,
                lines: frame.lines,
                truncated: frame.truncated,
            },
            Outcome::Dead => {
                self.forget(machine, &session);
                session.kill();
                ProbeReply::Dead
            }
            Outcome::TimedOut => {
                // A half-read reply would leave the loop and this side out of step, so
                // the session goes. The next request opens a new one.
                self.forget(machine, &session);
                session.kill();
                ProbeReply::TimedOut
            }
        }
    }

    /// End `machine`'s session, if it has one.
    pub fn close(&self, machine: &str) {
        let removed = self.sessions.lock_safe().remove(machine);
        if let Some(session) = removed {
            session.kill();
        }
    }

    /// End every session. Called where the app ends its panes.
    pub fn kill_all(&self) {
        let all: Vec<Arc<ProbeSession>> = self
            .sessions
            .lock_safe()
            .drain()
            .map(|(_, session)| session)
            .collect();
        for session in all {
            session.kill();
        }
    }
}

/// Open a machine's background session (#3953).
///
/// `args` are the host arguments only (port, identity, jump hosts, destination), built
/// by the frontend with the pane's own builder. The backend adds the options that make
/// the session unable to prompt, then `--` and the fixed far command. It refuses a list
/// with a word after the destination ([`check_host_shape`]): ssh would read that word as
/// a remote command, so with the check the caller never chooses what runs on the far
/// side. The arguments still reach ssh, though, so `-o ProxyCommand=…` runs a LOCAL
/// command. The webview is trusted (a profile's `extraArgs` has the same posture) and
/// the command is disabled on the remote-engine roster.
///
/// Off-thread (`crate::blocking::run_blocking`) and **never sync**: it spawns a process
/// and waits up to [`OPEN_DEADLINE`]. The body is a one-line delegate with nothing before
/// its first await. No panic path: every failure is a variant.
///
/// **Reentrancy.** Two opens for one machine may race; the loser ends its own session and
/// reports `reused`. The map lock is held for a lookup or an insert only.
#[tauri::command]
pub async fn remote_probe_open(
    app: tauri::AppHandle,
    machine: String,
    args: Vec<String>,
) -> ProbeOpenResult {
    crate::blocking::run_blocking(move || {
        let result = match app.try_state::<ProbeManager>() {
            Some(mgr) => mgr.open(&machine, &args),
            None => ProbeOpenResult::Failed {
                detail: "the probe manager is not available".to_string(),
            },
        };
        crate::obs::breadcrumb("remote-probe", &format!("open={}", result.variant()));
        result
    })
    .await
}

/// Run one read on a machine's open session (#3953): `op` is one of [`OPS`], `arg` is
/// data. Refused ops and arguments never reach the far side. A deadline or a dead
/// session ends the session; the frontend opens another when it next needs one.
///
/// Off-thread, never sync, no panic path; a call waits for the one before it on the same
/// machine, each bounded by its own deadline.
#[tauri::command]
pub async fn remote_probe_request(
    app: tauri::AppHandle,
    machine: String,
    op: String,
    arg: String,
    timeout_ms: u64,
) -> ProbeReply {
    crate::blocking::run_blocking(move || {
        let reply = match app.try_state::<ProbeManager>() {
            Some(mgr) => mgr.request(&machine, &op, &arg, timeout_ms),
            None => ProbeReply::NotOpen,
        };
        if !matches!(reply, ProbeReply::Ok { .. }) {
            crate::obs::breadcrumb("remote-probe", &format!("request={}", reply.variant()));
        }
        reply
    })
    .await
}

/// End a machine's background session (#3953). Idempotent.
#[tauri::command]
pub async fn remote_probe_close(app: tauri::AppHandle, machine: String) {
    crate::blocking::run_blocking(move || {
        if let Some(mgr) = app.try_state::<ProbeManager>() {
            mgr.close(&machine);
        }
    })
    .await
}
