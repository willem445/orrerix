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

/// The #582 byte-compat guarantee, EXTENDED to #1272/#1273: both new fields are
/// additive, so a board written before they existed loads unchanged, and a
/// board that uses neither never grows the keys on rewrite.
///
/// This test IS the migration story. There is no migration pass and none is
/// planned — the documented compat edge is an OLDER loomux reading a newer file
/// and dropping the unknown fields on its next write, which is only acceptable
/// while a board not using them is byte-identical either way.
#[test]
fn pre_1272_boards_load_unchanged_and_sprintless_linkless_boards_stay_that_way() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let path = reg.state_root().join(g.id.as_str()).join("tasks.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    // Exactly what loomux wrote before #1272/#1273 — no sprint key, no links key.
    fs::write(
        &path,
        r##"[
  {"id":"t-1","title":"Ship the parser","status":"done","issue":"#7","pr":null,"assignee":"w-2","session":null,"notes":[],"updated_ms":11},
  {"id":"t-2","title":"Wire it up","status":"queued","issue":null,"pr":null,"assignee":null,"session":null,"notes":[],"updated_ms":12}
]"##,
    )
    .unwrap();

    let tasks = reg.tasks(&g.id);
    assert_eq!(tasks.len(), 2, "a pre-#1272 board must still load — a parse failure reads as an EMPTY board");
    assert!(
        tasks.iter().all(|t| t.sprint.is_none() && t.links.is_empty()),
        "absent sprint/links deserialize to None/empty, not an error"
    );
    // The derived board-level answer on a board that never heard of sprints.
    assert_eq!(current_sprint(&tasks), None, "a sprintless board has no current sprint");

    // A rewrite must not GAIN either key — that is what keeps an older loomux
    // (and a human reading the file) seeing exactly what it saw before.
    reg.upsert_task(&g.id, "orch", Some("t-2"), patch(None, Some("in-progress"), None)).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("in-progress"), "the edit itself landed");
    assert!(!text.contains("\"sprint\""), "a sprintless board must not gain a sprint key:\n{text}");
    assert!(!text.contains("\"links\""), "...nor a links key:\n{text}");

    // POSITIVE CONTROL for the two assertions above. Both are absence-only,
    // and an absence passes just as well when the mechanism never ran — if
    // this serializer could not emit either key at all, or the write never
    // reached the file, the two `!contains` would be green over nothing.
    // So make the SAME board emit both, then take them away again.
    reg.upsert_task(
        &g.id,
        "orch",
        Some("t-2"),
        TaskPatch {
            sprint: Some(4),
            links: Some(vec![link("doc", "README.md", None)]),
            ..Default::default()
        },
    )
    .unwrap();
    let used = fs::read_to_string(&path).unwrap();
    let parsed: Value = serde_json::from_str(&used).unwrap();
    assert_eq!(
        parsed[1]["sprint"],
        json!(4),
        "the sprint key IS emittable on this board: {used}"
    );
    assert_eq!(
        parsed[1]["links"][0]["target"],
        json!("README.md"),
        "...and so is the links key: {used}"
    );

    // And clearing both returns the file to carrying neither — the round
    // trip, not just the initial state.
    reg.upsert_task(
        &g.id,
        "orch",
        Some("t-2"),
        TaskPatch { sprint: Some(0), links: Some(vec![]), ..Default::default() },
    )
    .unwrap();
    let cleared = fs::read_to_string(&path).unwrap();
    assert!(!cleared.contains("\"sprint\""), "cleared back to no key at all: {cleared}");
    assert!(!cleared.contains("\"links\""), "...for both: {cleared}");
}

/// Sprint set, clear-via-0, omit-untouched, and persistence across a reload.
///
/// REFUSALS ARE NOT HERE. Rejecting a negative, a fraction or a string happens
/// at the wire and is pinned by
/// `wrong_typed_sprint_and_link_args_are_refused_not_silently_dropped`; this
/// test only exercises values that are legal to store.
#[test]
fn sprint_writes_set_clear_and_survive_a_reload() {
    let (reg, _d) = test_registry();
    let gid = board_with(&reg, &["a", "b"]);

    let t = reg.upsert_task(&gid, "orch", Some("t-1"), sprint_patch(3)).unwrap();
    assert_eq!(t.sprint, Some(3), "an integer >= 1 assigns");

    // Omitting the field leaves it alone — the #582 untouched rule.
    let t = reg.upsert_task(&gid, "orch", Some("t-1"), patch(None, None, Some("unrelated"))).unwrap();
    assert_eq!(t.sprint, Some(3), "a patch that omits sprint must not clear it");

    // ZERO is the clear, not an invalid sprint: the numeric counterpart of the
    // empty string on `pr`/`kind`.
    let t = reg.upsert_task(&gid, "orch", Some("t-1"), sprint_patch(0)).unwrap();
    assert_eq!(t.sprint, None, "0 clears the row back to the backlog");

    // Non-contiguous and not-starting-at-1 are both legal: there is no
    // board-level invariant about which numbers are in use.
    reg.upsert_task(&gid, "orch", Some("t-1"), sprint_patch(7)).unwrap();
    reg.upsert_task(&gid, "orch", Some("t-2"), sprint_patch(42)).unwrap();

    // Survives a restart — it is stored on the row, not derived.
    let reg2 = relaunch_registry(&reg.state_root());
    let tasks = reg2.tasks(&gid);
    assert_eq!(tasks[0].sprint, Some(7));
    assert_eq!(tasks[1].sprint, Some(42));
    assert_eq!(current_sprint(&tasks), Some(7));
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

/// Link writes: replace / untouched / clear, the closed vocabulary, the caps,
/// and the board-task misuse guard.
#[test]
fn link_writes_are_validated_normalized_and_replace_wholesale() {
    let (reg, _d) = test_registry();
    let gid = board_with(&reg, &["a", "b"]);

    let ok = reg
        .upsert_task(
            &gid,
            "orch",
            Some("t-1"),
            links_patch(vec![
                link("requirement", "#1272", Some("the sprint ask")),
                link("design-note", "docs/design/board-sprints-and-links.md", None),
            ]),
        )
        .unwrap();
    assert_eq!(ok.links.len(), 2);
    assert_eq!(ok.links[0].link_type, "requirement");
    assert_eq!(ok.links[0].target, "#1272");
    assert_eq!(ok.links[0].label.as_deref(), Some("the sprint ask"));
    assert_eq!(ok.links[1].label, None, "a link may carry no label");

    // Omit = untouched; [] = clear. The #582 array rule, unchanged.
    let t = reg.upsert_task(&gid, "orch", Some("t-1"), patch(None, None, Some("unrelated"))).unwrap();
    assert_eq!(t.links.len(), 2, "a patch that omits links must not clear them");
    let t = reg.upsert_task(&gid, "orch", Some("t-1"), links_patch(vec![])).unwrap();
    assert!(t.links.is_empty(), "[] clears the array");

    // Closed vocabulary, validated like `status`/`kind`.
    let err = reg
        .upsert_task(&gid, "orch", Some("t-1"), links_patch(vec![link("blueprint", "#1", None)]))
        .unwrap_err();
    assert!(err.contains("blueprint"), "the rejection names the bad type: {err}");
    assert!(err.contains("requirement"), "...and lists the vocabulary: {err}");

    // Empty and oversize targets.
    let err = reg
        .upsert_task(&gid, "orch", Some("t-1"), links_patch(vec![link("doc", "   ", None)]))
        .unwrap_err();
    assert!(err.contains("non-empty target"), "an empty target is refused: {err}");
    let long = "x".repeat(513);
    let err = reg
        .upsert_task(&gid, "orch", Some("t-1"), links_patch(vec![link("doc", &long, None)]))
        .unwrap_err();
    assert!(err.contains("too long"), "an oversize target is refused: {err}");
    let long_label = "y".repeat(121);
    let err = reg
        .upsert_task(&gid, "orch", Some("t-1"), links_patch(vec![link("doc", "README.md", Some(&long_label))]))
        .unwrap_err();
    assert!(err.contains("label too long"), "an oversize label is refused: {err}");

    // Over the per-task cap.
    let many: Vec<TaskLink> = (0..33).map(|i| link("link", &format!("#{i}"), None)).collect();
    let err = reg.upsert_task(&gid, "orch", Some("t-1"), links_patch(many)).unwrap_err();
    assert!(err.contains("too many links"), "the cap is enforced: {err}");

    // Nothing a rejection touched was written. Asserted against a KNOWN-GOOD
    // value rather than `is_empty()`: an emptiness check passes just as well
    // if the writes never happened at all, where a surviving prior value can
    // only be green if the board really was left alone (CLAUDE.md, #1209).
    let keeper = vec![link("spec", "#999", Some("survivor"))];
    reg.upsert_task(&gid, "orch", Some("t-1"), links_patch(keeper)).unwrap();
    for bad in [
        vec![link("blueprint", "#1", None)],
        vec![link("doc", "   ", None)],
        vec![link("doc", &"x".repeat(513), None)],
    ] {
        assert!(reg.upsert_task(&gid, "orch", Some("t-1"), links_patch(bad)).is_err());
    }
    let after = reg.get_task(&gid, "t-1").unwrap();
    assert_eq!(after.links.len(), 1, "the prior value is still there");
    assert_eq!(after.links[0].target, "#999", "a refused link write leaves the board EXACTLY as it was");
    assert_eq!(after.links[0].label.as_deref(), Some("survivor"));

    // Back to empty for the normalization checks below.
    reg.upsert_task(&gid, "orch", Some("t-1"), links_patch(vec![])).unwrap();

    // Normalization: trim, and an empty label stores as ABSENT rather than "".
    let t = reg
        .upsert_task(&gid, "orch", Some("t-1"), links_patch(vec![link("spec", "  README.md  ", Some("  "))]))
        .unwrap();
    assert_eq!(t.links[0].target, "README.md", "target is trimmed");
    assert_eq!(t.links[0].label, None, "a blank label is stored as absent, one spelling for 'no label'");
}

/// The misuse guard: a `links` target naming a live task on THIS board is
/// refused, and the error TEACHES — it names `deps`/`related`, which is what
/// the caller actually wanted.
#[test]
fn a_links_target_naming_a_live_board_task_is_refused_and_names_deps_related() {
    let (reg, _d) = test_registry();
    let gid = board_with(&reg, &["a", "b"]);

    let err = reg
        .upsert_task(&gid, "orch", Some("t-1"), links_patch(vec![link("link", "t-2", None)]))
        .unwrap_err();
    assert!(err.contains("t-2"), "the rejection names the offending target: {err}");
    assert!(err.contains("deps"), "the error points at `deps`: {err}");
    assert!(err.contains("related"), "...and at `related`: {err}");

    // A self-reference is the same mistake and is refused by the same rule —
    // no separate self-link check is needed, because the row is on the board.
    let err = reg
        .upsert_task(&gid, "orch", Some("t-1"), links_patch(vec![link("link", "t-1", None)]))
        .unwrap_err();
    assert!(err.contains("t-1"), "a self-referencing link target is refused too: {err}");

    // A target that merely LOOKS like a task id but names no live task is
    // fine: links are external, and this guard is about steering a real
    // misuse, not about reserving a string shape.
    let t = reg
        .upsert_task(&gid, "orch", Some("t-1"), links_patch(vec![link("link", "t-404", None)]))
        .unwrap();
    assert_eq!(t.links[0].target, "t-404", "an id-shaped target naming nothing is not the misuse this guards");

    // And a link is NOT stripped when the task it accidentally names is later
    // deleted — `links` is deliberately outside the #582 delete-strip, because
    // an external target that coincidentally looks like a task id still points
    // where it always pointed.
    //
    // The deleted id must be EXACTLY this link's target, or the assertion is
    // unfailable: a target the delete never names survives under every
    // implementation, including one that strips `links` symmetrically with
    // `deps`/`related`. Getting there takes two steps, because the misuse
    // guard above refuses a link written at a LIVE task — so point the link at
    // an id that does not exist yet, THEN bring it into existence.
    reg.upsert_task(&gid, "orch", Some("t-1"), links_patch(vec![link("doc", "t-3", None)])).unwrap();
    let born = reg.upsert_task(&gid, "orch", None, patch(Some("transient"), None, None)).unwrap();
    assert_eq!(
        born.id,
        "t-3",
        "this fixture needs the new row to be the id linked above — if the minting rule changed, \
         re-point the link rather than relaxing the assertion below"
    );
    reg.delete_task(&gid, "orch", &born.id).unwrap();
    let t = reg.get_task(&gid, "t-1").unwrap();
    assert_eq!(t.links.len(), 1, "a delete does not touch grounding links");
    assert_eq!(
        t.links[0].target,
        "t-3",
        "the deleted id was EXACTLY this target and the link still survived — `links` is outside \
         the delete-strip, which is what lets the misuse guard stay advisory"
    );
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

/// The MCP surface end to end: the strict parsers refuse wrong-typed values
/// rather than silently dropping them, the write lands, and the `list_tasks`
/// reply carries the derived `current_sprint`.
#[test]
fn sprint_and_links_round_trip_through_the_mcp_shim() {
    let (reg, _d, co, cw) = setup_mcp();
    let call = |c: &Caller, args: Value| {
        dispatch(&reg, c, "tools/call", &json!({ "name": "upsert_task", "arguments": args })).unwrap()
    };
    let text_of = |r: &Value| r["content"][0]["text"].as_str().unwrap_or_default().to_string();
    call(&co, json!({ "title": "migrate schema" }));
    call(&co, json!({ "title": "consume schema" }));

    // Both fields parse and land in one call.
    let ok = call(
        &co,
        json!({
            "id": "t-1",
            "sprint": 2,
            "links": [
                { "type": "requirement", "target": "#1272", "label": "the sprint ask" },
                { "type": "doc", "target": "docs/orchestration.md" }
            ]
        }),
    );
    assert_eq!(ok["isError"], false, "the write should land: {}", text_of(&ok));
    let t = reg.get_task(&co.group, "t-1").unwrap();
    assert_eq!(t.sprint, Some(2));
    assert_eq!(t.links.len(), 2);
    assert_eq!(t.links[0].link_type, "requirement");
    assert_eq!(t.links[1].label, None, "a link may carry no label");

    // list_tasks — readable by ANY role — carries both on the row and the
    // derived current_sprint at the top level.
    let listed = dispatch(&reg, &cw, "tools/call", &json!({ "name": "list_tasks", "arguments": {} })).unwrap();
    let rows = text_of(&listed);
    assert!(rows.contains(r#""sprint":2"#), "compact rows carry the sprint: {rows}");
    assert!(rows.contains(r#""type":"requirement""#), "...and the links, spelled `type` on the wire: {rows}");
    assert!(rows.contains(r#""current_sprint":2"#), "the reply carries the derived current sprint: {rows}");

    // The key is ALWAYS present, so "no sprints" never has to be told apart
    // from "the field is missing" — the `wip` precedent.
    call(&co, json!({ "id": "t-1", "sprint": 0 }));
    let listed = dispatch(&reg, &cw, "tools/call", &json!({ "name": "list_tasks", "arguments": {} })).unwrap();
    let rows = text_of(&listed);
    assert!(rows.contains(r#""current_sprint":null"#), "null when no open row carries a sprint: {rows}");
    assert!(!rows.contains(r#""sprint":0"#), "0 is the clear — it is never stored: {rows}");

    // A registry rejection surfaces as a tool error WITH the reason.
    let misuse = call(&co, json!({ "id": "t-1", "links": [{ "type": "link", "target": "t-2" }] }));
    assert_eq!(misuse["isError"], true);
    let msg = text_of(&misuse);
    assert!(msg.contains("deps"), "the teaching error survives the shim: {msg}");
    assert!(msg.contains("related"), "...naming both board-link fields: {msg}");
}

/// Wrong-typed sprint/links args are REFUSED, not silently dropped — the same
/// call `parent`/`kind` made, for the same reason: a caller told the write
/// worked while the board disagrees is the worse failure of the two.
#[test]
fn wrong_typed_sprint_and_link_args_are_refused_not_silently_dropped() {
    let (reg, _d, co, _cw) = setup_mcp();
    let call = |args: Value| {
        dispatch(&reg, &co, "tools/call", &json!({ "name": "upsert_task", "arguments": args })).unwrap()
    };
    call(json!({ "title": "a" }));

    for v in [json!(-1), json!(1.5), json!("3"), json!(true), json!([1])] {
        assert_eq!(
            call(json!({ "id": "t-1", "sprint": v }))["isError"],
            true,
            "sprint {v} must be refused, not dropped"
        );
    }
    // Positive control: the field is writable on this row right now, so the
    // `is_none` above is the refusals working and not the row being
    // unreachable (CLAUDE.md, #1209).
    assert!(reg.get_task(&co.group, "t-1").unwrap().sprint.is_none(), "no refused write landed");
    assert_eq!(call(json!({ "id": "t-1", "sprint": 5 }))["isError"], false, "...and a GOOD value does land");
    assert_eq!(reg.get_task(&co.group, "t-1").unwrap().sprint, Some(5));

    // Zero is NOT wrong-typed — it is the documented clear, and must pass the
    // parser to reach the registry.
    assert_eq!(call(json!({ "id": "t-1", "sprint": 0 }))["isError"], false, "0 is the clear, not a type error");

    for v in [
        json!("#1"),                                            // not an array
        json!([1]),                                             // not an object
        json!(["#1"]),                                          // a bare string is not a link
        json!([{ "target": "#1" }]),                            // missing type
        json!([{ "type": "doc" }]),                             // missing target
        json!([{ "type": "doc", "target": "#1", "label": 7 }]), // non-string label
    ] {
        assert_eq!(call(json!({ "id": "t-1", "links": v }))["isError"], true, "links {v} must be refused");
    }
    assert!(reg.get_task(&co.group, "t-1").unwrap().links.is_empty(), "no refused link write landed");
    // Same positive control for the array.
    assert_eq!(
        call(json!({ "id": "t-1", "links": [{ "type": "doc", "target": "README.md" }] }))["isError"],
        false,
        "...and a WELL-FORMED links array does land"
    );
    assert_eq!(reg.get_task(&co.group, "t-1").unwrap().links.len(), 1);
}

/// The tool schema has to ADMIT the clear it documents — the same guard
/// `the_upsert_task_schema_admits_the_kind_clear_it_documents` applies to
/// `kind`'s empty string. A schema whose `minimum` excluded 0 would make the
/// documented affordance unreachable for a client that enforces the schema.
#[test]
fn the_upsert_task_schema_admits_the_sprint_clear_it_documents() {
    let (reg, _d, co, _cw) = setup_mcp();
    let listed = dispatch(&reg, &co, "tools/list", &json!({})).unwrap();
    let tools = listed["tools"].as_array().expect("tools array");
    let upsert = tools
        .iter()
        .find(|t| t["name"] == json!("upsert_task"))
        .expect("upsert_task is listed for an orchestrator");

    let sprint = &upsert["inputSchema"]["properties"]["sprint"];
    assert_eq!(sprint["type"], json!("integer"), "an integer, so 1.5 is refused by the schema too");
    assert_eq!(
        sprint["minimum"],
        json!(0),
        "minimum must be 0, not 1: 0 is the CLEAR, and a client enforcing the schema could \
         otherwise never reach the affordance the description documents"
    );
    let desc = sprint["description"].as_str().unwrap_or_default();
    assert!(desc.contains("CLEARS"), "the description documents the clear: {desc}");

    let links = &upsert["inputSchema"]["properties"]["links"];
    assert_eq!(links["type"], json!("array"));
    let vocab = links["items"]["properties"]["type"]["enum"].as_array().expect("a closed type vocabulary");
    let vocab: Vec<&str> = vocab.iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(
        vocab,
        TASK_LINK_TYPES.to_vec(),
        "the schema's vocabulary must BE the backend's TASK_LINK_TYPES, not a copy that can drift"
    );

    // The CAPS are advertised in two places on this tool — `maxItems` and the
    // prose description — and both were literals while only the vocabulary was
    // pinned. Raising MAX_TASK_LINKS would then leave the schema promising the
    // old cap with nothing red, which is the same drift the enum check exists
    // to prevent. Pin all three against the consts themselves.
    assert_eq!(
        links["maxItems"],
        json!(MAX_TASK_LINKS),
        "the schema's maxItems must BE MAX_TASK_LINKS"
    );
    let ldesc = links["description"].as_str().unwrap_or_default();
    for (label, n) in [
        ("links", MAX_TASK_LINKS),
        ("target", MAX_TASK_LINK_TARGET),
        ("label", MAX_TASK_LINK_LABEL),
    ] {
        assert!(
            ldesc.contains(&n.to_string()),
            "the description must state the live {label} cap ({n}), or it teaches a cap the \
             backend no longer enforces: {ldesc}"
        );
    }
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

/// The issue's own interleaving, end to end: the board paints a row with two
/// links, the orchestrator adds a third through MCP, and the human clicks ✕ on
/// entry 0 of the two they can see.
///
/// The human's write is composed from the SNAPSHOT — a two-element list minus
/// index 0 — which is exactly what the board sends. Guarded, it is refused and
/// the agent's link survives; the sibling test below is the same interleaving
/// unguarded, and is what makes this one's assertions non-vacuous.
#[test]
fn a_stale_link_etag_refuses_the_write_and_the_agents_link_survives() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let t = reg
        .upsert_task(&g.id, "orch", None, patch(Some("Ship the parser"), None, None))
        .unwrap();
    let painted = vec![
        link("requirement", "#1349", Some("the ask")),
        link("design-note", "docs/design/board-sprints-and-links.md", None),
    ];
    reg.upsert_task(&g.id, "orch", Some(&t.id), links_patch(painted.clone())).unwrap();

    // What the human's board read, and rendered its two ✕ buttons from.
    let snapshot = reg.tasks(&g.id).into_iter().find(|x| x.id == t.id).unwrap();
    let etag = link_etag(&snapshot);

    // ...and then the orchestrator adds a third link the human never saw.
    let mut agent_links = painted.clone();
    agent_links.push(link("test-case", "src-tauri/tests/orchestration.rs", None));
    reg.upsert_task(&g.id, "orch", Some(&t.id), links_patch(agent_links)).unwrap();

    // The click: the whole array as painted, minus index 0.
    let err = reg
        .upsert_task_by_human(
            &g.id,
            "human",
            Some(&t.id),
            TaskPatch {
                links: Some(painted[1..].to_vec()),
                expect_link_etag: Some(etag.clone()),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(
        err.starts_with(STALE_LINK_ETAG_PREFIX),
        "the refusal must open with the prefix the board matches on, so it can tell this \
         from a cycle or a cap and re-read instead of just toasting: {err}"
    );
    assert!(err.contains(&etag), "the error names the token the caller sent: {err}");

    let after = reg.tasks(&g.id).into_iter().find(|x| x.id == t.id).unwrap();
    assert_eq!(
        after.links.len(),
        3,
        "NOTHING was written: the agent's third link is still there, and so is the entry the \
         human meant to remove — a refusal leaves the board exactly as it was"
    );
    assert_eq!(after.links[2].target, "src-tauri/tests/orchestration.rs");
}

/// The same interleaving with NO token — today's behaviour, kept working on
/// purpose (every agent that replaces an array from a read it just made is
/// unaffected by #1349), and the positive control for the test above: it proves
/// the interleaving really does destroy the agent's link, so the refusal is
/// preventing a loss rather than passing over an already-safe write.
#[test]
fn an_unguarded_replace_still_lands_and_still_drops_the_concurrent_write() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let t = reg.upsert_task(&g.id, "orch", None, patch(Some("Ship it"), None, None)).unwrap();
    let painted = vec![link("requirement", "#1349", None), link("doc", "docs/x.md", None)];
    reg.upsert_task(&g.id, "orch", Some(&t.id), links_patch(painted.clone())).unwrap();

    let mut agent_links = painted.clone();
    agent_links.push(link("test-case", "tests/t.rs", None));
    reg.upsert_task(&g.id, "orch", Some(&t.id), links_patch(agent_links)).unwrap();

    // No `expect_link_etag` — the pre-#1349 call, byte for byte.
    reg.upsert_task_by_human(&g.id, "human", Some(&t.id), links_patch(painted[1..].to_vec()))
        .unwrap();

    let after = reg.tasks(&g.id).into_iter().find(|x| x.id == t.id).unwrap();
    assert_eq!(
        after.links.len(),
        1,
        "unguarded, the stale replace lands whole — the agent's third link is GONE, which is \
         the loss #1349 exists to close and the reason the guard is worth having"
    );
    assert_eq!(after.links[0].target, "docs/x.md");
}

/// The other half of the control: a token that still MATCHES must let the write
/// through untouched. Without this the refusal could be refusing everything.
#[test]
fn a_matching_link_etag_lets_the_write_through() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let t = reg.upsert_task(&g.id, "orch", None, patch(Some("Ship it"), None, None)).unwrap();
    let painted = vec![link("requirement", "#1349", None), link("doc", "docs/x.md", None)];
    reg.upsert_task(&g.id, "orch", Some(&t.id), links_patch(painted.clone())).unwrap();

    let etag = link_etag(&reg.tasks(&g.id).into_iter().find(|x| x.id == t.id).unwrap());
    reg.upsert_task_by_human(
        &g.id,
        "human",
        Some(&t.id),
        TaskPatch {
            links: Some(painted[1..].to_vec()),
            expect_link_etag: Some(etag),
            ..Default::default()
        },
    )
    .unwrap();

    let after = reg.tasks(&g.id).into_iter().find(|x| x.id == t.id).unwrap();
    assert_eq!(after.links.len(), 1, "nothing moved under it, so the removal lands");
    assert_eq!(after.links[0].target, "docs/x.md");
}

/// ONE mechanism for all three arrays, not one per array. A `deps` edit and a
/// `related` edit each invalidate a pending `links` write, because all three are
/// replaced wholesale from the same painted row and a separate token per array
/// would be three guards to keep in step.
#[test]
fn the_etag_covers_deps_and_related_and_not_only_links() {
    for field in ["deps", "related"] {
        let (reg, _d) = test_registry();
        let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
        let a = reg.upsert_task(&g.id, "orch", None, patch(Some("A"), None, None)).unwrap();
        let b = reg.upsert_task(&g.id, "orch", None, patch(Some("B"), None, None)).unwrap();
        reg.upsert_task(&g.id, "orch", Some(&a.id), links_patch(vec![link("doc", "x.md", None)]))
            .unwrap();

        let etag = link_etag(&reg.tasks(&g.id).into_iter().find(|x| x.id == a.id).unwrap());
        // The concurrent write touches a DIFFERENT array from the one the human
        // is editing.
        let moved = if field == "deps" {
            TaskPatch { deps: Some(vec![b.id.clone()]), ..Default::default() }
        } else {
            TaskPatch { related: Some(vec![b.id.clone()]), ..Default::default() }
        };
        reg.upsert_task(&g.id, "orch", Some(&a.id), moved).unwrap();

        let err = reg
            .upsert_task_by_human(
                &g.id,
                "human",
                Some(&a.id),
                TaskPatch {
                    links: Some(vec![]),
                    expect_link_etag: Some(etag),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(
            err.starts_with(STALE_LINK_ETAG_PREFIX),
            "a concurrent {field} write must invalidate a pending links write — one token \
             covers all three arrays: {err}"
        );
        let after = reg.tasks(&g.id).into_iter().find(|x| x.id == a.id).unwrap();
        assert_eq!(after.links.len(), 1, "and nothing was written");
    }
}

/// The BOUND on over-refusal, and the reason the token is not `updated_ms` and
/// not a hash of the whole row (§16).
///
/// A worker appending a progress note to the row the human is part-way through
/// editing is routine — it is the most active rows that get both — and refusing
/// the human's click for it would be a spurious failure on exactly the boards
/// this feature is for. The token covers what a replace DESTROYS and nothing
/// else, so a note, a status flip and an assignee write all leave it valid.
#[test]
fn a_note_or_status_write_leaves_a_pending_array_edit_valid() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let t = reg.upsert_task(&g.id, "orch", None, patch(Some("Ship it"), None, None)).unwrap();
    reg.upsert_task(&g.id, "orch", Some(&t.id), links_patch(vec![link("doc", "x.md", None)]))
        .unwrap();
    let etag = link_etag(&reg.tasks(&g.id).into_iter().find(|x| x.id == t.id).unwrap());

    reg.upsert_task(&g.id, "orch", Some(&t.id), patch(None, Some("in-progress"), Some("on it")))
        .unwrap();
    reg.upsert_task(
        &g.id,
        "orch",
        Some(&t.id),
        TaskPatch { assignee: Some("w-9".into()), sprint: Some(3), ..Default::default() },
    )
    .unwrap();

    let fresh = reg.tasks(&g.id).into_iter().find(|x| x.id == t.id).unwrap();
    assert_eq!(
        link_etag(&fresh),
        etag,
        "the row moved — status, note, assignee and sprint all changed — but none of the three \
         replace-wholesale arrays did, so the human's pending link edit is still valid"
    );
    reg.upsert_task_by_human(
        &g.id,
        "human",
        Some(&t.id),
        TaskPatch { links: Some(vec![]), expect_link_etag: Some(etag), ..Default::default() },
    )
    .expect("...and the write lands");
}

/// DERIVED, not stored — so there is no bump site anyone can forget. Deleting a
/// linked task strips its id out of every survivor's `deps` in the same write
/// (`strip_deleted_links`), a path that has never heard of #1349, and the
/// survivor's token moves anyway because it is a function of the row's content.
///
/// A stored counter is what this test would fail against: `delete_task` would
/// have to remember to increment it on the rows it edited, and the guard would
/// be silently inert exactly there.
#[test]
fn a_delete_that_strips_a_dep_moves_the_survivors_etag() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let a = reg.upsert_task(&g.id, "orch", None, patch(Some("A"), None, None)).unwrap();
    let b = reg.upsert_task(&g.id, "orch", None, patch(Some("B"), None, None)).unwrap();
    reg.upsert_task(
        &g.id,
        "orch",
        Some(&b.id),
        TaskPatch { deps: Some(vec![a.id.clone()]), ..Default::default() },
    )
    .unwrap();

    let before = link_etag(&reg.tasks(&g.id).into_iter().find(|x| x.id == b.id).unwrap());
    reg.delete_task(&g.id, "human", &a.id).unwrap();
    let after_row = reg.tasks(&g.id).into_iter().find(|x| x.id == b.id).unwrap();
    assert!(after_row.deps.is_empty(), "the delete stripped the dep, as it always did");
    assert_ne!(
        link_etag(&after_row),
        before,
        "a path that never heard of the guard still moved the token, because the token is \
         derived from the arrays rather than incremented by whoever remembers to"
    );
}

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

/// A row this call is CREATING has no prior arrays, so a token can only be a
/// caller mistake — refused where they can see it rather than ignored, the
/// position `claim` already takes for the same reason.
#[test]
fn expect_link_etag_on_a_create_is_refused() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let err = reg
        .upsert_task(
            &g.id,
            "orch",
            None,
            TaskPatch {
                title: Some("New".into()),
                expect_link_etag: Some("0000000000000000".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(err.contains("expect_link_etag"), "the error names the argument: {err}");
    assert!(reg.tasks(&g.id).is_empty(), "and no row was created");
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

/// DERIVED means `tasks.json` gains no key — the additive promise #1272/#1273
/// made, kept here too. A stored token would appear on every row of a file
/// humans read and diff, and an older loomux would carry it forward stale.
#[test]
fn the_etag_is_never_written_to_the_board_file() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let t = reg.upsert_task(&g.id, "orch", None, patch(Some("Ship it"), None, None)).unwrap();
    reg.upsert_task(&g.id, "orch", Some(&t.id), links_patch(vec![link("doc", "x.md", None)]))
        .unwrap();
    let text =
        fs::read_to_string(reg.state_root().join(g.id.as_str()).join("tasks.json")).unwrap();
    assert!(text.contains("\"links\""), "positive control: the row really did gain its links");
    assert!(
        !text.contains("link_etag"),
        "the token is derived per read and must never be persisted:\n{text}"
    );
}

/// The MCP arm carries it, and carries it STRICTLY: a wrong-typed guard silently
/// dropped would tell the caller their guarded write landed when it was in fact
/// unguarded — the worst failure this particular argument has.
#[test]
fn the_mcp_upsert_task_arm_honours_and_type_checks_the_guard() {
    let (reg, _d, co, _cw) = setup_mcp();
    let g = co.group.clone();
    let made = dispatch(
        &reg,
        &co,
        "tools/call",
        &json!({ "name": "upsert_task", "arguments": { "title": "Ship it" } }),
    )
    .unwrap();
    let id =
        made["content"][0]["text"].as_str().unwrap().split_whitespace().next().unwrap().to_string();
    reg.upsert_task(&g, "orch", Some(&id), links_patch(vec![link("doc", "x.md", None)]))
        .unwrap();
    let etag = link_etag(&reg.tasks(&g).into_iter().find(|x| x.id == id).unwrap());

    // A number where a string belongs is refused, not ignored.
    let typed = dispatch(
        &reg,
        &co,
        "tools/call",
        &json!({ "name": "upsert_task", "arguments": { "id": id, "links": [], "expect_link_etag": 7 } }),
    )
    .unwrap();
    let typed_text = typed["content"][0]["text"].as_str().unwrap();
    assert_eq!(typed["isError"], true, "a mistyped guard is an error, never a silent drop");
    assert!(typed_text.contains("expect_link_etag"), "...and names itself: {typed_text}");
    assert_eq!(
        reg.tasks(&g).into_iter().find(|x| x.id == id).unwrap().links.len(),
        1,
        "and wrote nothing"
    );

    // A stale one refuses; the matching one lands. Both through the tool, not
    // the registry: the argument has to be wired, not merely to exist.
    let stale = dispatch(
        &reg,
        &co,
        "tools/call",
        &json!({ "name": "upsert_task", "arguments": { "id": id, "links": [], "expect_link_etag": "0000000000000000" } }),
    )
    .unwrap();
    assert_eq!(stale["isError"], true);
    assert!(
        stale["content"][0]["text"].as_str().unwrap().starts_with(STALE_LINK_ETAG_PREFIX),
        "{stale}"
    );
    dispatch(
        &reg,
        &co,
        "tools/call",
        &json!({ "name": "upsert_task", "arguments": { "id": id, "links": [], "expect_link_etag": etag } }),
    )
    .unwrap();
    assert!(
        reg.tasks(&g).into_iter().find(|x| x.id == id).unwrap().links.is_empty(),
        "the matching token let the clear through"
    );
}

#[test]
fn the_audit_marker_prefilter_is_a_superset_test_and_never_the_decision() {
    // #1592 streams the audit log instead of slurping both generations into one
    // String, and skips any line that does not carry the `agent-spawn` marker
    // before handing it to serde_json. That prefilter is only sound as a
    // SUPERSET test: the `action` comparison must still be what decides.
    //
    // Both halves are asserted because they fail in opposite directions. If the
    // prefilter is too narrow, the spawn row vanishes and a real session stops
    // resolving; if it becomes the decision, any line mentioning the marker
    // mints a phantom agent record.
    let dir = tempfile::tempdir().unwrap();
    let reg = relaunch_registry(dir.path());
    reg.set_port(45999);
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let sid = w.session_id.unwrap();

    // A non-spawn row whose DETAIL carries the marker verbatim, and which names
    // a session and an agent nothing ever spawned. Nothing but the `action`
    // comparison can tell it from the real spawn row.
    let decoy = "99999999-9999-4999-8999-999999999999";
    reg.audit(
        &g.id,
        "orrerix",
        "note",
        json!({
            "text": "the agent-spawn path was taken",
            "session": decoy,
            "role": "worker",
            "agent": "w-99",
        }),
    );

    // Force the answer to come from the AUDIT rather than the roster: with
    // `agents.json` gone, `merged_records` has only the backfill left, so the
    // positive half below is evidence the streamed parse ran at all rather than
    // evidence the roster survived. Without this the spawn row resolves from
    // the roster and the assertion passes over an untouched audit path.
    let gdir = reg.state_root().join(g.id.as_str());
    std::fs::remove_file(gdir.join("agents.json")).unwrap();

    let seen: Vec<String> =
        reg.session_roles().into_iter().map(|r| r.session_id).collect();
    assert!(
        seen.contains(&sid),
        "the real spawn row must survive the prefilter, read back from the audit alone"
    );
    assert!(
        !seen.iter().any(|s| s == decoy),
        "a line that merely CONTAINS the marker is not an agent-spawn — the prefilter is a superset test, and `action` is what decides"
    );
}
