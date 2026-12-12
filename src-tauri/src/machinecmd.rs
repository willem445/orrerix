//! One generic command runner for a machine's power commands (#3952, step 3 of #3949).
//!
//! A remote machine can carry four commands in its profile: start, stop, status and
//! "resolve host". Each is a list of words, typed by the human in the Remote machines
//! dialog (a preset fills it in; the human can edit it). This module runs ONE such
//! command and reports what happened. It knows nothing about what the command does.
//!
//! ## No cloud knowledge here
//!
//! The runner takes a program and its arguments and nothing else. It never looks at
//! the program's name, and it never reads the output to decide anything. Which cloud
//! CLI to call, which flags it needs and which words in its output mean "running" all
//! live in the frontend's preset data (`src/machinepresets.ts`), where the human can
//! edit them. A new cloud, or a private script, needs no change in this file.
//!
//! ## What makes it safe to run unattended
//!
//! - **The same runner shape as the connection test** (`sshtest.rs`): no console
//!   window, null stdin, piped stdout and stderr read by two threads into bounded
//!   tails, a hard deadline, and a kill-on-close job object that is dropped on every
//!   path. At the deadline the whole process tree dies, a cloud CLI's helper
//!   processes included.
//! - **A `.cmd` or `.bat` shim runs through `cmd.exe`, and only when its words are
//!   safe.** Several cloud CLIs install as shims (`az.cmd`, `gcloud.cmd`).
//!   `CreateProcess` cannot start a batch file, and `cmd.exe` parses the command
//!   line again, so a word with a quote, `%`, `^`, `&`, `|`, `<`, `>` or a line break
//!   can change what runs. No quoting makes those safe for every shim, so the runner
//!   refuses the command instead of guessing. A refusal is a `Failed` result with a
//!   sentence of our own; nothing is run.
//! - **Bounded input and output.** At most [`MAX_ARGV_WORDS`] words of at most
//!   [`MAX_WORD_BYTES`] bytes. The timeout is clamped to a fixed range. The reply
//!   holds the last [`OUTPUT_TAIL_BYTES`] of each stream.
//! - **Nothing is logged except the outcome's variant name.** The arguments are the
//!   human's own text, and the output is foreign text; neither reaches a log.
//!
//! ## The trust boundary
//!
//! The program and its arguments come from the caller. In the app they come from the
//! machine's profile, which the human typed in the dialog (or filled from a preset).
//! The webview is trusted, which is the posture of a profile's `extraArgs`. The
//! command is **disabled on the remote-engine roster**: a remote peer must never
//! choose a program that runs on the machine holding the panes. See
//! `docs/design/remote-engine-protocol.md` §5.4.

use crate::sshtest::{drain_tail, enrol, no_console, release, tail, POLL_STEP, READER_GRACE};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The most words one command may have.
pub const MAX_ARGV_WORDS: usize = 32;

/// The longest single word, in bytes.
pub const MAX_WORD_BYTES: usize = 2048;

/// The shortest and longest deadline a caller may ask for. A request outside the
/// range is moved to the nearest end.
pub const MIN_TIMEOUT_MS: u64 = 1_000;
pub const MAX_TIMEOUT_MS: u64 = 300_000;

/// How much of each output stream is returned: the END of it. A bound, so a chatty
/// CLI cannot make the reply large.
pub const OUTPUT_TAIL_BYTES: usize = 4096;

/// What one run did. The wire shape of `run_machine_command`, mirrored by
/// `MachineCommandResult` in `src/machinepowermodel.ts`.
///
/// Tagged as `{kind, …}` like `SshTestResult`. A command that ran and failed is data,
/// not an error: a non-zero exit arrives as `Exited`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MachineCommandResult {
    /// The program ran to its end. `code` is its exit status (`None` if a signal
    /// ended it).
    Exited {
        code: Option<i32>,
        #[serde(rename = "stdoutTail")]
        stdout_tail: String,
        #[serde(rename = "stderrTail")]
        stderr_tail: String,
    },
    /// The deadline passed and the process tree was killed.
    TimedOut,
    /// The program is not on this machine's PATH (or the path does not name a file).
    NoProgram,
    /// The command was refused before it ran, or could not be started or watched.
    /// `detail` is a sentence for the human.
    Failed { detail: String },
}

impl MachineCommandResult {
    /// The variant name, and only that: the whole content of this module's one
    /// breadcrumb. `detail` and both tails are foreign text and stay out of logs.
    pub fn variant(&self) -> &'static str {
        match self {
            MachineCommandResult::Exited { .. } => "exited",
            MachineCommandResult::TimedOut => "timed-out",
            MachineCommandResult::NoProgram => "no-program",
            MachineCommandResult::Failed { .. } => "failed",
        }
    }
}

/// Refuse a command no caller should send, with a sentence for the human.
pub fn check_argv(argv: &[String]) -> Result<(), String> {
    let Some(program) = argv.first() else {
        return Err("The command is empty.".to_string());
    };
    if program.trim().is_empty() {
        return Err("The command has no program name.".to_string());
    }
    if argv.len() > MAX_ARGV_WORDS {
        return Err(format!("The command has more than {MAX_ARGV_WORDS} words."));
    }
    if argv
        .iter()
        .any(|w| w.len() > MAX_WORD_BYTES || w.contains('\0'))
    {
        return Err("A word of the command is too long or holds a NUL character.".to_string());
    }
    Ok(())
}

/// The timeout a request gets: its own value, moved into the allowed range.
pub fn clamp_timeout(timeout_ms: u64) -> Duration {
    Duration::from_millis(timeout_ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS))
}

/// Whether `path` is a batch file, which `CreateProcess` cannot start itself.
pub fn is_batch_shim(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
        .unwrap_or(false)
}

/// Whether `word` holds a character `cmd.exe` can read as syntax even inside double
/// quotes (`"` ends the quoting, `%` expands a variable, `^` escapes) or as a command
/// separator, a redirection or a line end. Such a word is refused for a shim.
pub fn cmd_unsafe(word: &str) -> bool {
    word.chars().any(|c| {
        matches!(
            c,
            '"' | '%' | '^' | '&' | '|' | '<' | '>' | '\r' | '\n' | '\0'
        )
    })
}

/// Whether a word that is safe for `cmd.exe` still needs double quotes to stay one
/// argument. A batch file splits its arguments on spaces, commas, semicolons and `=`.
fn needs_quotes(word: &str) -> bool {
    word.is_empty()
        || word
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, ',' | ';' | '=' | '(' | ')' | '\''))
}

/// How a command is started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// Run the program itself with these arguments. Rust quotes each one.
    Direct { program: PathBuf, args: Vec<String> },
    /// Run a batch shim through `shell` (`cmd.exe`) with ONE raw command-line tail,
    /// built here with the quoting `cmd /s /c` expects.
    Shim { shell: PathBuf, raw_tail: String },
}

/// Decide how to start `resolved` with `args`. A native program starts directly. A
/// batch shim goes through `shell`, and only when every word is safe for `cmd.exe`
/// (see the module doc): an unsafe word, or a word ending in a backslash (which the
/// shim's own parser reads as an escape for the quote after it), refuses the command.
pub fn plan_launch(resolved: &Path, args: &[String], shell: &Path) -> Result<Launch, String> {
    if !is_batch_shim(resolved) {
        return Ok(Launch::Direct {
            program: resolved.to_path_buf(),
            args: args.to_vec(),
        });
    }
    let program = resolved.display().to_string();
    if cmd_unsafe(&program) || args.iter().any(|a| cmd_unsafe(a) || a.ends_with('\\')) {
        return Err(
            "This program is a .cmd or .bat file, which cmd.exe runs, and one of the words in \
             the command holds a character that cmd.exe cannot carry safely (a quote, %, ^, &, \
             |, < or >, a line break, or a trailing backslash). Nothing was run. Change the \
             command, or point it at the program's .exe."
                .to_string(),
        );
    }
    let mut line = format!("\"{program}\"");
    for arg in args {
        line.push(' ');
        if needs_quotes(arg) {
            line.push('"');
            line.push_str(arg);
            line.push('"');
        } else {
            line.push_str(arg);
        }
    }
    Ok(Launch::Shim {
        shell: shell.to_path_buf(),
        // `/s` strips the first and the last quote of the tail, so the whole line is
        // wrapped once more. `/v:off` keeps `!` literal whatever the registry says.
        raw_tail: format!("/d /v:off /s /c \"{line}\""),
    })
}

#[cfg(target_os = "windows")]
fn shim_command(shell: &Path, raw_tail: &str) -> Command {
    use std::os::windows::process::CommandExt as _;
    let mut cmd = Command::new(shell);
    cmd.raw_arg(raw_tail);
    cmd
}

/// Off Windows no program resolves to a shim that needs `cmd.exe`, so this arm is
/// never planned. It exists so the module compiles everywhere.
#[cfg(not(target_os = "windows"))]
fn shim_command(shell: &Path, raw_tail: &str) -> Command {
    let mut cmd = Command::new(shell);
    cmd.arg(raw_tail);
    cmd
}

/// Run `launch` under `timeout` with `path_env` as its PATH, and report what it did.
/// Pure over its inputs apart from the spawn, so a test drives it with a stand-in.
///
/// The child is enrolled in a kill-on-close job right after the spawn, and the job is
/// dropped on EVERY path before the readers are waited for: at the deadline, and after
/// a normal exit too, since a process the child left behind would otherwise hold a
/// pipe open.
pub fn run_launch(launch: &Launch, path_env: &str, timeout: Duration) -> MachineCommandResult {
    let mut cmd = match launch {
        Launch::Direct { program, args } => {
            let mut cmd = Command::new(program);
            cmd.args(args);
            cmd
        }
        Launch::Shim { shell, raw_tail } => shim_command(shell, raw_tail),
    };
    cmd.env("PATH", path_env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_console(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            return MachineCommandResult::Failed {
                detail: e.to_string(),
            }
        }
    };
    let job = enrol(&child);
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        release(job);
        let _ = child.kill();
        let _ = child.wait();
        return MachineCommandResult::Failed {
            detail: "no output pipes".to_string(),
        };
    };
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    std::thread::spawn(move || drain_tail(stdout, OUTPUT_TAIL_BYTES, out_tx));
    std::thread::spawn(move || drain_tail(stderr, OUTPUT_TAIL_BYTES, err_tx));

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() >= deadline => break None,
            Ok(None) => std::thread::sleep(POLL_STEP),
            Err(e) => {
                release(job);
                let _ = child.kill();
                let _ = child.wait();
                return MachineCommandResult::Failed {
                    detail: e.to_string(),
                };
            }
        }
    };
    // The tree dies here, before anything waits on a reader.
    release(job);
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    // The reader keeps up to twice the bound in memory; the reply is cut to the bound.
    let stdout_tail = tail(
        &out_rx.recv_timeout(READER_GRACE).unwrap_or_default(),
        OUTPUT_TAIL_BYTES,
    );
    let stderr_tail = tail(
        &err_rx.recv_timeout(READER_GRACE).unwrap_or_default(),
        OUTPUT_TAIL_BYTES,
    );
    match status {
        Some(status) => MachineCommandResult::Exited {
            code: status.code(),
            stdout_tail,
            stderr_tail,
        },
        None => MachineCommandResult::TimedOut,
    }
}

/// The shell that runs a batch shim: `ComSpec`, then `cmd.exe` on the PATH.
fn shell_path() -> PathBuf {
    PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_string()))
}

/// Check, resolve, plan and run one command. The body of [`run_machine_command`].
pub fn run_argv(argv: &[String], timeout_ms: u64) -> MachineCommandResult {
    if let Err(detail) = check_argv(argv) {
        return MachineCommandResult::Failed { detail };
    }
    let path_env = crate::winpath::launch_path();
    let Some(resolved) =
        crate::winpath::resolve_program(&argv[0], &path_env, &crate::winpath::launch_pathext())
    else {
        return MachineCommandResult::NoProgram;
    };
    let args = &argv[1..];
    let launch = if cfg!(target_os = "windows") {
        match plan_launch(&resolved, args, &shell_path()) {
            Ok(launch) => launch,
            Err(detail) => return MachineCommandResult::Failed { detail },
        }
    } else {
        Launch::Direct {
            program: resolved,
            args: args.to_vec(),
        }
    };
    run_launch(&launch, &path_env, clamp_timeout(timeout_ms))
}

/// Run one power command of a machine (#3952).
///
/// Off-thread (#746, `crate::blocking::run_blocking`) and **never sync**: this spawns a
/// process and waits up to [`MAX_TIMEOUT_MS`] for it. CLAUDE.md constraint 10 refuses
/// a synchronous command that can panic on the webview thread, and a process spawn
/// there at all. The body is a one-line delegate with nothing before its first await.
///
/// `argv` is the program and its arguments, one word per element. The program is
/// resolved here with the same lookup a pane uses for a CLI (`winpath`). Nothing is
/// run through a shell, except a `.cmd` or `.bat` shim, which `cmd.exe` must run (see
/// the module doc for the refusal rule).
///
/// **Reentrancy.** Two concurrent calls are two independent child processes that share
/// no orrerix state: no lock, no map, no counter. The frontend keeps one call in
/// flight per machine.
#[tauri::command]
pub async fn run_machine_command(argv: Vec<String>, timeout_ms: u64) -> MachineCommandResult {
    crate::blocking::run_blocking(move || machine_command_blocking(argv, timeout_ms)).await
}

/// The body of [`run_machine_command`], run on the blocking pool.
fn machine_command_blocking(argv: Vec<String>, timeout_ms: u64) -> MachineCommandResult {
    let result = run_argv(&argv, timeout_ms);
    crate::obs::breadcrumb("machine-command", &format!("outcome={}", result.variant()));
    result
}
