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


/// git + gh pre-approval appended to Claude's `--allowedTools` for an unattended
/// agent, so the branch→commit→PR flow runs without prompts. `Bash(git *)`
/// matches every git subcommand; a planner's denials carve commit/push back out.
///
/// **#610 — this must stay CONTIGUOUS with the `--allowedTools` flag.** Per the
/// official [CLI reference](https://code.claude.com/docs/en/cli-reference),
/// `--allowedTools` takes space-separated values in one occurrence (the page's
/// own example: `"Bash(git log *)" "Bash(git diff *)" "Read"`), so a value list
/// ends at the next flag. #417 inserted `--settings` between the tool prefix and
/// these patterns, which silently demoted them from allow rules to stray
/// positional arguments on every real spawn. Pinned by
/// `claude_allow_patterns_are_not_severed_from_the_allowedtools_flag`.
pub const CLAUDE_UNATTENDED_ALLOW: &str = "\"Bash(git *)\" \"Bash(gh *)\"";
