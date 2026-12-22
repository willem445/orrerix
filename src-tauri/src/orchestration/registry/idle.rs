//! Idleness and attention: pause and resume, the idle-kill reaper, the
//! stalled-agent watchdog, the orchestrator idle tick and its budget
//! enforcement, the low-disk backstop, and attention routing (which pane
//! needs the human: `attention_*`, `ack_attention`), with each concern's
//! `run_*` background loop, as an `impl OrchRegistry` block (#3498). The
//! design is `docs/design/orchestration.md`; the loops' liveness is
//! `docs/design/lock-liveness.md`.

use super::*;

impl OrchRegistry {
    // ---------- cost containment: pause, idle-kill, spawn-rate, usage ----------

    /// Whether a group is currently paused (prompts/kickoffs suppressed).
    pub fn is_paused(&self, group: &GroupId) -> bool {
        self.paused.lock_safe().contains(group)
    }

    /// Gate one cadenced backend tick (#1609, plan §3 Phase 2.1 item 3).
    ///
    /// `None` means SKIP this tick: the registry is wedged, and a tick that
    /// runs anyway just adds one more parked thread to the pile #1600 §1.2 is
    /// about. `Some(scope)` means run, with the body inside a
    /// [`budget::MutationScope`] so no enclosing budget can ever unwind a
    /// half-applied mutation out of a tick.
    ///
    /// **It probes `agents` and `groups` rather than "the tick's own entry
    /// lock", and that is a deliberate correction to the plan's wording.** The
    /// entry lock is not a usable concept here: three of these ticks enter
    /// through `agent_output_totals`/`attention_inputs`, whose first
    /// acquisition is `app` — a trivial cell that says nothing about whether
    /// the registry is wedged — and then park on `agents` two frames down.
    /// Bounding whichever lock happens to be lexically first would produce a
    /// gate that passes and a tick that parks anyway. `agents` and `groups` are
    /// the registry's two core maps — every agent-scoped and every
    /// group-scoped read goes through one of them — so a tick that clears both
    /// is one the registry can currently serve. (Stated structurally rather
    /// than as a share of the acquisition sites: that count depends on how you
    /// match a call site, and two honest countings of this file disagree.)
    ///
    /// **What this buys, and what it does not.** It stops a cadenced loop
    /// ADDING a parked thread to a registry that is ALREADY wedged, which is
    /// the accumulation half of the incident chain. It does NOT bound a tick
    /// that wedges midway: that tick waits, by design, because its body
    /// mutates and an abandoned mutation is worse than a slow one. Phase 0's
    /// watchdog is what reports that case, with the holder named.
    ///
    /// The probe is released immediately and is not mutual exclusion — the
    /// question is "can the registry serve anyone right now", not "may I have
    /// this lock". A wedge arriving in the gap is the mid-tick case above.
    pub(in crate::orchestration) fn tick_gate(&self, tick: &'static str) -> Option<budget::MutationScope> {
        match self.agents.lock_within(budget::TICK_LOCK_BUDGET) {
            Ok(probe) => drop(probe),
            Err(busy) => {
                crate::obs::breadcrumb("tick-skipped", &format!("tick={tick} {}", busy.detail()));
                return None;
            }
        }
        match self.groups.lock_within(budget::TICK_LOCK_BUDGET) {
            Ok(probe) => drop(probe),
            Err(busy) => {
                crate::obs::breadcrumb("tick-skipped", &format!("tick={tick} {}", busy.detail()));
                return None;
            }
        }
        Some(budget::MutationScope::enter())
    }

    // ---------- watchdog: stalled-agent detection ----------

    /// Stamp the shared agent-acknowledgment clock: this agent's own process
    /// just reached loomux and invoked an MCP tool (#535).
    ///
    /// Called from exactly one place — the `tools/call` arm of `mcp::dispatch`,
    /// before the tool runs — so it covers **every tool and every role** with
    /// no per-tool opt-in to forget. Contrast `note_agent_activity` above,
    /// which is the watchdog's silence clock: stamped from a single tool, and
    /// a deliberate no-op for the orchestrator.
    ///
    /// Three deliberate properties, each load-bearing for a consumer:
    /// - **Role-agnostic.** An orchestrator compacts and gets re-grounded like
    ///   anything else, so this must not skip it the way the watchdog does.
    /// - **Stamped before the tool runs, so a FAILED call still counts.** The
    ///   claim is "the agent is alive and executing its contract", and a call
    ///   that returns `permission denied` proves that exactly as well as one
    ///   that succeeds.
    /// - **Monotone.** `max`, never a bare assignment: a clock that a later
    ///   caller could rewind would let one consumer erase another's evidence.
    ///
    /// A `Role::Solo` pane and any unknown id are simply absent from the
    /// roster, so this is a no-op for them rather than a special case.
    pub fn note_agent_ack(&self, agent_id: &str) {
        let mut agents = self.agents.lock_safe();
        if let Some(a) = agents.get_mut(agent_id) {
            a.last_mcp_activity_ms = a.last_mcp_activity_ms.max(now_ms());
        }
    }

    /// Read the shared agent-acknowledgment clock (#535). `None` for an id not
    /// in the roster; `Some(0)` for an agent that has never called a tool —
    /// `agent_acted_since` treats that as "no ack", never as a fresh one.
    ///
    /// Public so a consumer outside `compact_nudge_tick` (e.g. #539's
    /// unconfirmed-delivery detector) can read the signal without reaching
    /// into `AgentEntry` or taking the agents lock itself.
    pub fn last_mcp_activity_ms(&self, agent_id: &str) -> Option<u64> {
        self.agents.lock_safe().get(agent_id).map(|a| a.last_mcp_activity_ms)
    }

    // ---------- autonomous mode (#83): idle-tick + budget enforcement ----------

    // ---------- attention routing: surface which pane needs the human ----------

    /// The human turned to a *plain* pane (#40): make its `waiting` ack stick the
    /// same way `ack_attention` does for agents, keyed by the pane's pty id. The
    /// suppression lifts when the pane's output next changes (see
    /// `plain_pane_attention`).
    pub fn ack_attention_pty(&self, pty_id: u32) {
        self.attn_waiting_ack.lock_safe().insert(format!("pty:{pty_id}"));
    }

    // ---------- low-disk backstop (#134) ----------

    /// Read every agent pane's output counter, last-lines tail, and last human
    /// keystroke time — the raw inputs `attention_tick` needs. Empty without an
    /// app handle (unit tests drive `attention_tick` with synthetic maps).
    fn attention_inputs(&self) -> (HashMap<String, u64>, HashMap<String, String>, HashMap<String, u64>) {
        let Some(app) = self.app.lock_safe().clone() else {
            return (HashMap::new(), HashMap::new(), HashMap::new());
        };
        let ptys = app.state::<crate::pty::PtyManager>();
        self.attention_inputs_from(&ptys)
    }

    /// Gather core of [`OrchRegistry::attention_inputs`]: the three maps
    /// `attention_tick` consumes, read off a `PtyManager` handed in rather than
    /// resolved from the app handle.
    ///
    /// Its three `_from` siblings ([`OrchRegistry::output_totals_from`],
    /// [`OrchRegistry::compact_signals_from`],
    /// [`OrchRegistry::pane_attention_inputs_from`]) exist for this reason and
    /// this one is #1702 P4's: without it a headless test can only drive
    /// `attention_tick` with SYNTHETIC maps, so the gather — the half that
    /// decides which panes are in the population and how much of each ring is
    /// read — is not part of what any liveness row measures. With it, L7a runs
    /// the tick on the maps production would have built, over
    /// `register_fake_for_test` panes.
    ///
    /// The extraction is a pure move: everything below was `attention_inputs`'s
    /// body from the snapshot onward, unreordered, and `attention_inputs` is
    /// now the app-handle resolution alone.
    #[doc(hidden)] // pub for integration tests
    pub fn attention_inputs_from(
        &self,
        ptys: &crate::pty::PtyManager,
    ) -> (HashMap<String, u64>, HashMap<String, String>, HashMap<String, u64>) {
        let mut outs = HashMap::new();
        let mut tails = HashMap::new();
        let mut ins = HashMap::new();
        // Snapshot (agent id, pty id) and DROP the agents lock before touching
        // any pty: the reads below each take the global `ptys` mutex, and
        // holding `agents` across all of them pins two locks for the length of
        // the whole gather instead of one lock per read (#717). An agent that
        // disappears in the gap simply has no pty to read, which is the same
        // outcome the `pty_id`/`output_total` guards already produce and which
        // the scan already treats as "no item this tick".
        let panes: Vec<(String, u32)> = self
            .agents
            .lock_safe()
            .values()
            .filter_map(|a| a.pty_id.map(|pid| (a.id.clone(), pid)))
            .collect();
        for (id, pid) in panes {
            if let Some(t) = ptys.output_total(pid) {
                outs.insert(id.clone(), t);
            }
            // A prompt is at the very end, so only the last few KB are read —
            // never the whole (up to 256 KB) ring, which is a copy made under
            // the same mutex every keystroke takes (#717).
            if let Some(t) = attention_tail(|n| ptys.output_tail_bounded(pid, n)) {
                tails.insert(id.clone(), t);
            }
            if let Some(u) = ptys.last_user_input_ms(pid) {
                ins.insert(id, u);
            }
        }
        (outs, tails, ins)
    }

    /// Pty snapshots for every live pane that is NOT a registered agent, keyed
    /// by pty id, plus the agent-pty set. Feeds `plain_pane_attention` so the
    /// scan reaches plain shells the human opened by hand (#40). Empty without an
    /// app handle (tests drive the gather core `pane_attention_inputs_from`, which
    /// owns the bounded ring read and takes its reader injected).
    #[allow(clippy::type_complexity)]
    fn pane_attention_inputs(
        &self,
    ) -> (HashMap<u32, u64>, HashMap<u32, String>, HashMap<u32, u64>, HashSet<u32>) {
        let mut agent_ptys = HashSet::new();
        let Some(app) = self.app.lock_safe().clone() else {
            return (HashMap::new(), HashMap::new(), HashMap::new(), agent_ptys);
        };
        for a in self.agents.lock_safe().values() {
            if let Some(pid) = a.pty_id {
                agent_ptys.insert(pid);
            }
        }
        let ptys = app.state::<crate::pty::PtyManager>();
        let mut live = Vec::new();
        for pid in ptys.live_ids() {
            // Skip agent ptys *before* touching the pty at all: `attention_tick`
            // already covers them, and `attention_inputs` already read their
            // tail this tick — reading it a second time here would be pure
            // waste (#40 review). The gather core below repeats the skip, which
            // is where a test can observe that the ring is never READ for an
            // agent pty rather than merely that no entry came out (#717).
            if agent_ptys.contains(&pid) {
                continue;
            }
            let Some(total) = ptys.output_total(pid) else { continue };
            let input = ptys.last_user_input_ms(pid).unwrap_or(0);
            live.push((pid, total, input));
        }
        let (outs, tails, ins) = self.pane_attention_inputs_from(
            &live,
            |pid, n| ptys.output_tail_bounded(pid, n),
            &agent_ptys,
        );
        (outs, tails, ins, agent_ptys)
    }

    /// Gather core of `pane_attention_inputs`: build the pty-keyed snapshot maps
    /// `plain_pane_attention` consumes from a list of live pane snapshots
    /// `(pty_id, output_total, last_input_ms)`, reading and ANSI-stripping only
    /// the trailing `ATTENTION_SCAN_BYTES` of each tail (a prompt is at the
    /// end). Agent ptys are skipped without being read at all.
    ///
    /// `read` is the raw-byte reader — `PtyManager::output_tail_bounded` in
    /// production — rather than a pre-read `Vec<u8>` per pane, so the size of
    /// the request the scan makes under the `ptys` mutex is part of what this
    /// function decides, and therefore part of what a test can pin (#717). Pure
    /// w.r.t. the OS otherwise, so run_attention's gather wiring stays testable
    /// with a fake live-ids source (#40 review).
    #[allow(clippy::type_complexity)]
    pub fn pane_attention_inputs_from(
        &self,
        live: &[(u32, u64, u64)],
        mut read: impl FnMut(u32, usize) -> Option<Vec<u8>>,
        agent_ptys: &HashSet<u32>,
    ) -> (HashMap<u32, u64>, HashMap<u32, String>, HashMap<u32, u64>) {
        let mut outs = HashMap::new();
        let mut tails = HashMap::new();
        let mut ins = HashMap::new();
        for (pid, total, input) in live {
            if agent_ptys.contains(pid) {
                continue;
            }
            outs.insert(*pid, *total);
            tails.insert(*pid, attention_tail(|n| read(*pid, n)).unwrap_or_default());
            ins.insert(*pid, *input);
        }
        (outs, tails, ins)
    }

    /// One attention pass: compute the current set of panes that need the human
    /// from live agent state plus the supplied pty snapshots. Reasons, in
    /// priority order, are `held-dialog` (#946 Q4 / #1091 slice H — a live
    /// interactive dialog is holding the ORCHESTRATOR's own delivery pipe;
    /// see `attn_question_held`'s doc for why this outranks even `blocked`),
    /// `blocked` (reported), `provider-limit` (#2811 S5a — the account behind
    /// this pane's model is out of budget and its CLI is parked on the
    /// provider's refusal; raised once per group per provider), `stranded` (a
    /// delivered prompt never submitted),
    /// `waiting` (parked on a prompt: output quiet past `ATTENTION_QUIET_MS`,
    /// a prompt-shaped tail, and no recent human keystroke), `report`
    /// (reported done), `question` (#1091 slice D — this agent has a pending
    /// `ask_human` row nobody has answered yet), and `gate` (this agent's
    /// board task sits at a `pr`/`human-testing`/`blocked`/`prototype` merge
    /// gate). Pure w.r.t. the OS/pty — the pty reads live in
    /// `attention_inputs` — so the whole policy is testable with synthetic
    /// maps and no real CLI.
    pub fn attention_tick(
        &self,
        now: u64,
        outputs: &HashMap<String, u64>,
        tails: &HashMap<String, String>,
        last_inputs: &HashMap<String, u64>,
    ) -> Vec<AttentionItem> {
        // #1702, phase 1 of 3 — the ROSTER SNAPSHOT. `agents` is taken here,
        // cloned from, and RELEASED before anything else in this function runs:
        // `compute_group_usage`'s shape, and for a sharper reason than cost.
        //
        // This lock used to be held across the whole per-agent loop below, which
        // put `delivered_mask_lines` under it — and that call reaches
        // `session_for_pty`, whose second line is `self.agents.lock_safe()`.
        // `TrackedMutex`'s inner primitive is `parking_lot::Mutex`, which is not
        // re-entrant, and this tick runs inside `tick_gate`'s `MutationScope`,
        // where an expired budget does NOT unwind — `lock_safe` falls through to
        // `acquire_blocking` and waits, unbounded. So the tick did not merely
        // hold the registry's busiest lock for a long time: it DEADLOCKED on it,
        // the first time any pty-bound, `by_pty`-mapped agent went quiet past
        // `ATTENTION_QUIET_MS`. Both halves of that nesting entered in one
        // commit (#903), which is why #1702's field trace is a single hold
        // growing 38 s → 336 s across separate retries, never released, and
        // re-forming within seconds of every restart.
        //
        // The rule this function now keeps — and the one a later edit must not
        // break — is that NO phase holds a registry lock across a call that can
        // take another one:
        //
        //   phase 1  snapshot the roster             short `agents` hold
        //   phase 2  masks and prompt-wait per agent NOTHING held
        //   phase 3  decide and apply                one short hold of the
        //                                            attention maps
        //
        // Phase 2 is where every nested acquisition now happens, and it happens
        // with the registry free. `docs/design/lock-liveness.md` §6 is the
        // contract; `liveness.rs`'s `l6a_`/`l6b_` rows are the guard.
        let roster: Vec<AgentEntry> = self.agents.lock_safe().values().cloned().collect();

        // Board-derived gate map: agent id → gate status, across every live
        // group. Read once per group (a small fs read) rather than per agent.
        let groups: HashSet<GroupId> = roster.iter().map(|a| a.group.clone()).collect();
        let mut gate_of: HashMap<String, String> = HashMap::new();
        // #1091 slice D: pending-question count per asker, across every live
        // group — DERIVED from the #946 Q1 `questions.json` registry, exactly
        // like `gate_of` is derived from the board. This map's LIFETIME is the
        // registry's — a settled/withdrawn question just stops showing up here,
        // so no dismiss machinery of its own is needed — but the ITEM this
        // produces below is additionally gated on the asker's pane still being
        // `AgentStatus::Running` (the per-agent loop below skips non-running
        // agents before it ever consults this map), same as every other
        // reason in this scan. So the badge is the live-pane
        // PROJECTION of the registry, not the registry itself: a question
        // pending against a stopped pane raises nothing here (no chip, no
        // toast) even though the registry still durably holds it and slice
        // C's panel will still show it. `asker` is orchestrator-only today
        // (`humanq::Question` doc), so in practice this keys the
        // orchestrator's own pane. A malformed `questions.json` collapses to
        // "no pending questions" here — the same posture `self.tasks` already
        // takes for `gate_of` above — rather than failing the whole scan;
        // `questions()` stays LOUD for its own read-modify-write callers
        // (`ask_human`, `list_questions`), which is where a human actually
        // needs to hear about corruption.
        let mut question_of: HashMap<String, usize> = HashMap::new();
        for g in &groups {
            for q in self.questions(g).unwrap_or_default() {
                // `is_settled()` — not `== Status::Pending` — so a future
                // non-terminal status (something other than the current
                // pending/answered/withdrawn three) is still counted here by
                // the SAME predicate `ask_human`'s own `PENDING_MAX` check
                // uses (`!q.status.is_settled()`, registry/questions.rs `ask_human`), rather
                // than by a second, independently-drifting spelling of "not
                // done yet".
                if !q.status.is_settled() {
                    *question_of.entry(q.asker).or_insert(0) += 1;
                }
            }
        }
        for g in &groups {
            for t in self.tasks(g) {
                // `prototype` is a human gate too (#147): the assigned pane is
                // where the pending demo-verdict work lives, so flag it like the
                // merge gates and `blocked`.
                let is_gate = MERGE_GATE_STATUSES.contains(&t.status.as_str())
                    || t.status == "blocked"
                    || t.status == PROTOTYPE_STATUS;
                if is_gate {
                    if let Some(assignee) = t.assignee.filter(|s| !s.trim().is_empty()) {
                        gate_of.insert(assignee, t.status);
                    }
                }
            }
        }

        // #1702, phase 2 — the per-agent mask, computed with NO lock held. This
        // is the work that used to run under `agents`; it reaches four other
        // registry locks (`delivered_notices`, `by_pty`, `agents`,
        // `delivered_prompts`) and so may only run from a phase holding none.
        //
        // What it costs is BOUNDED, and saying so is the other half of #1702:
        // the issue's premise was that this scales with a session's age, and it
        // does not. `delivered_mask_lines` unions two drop-oldest records that
        // are capped where they are WRITTEN — `DELIVERED_NOTICES_PER_PANE` (24)
        // lines of the pane's notice record and
        // `DELIVERED_PROMPT_LINES_PER_SESSION` (16) of the session's prompt
        // record — so `delivered` is at most 40 lines however many thousands of
        // deliveries a session has taken, and the maps holding them are capped
        // by pane and by session as well (`DELIVERED_NOTICE_PANES`,
        // `DELIVERED_PROMPT_SESSIONS`), which is what bounds the memory. The
        // other operand is capped too: `attention_tail` reads only the trailing
        // `ATTENTION_SCAN_BYTES` (4096) of the ring, so a tail is ~100 rows.
        // One agent's mask is therefore ~100 × 40 short string comparisons —
        // tens of microseconds, with nothing in it proportional to session age.
        // That is why no SECOND cap is added here: capping an already-capped
        // record could only narrow what the mask may claim, which is a change to
        // #903 B2's guarantees, and it would buy no bound that is not already
        // held.
        //
        // Computed for every running agent that has a tail, rather than only for
        // the ones the cheap terms below would admit. The old code let `&&`
        // short-circuit this away, but those terms read the quiet clock, which
        // lives in a map phase 3 owns — keeping the short-circuit would mean
        // reading one of this predicate's inputs under a lock and the rest
        // outside it. A pure function of (tail, record) is the same value
        // whenever it is evaluated, so the tick's outputs are unchanged; only
        // the cost of an agent the terms would have rejected moves, and it moves
        // off the lock.
        //
        // A pane with no pty bound has taken no delivery, so an empty record is
        // the truth rather than a gap — the same `unwrap_or_default` the old
        // in-loop expression had, kept here so an agent with a tail and no pty
        // is still masked against an empty record rather than skipped.
        //
        // #2811 S5a: the provider-limit read shares this phase and this masked
        // text. It is the same subject (the pane's own tail) asked a second
        // question, so computing it here costs one extra pass over ~100 rows
        // and — the part that matters — inherits the MASK for free. Without it
        // the orchestrator's own pane, which types a provider's refusal into
        // `ask_human` while asking the human to top the account up, and any
        // delegate whose kickoff quotes one, would raise the chip for a limit
        // they are merely talking about (#576's self-latch, arriving at a
        // third consumer).
        let signals: HashMap<String, PaneTailSignals> = roster
            .iter()
            .filter(|a| a.status == AgentStatus::Running)
            // #2850 S3b: never scrape a structured pane. Section 5.4 — orrerix
            // must not read back what orrerix itself rendered, which is not
            // merely pointless but FORGEABLE: the ring holds the pane own
            // transcript, so model prose shaped like a question grid would be
            // detected as one. Its attention comes from the event stream
            // instead (a pending `UiRequest`), decided below.
            //
            // Written as an explicit filter rather than left to the `tails`
            // lookup missing: that would be true today and silently wrong the
            // moment a structured pane grows a tail entry.
            .filter(|a| a.pane_kind.is_none())
            .filter_map(|a| tails.get(&a.id).map(|t| (a, t)))
            .map(|(a, t)| {
                // #1702: the session comes off the ROSTER SNAPSHOT, so this
                // phase resolves nothing and takes neither `by_pty` nor
                // `agents`. That is the difference between "the deadlock is
                // unreachable because no lock is held here" and "the tick never
                // asks the question that deadlocked it".
                let delivered = a
                    .pty_id
                    .map(|p| self.delivered_mask_lines(p, a.session_id.as_deref()))
                    .unwrap_or_default();
                let masked = mask_loomux_notices_with_record(t, &delivered);
                let shaped = prompt_wait_detected(&masked);
                let limit = providerlimit::limit_in_tail(&masked);
                (a.id.clone(), PaneTailSignals { shaped, limit })
            })
            .collect();

        // #2811 S5a, still lock-free — WHICH pane wears the chip.
        //
        // A provider limit stops every pane on that provider at once (four in
        // this repo's own Sep-5 incident), and four identical red chips plus
        // four toasts is worse than one: they say the same thing, they need
        // the same single remedy, and dismissing three of them is busywork the
        // human did not earn. So the item is raised ONCE per (group, provider)
        // — the plan's rule — on the lowest-sorting affected agent id, which is
        // deterministic where the roster's own iteration order is not
        // (`agents` is a `HashMap`), and its `detail` carries how many panes
        // are affected so the one chip still tells the truth about the blast
        // radius.
        //
        // Keyed on the provider DETECTED IN THE TEXT rather than on the
        // block's model prefix, which is the one place this deviates from
        // plan-2504 §3 S5a — see `docs/design/attention-provider-limit.md`. pi
        // and opencode surface OpenRouter's refusal verbatim, so a pane whose
        // model reads `opencode/...` is stopped by OpenRouter's limit; keying
        // on the prefix would file it under a third "provider" that has no
        // remedy and would not merge with the OpenRouter panes it must be
        // counted with.
        // The selection itself is in PHASE 3, below, and that placement is the
        // whole of #3178 review B1: choosing a carrier needs to know what would
        // OUTRANK the chip on each candidate, and those are the latched maps
        // phase 3 owns. Picking here — before `attn_reports` and
        // `attn_question_held` are read — meant the group's only chip could
        // land on a pane whose `blocked` latch then swallowed it, leaving ZERO
        // provider-limit chips for a group where three panes were stopped.

        // #1702, phase 3 — decide and apply, under one short hold of the
        // attention maps. Nothing below reads a pty, a board file or a delivery
        // record; every input it needs was gathered above.
        //
        // `roster` is phase 1's SNAPSHOT, and by here it is up to a phase-2
        // duration old (~12 ms on a six-agent fixture). That is deliberate and
        // it has one consequence worth knowing before editing this loop:
        // `mark_dead` sets an agent `Dead`, DROPS `agents`, and only then
        // prunes `attn_quiet`/`attn_waiting_ack`/`attn_reports`/`attn_emitted`
        // — so a kill landing in that window has its prune undone by the
        // `quiet.entry(...).or_insert(...)` below, and one stale chip can be
        // emitted for a pane that is already dead. It reconciles on the next
        // tick, whose first branch removes all four entries for any agent no
        // longer `Running`, and the cadence is 3 s. The alternative — re-taking
        // `agents` here to re-check liveness — is exactly the coupling #1702
        // exists to remove, so this is a chosen trade rather than an oversight.
        // Under the pre-#1702 shape it could not happen: the tick held `agents`
        // across the whole loop, which serialised `mark_dead` against it.
        let reports = self.attn_reports.lock_safe().clone();
        let mut quiet = self.attn_quiet.lock_safe();
        let mut waiting_ack = self.attn_waiting_ack.lock_safe();
        // #496 PR-C: latched stranded-delivery state, raised by the late
        // monitor's actuation (`actuate_stranded`). Taken here, once, in the
        // same lock order as the other attention maps.
        let mut stranded = self.attn_stranded.lock_safe();
        // #946 Q4 / #1091 slice H: the latched-attention belt's own map,
        // taken in the same lock order (after `attn_stranded`) for the same
        // reason every other attention map is taken here rather than re-locked
        // per agent. It used to read "before `agents`"; `agents` is not taken
        // in this phase at all any more (#1702), and describing an order that
        // no longer exists is how the next reader re-creates it.
        let mut question_held = self.attn_question_held.lock_safe();

        // #2811 S5a — WHICH pane wears the single provider-limit chip, decided
        // here because this is the first point that can see what would outrank
        // it (#3178 review B1).
        //
        // A provider limit stops every pane on that provider at once, and four
        // identical red chips need one remedy once — so the item is raised ONCE
        // per (group, provider), with `detail` carrying how many panes were
        // stopped so the one chip still tells the truth about the blast radius.
        //
        // But the reason chain below runs PER PANE, and `held-dialog` and
        // `blocked` both outrank `provider-limit`. Only the carrier holds a
        // `limit_chip` entry; every other affected pane falls through. So a
        // carrier chosen without consulting those latches could be a pane that
        // then renders `blocked`, and the group would show NO provider-limit
        // chip at all while three of its panes sat stopped — the change's own
        // rationale, inverted, and #576's self-latch one layer up.
        //
        // Hence: prefer a candidate that nothing outranks, and fall back to the
        // lowest id only when EVERY affected pane is outranked. Within each
        // class the pick is the lowest-sorting agent id, which is deterministic
        // where the roster's own iteration order (a `HashMap`'s) is not.
        //
        // **The fallback still loses the chip, and that is disclosed rather
        // than hidden**: when every affected pane is already showing `blocked`
        // or `held-dialog`, those are urgent reasons that summon the human to
        // this same group anyway, so what is lost is the provider attribution,
        // not the alarm. Raising a second chip instead would reintroduce
        // exactly the per-pane spam the one-chip rule exists to prevent.
        // `a_provider_limit_is_subsumed_when_every_affected_pane_is_outranked`
        // pins that arm so the disclosure cannot go quietly false.
        //
        // Keyed on the provider DETECTED IN THE TEXT rather than on the block's
        // model prefix, which is the one place this deviates from plan-2504 §3
        // S5a — see `docs/design/attention-provider-limit.md`. pi and opencode
        // surface OpenRouter's refusal verbatim, so a pane whose model reads
        // `opencode/...` is stopped by OpenRouter's limit; keying on the prefix
        // would file it under a third "provider" that has no remedy and would
        // not merge with the OpenRouter panes it must be counted with.
        // Computed as an owned set rather than read through a closure over the
        // `question_held` guard: the per-agent loop below MUTATES that guard,
        // and a closure still holding a shared borrow of it is a borrowck
        // question this does not need to have.
        //
        // The membership rule is exactly the arms ABOVE `provider-limit` in the
        // chain below. A reason added above it must be added here too, or the
        // carrier can be swallowed again — `provider_limit_sits_under_blocked_
        // and_over_stranded_and_waiting` and
        // `the_single_chip_avoids_a_pane_whose_blocked_latch_would_swallow_it`
        // are what fail if the two drift.
        let outranked: HashSet<&str> = roster
            .iter()
            .map(|a| a.id.as_str())
            .filter(|id| question_held.contains(*id) || reports.get(*id).copied() == Some("blocked"))
            .collect();
        let mut limited_by_key: HashMap<(String, &'static str), (Option<String>, String, usize)> =
            HashMap::new();
        for a in &roster {
            if a.status != AgentStatus::Running {
                continue;
            }
            let Some(limit) = signals.get(&a.id).and_then(|s| s.limit) else { continue };
            let entry = limited_by_key
                .entry((a.group.to_string(), limit.provider))
                .or_insert_with(|| (None, a.id.clone(), 0));
            entry.2 += 1;
            // `.0` is the best UNOUTRANKED candidate, `.1` the best of any.
            if !outranked.contains(a.id.as_str()) && entry.0.as_ref().is_none_or(|best| a.id < *best) {
                entry.0 = Some(a.id.clone());
            }
            if a.id < entry.1 {
                entry.1 = a.id.clone();
            }
        }
        // agent id -> (the provider row, how many panes in its group it stopped).
        let limit_chip: HashMap<String, (&'static providerlimit::Provider, usize)> = limited_by_key
            .into_iter()
            .filter_map(|((_, provider_id), (unblocked, any, panes))| {
                providerlimit::provider(provider_id)
                    .map(|p| (unblocked.unwrap_or(any), (p, panes)))
            })
            .collect();

        // #2811 S5b — publish what this scan found, for the review driver.
        //
        // EVERY limited pane, not just the carrier: the chip is deduped to one
        // per (group, provider) because a human needs one alarm, and a DRIVE
        // needs to know whether ITS OWN panes are stopped. Handing the driver
        // the carrier alone would hold whichever drive happened to own the
        // lowest-sorting id and leave every other affected drive to time out —
        // the sixty-minute stall this slice exists to remove, reintroduced by a
        // presentation decision.
        //
        // Written whole, so a pane that recovered stops appearing and there is
        // no clearing path to remember. Taken after the `limit_chip` build and
        // before the per-agent loop: this is a map of its own, so it adds no
        // ordering against the attention maps phase 3 already holds.
        *self.attn_provider_limit.lock_safe() = roster
            .iter()
            .filter(|a| a.status == AgentStatus::Running)
            .filter_map(|a| {
                signals
                    .get(&a.id)
                    .and_then(|s| s.limit)
                    .map(|l| (a.id.clone(), l.provider.to_string()))
            })
            .collect();

        let mut out = Vec::new();
        for a in &roster {
            if a.status != AgentStatus::Running {
                quiet.remove(&a.id);
                waiting_ack.remove(&a.id);
                // A pane with no running agent cannot be wedged on a prompt
                // any more, and its note would otherwise outlive it (the map
                // is latched — nothing else prunes it).
                stranded.remove(&a.id);
                question_held.remove(&a.id);
                continue;
            }
            // Track how long the pane's output has been stable.
            let cur = outputs.get(&a.id).copied().unwrap_or(0);
            let entry = quiet.entry(a.id.clone()).or_insert((cur, now));
            let output_changed = cur != entry.0;
            if output_changed {
                *entry = (cur, now);
                // The pane repainted — the acked menu was answered or replaced,
                // so re-arm: a fresh prompt on this pane flags again.
                waiting_ack.remove(&a.id);
            }
            let quiet_for = now.saturating_sub(entry.1);
            let recently_typed = last_inputs
                .get(&a.id)
                .map(|&t| t != 0 && now.saturating_sub(t) < ATTENTION_RECENT_INPUT_MS)
                .unwrap_or(false);
            let waiting = !recently_typed
                && !waiting_ack.contains(&a.id)
                && quiet_for >= ATTENTION_QUIET_MS
                // #576, rev-126: masked here too. This is the same self-latch
                // the delivery gate has, arriving at a different consumer: a
                // relayed `[orrerix] w-7 reports blocked: … (y/n)` sits in the
                // tail, the pane is quiet BECAUSE it is idle, and the chip
                // says "waiting on a prompt" about a question nobody asked.
                // Worse here than at the gate, in one respect — the gate's
                // latch is at least reported at ten minutes by
                // `QuestionStale`, whereas a wrong chip just trains the human
                // to ignore chips.
                // #576 residual: with the pane's delivery record, so a notice
                // that WRAPPED does not raise a chip either. A pane with no
                // pty bound has taken no delivery, so an empty record is the
                // truth rather than a gap.
                // #1702: computed in phase 2, off every lock. `unwrap_or(false)`
                // is the same default the in-loop expression had — no entry
                // means this agent had no tail this tick.
                && signals.get(&a.id).map(|s| s.shaped).unwrap_or(false);

            let report = reports.get(a.id.as_str()).copied();
            let (reason, detail): (&'static str, String) = if question_held.contains(a.id.as_str()) {
                // #946 Q4 / #1091 slice H: outranks even `blocked`, because
                // a live dialog holding this pane's delivery pipe stalls
                // every OTHER agent's report behind it, not just this one's
                // own status. Disjoint from
                // #1091 slice D's `question` reason (a pending `ask_human`
                // question, engine-registry state, no pane involved) — see
                // `attn_question_held`'s doc.
                ("held-dialog", format!(
                    "{} is holding on a blocking dialog — every report queued behind it is stuck too",
                    a.name
                ))
            } else if report == Some("blocked") {
                ("blocked", format!("{} reported blocked — it needs you", a.name))
            } else if let Some((p, panes)) = limit_chip.get(a.id.as_str()) {
                // #2811 S5a. Ranked directly under `blocked` and above every
                // other wedge, on the same argument `stranded` makes against
                // `waiting` and one step further: a provider-limited pane will
                // not un-wedge itself, and — unlike `stranded` or `dialog`,
                // which one Enter in that pane clears — nothing done IN the
                // terminal clears this one at all. It is also the only reason
                // here whose blast radius is the whole group. Only `blocked`
                // (an agent that explicitly said so) and `held-dialog` (which
                // strands every other pane's reports too) outrank it.
                let noun = if *panes == 1 { "pane" } else { "panes" };
                (
                    "provider-limit",
                    format!(
                        "{} limit reached — {panes} {noun} stopped; {}",
                        p.display, p.remedy
                    ),
                )
            } else if self
                .structured_pane(&a.id)
                .is_some_and(|p| p.awaiting_human())
            {
                // #2850 S3b. A parked dialog BLOCKS the agent — pi waits on
                // stdin indefinitely — so this ranks with `stranded` rather
                // than with the amber `question`: the pane will not un-wedge
                // itself, and every delivery behind it waits too.
                ("dialog", format!("{} is waiting on a dialog — answer it to unblock the pane", a.name))
            } else if let Some(note) = stranded.get(a.id.as_str()) {
                // #496 PR-C: ranked directly under `blocked` and above
                // `waiting` — a stranded prompt is a wedged pane that will
                // not un-wedge itself, whereas `waiting` is the pane asking
                // a question it is happy to keep asking. Only `blocked` (an
                // agent that explicitly said it cannot proceed) outranks it.
                ("stranded", stranded_detail(&a.name, note.blocker))
            } else if waiting {
                ("waiting", format!("{} is waiting on a prompt", a.name))
            } else if report == Some("done") {
                ("report", format!("{} reported done — review & merge", a.name))
            } else if let Some(&count) = question_of.get(a.id.as_str()) {
                // Non-urgent amber, like `gate` — a question is a decision
                // waiting on the human's own pace, not a wedged pane.
                let noun = if count == 1 { "question" } else { "questions" };
                ("question", format!("{count} pending {noun} — needs your answer"))
            } else if let Some(st) = gate_of.get(a.id.as_str()) {
                ("gate", format!("task is {st} — awaiting your call"))
            } else {
                continue;
            };
            out.push(AttentionItem {
                agent_id: a.id.clone(),
                group: a.group.to_string(),
                name: a.name.clone(),
                role: Some(a.role),
                pty_id: a.pty_id,
                reason,
                detail,
            });
        }
        out.sort_by(|x, y| x.agent_id.cmp(&y.agent_id));
        out
    }

    /// Attention scan for *plain* panes (#40): any pane with a live pty that is
    /// **not** a registered agent — the shells the human opens by hand to run a
    /// CLI. It only ever raises `waiting` (parked on an interactive prompt): the
    /// agent-only reasons (`blocked`/`report`/`gate`) require a roster identity a
    /// plain pane doesn't have. Same quiet + no-keystroke + prompt-tail gate and
    /// the same sticky-ack semantics as the agent path, keyed by a synthetic
    /// `pty:<id>` id in the shared `attn_quiet`/`attn_waiting_ack` maps (agent
    /// ids never collide — they're group-scoped uuids). Pure w.r.t. the pty (the
    /// pty reads live in `pane_attention_inputs`), so it's fixture-testable.
    /// `agent_ptys` are the ptys already handled by `attention_tick`, skipped here.
    pub fn plain_pane_attention(
        &self,
        now: u64,
        outputs: &HashMap<u32, u64>,
        tails: &HashMap<u32, String>,
        last_inputs: &HashMap<u32, u64>,
        agent_ptys: &HashSet<u32>,
    ) -> Vec<AttentionItem> {
        // #1702: the same per-pane mask work `attention_tick` moved out of its
        // locks, hoisted out of this one's for the same reason.
        //
        // This path did NOT deadlock — it holds neither `by_pty` nor `agents`,
        // which are the two `delivered_mask_lines` reaches for — so it is a
        // sibling by shape rather than a second instance of the bug. What it did
        // do is hold `attn_quiet` and `attn_waiting_ack` across a call that
        // takes four other registry locks, which is a lock-order edge one edit
        // away from being the same defect, and is the shape #1702 asks every
        // periodic tick to stop having. Computed here, with nothing held; the
        // per-pane cost is bounded exactly as phase 2's is.
        //
        // Keyed by pty and gated on the same `agent_ptys` skip the loop below
        // applies, so no agent pane is masked twice.
        let prompt_shaped: HashMap<u32, bool> = outputs
            .keys()
            .copied()
            .filter(|pty| !agent_ptys.contains(pty))
            .filter_map(|pty| tails.get(&pty).map(|t| (pty, t)))
            .map(|(pty, t)| {
                // #576 residual: the pane record is keyed by pty id, which is
                // exactly what this path has. The SESSION record needs a
                // resolution, and a plain pane has no snapshot to take it from —
                // so this path asks, and #1702's whole point is that it asks
                // here, with no lock held, rather than from inside the map hold
                // below. Semantics unchanged: a pane with no `by_pty` entry
                // resolves to `None` exactly as it did before.
                let session = self.session_for_pty(pty);
                let delivered = self.delivered_mask_lines(pty, session.as_deref());
                let shaped =
                    prompt_wait_detected(&mask_loomux_notices_with_record(t, &delivered));
                (pty, shaped)
            })
            .collect();
        let mut quiet = self.attn_quiet.lock_safe();
        let mut waiting_ack = self.attn_waiting_ack.lock_safe();
        let mut out = Vec::new();
        for (&pty, &cur) in outputs {
            if agent_ptys.contains(&pty) {
                continue;
            }
            let key = format!("pty:{pty}");
            let entry = quiet.entry(key.clone()).or_insert((cur, now));
            if cur != entry.0 {
                *entry = (cur, now);
                waiting_ack.remove(&key); // repainted → re-arm (menu answered)
            }
            let quiet_for = now.saturating_sub(entry.1);
            let recently_typed = last_inputs
                .get(&pty)
                .map(|&t| t != 0 && now.saturating_sub(t) < ATTENTION_RECENT_INPUT_MS)
                .unwrap_or(false);
            let waiting = !recently_typed
                && !waiting_ack.contains(&key)
                && quiet_for >= ATTENTION_QUIET_MS
                // #576, rev-126: masked for the same reason as the agent path
                // above. A plain pane is not delivered to, so it is the less
                // likely of the two to hold a notice — but a human pasting one
                // in to read it is enough, and the two readings must not
                // disagree about what counts as a question.
                // #1702: computed above, off every lock. `unwrap_or(false)` is
                // the same default the in-loop expression had — no entry means
                // this pane had no tail this tick.
                && prompt_shaped.get(&pty).copied().unwrap_or(false);
            if waiting {
                out.push(AttentionItem {
                    agent_id: String::new(),
                    group: String::new(),
                    name: String::new(),
                    role: None,
                    pty_id: Some(pty),
                    reason: "waiting",
                    detail: "This pane is waiting on your input".to_string(),
                });
            }
        }
        // Prune bookkeeping for ptys that have gone away (pane closed), so the
        // shared maps don't grow unbounded with `pty:` keys.
        quiet.retain(|k, _| !k.starts_with("pty:") || k[4..].parse::<u32>().map(|p| outputs.contains_key(&p)).unwrap_or(false));
        waiting_ack.retain(|k| !k.starts_with("pty:") || k[4..].parse::<u32>().map(|p| outputs.contains_key(&p)).unwrap_or(false));
        out.sort_by_key(|i| i.pty_id);
        out
    }

    /// Decide which current attention items warrant a fresh desktop toast:
    /// their group opted in, the reason is an event (not the persistent `gate`
    /// board state, which the board highlight already surfaces), and this
    /// (agent, reason) hasn't been toasted yet. Records only what actually
    /// fires — so enabling notifications surfaces already-pending attention —
    /// and prunes cleared/changed entries so a fresh onset toasts again.
    /// Returns the agent ids to toast; pure w.r.t. the OS, so the policy is
    /// testable without firing a real notification.
    pub fn attention_toast_targets(&self, items: &[AttentionItem]) -> Vec<String> {
        let notify = self.notify_groups.lock_safe().clone();
        let mut toasted = self.attn_emitted.lock_safe();
        let mut fire = Vec::new();
        for i in items {
            let already = toasted.get(&i.agent_id).map(|p| p == i.reason).unwrap_or(false);
            if !already && i.reason != "gate" && notify.contains(i.group.as_str()) {
                fire.push(i.agent_id.clone());
                toasted.insert(i.agent_id.clone(), i.reason.to_string());
            }
        }
        // Drop ledger entries whose attention cleared or whose reason changed,
        // so the same pane can toast again on a genuinely new onset.
        let current: HashMap<&str, &str> =
            items.iter().map(|i| (i.agent_id.as_str(), i.reason)).collect();
        toasted.retain(|id, reason| current.get(id.as_str()) == Some(&reason.as_str()));
        fire
    }

    /// One full attention cycle: read pty snapshots, compute the attention set,
    /// fire toasts for newly-attention panes in opted-in groups, and push the
    /// whole set to the frontend. Called on a timer by `start_attention`.
    /// The full attention set: the roster scan (`attention_tick`, all reasons)
    /// merged with the plain-pane scan (`plain_pane_attention`, `waiting` only).
    /// This is run_attention's core, factored out so the merge wiring — plain
    /// panes surface, an agent's pty is never double-covered — is testable
    /// without a real PtyManager (#40 review).
    #[allow(clippy::too_many_arguments)]
    pub fn attention_scan(
        &self,
        now: u64,
        agent_outputs: &HashMap<String, u64>,
        agent_tails: &HashMap<String, String>,
        agent_inputs: &HashMap<String, u64>,
        pane_outputs: &HashMap<u32, u64>,
        pane_tails: &HashMap<u32, String>,
        pane_inputs: &HashMap<u32, u64>,
        agent_ptys: &HashSet<u32>,
    ) -> Vec<AttentionItem> {
        let mut items = self.attention_tick(now, agent_outputs, agent_tails, agent_inputs);
        items.extend(self.plain_pane_attention(now, pane_outputs, pane_tails, pane_inputs, agent_ptys));
        items
    }

    pub fn run_attention(&self, now: u64) {
        let Some(_tick) = self.tick_gate("run_attention") else { return () };
        let (outputs, tails, last_inputs) = self.attention_inputs();
        // Also scan plain (non-agent) panes for an interactive prompt (#40).
        let (p_out, p_tails, p_ins, agent_ptys) = self.pane_attention_inputs();
        let items = self.attention_scan(
            now, &outputs, &tails, &last_inputs, &p_out, &p_tails, &p_ins, &agent_ptys,
        );
        for id in self.attention_toast_targets(&items) {
            if let Some(i) = items.iter().find(|i| i.agent_id == id) {
                // #904: `AttentionItem.group` is a display slot and is EMPTY
                // for a plain pane. Parse rather than trust: an empty id used
                // to resolve to `root.join("")` — the orchestration root
                // itself — so a toast for a group-less pane would have
                // appended to an `audit.jsonl` in the root. Unreachable today
                // (only real groups are in `notify_groups`) and now
                // unreachable by construction. The toast still fires.
                if let Ok(g) = GroupId::parse(&i.group) {
                    self.audit(&g, brand::AUDIT_ACTOR, "attention-toast",
                        json!({ "agent": i.agent_id, "reason": i.reason }));
                }
                notify_desktop(&format!("orrerix · {}", i.name), &i.detail);
            }
        }
        // #1702: bound BEFORE the branch, for `emit_session_learned`'s reason
        // one screen up — an `if let` scrutinee's temporaries live for the whole
        // body in edition 2021, so branching on `self.app.lock_safe().clone()`
        // directly holds that guard across the `emit` below AND across
        // `queue_depth_push`, which takes `queues`, `hold_episodes` and
        // `queue_depth_emitted`. `app` is the registry's most-taken lock; this
        // tick was holding it across an IPC serialization of the whole attention
        // set every three seconds, and nesting three more registry locks under
        // it. Same rule as the phases in `attention_tick`: nothing holds a
        // registry lock across a call that can take one.
        let app = self.app.lock_safe().clone();
        if let Some(app) = app {
            let _ = app.emit("orch-attention", &items);
            // #814: the delivery-queue badge rides this tick rather than owning a
            // cadence of its own. Two reasons, both structural. The age it shows
            // has to keep growing on screen, and the frontend has no clock — a
            // new frontend timer is what INV-4 exists to make expensive, and a
            // new backend tick would be a second thing to gate and shut down.
            // And the reading is derived from the same wall-clock `now` this scan
            // already took, so the badge and the attention set can never disagree
            // about when they were computed. `queue_depth_push` returns `None`
            // when the webview already has this exact set, so a group with
            // nothing queued costs one map read per tick and no emit.
            if let Some(depths) = self.queue_depth_push(now) {
                let _ = app.emit("orch-queue-depth", &depths);
            }
        }
    }
}
