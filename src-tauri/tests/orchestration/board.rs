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
