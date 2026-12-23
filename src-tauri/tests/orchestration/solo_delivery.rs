//! How a prompt reaches a solo pane: the pane's queue, its durability, and the
//! two human-side paths that put a notice in a pane — a settled question and a
//! channel message.
//!
//! One module of the `orchestration` integration-test target (`main.rs`).
//! Layout rules: docs/design/module-layout.md.
//!
//! No test here has an `AppHandle`, so no drainer ever runs. A delivery that
//! lands behind an existing entry is admitted and waits; a delivery that would
//! be first is withdrawn again. Each test therefore seeds one entry first and
//! reads what waits behind it — the queue is what the drainer would paste.

use super::solotools::{repo_dir, solo_ok, spawn_solo_in};
use super::*;

/// What waits in `pty`'s queue, oldest first. A marker with no text reads as "".
fn queued_texts(reg: &OrchRegistry, pty: u32) -> Vec<String> {
    reg.queue_snapshot(pty).iter().map(|e| e.payload.text().unwrap_or("").to_string()).collect()
}

/// Put one entry in `pane`'s queue, so the next delivery lands behind it.
fn seed(pane: &SoloPane, text: &str) {
    pane.reg
        .enqueue_text(&pane.group, &pane.id, "human", text, pane.pty, queue::EnqueueReason::Arrival)
        .expect("the seed entry is admitted");
}

fn audit_rows(reg: &OrchRegistry, group: &GroupId, action: &str) -> Vec<AuditEntry> {
    reg.audit_log_windowed(group).0.into_iter().filter(|e| e.action == action).collect()
}

// ---------- the queue ----------

#[test]
fn a_delivery_behind_a_queued_one_waits_in_arrival_order_and_is_audited_as_a_prompt() {
    let pane = solo_pane(951);
    seed(&pane, "first");
    pane.reg
        .deliver_prompt(&pane.id, "second", "human", Delivery::MidSession)
        .expect("behind an entry, a delivery is admitted without a drainer");

    assert_eq!(queued_texts(&pane.reg, pane.pty), ["first", "second"]);
    let prompts = audit_rows(&pane.reg, &pane.group, "prompt");
    assert!(
        prompts.iter().any(|e| e.detail["to"] == json!(pane.id) && e.detail["text"] == json!("second")),
        "the offer is recorded with its full text: {prompts:?}"
    );
}

#[test]
fn a_delivery_with_nothing_to_drain_it_leaves_nothing_queued() {
    // The control for the test above: the SAME call on an empty queue has no
    // drainer to hand the entry to, so it is refused and withdrawn rather than
    // left stranded where nothing would ever send it.
    let pane = solo_pane(952);
    let err = pane
        .reg
        .deliver_prompt(&pane.id, "alone", "human", Delivery::MidSession)
        .expect_err("no app handle, no drainer");
    assert!(err.contains("no app handle"), "{err}");
    assert_eq!(pane.reg.queue_depth(pane.pty), 0, "the admission was undone");
}

#[test]
fn a_byte_identical_repeat_coalesces_and_a_different_text_does_not() {
    let pane = solo_pane(953);
    seed(&pane, "same");
    let repeat = pane
        .reg
        .enqueue_text(&pane.group, &pane.id, "human", "same", pane.pty, queue::EnqueueReason::Arrival)
        .unwrap();
    assert!(repeat.coalesced, "a repeat folds into the queued entry");
    assert_eq!(pane.reg.queue_depth(pane.pty), 1);
    assert_eq!(pane.reg.queue_snapshot(pane.pty)[0].coalesced, 1, "the entry counts what it absorbed");

    let other = pane
        .reg
        .enqueue_text(&pane.group, &pane.id, "human", "different", pane.pty, queue::EnqueueReason::Arrival)
        .unwrap();
    assert!(!other.coalesced, "a different text is its own entry");
    assert_eq!(queued_texts(&pane.reg, pane.pty), ["same", "different"]);
}

#[test]
fn a_full_queue_refuses_the_next_delivery_and_loses_none_it_already_holds() {
    let pane = solo_pane(954);
    let texts: Vec<String> = (0..queue::QUEUE_MAX_PER_PANE).map(|i| format!("message {i}")).collect();
    for t in &texts {
        seed(&pane, t);
    }
    assert_eq!(pane.reg.queue_depth(pane.pty), queue::QUEUE_MAX_PER_PANE, "the queue is exactly full");

    let err = pane
        .reg
        .enqueue_text(&pane.group, &pane.id, "human", "one too many", pane.pty, queue::EnqueueReason::Arrival)
        .expect_err("a full queue refuses");
    assert!(!err.is_empty());
    assert_eq!(queued_texts(&pane.reg, pane.pty), texts, "nothing queued was dropped to make room");
    let dropped = audit_rows(&pane.reg, &pane.group, "delivery-dropped");
    assert!(
        dropped.iter().any(|e| e.detail["reason"] == json!("queue-full-at-call") && e.detail["to"] == json!(pane.id)),
        "the refusal is recorded: {dropped:?}"
    );
}

#[test]
fn a_queued_delivery_is_written_to_disk_and_found_again_after_a_restart() {
    let pane = solo_pane(955);
    seed(&pane, "survive me");

    let path = pane.state.path().join(pane.group.as_str()).join("queue.json");
    let text = fs::read_to_string(&path).expect("the queue is written when it changes");
    let (entries, skipped) = queue::parse_snapshot(&text);
    assert_eq!(skipped, 0);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].delivery.payload.text(), Some("survive me"));
    assert_eq!(entries[0].delivery.agent_id, pane.id);
    assert_eq!(entries[0].delivery.group.as_ref(), Some(&pane.group), "the entry names the group it belongs to");
    assert!(audit_rows(&pane.reg, &pane.group, "queue-recovered").is_empty(), "nothing recovered yet (the control)");

    // A restart: a registry over the same state directory. Its first admission
    // for the group reads the file back before it mints an id.
    let again = relaunch_registry(pane.state.path());
    again
        .enqueue_text(&pane.group, "solo-9", "human", "after the restart", 7, queue::EnqueueReason::Arrival)
        .unwrap();
    let recovered = audit_rows(&again, &pane.group, "queue-recovered");
    assert!(
        recovered.iter().any(|e| e.detail["to"] == json!(pane.id)),
        "the restart finds the entry left for the old pane: {recovered:?}"
    );
}

// ---------- a settled question ----------

#[test]
fn an_answered_question_reaches_the_pane_that_asked_it() {
    let pane = solo_pane(961);
    solo_ok(&pane.reg, &pane.caller, "ask_human", json!({ "text": "Which branch?", "options": ["main", "dev"] }));
    seed(&pane, "busy");

    pane.reg.answer_question(&pane.group, "q-1", "main", humanq::AnswerSource::Webview).unwrap();

    let queued = queued_texts(&pane.reg, pane.pty);
    assert_eq!(queued.len(), 2, "the notice waits behind the pane's own entry: {queued:?}");
    assert!(queued[1].contains("answer to q-1") && queued[1].ends_with("main"), "{}", queued[1]);
    assert_eq!(pane.reg.queue_snapshot(pane.pty)[1].from, "human", "the notice is the human's word");
}

#[test]
fn a_dismissed_question_notifies_a_live_asker_and_never_a_closed_one() {
    let pane = solo_pane(962);
    let (other, other_caller) = add_solo_pane(&pane, 963);
    solo_ok(&pane.reg, &pane.caller, "ask_human", json!({ "text": "From the live pane" }));
    solo_ok(&pane.reg, &other_caller, "ask_human", json!({ "text": "From the pane that closes" }));
    pane.reg.mark_dead(&other, Some(0));
    // Seed both queues so a notice, if one were sent, would be admitted.
    seed(&pane, "busy");
    pane.reg
        .enqueue_text(&pane.group, &other, "human", "busy", 963, queue::EnqueueReason::Arrival)
        .unwrap();

    pane.reg.dismiss_question(&pane.group, "q-1", None, humanq::DismissSource::Webview).unwrap();
    pane.reg.dismiss_question(&pane.group, "q-2", None, humanq::DismissSource::Webview).unwrap();

    assert_eq!(pane.reg.queue_depth(pane.pty), 2, "the live asker was told (the control)");
    assert_eq!(pane.reg.queue_depth(963), 1, "the closed asker was not");
}

// ---------- a channel message ----------

#[test]
fn a_channel_message_reaches_the_peer_with_the_senders_identity() {
    let (reg, _state) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let (a_id, ga, a) = spawn_solo_in(&reg, &repo_dir(tmp.path(), "app"), 971);
    let (b_id, gb, _b) = spawn_solo_in(&reg, &repo_dir(tmp.path(), "other"), 972);
    reg.connect_agents(&ga, &a_id, &gb, &b_id, &a_id).unwrap();
    reg.enqueue_text(&gb, &b_id, "human", "busy", 972, queue::EnqueueReason::Arrival).unwrap();

    solo_ok(&reg, &a, "channel_send", json!({ "text": "hello from app" }));

    let queued = queued_texts(&reg, 972);
    assert_eq!(queued.len(), 2, "the message waits behind the peer's own entry: {queued:?}");
    assert!(queued[1].contains("hello from app"), "{}", queued[1]);
    assert!(queued[1].contains("(solo,"), "the line names the sender's class and repository: {}", queued[1]);
    assert_eq!(queued_texts(&reg, 971), Vec::<String>::new(), "the sender's own pane gets nothing");
}

// ---------- a closed pane ----------

#[test]
fn a_closed_pane_loses_its_token_and_is_refused_as_a_delivery_target() {
    let pane = solo_pane(981);
    let token = pane.reg.agent(&pane.id).unwrap().token;
    assert!(pane.reg.resolve_token(&token).is_some(), "an open pane's token resolves (the control)");

    pane.reg.mark_dead(&pane.id, Some(0));

    assert!(pane.reg.resolve_token(&token).is_none(), "a closed pane's token no longer resolves");
    let err = pane.reg.deliver_prompt(&pane.id, "hello?", "human", Delivery::MidSession).unwrap_err();
    assert!(err.contains("dead"), "{err}");
    assert_eq!(pane.reg.queue_depth(pane.pty), 0, "nothing was queued for it");
}

#[test]
fn a_closed_pane_cannot_be_connected_to_a_channel() {
    let pane = solo_pane(982);
    let (other, _c) = add_solo_pane(&pane, 983);
    let (third, _c3) = add_solo_pane(&pane, 984);
    pane.reg.connect_agents(&pane.group, &pane.id, &pane.group, &third, &pane.id).expect("two open panes connect (the control)");

    pane.reg.mark_dead(&other, Some(0));
    let err = pane
        .reg
        .connect_agents(&pane.group, &pane.id, &pane.group, &other, &pane.id)
        .expect_err("a closed pane is refused");
    assert!(err.contains("dead"), "{err}");
}
