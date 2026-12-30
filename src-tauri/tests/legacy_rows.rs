//! Rows written by the removed orchestration backend must still decode.
//!
//! The data directory keeps the files a group wrote: the task board, the
//! question file, the needs-you file and the agent records. The orchestration
//! roles (`orchestrator`, `worker`, `reviewer`, `planner`, `manager`, `lead`,
//! `quick`) no longer exist, but the strings that name them sit in those files
//! (an assignee, an asker, a raiser, a record's `role` and `block`). Every
//! reader of these files takes those fields as plain strings, so a legacy row
//! decodes the same as a current one. These tests pin that: a reader that
//! started to parse the field into an enum would fail every old board.

use loomux_lib::orchestration::{humanq, needsyou, AgentRecord, Task};

#[test]
fn a_task_row_assigned_to_a_removed_role_still_decodes() {
    let row = r#"{"id":"t-4","title":"Fix the thing","status":"in-progress",
        "assignee":"w-3","session":"s-1","notes":[],"updated_ms":5}"#;
    let task: Task = serde_json::from_str(row).expect("legacy task row decodes");
    assert_eq!(task.assignee.as_deref(), Some("w-3"));
}

#[test]
fn a_question_asked_by_an_orchestrator_still_decodes() {
    let row = r#"{"id":"q-1","asker":"orch-1","text":"Which way?","status":"pending","created_ms":9}"#;
    let q: humanq::Question = serde_json::from_str(row).expect("legacy question row decodes");
    assert_eq!(q.asker, "orch-1");
    assert_eq!(q.status, humanq::Status::Pending);
}

#[test]
fn a_needs_you_item_raised_by_a_removed_role_still_decodes() {
    let row = r#"{"id":"n-1","kind":"demo","raiser":"mgr-1","text":"Look at this","status":"open"}"#;
    let item: needsyou::Item = serde_json::from_str(row).expect("legacy needs-you row decodes");
    assert_eq!(item.raiser, "mgr-1");
}

#[test]
fn an_agent_record_with_a_removed_role_and_block_still_decodes() {
    let row = r#"{"id":"rev-2","role":"reviewer","block":"reviewer-deep","name":"Rev","session":null,
        "cwd":"C:/work","status":"dead","updated_ms":7}"#;
    let rec: AgentRecord = serde_json::from_str(row).expect("legacy agent record decodes");
    assert_eq!(rec.role, "reviewer");
}
