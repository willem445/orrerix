//! What a standalone pane with Orrerix tools relies on, driven through the real
//! MCP dispatch and the registry's human-side entry points: the repository's
//! task board, its decision inbox, its needs-you list and the channel pair.
//!
//! One module of the `orchestration` integration-test target (`main.rs`). The
//! fixtures are `solo_prepare` / `solo_bind` (a fake pty, no CLI is spawned)
//! and `dispatch`, so each test goes through the same door an agent does.

use super::solotools::{repo_dir, solo_call, solo_ok, spawn_solo_in};
use super::*;

fn tasks_of(reg: &OrchRegistry, who: &Caller) -> Vec<Value> {
    let out: Value = serde_json::from_str(&solo_ok(reg, who, "list_tasks", json!({}))).unwrap();
    out["tasks"].as_array().unwrap().clone()
}

/// Make a task through the tool and return its id (the reply opens with it).
fn make_task(reg: &OrchRegistry, who: &Caller, args: Value) -> String {
    let reply = solo_ok(reg, who, "upsert_task", args);
    reply.split_whitespace().next().unwrap().to_string()
}

fn one_pane(pty: u32) -> (OrchRegistry, tempfile::TempDir, tempfile::TempDir, String, GroupId, Caller) {
    let (reg, d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let (id, group, c) = spawn_solo_in(&reg, &repo_dir(tmp.path(), "app"), pty);
    (reg, d, tmp, id, group, c)
}

// ---------- the task board ----------

#[test]
fn a_task_made_through_the_tool_is_on_the_board_in_the_queue() {
    let (reg, _d, _t, _id, group, c) = one_pane(901);
    let id = make_task(&reg, &c, json!({ "title": "write the docs" }));
    let rows = reg.tasks(&group);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].title, "write the docs");
    assert_eq!(rows[0].status, "queued", "a new task starts in the queue");
}

#[test]
fn a_status_change_lands_on_the_row_and_in_the_listing() {
    let (reg, _d, _t, _id, group, c) = one_pane(902);
    let id = make_task(&reg, &c, json!({ "title": "ship" }));
    solo_ok(&reg, &c, "upsert_task", json!({ "id": id, "status": "in-progress" }));
    assert_eq!(reg.tasks(&group)[0].status, "in-progress");
    solo_ok(&reg, &c, "upsert_task", json!({ "id": id, "status": "done" }));
    let rows = tasks_of(&reg, &c);
    assert_eq!(rows[0]["status"], json!("done"));
}

#[test]
fn a_status_the_board_does_not_know_is_refused_and_nothing_is_written() {
    let (reg, _d, _t, _id, group, c) = one_pane(903);
    let id = make_task(&reg, &c, json!({ "title": "ship" }));
    let (err, text) = solo_call(&reg, &c, "upsert_task", json!({ "id": id, "status": "not-a-status" }));
    assert!(err, "an unknown status must be refused: {text}");
    assert_eq!(reg.tasks(&group)[0].status, "queued", "the refused write changed nothing");
}

#[test]
fn a_title_is_required_to_make_a_task() {
    let (reg, _d, _t, _id, group, c) = one_pane(904);
    let (err, text) = solo_call(&reg, &c, "upsert_task", json!({ "status": "queued" }));
    assert!(err, "{text}");
    assert!(reg.tasks(&group).is_empty());
}

#[test]
fn get_task_reads_one_row_with_its_notes_and_an_unknown_id_is_an_error() {
    let (reg, _d, _t, _id, _g, c) = one_pane(905);
    let id = make_task(&reg, &c, json!({ "title": "has history", "note": "first note" }));
    solo_ok(&reg, &c, "upsert_task", json!({ "id": id, "note": "second note" }));
    let full = solo_ok(&reg, &c, "get_task", json!({ "id": id }));
    assert!(full.contains("first note") && full.contains("second note"), "{full}");
    let rows = tasks_of(&reg, &c);
    assert_eq!(rows[0]["note_count"], json!(2), "the compact row counts the notes");
    let (err, text) = solo_call(&reg, &c, "get_task", json!({ "id": "t-999" }));
    assert!(err && text.contains("unknown task"), "{text}");
}

#[test]
fn a_task_is_ready_only_when_every_task_it_depends_on_is_done() {
    let (reg, _d, _t, _id, _g, c) = one_pane(906);
    let first = make_task(&reg, &c, json!({ "title": "first" }));
    let second = make_task(&reg, &c, json!({ "title": "second", "deps": [first] }));
    let ready = |reg: &OrchRegistry, id: &str| {
        tasks_of(reg, &c).into_iter().find(|r| r["id"] == json!(id)).map(|r| r["ready"] == json!(true))
    };
    assert_eq!(ready(&reg, &second), Some(false), "blocked on an open dependency");
    assert_eq!(ready(&reg, &first), Some(true));
    solo_ok(&reg, &c, "upsert_task", json!({ "id": first, "status": "done" }));
    assert_eq!(ready(&reg, &second), Some(true), "the dependency is done");
}

#[test]
fn claiming_takes_a_queued_task_once_and_names_the_claimant() {
    let (reg, d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let app = repo_dir(tmp.path(), "app");
    let (a_id, _, a) = spawn_solo_in(&reg, &app, 907);
    let (_b_id, _, b) = spawn_solo_in(&reg, &app, 908);
    let id = make_task(&reg, &a, json!({ "title": "contested" }));
    let reply = solo_ok(&reg, &a, "upsert_task", json!({ "id": id, "claim": true }));
    assert!(reply.contains(&a_id), "the reply names who holds it: {reply}");
    let (err, text) = solo_call(&reg, &b, "upsert_task", json!({ "id": id, "claim": true }));
    assert!(err, "a second claim of a taken task must be refused: {text}");
    let row = tasks_of(&reg, &b).remove(0);
    assert_eq!(row["assignee"], json!(a_id));
    assert_eq!(row["status"], json!("in-progress"));
    drop(d);
}

#[test]
fn hot_only_and_include_all_together_are_refused() {
    let (reg, _d, _t, _id, _g, c) = one_pane(909);
    let (err, text) = solo_call(&reg, &c, "list_tasks", json!({ "hot_only": true, "include_all": true }));
    assert!(err && text.contains("contradictory"), "{text}");
}

#[test]
fn hot_only_leaves_the_done_rows_off_and_says_how_many() {
    let (reg, _d, _t, _id, _g, c) = one_pane(910);
    let a = make_task(&reg, &c, json!({ "title": "open" }));
    let b = make_task(&reg, &c, json!({ "title": "finished" }));
    solo_ok(&reg, &c, "upsert_task", json!({ "id": b, "status": "done" }));
    let out: Value = serde_json::from_str(&solo_ok(&reg, &c, "list_tasks", json!({ "hot_only": true }))).unwrap();
    let ids: Vec<&str> = out["tasks"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec![a.as_str()]);
    assert_eq!(out["omitted_done"], json!(1));
}

#[test]
fn removing_a_task_takes_it_off_the_board_and_an_unknown_id_is_an_error() {
    let (reg, _d, _t, _id, group, c) = one_pane(911);
    let id = make_task(&reg, &c, json!({ "title": "doomed" }));
    assert!(solo_ok(&reg, &c, "remove_task", json!({ "id": id })).contains(&id));
    assert!(reg.tasks(&group).is_empty());
    let (err, text) = solo_call(&reg, &c, "remove_task", json!({ "id": id }));
    assert!(err && text.contains("unknown task"), "{text}");
}

#[test]
fn replacing_links_with_a_stale_etag_is_refused_and_the_row_keeps_its_links() {
    let (reg, _d, _t, _id, _g, c) = one_pane(912);
    let dep = make_task(&reg, &c, json!({ "title": "dep" }));
    let id = make_task(&reg, &c, json!({ "title": "row", "deps": [dep] }));
    let (err, text) = solo_call(
        &reg,
        &c,
        "upsert_task",
        json!({ "id": id, "deps": [], "expect_link_etag": "stale" }),
    );
    assert!(err && text.contains("the board changed under you"), "{text}");
    let row = tasks_of(&reg, &c).into_iter().find(|r| r["id"] == json!(id)).unwrap();
    assert_eq!(row["deps"], json!([dep]), "the refused write left the links alone");
}

#[test]
fn the_humans_board_edit_is_seen_by_the_pane_and_the_pane_edit_by_the_human() {
    let (reg, _d, _t, _id, group, c) = one_pane(913);
    let made = reg
        .upsert_task_by_human(
            &group,
            "human",
            None,
            TaskPatch { title: Some("from the board".to_string()), ..Default::default() },
        )
        .unwrap();
    assert!(tasks_of(&reg, &c).iter().any(|r| r["id"] == json!(made.id)), "the pane reads the human's row");
    solo_ok(&reg, &c, "upsert_task", json!({ "id": made.id, "status": "review" }));
    let seen = reg.tasks(&group);
    assert_eq!(seen.iter().find(|t| t.id == made.id).unwrap().status, "review");
}

#[test]
fn the_human_can_delete_the_done_rows_and_reorder_the_rest() {
    let (reg, _d, _t, _id, group, c) = one_pane(914);
    let a = make_task(&reg, &c, json!({ "title": "a" }));
    let b = make_task(&reg, &c, json!({ "title": "b" }));
    let done = make_task(&reg, &c, json!({ "title": "done one" }));
    solo_ok(&reg, &c, "upsert_task", json!({ "id": done, "status": "done" }));
    assert_eq!(reg.delete_done_tasks(&group, "human").unwrap(), vec![done.clone()]);
    reg.reorder_tasks(&group, "human", &[b.clone(), a.clone()]).unwrap();
    let order: Vec<String> = reg.tasks(&group).into_iter().map(|t| t.id).collect();
    assert_eq!(order, vec![b, a], "the human's order is the board's order");
}

#[test]
fn a_board_write_leaves_an_audit_row_naming_the_pane() {
    let (reg, _d, _t, id, group, c) = one_pane(915);
    make_task(&reg, &c, json!({ "title": "audited" }));
    let log = reg.audit_log_windowed(&group).0;
    assert!(
        log.iter().any(|e| e.action == "task-upsert" && e.actor == id),
        "the write is recorded under the pane's id"
    );
}

// ---------- the decision inbox ----------

#[test]
fn a_question_is_listed_pending_with_its_options() {
    let (reg, _d, _t, id, group, c) = one_pane(921);
    let reply = solo_ok(&reg, &c, "ask_human", json!({ "text": "Which way?", "options": ["left", "right"] }));
    assert!(reply.starts_with("q-1 registered"), "{reply}");
    let listed: Value = serde_json::from_str(&solo_ok(&reg, &c, "list_questions", json!({}))).unwrap();
    let q = &listed["questions"][0];
    assert_eq!(q["id"], json!("q-1"));
    assert_eq!(q["status"], json!("pending"));
    assert_eq!(reg.questions(&group).unwrap()[0].asker, id);
}

#[test]
fn the_humans_answer_settles_the_question_and_cannot_be_given_twice() {
    let (reg, _d, _t, _id, group, c) = one_pane(922);
    solo_ok(&reg, &c, "ask_human", json!({ "text": "Which way?" }));
    reg.answer_question(&group, "q-1", "left", humanq::AnswerSource::Webview).unwrap();
    let listed: Value = serde_json::from_str(&solo_ok(&reg, &c, "list_questions", json!({}))).unwrap();
    assert_eq!(listed["questions"][0]["status"], json!("answered"));
    assert_eq!(listed["questions"][0]["answer"], json!("left"));
    let again = reg.answer_question(&group, "q-1", "right", humanq::AnswerSource::Webview);
    assert!(again.is_err(), "a settled question cannot be re-answered");
}

#[test]
fn a_dismissed_question_reads_as_dismissed_not_answered() {
    let (reg, _d, _t, _id, group, c) = one_pane(923);
    solo_ok(&reg, &c, "ask_human", json!({ "text": "Still matters?" }));
    reg.dismiss_question(&group, "q-1", Some("moot"), humanq::DismissSource::Webview).unwrap();
    let listed: Value = serde_json::from_str(&solo_ok(&reg, &c, "list_questions", json!({}))).unwrap();
    assert_eq!(listed["questions"][0]["status"], json!("dismissed"));
    assert!(listed["questions"][0].get("answer").map_or(true, |a| a.is_null()), "no answer was given");
}

#[test]
fn the_pending_limit_refusal_tells_a_pane_what_it_can_do_and_names_no_removed_role() {
    let (reg, _d, _t, _id, group, c) = one_pane(926);
    for i in 0..humanq::PENDING_MAX {
        solo_ok(&reg, &c, "ask_human", json!({ "text": format!("Question {i}?") }));
    }
    assert_eq!(reg.questions(&group).unwrap().len(), humanq::PENDING_MAX, "the inbox is exactly full");
    let (err, text) = solo_call(&reg, &c, "ask_human", json!({ "text": "One too many?" }));
    assert!(err, "a full inbox refuses: {text}");
    assert!(text.contains("questions are already pending"), "{text}");
    assert!(text.contains("withdraw_question") && text.contains("tell the human"), "{text}");
    assert!(!text.contains("orchestrator"), "the refusal names a role that no longer exists: {text}");
    assert!(!text.contains('\n') && !text.contains("          "), "one paragraph: {text:?}");
    assert_eq!(reg.questions(&group).unwrap().len(), humanq::PENDING_MAX, "the refused ask left no row");
}

#[test]
fn no_tool_on_the_surface_can_answer_a_question() {
    let (reg, _d, _t, _id, _g, c) = one_pane(924);
    solo_ok(&reg, &c, "ask_human", json!({ "text": "Which way?" }));
    for name in ["answer_question", "dismiss_question", "resolve_needs_you", "answer_human"] {
        let (err, text) = solo_call(&reg, &c, name, json!({ "id": "q-1", "answer": "me" }));
        assert!(err, "{name} must not exist for a pane: {text}");
    }
    assert!(!reg.questions(&c.group).unwrap()[0].status.is_settled());
}

#[test]
fn an_ask_without_text_or_with_a_bad_urgency_is_refused() {
    let (reg, _d, _t, _id, group, c) = one_pane(925);
    let (err, _) = solo_call(&reg, &c, "ask_human", json!({}));
    assert!(err, "text is required");
    let (err, _) = solo_call(&reg, &c, "ask_human", json!({ "text": "x", "urgency": "whenever-ish" }));
    assert!(err, "an unknown urgency is refused");
    assert!(reg.questions(&group).unwrap().is_empty(), "neither refusal left a row");
}

#[test]
fn questions_outlive_the_process_in_the_repositorys_group() {
    let (reg, d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let app = repo_dir(tmp.path(), "app");
    let (_i, _g, a) = spawn_solo_in(&reg, &app, 926);
    solo_ok(&reg, &a, "ask_human", json!({ "text": "Remember me?" }));
    drop(reg);
    let again = relaunch_registry(d.path());
    let (_i2, _g2, a2) = spawn_solo_in(&again, &app, 927);
    let listed: Value = serde_json::from_str(&solo_ok(&again, &a2, "list_questions", json!({}))).unwrap();
    assert_eq!(listed["questions"][0]["text"], json!("Remember me?"));
}

#[test]
fn the_answer_reaches_the_asker_as_an_audited_prompt_naming_the_answer() {
    let (reg, _d, _t, id, group, c) = one_pane(928);
    solo_ok(&reg, &c, "ask_human", json!({ "text": "Which branch?" }));
    reg.answer_question(&group, "q-1", "use trunk", humanq::AnswerSource::Webview).unwrap();
    let hit = reg
        .audit_log_windowed(&group)
        .0
        .into_iter()
        .find(|e| e.action == "prompt" && e.detail["text"].as_str().is_some_and(|t| t.contains("use trunk")))
        .expect("the notice was addressed to a pane");
    assert_eq!(hit.detail["to"], json!(id));
}

// ---------- needs-you ----------

#[test]
fn a_feedback_item_is_listed_and_the_human_resolving_it_settles_it() {
    let (reg, _d, _t, _id, group, c) = one_pane(931);
    let reply = solo_ok(&reg, &c, "request_attention", json!({ "kind": "feedback", "text": "Look at the shape" }));
    assert!(reply.starts_with("n-1 registered"), "{reply}");
    let before: Value = serde_json::from_str(&solo_ok(&reg, &c, "list_needs_you", json!({}))).unwrap();
    assert_eq!(before["items"][0]["status"], json!("open"));
    reg.resolve_needs_you(&group, "n-1", Some("looked"), needsyou::ResolveSource::Webview).unwrap();
    assert!(reg.needs_you(&group).unwrap()[0].status.is_resolved());
}

#[test]
fn a_demo_must_name_a_row_that_is_on_the_board() {
    let (reg, _d, _t, _id, group, c) = one_pane(932);
    let (err, text) = solo_call(
        &reg,
        &c,
        "request_attention",
        json!({ "kind": "demo", "text": "Run it", "task": "t-404" }),
    );
    assert!(err && text.contains("unknown task"), "{text}");
    assert!(reg.needs_you(&group).unwrap().is_empty());
}

#[test]
fn a_second_open_demo_for_one_task_is_the_first_one() {
    let (reg, _d, _t, _id, group, c) = one_pane(933);
    let task = make_task(&reg, &c, json!({ "title": "demoable" }));
    let first = solo_ok(&reg, &c, "request_attention", json!({ "kind": "demo", "text": "Run it", "task": task }));
    assert!(first.starts_with("n-1 registered"), "{first}");
    let second = solo_ok(&reg, &c, "request_attention", json!({ "kind": "demo", "text": "Run it again", "task": task }));
    assert!(second.contains("ALREADY OPEN"), "{second}");
    assert_eq!(reg.needs_you(&group).unwrap().len(), 1, "no second row");
}

#[test]
fn an_unknown_kind_is_refused_and_the_human_can_dismiss_an_item() {
    let (reg, _d, _t, _id, group, c) = one_pane(934);
    let (err, _) = solo_call(&reg, &c, "request_attention", json!({ "kind": "fyi", "text": "x" }));
    assert!(err, "only demo and feedback exist");
    solo_ok(&reg, &c, "request_attention", json!({ "kind": "feedback", "text": "one" }));
    reg.dismiss_needs_you(&group, "n-1", Some("noise"), needsyou::ResolveSource::WebviewDismiss).unwrap();
    assert!(reg.needs_you(&group).unwrap()[0].status.is_resolved(), "a dismissal settles the row");
}

#[test]
fn the_needs_you_list_is_the_repositorys_not_the_panes() {
    let (reg, d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let app = repo_dir(tmp.path(), "app");
    let (_a_id, _, a) = spawn_solo_in(&reg, &app, 935);
    let (_b_id, _, b) = spawn_solo_in(&reg, &app, 936);
    let (_c_id, _, other) = spawn_solo_in(&reg, &repo_dir(tmp.path(), "other"), 937);
    solo_ok(&reg, &a, "request_attention", json!({ "kind": "feedback", "text": "shared" }));
    for who in [&a, &b] {
        let items: Value = serde_json::from_str(&solo_ok(&reg, who, "list_needs_you", json!({}))).unwrap();
        assert_eq!(items["items"].as_array().unwrap().len(), 1);
    }
    let none: Value = serde_json::from_str(&solo_ok(&reg, &other, "list_needs_you", json!({}))).unwrap();
    assert!(none["items"].as_array().unwrap().is_empty(), "another repository sees nothing");
    drop(d);
}

// ---------- channels ----------

#[test]
fn a_pane_that_is_connected_to_no_one_cannot_send() {
    let (reg, _d, _t, _id, _g, c) = one_pane(941);
    let (err, text) = solo_call(&reg, &c, "channel_send", json!({ "text": "hello?" }));
    assert!(err, "no peers means no send: {text}");
    let status: Value = serde_json::from_str(&solo_ok(&reg, &c, "channel_status", json!({}))).unwrap();
    assert_eq!(status["connected"], json!(false));
}

#[test]
fn the_receiver_must_be_messaged_before_it_can_reply() {
    let (reg, _d, _t) = {
        let (reg, d) = test_registry();
        (reg, d, ())
    };
    let tmp = tempfile::tempdir().unwrap();
    let app = repo_dir(tmp.path(), "app");
    let (a_id, ga, a) = spawn_solo_in(&reg, &app, 942);
    let (b_id, gb, b) = spawn_solo_in(&reg, &app, 943);
    reg.connect_agents(&ga, &a_id, &gb, &b_id, &a_id).unwrap();
    let (err, text) = solo_call(&reg, &b, "channel_send", json!({ "text": "first!" }));
    assert!(err, "a receiver that was never messaged has no reply credit: {text}");
    solo_ok(&reg, &a, "channel_send", json!({ "text": "hi" }));
    solo_ok(&reg, &b, "channel_send", json!({ "text": "hi back" }));
}

#[test]
fn channel_status_names_the_peer_and_the_direction() {
    let (reg, _d, _t) = {
        let (reg, d) = test_registry();
        (reg, d, ())
    };
    let tmp = tempfile::tempdir().unwrap();
    let app = repo_dir(tmp.path(), "app");
    let (a_id, ga, a) = spawn_solo_in(&reg, &app, 944);
    let (b_id, gb, _b) = spawn_solo_in(&reg, &app, 945);
    reg.connect_agents(&ga, &a_id, &gb, &b_id, &a_id).unwrap();
    let status: Value = serde_json::from_str(&solo_ok(&reg, &a, "channel_status", json!({}))).unwrap();
    assert_eq!(status["connected"], json!(true));
    assert_eq!(status["sender"], json!(a_id));
    let peer = status["peers"].as_array().unwrap().iter().find(|p| p["agent_id"] == json!(b_id)).unwrap();
    assert_eq!(peer["direction"], json!("receiver"));
}

#[test]
fn disconnecting_a_pane_ends_what_it_could_send() {
    let (reg, _d, _t) = {
        let (reg, d) = test_registry();
        (reg, d, ())
    };
    let tmp = tempfile::tempdir().unwrap();
    let app = repo_dir(tmp.path(), "app");
    let (a_id, ga, a) = spawn_solo_in(&reg, &app, 946);
    let (b_id, gb, _b) = spawn_solo_in(&reg, &app, 947);
    reg.connect_agents(&ga, &a_id, &gb, &b_id, &a_id).unwrap();
    reg.disconnect_agent(&gb, &b_id).unwrap();
    let (err, text) = solo_call(&reg, &a, "channel_send", json!({ "text": "anyone?" }));
    assert!(err, "with the only peer gone there is no one to send to: {text}");
}

// ---------- the startup sweep ----------

#[test]
fn the_startup_sweep_reclaims_orphaned_generated_files_and_nothing_else() {
    let (reg, d) = test_registry();
    let claude = d.path().join("claude-agents");
    let copilot = d.path().join("copilot-agents");
    let codex = d.path().join("codex-home");
    for dir in [&claude, &copilot, &codex] {
        fs::create_dir_all(dir).unwrap();
    }
    // Generated by an earlier version for a group agent, or by a standalone
    // codex pane that never reached `mark_dead`.
    let orphans = [
        claude.join("loomux-app-1a2b3c4d-w-1.md"),
        copilot.join("loomux-app-1a2b3c4d-rev-2.md"),
        codex.join("orrerix-solo-7.config.toml"),
    ];
    // The user's own files, which carry no brand prefix.
    let theirs = [
        claude.join("my-reviewer.md"),
        claude.join("orrerix-mine.md"),
        copilot.join("loomux.md"),
        copilot.join("notes.txt"),
        codex.join("config.toml"),
        codex.join("other-tool.config.toml"),
    ];
    for p in orphans.iter().chain(theirs.iter()) {
        fs::write(p, "x").unwrap();
    }
    let report = reg.sweep_orphaned_agent_files();
    assert_eq!(report["reclaimed"].as_array().unwrap().len(), orphans.len(), "{report}");
    assert!(report["errors"].as_array().unwrap().is_empty(), "{report}");
    for p in &orphans {
        assert!(!p.exists(), "{} should be reclaimed", p.display());
    }
    for p in &theirs {
        assert!(p.exists(), "{} is not ours and must stay", p.display());
    }
}

#[test]
fn the_startup_sweep_leaves_the_profile_of_a_pane_this_process_holds() {
    let (reg, d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let (id, _group, _c) = spawn_solo_in(&reg, &repo_dir(tmp.path(), "app"), 951);
    let codex = d.path().join("codex-home");
    fs::create_dir_all(&codex).unwrap();
    let held = codex.join(format!("orrerix-{id}.config.toml"));
    fs::write(&held, "x").unwrap();
    let orphan = codex.join("orrerix-solo-999.config.toml");
    fs::write(&orphan, "x").unwrap();
    let report = reg.sweep_orphaned_agent_files();
    assert!(!orphan.exists(), "control: the sweep did reach this directory and removed the orphan");
    assert_eq!(report["reclaimed"].as_array().unwrap().len(), 1, "{report}");
    assert!(held.exists(), "a live pane's profile is not an orphan");
}

