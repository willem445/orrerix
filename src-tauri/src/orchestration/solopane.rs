//! Standalone and lead panes' free pieces: the solo group id, the lead marker,
//! the human pane entry and the lead's MCP arguments.
//! Design note: `docs/design/lead-pane.md`.
//!
//! Moved out of `orchestration/mod.rs` verbatim by #3498 P4
//! (`docs/design/module-layout.md`). Outbound edges (#888): no `tauri`,
//! `PtyManager`, `OrchRegistry` or other `src-tauri` module. Sibling files it
//! calls: `agentmodel.rs`, `clis/mod.rs`, `persona.rs`.

use super::*;

/// Reserved, backend-minted pseudo-group id for standalone (non-orchestration)
/// panes given a channel-scoped MCP identity (#271 W3 addendum, part A).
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

/// The `AgentEntry` for a pane the HUMAN's own launcher opens — a solo pane or
/// a lead — where orrerix mints the identity but never builds the command line.
///
/// Extracted rather than copied (#2519): this struct has around sixty fields
/// and four construction sites, and the two that share every one of these
/// defaults are exactly the two human-launched ones. A fifth hand-written copy
/// is how a field added next month gets the wrong value in one site and nothing
/// goes red to say so.
///
/// Every field below is the value BOTH sites already had, unchanged. What the
/// two genuinely differ on is the argument list: a solo pane carries its CLI
/// directly (`solo_cli`, because `__solo__` is one pseudo-group across panes
/// running different CLIs), while a lead's comes from its block like any other
/// group member's — see `AgentEntry::solo_cli`.
///
/// `spawn_agent_ex`'s and `register_orchestrator_pane`'s literals are
/// deliberately NOT folded in here: those two carry a session id, a task, a
/// branch, a board binding and a resolved contract carrier, so they would each
/// need a post-construction fixup for most of what they set. `solo_adopt`'s is
/// the one remaining near-twin, and it differs on the two fields this shape
/// makes load-bearing (`status`/`pty_id`: it adopts an already-running pane);
/// folding it in would mean a builder rather than a function, which is more
/// machinery than three call sites earn.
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
        block: block.to_string(),
        role,
        token: token.to_string(),
        status: AgentStatus::Starting,
        pty_id: None,
        pane_id: None,
        pane_kind: None,
        forked_from: None,
        task: String::new(),
        task_id: None, // a human-launched pane has no board binding
        session_id: None,
        cwd: cwd.to_string(),
        branch: None, // neither class is part of the multi-agent worktree/branch model
        idle_since_ms: None,
        started_ms: now_ms(),
        last_progress_ms: now_ms(),
        last_mcp_activity_ms: 0,
        // Neither class is idle-ticked (the tick is `Role::Orchestrator`-only);
        // inert for both.
        last_output_progress_ms: now_ms(),
        last_output_total: 0,
        watchdog_notified: false,
        watchdog_watch_suppressed: false,
        watchdog_drive_suppressed: false,
        idle_tick_notified: false,
        compact_nudge_notified: false,
        compact_nudge_last_output_total: 0,
        compact_requested: false,
        compact_pending: false,
        compact_seen_busy: false,
        compact_pending_baseline_tokens: None,
        compact_pending_baseline_marker_count: None,
        compact_pending_trusted: false,
        compact_reinject_attempted_ms: None,
        compact_reinject_attempts: 0,
        compact_reinject_busy_deferred: false,
        compact_pending_armed_ms: None,
        compact_last_lost_reason: None,
        compact_last_lost_ms: None,
        compact_last_ack: None,
        compact_last_ack_ms: None,
        last_context_tokens: None,
        last_context_model: None,
        last_context_window: None,
        last_context_window_rounded: false,
        last_context_effort: None,
        last_context_source: None,
        compact_inference_guard_until_ms: 0,
        compact_hook_precompact_seen_ms: None,
        compact_hook_sessionstart_seen_ms: None,
        compact_hook_postcompact_seen_ms: None,
        compact_hook_postcompact_first_seen_ms: None,
        compact_pending_evidence: None,
        compact_hook_native_notice_delivered: false,
        // A solo pane has no group/persona system at all, and a lead's contract
        // rides in its kickoff rather than in a system layer — so `KickoffOnly`,
        // the enum's own default, is the accurate value for both rather than
        // merely the conservative one.
        contract_carrier: ContractCarrier::default(),
        last_state_write_ms: 0,
        compact_escalation_notified: false,
        cache_idle_nudge_latched: false,
        idle_tick_skip_rearm_ms: 0,
        solo_cli,
        last_exit_tail: None,
        killed_by: None,
    }
}

