//! The descendant walk behind pane teardown (#3947).
//!
//! A pane must take every process it started with it when it closes. On
//! Windows the pane's Job Object does not hold every descendant (an agent CLI
//! can start outside it), and on Unix a child can leave the pane's process
//! group. So the host walks the process table down from the pane's root and
//! signals what it finds. This module is that walk, as a pure function over a
//! process table: no I/O and no clock, so every rule is unit-tested here. The
//! OS layers that read the table and send the signals are in
//! `src-tauri/src/treekill.rs`. See `docs/design/job-object-teardown.md`.
//!
//! # Why a creation time, and not only a parent PID
//!
//! A PID is reused after its process dies, and Windows never reparents: a
//! process keeps the PID of a parent that died long ago. A walk on parent PID
//! alone can therefore adopt a stranger. Two rules stop that:
//!
//! 1. A process is a child of a tree member only if it was created at or after
//!    that member. A process older than the member cannot be its child.
//! 2. If the parent's PID now names a DIFFERENT live process, and that process
//!    was created at or before the candidate, the candidate belongs to the
//!    newer process, not to the member. This is the case where the member died,
//!    its PID was reused, and the new owner started a child.
//!
//! The host gives creation times through a lookup closure, not in the table,
//! so it pays for a time only on a process whose parent PID matches a member.

use std::collections::{HashMap, HashSet, VecDeque};

/// One row of the OS process table: a PID and the PID its process names as its
/// parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcEntry {
    pub pid: u32,
    pub ppid: u32,
}

/// A process the walk has proven to belong to the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Member {
    pub pid: u32,
    /// The creation time the walk read for this process. The host compares it
    /// again before it signals the PID, so that a PID reused after the walk is
    /// not signalled.
    pub created: u64,
    /// Levels below the nearest known process: 1 for a direct child.
    pub depth: u32,
}

/// The walk stops after this many members. A real pane tree has tens of
/// processes; the cap only bounds the work if the table is pathological.
pub const MAX_MEMBERS: usize = 4096;

/// Every descendant of the `known` processes found in `table`, parents before
/// children.
///
/// `known` is `(pid, created)` for processes already in the tree: the root,
/// and on a second pass the members found before. They are never returned. A
/// known process does not need to be alive or in `table`; a dead root still
/// owns the children it started, as long as the caller pins its PID (an open
/// process handle on Windows, an unreaped child on Unix) or checks it.
///
/// `created(pid)` returns the creation time of the process that holds `pid`
/// NOW, or `None` if it is gone or cannot be read. A candidate whose time
/// cannot be read is skipped: the walk cannot prove it belongs to the tree.
/// Times only have to be comparable with each other and with the times in
/// `known`.
pub fn descendants(
    known: &[(u32, u64)],
    table: &[ProcEntry],
    mut created: impl FnMut(u32) -> Option<u64>,
) -> Vec<Member> {
    // Read each PID's time at most once, whoever asks.
    let mut times: HashMap<u32, Option<u64>> = HashMap::new();
    let mut time_of = |pid: u32| -> Option<u64> { *times.entry(pid).or_insert_with(|| created(pid)) };

    let live: HashSet<u32> = table.iter().map(|e| e.pid).collect();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for e in table {
        // PID 0 is the idle process on Windows and the swapper on Unix; it is
        // its own parent on Windows. Neither is ever a child of a pane.
        if e.pid == 0 || e.pid == e.ppid {
            continue;
        }
        children.entry(e.ppid).or_default().push(e.pid);
    }

    // `owner` maps a PID to the creation time of the tree process that holds it.
    let mut owner: HashMap<u32, u64> = HashMap::new();
    let mut queue: VecDeque<(u32, u32)> = VecDeque::new();
    for &(pid, at) in known {
        owner.insert(pid, at);
        queue.push_back((pid, 0));
    }

    let mut found: Vec<Member> = Vec::new();
    while let Some((parent, depth)) = queue.pop_front() {
        let Some(&parent_at) = owner.get(&parent) else { continue };
        let Some(kids) = children.get(&parent) else { continue };
        // Rule 2's input: is the parent's PID still held by the member, or by a
        // newer process? Asked once per parent, and only if something names it.
        let reused_at = if live.contains(&parent) {
            match time_of(parent) {
                Some(now) if now != parent_at => Some(now),
                _ => None,
            }
        } else {
            None
        };
        for &pid in kids {
            if found.len() >= MAX_MEMBERS {
                return found;
            }
            if owner.contains_key(&pid) {
                continue;
            }
            let Some(at) = time_of(pid) else { continue };
            // Rule 1: older than the member, so not its child.
            if at < parent_at {
                continue;
            }
            // Rule 2: the PID's newer owner was there first.
            if matches!(reused_at, Some(newer) if newer <= at) {
                continue;
            }
            owner.insert(pid, at);
            found.push(Member { pid, created: at, depth: depth + 1 });
            queue.push_back((pid, depth + 1));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(pid: u32, ppid: u32) -> ProcEntry {
        ProcEntry { pid, ppid }
    }

    fn times(t: &[(u32, u64)]) -> impl FnMut(u32) -> Option<u64> + '_ {
        move |pid| t.iter().find(|(p, _)| *p == pid).map(|(_, at)| *at)
    }

    fn pids(m: &[Member]) -> Vec<u32> {
        m.iter().map(|m| m.pid).collect()
    }

    #[test]
    fn a_whole_tree_is_found_parents_first() {
        // root 10 -> 11 -> 12 -> 13, and 10 -> 14. 50 is unrelated.
        let table = [e(10, 1), e(11, 10), e(12, 11), e(13, 12), e(14, 10), e(50, 1)];
        let t = [(10, 100), (11, 101), (12, 102), (13, 103), (14, 104), (50, 90)];
        let found = descendants(&[(10, 100)], &table, times(&t));
        assert_eq!(pids(&found), vec![11, 14, 12, 13]);
        let depth: Vec<u32> = found.iter().map(|m| m.depth).collect();
        assert_eq!(depth, vec![1, 1, 2, 3]);
        assert!(!pids(&found).contains(&10), "the root is known, so it is never returned");
    }

    #[test]
    fn a_process_older_than_its_named_parent_is_not_adopted() {
        // 20 names 10 as its parent but predates the root: it is the child of an
        // earlier process that held PID 10. Its own child goes with it.
        let table = [e(10, 1), e(11, 10), e(20, 10), e(21, 20)];
        let t = [(10, 100), (11, 101), (20, 50), (21, 120)];
        let found = descendants(&[(10, 100)], &table, times(&t));
        assert_eq!(pids(&found), vec![11]);
    }

    #[test]
    fn the_creation_time_guard_is_inclusive() {
        // Coarse clocks (Unix start times are in seconds) give a parent and its
        // child the same time. Equal is a child.
        let table = [e(10, 1), e(11, 10)];
        let t = [(10, 100), (11, 100)];
        assert_eq!(pids(&descendants(&[(10, 100)], &table, times(&t))), vec![11]);
    }

    #[test]
    fn a_reused_parent_pid_does_not_hand_its_new_children_to_the_tree() {
        // Member 11 (born 101) died; PID 11 now belongs to a stranger born 200.
        // 30 (born 150) is the member's child: it predates the stranger. 31 (born
        // 250) is the stranger's child, although it is newer than the member too.
        let table = [e(10, 1), e(11, 5), e(30, 11), e(31, 11)];
        let t = [(10, 100), (11, 200), (30, 150), (31, 250)];
        let found = descendants(&[(10, 100), (11, 101)], &table, times(&t));
        assert_eq!(pids(&found), vec![30]);
    }

    #[test]
    fn a_dead_root_still_owns_the_children_it_started() {
        // The root is not in the table (it exited); its child is still running.
        let table = [e(11, 10), e(12, 11)];
        let t = [(11, 101), (12, 102)];
        assert_eq!(pids(&descendants(&[(10, 100)], &table, times(&t))), vec![11, 12]);
    }

    #[test]
    fn a_process_whose_time_cannot_be_read_is_skipped_with_its_subtree() {
        let table = [e(10, 1), e(11, 10), e(12, 11), e(13, 10)];
        let t = [(10, 100), (12, 102), (13, 103)];
        assert_eq!(pids(&descendants(&[(10, 100)], &table, times(&t))), vec![13]);
    }

    #[test]
    fn a_second_pass_returns_only_what_the_first_did_not() {
        let table = [e(10, 1), e(11, 10), e(12, 11), e(13, 11)];
        let t = [(10, 100), (11, 101), (12, 102), (13, 103)];
        let found = descendants(&[(10, 100), (11, 101), (12, 102)], &table, times(&t));
        assert_eq!(pids(&found), vec![13]);
    }

    #[test]
    fn a_pid_cycle_and_pid_zero_terminate() {
        // 0 names itself (the Windows idle process); 11 and 12 name each other.
        // Equal times would let the cycle through rule 1, so the walk must stop on
        // its own.
        let table = [e(0, 0), e(10, 0), e(11, 12), e(12, 11), e(13, 10)];
        let t = [(0, 0), (10, 100), (11, 100), (12, 100), (13, 100)];
        let found = descendants(&[(10, 100)], &table, times(&t));
        assert_eq!(pids(&found), vec![13]);
        let from_cycle = descendants(&[(11, 100)], &table, times(&t));
        assert_eq!(pids(&from_cycle), vec![12]);
    }

    #[test]
    fn each_time_is_read_once() {
        let table = [e(10, 1), e(11, 10), e(12, 11), e(13, 11)];
        let mut reads: Vec<u32> = Vec::new();
        let found = descendants(&[(10, 100)], &table, |pid| {
            reads.push(pid);
            // The root reads back its own known time, so it is not a reused PID.
            Some(if pid == 10 { 100 } else { 100 + pid as u64 })
        });
        assert_eq!(found.len(), 3);
        let mut sorted = reads.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), reads.len(), "a PID's time was read twice: {reads:?}");
        assert!(!reads.contains(&1), "a process no member names as parent is never read");
    }
}
