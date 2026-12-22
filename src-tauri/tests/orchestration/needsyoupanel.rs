//! The needs-you panel and its board join.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

pub(crate) fn feedback_req(text: &str) -> needsyou::RaiseRequest {
    needsyou::RaiseRequest {
        kind: needsyou::Kind::Feedback,
        text: text.to_string(),
        task: None,
        urgency: needsyou::Urgency::Normal,
    }
}

fn demo_req(text: &str, task: &str) -> needsyou::RaiseRequest {
    needsyou::RaiseRequest {
        kind: needsyou::Kind::Demo,
        text: text.to_string(),
        task: Some(task.to_string()),
        urgency: needsyou::Urgency::Normal,
    }
}

/// A board written by the build BEFORE the item registry existed: demo-gated
/// rows, no items file, and **no migration marker**.
///
/// Removing the marker is the premise, not a trick. A group created by today's
/// build is stamped as migrated the moment it is created — correctly, since a
/// board born after the registry has nothing to migrate — so a group that
/// predates the registry is exactly one whose marker was never written.
fn write_legacy_board(dir: &tempfile::TempDir, group: &GroupId) {
    let tasks = json!([
        { "id": "t-1", "title": "Parked A", "status": "prototype", "notes": [],
          "deps": [], "related": [], "updated_ms": 1 },
        { "id": "t-2", "title": "Parked B", "status": "human-testing", "notes": [],
          "deps": [], "related": [], "updated_ms": 1 },
        { "id": "t-3", "title": "Not parked", "status": "in-progress", "notes": [],
          "deps": [], "related": [], "updated_ms": 1 },
    ]);
    let dir_g = dir.path().join(group.as_str());
    fs::create_dir_all(&dir_g).unwrap();
    fs::write(dir_g.join("tasks.json"), serde_json::to_string_pretty(&tasks).unwrap()).unwrap();
    let _ = fs::remove_file(dir_g.join("needs-you-migrated"));
}

// ---------- #1317: the panel's board join rides with its items ----------
//
// The NEEDS-YOU panel used to fetch the WHOLE board beside this read, every
// tick and on every `orch-tasks-changed`, and use it at ONE site — a point
// lookup per open item. On a long-lived group that board is mostly history, so
// the panel held a second full copy of it to answer a handful of lookups.

/// The open items for `group`, in file order — what the panel's open tier shows.
fn open_items(reg: &OrchRegistry, group: &GroupId) -> Vec<needsyou::Item> {
    reg.needs_you(group)
        .expect("needs-you.json readable")
        .into_iter()
        .filter(|i| i.status == needsyou::Status::Open)
        .collect()
}

// ---------------------------------------------------------------------------
