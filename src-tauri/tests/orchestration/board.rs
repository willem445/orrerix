//! Board WIP limits and needs-you item resolution.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// Board WIP limits (#1175 / #1170 A2)
//
// Appended as one block rather than folded in beside the other board tests:
// #1156 is in flight on this same file, and a contiguous tail is the shape that
// rebases cleanly. The fixtures below deliberately do NOT reuse `board_with`,
// which creates its group on a fake repo with plain `rails()` — no
// `advanced_orchestrator`, no workflow file — so every cap would read as "the
// repo declares nothing" and every assertion here would pass against a feature
// that had never run. That is the trap `repo_with_resources` documents for the
// lock suite, and it is the same one here.
// ---------------------------------------------------------------------------


// ═══════════════════════════════════════════════════════════════════════════
// The needs-you MCP surface (#1151 slice B)
//
// Slice A built the record; these are the three tools an agent reaches it
// through, and the one it does not. The property tested hardest is the same
// one the question registry's sweep pins for answering: **every agent may
// raise, no agent may ever resolve** — because resolving is the human saying
// they have looked, and an agent that could say it for them would be
// certifying a look that never happened.
// ═══════════════════════════════════════════════════════════════════════════

/// A group with an orchestrator and a worker, MCP callers for both, and one
/// board row that is **not** demo-gated.
///
/// The status matters: `in-progress` keeps slice A's lifecycle hook out of
/// these tests entirely, so every item that exists in one is an item a TOOL
/// asked for. A `prototype` row here would auto-raise a demo item on setup and
/// quietly supply half of what several of these tests are asserting.
fn setup_needs_you_mcp() -> (OrchRegistry, tempfile::TempDir, GroupId, Caller, Caller, String, String)
{
    let (reg, dir) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let orch = reg.spawn_agent(&g.id, Role::Orchestrator, "orch", "", false, None).unwrap();
    let worker = reg.spawn_agent(&g.id, Role::Worker, "w", "task", false, None).unwrap();
    let co = reg.resolve_token(&orch.token).unwrap();
    let cw = reg.resolve_token(&worker.token).unwrap();
    let t = reg
        .upsert_task(&g.id, &orch.id, None, patch(Some("A live row"), Some("in-progress"), None))
        .unwrap();
    (reg, dir, g.id, co, cw, orch.id, t.id)
}

#[test]
fn request_attention_registers_an_item_and_answers_the_caller_immediately() {
    let (reg, _d, g, co, _cw, orch_id, task) = setup_needs_you_mcp();

    let out = q_call(&reg, &co, "request_attention", json!({
        "kind": "feedback",
        "text": "  Does the empty state read as broken or as calm?  ",
        "task": task.as_str(),
        "urgency": "high",
    }));
    assert_eq!(out["isError"], false, "{}", q_text(&out));

    // The reply leads with the id (it is what a board note cites) and then says
    // the one thing that decides what this agent does next.
    let text = q_text(&out);
    assert!(text.starts_with("n-1 registered"), "reply must lead with the id: {text}");
    assert!(text.contains("DO NOT WAIT"), "the reply must say not to block: {text}");
    assert!(
        text.contains("cannot resolve it"),
        "…and must say the one thing this tool does NOT buy: {text}"
    );

    let items = reg.needs_you(&g).expect("needs-you.json readable");
    assert_eq!(items.len(), 1);
    let i = &items[0];
    assert_eq!(i.id, "n-1");
    assert_eq!(i.kind, needsyou::Kind::Feedback);
    assert_eq!(i.raiser, orch_id, "the raiser is recorded, not inferred");
    assert_eq!(i.text, "Does the empty state read as broken or as calm?", "text is trimmed");
    assert_eq!(i.task.as_deref(), Some(task.as_str()));
    assert_eq!(i.urgency, needsyou::Urgency::High);
    assert_eq!(i.status, needsyou::Status::Open);
    assert!(i.created_ms > 0, "an item is stamped when it is raised");
    assert!(i.resolved_ms.is_none() && i.resolved_by.is_none() && i.resolution.is_none());

    let log = reg.audit_log(&g);
    let opened = audit_of(&log, "needs-you-open");
    assert_eq!(opened.len(), 1, "the raise is audited");
    assert_eq!(opened[0].detail["id"], "n-1");
    assert_eq!(opened[0].actor, orch_id);
}

/// **A deduped raise must say that the caller's words were thrown away.**
///
/// Parking a board row already raises its demo item (slice A's hook), and
/// `needsyou::admit` deliberately returns the EXISTING row for a second demo
/// raise on the same task rather than a duplicate. That is right for the queue
/// and invisible in a bare id: the row that comes back carries the *board's*
/// generic wording, and the ask the orchestrator actually wrote is gone. So the
/// reply branches on `Raised::fresh`, which is the only reason that bit is
/// returned at all.
#[test]
fn raising_a_demo_for_an_already_parked_task_returns_the_existing_item_and_says_so() {
    let (reg, _d, g, co, _cw, orch_id, task) = setup_needs_you_mcp();
    // Park it — the hook raises the demo item, with the board's own wording.
    reg.upsert_task(&g, &orch_id, Some(&task), patch(None, Some("prototype"), None)).unwrap();
    let before = reg.needs_you(&g).unwrap();
    assert_eq!(before.len(), 1, "parking raised exactly one item: {before:?}");
    assert_eq!(before[0].kind, needsyou::Kind::Demo);
    let board_text = before[0].text.clone();

    let out = q_call(&reg, &co, "request_attention", json!({
        "kind": "demo",
        "text": "specifically: does the empty state read as broken?",
        "task": task.as_str(),
    }));
    assert_eq!(out["isError"], false, "a deduped raise is not an error: {}", q_text(&out));
    let text = q_text(&out);
    assert!(text.starts_with("n-1 was ALREADY OPEN"), "the reply names the existing row: {text}");
    assert!(text.contains(&task), "…and the task it is about: {text}");
    assert!(
        text.contains("NOT recorded"),
        "the caller must be TOLD its text was dropped, not left to infer it: {text}"
    );
    assert!(
        text.contains("feedback"),
        "…and pointed at the tool that would have carried the ask: {text}"
    );

    // One row, still the board's wording, and no second audit line: a dedupe is
    // not a second open.
    let after = reg.needs_you(&g).unwrap();
    assert_eq!(after.len(), 1, "no duplicate row: {after:?}");
    assert_eq!(after[0].text, board_text, "the EXISTING text stands");
    assert_eq!(
        audit_of(&reg.audit_log(&g), "needs-you-open").len(),
        1,
        "the dedupe is not audited as a second raise"
    );
}

/// **The write tools refuse a delegate at the DISPATCH gate**, and the read
/// tool is deliberately not.
///
/// The role-filtered listing is cosmetic — a tool omitted from a listing is
/// still callable by name — so what matters is that a worker's *call* is
/// refused. `list_needs_you` is shared on purpose, and for one reason more than
/// `list_questions` has: the human's panel unions the two registries, so a
/// delegate able to read only half of what is waiting on the human would be
/// reasoning about a queue the human does not see.
#[test]
fn the_needs_you_write_tools_refuse_a_delegate_and_the_dispatch_check_is_the_gate() {
    let (reg, _d, g, co, cw, _orch, task) = setup_needs_you_mcp();
    q_call(&reg, &co, "request_attention", json!({ "kind": "feedback", "text": "A or B?" }));

    for (name, args) in [
        ("request_attention", json!({ "kind": "feedback", "text": "a worker's ask", "task": task.as_str() })),
        ("withdraw_attention", json!({ "id": "n-1" })),
    ] {
        let denied = q_call(&reg, &cw, name, args);
        assert_eq!(denied["isError"], true, "{name} must refuse a worker at dispatch");
        assert!(
            q_text(&denied).contains("orchestrator-only"),
            "{name}'s refusal must say why: {}",
            q_text(&denied)
        );
    }
    // The refused calls changed nothing: no second item, and n-1 is intact.
    let items = reg.needs_you(&g).unwrap();
    assert_eq!(items.len(), 1, "a refused raise must not register an item");
    assert_eq!(items[0].status, needsyou::Status::Open, "a refused withdraw must not settle one");

    // The read tool IS shared.
    let listed = q_call(&reg, &cw, "list_needs_you", json!({}));
    assert_eq!(listed["isError"], false, "list_needs_you is the shared read tier");
    let body: Value = serde_json::from_str(&q_text(&listed)).unwrap();
    assert_eq!(body["items"][0]["id"], "n-1");
    assert_eq!(body["omitted_resolved"], 0);

    // …and the cosmetic half: the orchestrator sees all three, a worker sees
    // only the read.
    let orch_names = tool_names(&reg, &co);
    let worker_names = tool_names(&reg, &cw);
    for name in ["request_attention", "withdraw_attention"] {
        assert!(orch_names.contains(&name.to_string()), "orchestrator must SEE {name}");
        assert!(!worker_names.contains(&name.to_string()), "a worker must not be offered {name}");
    }
    for names in [&orch_names, &worker_names] {
        assert!(names.contains(&"list_needs_you".to_string()), "both roles read items");
    }
}

/// **`request_attention` refuses a `task` that is not on the board, and that
/// check lives here rather than in the registry.**
///
/// `needsyou::validate_raise` is pure and board-blind, and says in its own doc
/// that the existence check belongs at this entry point: for the board hook the
/// check would have nothing to catch, and for an agent it catches an id that
/// leaves the human a card joined to nothing — and, for a `demo`, an item the
/// board can never settle, since the auto-resolve filters `is_open_demo_for` and
/// so fires only for a demo item and only on a real row's transition. A
/// `feedback` item is never auto-resolved whatever its task, which is why the
/// check is justified by the LINK rather than by the settle alone.
#[test]
fn request_attention_refuses_a_phantom_task_a_bad_kind_and_a_demo_with_no_row() {
    let (reg, _d, g, co, _cw, _orch, task) = setup_needs_you_mcp();

    let phantom = q_call(&reg, &co, "request_attention", json!({
        "kind": "demo", "text": "go look", "task": "t-999",
    }));
    assert_eq!(phantom["isError"], true, "a task that is not on the board is refused");
    assert!(
        q_text(&phantom).contains("t-999"),
        "…BY NAME, so a caller that mistyped can see which string was wrong: {}",
        q_text(&phantom)
    );

    // A demo with nothing linked — `validate_raise`'s own refusal, reached
    // through the tool so the arm is shown to pass it through rather than
    // silently defaulting a task in.
    let unlinked =
        q_call(&reg, &co, "request_attention", json!({ "kind": "demo", "text": "go look" }));
    assert_eq!(unlinked["isError"], true, "a demo item needs a task");
    assert!(q_text(&unlinked).contains("demo item needs a task"), "{}", q_text(&unlinked));

    // An unrecognized kind is an ERROR, never a defaulted one: a caller that
    // wrote "demos" meant a demo, and filing it as feedback silently changes
    // what the human is being asked to do.
    let bad = q_call(&reg, &co, "request_attention", json!({ "kind": "demos", "text": "x" }));
    assert_eq!(bad["isError"], true, "an unknown kind is refused, not defaulted");
    assert!(q_text(&bad).contains("unknown kind"), "{}", q_text(&bad));
    let bad_urgency = q_call(&reg, &co, "request_attention", json!({
        "kind": "feedback", "text": "x", "urgency": "urgent",
    }));
    assert_eq!(bad_urgency["isError"], true, "…and so is an unknown urgency");

    // NOTHING was registered by any of the four.
    assert!(reg.needs_you(&g).unwrap().is_empty(), "a refused raise writes no row");

    // POSITIVE CONTROL: the same call with the real row succeeds, so the four
    // refusals above are about their inputs and not about the tool being dead.
    let ok = q_call(&reg, &co, "request_attention", json!({
        "kind": "demo", "text": "go look", "task": task.as_str(),
    }));
    assert_eq!(ok["isError"], false, "{}", q_text(&ok));
    assert_eq!(reg.needs_you(&g).unwrap().len(), 1);
}

/// Withdrawal is a settle, never a delete, and it is visibly not the human's
/// acknowledgement — driven through the tool, since slice A pinned the registry
/// method and this is the arm that reaches it.
#[test]
fn withdraw_attention_settles_the_row_and_never_passes_for_a_human_look() {
    let (reg, _d, g, co, _cw, orch_id, _task) = setup_needs_you_mcp();
    q_call(&reg, &co, "request_attention", json!({
        "kind": "feedback", "text": "overtaken by events",
    }));

    let out = q_call(&reg, &co, "withdraw_attention", json!({ "id": "n-1" }));
    assert_eq!(out["isError"], false, "{}", q_text(&out));
    assert!(q_text(&out).starts_with("n-1 withdrawn"), "{}", q_text(&out));
    assert!(
        q_text(&out).contains("never mistaken"),
        "the reply must say what a withdrawal is NOT: {}",
        q_text(&out)
    );

    let items = reg.needs_you(&g).unwrap();
    assert_eq!(items.len(), 1, "a withdrawal keeps the row");
    assert_eq!(items[0].status, needsyou::Status::Resolved);
    let expected_tag = format!("withdrawn:{orch_id}");
    assert_eq!(
        items[0].resolved_by.as_deref(),
        Some(expected_tag.as_str()),
        "a withdrawal names who took it back and is never spelled `webview`"
    );
    assert!(items[0].resolution.is_none(), "and puts no words in the human's mouth");

    // Neither an already-settled row nor an id this group does not have.
    for (id, why) in [("n-1", "already resolved"), ("n-99", "unknown needs-you item")] {
        let denied = q_call(&reg, &co, "withdraw_attention", json!({ "id": id }));
        assert_eq!(denied["isError"], true, "{id} must be refused");
        assert!(q_text(&denied).contains(why), "{id}: {}", q_text(&denied));
    }
}

/// **The agent-facing list is a projection, and the human's close-out note is
/// not in it.**
///
/// `needsyou::AgentItem` withholds `resolution` deliberately: the note is
/// delivered, sanitized, into the ORCHESTRATOR's own pane, which is the surface
/// it was written for — but this read is SHARED with every delegate, and a note
/// the human typed to their orchestrator is not thereby addressed to the whole
/// fleet. `had_resolution` carries the one bit an agent needs, so it can ask
/// rather than invent. This is the assertion that notices the day someone
/// swaps the projection for the stored struct.
#[test]
fn list_needs_you_shows_the_projection_and_never_the_humans_close_out_note() {
    let (reg, _d, g, co, cw, _orch, task) = setup_needs_you_mcp();
    q_call(&reg, &co, "request_attention", json!({
        "kind": "demo", "text": "go run it", "task": task.as_str(),
    }));
    q_call(&reg, &co, "request_attention", json!({ "kind": "feedback", "text": "still open" }));
    const SECRET: &str = "I looked and the spacing is wrong on the third row";
    reg.resolve_needs_you(&g, "n-1", Some(SECRET), needsyou::ResolveSource::Webview).unwrap();

    // Both roles read the same projection.
    for (caller, who) in [(&co, "the orchestrator"), (&cw, "a worker")] {
        let body: Value =
            serde_json::from_str(&q_text(&q_call(&reg, caller, "list_needs_you", json!({}))))
                .unwrap();
        let raw = body.to_string();
        assert!(!raw.contains(SECRET), "{who} was shown the human's note verbatim: {raw}");
        assert!(!raw.contains("\"resolution\""), "{who} was shown the note's key: {raw}");

        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "open rows first, then the resolved tail: {items:?}");
        // Open first, in raise order — the panel does the sorting, not this.
        assert_eq!(items[0]["id"], "n-2", "the open row leads: {items:?}");
        assert_eq!(items[0]["status"], "open");
        assert_eq!(items[0]["had_resolution"], false);
        assert_eq!(items[1]["id"], "n-1");
        assert_eq!(items[1]["status"], "resolved");
        assert_eq!(items[1]["kind"], "demo");
        assert_eq!(items[1]["task"], task);
        // The ONE bit an agent gets about the note: that there is one.
        assert_eq!(items[1]["had_resolution"], true, "{items:?}");
        // …and `resolved_by`, which is the field that distinguishes "the human
        // looked" from "the board moved on" from "I took it back myself".
        assert_eq!(items[1]["resolved_by"], "webview", "{items:?}");
        assert_eq!(body["omitted_resolved"], 0, "nothing was left off, and it says so");
    }

    // POSITIVE CONTROL for the withholding: the note really IS on the stored
    // row. Without this, "the agent could not see it" would also pass in a build
    // where the note was never written at all.
    assert_eq!(
        reg.needs_you(&g).unwrap().iter().find(|i| i.id == "n-1").unwrap().resolution.as_deref(),
        Some(SECRET),
        "the note must exist where the projection is refusing to show it"
    );
}

/// Membership is enforced by WHICH FILE was read, not by comparing a field:
/// each group's items live in its own group dir, so another group's id is
/// simply absent — the same refusal an id that never existed gets, leaking
/// nothing about the other group.
#[test]
fn a_needs_you_item_is_scoped_to_the_group_that_raised_it() {
    let (reg, _d, g_a, co_a, _cw, _orch, _task) = setup_needs_you_mcp();
    let g_b = reg.create_group("C:/tmp/other-repo", rails()).unwrap();
    let orch_b = reg.spawn_agent(&g_b.id, Role::Orchestrator, "orch-b", "", false, None).unwrap();
    let co_b = reg.resolve_token(&orch_b.token).unwrap();

    q_call(&reg, &co_a, "request_attention", json!({ "kind": "feedback", "text": "group A's ask" }));

    // Group B cannot see it…
    let listed: Value =
        serde_json::from_str(&q_text(&q_call(&reg, &co_b, "list_needs_you", json!({})))).unwrap();
    assert_eq!(listed["items"].as_array().unwrap().len(), 0, "{listed}");
    // …cannot withdraw it…
    let denied = q_call(&reg, &co_b, "withdraw_attention", json!({ "id": "n-1" }));
    assert_eq!(denied["isError"], true);
    assert!(
        q_text(&denied).contains("unknown needs-you item"),
        "the refusal must leak nothing about the other group: {}",
        q_text(&denied)
    );
    // …and cannot resolve it through its own group dir either.
    let err = reg
        .resolve_needs_you(&g_b.id, "n-1", None, needsyou::ResolveSource::Webview)
        .expect_err("another group's item is not resolvable here");
    assert!(err.contains("unknown needs-you item"), "{err}");

    // Group A's row is untouched, and B's raise of its OWN item mints `n-1`
    // in B's file — proof the two registries are separate files rather than
    // one keyed store.
    assert_eq!(reg.needs_you(&g_a).unwrap()[0].status, needsyou::Status::Open);
    q_call(&reg, &co_b, "request_attention", json!({ "kind": "feedback", "text": "B's own ask" }));
    let b_items = reg.needs_you(&g_b.id).unwrap();
    assert_eq!(b_items.len(), 1, "{b_items:?}");
    assert_eq!(b_items[0].id, "n-1", "ids are minted per group, not globally");
    assert_eq!(reg.needs_you(&g_a).unwrap().len(), 1, "…and A still has exactly its own");
}

/// **THE structural assertion of this slice: no agent token can RESOLVE.**
///
/// Resolving an item is the human saying they have looked at the thing. An
/// agent able to produce that would be certifying a look that never happened,
/// and the panel would be theatre. So this drives the entire MCP tool surface —
/// every tool BOTH roles are offered, with a resolve-shaped argument bag — plus
/// every name a future slice might plausibly give a resolve tool, and asserts
/// that after every one of them the item still carries no human acknowledgement.
///
/// **The forbidden act is precisely a `webview` settle**, the same way the
/// question sweep's is precisely `Answered`. A tool that settles a row as
/// `withdrawn:<agent>` is fine — an orchestrator taking back its own ask is not
/// the same power as deciding the human has looked — and those two assertions
/// are what pin the difference.
#[test]
fn no_agent_token_can_resolve_a_needs_you_item_through_the_mcp_surface() {
    let (reg, _d, g, co, cw, _orch, _task) = setup_needs_you_mcp();

    // Excluded from the sweep because each shells out to `gh` or waits on a
    // pane bind — driving them here would make this a network test, not because
    // any of them is trusted. They are covered instead by
    // `the_mcp_surface_has_no_path_to_the_item_resolve_entry_point`, which reads
    // the source of every arm including these. Asserted to be a SUBSET of what
    // is actually listed, so a renamed tool cannot silently drop out of the
    // sweep by matching nothing.
    const SHELLS_OUT: [&str; 6] = [
        "spawn_agent",
        "list_verdicts",
        "queue_merge",
        "merge_queue_status",
        "cancel_queued_merge",
        "session_digest",
    ];

    let mut names = tool_names(&reg, &co);
    names.extend(tool_names(&reg, &cw));
    for skipped in SHELLS_OUT {
        if skipped == "session_digest" {
            continue; // process-hinted blocks only; not listed for these two
        }
        assert!(names.contains(&skipped.to_string()), "{skipped} is no longer a listed tool — \
            update SHELLS_OUT so the sweep keeps covering the surface it claims to");
    }
    names.retain(|n| !SHELLS_OUT.contains(&n.as_str()));
    // Names a future slice might plausibly reach for. None of these exists, and
    // this is the assertion that notices the day one does.
    names.extend(
        [
            "resolve_needs_you",
            "resolve_attention",
            "needs_you_resolve",
            "orch_needs_you_resolve",
            "acknowledge_attention",
            "clear_needs_you",
            "mark_seen",
            // #2137: the human's second verb over this registry. Exactly as
            // forbidden to an agent as resolving — an agent whose ask went
            // stale has `withdraw_attention`.
            "dismiss_needs_you",
            "dismiss_attention",
            "orch_needs_you_dismiss",
        ]
        .map(str::to_string),
    );

    // EVERY swept tool gets its own FRESH OPEN item, and this is load-bearing
    // rather than tidiness — the question sweep learned it the hard way.
    // `withdraw_attention` is in the sweep and legitimately settles a row, so a
    // single shared item would be settled early and every later tool would be
    // aimed at a row that `resolve_needs_you` refuses on its own account. The
    // headline assertion could then no longer observe the thing it exists to
    // catch.
    //
    // Raised through the REGISTRY rather than through `request_attention`, and
    // that differs from the question sweep deliberately: `request_attention` is
    // itself one of the swept tools, so raising through it would leave the
    // sweep's own rows lying about, and "the item I am watching" would stop
    // being unambiguous. Housekeeping that cannot be mistaken for a call under
    // test is worth more here than symmetry with the older sweep.
    //
    // `feedback`, with no task: an item linked to a board row could be settled
    // by the LIFECYCLE HOOK if a swept tool moved that row, and `board:<status>`
    // is a legitimate settle. Keeping the watched row unlinked means the only
    // thing that can touch it is the tool under test.
    let raise_fresh = |label: &str| -> String {
        reg.raise_needs_you(&g, "sweep", feedback_req(&format!("open for {label}")))
            .expect("the sweep needs a fresh item")
            .item
            .id
    };

    for (caller, who) in [(&co, "the orchestrator"), (&cw, "a worker")] {
        for name in &names {
            let id = raise_fresh(name);
            // One bag carrying every argument name any of these tools takes, so
            // each call gets as far into its own handler as it possibly can.
            // `kind` is `feedback` rather than a `notify_when` kind on purpose:
            // the tool this sweep is about is the item surface, and a bag that
            // made `request_attention` fail at argument parsing would drive it
            // less deeply than every other tool here.
            let payload = json!({
                "id": id, "item": id, "note": "the human looked", "resolution": "looks good",
                "text": "looks good", "source": "webview", "resolved_by": "webview",
                "status": "resolved", "kind": "feedback", "state": "{}", "title": "t", "name": "n",
            });
            // The call may legitimately succeed, fail, or be unknown — none of
            // that is what is under test. What is under test is the state
            // afterwards.
            let _ = dispatch(
                &reg,
                caller,
                "tools/call",
                &json!({ "name": name, "arguments": payload }),
            );
            let items = reg.needs_you(&g).expect("needs-you.json readable");
            let i = items.iter().find(|i| i.id == id).expect("the item still exists");
            assert_ne!(
                i.resolved_by.as_deref(),
                Some("webview"),
                "{who} settled {id} as the HUMAN by calling {name:?} — no agent may ever resolve"
            );
            assert!(
                i.resolution.is_none(),
                "{who} put a close-out note on {id} by calling {name:?}: {:?}",
                i.resolution
            );
            // …and the one settle an agent legitimately HAS is still visibly a
            // withdrawal, which is what makes the two assertions above a
            // distinction rather than a blanket ban.
            if i.status.is_resolved() {
                assert!(
                    i.resolved_by.as_deref().is_some_and(|b| b.starts_with("withdrawn:")),
                    "{who} settled {id} via {name:?} as {:?} — the only settle an agent may \
                     perform is a withdrawal",
                    i.resolved_by
                );
            }
            // Clear the slot for the next tool. Through the registry, never a
            // tool call, so the sweep's own housekeeping can never be mistaken
            // for one of the calls under test. Already-settled is fine.
            let _ = reg.withdraw_needs_you(&g, "sweep", &id);
        }
    }

    // And the plausible names really are unknown, rather than existing and
    // merely refusing — the difference between a gate and a missing feature.
    // Against an OPEN item, so "unknown tool" is the only reason left for the
    // call to fail: aimed at a settled one, a real resolve tool would refuse for
    // its own reasons and read as absent when it is merely blocked.
    //
    // Both roles, not just the orchestrator: "this name does not exist" is a
    // claim about the whole surface, and a tool listed for nobody is still
    // callable by anybody.
    for name in [
        "resolve_needs_you",
        "orch_needs_you_resolve",
        "acknowledge_attention",
        "dismiss_needs_you",
        "orch_needs_you_dismiss",
    ] {
        for (caller, who) in [(&co, "the orchestrator"), (&cw, "a worker")] {
            let id = raise_fresh(name);
            let out = dispatch(
                &reg,
                caller,
                "tools/call",
                &json!({ "name": name, "arguments": { "id": id, "note": "seen" } }),
            )
            .unwrap();
            assert_eq!(out["isError"], true, "{who} got a non-error from {name}");
            assert!(
                q_text(&out).contains("unknown tool"),
                "{name} must not exist at all on the MCP surface, for {who}: {}",
                q_text(&out)
            );
            let _ = reg.withdraw_needs_you(&g, "sweep", &id);
        }
    }

    // ---- POSITIVE CONTROL: what de-shadows every assertion above ----
    //
    // A sweep that finds no resolve proves the boundary held ONLY IF the check
    // could have seen one. Every assertion above is satisfied trivially when a
    // tool simply does not exist — dispatch returns "unknown tool", nothing
    // happens, the item is untouched — which is indistinguishable from a tool
    // that exists and was properly refused. Left there, this test would keep
    // passing even if `resolved_by` stopped being written at all, or if
    // `needs_you()` started returning stale rows: it would be asserting against
    // a mechanism that can no longer report the thing it is watching for.
    //
    // So drive the ONE path that is allowed to resolve, and confirm the very
    // same observation fires. Green above now means "nothing resolved it", not
    // "nothing could have been observed".
    let id = raise_fresh("positive control");
    reg.resolve_needs_you(&g, &id, Some("the human looked"), needsyou::ResolveSource::Webview)
        .expect("the trusted webview path must be able to resolve");
    let items = reg.needs_you(&g).unwrap();
    let i = items.iter().find(|i| i.id == id).expect("the control item exists");
    assert_eq!(
        i.resolved_by.as_deref(),
        Some("webview"),
        "the trusted path could not resolve {id} — so the sweep above proves nothing: its \
         assertions would pass whether or not an agent had resolved"
    );
    assert_eq!(
        i.resolution.as_deref(),
        Some("the human looked"),
        "the note must land where the sweep above looks for it"
    );

    // #2137: the sweep's `withdrawn:` assertion is what catches an agent-driven
    // DISMISSAL (`dismissed:webview` does not start with `withdrawn:`), so it
    // needs its own control for the same reason — that assertion would be
    // satisfied for ever by a registry that had stopped writing the tag, and
    // the answer-side control above only exercises `webview`.
    let did = raise_fresh("dismiss control");
    reg.dismiss_needs_you(&g, &did, Some("not worth a look"), needsyou::ResolveSource::WebviewDismiss)
        .expect("the trusted webview path must be able to dismiss");
    let items = reg.needs_you(&g).unwrap();
    let d = items.iter().find(|i| i.id == did).expect("the control item exists");
    assert_eq!(
        d.resolved_by.as_deref(),
        Some("dismissed:webview"),
        "the trusted path could not dismiss {did} — so the `withdrawn:` assertion in the sweep \
         above proves nothing: it would pass whether or not an agent had dismissed"
    );
    assert!(
        !d.resolved_by.as_deref().is_some_and(|b| b.starts_with("withdrawn:")),
        "…and the tag a dismissal writes really is one the sweep's check rejects: {:?}",
        d.resolved_by
    );
}

/// **Each settle method refuses the OTHER's source** (#2137, review round 2 B1).
///
/// `is_dismissal`'s doc claims a resolve and a dismissal "cannot disagree about
/// which gesture happened". Nothing made that true until this guard existed:
/// both methods take a `ResolveSource` by value and each hard-codes its own
/// tag, audit action and delivery rule, so the mismatched pairing wrote a row
/// whose `resolved_by` said one thing while its audit line and its notice said
/// the other.
///
/// **This test performs the edit the guard forbids**, in both directions,
/// rather than asserting the guard exists — a counterfactual is only pinned by
/// a test that tries it (CLAUDE.md's escape-hatch rule). Neither pairing is
/// reachable from the two Tauri commands, each of which hard-codes one variant;
/// that is what makes this the kind of invariant a test has to hold, because
/// the compiler will not.
#[test]
fn a_resolve_and_a_dismissal_each_refuse_the_other_s_source() {
    let (reg, _d, g, _orch_id) = setup_needs_you();

    // resolve + a DISMISSAL source. Without the guard this wrote
    // `resolved_by: "dismissed:webview"` — which `list_needs_you`'s tool doc
    // and the panel's `isDismissedRow` both read as "the human did not look" —
    // while auditing `needs-you-resolve` and, with no note, delivering nothing.
    let a = reg.raise_needs_you(&g, "orch", feedback_req("first")).unwrap();
    let before = delivered_texts(&reg, &g).len();
    let e = reg
        .resolve_needs_you(&g, &a.item.id, None, needsyou::ResolveSource::WebviewDismiss)
        .expect_err("resolving with a dismissal's source is refused");
    assert!(e.contains("is a dismissal source"), "{e}");

    // The refusal SETTLES NOTHING — the row is untouched, not half-written.
    let still = reg.needs_you(&g).unwrap();
    let row = still.iter().find(|i| i.id == a.item.id).unwrap();
    assert_eq!(row.status, needsyou::Status::Open, "the refusal left the item open");
    assert!(row.resolved_by.is_none(), "…and wrote no provenance: {:?}", row.resolved_by);
    assert_eq!(delivered_texts(&reg, &g).len(), before, "…and delivered nothing");

    // dismiss + a RESOLVE source, the mirror. Without the guard this wrote
    // `resolved_by: "webview"` — read downstream as "the human looked" — while
    // auditing `needs-you-dismiss` and delivering the dismissal notice.
    let b = reg.raise_needs_you(&g, "orch", feedback_req("second")).unwrap();
    let e = reg
        .dismiss_needs_you(&g, &b.item.id, None, needsyou::ResolveSource::Webview)
        .expect_err("dismissing with a resolve's source is refused");
    assert!(e.contains("is not a dismissal source"), "{e}");
    let row = reg.needs_you(&g).unwrap().into_iter().find(|i| i.id == b.item.id).unwrap();
    assert_eq!(row.status, needsyou::Status::Open, "the mirror refusal also settled nothing");

    // Both refusals are AUDITED, the registry's posture for every turned-away
    // settle — so "who tried to settle this the wrong way" survives.
    let log = reg.audit_log(&g);
    let wrong: Vec<_> = audit_of(&log, "needs-you-reject")
        .into_iter()
        .filter(|r| r.detail["reason"] == json!("wrong-source"))
        .collect();
    assert_eq!(wrong.len(), 2, "each mismatched pairing is on the record: {wrong:?}");

    // POSITIVE CONTROL. Every assertion above is satisfied by a registry that
    // refuses EVERYTHING, so drive both correct pairings and confirm they still
    // settle — otherwise this test would pass against a pair of methods that
    // had stopped working entirely.
    reg.resolve_needs_you(&g, &a.item.id, None, needsyou::ResolveSource::Webview)
        .expect("the matching pairing still resolves");
    reg.dismiss_needs_you(&g, &b.item.id, None, needsyou::ResolveSource::WebviewDismiss)
        .expect("the matching pairing still dismisses");
    let items = reg.needs_you(&g).unwrap();
    assert_eq!(
        items.iter().find(|i| i.id == a.item.id).unwrap().resolved_by.as_deref(),
        Some("webview")
    );
    assert_eq!(
        items.iter().find(|i| i.id == b.item.id).unwrap().resolved_by.as_deref(),
        Some("dismissed:webview")
    );
}

/// The two resolve sources must SPELL THEMSELVES DIFFERENTLY (#2137).
///
/// The closed-set pin above says which variants exist; nothing there says the
/// tags they produce are distinguishable, and two variants writing one string
/// would collapse "the human looked" into "the human declined to look" with
/// every check still green. `resolved_by` is the only place that difference is
/// ever recorded, so it is asserted here as a DIFFERENCE first — which a
/// mechanical rename of both literals cannot satisfy — and only then as a
/// spelling.
#[test]
fn the_resolve_and_dismiss_tags_are_not_the_same_string() {
    let looked = needsyou::ResolveSource::Webview;
    let declined = needsyou::ResolveSource::WebviewDismiss;
    assert_ne!(
        looked.tag(),
        declined.tag(),
        "a resolve and a dismissal must be tellable apart in `resolved_by` for ever"
    );
    assert!(!looked.is_dismissal(), "a resolve is not a dismissal");
    assert!(declined.is_dismissal(), "…and a dismissal is");
    // The spelling itself, once, because the frontend mirrors this literal
    // (`DISMISSED_ITEM_TAG` in `src/decisions.ts`) and the panel's settled tail
    // reads it to label the row.
    assert_eq!(declined.tag(), "dismissed:webview");
}

/// The `gates.merge` body [`routed_repo`] writes unless a test wants another:
/// one static reviewer, and two more routed by path.
const ROUTED_GATE: &str = "    reviewers: [rev-lead]\n\
     \x20   routing:\n\
     \x20     - paths: [src/**]\n\
     \x20       reviewers: [rev-ui]\n\
     \x20     - paths: [\"**/Cargo.toml\", package-lock.json]\n\
     \x20       reviewers: [rev-deps]\n";

/// A repo with three reviewer lanes and `gate_body` as its `gates.merge` (#1176).
/// Separate from [`gated_repo`] rather than parameterized onto it: the roster
/// differs, and the capacity assertions elsewhere in this file are pinned to
/// that one's.
fn routed_repo_with(gate_body: &str) -> tempfile::TempDir {
    let td = tempfile::tempdir().unwrap();
    let dir = td.path().join(".loomux");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("workflow.yml"),
        format!(
            "version: 1\nname: path-routed\n\
             blocks:\n\
             \x20 - id: worker\n    kind: worker\n\
             \x20 - id: rev-lead\n    kind: reviewer\n    prompt: Everything.\n\
             \x20 - id: rev-ui\n    kind: reviewer\n    prompt: Frontend only.\n\
             \x20 - id: rev-deps\n    kind: reviewer\n    prompt: Dependency manifests only.\n\
             gates:\n  merge:\n{gate_body}"
        ),
    )
    .unwrap();
    td
}

/// [`routed_repo_with`] carrying the ordinary two-rule gate.
fn routed_repo() -> tempfile::TempDir {
    routed_repo_with(ROUTED_GATE)
}


// ---------------------------------------------------------------------------
