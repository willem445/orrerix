//! Pane tree teardown on real process trees (#3947).
//!
//! When a pane closes, every process it started must stop. Before #3947 the
//! kill signalled only the pane's direct child and left the rest to a second
//! layer: the Job Object on Windows (#78), the terminal hang-up on Unix. A
//! process outside that layer survived. On a real Windows 10 machine, `agy.exe`,
//! `codex.exe`, `codex-code-mode-host.exe` and the `bash.exe` children of
//! `claude.exe` were in no job at all.
//!
//! These tests build process trees that the second layer does NOT hold and
//! show that the tree walk (`loomux_lib::treekill`) reaps them:
//!
//! - Windows: a tree enrolled in a job only after its descendants exist, so
//!   the descendants are outside it. A control shows that closing the job
//!   leaves them running; the walk then reaps them, from a root that is
//!   already dead.
//! - Windows: the real `PtyManager::kill` on a real ConPTY, with and without a
//!   job. The test holds the pty's master side open, so ConPTY cannot close
//!   its console clients: a dead descendant is the teardown's work.
//! - Unix: the real `PtyManager::kill` on a tree that ignores `SIGHUP` and
//!   `SIGTERM` (only the `SIGKILL` escalation stops it), and on a tree with a
//!   child that moved to a session of its own, out of the pane's process
//!   group (only the walk finds it).
//!
//! Every process here is a harmless stand-in (`cmd`, `ping`, `sh`, `sleep`,
//! `perl`), never an agent CLI (CLAUDE.md constraint 3). The pure walk's rules,
//! the PID-reuse guard among them, are unit-tested in
//! `crates/loomux-engine/src/proctree.rs`.

use std::sync::Once;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// Budget for a typed or spawned tree to appear in the process table. Slack,
/// not schedule: the wait ends when the tree is there.
const TREE_APPEARS: Duration = Duration::from_secs(60);
/// Budget for a torn-down tree to be gone. Above the Unix `PANE_GRACE` (2 s),
/// which the `SIGKILL` escalation waits out first.
const TREE_DIES: Duration = Duration::from_secs(30);

/// Point `obs::breadcrumb` at a temp data root before the first write, so the
/// `pty-tree-kill` lines these tests cause never land in a developer's real
/// log. `data_root()` reads `$ORRERIX_DATA_DIR` per call.
fn isolate_data_root() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let dir = std::env::temp_dir().join(format!("orrerix-treekill-{}", std::process::id()));
        std::env::set_var("ORRERIX_DATA_DIR", &dir);
    });
}

/// One live descendant: PID, lowercased image name, depth below the root.
type Descendant = (u32, String, u32);

/// A FRESH read of the process table. A `System` that is only refreshed keeps
/// the name it first saw for a PID, and on Unix that is the name before
/// `exec`: a `perl` that `sh` forked reads as `sh` forever (seen on Linux).
fn table() -> System {
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    sys
}

/// Every live descendant of `root_pid`, read from the OS process table with
/// `sysinfo` — a second instrument, independent of the Toolhelp walk under
/// test on Windows. `born_at_or_after` drops a process older than the root:
/// it names the root's PID only because that PID was reused.
fn live_descendants(sys: &System, root_pid: u32, born_at_or_after: u64) -> Vec<Descendant> {
    let mut found: Vec<Descendant> = Vec::new();
    let mut frontier: Vec<(u32, u32)> = vec![(root_pid, 0)];
    while let Some((parent, depth)) = frontier.pop() {
        if found.len() >= 64 || depth >= 8 {
            continue;
        }
        for (pid, p) in sys.processes() {
            let pid = pid.as_u32();
            if p.thread_kind().is_some() || p.parent().map(|pp| pp.as_u32()) != Some(parent) {
                continue;
            }
            if p.start_time() < born_at_or_after || found.iter().any(|(seen, _, _)| *seen == pid) {
                continue;
            }
            let name = p.name().to_string_lossy().to_ascii_lowercase();
            found.push((pid, name, depth + 1));
            frontier.push((pid, depth + 1));
        }
    }
    found
}

/// Wait until every `(name, depth)` in `want` hangs off `root_pid`, and return
/// the tree. Panics with the tree it saw if that does not happen in time.
fn wait_for_tree(root_pid: u32, want: &[(&str, u32)]) -> Vec<Descendant> {
    let born = table()
        .process(Pid::from_u32(root_pid))
        .map(|p| p.start_time())
        .expect("the root must be in the process table");
    let deadline = Instant::now() + TREE_APPEARS;
    loop {
        let tree = live_descendants(&table(), root_pid, born);
        let complete = want.iter().all(|(name, depth)| {
            tree.iter().any(|(_, n, d)| n.starts_with(name) && d == depth)
        });
        if complete {
            return tree;
        }
        assert!(
            Instant::now() < deadline,
            "the tree {want:?} never appeared under root {root_pid}; saw {tree:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(windows)]
mod windows_trees {
    use super::*;
    use loomux_lib::pty::{assign_kill_on_close_job, PtyManager};
    use loomux_lib::treekill::{RootId, Teardown};
    use std::process::{Command, Stdio};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{
        OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };

    /// `cmd` running `cmd` running `ping`: a 300 s sleep out of System32 two
    /// levels below the root. `/d` keeps a configured `AutoRun` command out of
    /// the tree. No argument has a space, so no quoting layer is involved.
    const TREE_ARGS: &[&str] = &["/d", "/c", "cmd.exe", "/d", "/c", "ping", "-n", "300", "127.0.0.1"];
    const TREE: &[(&str, u32)] = &[("cmd.exe", 1), ("ping.exe", 2)];

    /// A handle to one process: waited on rather than polled, and it pins the
    /// process's identity against PID reuse. It TERMINATES the process on drop
    /// if it is still alive, so a failing test does not leave a 300 s `ping`
    /// behind.
    struct ProcHandle {
        handle: HANDLE,
        what: String,
    }

    impl ProcHandle {
        fn open(pid: u32, what: &str) -> Self {
            // SAFETY: a plain Win32 call; the handle is closed in Drop.
            let handle = unsafe {
                OpenProcess(
                    PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                    false,
                    pid,
                )
            }
            .unwrap_or_else(|e| panic!("could not open {what} ({pid}): {e}"));
            ProcHandle { handle, what: format!("{what} ({pid})") }
        }

        fn alive(&self) -> bool {
            // SAFETY: the handle is live until Drop.
            unsafe { WaitForSingleObject(self.handle, 0) == WAIT_TIMEOUT }
        }

        /// Whether the process exits before `deadline`.
        fn exits_by(&self, deadline: Instant) -> bool {
            let ms = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
            // SAFETY: the handle is live until Drop.
            unsafe { WaitForSingleObject(self.handle, ms) == WAIT_OBJECT_0 }
        }
    }

    impl Drop for ProcHandle {
        fn drop(&mut self) {
            // SAFETY: opened by `open`, closed exactly once.
            unsafe {
                if self.alive() {
                    let _ = TerminateProcess(self.handle, 1);
                }
                let _ = CloseHandle(self.handle);
            }
        }
    }

    /// Only the processes `TREE_ARGS` starts. A console host the root may get
    /// is a descendant too, and the walk kills it, but whether one exists
    /// depends on the test runner, so no assertion counts on it.
    fn in_tree(tree: Vec<Descendant>) -> Vec<Descendant> {
        tree.into_iter().filter(|(_, n, d)| TREE.iter().any(|(name, depth)| n == name && d == depth)).collect()
    }

    fn open_all(tree: &[Descendant]) -> Vec<ProcHandle> {
        tree.iter().map(|(pid, name, depth)| ProcHandle::open(*pid, &format!("{name}@{depth}"))).collect()
    }

    #[test]
    fn the_walk_reaps_descendants_outside_the_job_after_the_job_alone_did_not() {
        isolate_data_root();
        let mut root = Command::new("cmd.exe")
            .args(TREE_ARGS)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the root cmd");
        let root_pid = root.id();
        let root_id = RootId::of(root_pid).expect("read the root's identity while it is alive");
        let root_h = ProcHandle::open(root_pid, "root cmd");

        // The whole tree exists BEFORE the job does, so nothing in it but the
        // root can be enrolled: only children a process starts AFTER it joins
        // a job inherit the job. That is the shape measured live, where the
        // agents were outside their pane's job.
        let tree = in_tree(wait_for_tree(root_pid, TREE));
        let members = open_all(&tree);

        // A bystander born after the root but not under it: the walk is scoped
        // by parentage, not by age.
        let mut bystander = Command::new("ping.exe")
            .args(["-n", "300", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn the bystander");
        let bystander_h = ProcHandle::open(bystander.id(), "bystander ping");

        // Control: the job alone. It holds the root and only the root, so
        // closing it kills the root and leaves the descendants running.
        let job = assign_kill_on_close_job(root_pid).expect("enrol the root in a job");
        drop(job);
        assert!(
            root_h.exits_by(Instant::now() + TREE_DIES),
            "closing the job did not kill the root it held"
        );
        std::thread::sleep(Duration::from_millis(500));
        for m in &members {
            assert!(
                m.alive(),
                "{} died with the job: it was in the job after all, so this test no longer \
                 builds a tree the job does not hold",
                m.what
            );
        }

        // The walk, from a root that is already dead. `root` (the std Child)
        // still holds a handle to it, so its PID still names it — the same
        // pin a pane's waiter thread holds.
        let teardown = Teardown::begin(root_id);
        assert!(
            teardown.found() >= tree.len(),
            "the walk found {} descendants, the table showed {tree:?}",
            teardown.found()
        );
        teardown.finish(Duration::ZERO);
        let deadline = Instant::now() + TREE_DIES;
        for m in &members {
            assert!(m.exits_by(deadline), "{} survived the tree walk", m.what);
        }
        assert!(bystander_h.alive(), "the walk killed a process that is not in the tree");

        let _ = bystander.kill();
        let _ = bystander.wait();
        let _ = root.wait();
    }

    /// The real `PtyManager::kill` on a real ConPTY. The test holds the master
    /// side open across the kill, so ConPTY cannot close its console clients:
    /// the descendants die only if the teardown kills them.
    fn pane_kill_reaps_the_tree(id: u32, with_job: bool) {
        isolate_data_root();
        let pm = PtyManager::default();
        let (root_pid, held) = pm
            .register_command_for_test(id, "cmd.exe", TREE_ARGS, with_job)
            .expect("spawn the pane's tree on a ConPTY");
        let root_h = ProcHandle::open(root_pid, "pane root cmd");
        let tree = in_tree(wait_for_tree(root_pid, TREE));
        let members = open_all(&tree);
        assert!(root_h.alive(), "the pane's root died before the kill");

        pm.kill(id);
        assert!(pm.live_ids().is_empty(), "the pane is still in the map after kill");

        let deadline = Instant::now() + TREE_DIES;
        assert!(root_h.exits_by(deadline), "the pane's root survived the kill");
        for m in &members {
            assert!(m.exits_by(deadline), "{} survived the pane's kill", m.what);
        }
        drop(held);
    }

    #[test]
    fn pane_kill_reaps_a_tree_that_no_job_holds() {
        pane_kill_reaps_the_tree(39471, false);
    }

    #[test]
    fn pane_kill_reaps_the_whole_tree_of_a_pane_with_its_job() {
        pane_kill_reaps_the_tree(39472, true);
    }
}

#[cfg(unix)]
mod unix_trees {
    use super::*;
    use loomux_lib::pty::PtyManager;

    /// Gone, or a zombie (dead, and waiting for its parent to reap it).
    fn gone(sys: &System, pid: u32) -> bool {
        match sys.process(Pid::from_u32(pid)) {
            None => true,
            Some(p) => matches!(p.status(), sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead),
        }
    }

    /// Wait until every member of `tree` is gone. Returns the survivors.
    fn survivors_after(tree: &[Descendant], budget: Duration) -> Vec<Descendant> {
        let deadline = Instant::now() + budget;
        loop {
            let sys = table();
            let left: Vec<Descendant> = tree.iter().filter(|(pid, _, _)| !gone(&sys, *pid)).cloned().collect();
            if left.is_empty() || Instant::now() >= deadline {
                return left;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Clean up whatever a failing test left: SIGKILL each survivor.
    fn kill_survivors(tree: &[Descendant]) {
        for (pid, _, _) in tree {
            // SAFETY: a plain syscall on a PID this test started.
            unsafe {
                libc::kill(*pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }

    #[test]
    fn pane_kill_reaps_children_that_ignore_hangup_and_term() {
        isolate_data_root();
        let pm = PtyManager::default();
        // `trap ''` sets the two signals to "ignore", and a child inherits an
        // ignored signal across `exec`. So the shell and both `sleep`s ignore
        // the hang-up and `SIGTERM`: only the `SIGKILL` escalation stops them.
        let (root_pid, mut held) = pm
            .register_command_for_test(
                39473,
                "sh",
                &["-c", "trap '' HUP TERM; sleep 300 & sleep 300"],
                false,
            )
            .expect("spawn the pane's tree on a pty");
        let tree = wait_for_two_sleeps(root_pid);

        pm.kill(39473);
        let left = survivors_after(&tree, TREE_DIES);
        kill_survivors(&left);
        assert!(left.is_empty(), "these survived the pane's kill: {left:?} (tree {tree:?})");
        let deadline = Instant::now() + TREE_DIES;
        while held.root_exited() != Some(true) {
            assert!(Instant::now() < deadline, "the pane's root survived the kill");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Both `sleep`s of the trap test, which `sh` starts one after the other.
    fn wait_for_two_sleeps(root_pid: u32) -> Vec<Descendant> {
        let deadline = Instant::now() + TREE_APPEARS;
        loop {
            let tree = live_descendants(&table(), root_pid, 0);
            if tree.iter().filter(|(_, n, _)| n.starts_with("sleep")).count() >= 2 {
                return tree;
            }
            assert!(Instant::now() < deadline, "two sleeps never appeared under {root_pid}; saw {tree:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn pane_kill_reaps_a_child_that_left_the_process_group() {
        isolate_data_root();
        // `perl` calls `setsid()`, as Node does for `detached: true`: it leads a
        // new session and a new process group, so neither the pane's group
        // signal nor the hang-up can reach it. Only the walk, which finds it
        // through its parent `sh`, can.
        let pm = PtyManager::default();
        let (root_pid, mut held) = pm
            .register_command_for_test(
                39474,
                "sh",
                &["-c", "perl -MPOSIX -e 'POSIX::setsid() or die; sleep 300' & sleep 300"],
                false,
            )
            .expect("spawn the pane's tree on a pty");
        // Positive control: a perl process under the pane really did leave the
        // pane's process group. Read off the live tree each time, because a
        // platform's `perl` may be a launcher that starts the real one.
        // SAFETY: a plain syscall on a PID this test started.
        let root_pgid = unsafe { libc::getpgid(root_pid as libc::pid_t) };
        assert!(root_pgid > 0, "could not read the pane's process group");
        let deadline = Instant::now() + TREE_APPEARS;
        let tree = loop {
            let tree = wait_for_tree(root_pid, &[("perl", 1), ("sleep", 1)]);
            let escaped = tree.iter().any(|(pid, n, _)| {
                // SAFETY: a plain syscall on a PID this test started.
                let pgid = unsafe { libc::getpgid(*pid as libc::pid_t) };
                n.starts_with("perl") && pgid > 0 && pgid != root_pgid
            });
            if escaped {
                break tree;
            }
            assert!(Instant::now() < deadline, "no perl left the pane's process group; tree {tree:?}");
            std::thread::sleep(Duration::from_millis(50));
        };

        pm.kill(39474);
        let left = survivors_after(&tree, TREE_DIES);
        kill_survivors(&left);
        assert!(left.is_empty(), "these survived the pane's kill: {left:?} (tree {tree:?})");
        let deadline = Instant::now() + TREE_DIES;
        while held.root_exited() != Some(true) {
            assert!(Instant::now() < deadline, "the pane's root survived the kill");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
