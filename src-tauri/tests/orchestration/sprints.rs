//! The manager mailbox, sprints and grounding links, the board binding and whole-array write guards.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// #1161 slice M2 — the manager mailbox and the structural no-injection
// guarantee. See `docs/design/manager.md`.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Sprints (#1272) and typed grounding links (#1273) — one combined additive
// board-model revision. See docs/design/board-sprints-and-links.md.
// ---------------------------------------------------------------------------

/// A `sprint`-only patch, the shape most sprint edits take.
fn sprint_patch(sprint: u32) -> TaskPatch {
    TaskPatch { sprint: Some(sprint), ..Default::default() }
}

/// A `links`-only patch.
fn links_patch(links: Vec<TaskLink>) -> TaskPatch {
    TaskPatch { links: Some(links), ..Default::default() }
}

/// One link, spelled compactly.
fn link(link_type: &str, target: &str, label: Option<&str>) -> TaskLink {
    TaskLink {
        link_type: link_type.into(),
        target: target.into(),
        label: label.map(String::from),
    }
}

/// A `Task` literal carrying a sprint, for the pure `current_sprint` function.
fn sprinted(id: &str, status: &str, sprint: Option<u32>) -> Task {
    let mut t = linked(id, status, &[], &[]);
    t.sprint = sprint;
    t
}

/// `current_sprint` is derived, and the roll-over-is-explicit rule is the part
/// that has to be pinned: a BLOCKED row holds its sprint open.
#[test]
fn current_sprint_is_derived_and_a_blocked_row_holds_it_open() {
    // Lowest sprint on a non-done row.
    let board = vec![
        sprinted("t-1", "done", Some(1)),
        sprinted("t-2", "queued", Some(2)),
        sprinted("t-3", "queued", Some(3)),
    ];
    assert_eq!(current_sprint(&board), Some(2), "sprint 1 is fully done, so 2 is current");

    // None when unused — three distinct ways, all of which must read None.
    assert_eq!(current_sprint(&[]), None, "an empty board");
    assert_eq!(
        current_sprint(&[sprinted("t-1", "queued", None), sprinted("t-2", "blocked", None)]),
        None,
        "a board that runs no sprints"
    );
    assert_eq!(
        current_sprint(&[sprinted("t-1", "done", Some(1)), sprinted("t-2", "done", Some(2))]),
        None,
        "every sprint finished — None, not the highest number seen"
    );

    // THE LOAD-BEARING CASE (#1272): a blocked sprint-1 row HOLDS the sprint at
    // 1. A sprint completes only when its last open row LEAVES it, never
    // because the remaining work looked stuck — roll-over is always an
    // explicit, audited row write. If this ever reads 2, the board has silently
    // decided a sprint was over.
    let held = vec![
        sprinted("t-1", "done", Some(1)),
        sprinted("t-2", "blocked", Some(1)),
        sprinted("t-3", "queued", Some(2)),
    ];
    assert_eq!(current_sprint(&held), Some(1), "a blocked row keeps sprint 1 current");

    // EVERY non-done status holds it, not just `blocked` — and the set is read
    // off TASK_STATUSES rather than transcribed, so a status added later is
    // inside this claim automatically instead of silently outside it.
    let non_done: Vec<&str> = TASK_STATUSES.iter().copied().filter(|s| *s != "done").collect();
    assert_eq!(
        non_done.len(),
        TASK_STATUSES.len() - 1,
        "exactly one status (`done`) is expected to release a sprint"
    );
    for status in non_done {
        let b = vec![sprinted("t-1", status, Some(1)), sprinted("t-2", "queued", Some(2))];
        assert_eq!(current_sprint(&b), Some(1), "a row at {status} must hold sprint 1 current");
    }
    // `done` — and only `done` — releases it, matching `dep_satisfied`.
    let released = vec![sprinted("t-1", "done", Some(1)), sprinted("t-2", "queued", Some(2))];
    assert_eq!(current_sprint(&released), Some(2), "done releases the sprint");
}

/// SPRINT GATES NOTHING. `ready` is a projection of status + deps + ancestors'
/// deps, and no sprint value on any row may change it.
#[test]
fn ready_is_unchanged_by_every_sprint_value() {
    // A queued, dep-free row is ready whatever sprint it sits in — including
    // none, a low one, and one far ahead of the rest of the board.
    for sprint in [None, Some(1), Some(2), Some(99)] {
        let board = vec![sprinted("t-1", "queued", sprint)];
        assert!(task_ready(&board[0], &board), "sprint {sprint:?} must not gate readiness");
    }

    // And a row blocked by an unmet dep stays blocked whatever sprint it is in
    // — a sprint assignment can never RELEASE work either, which is the
    // direction that would actually be dangerous.
    for sprint in [None, Some(1), Some(99)] {
        let mut dep = linked("t-1", "queued", &[], &[]);
        dep.sprint = Some(1);
        let mut row = linked("t-2", "queued", &["t-1"], &[]);
        row.sprint = sprint;
        let board = vec![dep, row];
        assert!(
            !task_ready(&board[1], &board),
            "sprint {sprint:?} must not release a row whose dep is unmet"
        );
    }

    // The sprint the row is in vs. the board's current sprint: neither being
    // "the current sprint" nor being far ahead of it changes readiness.
    let board = vec![sprinted("t-1", "queued", Some(1)), sprinted("t-2", "queued", Some(9))];
    assert_eq!(current_sprint(&board), Some(1));
    assert!(task_ready(&board[1], &board), "a row outside the current sprint is still READY — sprint is a hint, not a gate");
}

/// `list_tasks` rows carry both fields (skipped when unused), the reply gains a
/// top-level `current_sprint`, and `get_task` carries both.
#[test]
fn list_and_get_carry_sprint_and_links_and_skip_them_when_unused() {
    let board = vec![
        {
            let mut t = linked("t-1", "queued", &[], &[]);
            t.sprint = Some(2);
            t.links = vec![link("requirement", "#1273", Some("the ask"))];
            t
        },
        linked("t-2", "queued", &[], &[]),
    ];
    let rows = board_summaries(&board);

    let row = serde_json::to_value(&rows[0]).unwrap();
    assert_eq!(row["sprint"], json!(2));
    assert_eq!(row["links"][0]["type"], json!("requirement"), "the wire spelling is `type`, not `link_type`");
    assert_eq!(row["links"][0]["target"], json!("#1273"));
    assert_eq!(row["links"][0]["label"], json!("the ask"));

    // A row using neither pays for neither.
    let plain = serde_json::to_value(&rows[1]).unwrap();
    assert!(
        plain.get("sprint").is_none() && plain.get("links").is_none(),
        "an unused sprint/links must be omitted entirely: {plain}"
    );

    // A label-less link omits the key rather than writing null.
    let one = vec![{
        let mut t = linked("t-3", "queued", &[], &[]);
        t.links = vec![link("doc", "README.md", None)];
        t
    }];
    let r = serde_json::to_value(&board_summaries(&one)[0]).unwrap();
    assert!(r["links"][0].get("label").is_none(), "an absent label is omitted, not null: {r}");

    // get_task's projection carries both — the AgentTaskView exhaustive
    // destructure is what forced them to be classified at all (#1160).
    let view = serde_json::to_value(agent_task_view(&board[0])).unwrap();
    assert_eq!(view["sprint"], json!(2), "get_task exposes the sprint");
    assert_eq!(view["links"][0]["type"], json!("requirement"), "get_task exposes the links");
    let plain_view = serde_json::to_value(agent_task_view(&board[1])).unwrap();
    assert!(
        plain_view.get("sprint").is_none() && plain_view.get("links").is_none(),
        "and skips both when unused: {plain_view}"
    );
}

// ---------------------------------------------------------------------------
// #1273 PR B: the board binding on `spawn_agent`, and the `Grounding` section
// it composes into a delegate's kickoff. See docs/design/board-sprints-and-links.md.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The stale-snapshot guard on whole-array board writes (#1349).
//
// `deps`, `related` and `links` all REPLACE, and the human's board composes each
// new array from the row it PAINTED — so an agent's concurrent write to the same
// arrays is discarded with no error anywhere. `link_etag` fingerprints exactly
// those three arrays; `expect_link_etag` refuses a write built on a stale one.
// See docs/design/board-sprints-and-links.md §16.
// ---------------------------------------------------------------------------

/// The token is FRAMED, not a concatenation. Four ways two different rows could
/// otherwise hash alike — and the second is the one a real board produces, since
/// moving an id between `deps` and `related` is an ordinary orchestrator edit.
#[test]
fn the_etag_frames_its_fields_so_different_arrays_cannot_collide() {
    let one = |deps: &[&str], related: &[&str], links: Vec<TaskLink>| {
        let mut t = linked("t-1", "queued", deps, related);
        t.links = links;
        link_etag(&t)
    };
    assert_ne!(
        one(&["ab"], &[], vec![]),
        one(&["a", "b"], &[], vec![]),
        "length-prefixing is what keeps one id and two concatenated ones apart"
    );
    assert_ne!(
        one(&["t-2"], &[], vec![]),
        one(&[], &["t-2"], vec![]),
        "the field NAME is mixed in, so moving an id from deps to related moves the token"
    );
    assert_ne!(
        one(&[], &[], vec![link("doc", "x.md", None)]),
        one(&[], &[], vec![link("doc", "x.md", Some(""))]),
        "an absent label and an empty one are different rows on the wire, so different tokens"
    );
    assert_ne!(
        one(&[], &[], vec![link("doc", "a.md", None), link("doc", "b.md", None)]),
        one(&[], &[], vec![link("doc", "b.md", None), link("doc", "a.md", None)]),
        "order IS the reading order, so a reorder is a change"
    );
    assert_eq!(
        one(&["t-2"], &["t-3"], vec![link("doc", "x.md", Some("g"))]),
        one(&["t-2"], &["t-3"], vec![link("doc", "x.md", Some("g"))]),
        "and the same arrays hash the same, or nothing above means anything"
    );
}

/// Every read surface carries the token, ALWAYS — including on a row with no
/// links at all, which is exactly the row a first link gets added to. An
/// omitted-when-empty key would leave the one caller that needs a value with
/// none.
#[test]
fn every_read_surface_carries_the_etag_even_on_a_linkless_row() {
    let bare = linked("t-1", "queued", &[], &[]);
    let mut rich = linked("t-2", "queued", &["t-1"], &[]);
    rich.links = vec![link("doc", "x.md", None)];

    let rows = board_summaries(&[bare.clone(), rich.clone()]);
    for (i, expect) in [(0usize, link_etag(&bare)), (1, link_etag(&rich))] {
        let row = serde_json::to_value(&rows[i]).unwrap();
        assert_eq!(
            row["link_etag"],
            json!(expect),
            "list_tasks row {i} must carry the token its own arrays produce: {row}"
        );
    }
    let view = serde_json::to_value(agent_task_view(&bare)).unwrap();
    assert_eq!(view["link_etag"], json!(link_etag(&bare)), "get_task carries it too: {view}");
    // The human board's read model: the Task's own fields, plus the token.
    let board = serde_json::to_value(board_task(rich.clone(), false)).unwrap();
    assert_eq!(board["link_etag"], json!(link_etag(&rich)));
    assert_eq!(board["id"], json!("t-2"), "the Task's own fields stay at the top level");
    assert_eq!(board["links"][0]["target"], json!("x.md"));
}

// ---------- #1317: the board's note bodies ride only for the rows asked for ----------
//
// `orch_tasks` is polled AND re-fired by every `orch-tasks-changed` event, for
// the whole board — which on a long-lived group is mostly history. The bodies
// are read in exactly one place (the list under an EXPANDED row) and dominate
// the payload; the badge everywhere else needs only a count.

fn noted(id: &str, texts: &[&str]) -> Task {
    let mut t = linked(id, "queued", &[], &[]);
    t.notes = texts.iter().enumerate().map(|(i, s)| note(i as u64 + 1, s)).collect();
    t
}

#[test]
fn a_board_row_carries_its_note_count_always_and_its_bodies_only_when_asked() {
    let row = noted("t-1", &["first note", "second note"]);

    let compact = serde_json::to_value(board_task(row.clone(), false)).unwrap();
    assert_eq!(compact["note_count"], json!(2), "the badge's number rides on every row");
    assert!(compact.get("notes").is_none(),
        "an unasked-for row must omit the key entirely, not answer an empty list: {compact}");
    // The prose is the payload this exists to drop — assert on the TEXT, so a
    // change that kept the bodies under some other key still fails here.
    assert!(!compact.to_string().contains("second note"),
        "no note body may appear anywhere on an unasked-for row: {compact}");

    let full = serde_json::to_value(board_task(row.clone(), true)).unwrap();
    assert_eq!(full["note_count"], json!(2), "the count is unchanged by asking for the bodies");
    assert_eq!(full["notes"].as_array().unwrap().len(), 2);
    assert_eq!(full["notes"][1]["text"], json!("second note"));

    // POSITIVE CONTROL for the absence above: the same projection, asked, does
    // carry it — so `notes` being missing is the flag doing its job and not
    // the field having quietly stopped existing.
    assert!(full.to_string().contains("second note"));
}

#[test]
fn asked_for_but_empty_is_a_different_answer_from_never_asked() {
    // The board renders an expanded row's conversation from `notes`. If a row
    // that was never fetched and a row with no notes looked the same on the
    // wire, an un-fetched row would render as one whose notes were deleted.
    let none = noted("t-1", &[]);
    let asked = serde_json::to_value(board_task(none.clone(), true)).unwrap();
    let unasked = serde_json::to_value(board_task(none, false)).unwrap();

    assert_eq!(asked["notes"], json!([]), "asked, and there are none");
    assert!(unasked.get("notes").is_none(), "never asked");
    assert_eq!(asked["note_count"], json!(0));
    assert_eq!(unasked["note_count"], json!(0));
}

