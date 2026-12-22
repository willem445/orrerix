//! Functional tests for the orchestration backend: guardrails, role authz,
//! group isolation, persistence, audit, and the MCP dispatch surface.
//!
//! These live as integration tests (not unit tests) because test executables
//! that link the full lib need the common-controls-v6 manifest embedded via
//! `rustc-link-arg-tests` (see build.rs / test.manifest), which cargo only
//! applies to integration-test targets.

use loomux_lib::lockwatch::TrackedMutex;
// The bounded child wait, and the process-wide ceiling on readers abandoned by a
// timed-out capture.
use loomux_lib::orchestration::{
    drain_parked_readers_for_test, gh_capture_admitted, gh_capture_live_readers, gh_capture_parked_readers,
    seed_leaked_readers_for_test, wait_bounded, GH_CAPTURE_MAX_LEAKED_READERS,
};
use loomux_lib::orchestration::brand;
use loomux_lib::orchestration::mcp::dispatch;
use loomux_lib::orchestration::notify;
use loomux_lib::orchestration::queue;
use loomux_lib::orchestration::usageseries;
use loomux_lib::orchestration::GroupId;
use loomux_lib::orchestration::{
    bracketed_paste, box_occupancy_delta,
    channel_connected_event, channel_disconnected_event, channel_message_text,
    channel_updated_event, classify_human_input,
    claude_permission_mode, cli_ready, 
    ConfirmSource, DeliveryConfirmState, MonitorAction, PromptLandedMatch, PromptSubmitRecord,
    box_holds_paste, confirm_state_for, delivery_confirmed_late_notice, final_window_outcome,
    late_monitor_tick, poll_promptsubmit_hook, promptsubmit_marker_len, promptsubmit_marker_path,
    promptsubmit_records_since, prompt_landed, tier1_trusted,
    compact_command_for, 
    DEFAULT_COMPACT_CONTEXT_THRESHOLD_PERCENT,
    copilot_autopilot_prompt_detected, 
    delivery_held_cleared_event, delivery_held_detail, delivery_held_event,
    exit_cause, exit_diagnostic, exit_notice_route, ExitInitiator, ExitNoticeRoute,
    hold_for_human_input,
    hold_until_quiet, 
    pr_number, 
    normalize_remote_web_base, 
    parse_session_cost,
    prompt_wait_detected, mask_own_paste, resolve_paste_gate, resolve_ref_url,
    // #576: loomux's own notice rows are not questions.
    // #632: and the same for the CONTINUATION rows of a multi-row notice.
    mask_loomux_notices, unmaskable_framing_rows, NOTICE_MARKER,
    // #576 residual: the per-pane record of what loomux WROTE, and the mask
    // that reads it — the wrap and scrolled-off under-masks.
    mask_loomux_notices_with_record, loomux_authored_lines, 
    // #534 / #513(c): composed-grid question evidence.
    prompt_wait_match, question_hold_predicate_sampled, question_shown, grid_evidence_for,
    match_still_rendered, trustworthy_composition, witness_audit,
    // #3426: the composition the guard reads, less the input box's placeholder.
    question_visible,
    GridEvidence, QuestionMatch, QuestionNeedle, QuestionSample, QuestionWitness, QuestionWitnessed,
    // #903: the idle-composer reading, and the bounded last-resort override.
    idle_prompt_rendered, idle_prompt_row_rendered, question_override_admits, Composed,
    QUESTION_HOLD_OVERRIDE_AFTER,
    // #903: the session-keyed record of loomux's own delivered PROMPT text.
    delivered_prompt_lines, DELIVERED_PROMPT_CHARS, DELIVERED_NOTICE_CHARS,
    // #903 B2: the granted override that carries its own Enter.
    override_enter_admits, QuestionReread, QUESTION_OVERRIDE_CONSECUTIVE_READS,
    prompt_record_admits_kind,
    record_contributions_for,
    agent_acted_since, ReinjectAck, 
    retry_gate, should_confirm_copilot_autopilot,
    should_flush_before_paste, should_flush_before_paste_now, flush_stranded_text,
    write_admission, WriteAdmission, preenter_admission, hold_bound_elapsed,
    held_escalation, HeldEscalation, QUESTION_HOLD_STALE_AFTER,
    // #560: the per-pane hold EPISODE that owns the escalation clock.
    ends_hold_episode, opens_hold_episode, HoldObservation,
    // #590 L2: the host-side diagnosis for a pane holding loomux's own notice.
    undeliverable_cause, undeliverable_notice, UndeliverableCause,
    // #578: the orchestrator-target notice relay.
    OrchNoticeInbox, ORCH_NOTICE_INBOX_MAX,
    AuditEntry,
    StrandedNote, 
    // #579: front-door refusals, the losses with no queue id to report them under.
    AUDIT_VIEW_LIMIT, 
    record_aborted_preenter_outcome, 
    record_inflight_delivery, observe_ledger, LedgerView,
    drain_stranded_submit, stranded_admission_gate, stranded_detail, stranded_selfheal_action,
    // #813: a marker that cannot fire must not hold the rest of the pane queue behind it.
    stranded_marker_action, StrandedMarkerAction, StrandedRetireReason,
    // #825 M2: the badge-honesty matrix, hoisted out of the late monitor so a
    // raised chip keeps being checked after that monitor's 4h cap.
    stranded_badge_release, BadgeRelease,
    // #825 M3: the one unreleased class whose answer is a retry, not a reading.
    queuefull_readmit_gate,
    // #824: the missing half of flush_stranded_text's contract — what deliver_now
    // does when the flush DECLINES and our own text is still in the box.
    stranded_paste_guard, StrandedPasteGuard,
    StrandedAction, StrandedBlocker, STRANDED_SELFHEAL_MAX_HEALS,
    kickoff_recovery_action, KickoffDecline, KickoffRecovery,
    KICKOFF_REDELIVERY_MAX, KICKOFF_TURN_EVIDENCE_BYTES, await_cli_ready, ReadyWait,
    cli_ready_with_marker, ready_screen, ReadyMarker,
    redelivery_treatment, KickoffTreatment, stranded_reword,
    human_input_block, unconfirmed_disposition, HumanInputBlock, UnconfirmedDisposition,
    failed_arm_route, FailedArmRoute,
    box_reading, tier1_scan_bytes, BoxReading,
    // #583: the same read, measured — is `Unverifiable` the near-cap norm?
    Tier1ScanCensus,
    // #685: it was — so the window is sized in post-strip chars, by re-reading.
    Tier1Scan, TIER1_SCAN_WIDEN_ROUNDS,
    HUMAN_INPUT_BLOCK_BOUND_MS, UNCONFIRMED_ACK_SETTLE_MS, UNCONFIRMED_NOTICE_IDS_MAX,
    should_notify_unconfirmed, single_pane_autopilot_flags,
    // #2126: pi's group-local session store, its exact-suffix lookup, the
    // repo-MCP exposure scanner, the store router, and the capability that
    // replaced three `cli == "claude"` re-derivations.
    pi_repo_mcp_exposure, pi_sessions_in, premints_session_id,
    PI_UNATTENDED_FLAGS,
    // #717: the attention scan's per-pane ring read, and the byte budget it is
    // bounded to — the whole of what that issue changes is the SIZE of this
    // request, so both have to be reachable from a test.
    attention_tail, ATTENTION_SCAN_BYTES,
    strip_ansi, submit_confirmed, submit_sequence,
    blocking_ancestor, board_summaries, cap_task_notes, task_ready, task_summary, unmet_deps,
    // #1272/#1273: the derived board-level sprint, the agent-facing
    // projection both new fields had to be classified into, and the
    // closed link vocabulary the tool schema is pinned against.
    agent_task_view, current_sprint, TaskLink, TASK_LINK_TYPES,
    // #1349: the derived fingerprint of the three replace-wholesale arrays,
    // and the prefix its refusal opens with (which the board matches on).
    board_task, link_etag, STALE_LINK_ETAG_PREFIX,
    MAX_TASK_LINKS, MAX_TASK_LINK_TARGET, MAX_TASK_LINK_LABEL,
    // #3261: the description cap, which is REFUSED past rather than cut — so
    // the guard has to name the same number the refusal does.
    MAX_TASK_DESCRIPTION,
    TASK_STATUSES,
    // #1156: the strict Agile ladder, pinned against Rust literals here
    // (`the_ladder_table_is_pinned_on_the_rust_side`) and against the board's
    // copy from the OTHER side, by a guard that reads `ladder_rule`'s arms out
    // of board.rs (`test/taskboard.test.ts`).
    ladder_rule, LadderRule, TASK_KINDS,
    // #865: done-row cap on list_tasks — the pure keep/drop rule and its default.
    filter_done_rows, LIST_TASKS_DONE_CAP,
    unconfirmed_delivery_notice, delivery_eaten_notice, 
    AgentEntry, AgentRecord, AgentStatus, AttentionItem, Caller, Containment, Delivery, GroupInfo, HeldReason, HumanInput, Launch, NameSource, OrchRegistry, PasteDecision, RetryGate,
    Task, TaskNote, TaskSummary,
    PasteGate, Role, TaskPatch, UsageSnapshot, CLAUDE_UNATTENDED_ALLOW, COPILOT_AUTOPILOT_CONFIRM_KEYS,
    COPILOT_GROUP_AUTOPILOT_FLAGS, 
    SOLO_GROUP, solo_group_id, AUTOPILOT_DIALOG_WAIT, SOLO_AUTOPILOT_DIALOG_WAIT,
    SUPPORTED_CLIS,
    // #267 stage 2: gemini as a reviewer-capable CLI, and the capability table
    // that decides which classes any CLI may host.
    cli_can_host, cli_caps, cli_extra_env, codex_profile_toml, gemini_policy_toml, CodexGitAccess,
    // #3318 F1: the per-CLI fork seam, the refusal a fork gesture asks, and
    // the L1 constant both line builders select their arm from.
    fork_refusal, ForkSeam, CLAUDE_FORK_PREMINTS_CHILD_ID,
    // #3898: copilot's typed fork — the delegate refusal, and the one text a
    // Solo fork pane may be typed.
    fork_delegate_refusal, slash_fork_text,
    gemini_settings_json, CodexMcpAuth,
    CLI_CAPS, GEMINI_EDIT_DENY_TOOLS, GEMINI_READONLY_DENY_GIT, 
    // #687: the per-block model knobs — the capability rows that decide which
    // CLI can honor one, and the query the launcher reads them through.
    cli_knobs_json, CONTEXT_VARIANTS, EFFORT_LEVELS,
};
use loomux_lib::gh;
use loomux_lib::pty::{phantom_gate_tick, PtyManager};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use loomux_lib::orchestration::humanq;
use loomux_lib::orchestration::needsyou;

// #3498 P1: this target was one 71k-line file; it is now a module tree with
// one test binary, so `cargo test -p orrerix --test orchestration <filter>`
// is unchanged. `helpers` comes first and carries `#[macro_use]` because
// `macro_rules!` is textually scoped. Every module opens with `use super::*`,
// which sees the imports above and the `pub(crate)` items the globs below
// re-export — the one module namespace the single file used to be.
#[macro_use]
mod helpers;
mod guards;
mod registry;
mod deliveryqueue;
mod launch;
mod tasks;
mod sessions;
mod mcp;
mod compact;
mod attention;
mod holds;
mod janitor;
mod lifecycle;
mod promote;
mod ghpoller;
mod channels;
mod boxscan;
mod questions;
mod mqdriver;
mod composer;
mod humanquestions;
mod needsyoupanel;
mod board;
mod sprints;
mod clis;
mod usage;
mod fork;
mod palette;
mod typedfork;
mod solotools;
use loomux_lib::orchestration::{
    prompt_wait_match_with_palette, question_hold_predicate_sampled_with_palette, typed_fork_confirmed,
    typed_fork_send_plan, typed_fork_state, withdrawn_cut, PaletteRelease, TypedForkSnapshot, TypedForkState, TypedForks,
};
mod cacheage;
mod promptcost;
mod usagestore;

use helpers::*;
use registry::*;
use deliveryqueue::*;
use launch::*;
use tasks::*;
use sessions::*;
use mcp::*;
use compact::*;
use attention::*;
use holds::*;
use janitor::*;
use promote::*;
use ghpoller::*;
use channels::*;
use boxscan::*;
use questions::*;
use humanquestions::*;
use needsyoupanel::*;
use usage::*;
