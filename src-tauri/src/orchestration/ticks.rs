//! The background loops started at launch: the idle reaper, watchdog, gh
//! poller, idle tick, compact nudge, workflow-gate reload, disk monitor,
//! max-notice flusher, view publisher and attention.
//! Design note: `docs/design/orchestration.md`.
//!
//! Moved out of `orchestration/mod.rs` verbatim by #3498 P4
//! (`docs/design/module-layout.md`). Outbound edges (#888): `OrchRegistry`,
//! `crate::obs`. IO: threads/sleep. Sibling files it calls: `guardrails.rs`.

use super::*;
/// How often the attention scan recomputes which panes need the human
/// (idle-with-prompt detection; report/gate signals are event-driven and
/// picked up on the next tick).
const ATTENTION_INTERVAL: Duration = Duration::from_secs(3);
/// How many attention ticks apart the stuck-prompt badge janitor runs (#825
/// M2) — every 10th, so ~30s. It rides this loop rather than owning a thread
/// because it is the same "does this pane still need the human" question the
/// loop already exists to ask, just answered from the pane instead of from the
/// registry; a second thread would be a second cadence to reason about for no
/// gain. Divided rather than per-tick because the answer only changes when a
/// human touches the pane: at 3s the pass would take ten times the pane reads
/// to notice the same thing ten times later at worst, which is the wrong
/// trade for work that reads a pty ring. See `start_attention` for the cost
/// bound this cadence is half of.
///
/// (#825 M3) It paces the `QueueFull` re-admission pass on the same tick. That
/// one is strictly cheaper — two map reads per badged pane and no pty read at
/// all — so it is here to share one cadence to reason about rather than because
/// it needs slowing down.
const STRANDED_JANITOR_EVERY_N_TICKS: u64 = 10;

/// Background loop for the polled-view publisher (#1608, plan #1600 §3 Phase
/// 1): every [`views::VIEW_PUBLISH_INTERVAL`] it recomputes the group-view and
/// tab-strip payloads for every group the registry knows and publishes them as
/// one immutable snapshot, so the two polled commands can be served by pointer
/// clone instead of by acquiring registry mutexes on every tick.
///
/// **This is the thread that pays the wait.** If a registry lock is held
/// pathologically long, exactly one thread parks here — not one per poller per
/// tick on the shared blocking pool, which is the accumulation #1600 §1.2
/// derives beta6 from. Readers keep answering with the last snapshot and a
/// growing `age_ms`, and the frontend badges it stale past
/// [`views::VIEW_STALE_AFTER_MS`]. Started once at app setup.
///
/// **The pass is supervised** (#1702, `obs::TickSupervisor`). It was not, and
/// `docs/design/polled-views.md` disclosed that: a panic inside one group's
/// `compute_group` ended this thread permanently and froze the snapshot for
/// BOTH polled surfaces at once, with only the stale badge between a dead
/// publisher and a plausible-looking frozen UI. A panic now costs one pass and
/// a `tick-panicked` breadcrumb; the badge still covers the interval, which is
/// what makes the degrade the same one the rest of that design already has.
pub fn start_view_publisher(reg: Arc<OrchRegistry>) {
    std::thread::spawn(move || {
        let mut sup = crate::obs::TickSupervisor::new("view-publisher");
        loop {
            std::thread::sleep(views::VIEW_PUBLISH_INTERVAL);
            sup.run(|| reg.views.publish_pass(&reg));
        }
    });
}

/// Background loop for attention routing (#6): every `ATTENTION_INTERVAL` it
/// recomputes which panes need the human (idle-with-prompt, worker reports,
/// human merge gates), pushes the set to the frontend for pane badges, and
/// toasts newly-attention panes in notification-enabled groups. Started once at
/// app setup.
/// (#825 M2) Every `STRANDED_JANITOR_EVERY_N_TICKS`th pass also runs the
/// stuck-prompt badge janitor, so a raised chip keeps being checked against
/// the pane after `run_late_confirmation_monitor` — which has done exactly
/// that check every 5s since #496 PR-C — exits at
/// `LATE_MONITOR_MAX_LIFETIME`. It runs FIRST so a chip this pass takes down
/// is already gone from the item set `run_attention` emits in the same tick,
/// rather than being shown one more time and disappearing 3s later.
///
/// **Cost, declared (performance.md §3 INV-4: cadenced work says what it
/// costs).** Fixed-cadence work, so it owes a bound. Four things bound it:
///
/// 1. **Scope.** Zero pty reads unless a stuck-prompt chip is actually up, in
///    one of the classes a pane reading can answer, on a Running agent with a
///    pty. `attn_stranded` is empty on every healthy session, and the pass
///    returns on that check having taken one uncontended map lock and nothing
///    else — no agents lock, no ledger, no ring. The badged case is rare and
///    self-limiting: this very reading is what takes the chip down, so the
///    work ends the condition that schedules it (#819 F3's argument, and
///    `drain_stranded_submit`'s).
/// 2. **Per badged pane.** One ledger lock + clone, one `Tier1Scan::for_paste`
///    normalize of the recorded text, then at most `TIER1_SCAN_WIDEN_ROUNDS`
///    ring reads capped at `TIER1_SCAN_WIDEN_MAX_BYTES` — `Tier1Scan::widen`'s
///    own bound, not a fresh one — and one `last_user_input_ms` stamp read. No
///    IPC, no fs, no lock beyond the ring's own, and nothing held across a pty
///    read.
/// 3. **Cadence.** 30s, against the 5s the late monitor already spends on the
///    identical read on the same panes: one sixth the rate, for the far
///    smaller set of panes that still carry a chip. Where the two overlap (a
///    chip up while its monitor is alive) the extra cost is one such read per
///    30s, and the verdict is identical by construction — both ask
///    `stranded_badge_release`.
/// 4. **Worst case.** Bounded by the number of badged panes, which is bounded
///    by the fleet size; a fleet where every pane carries a stuck-prompt chip
///    has a much louder problem than this loop.
///
/// (#825 M3) The same tick then runs the `QueueFull` re-admission, which is the
/// one unreleased class whose answer is a retry rather than a reading — see
/// [`queuefull_readmit_gate`] for why it observes the pane *after* a drain
/// instead of hooking the drain edge itself. It rides this cadence rather than
/// a second one because it asks the same question at the same moment, and it is
/// **cheaper than the janitor by a wide margin**: no pty read, no ledger clone,
/// no ring scan. Its bound, same INV-4 discipline:
///
/// 1. **Scope.** Returns after one uncontended `attn_stranded` lock unless a
///    chip is up somewhere — the healthy-session case, identical to the
///    janitor's. Self-limiting in the same sense: a successful re-admission
///    re-words the chip off `QueueFull`, so the work ends the condition that
///    schedules it, and a pane can only be re-admitted for as long as its own
///    badge says the re-send was refused.
/// 2. **Per badged pane.** Two uncontended map reads (`queue_depth`,
///    `drainer_active`) before anything else, and for the pane that passes them
///    one `admit_stranded_selfheal` — a single `queues` critical section and one
///    ledger read. No pty read at all, at any point: nothing here looks at a
///    pane, which is the whole difference between a retry and a reading.
/// 3. **Cadence and worst case.** As above — 30s, bounded by the badged-pane
///    count.
///
/// Both passes run BEFORE `run_attention` so a chip either of them changed is
/// emitted this tick with its new wording, rather than being shown stale once
/// more and corrected 3s later.
///
/// (#814) `run_attention` itself then pushes the delivery-queue badge set
/// (`orch-queue-depth`), which rides this cadence for the reason the badge exists:
/// the age it shows has to keep growing on screen, and the frontend deliberately
/// has no clock of its own. Its bound, same discipline:
///
/// 1. **Scope.** One uncontended `queues` read per tick, and a return with no
///    emit at all when no pane has anything queued — the ordinary state.
/// 2. **Per pane with a queue.** A count and a minimum over at most
///    `queue::QUEUE_MAX_PER_PANE` (8) stamps, taken under the queue lock and
///    nothing cloned out of it, then one `hold_episodes` read. No pty read.
/// 3. **Emit.** At most one event per tick, and only when the coarsened reading
///    actually differs from the last one pushed
///    (`OrchRegistry::queue_depth_push`, `queue::coarsen_waiting_ms`) — so a pane
///    stuck for an hour costs about one emit a minute, not one every 3s — plus
///    one unconditional re-push of a non-empty set every `QUEUE_DEPTH_REPUSH_MS`,
///    which is that suppression's independent release rather than a cadence of
///    its own.
///
/// **Three supervisors on one thread** (#1702). This loop runs three
/// independent bodies, and they are supervised separately rather than as one
/// pass: a panic in the janitor is not a reason to stop emitting attention
/// badges, and `obs::TickSupervisor`'s consecutive-panic latch would otherwise
/// take all three down for one broken one. `spawn_tick_loop` cannot express
/// that, which is why this loop is still written out.
pub fn start_attention(reg: Arc<OrchRegistry>) {
    std::thread::spawn(move || {
        let mut tick: u64 = 0;
        let mut sup_janitor = crate::obs::TickSupervisor::new("attention-stranded-janitor");
        let mut sup_readmit = crate::obs::TickSupervisor::new("attention-queuefull-readmit");
        let mut sup_attention = crate::obs::TickSupervisor::new("attention");
        loop {
            std::thread::sleep(ATTENTION_INTERVAL);
            tick = tick.wrapping_add(1);
            if tick % STRANDED_JANITOR_EVERY_N_TICKS == 0 {
                sup_janitor.run(|| reg.run_stranded_janitor());
                sup_readmit.run(|| reg.run_stranded_queuefull_readmit());
            }
            sup_attention.run(|| reg.run_attention(now_ms()));
        }
    });
}

