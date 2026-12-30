//! Per-task sessions and resume, merge-gate actions, prototype status, review-round regressions, durable roster restore and group rejoin.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ---------- per-task sessions & resume ----------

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

// ---------- review-round regression tests ----------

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

// ---------- durable roster & orchestration restore ----------

// ---------- #485: a session only ever rejoins its OWN group ----------
// The two-groups-one-tab bug: a tab can hold panes from two orchestration
// groups, and the dormant-group Resume click used to name the group from the
// TAB (one binding per tab) rather than from the pane's own captured record.
// Every rejoin funnels through `resume_recorded_session`, so that is where a
// caller's wrong group id has to be refused — a frontend that partitions its
// placeholders correctly is a happy path, not a guarantee.

