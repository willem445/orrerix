//! Per-task sessions and resume, merge-gate actions, prototype status, review-round regressions, durable roster restore and group rejoin.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ---------- per-task sessions & resume ----------

#[test]
fn task_board_tracks_sessions_for_followups() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let t = reg.upsert_task(&g.id, "orch-1", None, patch(Some("Add retries"), None, None)).unwrap();
    let mut p = patch(None, Some("in-progress"), None);
    p.session = Some("11112222-3333-4444-8555-666677778888".into());
    p.assignee = Some("w-1".into());
    let t = reg.upsert_task(&g.id, "orch-1", Some(&t.id), p).unwrap();
    assert_eq!(t.session.as_deref(), Some("11112222-3333-4444-8555-666677778888"));
    // Survives the round-trip through disk.
    let stored = &reg.tasks(&g.id)[0];
    assert_eq!(stored.session, t.session);
    assert_eq!(stored.assignee.as_deref(), Some("w-1"));
}

// ---------- merge-gate actions (#9) ----------

#[test]
fn remote_web_base_normalizes_every_git_url_shape() {
    // scp-like, https (with/without .git), ssh with a port, trailing slash.
    let cases = [
        ("git@github.com:willem445/orrerix.git", "https://github.com/willem445/orrerix"),
        ("https://github.com/willem445/orrerix.git", "https://github.com/willem445/orrerix"),
        ("https://github.com/willem445/orrerix", "https://github.com/willem445/orrerix"),
        ("ssh://git@github.com:22/willem445/orrerix.git", "https://github.com/willem445/orrerix"),
        ("https://token@github.com/o/r/", "https://github.com/o/r"),
        // Self-hosted host survives (GitHub path scheme is assumed downstream).
        ("git@git.example.com:team/app.git", "https://git.example.com/team/app"),
    ];
    for (url, want) in cases {
        assert_eq!(normalize_remote_web_base(url).as_deref(), Some(want), "for {url}");
    }
    // Junk that can't be turned into a link.
    for bad in ["", "not-a-url", "https://", "git@github.com", "file:///tmp/x"] {
        assert!(normalize_remote_web_base(bad).is_none(), "{bad:?} must not resolve");
    }
}

#[test]
fn resolve_ref_url_handles_numbers_and_passthrough() {
    let base = Some("https://github.com/o/r");
    // Bare number and #-prefixed both resolve; issue vs pr picks the segment.
    assert_eq!(resolve_ref_url(base, "issue", "#9").as_deref(), Some("https://github.com/o/r/issues/9"));
    assert_eq!(resolve_ref_url(base, "pr", "42").as_deref(), Some("https://github.com/o/r/pull/42"));
    // A `GH-12`-style prefix resolves to its digit run (comment ↔ behavior).
    assert_eq!(resolve_ref_url(base, "issue", "GH-12").as_deref(), Some("https://github.com/o/r/issues/12"));
    // A full URL is used verbatim — even with no remote base available.
    let url = "https://github.com/o/r/pull/7";
    assert_eq!(resolve_ref_url(None, "pr", url).as_deref(), Some(url));
    // A bare number with no remote can't be resolved.
    assert!(resolve_ref_url(None, "issue", "9").is_none());
    // Non-numeric junk resolves to nothing.
    assert!(resolve_ref_url(base, "issue", "later").is_none());
}

// ---------- #147: prototype status + proceed workflow ----------

#[test]
fn prototype_is_a_valid_status() {
    // The board must accept `prototype` on a write — it's a first-class status,
    // not a free-text label. (The frontend picker mirrors TASK_STATUSES.)
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let t = reg.upsert_task(&g.id, "orch-1", None, patch(Some("Demo the thing"), None, None)).unwrap();
    let after = reg.upsert_task(&g.id, "orch-1", Some(&t.id), patch(None, Some("prototype"), None)).unwrap();
    assert_eq!(after.status, "prototype");
}

// ---------- review-round regression tests ----------

#[test]
fn audit_log_of_unknown_group_is_empty() {
    let (reg, _d) = test_registry();
    assert!(reg.audit_log(&parse_gid("no-such-group")).is_empty());
}

/// A detail payload the size of a real one (agent-exit records carry summaries,
/// prompt records carry whole prompts). Fat details are what made #240 visible:
/// the wider the record, the wider the window for two writers to interleave.
fn fat_detail(thread: usize, seq: usize) -> Value {
    json!({ "thread": thread, "seq": seq, "summary": "x".repeat(4096) })
}

/// Every non-blank line of `text` must parse as JSON; returns the entries.
/// Panics with a truncated sample of the first bad line — the #240 signature is
/// character-level interleaving (`{{""actionaction""::…`), which is far easier
/// to recognize from the raw line than from a parse error.
fn assert_all_lines_parse(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(v) => out.push(v),
            Err(e) => panic!(
                "audit line {i} is corrupt ({e}); every append must land as one whole line.\n\
                 first 160 bytes: {sample}",
                sample = line.chars().take(160).collect::<String>()
            ),
        }
    }
    out
}

/// #240: concurrent `audit` calls (mass agent-exit at shutdown, background
/// delivery threads) must each land as one whole line. The old writer
/// `Display`-formatted the record straight onto the file handle, which emits
/// many small writes per record — `O_APPEND` is atomic per *syscall*, so the
/// records interleaved token by token and the log became unparseable.
#[test]
fn concurrent_audit_appends_land_as_whole_lines() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    const THREADS: usize = 8;
    const PER_THREAD: usize = 40;

    std::thread::scope(|s| {
        for t in 0..THREADS {
            let reg = &reg;
            let gid = &g.id;
            s.spawn(move || {
                for i in 0..PER_THREAD {
                    reg.audit(gid, &format!("w-{t}"), "agent-exit", fat_detail(t, i));
                }
            });
        }
    });

    let text = fs::read_to_string(reg.state_root().join(g.id.as_str()).join("audit.jsonl")).unwrap();
    let entries = assert_all_lines_parse(&text);
    let exits = entries.iter().filter(|v| v["action"] == "agent-exit").count();
    assert_eq!(exits, THREADS * PER_THREAD, "every concurrent append must survive as one record");
}

// ---------- durable roster & orchestration restore ----------

// ---------- #485: a session only ever rejoins its OWN group ----------
// The two-groups-one-tab bug: a tab can hold panes from two orchestration
// groups, and the dormant-group Resume click used to name the group from the
// TAB (one binding per tab) rather than from the pane's own captured record.
// Every rejoin funnels through `resume_recorded_session`, so that is where a
// caller's wrong group id has to be refused — a frontend that partitions its
// placeholders correctly is a happy path, not a guarantee.

