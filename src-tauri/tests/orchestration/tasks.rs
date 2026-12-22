//! The task board: list/notes caps, dependency links, hierarchy, the Agile ladder, readiness and archive.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ---------- task board ----------

pub(crate) fn patch(title: Option<&str>, status: Option<&str>, note: Option<&str>) -> TaskPatch {
    TaskPatch {
        title: title.map(String::from),
        status: status.map(String::from),
        note: note.map(String::from),
        ..Default::default()
    }
}

// ---------- #245: compact list_tasks + note cap ----------

pub(crate) fn note(ts_ms: u64, text: &str) -> TaskNote {
    TaskNote { ts_ms, author: "orch".into(), text: text.into() }
}

#[test]
fn task_summary_drops_notes_but_counts_them() {
    let t = Task {
        id: "t-1".into(),
        title: "Fix parser".into(),
        status: "in-progress".into(),
        issue: Some("#7".into()),
        pr: None,
        pr_base: None,
        assignee: Some("w-2".into()),
        session: Some("sess-1".into()),
        notes: vec![note(1, "a"), note(2, "b"), note(3, "c")],
        deps: vec![],
        related: vec![],
        parent: None,
        kind: None,
        sprint: None,
        links: vec![],
        demo_path: None,
        description: None,
        cleared_ms: None,
        updated_ms: 42,
    };
    let s = task_summary(&t, false, 0, 0);
    assert_eq!(s.id, "t-1");
    assert_eq!(s.title, "Fix parser");
    assert_eq!(s.status, "in-progress");
    assert_eq!(s.issue.as_deref(), Some("#7"));
    assert_eq!(s.assignee.as_deref(), Some("w-2"));
    assert_eq!(s.session.as_deref(), Some("sess-1"));
    assert_eq!(s.updated_ms, 42);
    assert_eq!(s.note_count, 3, "every note counts, even though the text is dropped");
    // The summary must serialize with no notes field at all — a caller reading
    // raw JSON (as an MCP client does) must never see note text.
    let v = serde_json::to_value(&s).unwrap();
    assert!(v.get("notes").is_none(), "TaskSummary must not carry a notes field");
}

#[test]
fn cap_task_notes_leaves_under_cap_history_untouched() {
    let notes = vec![note(1, "a"), note(2, "b"), note(3, "c")];
    let capped = cap_task_notes(notes.clone(), 20);
    assert_eq!(capped.len(), 3);
    assert_eq!(capped[0].text, "a", "no collapse below the cap");
}

#[test]
fn cap_task_notes_collapses_oldest_excess_into_one_placeholder() {
    // 25 notes capped at 5: keep the newest 4 verbatim + 1 placeholder = 5.
    let notes: Vec<TaskNote> = (1..=25).map(|i| note(i, &format!("note-{i}"))).collect();
    let capped = cap_task_notes(notes, 5);
    assert_eq!(capped.len(), 5, "collapsed history stays at exactly the cap");
    assert!(
        capped[0].text.contains("21 earlier notes collapsed"),
        "the placeholder names how many it swallowed: {}",
        capped[0].text
    );
    assert_eq!(capped[0].ts_ms, 1, "the placeholder is timestamped at the oldest note it swallowed");
    // The newest 4 real notes survive verbatim, oldest-of-the-kept first.
    assert_eq!(capped[1].text, "note-22");
    assert_eq!(capped[2].text, "note-23");
    assert_eq!(capped[3].text, "note-24");
    assert_eq!(capped[4].text, "note-25");
}

#[test]
fn cap_task_notes_zero_means_uncapped() {
    let notes: Vec<TaskNote> = (1..=25).map(|i| note(i, &format!("note-{i}"))).collect();
    let capped = cap_task_notes(notes.clone(), 0);
    assert_eq!(capped.len(), 25, "max=0 must not be read as \"drop everything\"");
}

#[test]
fn cap_task_notes_placeholder_count_accumulates_across_repeated_collapses() {
    // Review finding on #245: cap_task_notes runs once PER APPEND in the real
    // path (upsert_task calls it after every single note push), not once over
    // a big batch — so a placeholder from an earlier round routinely gets
    // swept into a later collapse. The reported count must accumulate the
    // TRUE total dropped over the task's lifetime, not reset to "how many
    // this round" (which, at steady state one-at-a-time, was always the same
    // small number no matter how much history had actually rolled off).
    let mut notes: Vec<TaskNote> = Vec::new();
    for i in 1..=30u64 {
        notes.push(note(i, &format!("note-{i}")));
        notes = cap_task_notes(notes, 20);
    }
    assert_eq!(notes.len(), 20);
    assert!(
        notes[0].text.contains("11 earlier notes collapsed"),
        "the true cumulative count (11 notes rolled off across repeated collapses) must survive, \
         not reset every round: {}",
        notes[0].text
    );
    assert_eq!(notes[0].ts_ms, 1, "the oldest timestamp is still the very first note ever dropped");
    // The newest max-1 real notes are kept verbatim regardless.
    assert_eq!(notes[1].text, "note-12");
    assert_eq!(notes.last().unwrap().text, "note-30");
}

// ---------- #865: list_tasks done-row cap ----------

/// A bare `TaskSummary` row for the pure `filter_done_rows` tests — no
/// registry, no clock, `updated_ms` set explicitly so "newest" is
/// unambiguous instead of racing the real wall clock.
fn done_row(id: &str, status: &str, updated_ms: u64) -> TaskSummary {
    TaskSummary {
        id: id.into(),
        title: format!("task {id}"),
        status: status.into(),
        issue: None,
        pr: None,
        pr_base: None,
        assignee: None,
        session: None,
        updated_ms,
        note_count: 0,
        deps: vec![],
        related: vec![],
        parent: None,
        kind: None,
        sprint: None,
        links: vec![],
        // #1349: derived per read, so the literal that stands in for one carries
        // the token an empty row produces. `filter_done_rows` never reads it.
        link_etag: link_etag(&linked(id, status, &[], &[])),
        children: 0,
        children_done: 0,
        ready: false,
    }
}

#[test]
fn filter_done_rows_keeps_newest_done_and_every_non_done_row_in_board_order() {
    // Five rows, three `done` at different `updated_ms`, capped at 2: only the
    // oldest `done` row (t-1) should be dropped, and every survivor — done or
    // not — must keep the board's own (priority) order, not be reshuffled.
    let rows = vec![
        done_row("t-1", "done", 10),
        done_row("t-2", "queued", 5),
        done_row("t-3", "done", 30),
        done_row("t-4", "done", 20),
        done_row("t-5", "in-progress", 1),
    ];
    let (kept, omitted) = filter_done_rows(rows, 2);
    assert_eq!(omitted, 1, "exactly the one done row beyond the cap is elided");
    let ids: Vec<&str> = kept.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids,
        ["t-2", "t-3", "t-4", "t-5"],
        "t-1 (oldest done, updated_ms 10) is dropped; every other row survives in board order"
    );
}

#[test]
fn filter_done_rows_breaks_updated_ms_ties_by_board_order() {
    // Review finding (#865): the tie-break comment claimed ties fall back to
    // board (priority) order, but no prior test had two `done` rows at the
    // SAME `updated_ms` straddling the cap — distinct values everywhere else
    // meant `updated_ms` alone always decided it, and the tie-break arm
    // (`.then(a.cmp(&b))`) was unwitnessed: flipping it to `b.cmp(&a)` would
    // have stayed green. Two `done` rows tie at 10; capped at 1, the EARLIER
    // one on the board (t-1) must be the one that survives.
    let rows = vec![done_row("t-1", "done", 10), done_row("t-2", "done", 10), done_row("t-3", "queued", 5)];
    let (kept, omitted) = filter_done_rows(rows, 1);
    assert_eq!(omitted, 1, "one of the two tied done rows is elided");
    let ids: Vec<&str> = kept.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["t-1", "t-3"], "t-1 wins the tie by board order; t-2 (same updated_ms, later position) is dropped");
}

#[test]
fn filter_done_rows_is_a_noop_at_or_under_the_cap() {
    let rows = vec![done_row("t-1", "done", 1), done_row("t-2", "done", 2), done_row("t-3", "queued", 3)];
    let (kept, omitted) = filter_done_rows(rows.clone(), 2);
    assert_eq!(omitted, 0, "exactly at the cap: nothing is elided");
    assert_eq!(kept.len(), 3);
    let (kept, omitted) = filter_done_rows(rows, 5);
    assert_eq!(omitted, 0, "under the cap: nothing is elided");
    assert_eq!(kept.len(), 3);
}

#[test]
fn filter_done_rows_never_touches_a_board_with_no_done_rows() {
    let rows = vec![done_row("t-1", "queued", 1), done_row("t-2", "in-progress", 2)];
    let (kept, omitted) = filter_done_rows(rows, 0);
    assert_eq!(omitted, 0);
    assert_eq!(kept.len(), 2, "a cap of 0 still never elides a non-done row");
}

/// One-paragraph shape check for a user-facing message (#1426 B2 shape; the
/// two leak forms are a `\n` plus indentation shipped from the source literal,
/// or a collapsed `\` continuation leaving a ten-space run with no `\n`).
/// Copied from tests/manager_lifecycle.rs so both suites pin the same shape.
pub(crate) fn is_one_paragraph(msg: &str) -> bool {
    !msg.contains('\n') && !msg.contains("          ")
}

fn assert_one_paragraph(what: &str, msg: &str) {
    assert!(
        is_one_paragraph(msg),
        "{what}: a refusal is one paragraph — the house idiom is a `\\` line \
         continuation, which strips the newline AND the indentation. This one \
         ships a hard break or leaked indentation: {msg:?}"
    );
}

// ---------- #582: dependency links, derived readiness, atomic claim ----------

/// A `deps`-only patch — the shape most link edits take.
fn deps_patch(deps: &[&str]) -> TaskPatch {
    TaskPatch { deps: Some(deps.iter().map(|s| s.to_string()).collect()), ..Default::default() }
}

/// A claim patch: `assignee` + `claim`, the way the orchestrator hands work out.
fn claim_patch(assignee: &str) -> TaskPatch {
    TaskPatch { assignee: Some(assignee.into()), claim: true, ..Default::default() }
}

/// A `Task` literal for the pure readiness functions — no registry, no files.
pub(crate) fn linked(id: &str, status: &str, deps: &[&str], related: &[&str]) -> Task {
    Task {
        id: id.into(),
        title: format!("task {id}"),
        status: status.into(),
        issue: None,
        pr: None,
        pr_base: None,
        assignee: None,
        session: None,
        notes: vec![],
        deps: deps.iter().map(|s| s.to_string()).collect(),
        related: related.iter().map(|s| s.to_string()).collect(),
        parent: None,
        kind: None,
        sprint: None,
        links: vec![],
        demo_path: None,
        description: None,
        cleared_ms: None,
        updated_ms: 0,
    }
}

// ---------- #581 slice A: the PR's base branch on the task record ----------

// ---------- #1091 slice B: demo_path ----------

// ---------- #3261: the row's plain-text description ----------

// ---------------------------------------------------------------------------
// #1152: "clear completed items" — the human's ARCHIVE action on their own
// board. The whole feature rests on it never being a delete, and on it never
// reaching into what agents read.
// ---------------------------------------------------------------------------

#[test]
fn readiness_counts_only_done_deps_and_ignores_related() {
    let board = vec![
        linked("t-1", "done", &[], &[]),
        linked("t-2", "pr", &[], &[]),
        linked("t-3", "queued", &["t-1"], &[]),
        linked("t-4", "queued", &["t-1", "t-2"], &[]),
        linked("t-5", "in-progress", &["t-1"], &[]),
        linked("t-6", "queued", &[], &["t-2"]),
        linked("t-7", "queued", &["t-404"], &[]),
    ];
    assert!(task_ready(&board[2], &board), "queued with every dep done = ready");
    assert!(
        !task_ready(&board[3], &board),
        "a dep at `pr` is NOT done — merged/accepted is the bar, so its dependent stays blocked"
    );
    assert_eq!(unmet_deps(&board[3], &board), ["t-2"], "only the unmet dep is named");
    assert!(!task_ready(&board[4], &board), "only a queued task can be ready");
    assert!(task_ready(&board[5], &board), "a related link never blocks");
    assert!(
        !task_ready(&board[6], &board),
        "an id naming no live task counts as UNMET — reading a typo as satisfied would silently unblock work"
    );

    // Every non-`done` status leaves a dependent blocked; `done` releases it.
    for status in ["queued", "in-progress", "review", "pr", "prototype", "human-testing", "blocked"] {
        let b = vec![linked("t-1", status, &[], &[]), linked("t-2", "queued", &["t-1"], &[])];
        assert!(!task_ready(&b[1], &b), "a dep sitting in {status} must not satisfy a dependency");
    }
    let b = vec![linked("t-1", "done", &[], &[]), linked("t-2", "queued", &["t-1"], &[])];
    assert!(task_ready(&b[1], &b), "done — and only done — releases it");
}

#[test]
fn list_rows_carry_link_ids_only_and_a_derived_ready() {
    let board = vec![linked("t-1", "done", &[], &[]), linked("t-2", "queued", &["t-1"], &["t-1"])];
    let rows = board_summaries(&board);
    assert!(rows[1].ready, "board context is what makes `ready` computable at all");

    let row = serde_json::to_value(&rows[1]).unwrap();
    assert_eq!(row["deps"], json!(["t-1"]), "ids only");
    assert_eq!(row["related"], json!(["t-1"]));
    assert_eq!(row["ready"], json!(true));
    // #245's size constraint: a link must never expand into the linked task.
    assert!(
        !row.to_string().contains("task t-1"),
        "a link must carry the id alone, never the linked task's title: {row}"
    );

    // A link-free row doesn't pay for the fields at all — but `ready` is always
    // present, because an absent flag would read as "unknown", not "false".
    let plain = serde_json::to_value(&rows[0]).unwrap();
    assert!(plain.get("deps").is_none() && plain.get("related").is_none(), "empty arrays are omitted: {plain}");
    assert_eq!(plain["ready"], json!(false));
}

// ---------- #958 slice A: task hierarchy (parent + advisory kind) ----------

/// A `parent`-only patch — the shape a reparent takes.
pub(crate) fn parent_patch(parent: &str) -> TaskPatch {
    TaskPatch { parent: Some(parent.into()), ..Default::default() }
}

/// A `Task` literal WITH hierarchy, for the pure board projections — no
/// registry, no files (the `linked` helper's companion).
fn kinded(id: &str, status: &str, kind: &str, parent: Option<&str>) -> Task {
    Task {
        kind: Some(kind.into()),
        parent: parent.map(String::from),
        ..linked(id, status, &[], &[])
    }
}

// ---------- #1156: the strict Agile ladder + kind-prefixed ids ----------

/// A create that names its level and its container in ONE call — the shape the
/// tool description teaches, and the only way to build a legal ladder.
fn create_at(title: &str, kind: &str, parent: Option<&str>) -> TaskPatch {
    TaskPatch {
        title: Some(title.into()),
        kind: Some(kind.into()),
        parent: parent.map(String::from),
        ..Default::default()
    }
}

/// A level-only patch — the shape a re-level takes. `""` is the clear.
fn kind_patch(kind: &str) -> TaskPatch {
    TaskPatch { kind: Some(kind.into()), ..Default::default() }
}

/// The whole ladder as a table, on this side.
///
/// This test does NOT pin the board's copy — it asserts the Rust table against
/// Rust literals, so what it catches is a rule edited without its own test.
/// The CROSS-LANGUAGE pin is `the board's ladder table is the backend's, read
/// out of the Rust source` (`test/taskboard.test.ts`), which reads the arms of
/// `ladder_rule` out of this file's source and compares them to the board's
/// table; that is the one that reddens when the two ladders part. Naming the
/// wrong one here was a review finding — a pair of same-shaped tests looks like
/// an equivalence and is not one.
#[test]
fn the_ladder_table_is_pinned_on_the_rust_side() {
    assert_eq!(ladder_rule(Some("epic")), LadderRule::TopLevelOnly);
    assert_eq!(ladder_rule(Some("feature")), LadderRule::Inside("epic"));
    assert_eq!(ladder_rule(Some("story")), LadderRule::Inside("feature"));
    assert_eq!(ladder_rule(Some("task")), LadderRule::Inside("story"));
    // The exemption, at the level of the rule itself.
    assert_eq!(ladder_rule(None), LadderRule::Exempt);
    assert_eq!(ladder_rule(Some("sprint")), LadderRule::Exempt);
    // Every level in the VOCABULARY has a place on the ladder, so adding a
    // fifth kind to `TASK_KINDS` without placing it reddens here rather than
    // shipping a level that is silently exempt from the rule it looks like it
    // should obey.
    for k in TASK_KINDS {
        assert_ne!(ladder_rule(Some(k)), LadderRule::Exempt, "{k} must have a place on the ladder");
    }
}

/// The `list_tasks` row projection (#958): container, level, and DIRECT child
/// counts derived in the same per-call board scan `ready` already uses — counts
/// only, never the child rows (#245).
#[test]
fn list_rows_carry_the_container_and_derived_child_counts() {
    let board = vec![
        kinded("t-1", "queued", "epic", None),
        kinded("t-2", "done", "story", Some("t-1")),
        kinded("t-3", "queued", "task", Some("t-1")),
        kinded("t-4", "queued", "task", Some("t-2")),
    ];
    let rows = board_summaries(&board);
    assert_eq!(rows[0].children, 2, "DIRECT children only — t-4 is a grandchild, not the epic's child");
    assert_eq!(rows[0].children_done, 1);

    let v = serde_json::to_value(&rows[0]).unwrap();
    assert_eq!(v["kind"], json!("epic"));
    assert_eq!(v["children"], json!(2));
    assert_eq!(v["children_done"], json!(1));
    assert!(v.get("parent").is_none(), "a root pays nothing for the field: {v}");
    // A count must never expand into the child row itself (#245's size rule,
    // which a tree shape is exactly what tempts an expansion of).
    assert!(!v.to_string().contains("task t-2"), "counts only, never the child's title: {v}");

    let leaf = serde_json::to_value(&rows[3]).unwrap();
    assert_eq!(leaf["parent"], json!("t-2"));
    assert!(leaf.get("children").is_none(), "a childless row pays nothing for the counts: {leaf}");

    // A container whose own status lags its children keeps its own status —
    // nothing here ever rolls up INTO `status` (the `ready` precedent: derived
    // at read time, never written back).
    assert_eq!(rows[1].status, "done");
    assert_eq!(rows[1].children, 1);
    assert_eq!(rows[1].children_done, 0, "a done container with an unfinished child says so");
}

// ---------- #958 slice R: readiness climbs the container chain ----------

/// A row is startable only when its own deps AND every container above it are
/// clear (#958 slice R). The failure direction is what made this worth
/// changing: a slice inside a feature that could not itself start used to
/// advertise itself as startable, so the board's answer to "what can begin
/// now" included work that could not begin.
#[test]
fn readiness_climbs_the_container_chain() {
    let board = vec![
        linked("t-1", "in-progress", &[], &[]),
        // The feature, waiting on t-1; the slice inside it declares no deps.
        Task { kind: Some("feature".into()), ..linked("feat", "queued", &["t-1"], &[]) },
        kinded("slice", "queued", "task", Some("feat")),
    ];
    assert!(unmet_deps(&board[2], &board).is_empty(), "a container is still not a dependency");
    assert_eq!(
        blocking_ancestor(&board[2], &board),
        Some("feat"),
        "the container it sits in is what is holding it"
    );
    assert!(!task_ready(&board[2], &board), "a slice whose feature is still waiting cannot start");
    assert!(!task_ready(&board[1], &board), "and the feature is blocked the ordinary way");

    // Finish what the feature was waiting on and BOTH become startable in the
    // same read — nothing was written to make that happen.
    let cleared: Vec<Task> =
        board.iter().map(|t| Task { status: if t.id == "t-1" { "done".into() } else { t.status.clone() }, ..t.clone() }).collect();
    assert_eq!(blocking_ancestor(&cleared[2], &cleared), None);
    assert!(task_ready(&cleared[2], &cleared) && task_ready(&cleared[1], &cleared));

    // The WHOLE chain, and the NEAREST blocker: one level of walking would miss
    // a grandparent's dep, and a caller that names the wrong row sends a human
    // to the wrong place.
    let deep = vec![
        linked("t-1", "queued", &[], &[]),
        linked("t-2", "queued", &[], &[]),
        Task { kind: Some("epic".into()), ..linked("epic", "queued", &["t-1"], &[]) },
        Task { parent: Some("epic".into()), ..linked("feat", "queued", &["t-2"], &[]) },
        kinded("slice", "queued", "task", Some("feat")),
    ];
    assert_eq!(blocking_ancestor(&deep[4], &deep), Some("feat"), "nearest first, not the root");
    let only_epic: Vec<Task> =
        deep.iter().map(|t| if t.id == "feat" { Task { deps: vec![], ..t.clone() } } else { t.clone() }).collect();
    assert_eq!(
        blocking_ancestor(&only_epic[4], &only_epic),
        Some("epic"),
        "two levels up still reaches the grandchild"
    );
    assert!(!board_summaries(&only_epic)[4].ready, "and the projected row says so");

    // Orthogonality survives: a row's OWN dep still blocks it regardless of
    // where it sits, and `related` still participates in nothing.
    let own = vec![
        linked("t-1", "queued", &[], &[]),
        kinded("feat", "queued", "feature", None),
        Task { parent: Some("feat".into()), ..linked("slice", "queued", &["t-1"], &["feat"]) },
    ];
    assert_eq!(blocking_ancestor(&own[2], &own), None, "nothing above it is waiting");
    assert!(!task_ready(&own[2], &own), "but its own dep is");
    assert_eq!(unmet_deps(&own[2], &own), ["t-1"]);
}

/// Only an ancestor's **deps** participate, never its `status` (#958 slice R).
/// `blocked` is the status for blockers OUTSIDE the board — it says nothing
/// about the work inside a container — and a feature at `in-progress` is the
/// normal state while its slices are the startable work. Reading either would
/// make a slice's readiness a function of how promptly someone maintains the
/// container row, where deps are the ordering primitive #582 defined.
///
/// Swept over `TASK_STATUSES` itself rather than a list written out here: a
/// ninth status added later must be covered by this sweep the day it lands, not
/// silently escape it (CLAUDE.md — a concrete list goes stale).
#[test]
fn an_ancestors_status_never_enters_readiness() {
    for status in TASK_STATUSES {
        let board = vec![
            kinded("feat", status, "feature", None),
            kinded("slice", "queued", "task", Some("feat")),
        ];
        assert_eq!(blocking_ancestor(&board[1], &board), None, "container at {status} blocks nothing");
        assert!(task_ready(&board[1], &board), "a child of a {status} container is startable");
    }
}

/// A hand-edited container tolerates rather than wedges (§5 of
/// docs/design/task-hierarchy.md) — the OPPOSITE direction from an unknown dep
/// id, which deliberately blocks. The asymmetry is the point: an unknown dep is
/// an ordering claim that cannot be verified, while an unknown container is a
/// row with no container at all, and blocking it forever would hide work with
/// nothing on the board explaining why.
#[test]
fn a_hand_edited_container_never_wedges_readiness() {
    let hand_edited = vec![
        kinded("t-1", "queued", "task", Some("t-404")),
        kinded("t-2", "queued", "task", Some("t-3")),
        kinded("t-3", "queued", "task", Some("t-2")),
        kinded("t-4", "queued", "task", Some("t-4")),
    ];
    let rows = board_summaries(&hand_edited);
    assert!(rows[0].ready, "an orphan parent blocks nothing — there is no container to wait on");
    assert!(rows[1].ready && rows[2].ready, "nor does a hand-edited container cycle");
    assert!(rows[3].ready, "nor a self-parent: its own deps are unmet_deps' answer, not this one's");
    assert_eq!(rows[1].children, 1, "the counts still answer, without walking into the loop");

    // A cycle whose member carries a REAL unmet dep still reports it, having
    // terminated on the repeat rather than spinning. (Termination, not
    // deduplication: a cycle that does not contain the start row re-scans its
    // entry member once — see `blocking_ancestor`'s doc.)
    let cyclic_but_blocked = vec![
        linked("t-0", "queued", &[], &[]),
        kinded("t-1", "queued", "task", Some("t-2")),
        Task { parent: Some("t-1".into()), ..linked("t-2", "queued", &["t-0"], &[]) },
    ];
    assert_eq!(blocking_ancestor(&cyclic_but_blocked[1], &cyclic_but_blocked), Some("t-2"));
    assert!(!task_ready(&cyclic_but_blocked[1], &cyclic_but_blocked));
}

// #475: `pre_trust_copilot_folder` is the I/O wrapper around `add_trusted_folder`
// above — it resolves a home directory, reads that home's real config.json, and
// (best-effort) writes it back. That resolve-read-write path had no test seam at
// all, so nothing ever exercised it; the tests below are what a seam is for.
//
// #502 round 3 folded the free entry point into `OrchRegistry::pre_trust_
// copilot_folder`, now the only one, so containment cannot be bypassed by
// calling the wrong one. These drive the method instead — semantics are
// unchanged for them: the thread-local seam is still consulted FIRST, so a
// fixtured home wins exactly as before, and which registry they go through
// is irrelevant to the path under test.

// ── #802: copilot's DOCUMENTED permission store ────────────────────────────
//
// `trustedFolders` in `config.json` is the pre-1.0.77 surface and appears in
// none of copilot's current reference pages: `config.json` is now described as
// automatically-managed application state whose user settings migrate to
// `settings.json`, while directory and tool grants are documented to live in
// `permissions-config.json`. These pin the grant loomux now writes there —
// including the MCP approval, which is the durable form of `--allow-tool
// loomux` and whose absence is exactly what #802 reported ("the CLI lists the
// loomux MCP server as available, but the agent has no permission to use its
// tools").

