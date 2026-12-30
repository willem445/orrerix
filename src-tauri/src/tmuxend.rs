//! Ending a kept remote agent session (#3980).
//!
//! A remote agent pane on a machine with the `keepSessions` switch on runs its CLI inside a
//! named tmux session on Orrerix's own tmux server (`tmux -L orrerix`), so the agent outlives a
//! dropped connection. The launch script lives in the frontend (`src/tmuxkeep.ts`). This module
//! is the other half: when the human closes such a pane, the frontend asks here to end the
//! session, because killing the local `ssh` no longer ends the agent.
//!
//! ## The far side
//!
//! One short `ssh` child, with the same no-prompt options as the remote reads
//! ([`PROBE_OPTIONS`]) and the same host-word checks ([`check_host_words`]). Its far command is a
//! constant ([`end_command`]): the account's login shell (`-l -i`, as the launch uses, so `PATH`
//! and the tmux socket folder are the ones the launch saw) runs `sh` on the constant
//! [`end_script`]. The session ids go on stdin, one per line. The script checks each line again
//! with `case` before it is used, so a line that is not an id is skipped and never reaches tmux.
//! It prints `K TAB id` for a session it ended, `G TAB id` for one that was already gone, and one
//! `N` line when the machine has no tmux.
//!
//! ## What is refused before anything starts
//!
//! An id that does not match `orx-` plus 16 lowercase hex digits, a list over [`MAX_IDS`], an
//! empty list, and host words the remote reads would refuse. Nothing is spawned for a refused
//! request ([`end_with`] takes the runner as a parameter, so a test counts the spawns).
//!
//! ## What this does not do
//!
//! The host arguments come from the trusted webview and reach `ssh`, as for the connection test.
//! Nothing is logged but the variant name: not an id, not a host, not a reply.

use crate::remoteprobe::{check_host_words, read_bounded_line, PROBE_OPTIONS};
use crate::remotexfer::one_paragraph;
use crate::sshtest::{drain_tail, enrol, no_console, release, resolve_ssh};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// The most ids one call may end. The frontend sends one id on a close and at most this many
/// when it retries the ends that failed earlier.
pub const MAX_IDS: usize = 16;

/// How long one end may take, login included.
pub const END_DEADLINE: Duration = Duration::from_secs(20);

/// The longest line read from the child. A banner line longer than this is cut and ignored.
const LINE_BYTES: usize = 512;

/// The most characters of `ssh`'s own words a message carries.
const MAX_DETAIL_CHARS: usize = 300;

/// How often the wait looks at the child.
const POLL: Duration = Duration::from_millis(25);

/// The prefix and length of a keep id. Mirrors `KEEP_ID_PATTERN` in `src/tmuxkeep.ts`.
const ID_PREFIX: &str = "orx-";
const ID_HEX: usize = 16;

/// What one end did. The wire shape of [`remote_tmux_end`], mirrored by `TmuxEndResult` in
/// `src/tmuxend.ts`. Tagged as `{kind, …}` like `SshTestResult`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TmuxEndResult {
    /// The machine answered. `ended` were ended now; `gone` had already ended. An id in
    /// neither list was not reported, and the caller treats it as not reached.
    Ended { ended: Vec<String>, gone: Vec<String> },
    /// The machine has no tmux, so it has no kept session.
    NoTmux,
    /// The request was refused before anything started.
    Refused { detail: String },
    /// `ssh` could not reach the machine or log in, or could not be started.
    Failed { detail: String },
    /// The deadline passed and the child was killed.
    TimedOut,
    /// No ssh client on this PC.
    NoSsh,
}

impl TmuxEndResult {
    /// The variant name, and only that: the whole content of this module's one breadcrumb.
    pub fn variant(&self) -> &'static str {
        match self {
            TmuxEndResult::Ended { .. } => "ended",
            TmuxEndResult::NoTmux => "no-tmux",
            TmuxEndResult::Refused { .. } => "refused",
            TmuxEndResult::Failed { .. } => "failed",
            TmuxEndResult::TimedOut => "timed-out",
            TmuxEndResult::NoSsh => "no-ssh",
        }
    }
}

/// Whether `id` is a keep id: `orx-` and exactly 16 lowercase hex digits.
pub fn is_keep_id(id: &str) -> bool {
    id.strip_prefix(ID_PREFIX).is_some_and(|hex| {
        hex.len() == ID_HEX && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// The end script, one clause per line, joined by a space into ONE line. It holds no single
/// quote (it sits inside `'…'`), no line break and no doubled backslash.
const END_LINES: &[&str] = &[
    r#"command -v tmux >/dev/null 2>&1 || { printf "N\n"; exit 5; };"#,
    r#"while IFS= read -r id; do"#,
    r#"case $id in orx-*) ;; *) continue;; esac;"#,
    r#"case ${id#orx-} in ""|*[!0-9a-f]*) continue;; esac;"#,
    r#"[ ${#id} -eq 20 ] || continue;"#,
    r#"if tmux -L orrerix -f /dev/null kill-session -t "=$id" </dev/null >/dev/null 2>&1;"#,
    r#"then printf "K\t%s\n" "$id"; else printf "G\t%s\n" "$id"; fi;"#,
    r#"done"#,
];

/// The end script as one line of text.
pub fn end_script() -> String {
    END_LINES.join(" ")
}

/// POSIX single-quoting of one word: the standard scheme, where nothing inside single quotes
/// is special except the quote itself.
fn posix_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The far command: the account's login shell runs `sh` on [`end_script`]. A constant.
pub fn end_command() -> String {
    let inner = format!("exec sh -c {}", posix_quote(&end_script()));
    format!("exec \"$SHELL\" -l -i -c {}", posix_quote(&inner))
}

/// Check one request and build what the child gets: the full `ssh` argument list (the fixed
/// options, the host arguments, `--`, the far command) and the stdin text (one id per line).
pub fn plan_end(host_args: &[String], ids: &[String]) -> Result<(Vec<String>, String), String> {
    if ids.is_empty() {
        return Err("no session ids".to_string());
    }
    if ids.len() > MAX_IDS {
        return Err(format!("at most {MAX_IDS} session ids at a time"));
    }
    if let Some(bad) = ids.iter().find(|id| !is_keep_id(id)) {
        return Err(format!("not a session id: {}", one_paragraph(bad, 40)));
    }
    check_host_words(host_args)?;
    let mut args: Vec<String> = PROBE_OPTIONS.iter().map(|s| (*s).to_string()).collect();
    args.extend(host_args.iter().cloned());
    args.push("--".to_string());
    args.push(end_command());
    let mut input = String::new();
    for id in ids {
        input.push_str(id);
        input.push('\n');
    }
    Ok((args, input))
}

/// Read the child's stdout lines into a result. Only ids that were asked for count; a login
/// banner or an rc file's chatter is ignored.
pub fn parse_end_lines(lines: &[String], asked: &[String]) -> Option<TmuxEndResult> {
    let mut ended = Vec::new();
    let mut gone = Vec::new();
    for line in lines {
        let line = line.trim_end();
        if line == "N" {
            return Some(TmuxEndResult::NoTmux);
        }
        let Some((tag, id)) = line.split_once('\t') else { continue };
        if !asked.iter().any(|a| a == id) {
            continue;
        }
        match tag {
            "K" if !ended.iter().any(|e: &String| e == id) => ended.push(id.to_string()),
            "G" if !gone.iter().any(|g: &String| g == id) => gone.push(id.to_string()),
            _ => {}
        }
    }
    if ended.is_empty() && gone.is_empty() {
        None
    } else {
        Some(TmuxEndResult::Ended { ended, gone })
    }
}

/// Run `program args…` as the end child: feed it `input`, read its lines, bound the wait. The
/// seam a test drives with a stand-in program. Never panics.
pub fn run_end(program: &Path, args: &[String], env: &[(String, String)], input: String, asked: &[String], deadline: Duration) -> TmuxEndResult {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_console(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => return TmuxEndResult::Failed { detail: one_paragraph(&format!("could not start ssh: {e}"), MAX_DETAIL_CHARS) },
    };
    let job = enrol(&child);
    let (Some(mut stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
        release(job);
        let _ = child.kill();
        let _ = child.wait();
        return TmuxEndResult::Failed { detail: "could not open the pipes of ssh".to_string() };
    };
    // The writer owns stdin: it closes the pipe when it ends, which is the end of the input.
    std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
        let _ = stdin.flush();
    });
    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stdout);
        let mut count = 0usize;
        while let Ok(Some(line)) = read_bounded_line(&mut reader, LINE_BYTES) {
            count += 1;
            // A machine that prints without end cannot grow this list without bound.
            if count > 4 * MAX_IDS + 256 || line_tx.send(line).is_err() {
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
            Ok(_) if started.elapsed() >= deadline => break None,
            Ok(_) => {}
            Err(_) => break None,
        }
    };
    // The tree dies here, before anything waits on the stderr reader.
    release(job);
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        return TmuxEndResult::TimedOut;
    };
    let tail = err_rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    while let Ok(line) = line_rx.try_recv() {
        lines.push(line);
    }
    if let Some(result) = parse_end_lines(&lines, asked) {
        return result;
    }
    match status.code() {
        Some(5) => TmuxEndResult::NoTmux,
        Some(0) => TmuxEndResult::Ended { ended: Vec::new(), gone: Vec::new() },
        code => {
            let words = one_paragraph(&last_lines(&tail, 3), MAX_DETAIL_CHARS);
            let detail = if words.is_empty() {
                match code {
                    Some(c) => format!("ssh ended with code {c}."),
                    None => "ssh was stopped by a signal.".to_string(),
                }
            } else {
                words
            };
            TmuxEndResult::Failed { detail }
        }
    }
}

/// The last `n` non-empty lines of `text`, joined by a space.
fn last_lines(text: &str, n: usize) -> String {
    let mut all: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let start = all.len().saturating_sub(n);
    all.split_off(start).join(" ")
}

/// Check the request, resolve the program and run it. `run` is the spawn seam: it is called
/// at most once, and never for a request that is refused or when there is no ssh client.
pub fn end_with<F>(host_args: &[String], ids: &[String], program: Option<&Path>, run: F) -> TmuxEndResult
where
    F: FnOnce(&Path, &[String], String) -> TmuxEndResult,
{
    let (args, input) = match plan_end(host_args, ids) {
        Ok(planned) => planned,
        Err(detail) => return TmuxEndResult::Refused { detail },
    };
    match program {
        Some(program) => run(program, &args, input),
        None => TmuxEndResult::NoSsh,
    }
}

/// End the kept sessions `ids` on the machine reached by `host_args` (#3980).
///
/// Off-thread (`crate::blocking::run_blocking`) and **never sync**: it spawns a process and
/// waits up to [`END_DEADLINE`] for it. The body is a one-line delegate. No panic path: every
/// failure is a variant.
///
/// **Reentrancy.** Two concurrent calls are two independent child processes that share no
/// orrerix state at all: no lock, no map, no counter.
#[tauri::command]
pub async fn remote_tmux_end(host_args: Vec<String>, ids: Vec<String>) -> TmuxEndResult {
    crate::blocking::run_blocking(move || {
        let program = resolve_ssh();
        let result = end_with(&host_args, &ids, program.as_deref(), |program, args, input| {
            run_end(program, args, &[], input, &ids, END_DEADLINE)
        });
        crate::obs::breadcrumb("tmux-end", &format!("outcome={}", result.variant()));
        result
    })
    .await
}
