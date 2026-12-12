//! The connection test of the Remote machines dialog (#3950, step 1 of #3949).
//!
//! One question: *can this machine be reached, and will it let me in, without
//! anyone answering a prompt?* The dialog's **Test** button runs the local ssh
//! client once, **non-interactively**, against the saved machine and reports what
//! happened. It never starts an agent CLI and never opens a pane.
//!
//! ## What makes it safe to run unattended
//!
//! - **No console window, no stdin, a hard deadline.** The child has null stdin,
//!   `CREATE_NO_WINDOW` and a piped stderr that a reader thread drains into a
//!   bounded tail. At the deadline the child is killed. A host that accepts the
//!   connection and then says nothing cannot hang the dialog.
//! - **The whole process tree dies with it.** The child runs in a kill-on-close
//!   job object (`pty::assign_kill_on_close_job`), and the job is dropped at the
//!   deadline and after a normal exit. This matters for a jump host: OpenSSH starts
//!   a second `ssh` for each `-J` hop, and that hop does NOT inherit the
//!   command-line `-o` options below. Killing only the parent would leave the hop
//!   alive, holding the stderr pipe open and the reader thread blocked.
//! - **It cannot answer a prompt on the target.** The backend puts `-T`,
//!   `BatchMode=yes` and a ten-second `ConnectTimeout` in front of whatever the
//!   caller sent. The frontend's `sshTestArgv` adds the same options; this module
//!   does not trust that. With `BatchMode=yes` an unknown host key or a missing
//!   password on the machine FAILS, which is the answer the dialog wants
//!   ("connect once in a terminal"), instead of a prompt nobody can see.
//!   **A jump host is the gap**: its hop has no `BatchMode`, so an unknown bastion
//!   key or a bastion password prompt waits on the hidden console until the
//!   deadline. The verdict is then "timed out", and its text names the jump host.
//!   `DETACHED_PROCESS` would make that prompt fail fast, and is not used: a hop
//!   `ssh.exe` started from a process with no console allocates a visible one.
//! - **It names no program, and that is all that it settles.** The caller sends
//!   only arguments, and the ssh client is resolved here, by the same lookup
//!   `discover_ssh` answers. The arguments are NOT inert: they reach ssh, so
//!   `-o ProxyCommand=…`, `-o LocalCommand=…` (with `PermitLocalCommand=yes`) and
//!   `-F <file>` run local commands. The boundary is that the webview is trusted,
//!   the posture of a profile's `extraArgs`, and that this command is disabled on
//!   the remote-engine roster.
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
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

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
pub(crate) fn no_console(cmd: &mut Command) {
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

/// How long to wait for the stderr reader once the process tree is gone. The
/// pipe closes at once when the job kills the tree, so this is a bound on a case
/// that should not occur (no job on this platform, or the enrolment failed), not
/// a wait that is ever expected to run out.
pub const READER_GRACE: Duration = Duration::from_secs(5);

/// The poll step of the wait loop.
pub(crate) const POLL_STEP: Duration = Duration::from_millis(25);

/// The kill-on-close job. Off Windows there is none: the SSH pane kind is
/// Windows-only, and `resolve_ssh` finds no client there.
#[cfg(target_os = "windows")]
pub(crate) type Job = crate::pty::JobHandle;
#[cfg(not(target_os = "windows"))]
pub(crate) type Job = ();

/// Drop the job, which kills the whole process tree. Takes it by value so the
/// kill is one named step at each call site.
pub(crate) fn release(_job: Option<Job>) {}

/// Put the child in a kill-on-close job, so dropping the returned value kills it
/// and everything it started. Fail-soft: `None` means the parent alone is
/// killed at the deadline, and the reader grace above bounds the rest.
#[cfg(target_os = "windows")]
pub(crate) fn enrol(child: &Child) -> Option<Job> {
    crate::pty::assign_kill_on_close_job(child.id())
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn enrol(_child: &Child) -> Option<Job> {
    None
}

/// Read a pipe to its end, keeping only the last `bound` bytes (and never more
/// than twice that in memory), then send them. Shared with `machinecmd`, which
/// drains stdout and stderr with it.
pub(crate) fn drain_tail(mut pipe: impl std::io::Read, bound: usize, done: mpsc::Sender<String>) {
    let mut kept: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                kept.extend_from_slice(&chunk[..n]);
                if kept.len() > 2 * bound {
                    let excess = kept.len() - bound;
                    kept.drain(..excess);
                }
            }
        }
    }
    let _ = done.send(String::from_utf8_lossy(&kept).into_owned());
}

/// Run `program` with `args` under `timeout` and report what it did. Pure over
/// its inputs apart from the spawn, so a test drives it with a stand-in program.
///
/// The child is enrolled in a kill-on-close job right after the spawn, and the
/// job is dropped on EVERY path before the reader is waited for: at the deadline,
/// and after a normal exit too, since a process the child left behind (a jump
/// host's `ssh`) would otherwise hold the stderr pipe open.
pub fn run_ssh_test(program: &Path, args: &[String], timeout: Duration) -> SshTestResult {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    no_console(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            return SshTestResult::Failed {
                detail: e.to_string(),
            }
        }
    };
    let job = enrol(&child);
    let Some(stderr) = child.stderr.take() else {
        release(job);
        let _ = child.kill();
        let _ = child.wait();
        return SshTestResult::Failed {
            detail: "no stderr pipe".to_string(),
        };
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || drain_tail(stderr, STDERR_TAIL_BYTES, tx));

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
                return SshTestResult::Failed {
                    detail: e.to_string(),
                };
            }
        }
    };
    // The tree dies here, before anything waits on the reader.
    release(job);
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let tail_text = rx.recv_timeout(READER_GRACE).unwrap_or_default();
    match status {
        Some(status) => SshTestResult::Exited {
            code: status.code(),
            stderr_tail: tail(&tail_text, STDERR_TAIL_BYTES),
        },
        None => SshTestResult::TimedOut,
    }
}

/// The local ssh client, by the lookup `discover_ssh` answers. Windows-only like
/// the SSH pane kind itself: off Windows there is none.
#[cfg(target_os = "windows")]
pub(crate) fn resolve_ssh() -> Option<PathBuf> {
    crate::pty::find_ssh()
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn resolve_ssh() -> Option<PathBuf> {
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
