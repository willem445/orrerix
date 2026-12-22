//! Structured agent panes: an agent driven over its CLI's own protocol rather
//! than scraped off a PTY (#2850 S3b).
//!
//! `docs/design/harness-adapters.md` is the contract; this module is the
//! `src-tauri` half of it — the part that owns a process, a pane id and a
//! group, none of which the engine leaf may know about.
//!
//! # What a structured pane is, in this process
//!
//! A [`StructuredPane`] is a `Box<dyn AgentPane>` (today always
//! `harness::pi::PiPane`), a reserved pane id, and the bookkeeping the drainer
//! and the dialog policy need. It is registered in `OrchRegistry` by agent id,
//! and **its `AgentEntry.pty_id` stays `None` forever**.
//!
//! That last point is the load-bearing one. Every PTY-side operation —
//! `write_pty`, `resize_pty`, `PtyManager::kill` — reaches a pane through
//! `pty_id`, so a pane that never has one is unreachable from all of them by
//! construction rather than by a check at each site. The pane id it does carry
//! comes from `PtyManager::reserve_id`, the same counter `spawn_pty` mints
//! from, so the two kinds share one keyspace and cannot collide.
//!
//! # Constraint 1
//!
//! Nothing here resizes anything. There is no ConPTY to resize, and the pane
//! cell the human sees is a DOM surface (#2891) rather than an xterm.

use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::sync::Mutex;

use loomux_engine::harness::{
    AgentPane, DecisionSource, HarnessEvent, RequestId, UiAnswer, UiMethod,
};
use loomux_engine::obs::LockExt;

use super::GroupId;

/// One dialog this pane is blocked on.
#[derive(Debug, Clone)]
pub struct PendingUi {
    pub id: RequestId,
    pub method: UiMethod,
    pub title: Option<String>,
    pub message: Option<String>,
    pub options: Vec<String>,
    /// The needs-you row raised for it, so settling the dialog can resolve the
    /// human queue entry rather than leaving an orphan.
    pub needs_you: Option<String>,
    pub raised_ms: u64,
}

/// A live structured pane.
pub struct StructuredPane {
    /// The driver. `Box<dyn AgentPane>` rather than `PiPane`, because the
    /// spawn path is written harness-neutral on purpose: R2's claude arm adds
    /// a variant here and changes nothing else in this module.
    pub pane: Box<dyn AgentPane>,
    /// The id the queue, the drainer and `deliver_now` key on. From
    /// `PtyManager::reserve_id`, never from a counter of this module's own.
    pub pane_id: u32,
    pub group: GroupId,
    pub agent: String,
    /// Dialogs awaiting an answer, oldest first.
    pub pending_ui: Mutex<Vec<PendingUi>>,
    /// Bytes accepted by `send`, for the delivery receipt.
    pub sent: AtomicU64,
}

impl StructuredPane {
    /// The pane is attention-worthy while a human owes it an answer.
    ///
    /// Section 5.4: attention for a structured pane comes from the event
    /// stream and never from scraping what orrerix itself rendered — there is
    /// nothing to scrape, and a model writing prose shaped like a question
    /// grid would be read as one if there were.
    pub fn awaiting_human(&self) -> bool {
        !self.pending_ui.lock_safe().is_empty()
    }
}

/// The `delivery_from` the compose strip writes (#43) — the human typing into
/// a pane rather than an agent or loomux itself.
pub const COMPOSE_AUTHOR: &str = "human";

/// What `write_pty` says when a client tries to type into a structured pane.
///
/// A refusal rather than a silent accept, and a NAMED one rather than the
/// generic "pty not found" a missing map entry produces: the second would be
/// true but useless, and a client cannot tell it from a pane that has died.
///
/// The remedy is in the message because there IS one — a delivery goes through
/// the queue, and a dialog through `answer_pane_ui` — and a refusal that does
/// not say where the door is just moves the confusion.
pub const WRITE_PTY_REFUSAL: &str =
    "this is a structured pane: it has no terminal to type into. Deliver a turn through \
     the queue, or answer a dialog with answer_pane_ui";

/// Which `Turn` a delivery is, from the kind the queue admitted it under.
///
/// The variant is not decoration (`harness::Turn`): a structured driver renders
/// `Notice` with its marker prefix and `Human` without one, and R2's
/// `permissions.json` policy may read it. Flattening all four to a string would
/// make "who said this" unrecoverable one layer down.
///
/// `delivery_from` decides the last two rather than the `Delivery` kind,
/// because a mid-session delivery is a `Prompt` when an agent sent it, a
/// `Notice` when loomux did, and a `Human` when the compose strip did — one
/// kind, three authors.
pub fn turn_for(
    kind: loomux_engine::model::Delivery,
    from: &str,
    text: &str,
) -> loomux_engine::harness::Turn {
    use loomux_engine::harness::Turn;
    use loomux_engine::model::Delivery;
    match kind {
        Delivery::FreshKickoff | Delivery::ResumeKickoff => Turn::Kickoff(text.to_string()),
        _ if from == super::brand::AUDIT_ACTOR => Turn::Notice(text.to_string()),
        _ if from == COMPOSE_AUTHOR => Turn::Human(text.to_string()),
        _ => Turn::Prompt(text.to_string()),
    }
}

/// A pane registry, keyed by agent id.
#[derive(Default)]
pub struct StructuredPanes {
    by_agent: Mutex<HashMap<String, Arc<StructuredPane>>>,
    /// pane id -> agent id, so a delivery holding only the id can find its
    /// pane without scanning. The mirror of `by_pty`, for panes that have no
    /// pty.
    by_pane_id: Mutex<HashMap<u32, String>>,
}

impl StructuredPanes {
    pub fn insert(&self, pane: Arc<StructuredPane>) {
        self.by_pane_id
            .lock_safe()
            .insert(pane.pane_id, pane.agent.clone());
        self.by_agent.lock_safe().insert(pane.agent.clone(), pane);
    }

    pub fn get(&self, agent: &str) -> Option<Arc<StructuredPane>> {
        self.by_agent.lock_safe().get(agent).cloned()
    }

    /// The lookup `deliver_now` makes BEFORE it touches `PtyManager`.
    ///
    /// The ordering is the structural guard: a structured pane is found here
    /// and returns early, so nothing downstream can hand a reserved pane id to
    /// the PTY path.
    pub fn by_pane_id(&self, pane_id: u32) -> Option<Arc<StructuredPane>> {
        let agent = self.by_pane_id.lock_safe().get(&pane_id).cloned()?;
        self.get(&agent)
    }

    /// Is this id a structured pane? The question `write_pty` asks in order to
    /// refuse with a message that says why, rather than with the generic
    /// "pty not found" a missing map entry would produce.
    pub fn is_structured(&self, pane_id: u32) -> bool {
        self.by_pane_id.lock_safe().contains_key(&pane_id)
    }

    /// Drop a pane, returning it so the caller can run its teardown outside
    /// this lock — `PiPane::drop` waits on a child, and must never do so while
    /// the registry is held.
    pub fn remove(&self, agent: &str) -> Option<Arc<StructuredPane>> {
        let pane = self.by_agent.lock_safe().remove(agent)?;
        self.by_pane_id.lock_safe().remove(&pane.pane_id);
        Some(pane)
    }

    pub fn is_empty(&self) -> bool {
        self.by_agent.lock_safe().is_empty()
    }
}

impl super::OrchRegistry {
    /// The structured pane for this agent, if it has one.
    pub(super) fn structured_pane(&self, agent: &str) -> Option<Arc<StructuredPane>> {
        self.structured.get(agent)
    }

    /// The structured pane behind a pane id, looked up BEFORE any
    /// `PtyManager` access. See [`StructuredPanes::by_pane_id`].
    pub(super) fn structured_by_pane_id(&self, pane_id: u32) -> Option<Arc<StructuredPane>> {
        self.structured.by_pane_id(pane_id)
    }

    /// Is this pane id a structured one? Asked by `write_pty` so its refusal
    /// can say why rather than reporting a missing pty.
    pub fn pane_id_is_structured(&self, pane_id: u32) -> bool {
        self.structured.is_structured(pane_id)
    }

}

impl super::OrchRegistry {
    /// Push rendered VT bytes into this pane ring.
    ///
    /// The ring is what `get_output`, termgrid replay, thumbnails and
    /// `last_exit_tail` read, and section 5.1 keeps it fed so those five
    /// consumers work unchanged on a pane with no PTY. A pane with no ring
    /// registered yet (headless tests) drops the bytes rather than failing the
    /// drain.
    fn append_structured_output(&self, pane: &StructuredPane, bytes: &[u8]) {
        if let Some(app) = self.app.lock_safe().clone() {
            use tauri::Manager;
            app.state::<crate::pty::PtyManager>()
                .append_structured_output(pane.pane_id, bytes);
        }
    }

    /// The stream usage for one agent, if any has been reported.
    pub(super) fn stream_usage_for(&self, agent: &str) -> Option<StreamUsage> {
        self.stream_usage.lock_safe().get(agent).cloned()
    }

    /// Deliver one turn to a structured pane.
    ///
    /// This is the whole of delivery for such a pane: no readiness wait, no
    /// question gate, no typing loop, no Enter, no submit confirmation. Every
    /// one of those exists because a PTY pane cannot be ASKED whether it took
    /// the bytes; `send` returns a receipt, so none of them has anything to do
    /// here.
    pub(super) fn deliver_structured(
        &self,
        pane: &StructuredPane,
        turn: loomux_engine::harness::Turn,
    ) -> Result<u64, String> {
        let receipt = pane.pane.send(turn)?;
        pane.sent
            .store(receipt.accepted_at_bytes, std::sync::atomic::Ordering::Relaxed);
        Ok(receipt.accepted_at_bytes)
    }

}

/// The usage a structured pane reported, as the collector stores it.
///
/// A stored value rather than a computed one, which is the difference between
/// this and every other source: a transcript source RE-READS a file the CLI
/// wrote, so the figures survive a restart on their own. A stream source has no
/// file to re-read — the events were the record, and they have gone by. Losing
/// them on restart is a real limitation of this slice, stated rather than
/// hidden, and closed by reading the pane own `EventLog` back (not this slice).
#[derive(Debug, Clone, PartialEq)]
pub struct StreamUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
    pub cost_usd: Option<f64>,
    /// `None` when no cost was reported at all.
    pub estimated: Option<bool>,
    pub updated_ms: u64,
}

/// The `UsageSnapshot::source` value a structured pane writes.
///
/// A SEVENTH value in that field, and it is deliberately distinguishable from
/// the six transcript- and statusline-derived ones: these figures are what the
/// harness REPORTED over its own protocol, and a reader that cannot tell that
/// from a scrape cannot judge either.
pub const USAGE_SOURCE_STREAM: &str = "stream";
