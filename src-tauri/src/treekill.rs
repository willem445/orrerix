//! Whole-tree teardown for a pane's processes (#3947).
//!
//! When a pane closes, every process it started must stop: the agent CLI and
//! everything under it. The pane's kill used to signal only the DIRECT child
//! and then rely on a second mechanism for the rest:
//!
//! - **Windows**: the pane's kill-on-close Job Object (#78). A process that is
//!   not in the job survives the job's close. That was measured live: `agy.exe`,
//!   `codex.exe`, `codex-code-mode-host.exe`, and `bash.exe` children of
//!   `claude.exe` were in no job at all, under an MSIX `pwsh.exe` wrapper that
//!   was.
//! - **Unix**: the `SIGHUP` that the kernel sends when the master side of the
//!   terminal closes. A process that ignores `SIGHUP`, or that moved to a new
//!   process group or session (Node's `detached: true` calls `setsid`), survives.
//!
//! This module adds a walk of the process tree. It reads the OS process table,
//! finds every descendant of the pane's root with
//! [`loomux_engine::proctree::descendants`], and signals each one, whether it
//! is in the job, its group, or neither. The job and the hang-up stay in place
//! as the second layer, and the job is still the only layer that acts if the
//! app itself crashes.
//!
//! A descendant is found by its parent PID, so the walk must run while the
//! chain of parents is still intact: before the root is killed. A process that
//! both leaves the job (or group) AND loses its parent before the walk runs is
//! out of reach; see the residuals in `docs/design/job-object-teardown.md`.
//!
//! Every function here is fail-soft and panic-free: `PtyManager::kill` runs on
//! the GUI thread inside a synchronous `#[tauri::command]` (CLAUDE.md
//! constraint 10). A process that cannot be read or signalled is skipped.

use std::time::Duration;

use loomux_engine::proctree::{self, Member, ProcEntry};

/// How long a closed pane's processes get to stop after `SIGTERM` before they
/// get `SIGKILL` (Unix). The wait runs on its own thread, never the caller's.
/// Windows terminates at once and has no grace.
pub const PANE_GRACE: Duration = Duration::from_secs(2);

/// The same grace at app shutdown, for ALL panes together. `kill_all` waits for
/// it on the calling thread, because the process exits right after and a
/// background thread would not get to finish.
pub const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);

/// The identity of a pane's root process: its PID and its creation time.
///
/// The creation time is what lets the walk run after the root has exited
/// (a natural exit), and what stops it from adopting a process that got the
/// root's PID by reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootId {
    pub pid: u32,
    /// OS-specific units: a `FILETIME` on Windows (100 ns ticks), seconds
    /// since the epoch on Unix. Only compared with times from the same OS.
    pub created: u64,
}

impl RootId {
    /// Read the identity of the live process `pid`. `None` if it cannot be
    /// read; the pane then gets the pre-#3947 teardown and nothing else.
    pub fn of(pid: u32) -> Option<RootId> {
        os::created(pid).map(|created| RootId { pid, created })
    }
}

/// One pane's teardown in progress.
///
/// [`Teardown::begin`] runs while the root is still alive: it walks the tree
/// and sends the first signal. On Windows that is `TerminateProcess` for every
/// descendant, so nothing is left to do after it. On Unix it is `SIGTERM` to
/// the pane's process group and to every descendant, and [`Teardown::finish`]
/// sends `SIGKILL` to what is still alive after the grace.
#[derive(Debug, Clone)]
pub struct Teardown {
    root: RootId,
    members: Vec<Member>,
    /// Unix: whether the pane's process group gets signalled. False when the
    /// root's PID now names a different process.
    #[cfg(unix)]
    group: bool,
}

impl Teardown {
    /// Walk the root's descendants and send each one the first signal.
    ///
    /// Call it BEFORE the root is killed: a descendant is found through its
    /// parent, and on Unix a process whose parent dies is moved to `init` at
    /// once. The caller kills the root itself.
    pub fn begin(root: RootId) -> Teardown {
        os::begin(root)
    }

    /// The root this teardown is for.
    pub fn root(&self) -> RootId {
        self.root
    }

    /// How many descendants the walk found (the root is not counted).
    pub fn found(&self) -> usize {
        self.members.len()
    }

    /// Unix: wait up to `grace` for the tree to stop, then `SIGKILL` what is
    /// left, including anything the tree started after [`Teardown::begin`].
    /// Windows: nothing to do. Blocks the calling thread for up to `grace`.
    pub fn finish(self, grace: Duration) {
        os::finish(self, grace)
    }

    /// [`Teardown::finish`] on a thread of its own, so the caller does not wait
    /// out the grace. If no thread can be started, the escalation runs now
    /// with no grace instead: a process that missed its grace is better than a
    /// GUI thread that waits two seconds.
    pub fn finish_in_background(self, grace: Duration) {
        if !os::needs_finish(&self) {
            return;
        }
        let fallback = self.clone();
        let spawned = std::thread::Builder::new()
            .name("pane-teardown".into())
            .spawn(move || self.finish(grace));
        if spawned.is_err() {
            fallback.finish(Duration::ZERO);
        }
    }
}

/// The descendants of `known` in the current process table.
fn walk(known: &[(u32, u64)], table: &[ProcEntry], created: impl FnMut(u32) -> Option<u64>) -> Vec<Member> {
    proctree::descendants(known, table, created)
}

#[cfg(windows)]
mod os {
    use super::{walk, Member, ProcEntry, RootId, Teardown};
    use std::time::Duration;
    use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_TERMINATE,
    };

    /// The walk runs twice. The second pass finds what the tree started while
    /// the first pass was terminating it.
    const PASSES: usize = 2;

    /// A kernel handle closed on drop.
    struct Owned(HANDLE);

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: the handle came from a successful open and is closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    /// Every process in the system with its parent PID, from a Toolhelp
    /// snapshot. Empty if the snapshot fails.
    pub fn table() -> Vec<ProcEntry> {
        let mut out = Vec::new();
        // SAFETY: plain Win32 calls; the snapshot handle is closed by `Owned`,
        // and `entry.dwSize` is set as Process32FirstW requires.
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return out;
            };
            let snap = Owned(snap);
            let mut entry = PROCESSENTRY32W {
                dwSize: core::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap.0, &mut entry).is_err() {
                return out;
            }
            loop {
                out.push(ProcEntry {
                    pid: entry.th32ProcessID,
                    ppid: entry.th32ParentProcessID,
                });
                if Process32NextW(snap.0, &mut entry).is_err() {
                    break;
                }
            }
        }
        out
    }

    /// The creation time of the process behind `handle`.
    ///
    /// # Safety
    /// `handle` must be a live process handle with query access.
    unsafe fn created_of(handle: HANDLE) -> Option<u64> {
        let mut created = FILETIME::default();
        let mut exited = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user).ok()?;
        Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }

    /// The creation time of the process that holds `pid` now.
    pub fn created(pid: u32) -> Option<u64> {
        // SAFETY: the handle is checked, used for one query, and closed.
        unsafe {
            let handle = Owned(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
            created_of(handle.0)
        }
    }

    /// Terminate `m` if its PID still names the process the walk saw. The
    /// handle pins the process, so the check and the kill are on one process.
    fn terminate(m: &Member) -> bool {
        // SAFETY: the handle is checked, used, and closed.
        unsafe {
            let Ok(handle) =
                OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, false, m.pid)
            else {
                return false;
            };
            let handle = Owned(handle);
            if created_of(handle.0) != Some(m.created) {
                return false;
            }
            TerminateProcess(handle.0, 1).is_ok()
        }
    }

    pub fn begin(root: RootId) -> Teardown {
        let mut known = vec![(root.pid, root.created)];
        let mut members: Vec<Member> = Vec::new();
        for _ in 0..PASSES {
            let found = walk(&known, &table(), created);
            if found.is_empty() {
                break;
            }
            // Parents first (the walk's order), so a parent cannot start a
            // replacement for a child that has just been terminated.
            for m in &found {
                terminate(m);
                known.push((m.pid, m.created));
            }
            members.extend(found);
        }
        Teardown { root, members }
    }

    pub fn needs_finish(_t: &Teardown) -> bool {
        false
    }

    pub fn finish(_t: Teardown, _grace: Duration) {}
}

#[cfg(unix)]
mod os {
    use super::{walk, ProcEntry, RootId, Teardown};
    use std::time::{Duration, Instant};
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    /// How often [`finish`] checks whether the tree has stopped.
    const POLL: Duration = Duration::from_millis(25);

    /// A fresh read of the process table.
    fn snapshot() -> System {
        let mut sys = System::new();
        // `nothing()` still reads PID, parent PID and start time — all the walk
        // needs — and skips the per-process reads that cpu/memory/exe cost.
        sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
        sys
    }

    /// The table as the walk reads it. Linux lists each thread as a process of
    /// its own; a thread is not a child, so threads are left out.
    fn entries(sys: &System) -> Vec<ProcEntry> {
        sys.processes()
            .iter()
            .filter(|(_, p)| p.thread_kind().is_none())
            .map(|(pid, p)| ProcEntry {
                pid: pid.as_u32(),
                ppid: p.parent().map(|pp| pp.as_u32()).unwrap_or(0),
            })
            .collect()
    }

    fn start_of(sys: &System, pid: u32) -> Option<u64> {
        sys.process(Pid::from_u32(pid)).map(|p| p.start_time())
    }

    pub fn created(pid: u32) -> Option<u64> {
        let mut sys = System::new();
        let pids = [Pid::from_u32(pid)];
        sys.refresh_processes_specifics(ProcessesToUpdate::Some(&pids), true, ProcessRefreshKind::nothing());
        start_of(&sys, pid)
    }

    /// `kill(2)` that ignores PIDs which do not fit a `pid_t` or name a group.
    fn signal(pid: u32, sig: libc::c_int) -> bool {
        match libc::pid_t::try_from(pid) {
            // SAFETY: a plain syscall; a positive PID names one process.
            Ok(p) if p > 1 => unsafe { libc::kill(p, sig) == 0 },
            _ => false,
        }
    }

    /// `killpg(2)` on the pane's process group. portable-pty calls `setsid()`
    /// in the child before `exec`, so the root leads a new session and a new
    /// process group, and the group's ID is the root's PID. A group ID is not
    /// reused while the group has a member, so this cannot reach a stranger's
    /// group while one of ours is alive.
    fn signal_group(pgid: u32, sig: libc::c_int) -> bool {
        match libc::pid_t::try_from(pgid) {
            // SAFETY: a plain syscall on a positive group ID.
            Ok(p) if p > 1 => unsafe { libc::killpg(p, sig) == 0 },
            _ => false,
        }
    }

    pub fn begin(root: RootId) -> Teardown {
        let sys = snapshot();
        // If the root's PID now names a newer process, the root is gone and its
        // PID was reused: neither the group nor the walk can be trusted.
        if matches!(start_of(&sys, root.pid), Some(now) if now != root.created) {
            return Teardown { root, members: Vec::new(), group: false };
        }
        let members = walk(&[(root.pid, root.created)], &entries(&sys), |pid| start_of(&sys, pid));
        signal_group(root.pid, libc::SIGTERM);
        for m in &members {
            signal(m.pid, libc::SIGTERM);
        }
        Teardown { root, members, group: true }
    }

    pub fn needs_finish(t: &Teardown) -> bool {
        t.group || !t.members.is_empty()
    }

    /// Whether anything of the tree is still there. A zombie counts until it
    /// is reaped, so this can read "alive" for the whole grace; the grace is
    /// the bound either way.
    fn any_alive(t: &Teardown) -> bool {
        (t.group && signal_group(t.root.pid, 0)) || t.members.iter().any(|m| signal(m.pid, 0))
    }

    pub fn finish(t: Teardown, grace: Duration) {
        if true { return; } // MUTATION M2
        if !needs_finish(&t) {
            return;
        }
        let deadline = Instant::now() + grace;
        while any_alive(&t) && Instant::now() < deadline {
            std::thread::sleep(POLL);
        }
        if !any_alive(&t) {
            // Nothing of the tree is left, so nothing is left to have started
            // a late process either.
            return;
        }
        let sys = snapshot();
        let mut known: Vec<(u32, u64)> = vec![(t.root.pid, t.root.created)];
        known.extend(t.members.iter().map(|m| (m.pid, m.created)));
        let late = walk(&known, &entries(&sys), |pid| start_of(&sys, pid));
        if t.group {
            signal_group(t.root.pid, libc::SIGKILL);
        }
        for m in t.members.iter().chain(late.iter()) {
            // Signal a PID only while it still names the process the walk saw.
            if start_of(&sys, m.pid) == Some(m.created) {
                signal(m.pid, libc::SIGKILL);
            }
        }
    }
}
