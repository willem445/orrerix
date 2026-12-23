//! Compaction's pure decisions: the agent-activity predicate, the evidence
//! vocabulary for a re-grounding phase, and the per-CLI compact command.
//! Design note: `docs/design/compaction-settings.md`.

use super::*;
/// Has this agent ACTED — reached loomux through its own MCP client — at or
/// after `since_ms`? (#535)
///
/// **The shared agent-activity predicate.** It takes a bare timestamp pair
/// because the same question ("did the agent itself do something after we
/// pasted at T?") is the input wherever loomux would otherwise infer an
/// outcome from its own delivery machinery. The unconfirmed-delivery detector
/// (#539) calls it.
///
/// What this signal means, precisely: **the agent's own code path executed**.
/// It is stamped once, at the `tools/call` dispatch funnel, so a `true` here
/// says a live process authenticated with this agent's token and invoked a
/// loomux tool. What it explicitly does NOT mean: **that the pane painted**.
/// Terminal output is not part of it, and must not be folded in: our own paste
/// echoes and statusline and spinner repaint frames (#480) would count as
/// activity.
///
/// **Callers comparing against a PASTE time owe a settling floor.** This fn answers "did the agent act after time T", which is not
/// the same question as "did the agent act *in response to* what we pasted at
/// T". Between deciding to paste and the Enter actually being pressed there is
/// a real window (`SUBMIT_MAX_WAIT` + the `SUBMIT_RETRY_DELAYS` tail), and any
/// call arriving inside it was decided during the agent's *previous* turn — a
/// false landed-signal of exactly the kind #112 and #522 removed elsewhere. So
/// pass `paste_ms + UNCONFIRMED_ACK_SETTLE_MS`, not `paste_ms`; see that
/// constant for the derivation. The floor lives at the call site rather than in here so
/// this stays a bare, reusable timestamp comparison — but a caller that skips
/// it is wrong, not merely stricter.
///
/// The comparison is `>=` rather than `>` purely as a boundary convention, so
/// a stamp landing in the same millisecond as `since_ms` counts. Nothing rests
/// on that choice once the settling floor above is applied — it is not a claim
/// that an agent can answer within a millisecond.
///
/// `last_mcp_activity_ms == 0` is "never called" (`AgentEntry`'s seed) and can
/// never satisfy a real `since_ms`, so a never-calling agent falls through to
/// whatever its caller's unchanged path is.
pub fn agent_acted_since(last_mcp_activity_ms: u64, since_ms: u64) -> bool {
    last_mcp_activity_ms > 0 && last_mcp_activity_ms >= since_ms
}

/// WHICH evidence closed a re-grounding phase — and, in words, exactly what
/// that evidence proves (#546). No production path produces it today; the
/// type keeps the vocabulary and its wire values in one place.
///
/// **The two are not equally strong, and neither proves what the phase is
/// named after.**
///
/// - [`Delivered`](Self::Delivered) — `confirmed_delivery`: loomux's own submit
///   sampler watched the notice's Enter land. That is evidence about **our
///   paste**: the re-grounding text reached the agent's input box and was
///   submitted.
/// - [`LivenessOnly`](Self::LivenessOnly) — `acked`
///   ([`agent_acted_since`]): the agent's own process reached loomux through a
///   token-authenticated `tools/call` after the settling floor. That is
///   evidence about **the agent**: it is alive and executing. It says nothing
///   whatever about our paste.
///
/// **Neither proves the re-grounding was READ.** #546 weighed the three ways
/// it could be proven and every one was declined on this project's standing
/// constraints: an acknowledgment marker makes re-grounding a two-party
/// protocol every agent CLI has to cooperate with, and correlating the
/// activity stamp against the paste content is exactly the heuristic
/// inference #112 removed. So the honest move is the one an audit record can
/// actually support: **say what was observed, never what was hoped.**
/// [`proves`](Self::proves) / [`does_not_prove`](Self::does_not_prove) are
/// written into the record itself so a reader is not required to already know
/// which of the two `source` values is the weak one.
///
/// The wire values (`"delivery"` / `"activity"`) name the evidence *source*.
/// They do not claim an acknowledgment that, on the `LivenessOnly` arm,
/// nobody made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReinjectAck {
    /// Our submit sampler saw the Enter land. Evidence about the paste.
    #[serde(rename = "delivery")]
    Delivered,
    /// The agent called a loomux tool afterwards. Evidence about the agent.
    #[serde(rename = "activity")]
    LivenessOnly,
}

/// The command loomux pastes to compact a `cli` pane (#287, #413 S4) — `None`
/// when it has none it may drive. Read off the CLI's
/// [`CliCaps::compact_command`](loomux_engine::model::CliCaps) row, the one
/// table that answers per-CLI questions (CLAUDE.md constraint 8), so admitting
/// a CLI is a row edit and a CLI's own spelling is pasted verbatim rather than
/// assumed to be `/compact`.
///
/// `Some` is also the whole admission test for the usage panel's
/// `compact_supported` flag: a pane with no command gets no compact paste.
/// An unknown CLI has no row and so no command.
///
/// `cli` is the pane's own CLI (`OrchRegistry::cli_for_agent`).
///
/// Gemini stays out because its row has no command: its equivalent is spelled
/// `/compress`, which S0 did not establish, and pasting `/compact` there would
/// type a command that does not exist into a live pane.
pub fn compact_command_for(cli: &str) -> Option<&'static str> {
    let over = COMPACT_COMMAND_OVERRIDE
        .with(|c| c.borrow().as_ref().and_then(|(k, spelling)| (k.as_str() == cli).then_some(*spelling)));
    if over.is_some() {
        return over;
    }
    loomux_engine::model::cli_caps(cli).and_then(|caps| caps.compact_command)
}

thread_local! {
    /// Test seam for [`compact_command_for`]: `(cli, spelling)` answered in
    /// place of that CLI's row, on the calling thread only (#413 S4 review).
    /// Every row that carries a command spells it `/compact`, so without a
    /// spelling no row has, a paste site that hard-coded `"/compact"` would pass
    /// every test that reads the row — the specimen would be outside the class
    /// it witnesses. `None` in production, always.
    static COMPACT_COMMAND_OVERRIDE: std::cell::RefCell<Option<(String, &'static str)>> =
        const { std::cell::RefCell::new(None) };
}

