//! The connection test of the Remote machines dialog (#3950, step 1 of #3949).
//!
//! One question: *can this machine be reached, and will it let me in, without
//! asking me anything?* The dialog's **Test** button runs the local ssh client
//! once, **non-interactively**, against the saved machine and reports what
//! happened. It never starts an agent CLI and never opens a pane.
//!
//! ## What makes it safe to run unattended
//!
//! - **No console, no stdin.** The process is spawned through
//!   `loomux_engine::subproc::capture_raw_with_timeout`: null stdin, both pipes
//!   drained, `CREATE_NO_WINDOW`, and a **hard overall deadline** after which the
//!   child is killed. A host that accepts the connection and then says nothing
//!   cannot hang the dialog.
//! - **It cannot ask.** The backend puts `-T`, `BatchMode=yes` and a ten-second
//!   `ConnectTimeout` in front of whatever the caller sent. The frontend's
//!   `sshTestArgv` adds the same options; this module does not trust that. With
//!   `BatchMode=yes` an unknown host key or a missing password FAILS, which is the
//!   answer the dialog wants ("connect once in a terminal"), instead of a prompt
//!   nobody can see.
//! - **It names no program.** The caller sends only the arguments. The ssh client
//!   is resolved here, by the same lookup `discover_ssh` answers, so a compromised
//!   webview cannot use this command to run an arbitrary binary.
//! - **Nothing secret is held or logged.** A machine's profile holds no password,
//!   passphrase or key (`src/sshprofile.ts`). The one breadcrumb carries only the
//!   outcome's variant name — never the arguments (a path on the human's disk),
//!   never ssh's stderr (foreign text).
//!
//! ## Remote engine
//!
//! Disabled on the wire in v1, like `ssh_add_identity`: it spawns a process from
//! caller-chosen arguments on the machine that opens the SSH panes. See
//! `docs/design/remote-engine-protocol.md` §5.4.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// The whole test's budget. `ConnectTimeout` is ten seconds; the rest is room for
/// the key exchange, the login and `exit 0`, and for a jump host to do the same.
pub const SSH_TEST_TIMEOUT: Duration = Duration::from_secs(20);

/// How much of ssh's stderr is returned: the END of it, where ssh puts its
/// reason. A bound, so a chatty banner or a hostile host cannot make the reply
/// large.
pub const STDERR_TAIL_BYTES: usize = 2048;

/// The options that make the test unable to prompt or to hang, placed before the
/// caller's arguments. `ssh` keeps the FIRST value it reads for an option, so a
/// machine's own extra flags cannot switch these off.
pub const NON_INTERACTIVE_OPTIONS: [&str; 5] =
    ["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10"];

/// What one test did. The wire shape of `ssh_test_connection`, mirrored by
/// `SshTestResult` in `src/machinesmodel.ts` (which turns it into a sentence).
///
/// Tagged as `{kind, …}` like `SshAddOutcome`, so the frontend switches on one
/// stable string. A run that ended is data, not an error: ssh exiting `255`
/// is a normal answer here and arrives as `Exited`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SshTestResult {
    /// ssh ran to its end. `code` is its exit status (`None` if a signal ended
    /// it); `stderr_tail` is the last [`STDERR_TAIL_BYTES`] of what it printed.
    Exited {
        code: Option<i32>,
        #[serde(rename = "stderrTail")]
        stderr_tail: String,
    },
    /// The deadline passed and the child was killed.
    TimedOut,
    /// No ssh client on this machine.
    NoSsh,
    /// The process could not be started or watched.
    Failed { detail: String },
}

impl SshTestResult {
    /// The variant name, and only that — the whole content of this module's one
    /// breadcrumb. `detail` and `stderr_tail` are foreign text and stay out of logs.
    pub fn variant(&self) -> &'static str {
        match self {
            SshTestResult::Exited { .. } => "exited",
            SshTestResult::TimedOut => "timed-out",
            SshTestResult::NoSsh => "no-ssh",
            SshTestResult::Failed { .. } => "failed",
        }
    }
}

/// The full argument list: the non-interactive options, then the caller's.
pub fn test_args(caller: &[String]) -> Vec<String> {
    NON_INTERACTIVE_OPTIONS
        .iter()
        .map(|s| (*s).to_string())
        .chain(caller.iter().cloned())
        .collect()
}

/// The last `max` bytes of `text`, moved forward to a character boundary so the
/// cut never splits a multi-byte character. Never panics.
pub fn tail(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

/// Windows: no console window for a process the human never asked to see.
fn no_console(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = cmd;
    }
}

/// Run `program` with `args` under `timeout` and report what it did. Pure over
/// its inputs apart from the spawn, so a test drives it with a stand-in program.
pub fn run_ssh_test(program: &Path, args: &[String], timeout: Duration) -> SshTestResult {
    let mut cmd = Command::new(program);
    cmd.args(args);
    no_console(&mut cmd);
    match loomux_engine::subproc::capture_raw_with_timeout(cmd, timeout) {
        Ok((status, _stdout, stderr)) => SshTestResult::Exited {
            code: status.code(),
            stderr_tail: tail(&stderr, STDERR_TAIL_BYTES),
        },
        // `capture_raw_with_timeout` reports the deadline as `timed out after Ns`.
        Err(reason) if reason.starts_with("timed out after") => SshTestResult::TimedOut,
        Err(reason) => SshTestResult::Failed { detail: reason },
    }
}

/// The local ssh client, by the lookup `discover_ssh` answers. Windows-only like
/// the SSH pane kind itself: off Windows there is none.
#[cfg(target_os = "windows")]
fn resolve_ssh() -> Option<PathBuf> {
    crate::pty::find_ssh()
}

#[cfg(not(target_os = "windows"))]
fn resolve_ssh() -> Option<PathBuf> {
    None
}

/// Test one machine's connection (#3950).
///
/// Off-thread (#746 — `crate::blocking::run_blocking`) and **never sync**: this
/// spawns a process and waits up to [`SSH_TEST_TIMEOUT`] for it. CLAUDE.md
/// constraint 10 refuses a synchronous command that can panic on the webview
/// thread, and a process spawn there at all. The body is a one-line delegate with
/// nothing before its first await, so the work cannot run inline on that thread.
///
/// `args` is everything after the program, built by `machineTestArgs`
/// (`src/machinesmodel.ts`) with the same pure builder a pane uses.
///
/// **Reentrancy.** Two concurrent calls are two independent child processes that
/// share no orrerix state at all: no lock, no map, no counter.
#[tauri::command]
pub async fn ssh_test_connection(args: Vec<String>) -> SshTestResult {
    crate::blocking::run_blocking(move || ssh_test_blocking(args)).await
}

/// The body of [`ssh_test_connection`], run on the blocking pool.
fn ssh_test_blocking(args: Vec<String>) -> SshTestResult {
    let result = match resolve_ssh() {
        Some(program) => run_ssh_test(&program, &test_args(&args), SSH_TEST_TIMEOUT),
        None => SshTestResult::NoSsh,
    };
    crate::obs::breadcrumb("ssh-test", &format!("outcome={}", result.variant()));
    result
}
