//! Claude Code's adapter: its allow/deny tool lists, the read-only and
//! question-deny settings, the compact hook script and settings, the
//! permission mode, and the `--model` argument.
//! Design note: `docs/design/compaction-settings.md`.
//!
//! Moved out of `orchestration/mod.rs` verbatim by #3498 P4
//! (`docs/design/module-layout.md`). Outbound edges (#888): no `tauri`,
//! `PtyManager`, `OrchRegistry` or other `src-tauri` module. It calls no
//! sibling file.

use super::*;

thread_local! {
    /// Test seam for [`claude_cached_version`]: `Some(v)` answers `v` on the
    /// calling thread only, so parallel test threads never see each other's
    /// version and nothing spawns a real `claude --version` to fill the cache.
    static CLAUDE_VERSION_OVERRIDE: std::cell::RefCell<Option<Option<String>>> = const { std::cell::RefCell::new(None) };
}

/// Claude Code's permission mode for an (un)attended agent: its native `auto`
/// preset when unattended (what a human uses interactively), else `acceptEdits`.
pub fn claude_permission_mode(unattended: bool) -> &'static str {
    if unattended {
        "auto"
    } else {
        "acceptEdits"
    }
}

