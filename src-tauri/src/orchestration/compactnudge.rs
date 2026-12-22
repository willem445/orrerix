//! The compact nudge's and reinjection's pure decisions: when to nudge or
//! escalate, context-window arithmetic, compaction detection per CLI, the
//! reinjection notice and its shape, and the directive-ledger embed and cap.
//! Design note: `docs/design/compaction-settings.md`.
//!
//! Moved out of `orchestration/mod.rs` verbatim by #3498 P4
//! (`docs/design/module-layout.md`). Outbound edges (#888):
//! `crate::modelstate`, `crate::usage`. IO: fs. Sibling files it calls:
//! `persona.rs`, `spawnpolicy.rs`, `tuning.rs`.

use super::*;
/// Has this agent ACTED — reached loomux through its own MCP client — at or
/// after `since_ms`? (#535)
///
/// **The shared agent-activity predicate.** Deliberately named and shaped for
/// more than its first caller: it takes a bare timestamp pair, not a
/// reinjection, because the same question ("did the agent itself do something
/// after we pasted at T?") is the missing input everywhere loomux currently
/// infers an outcome from its own delivery machinery. `reinject_disposition`
/// (#535) is the first consumer; the unconfirmed-delivery detector (**#539**)
/// is the intended second one — `unconfirmed_disposition` (#522/#528) today
/// reads only BOX structure (is our paste still at the tail, is human text
/// outstanding) and has no activity evidence at all, which is why a pane that
/// simply got on with its work can still raise a false alarm. #539's scope is
/// **not** taken here and this fn has no second call site yet; this is only the
/// mechanism it will need, kept general so it does not have to be rebuilt.
///
/// What this signal means, precisely: **the agent's own code path executed**.
/// It is stamped once, at the `tools/call` dispatch funnel, so a `true` here
/// says a live process authenticated with this agent's token and invoked a
/// loomux tool. What it explicitly does NOT mean: **that the pane painted**.
/// Terminal output is not part of it, and must not be folded in — see
/// `reinject_disposition`'s doc for why (our own paste echoes, statusline and
/// spinner repaint frames per #480, and `idle_output_is_activity`'s whole
/// reason for existing).
///
/// **Callers comparing against a PASTE time owe a settling floor** (rev-15
/// finding 2). This fn answers "did the agent act after time T", which is not
/// the same question as "did the agent act *in response to* what we pasted at
/// T". Between deciding to paste and the Enter actually being pressed there is
/// a real window (`SUBMIT_MAX_WAIT` + the `SUBMIT_RETRY_DELAYS` tail), and any
/// call arriving inside it was decided during the agent's *previous* turn — a
/// false landed-signal of exactly the kind #112 and #522 removed elsewhere. So
/// pass `paste_ms + REINJECT_ACK_SETTLE_MS`, not `paste_ms`; see that constant
/// for the derivation. The floor lives at the call site rather than in here so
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
/// that evidence proves (#546).
///
/// **Why this is a type and not the two string literals it replaces.** The
/// same distinction has to be stated in four places — the durable audit
/// record, the lifecycle badge's label, that badge's tooltip, and the entry
/// field the badge reads — and each one previously restated it in its own
/// words. #546's finding is precisely that a claim drifted from what was
/// proven; a vocabulary that lives in one place is what stops the *next* claim
/// drifting. Every surface derives its wording from here.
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
/// The wire values (`"delivery"` / `"activity"`) are deliberately unchanged
/// from #535/#588: they name the evidence *source*, and that was always
/// accurate. What was wrong was the **claim wrapped around them** — an
/// `acked`/`confirmed` vocabulary asserting an acknowledgment that, on the
/// `LivenessOnly` arm, nobody ever made.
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

/// Canonicalize a compact-nudge role list (rev-24 review fix): drop
/// unrecognized entries and normalize every survivor to `Role::as_str()`'s
/// lowercase wire name. `workflow::kind_from_str` validates case-
/// insensitively but does not normalize — keeping the as-typed string (e.g.
/// `"Orchestrator"`) let it persist and pass validation, yet
/// `compact_nudge_role_allowed`'s lowercase comparison would then never match
/// it, silently disabling the role. Sorted + deduped for a stable
/// persisted/reported shape; an all-unrecognized/empty result falls back to
/// `["orchestrator"]` rather than disabling every role. Shared by
/// `Guardrails::clamped`, the `resumed` re-normalization in
/// `create_group_ex`, and `set_compact_nudge_roles` so the rule lives once.
pub(in crate::orchestration) fn canonicalize_compact_nudge_roles(roles: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = roles
        .into_iter()
        .filter_map(|r| workflow::kind_from_str(&r).map(|k| k.as_str().to_string()))
        .collect();
    out.sort();
    out.dedup();
    if out.is_empty() {
        out = vec![Role::Orchestrator.as_str().to_string()];
    }
    out
}

/// Compact-nudge (#287, #413 S4): the command loomux pastes to compact a `cli`
/// pane — `None` when it has none it may drive. Read off the CLI's
/// [`CliCaps::compact_command`](loomux_engine::model::CliCaps) row, the one
/// table that answers per-CLI questions (CLAUDE.md constraint 8), so admitting
/// a CLI is a row edit and a CLI's own spelling is pasted verbatim rather than
/// assumed to be `/compact`.
///
/// `Some` is also the whole admission test for `compact_nudge_tick`'s
/// per-agent loop, `request_compact`, the human's "Compact now" and the
/// orchestrator's idle-compact backstop: a pane with no command gets no paste
/// from any of them, and nothing else the loop does is worth running for a
/// pane it can never compact. An unknown CLI has no row and so no command.
///
/// `cli` comes from `Guardrails::cli_for_block` — the agent's OWN block, not
/// its class's default block (#2167). The loop reads
/// `g.cli_for_block(&a.block, a.role)` directly, and `request_compact` reaches
/// it through `OrchRegistry::cli_for_agent`. Feeding this `cli_for(role)`
/// instead is what once silently excluded every claude delegate in a
/// two-block class from compact nudges.
///
/// Before #413 S4 this was a `matches!(cli, "claude" | "copilot")` predicate:
/// every other CLI was outside the loop whatever its row said, so pi, codex
/// and opencode panes were never escalated even once their readers (#993
/// S2a–S2c) reported tokens. Gemini stays out because its row has no command:
/// its equivalent is spelled `/compress`, which S0 did not establish, and
/// pasting `/compact` there would type a command that does not exist into a
/// live pane.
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

