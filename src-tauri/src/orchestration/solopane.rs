//! Standalone panes' free pieces: the shared solo group id and the human pane
//! entry.
//! Design note: `docs/design/solo-tools.md`.

use super::*;

/// Reserved, backend-minted pseudo-group id for standalone panes without a
/// usable folder, given a channel-scoped MCP identity (#271 W3 addendum, part A).
/// Never produced by `group_id_for_repo` (which always emits `{slug}-{8hex}`)
/// — a fixed constant, so its path-segment safety held by provenance even
/// before #904; it now parses like every other id (`solo_group_id`). Registered
/// lazily
/// (`OrchRegistry::ensure_solo_group`) the first time a solo pane is created.
pub const SOLO_GROUP: &str = "__solo__";

/// [`SOLO_GROUP`] as a validated [`GroupId`] (#904).
///
/// A `GroupId` owns a `String`, so it cannot be a `const` — hence the
/// `OnceLock`, parsed once and handed out by reference so the ~10 call sites
/// read exactly as they did when the constant was a `&str`.
///
/// The `expect` is deliberate, and is the one place in #904 that can panic. It
/// is an assertion about a **literal in this file**, not about anything a
/// caller supplies: the only way to reach it is to edit `SOLO_GROUP` itself to
/// something the alphabet refuses, and
/// `parse_accepts_every_group_id_shape_the_codebase_actually_uses` asserts
/// exactly that pairing — so the test goes red before this line can ever run.
/// The alternative, an `Option` threaded through ten call sites with ten
/// different return types, buys nothing: every one of them would be handling a
/// case that cannot happen, and the handling would be the only untested code.
pub fn solo_group_id() -> &'static GroupId {
    static SOLO: std::sync::OnceLock<GroupId> = std::sync::OnceLock::new();
    SOLO.get_or_init(|| GroupId::parse(SOLO_GROUP).expect("SOLO_GROUP must be a valid group id"))
}

/// The `AgentEntry` for a pane the HUMAN's own launcher opens, where orrerix
/// mints the identity but never builds the command line.
///
/// Extracted rather than copied (#2519): this struct has around sixty fields,
/// and a hand-written copy is how a field added next month gets the
/// wrong value in one site and nothing goes red to say so.
///
/// A solo pane carries its CLI directly (`solo_cli`, because `__solo__` is one
/// pseudo-group across panes running different CLIs) — see
/// `AgentEntry::solo_cli`.
///
/// `solo_adopt`'s literal is deliberately NOT folded in here: it differs on
/// the two fields this shape makes load-bearing (`status`/`pty_id`: it adopts
/// an already-running pane), and folding it in would mean a builder rather
/// than a function, which is more machinery than it earns.
#[allow(clippy::too_many_arguments)] // the fields the two sites genuinely differ on
pub(in crate::orchestration) fn human_pane_entry(
    id: &str,
    group: GroupId,
    name: String,
    block: &str,
    role: Role,
    token: &str,
    cwd: &str,
    solo_cli: Option<String>,
) -> AgentEntry {
    AgentEntry {
        id: id.to_string(),
        group,
        name,
        name_source: NameSource::Default,
        role,
        token: token.to_string(),
        status: AgentStatus::Starting,
        pty_id: None,
        pane_id: None,
        pane_kind: None,
        forked_from: None,
        task: String::new(),
 // a human-launched pane has no board binding
        session_id: None,
        cwd: cwd.to_string(),
        branch: None, // a human-launched pane has no recorded branch
        started_ms: now_ms(),
        last_mcp_activity_ms: 0,
        solo_cli,
        last_exit_tail: None,
        killed_by: None,
    }
}

