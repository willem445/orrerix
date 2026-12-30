//! Agent exits: the exit diagnostic and cause, who initiated the exit, and
//! where the exit notice is routed.
//! Design note: `docs/design/orchestration.md`.

use super::*;

/// The diagnostic clause for an agent-exit notice (#281):
/// a bare exit code can't distinguish "produced real output, then failed" from
/// "exited before printing a single byte" (the resume-CLI-boots-and-
/// immediately-exits signature this issue is about) — `total_bytes == 0` names
/// that case explicitly instead of leaving the reader to guess. Only
/// ever called for an exit loomux did NOT itself cause (see `on_pty_exit`'s
/// `expected` guard), but still covers a clean, voluntary exit_code 0 that
/// happened to produce nothing — so the wording says "exited", never "died"
/// or "crashed", which would misname a graceful (if unhelpfully silent) stop
/// as a failure. Factored out as a pure function (no pty/app handle needed)
/// so it's directly unit-testable.
pub fn exit_diagnostic(tail: &str, total_bytes: u64) -> String {
    if total_bytes == 0 {
        "produced no output before exiting — it likely exited before the CLI printed \
         anything at all (a missing/corrupt session file, a rejected resume flag, or \
         a gone cwd are the usual causes)"
            .to_string()
    } else {
        format!("last output before it exited: {:?}", tail_snippet(tail, 400))
    }
}

/// The `cause` clause of an agent-exit notice — `exit_diagnostic`,
/// gated behind whether loomux itself caused this exit.
///
/// This gate exists because `PtyManager::kill` (pty.rs) removes the pty
/// handle from its live map BEFORE the waiter thread ever gets to snapshot
/// its output, so an `expected` exit (kill_agent, idle-kill, a pane close)
/// always arrives here with `tail == ""` and `total_bytes == 0` — REGARDLESS
/// of how much real work the agent actually did. Feeding that straight into
/// `exit_diagnostic` would misdiagnose a productive agent that loomux
/// deliberately stopped as having silently died before printing anything,
/// pointing it at a corrupt session file or a bad resume flag that was never
/// the issue. The diagnostic is only meaningful for an exit loomux did NOT
/// cause; an expected one gets a plain, honest "loomux stopped it" instead.
/// Pure so this gate — the actual fix — is directly unit-testable without the
/// live pty/bind machinery `on_pty_exit` itself needs.
pub fn exit_cause(expected: bool, tail: &str, total_bytes: u64) -> String {
    if expected {
        "loomux stopped it (kill or idle-timeout) — not a crash".to_string()
    } else {
        exit_diagnostic(tail, total_bytes)
    }
}

/// Who initiated an agent's termination (#533-B) — recorded on the agent's
/// own record by the code that issues the kill, BEFORE the pty is touched.
///
/// This exists because `on_pty_exit`'s `expected` flag is a property of the
/// PTY (`PtyManager::kill` inserts the id into `expected_exits`) and therefore
/// answers a different question: it says loomux closed the pane, not WHO
/// decided to. A human closing a pane and a teardown both arrive as
/// `expected: true` and are indistinguishable there — so the initiator is
/// recorded as a FACT at the call site instead of inferred at the exit site.
///
/// The variant names serialize as kebab-case strings, so they are
/// compatibility names even where the thing they name is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExitInitiator {
    /// An agent's own kill request: it asked for this exit, so being told
    /// about it is a turn spent learning what it already knows.
    Orchestrator,
    /// The idle-kill reaper. By construction it only kills IDLE agents —
    /// no task in flight, nothing to lose.
    IdleTimeout,
    /// A pane released because its work was taken over and nothing is in
    /// flight (#2501, #2811 S1). The pane is idle and its output is durable.
    DriverRelease,
    /// The lead pane of a group dying (#2519). Nobody is left to prompt: the
    /// pane an exit notice would be typed into is the one whose death caused
    /// the exit.
    LeadExit,
    /// A pane closing itself after it reported done (#203, demoted by #3040
    /// N2). Its own variant, not a reuse of `Orchestrator`, so the audit row
    /// names the true initiator. Nothing is in flight and the output is
    /// durable.
    PlannerCompleted,
}

impl ExitInitiator {
    pub fn as_str(self) -> &'static str {
        match self {
            ExitInitiator::Orchestrator => "orchestrator",
            ExitInitiator::IdleTimeout => "idle-timeout",
            ExitInitiator::DriverRelease => "driver-release",
            ExitInitiator::LeadExit => "lead-exit",
            ExitInitiator::PlannerCompleted => "planner-completed",
        }
    }
}

/// Where an agent-exit notice goes (#533-B).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitNoticeRoute {
    /// Prompt the reader — worth a turn: the exit was not initiated here and
    /// cannot be known otherwise.
    Prompt,
    /// Write the notice to the audit log and stop. The roster already reflects
    /// liveness, so a reader can look it up on demand rather than being
    /// interrupted by it.
    AuditOnly,
}

/// Route an agent-exit notice from the RECORDED initiator (#533-B).
///
/// Pure, and deliberately takes only the recorded initiator — not
/// `expected`, not the exit code, not the tail. Anything else would be the
/// inference this replaces.
///
/// **If the idle reaper ever grows a mode that kills agents with in-flight
/// work, that mode must PROMPT.** `IdleTimeout` is demoted here only
/// because the reaper is, by construction, restricted to agents that are
/// idle — no task, nothing lost. A mode that kills a stalled agent is a
/// materially different event nobody asked for and nobody can reconstruct
/// from the roster: give it its own `ExitInitiator` variant and route it to
/// `Prompt`, rather than reusing this one.
///
/// Every demoted initiator passes the actual test this function applies: the
/// reader can reconstruct the exit from the audit log and the roster. A
/// `Prompt` for each would spend a turn on announcing it.
pub fn exit_notice_route(initiator: Option<ExitInitiator>) -> ExitNoticeRoute {
    match initiator {
        Some(ExitInitiator::Orchestrator)
        | Some(ExitInitiator::IdleTimeout)
        | Some(ExitInitiator::DriverRelease)
        | Some(ExitInitiator::LeadExit)
        | Some(ExitInitiator::PlannerCompleted) => ExitNoticeRoute::AuditOnly,
        // Crash, watchdog-driven death, an agent quitting unexpectedly, a
        // human closing the pane — nobody in this process asked for it.
        None => ExitNoticeRoute::Prompt,
    }
}
