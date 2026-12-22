//! Session digests, group lifecycle, worktree-leak fixtures, compose-strip steering and attachments.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ---------- session_digest (#250/#324 slice B, gate tightened in slice D) ----------
//
// Slice B shipped an interim worker-kind-wide gate (role_hint hadn't landed
// yet). Slice D's binding rider tightens it to `role_hint == process` — these
// tests spawn their process-pro caller against a declared `process`-hinted
// block via `process_caller`/`rails_with_process_block`, not a plain worker.

/// The default 4-block roster plus one extra `proc` block, `kind: worker`
/// with `role_hint: process` — the process-pro's own identity, distinct from
/// the plain `worker` block. Mirrors how `rails()` builds the default roster.
fn rails_with_process_block() -> Guardrails {
    let mut g = rails();
    g.blocks.push(workflow::Block {
        id: "proc".into(),
        name: "process-pro".into(),
        kind: Role::Worker,
        cli: String::new(),
        model: String::new(),
        prompt: None,
        profile: None,
        allow: vec![],
        role_hint: Some("process".into()),
        effort: String::new(),
        context: String::new(),
        remote: None,
        driver: None,
        cache_ttl_minutes: None,
    });
    g
}

/// Spawn an agent against the `proc` (`role_hint: process`) block declared by
/// [`rails_with_process_block`] and return its MCP caller.
fn process_caller(reg: &OrchRegistry, group: &GroupId) -> Caller {
    let a = reg
        .spawn_agent_ex(group, Role::Worker, Some("proc".into()), "proc", "",
                        false, None, None, None, None, None)
        .unwrap();
    reg.resolve_token(&a.token).unwrap()
}

// ---------- session_digest recurrence (#324) ----------
//
// The demo (#358) answered "what went wrong in THIS session". The
// process-pro's actual filter — "would a fresh worker on a different task in
// this repo hit the same wall?" — is a question about OTHER sessions, and
// with n=1 it could only ever be answered from the agent's own impression of
// how hard the session looked. That is the self-assessment bias #324's issue
// body was written to design out. These tests pin the mechanical answer.

#[test]
fn usage_json_write_is_atomic_and_leaves_no_temp() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    reg.upsert_usage_snapshot(&g.id, usage_snap("sess-a", "w-1", 0.50, 100, 200));

    let gdir = reg.state_root().join(g.id.as_str());
    let path = gdir.join("usage.json");
    assert!(path.is_file(), "usage.json must exist after upsert");
    // The atomic write renames its temp into place, so no `.tmp` scratch sibling
    // is left behind (the temp name now carries a pid/seq suffix, so match the
    // extension rather than a fixed name).
    let leftover_tmp = fs::read_dir(&gdir)
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.path().extension().is_some_and(|x| x == "tmp"));
    assert!(!leftover_tmp, "temp file must be cleaned up");
    // Round-trips as valid JSON with the snapshot.
    let list: Vec<UsageSnapshot> =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].key, "sess-a");
}

#[test]
fn corrupt_usage_json_is_preserved_not_silently_wiped() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let gdir = reg.state_root().join(g.id.as_str());
    fs::create_dir_all(&gdir).unwrap();
    let path = gdir.join("usage.json");
    // Simulate a half-written / hand-mangled file.
    fs::write(&path, "{ this is not valid json ").unwrap();

    // The next upsert must not treat corruption as "empty and overwrite" — it
    // preserves the bad file so no killed-agent history is silently lost.
    reg.upsert_usage_snapshot(&g.id, usage_snap("sess-b", "w-2", 1.25, 300, 400));

    let bad = gdir.join("usage.json.bad");
    assert!(bad.is_file(), "corrupt file must be preserved as usage.json.bad");
    assert_eq!(fs::read_to_string(&bad).unwrap(), "{ this is not valid json ");
    // usage.json is now valid and holds the new snapshot.
    let list: Vec<UsageSnapshot> =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].key, "sess-b");
}

#[test]
fn mixed_estimated_and_reported_totals_are_labelled_mixed() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    // One transcript-estimated snapshot and one statusline-reported one.
    reg.upsert_usage_snapshot(&g.id, usage_snap("sess-est", "w-1", 1.00, 100, 100));
    let mut reported = usage_snap("sess-rep", "w-2", 2.00, 0, 0);
    reported.source = "statusline".to_string();
    reported.estimated = false;
    reg.upsert_usage_snapshot(&g.id, reported);

    let usage = reg.group_usage(&g.id);
    // Neither agent is live (no panes), so this exercises the lifetime total.
    assert!((usage["lifetime_cost_usd"].as_f64().unwrap() - 3.00).abs() < 1e-9);
    assert_eq!(usage["lifetime_cost_basis"], "mixed",
        "estimated + reported dollars must not hide under one label");
}

// ---------- group lifecycle: summary & end-orchestration (#8) ----------

// ---------- #464: worktree-cutting fixtures must not leak %TEMP% dirs ----------

// ---------- #43: compose-strip steering + human-typing hold backstop ----------

// ---------- #72: steering-strip image attachments ----------

