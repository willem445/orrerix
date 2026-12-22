//! Tuning constants shared across concerns or used only by registry methods
//! (timeouts, poll intervals, byte caps). A constant with one free-code user
//! sits beside that user instead (#3498 P4).
//! Design note: `docs/design/orchestration.md`.
//!
//! Moved out of `orchestration/mod.rs` verbatim by #3498 P4
//! (`docs/design/module-layout.md`). Outbound edges (#888): no `tauri`,
//! `PtyManager`, `OrchRegistry` or other `src-tauri` module. It calls no
//! sibling file.

use super::*;
/// Sliding window the spawn-rate guardrail counts spawns over.
pub(in crate::orchestration) const SPAWN_RATE_WINDOW_MS: u64 = 60 * 60 * 1000;
/// #743 S4b: how long a computed group-usage summary may be re-served to the
/// POLLED command path before it is recomputed.
///
/// One second, chosen against the poll cadences it had to collapse: the group
/// view's 2 s batch fired `orch_group_usage` and `orch_autonomy` (whose budget
/// meter runs the same computation) concurrently in one `Promise.all`, and the
/// tab bar polled at 4 s per group-bound tab. Since #1608 neither of those is a
/// caller: the snapshot publisher runs the computation once per
/// [`views::VIEW_PUBLISH_INTERVAL`], which is deliberately this same second, so
/// the window still bounds exactly what it always bounded. A window of one
/// second is short enough that no tick ever *skips* a refresh — every pass still
/// recomputes
/// — and long enough that the several reads inside one tick share a single
/// computation. It is the freshness bound, not a cache lifetime: figures are a
/// cost meter refreshed twice a second at worst, and every non-polled caller
/// (the MCP tool, the autonomy anchor, the budget enforcer) passes
/// `Duration::ZERO` and never sees a stored value at all.
pub(in crate::orchestration) const USAGE_POLL_MAX_AGE: Duration = Duration::from_millis(1000);

/// Autonomous mode (#83): hard backstop on idle ticks delivered per rolling hour,
/// independent of the one-notice latch — the analogue of `max_spawns_per_hour` for
/// the tick source. With a minutes-scale quiet gate the latch already bounds this
/// near ~one per window; the cap catches any pathological re-arm. 0 would disable it.
pub(in crate::orchestration) const MAX_IDLE_TICKS_PER_HOUR: u32 = 6;
/// #539: the settling floor `unconfirmed_disposition`'s activity input is
/// measured from — `REINJECT_ACK_SETTLE_MS`'s sibling, for the same reason and
/// with a deliberately different sum.
///
/// **Why not simply reuse `REINJECT_ACK_SETTLE_MS`.** That floor is measured
/// from the moment a re-grounding was *decided*, so it must cover the whole
/// decision→Enter chain (stages 1-5 of its expression). This one is measured
/// from `submit_sent_ms`, which `deliver_now` stamps immediately BEFORE the
/// first Enter is written — stages 1-3 (echo-verified typing, the paste→Enter
/// gap, the wait for quiet) are already spent by then, and charging for them
/// again would push the floor past the point where a genuine post-delivery
/// call still counts. What remains after that stamp is exactly the part of our
/// own submit machinery that can still be pressing Enter: the submit-burst
/// watch and the blind retry tail.
///
/// **What it does NOT bound, stated rather than implied.** An agent that was
/// mid-turn when our Enter landed can make loomux calls belonging to its
/// PREVIOUS turn for as long as that turn runs — minutes, not milliseconds —
/// and no constant computed from delivery timings can separate those from a
/// call made in response to us. That residual is #546's question (liveness is
/// not proof of a read), and it is why the activity input governs only the one
/// arm where the box was independently OBSERVED to no longer hold our text;
/// see `unconfirmed_disposition`'s precedence table.
///
/// `pub` so the integration test can assert the shipped value against its own
/// stage-by-stage derivation. The sibling constant is private and mirrored by
/// hand instead, which catches a drifting value only if someone remembers to
/// re-derive it; comparing against the real one catches it always.
pub const UNCONFIRMED_ACK_SETTLE_MS: u64 = {
    let mut tail_ms = 0u64;
    let mut i = 0;
    while i < SUBMIT_RETRY_DELAYS.len() {
        tail_ms += SUBMIT_RETRY_DELAYS[i].as_millis() as u64;
        i += 1;
    }
    SUBMIT_CONFIRM_WINDOW.as_millis() as u64 + tail_ms
};

pub const DEFAULT_COMPACT_CONTEXT_THRESHOLD_PERCENT: u32 = 45;
 // 3x IDLE_TICK_INTERVAL's 60s
/// #814: how stale the delivery-queue badge's own suppression may get before it
/// re-pushes anyway — the independent release for
/// [`OrchRegistry::queue_depth_push`]'s skip (`performance.md` §2 P4).
///
/// 30s, i.e. every tenth attention tick, chosen the way
/// [`STRANDED_JANITOR_EVERY_N_TICKS`] was: the skip's signal is a memory of an
/// emit, not an acknowledgement of one, so a listener that never received the
/// last push wears no badge and nothing in the reading will change to correct it
/// — least of all on a queue stalled for an hour, whose coarsened reading is
/// deliberately stable. **Three ways to be that listener, not one:** a webview
/// that reloaded, an emit that never landed, and — the case a first draft of this
/// paragraph missed (rev finding 3) — a PANE that was not there for it, i.e. one
/// restored or spawned after the last push, whose badge is therefore up to this
/// window late. All three are the same staleness with the same bound; none is a
/// missing badge, only a late one. Bounding the suppression costs at most two
/// emits a minute while anything is queued, and nothing at all when nothing is.
pub(in crate::orchestration) const QUEUE_DEPTH_REPUSH_MS: u64 = 30_000;
/// A pane's terminal output must be stable (unchanged) at least this long
/// before an idle-with-prompt is asserted — the CLI has stopped painting and
/// is genuinely parked on a prompt, not mid-render. Measured across ticks, so
/// it also debounces (needs a couple of consecutive quiet scans).
pub(in crate::orchestration) const ATTENTION_QUIET_MS: u64 = 4000;
/// If the human typed into a pane within this window it does not "need
/// attention" — they are already at the keyboard on it.
pub(in crate::orchestration) const ATTENTION_RECENT_INPUT_MS: u64 = 6000;
/// Gap between the bracketed paste and the Enter that submits it.
///
/// #535: an unconditional stage of the submit path, so it is also an input to
/// `REINJECT_ACK_SETTLE_MS` and tracks automatically. Omitting it from that sum
/// is one of the two ways that floor has already been wrong.
pub(in crate::orchestration) const PASTE_SUBMIT_DELAY: Duration = Duration::from_millis(500);

// Submission discipline: copilot ignores Enter while its agent is running
// (the pasted text just sits in the input box — observed live with a worker
// report landing mid-turn), so before pressing Enter the pane must be quiet
// (turn finished). Enter on an empty box is a no-op in both CLIs, so a
// couple of spaced blind retries are safe and cover late busy-locks.
/// Output must be idle this long before Enter is pressed.
pub(in crate::orchestration) const SUBMIT_QUIET: Duration = Duration::from_millis(1000);
/// Max time to wait for quiet before pressing Enter anyway.
///
/// #535: also an input to `REINJECT_ACK_SETTLE_MS` — changing it moves the
/// window in which an agent's MCP call can be an acknowledgment of a pasted
/// re-grounding. That is computed from this constant, so it tracks
/// automatically; no second place to update.
pub(in crate::orchestration) const SUBMIT_MAX_WAIT: Duration = Duration::from_secs(45);
/// Spaced blind Enter retries after the first (no-ops once submitted).
///
/// **Each entry is a sequential `sleep` in the retry loop, not an absolute
/// offset** — with `[2500, 4500]` the retries land at +2.5s and +7.0s. Reading
/// this array as offsets is a live mistake, not a hypothetical: it is how
/// `REINJECT_ACK_SETTLE_MS` first came out 2.6s short (#535, rev-22 D1).
///
/// #535: also an input to `REINJECT_ACK_SETTLE_MS`, which sums the whole array,
/// so adding or lengthening a retry widens that floor automatically.
pub(in crate::orchestration) const SUBMIT_RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(2500), Duration::from_millis(4500)];

// Submit confirmation + stranded-text flush (#81/#84). A submit that landed
// clears the input box and the CLI repaints / starts its turn — a burst of
// output. An Enter that was ignored (focus-gated pre-#99, still busy, or an
// empty box) produces effectively none. We watch for that burst in a short
// window after the first Enter and record the outcome, so the NEXT delivery to
// the same pane can tell whether the previous prompt is still stranded in the
// box (and would otherwise merge with the new paste).
/// How long after the first Enter to watch for the submit's output burst.
///
/// #535: also an input to `REINJECT_ACK_SETTLE_MS` — it sits between the first
/// Enter and the blind-retry loop, so it is part of the worst-case time before
/// the last Enter can land. Computed from this constant, so it tracks.
pub(in crate::orchestration) const SUBMIT_CONFIRM_WINDOW: Duration = Duration::from_millis(600);
/// After flushing a previous delivery's stranded text, let the CLI settle
/// (box clears, turn starts) before the new paste lands.
pub(in crate::orchestration) const FLUSH_SETTLE: Duration = Duration::from_millis(400);
/// How long the extended post-window monitor polls before each check —
/// cheap (a tail read + a marker-file read), so this can be fairly tight
/// without real cost.
pub(in crate::orchestration) const LATE_MONITOR_POLL: Duration = Duration::from_secs(5);
/// #539: how long a pane's first unconfirmed-delivery alarm waits for
/// stragglers before it is delivered as ONE notice naming every buffered
/// delivery (`OrchRegistry::unconfirmed_pending`).
///
/// Sized from `LATE_MONITOR_POLL`, not picked round: alarms that need
/// coalescing are ones raised by *different* monitors on the same pane, and a
/// monitor only re-reads the ledger (and so only notices it has been
/// superseded) once per poll. Three polls is enough for a straggler that was
/// two ticks behind the first alarm to still land inside the window, and
/// stops well short of the point where a genuine strand's alarm feels late.
///
/// The latency it adds is paid on a condition that already took
/// `PENDING_IDLE_QUIET` (60s) of observed silence to establish, and whose
/// recovery is a human or an orchestrator reading the pane back — never a
/// deadline. Coalescing is a pure win against the cost it targets, which is
/// orchestrator turns, not milliseconds.
pub(in crate::orchestration) const UNCONFIRMED_NOTICE_COALESCE_WINDOW: Duration = Duration::from_secs(15);
/// How long the pane's own output must stay quiet — checked ONLY once the
/// normal confirm/retry window has already closed without a decision —
/// before "no evidence yet" is treated as "genuinely done and still no
/// trace, so it really is lost" rather than "still busy, ask again later".
/// Deliberately its OWN constant, not `SUBMIT_QUIET`: that 1-second bar is
/// tuned for "safe to press Enter", an unrelated question with an unrelated
/// false-positive cost. This one needs enough margin that an ordinary gap
/// in a CLI's own streaming cadence (a pause between tool calls, a spinner
/// tick) can never be mistaken for "finished and idle" — minutes, not
/// seconds. Named plainly in the design note as a byte-count proxy (the
/// SAME category of signal `watchdog_tick`'s stall detection already
/// trusts at this timescale) rather than a semantic "I see an idle prompt"
/// observation, because that's what it actually is.
pub(in crate::orchestration) const PENDING_IDLE_QUIET: Duration = Duration::from_secs(60);
/// #112 round 3 (rev-20 B1): a hard cap on how long a single late-
/// confirmation monitor thread stays alive with nothing resolved.
/// Deliberately generous — the live episode this design responds to needed
/// 38+ minutes — but not infinite: an abandoned pane (a killed agent whose
/// pty somehow never reports closed, or a `Pending` delivery that never
/// resolves and never goes idle because it keeps seeing brief unrelated
/// output) must not hold a poller forever. Combined with the supersession
/// check (`late_monitor_tick`'s doc), this bounds live monitors to at most
/// one per pane most of the time, for at most this long.
pub(in crate::orchestration) const LATE_MONITOR_MAX_LIFETIME: Duration = Duration::from_secs(4 * 3600);
/// Bytes of the pane's live output tail scanned for a pending question
/// (rev-15 N4): `prompt_wait_detected` only ever reads the last ~12 non-empty
/// lines, so a bounded trailing slice is enough — matches the attention
/// path's own trailing window (`ATTENTION_SCAN_BYTES`, the same size for the
/// identical "the prompt is at the end" reason — and since #717 the size of
/// that path's READ, not just of the slice it took afterwards), instead of
/// cloning the whole (up to 256 KB) output ring on every
/// 250ms poll for up to two minutes.
pub(in crate::orchestration) const QUESTION_SCAN_TAIL_BYTES: usize = 4096;
/// Bytes replayed onto a composed grid for the "is it still DISPLAYED"
/// reading (#534). Sized by one requirement and one budget:
///
/// - It must be **at least** `QUESTION_SCAN_TAIL_BYTES`, or the guard could
///   match text in the ring that the replay never saw painted and then read
///   its absence from the screen as evidence it was answered. Being a strict
///   superset is what makes "the paint that caused this hold is inside the
///   window we replayed" true, which is the whole argument for trusting a
///   negative (see the design note).
/// - Bigger is better for fidelity — the replay starts blind, so more bytes
///   means more of the screen genuinely painted rather than left blank — and
///   the cost is a linear byte scan plus one grid, no history retained. 16x
///   the ring window, half of `LATE_MONITOR_QUESTION_SCAN_BYTES`'s cadence
///   argument at 20x its poll rate.
pub(in crate::orchestration) const QUESTION_GRID_REPLAY_BYTES: usize = 64 * 1024;
/// #112 round 3 (rev-20 N1): the late-confirmation monitor's OWN question
/// scan window — deliberately larger than `QUESTION_SCAN_TAIL_BYTES`. That
/// constant was sized for the 250ms-cadence pre-Enter/retry checkpoints,
/// where a bigger read on every poll adds up; the monitor polls once every
/// `LATE_MONITOR_POLL` (5s), so a much larger read costs nothing measurable
/// there. It needs the extra room: a dialog rendered above a long,
/// literally-rendered paste (Tier 1 governing a multi-KB brief) sits
/// chronologically BEFORE that paste in the tail, so a 4KB window could be
/// entirely paste-plus-chrome and miss the dialog entirely — exactly the
/// wrong direction to be wrong in, since missing a live question is what
/// lets the idle trigger fire while the human is still expected to answer.
pub(in crate::orchestration) const LATE_MONITOR_QUESTION_SCAN_BYTES: usize = 32 * 1024;
/// Poll interval for the readiness check.
pub(in crate::orchestration) const READY_POLL: Duration = Duration::from_millis(250);

// Copilot autopilot consent (#101/#179): a group copilot agent is launched with
// `--autopilot`, which makes copilot open an "Enable autopilot mode" dialog the
// first time a message is submitted (NOT at boot — verified live on 1.0.69: a
// fresh pane paints a normal input box). The kickoff path answers it
// deterministically (Enter on the default "Enable all permissions") right AFTER
// the first submit, which both enables autopilot and lets the just-submitted
// brief proceed. Fail-soft: if the dialog never appears, delivery proceeds.
/// How long to watch for the consent dialog after the kickoff submit before
/// giving up and letting the submit retries carry on. Tuned to the GROUP
/// path, where the dialog-triggering submit is loomux's own kickoff Enter —
/// fired within milliseconds of this watch starting.
#[doc(hidden)] // pub for integration tests
pub const AUTOPILOT_DIALOG_WAIT: Duration = Duration::from_secs(12);
/// How long a SOLO pane's watcher watches for the consent dialog (#364) before
/// giving up. Far longer than [`AUTOPILOT_DIALOG_WAIT`] because the
/// dialog-triggering submit here is the HUMAN's own first message — there is
/// no programmatic Enter to key the wait off, so it must tolerate however long
/// a person takes to read a freshly booted pane and type into it, not just the
/// group path's near-instant follow-through.
#[doc(hidden)] // pub for integration tests
pub const SOLO_AUTOPILOT_DIALOG_WAIT: Duration = Duration::from_secs(600);

// Echo verification: a paste that landed makes the TUI redraw its input box
// (observable as output bytes). A paste that produced no output within the
// window was flushed by a CLI whose stdin reader wasn't attached yet
// (observed live with copilot, whose input attaches well after its UI
// paints) — wait and retype.
/// How long a paste has to produce echo output before it counts as eaten.
///
/// #535: with `ECHO_ATTEMPTS`/`ECHO_RETRY_DELAY`, an input to
/// `REINJECT_ACK_SETTLE_MS` — the echo loop runs on every delivery, before the
/// Enter, so it is part of the worst case for "could the agent have read this
/// yet". Lengthening any of the three widens that floor automatically.
pub(in crate::orchestration) const ECHO_WINDOW: Duration = Duration::from_millis(2000);
/// Minimum output growth that counts as the input box echoing the paste.
pub(in crate::orchestration) const ECHO_MIN_BYTES: u64 = 8;
/// Pause before retyping after an eaten paste (input attach may be close).
///
/// #535: an input to `REINJECT_ACK_SETTLE_MS` — see `ECHO_WINDOW`. Note this
/// sleep also runs after the FINAL attempt, before the loop condition ends it,
/// so the worst case is `ECHO_ATTEMPTS` of it, not `ECHO_ATTEMPTS - 1`.
pub(in crate::orchestration) const ECHO_RETRY_DELAY: Duration = Duration::from_millis(1500);
/// Total attempts before typing blind and letting the human see the result.
///
/// #535: an input to `REINJECT_ACK_SETTLE_MS` — see `ECHO_WINDOW`.
pub(in crate::orchestration) const ECHO_ATTEMPTS: u32 = 3;
