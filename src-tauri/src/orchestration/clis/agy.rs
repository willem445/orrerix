//! Antigravity (`agy`) launch constants (#3919). The vendor facts behind them
//! are cited in `docs/design/antigravity.md`.

/// The flags the Solo autopilot toggle adds on an `agy` pane. Decision D3 is
/// settled on #3919. With the toggle on, this flag is added. With it off, no flag
/// is added, and agy runs in its default mode.
///
/// agy's permission page names this flag as `always-proceed`: it "runs
/// commands, web requests, and MCP tools without asking unless an ask or deny
/// rule matches". Deny rules in the user's own settings still apply.
pub const AGY_UNATTENDED_FLAGS: &str = "--dangerously-skip-permissions";
