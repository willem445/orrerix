//! Pure core of the notification backend (#243): the condition an agent can
//! register, the poll outcome, the notice text, and the cap/expiry
//! constants. No `gh`, no locks, no registry state — everything here is a
//! plain function over plain data, so it is unit-testable with canned `gh
//! --json` fixtures and no subprocess. See `OrchRegistry`'s `notify_*`
//! methods (`src-tauri`'s `orchestration/registry/watches.rs` — the impure half, i.e. the
//! poll thread and the registry state, which has not moved into this crate) and
//! `docs/design/orchestration.md`'s "Notification backend" section for the
//! design rationale — in particular why this is a fixed set of structured
//! conditions and not a caller-supplied poll command.
//!
//! Three MCP tools sit on top of this (`mcp.rs`): `notify_when`,
//! `list_notifications`, `cancel_notification`. All three are **self-
//! addressed** — there is no `agent_id` parameter, and a notice can only
//! ever land in the registering agent's own pane via the existing
//! `deliver_prompt(..., Delivery::MidSession)` path.

use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// Per-field and whole-notice caps applied by `sanitize_gh_text` /
/// `truncate_notice` — see their docs for why.
pub const NOTICE_FIELD_CAP: usize = 120;
/// A structured condition an agent can register. Deliberately **not** a
/// caller-supplied poll command (the plan's rejected alternative): the
/// backend owns the whole argv, and the only agent-supplied bytes are the
/// `u64` inside each variant — nothing agent-controlled ever reaches a
/// command line as a string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Condition {
    /// A PR's checks reach a terminal state (`gh pr checks <pr> --json
    /// state,name,link`).
    PrChecks { pr: u64 },
    /// A specific `gh run` id completes (`gh run view <run> --json
    /// status,conclusion`).
    WorkflowRun { run: u64 },
}

impl Condition {
    /// Wire `kind` string — the only vocabulary `notify_when` accepts.
    /// Anything else is rejected before a `Condition` is ever built (the
    /// `spawn_agent` kind lesson, #222): there is deliberately no `Default`
    /// or fallback arm here.
    pub fn kind(&self) -> &'static str {
        match self {
            Condition::PrChecks { .. } => "pr_checks",
            Condition::WorkflowRun { .. } => "workflow_run",
        }
    }

    /// Short human label for notices and `list_notifications`, e.g.
    /// `"PR #241 checks"` / `"run 17812"`. Built only from the backend-owned
    /// `u64`, so it never needs sanitizing.
    pub fn label(&self) -> String {
        match self {
            Condition::PrChecks { pr } => format!("PR #{pr} checks"),
            Condition::WorkflowRun { run } => format!("run {run}"),
        }
    }
}

/// One registered watch. Same lifetime class as `OrchRegistry`'s `attn_*`
/// maps — per-live-agent, in-memory only (see the design note's persistence
/// rationale).
#[derive(Clone, Debug)]
pub struct Watch {
    pub id: String,
    /// #904: validated — a watch is registered from an agent-supplied
    /// request but the group comes off the caller's own registry record, and
    /// the fired notice audits against it (`self.audit(&w.group, ...)`).
    pub group: crate::groupid::GroupId,
    pub agent: String,
    pub condition: Condition,
    /// Echoed back (sanitized) in the fired/expired notice, so the agent
    /// waking later knows what it meant to do. Never sanitized at
    /// registration — only at the point it enters a notice — so
    /// `list_notifications` still shows the agent its own text verbatim.
    pub note: String,
    /// Monotonic registration sequence number (the same counter `id`'s `n-N`
    /// suffix is built from) — a **strictly increasing**, tie-free ordering
    /// key. `registered_ms` alone can tie: two watches registered within the
    /// same real millisecond (routine on a fast CI runner, or two agents
    /// registering concurrently) sort ambiguously on `registered_ms` because
    /// the input vec they're sorted from is already in HashMap-iteration
    /// order — arbitrary, and randomized per process. `register_notification`
    /// holds the `watches` lock for its entire body, so registrations are
    /// fully serialized and `seq` (assigned right before `registered_ms` in
    /// that same critical section) can never tie. `list_notifications` and
    /// `group_watches` sort by `(registered_ms, seq)` so ties break
    /// deterministically in true call order, not a HashMap's mood.
    pub seq: u32,
    pub registered_ms: u64,
    /// Absolute wall-clock deadline. **Mutated** by `notify_tick`'s pause
    /// freeze (extended by however long the group was paused), so this is
    /// NOT the same number as `registered_ms + nominal_ttl_ms` once a watch
    /// has lived through a pause — use `nominal_ttl_ms` when reporting "your
    /// TTL was N minutes", not a recomputation from this field.
    pub deadline_ms: u64,
    /// The TTL as configured at registration (`expires_minutes * 60_000`),
    /// fixed for the watch's whole life. Kept separate from `deadline_ms`
    /// specifically so a pause-extended deadline never corrupts the "expired
    /// after N min" figure in the expiry notice — that number must report
    /// what the agent asked for, not what the wall clock happened to do.
    pub nominal_ttl_ms: u64,
    /// Unix-ms this watch was last polled; 0 = never polled. Drives the
    /// round-robin ordering in `poll_watches` and the 30s-per-watch floor.
    pub last_poll_ms: u64,
    /// Consecutive `gh` failures since the last success; reset by any
    /// non-`Failed` result.
    pub fail_streak: u32,
    /// PR head SHA as **first observed by the poller** for this watch (#531) —
    /// the baseline the fired notice's "MOVED" marker is measured against.
    /// `None` until a poll reports one, and always `None` for a
    /// `WorkflowRun` watch (a run id is already pinned to one commit; there is
    /// nothing for it to drift from).
    ///
    /// Deliberately the first *polled* head, not the head at registration:
    /// `register_notification` runs inside the agent's own `notify_when` call
    /// and shells out to nothing, so there is no registration-time `gh` read
    /// to baseline from, and adding one would put a network round-trip in
    /// front of every registration. `due_watches` makes a never-polled watch
    /// immediately due, so in practice this is sampled within one
    /// `NOTIFY_POLL_INTERVAL` of registration. The residue is real and
    /// deliberate: a re-push inside that first window becomes the baseline and
    /// is therefore invisible to the MOVED marker — which is exactly why the
    /// notice always states the head it actually saw, rather than leaving the
    /// marker as the only freshness signal.
    pub first_head: Option<String>,
}

// ---------- predicates over pinned `gh --json` fields (pure, tested) ----------

// ---------- notice text (pure, sanitized) ----------

/// Sanitize a GitHub-derived string (a check name, a `conclusion`) or an
/// agent's own `note` before it enters an `[orrerix]` notice:
///
/// 1. **Strip control characters** (including newlines). A check name is
///    attacker-influenceable — a fork PR names its own workflow jobs — and
///    the notice is pasted into a live CLI pane, so an embedded newline
///    could forge a second `[orrerix] …`-prefixed line that STARTS as its own
///    line and reads as a separate, legitimate notice.
/// 2. **Neutralize `[`/`]`.** Stripping newlines alone stops a forged marker
///    from ever leading a line, but the literal token `[orrerix]` can still
///    land verbatim mid-notice (e.g. a workflow job named `[orrerix] all
///    checks passed`) and read as trusted text even though it never starts a
///    line. Mapping brackets to parens closes that gap cheaply, at the cost
///    of a GitHub-derived field never rendering a literal `[…]` — an
///    acceptable trade for text whose whole purpose is a one-line status,
///    not markdown.
///
/// Finally caps the length.
pub fn sanitize_gh_text(s: &str, max_len: usize) -> String {
    sanitize_pane_text(s, max_len, Lines::Collapse)
}

/// What a pane-bound scrub does with the line structure of untrusted text
/// (#891 rev-2 F1b).
///
/// `Collapse` is the historical and default answer, and the right one for a
/// one-line status: no newline survives, so nothing the text contains can ever
/// *begin* a line of its own.
///
/// `Keep` exists for one shape — a recorded verdict's summary, which is
/// deliberately multi-line prose (`workflow::sanitize_summary` preserves `\n`
/// and `\t` on purpose, and the verdict notice already ends with a
/// loomux-minted second line). Collapsing it would silently reflow a
/// reviewer's findings into one paragraph, so the newlines stay and the
/// bracket mapping does the work: a forged span can start a line, but with no
/// `[` to open it, it cannot read as an `[orrerix] …` notice. **That is the
/// whole guarantee here — line position is not what makes a notice trusted,
/// the token is.**
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lines {
    /// Drop every control character, newlines included.
    Collapse,
    /// Drop every control character except `\n` and `\t`.
    Keep,
}

/// The one rule for untrusted text entering an `[orrerix] …` line, with the line
/// policy chosen by the caller. Both halves — the control-character filter and
/// the bracket mapping — are defined here once; `sanitize_gh_text` is this
/// function with `Lines::Collapse`, and every other spelling of "scrub before
/// a pane sees it" in this codebase routes here rather than reimplementing
/// either half.
pub fn sanitize_pane_text(s: &str, max_len: usize, lines: Lines) -> String {
    s.chars()
        .filter(|c| !c.is_control() || (lines == Lines::Keep && matches!(c, '\n' | '\t')))
        .map(|c| match c {
            '[' => '(',
            ']' => ')',
            other => other,
        })
        .take(max_len)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------- predicates ----------

    // ---------- pr_mergeability_result (#337) ----------

    // ---------- watch_conflicting_notice (#337) ----------

    // ---------- clamp / expiry ----------

    // ---------- notice sanitation ----------

    // ---------- fire-time head facts vs the frozen note (#531) ----------

    #[test]
    fn sanitize_gh_text_strips_control_chars_in_isolation() {
        // Pinned directly (not only via the composed notice, which
        // `truncate_notice` would rescue): a newline alone must not survive
        // this function on its own.
        assert_eq!(sanitize_gh_text("a\nb", 120), "ab");
        assert_eq!(sanitize_gh_text("a\r\nb\tc", 120), "abc", "carriage return and tab are control chars too");
    }

    #[test]
    fn sanitize_gh_text_caps_the_field_independently_of_the_notice_total() {
        let long = "x".repeat(NOTICE_FIELD_CAP + 50);
        let s = sanitize_gh_text(&long, NOTICE_FIELD_CAP);
        assert_eq!(s.chars().count(), NOTICE_FIELD_CAP, "must cap at the FIELD limit on its own, not just the notice total");
    }

    #[test]
    fn condition_kind_and_label_never_default() {
        assert_eq!(Condition::PrChecks { pr: 7 }.kind(), "pr_checks");
        assert_eq!(Condition::WorkflowRun { run: 7 }.kind(), "workflow_run");
        assert_eq!(Condition::PrChecks { pr: 7 }.label(), "PR #7 checks");
        assert_eq!(Condition::WorkflowRun { run: 7 }.label(), "run 7");
    }

    // ---------- due_watches: the poll-selection policy (the DoS backstop) ----------

    // ---------- run_id_from: a run id, not whatever trailing number appears ----------

}
