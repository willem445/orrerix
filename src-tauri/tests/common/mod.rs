//! Shared fixtures for the backend integration tests.
//!
//! Included with `mod common;` — this is `tests/common/mod.rs`, so cargo does
//! NOT build it as a test target of its own (only `tests/*.rs` are), and
//! CLAUDE.md constraint 4 is untouched: everything here compiles INTO the
//! including integration test, which is still where anything linking the lib
//! has to live.
//!
//! # Why this file exists (#1702)
//!
//! The defect #1702 fixes was invisible to every test in this repo for four
//! betas, and the reason is a FIXTURE SHAPE rather than a missing assertion.
//! `attention_tick` deadlocks only when an agent is simultaneously (a) running,
//! (b) bound to a pty, (c) present in the `by_pty` reverse index and (d) quiet
//! past the attention window. `attention_setup` in `orchestration/attention.rs` — the
//! helper every attention test uses — spawns agents with NO pty, so `pty_id` is
//! `None`, the per-agent mask is never reached at all, and the whole class is
//! unreachable from the suite. The soak lane has the same gap from the other
//! end: it wedges a lock deliberately and probes, so it measures what happens
//! to a VICTIM of a hold and never builds a holder out of ordinary state.
//!
//! So the generator below fabricates the shape the field has and the suite did
//! not: several agents, each pty-bound AND `by_pty`-mapped AND session-bound,
//! each carrying a session's worth of delivered prompts, each with a large
//! rendered tail. It is a generator rather than one test's inline setup because
//! #1702's siblings and the soak lane want the same subject.
#![allow(dead_code)]

use loomux_lib::orchestration::{Delivery, GroupId, OrchRegistry, Role};
use std::collections::HashMap;
use std::sync::Arc;

/// A dialog tail: what a CLI parked on a permission menu actually renders.
/// `prompt_wait_detected` reads this as a question.
pub const DIALOG_ENDING: &str = "Do you want to proceed?\n\u{276f} 1. Yes\n  2. No";

/// One fabricated long-lived orchestration session.
pub struct LongLivedSession {
    /// Every agent the generator spawned, in creation order.
    pub agent_ids: Vec<String>,
    /// `agent id -> pty id`, for the panes it bound.
    pub pty_of: HashMap<String, u32>,
    /// `agent id -> CLI session id`. Handed back because
    /// [`loomux_lib::orchestration::OrchRegistry::delivered_mask_lines`] takes
    /// the session from its CALLER (#1702) rather than resolving a pty through
    /// `by_pty` + `agents` itself — so a test that wants the record has to hold
    /// what an agent snapshot would have held.
    pub session_of: HashMap<String, String>,
    /// The LAST prompt line recorded against each agent's session — the one a
    /// resumed pane would be rendering, and the one still guaranteed to be in
    /// the record after the drop-oldest cap has evicted the rest.
    pub last_delivered: HashMap<String, String>,
    /// How many prompt deliveries were recorded against EACH agent's session.
    /// The whole point of the fixture: the record's size does not follow this.
    pub deliveries_per_agent: usize,
    /// `output_total` per agent, for `attention_tick`'s `outputs` argument.
    pub outputs: HashMap<String, u64>,
    /// An empty last-human-keystroke map — nobody has typed into these panes.
    pub no_input: HashMap<String, u64>,
}

/// How big a fabricated session is, on every axis a long-lived orchestrator
/// session actually grows along (#1702 P4).
///
/// Every field is a COUNT rather than a duration, because nothing here can
/// make a test wait a day: what "24 hours old" means to this codebase is not
/// elapsed time, it is the state a day of orchestrating leaves behind. Each
/// field below is one growth row from the #1702 plan's size table, and the
/// mapping is stated per field so a reader can check the fixture against a
/// real session rather than take the word "realistic" on trust.
#[derive(Clone, Copy, Debug)]
pub struct SessionScale {
    /// Agents still RUNNING and driving a pane. Bounded in the field by
    /// `max_agents` (ceiling 12), so this is small by construction — and it is
    /// the axis that matters: #1702's trigger needs ONE of these, and the
    /// suite had none.
    pub live_bound: usize,
    /// Agents that have exited. Plan row 1: `mark_dead` flips a status and
    /// nothing ever removes the entry, so this grows for the life of the
    /// process and every `agents.values()` scan pays for it — the attention
    /// tick every 3 s, the watchdog every 30 s, the publisher once a second
    /// per group.
    pub dead: usize,
    /// Prompt deliveries recorded against EACH live agent's session. Plan row
    /// 2: the record is drop-oldest and capped where it is written, so this is
    /// the axis the issue's own diagnosis got wrong, and the fixture carries a
    /// field-sized value precisely so the cap is exercised rather than assumed.
    pub deliveries_per_agent: usize,
    /// Audit rows written beyond the ones the spawns, binds and deaths below
    /// write themselves. Plan row 5: `audit.jsonl` is re-read and re-parsed
    /// whole by the viewer's follow mode.
    pub audit_rows: usize,
    /// Board rows. Plan row 6: `tasks.json` is unbounded (#1472), whole-file
    /// parsed, and read by `attention_tick` once per group per 3 s.
    pub board_rows: usize,
    /// Pending `ask_human` rows. Plan row 7: bounded by `humanq::PENDING_MAX`,
    /// and in the fixture for exactly that reason — a bounded axis is a claim,
    /// and a fixture that never fills it never checks the claim.
    pub pending_questions: usize,
    /// Rendered tail per live pane, in bytes.
    pub tail_bytes: usize,
}

impl Default for SessionScale {
    /// A day-old orchestrator session, sized from the plan's §3 figures.
    ///
    /// `dead: 300` is a day of an orchestrator spawning and reaping delegates
    /// at a dozen an hour. `deliveries_per_agent: 4_000` is the pane #1702 was
    /// reported on. `pending_questions` is read off `humanq::PENDING_MAX`
    /// rather than written as a literal: a fixture that seeds a bounded axis
    /// to a number of its own starts silently under-filling the moment the
    /// bound moves.
    fn default() -> Self {
        SessionScale {
            live_bound: 6,
            dead: 300,
            deliveries_per_agent: 4_000,
            audit_rows: 4_000,
            board_rows: 400,
            pending_questions: loomux_lib::orchestration::humanq::PENDING_MAX,
            tail_bytes: 16 * 1024,
        }
    }
}

/// A fabricated day-old session: the live fleet, plus everything a day of
/// orchestrating leaves behind.
///
/// Every count below is what the registry ACTUALLY holds, read back after
/// seeding rather than copied from the [`SessionScale`] that was asked for — a
/// guardrail refusal, a cap, or a rate backstop makes those two different, and
/// a fixture that reported the request would let an assertion claim a scale it
/// never ran at.
pub struct DayOldSession {
    /// The live, pty-bound, session-bound fleet — the #1702 trigger state.
    pub live: LongLivedSession,
    /// Agent ids that were spawned, bound and then killed. Still in the
    /// `agents` map, because nothing removes them.
    pub dead_ids: Vec<String>,
    /// The scale this was asked for.
    pub scale: SessionScale,
    /// Rendered pane tail per LIVE agent, keyed by agent id — the `tails`
    /// argument `attention_tick` takes.
    pub tails: HashMap<String, String>,
    /// Board rows the group's own `tasks()` returns.
    pub board_rows: usize,
    /// Pending question rows `questions()` returns.
    pub pending_questions: usize,
    /// Audit entries the viewer's window returns, and whether that window
    /// TRUNCATED — the second is the checkable half: `true` means the log is
    /// past `AUDIT_VIEW_LIMIT` and the viewer is no longer seeing all of it,
    /// which is the state a day-old session is really in.
    pub audit_window: (usize, bool),
}

impl DayOldSession {
    /// Every agent in the roster, live and dead. The population every
    /// `agents.values()` scan walks — plan row 1's cost, made assertable.
    pub fn roster_size(&self) -> usize {
        self.live.agent_ids.len() + self.dead_ids.len()
    }
}

/// Pty ids for the dead fleet. Far from the live fleet's 9000-block so a
/// failure message says which fleet a pane came from, and far from any real
/// pty id in the same binary.
const DEAD_PTY_BASE: u32 = 20_000;

/// The statuses a day-old board actually carries, in roughly the proportion a
/// real one does: mostly finished, a few in flight, a couple at a gate.
const BOARD_STATUSES: [&str; 6] = ["done", "done", "done", "in-progress", "review", "pr"];

/// A rendered pane tail of at least `bytes`, ending in `ending`.
///
/// The padding is line-shaped rather than one long line, because everything
/// that reads a tail here reads it as ROWS — `mask_loomux_notices_with_record`
/// compares row by row and `prompt_wait_detected` looks at the last few
/// non-empty ones — so a single 8 KB line would be a smaller subject than it
/// looks, not a bigger one.
pub fn padded_tail(bytes: usize, ending: &str) -> String {
    let mut s = String::with_capacity(bytes + ending.len() + 2);
    let mut row = 0usize;
    while s.len() < bytes {
        s.push_str(&format!(
            "  Compiling loomux v1.2.0 (row {row}) ... building the dependency graph\n"
        ));
        row += 1;
    }
    s.push_str(ending);
    s
}
