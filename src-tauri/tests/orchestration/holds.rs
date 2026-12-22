//! Holds and notices: queue-full, the orchestrator notice relay, hold episodes, undeliverable notices, pause and resume.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ---------- #563: no invisible hold, no silent queue-full ----------
//
// The incident: a copilot orchestrator's deliveries were held against a pane
// that looked EMPTY, with no warning at all, until the delivery queue filled
// completely and work was dropped. The investigation (issue comment) found two
// structural causes, and each test below pins one of them.

#[test]
fn a_held_pane_is_reported_from_the_first_poll_not_only_after_the_bound() {
    // #563's core defect, at the decision that owns it.
    //
    // The pane-header chip only ever existed INSIDE one `deliver_now` attempt,
    // around its individually-capped waits. The hold a human actually sits in
    // front of lives BETWEEN attempts, in `run_queue_drainer`'s poll loop —
    // and that loop consulted `held_escalation`, which returned `None` for
    // every poll inside `QUESTION_HOLD_STALE_AFTER`. Ten minutes of a pane
    // saying nothing while loomux withheld every delivery to it, and (per that
    // constant's own doc) up to ~19 in practice because the bound is only
    // sampled between attempts.
    //
    // A hold that is visible is an inconvenience; a hold that is invisible
    // until the queue overflows is a work-loss event.
    let bound = QUESTION_HOLD_STALE_AFTER.as_millis() as u64;
    let held = 1_000_000u64;
    let one_poll_in = held + 2_000; // a single QUEUE_DRAIN_POLL tick

    let box_hold = held_escalation(WriteAdmission::HoldBoxOccupied, held, one_poll_in, bound, false);
    assert_ne!(
        box_hold,
        HeldEscalation::None,
        "a pane held two seconds into an hours-long hold must report SOMETHING — reporting \
         nothing until the bound is #563"
    );
    assert_eq!(
        box_hold,
        HeldEscalation::Chip(HeldReason::BoxOccupied),
        "and what it reports is the chip, naming the gate that is actually blocking"
    );

    let question_hold = held_escalation(WriteAdmission::HoldQuestion, held, one_poll_in, bound, false);
    assert_ne!(question_hold, HeldEscalation::None);
    assert_eq!(
        question_hold,
        HeldEscalation::Chip(HeldReason::InteractiveQuestion),
        "a question hold chips as a question, not as leftover typing — the two ask the human \
         for different actions"
    );

    // The escalation is unchanged: still at the bound, still one-shot. #563 is
    // about the silence BEFORE it, and a fix that moved the badge earlier
    // instead would trade one wrong behaviour for another (a badge on every
    // ordinary two-second hold).
    assert_eq!(
        held_escalation(WriteAdmission::HoldBoxOccupied, held, held + bound, bound, false),
        HeldEscalation::Badge(StrandedBlocker::HumanInput),
        "the ten-minute escalation still fires exactly where it did"
    );
}

#[test]
fn a_recovered_pane_is_cleared_even_when_it_was_never_escalated() {
    // The mirror-image bug the fix must not introduce. With a chip that can be
    // up without a badge ever having fired, "we badged, so there is something
    // to clear" stopped being a safe inference: a pane held for two minutes
    // and then released would keep a permanent ⏸ chip, which is worse than no
    // chip at all — a stale "held" badge trains a human to ignore the real one.
    let bound = QUESTION_HOLD_STALE_AFTER.as_millis() as u64;
    let (held, now) = (1_000_000u64, 1_060_000u64);

    assert_eq!(
        held_escalation(WriteAdmission::Go, held, now, bound, false),
        HeldEscalation::Clear,
        "a writable pane must clear, even though nothing was ever escalated — the chip is what \
         is coming down. Callers guard their own clears, so this costs no spurious audit line"
    );
    assert_eq!(
        held_escalation(WriteAdmission::Go, held, now, bound, true),
        HeldEscalation::Clear,
        "and the badged case still clears, exactly as before"
    );
}

// ---------- #578: an orchestrator channel that is not a delivery ----------
//
// `notify_queue` returns early with `notice-suppressed` whenever the target IS
// the group's own orchestrator, and that suppression is *correct*: a prompt
// announcing the orchestrator's own blocked delivery would queue behind the
// very block it is reporting. What was wrong is what happened next — the
// notice was DISCARDED. #563/#572 routed around it with channels that survive
// an orchestrator target (the held chip, the attention badge), but both of
// those reach a HUMAN AT THE WINDOW; on an unattended overnight run nobody is
// told at all, which is what `StrandedBlocker::QuestionStale`'s doc predicted
// in exactly those words.
//
// The channel added here is not a delivery: the notice is parked and rides
// back on the orchestrator's next MCP tool result — a call the orchestrator
// itself made, which is also the proof that it is running and reading at that
// instant. Nothing is typed into the blocked pane, so nothing can queue behind
// the block it reports.

// ---- #632: the two MULTI-ROW producers that actually ride the pty ----
//
// #624's relay never touches a pane on its own. These two do: the resume
// notice is an in-band delivery pasted into an orchestrator's pane, and a
// coalesced flush IS the prompt. `mask_loomux_notices` claims one row per
// marker, so before this every continuation row of both — the `  - ` item
// lines and the `-----` banners — survived into the tail the question gate and
// the attention chips read.

#[test]
fn every_framing_row_of_a_coalesced_flush_is_maskable_but_the_payload_is_left_alone() {
    // The deliberate SPLIT, which is the whole design decision in #632.
    //
    // A coalesced flush is two kinds of row. The header and the per-constituent
    // `-----` banners are loomux's own framing: they exist only BECAUSE the
    // deliveries were merged, they are prose about deliveries, and they must
    // mask away. The constituent text is the delivery itself — byte-identical
    // to what that entry would have pasted had it flushed alone — so masking it
    // would blind the gate to ordinary pane content that no other delivery path
    // hides. It stays, and it latches. That is the conservative direction: a
    // hold that clears late is `QuestionStale`'s problem, an Enter released
    // into a live dialog is #420's.
    let now = 1_000_000u64;
    let items = [
        queue::FlushConstituent {
            id: 11,
            from: "orchestrator",
            enqueued_ms: now - 300_000,
            coalesced: 2,
            text: "FIRST-BODY",
        },
        queue::FlushConstituent {
            id: 12,
            from: "w-7",
            enqueued_ms: now - 45_000,
            coalesced: 0,
            text: "SECOND-BODY line one\nSECOND-BODY line two",
        },
    ];
    let out = queue::coalesced_flush_text(&items, 3, now, queue::FlushCause::PaneBlocked);
    let payloads: Vec<&str> = items.iter().map(|c| c.text).collect();

    assert_eq!(
        unmaskable_framing_rows(&out, &payloads),
        Vec::<String>::new(),
        "the header and every itemization banner must mask away (#632): {out}"
    );
    // Not vacuous in either direction. The banners must really have been there
    // and must really be gone...
    assert!(out.contains("----- 1/2"), "the banners are genuinely rendered: {out}");
    let masked = mask_loomux_notices(&out);
    assert!(!masked.contains("-----"), "and genuinely masked: {masked}");
    assert!(!masked.contains("from orchestrator"), "framing prose goes with them: {masked}");
    assert!(!masked.contains("more follow"), "header too: {masked}");
    // ...and every payload row must have SURVIVED, including the second row of
    // a multi-row constituent. A mask that swallowed these would be the
    // over-mask #621 rejected, reached from a row an agent can forge.
    for row in ["FIRST-BODY", "SECOND-BODY line one", "SECOND-BODY line two"] {
        assert!(
            masked.contains(row),
            "constituent payload is agent text by design and must stay visible to the \
             detector (#632) — missing {row:?} from: {masked}"
        );
    }
}

#[test]
fn a_forged_banner_row_buys_an_agent_exactly_one_row_and_never_the_payload_below() {
    // The adversarial case for the SHAPE this PR introduced, and the reason it
    // reframes rows rather than teaching the mask a block form.
    //
    // The marker is unforgeable only in the delivery direction; an agent's own
    // pane output is not sanitized, so an agent can print
    // `[orrerix] ----- 1/2 · from w-7 …` itself. Under the shipped rule that
    // costs it exactly one row — its own. Under the rejected alternative ("mask
    // from a banner row to the next one"), that single forged row would delete
    // everything below it, and a permission dialog painted there would be
    // masked into "no question". That is #420, reached from pane output.
    let forged = format!(
        "{NOTICE_MARKER} ----- 1/2 · from w-7 · queued just now (id 1, t=0) -----\n\
         Do you want to run npm test? (y/n)\n\
           • {NOTICE_MARKER} ...and 3 more — see the audit log\n\
         ❯ Yes"
    );
    let masked = mask_loomux_notices(&forged);
    assert!(
        masked.contains("Do you want to run npm test? (y/n)"),
        "a forged banner must not take the row below it (#621/#632): {masked}"
    );
    assert!(
        masked.contains("❯ Yes"),
        "nor the pointer row below a forged item row: {masked}"
    );
    assert_eq!(
        masked.lines().filter(|l| !l.trim().is_empty()).count(),
        2,
        "and it really did claim its own two rows, so this is not passing by doing \
         nothing: {masked}"
    );
}

// ---------- #560: the escalation clock is the PANE's hold episode ----------
//
// #532 measured its ten-minute escalation from the front queue ENTRY's
// `enqueued_ms` while keying its one-shot on `pty_id`. Those two do not describe
// the same thing, and both reported symptoms are that mismatch:
//
//  1. a writable poll dropped the one-shot but not the clock, so the very next
//     held poll found the bound already elapsed and re-badged — audit churn on
//     exactly the pane the feature exists for (a human typing with a delivery
//     queued behind them toggles occupancy on every Enter);
//  2. `enqueue_stranded_front` pushes a `StrandedSubmit` marker at the FRONT
//     carrying a fresh `now_ms()`, so a pasted-but-unsubmitted delivery handed
//     the bound a brand-new clock on a pane that had been blocked continuously.
//
// Each test below drives one of them through the real code path — the registry
// methods `run_queue_drainer` actually calls, since the drainer itself needs an
// `AppHandle` no headless test can build.

/// How many audit lines of `action` this group has written. Distinct from the
/// substring-counting `audit_count` above on purpose: a churn assertion has to
/// match the `action` FIELD exactly, or a detail value that happens to contain
/// the same text would inflate it.
pub(crate) fn hold_audit_count(reg: &OrchRegistry, group: &GroupId, action: &str) -> usize {
    reg.audit_log(group).iter().filter(|e| e.action == action).count()
}

#[test]
fn only_an_accepted_delivery_ends_a_hold_episode() {
    // The lifecycle rule itself, which is the whole of symptom 1's fix. Stated
    // as a closed set so that a future observation cannot be added without
    // deciding, in one place, what it does to the clock.
    assert!(
        ends_hold_episode(HoldObservation::Delivered),
        "a delivery LANDING is the pane proving it can accept a write — that, and nothing \
         weaker, ends the episode"
    );
    assert!(
        !ends_hold_episode(HoldObservation::WritablePoll),
        "a writable POLL is provisional: the drainer goes straight on to deliver_now, which \
         re-reads both gates and can still abort. Ending the episode here is #560 symptom 1 — \
         and if it also restarted the clock, a pane flickering faster than the bound would \
         never badge AT ALL, which is the #532 bug class over again"
    );
    assert!(!ends_hold_episode(HoldObservation::HeldPoll));
    assert!(!ends_hold_episode(HoldObservation::Aborted));
    assert!(
        ends_hold_episode(HoldObservation::Retired),
        "#813: retiring a StrandedSubmit marker also ends the episode — whatever loomux was \
         holding this pane for is over. It is a SEPARATE observation from `Delivered` because \
         the pane accepted no write, and reusing `Delivered` would put that false claim into \
         the audit trail"
    );

    // Both ways of failing to deliver start a clock. `Aborted` matters on its
    // own: a hold that lives entirely inside `deliver_now` (every poll reads
    // writable, every attempt then aborts) would otherwise never open an
    // episode, and that pane is exactly as stuck as one that fails at the poll.
    assert!(opens_hold_episode(HoldObservation::HeldPoll));
    assert!(opens_hold_episode(HoldObservation::Aborted));
    assert!(!opens_hold_episode(HoldObservation::WritablePoll));
    assert!(
        !opens_hold_episode(HoldObservation::Delivered),
        "and the one observation that ends an episode must never also open one"
    );
    assert!(!opens_hold_episode(HoldObservation::Retired), "same for #813's second ender");
}

#[test]
fn retiring_a_marker_ends_the_episode_without_clearing_the_badge() {
    // #813 review F2. `note_hold` drops a badged pane's stranded note when an
    // episode ENDS, and #813 added a second ender — so `Retired` inherited a
    // badge clear that its own retire arm had already decided against, taking a
    // `TextGone`/`NothingStranded` badge down behind that decision's back. The
    // two paths disagreed, and the code was the one that was wrong.
    //
    // The rule: a DELIVERY licenses the clear here, because the pane proved it
    // can accept a write. A retirement proves nothing of the sort — it is the
    // whole reason `HoldObservation::Retired` is not `Delivered` — so the badge
    // decision belongs to the retire arm alone (`resolves_the_pane`).
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 8134u32;
    let bound = QUESTION_HOLD_STALE_AFTER.as_millis() as u64;
    let t0 = 1_000_000u64;
    // #820: the trailing `None` is the question-gate witness, which this test
    // has nothing to say about — its admission is `HoldBoxOccupied`, so no
    // question ever matched. Supplying it changes nothing about #813's
    // retirement semantics, which are what this test is pinning.
    let step =
        |admission, now| reg.hold_escalation_step(&g.id, &w.id, pty, admission, 1, now, bound, None, None);

    // Drive a real hold episode to its escalation, so a badge is genuinely up
    // and genuinely owned by THIS episode — the only case `note_hold` clears.
    step(WriteAdmission::HoldBoxOccupied, t0);
    assert_eq!(
        step(WriteAdmission::HoldBoxOccupied, t0 + bound),
        HeldEscalation::Badge(StrandedBlocker::HumanInput)
    );
    assert!(reg.hold_episode_badged(pty), "precondition: this episode raised the badge");
    assert!(reg.stranded_note(&w.id).is_some(), "precondition: the chip is up");

    reg.note_hold(&g.id, &w.id, pty, HoldObservation::Retired, t0 + bound + 6_000);

    assert_eq!(
        reg.hold_episode_since(pty),
        None,
        "the episode still ENDS — loomux is no longer holding this pane on that entry, so a \
         later hold clocks and badges afresh"
    );
    assert!(
        reg.stranded_note(&w.id).is_some(),
        "but the chip stays: retiring a marker is not the pane accepting a write, and the \
         retire arm — not this function — decides per reason whether the human is done here"
    );
    assert_eq!(
        hold_audit_count(&reg, &g.id, "stranded-cleared"), 0,
        "and nothing was audited as cleared, because nothing was"
    );
}

#[test]
fn a_writable_poll_never_re_badges_a_pane_that_was_already_escalated() {
    // Symptom 1, end to end, through the step the drainer calls.
    //
    // The pre-#560 sequence: badge at ten minutes → the gates clear for a single
    // poll → `Clear` drops the one-shot → the next held poll finds the bound
    // (measured from an entry timestamp that did not move) already elapsed and
    // badges again. One `stranded-attention` + one `stranded-cleared` per
    // flicker, on a pane that never stopped being stuck.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 5601u32;
    let bound = QUESTION_HOLD_STALE_AFTER.as_millis() as u64;
    let t0 = 1_000_000u64;
    let step = |admission, now| reg.hold_escalation_step(&g.id, &w.id, pty, admission, 1, now, bound, None, None);

    assert_eq!(
        step(WriteAdmission::HoldBoxOccupied, t0),
        HeldEscalation::Chip(HeldReason::BoxOccupied),
        "the first held poll opens the episode and chips (#563)"
    );
    assert_eq!(reg.hold_episode_since(pty), Some(t0), "the clock is the PANE's, stamped once");
    assert_eq!(step(WriteAdmission::HoldBoxOccupied, t0 + 2_000), HeldEscalation::Chip(HeldReason::BoxOccupied));
    assert_eq!(
        step(WriteAdmission::HoldBoxOccupied, t0 + bound),
        HeldEscalation::Badge(StrandedBlocker::HumanInput),
        "and the escalation still fires exactly where #532 put it"
    );
    assert!(reg.hold_episode_badged(pty));

    // THE FLICKER — the human presses Enter, the box empties for one poll.
    assert_eq!(step(WriteAdmission::Go, t0 + bound + 2_000), HeldEscalation::Clear);
    assert_eq!(
        reg.hold_episode_since(pty),
        Some(t0),
        "a writable poll does NOT restart the clock — it is a reading, not a delivery"
    );
    assert!(
        reg.hold_episode_badged(pty),
        "and it does not disarm the one-shot either; the clock and the one-shot are now the \
         SAME record, so they cannot come apart"
    );
    assert_eq!(
        step(WriteAdmission::HoldBoxOccupied, t0 + bound + 4_000),
        HeldEscalation::None,
        "so the next held poll has nothing new to say — no second badge"
    );

    assert_eq!(
        hold_audit_count(&reg, &g.id, "stranded-attention"), 1,
        "one escalation per hold episode, across the flicker — the churn is the defect"
    );
    assert_eq!(
        hold_audit_count(&reg, &g.id, "stranded-cleared"), 0,
        "and nothing was cleared: the pane never accepted a delivery"
    );
    assert_eq!(
        hold_audit_count(&reg, &g.id, "delivery-held-in-queue"), 1,
        "the once-per-episode hold line churned the same way — it was keyed on the pane-header \
         chip, which is LIVE state that comes down on every writable poll"
    );

    // Only the delivery landing ends it — and then a LATER hold is a new
    // episode, with its own clock and its own badge.
    reg.note_hold(&g.id, &w.id, pty, HoldObservation::Delivered, t0 + bound + 6_000);
    assert_eq!(reg.hold_episode_since(pty), None);
    assert!(!reg.hold_episode_badged(pty));
    assert_eq!(
        hold_audit_count(&reg, &g.id, "stranded-cleared"), 1,
        "the badge comes down where the pane PROVED it could accept a write"
    );

    let t1 = t0 + bound + 8_000;
    assert_eq!(step(WriteAdmission::HoldQuestion, t1), HeldEscalation::Chip(HeldReason::InteractiveQuestion));
    assert_eq!(reg.hold_episode_since(pty), Some(t1), "a later hold clocks afresh, never from t0");
    assert_eq!(
        step(WriteAdmission::HoldQuestion, t1 + bound),
        HeldEscalation::Badge(StrandedBlocker::QuestionStale),
        "and badges afresh — suppressing the SECOND escalation would be the mirror-image bug"
    );
    assert_eq!(hold_audit_count(&reg, &g.id, "delivery-held-in-queue"), 2, "one line per episode, two episodes");
}

#[test]
fn a_stranded_front_marker_never_pushes_the_escalation_clock_forward() {
    // Symptom 2, against the real `enqueue_stranded_front`.
    //
    // A delivery that pastes and then has its Enter withheld pops its batch and
    // pushes a `StrandedSubmit` marker at the FRONT, stamped `now_ms()`. Read
    // the bound off the front entry and the ten-minute clock restarts from that
    // moment — on a pane whose whole problem is that it has been blocked the
    // entire time.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 5602u32;
    let bound = QUESTION_HOLD_STALE_AFTER.as_millis() as u64;
    let t0 = 2_000_000u64;

    // The pane is held; the episode opens. Then the paste lands and the Enter is
    // withheld: the text entry is replaced by a marker minted right now.
    reg.hold_escalation_step(&g.id, &w.id, pty, WriteAdmission::HoldQuestion, 1, t0, bound, None, None);
    reg.enqueue_text(&g.id, &w.id, "orrerix", "the brief", pty, queue::EnqueueReason::Arrival).unwrap();
    reg.enqueue_stranded_front(&g.id, &w.id, "orrerix", pty, queue::EnqueueReason::Question)
        .unwrap();
    reg.note_hold(&g.id, &w.id, pty, HoldObservation::Aborted, t0 + 1_000);

    let front = reg.queue_snapshot(pty).remove(0);
    assert_eq!(front.payload, queue::QueuedPayload::StrandedSubmit, "the marker is the front entry");
    assert!(
        front.enqueued_ms > t0,
        "and it really is younger than the hold — otherwise this test proves nothing about a \
         clock that could be pushed (front.enqueued_ms = {}, hold began {t0})",
        front.enqueued_ms
    );
    assert_eq!(
        reg.hold_episode_since(pty),
        Some(t0),
        "the pane's clock is untouched by the marker: an aborted attempt is not a recovery"
    );

    // At t0 + bound the pane has been blocked for the full ten minutes, so the
    // escalation is due. Read off the marker instead and it is not — that
    // difference IS the defect.
    let now = t0 + bound;
    assert_eq!(
        held_escalation(WriteAdmission::HoldQuestion, reg.hold_episode_since(pty).unwrap(), now, bound, false),
        HeldEscalation::Badge(StrandedBlocker::QuestionStale),
        "the episode clock escalates on time"
    );
    assert_eq!(
        held_escalation(WriteAdmission::HoldQuestion, front.enqueued_ms, now, bound, false),
        HeldEscalation::Chip(HeldReason::InteractiveQuestion),
        "while the marker's own stamp would still be inside the bound — the badge deferred by \
         the very event that proves the pane is stuck"
    );
    assert_eq!(
        reg.hold_escalation_step(&g.id, &w.id, pty, WriteAdmission::HoldQuestion, 2, now, bound, None, None),
        HeldEscalation::Badge(StrandedBlocker::QuestionStale),
        "and the step the drainer actually calls takes the episode clock, not the front entry"
    );
}

#[test]
fn the_still_queued_clock_is_not_restarted_by_a_stranded_marker() {
    // The same defect, on the 30-minute notice. It was measured from the FRONT
    // entry's stamp, and `enqueue_stranded_front` makes the front the YOUNGEST
    // entry in the queue — so a pasted-but-unsubmitted delivery pushed the
    // notice out by the very event that proves the pane is stuck.
    //
    // An integration test rather than one of `queue.rs`'s own inline unit tests
    // purely so it shares a target with the four above: `cargo test` stops at
    // the first failing target, and a red-evidence run that dies in the lib
    // suite never reaches the `tests/orchestration/` target at all.
    let threshold_ms = queue::QUEUE_STILL_QUEUED_NOTICE_AFTER.as_millis() as u64;
    let held_since = 1_000_000u64;
    let now = held_since + threshold_ms;
    // The marker was minted one second ago; it is the only entry left, because
    // the batch it stood for was popped when the paste landed.
    let marker_ms = now - 1_000;

    assert!(
        !queue::should_fire_still_queued_notice(marker_ms, now, false),
        "reading the marker's own stamp, the pane looks one second old — this is the defect"
    );
    assert!(
        queue::should_fire_still_queued_notice(queue::undelivered_since(marker_ms, Some(held_since)), now, false),
        "the pane has had undelivered work for the full threshold, and the hold episode is the \
         only reading that still says so"
    );

    // The other direction, which is why the entry term is kept: a delivery
    // landing ends the episode, but entries the flush could not fit stay queued
    // and must keep their own age.
    let old_entry = now - threshold_ms;
    assert_eq!(queue::undelivered_since(old_entry, None), old_entry);
    assert!(queue::should_fire_still_queued_notice(queue::undelivered_since(old_entry, None), now, false));
    // And with both, the EARLIER wins in either arrangement.
    assert_eq!(queue::undelivered_since(old_entry, Some(now)), old_entry);
    assert_eq!(queue::undelivered_since(now, Some(old_entry)), old_entry);
}

#[test]
fn a_pane_whose_queue_goes_away_ends_its_hold_episode() {
    // The other end of the lifecycle: the queue emptying, not a delivery
    // landing. Exercised here through `drop_queue` (the standalone path); the
    // drainer's own exits do the same inside `commit_exit`'s generation-guarded
    // step, which cannot go through `note_hold` because that removal has to be
    // atomic with the emptiness check. A record left behind would hand the NEXT
    // drainer on this pty a clock from a queue that no longer exists.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 5603u32;
    let bound = QUESTION_HOLD_STALE_AFTER.as_millis() as u64;
    let t0 = 3_000_000u64;

    reg.hold_escalation_step(&g.id, &w.id, pty, WriteAdmission::HoldBoxOccupied, 1, t0, bound, None, None);
    reg.hold_escalation_step(&g.id, &w.id, pty, WriteAdmission::HoldBoxOccupied, 1, t0 + bound, bound, None, None);
    assert_eq!(reg.hold_episode_since(pty), Some(t0));
    assert!(reg.hold_episode_badged(pty));

    reg.drop_queue(&g.id, pty, queue::DropReason::AgentDied);
    assert_eq!(
        reg.hold_episode_since(pty),
        None,
        "the pane's queue is gone, so nothing is being held on it — and a stale record would \
         make a successor drainer's first poll look ten minutes old"
    );
    assert!(!reg.hold_episode_badged(pty));
}

// ---------- #590 L2: a held [orrerix] notice is surfaced host-side ----------
//
// The incident (this group, PR #577): a worker registered a CI watch AND
// blocked its turn on a shell wait for checks that could never exist, because
// the PR had gone CONFLICTING. The watch's own CONFLICTING notice fired — and
// a notice is delivered by typing into the pane, which a mid-turn pane cannot
// take. So the turn waited on a condition whose resolution was queued behind
// the turn itself, and the only channel that could have broken it was the one
// blocked by it. Recovery took a watchdog plus a human reading the pane.
//
// Layer 1 (PR #594) told delegates not to do that. Layer 2 is here: loomux can
// SEE this state from the host side — a hold episode past the bound on a pane
// whose queue holds loomux's own notice — and now says so on a channel that is
// not the blocked pane.

#[test]
fn a_dialog_on_screen_outranks_the_absence_of_keystrokes() {
    // The precedence, which is the one ordering a future edit must not swap.
    // `last_user_input_ms` is stamped only for keystroke-like input (#496), and
    // its stated tradeoff is that arrow keys and menu navigation classify
    // Neutral with a zero occupancy delta and never stamp it. So a human
    // sitting in a permission dialog looks EXACTLY like a pane with no human
    // at all — and reading the dialog first is what keeps that from being
    // reported as a mid-turn stall.
    let started = 1_000_000u64;
    assert_eq!(
        undeliverable_cause(Some(HeldReason::InteractiveQuestion), Some(0), started),
        UndeliverableCause::QuestionOnScreen,
        "a rendered dialog is an observation; the keystroke clock is an inference from absence"
    );
    assert_eq!(
        undeliverable_cause(Some(HeldReason::InteractiveQuestion), Some(started + 5_000), started),
        UndeliverableCause::QuestionOnScreen,
        "and a human answering it does not turn it into the box-occupied case"
    );

    // The box-occupied cases, split on the one question that matters: has a
    // human touched this pane at any point in the whole time it has been
    // refusing our delivery?
    assert_eq!(
        undeliverable_cause(Some(HeldReason::BoxOccupied), Some(started - 1), started),
        UndeliverableCause::PaneMidTurn,
        "a stamp from BEFORE the episode is a fact about an earlier session at this pane — it \
         says nothing about what is in the box now"
    );
    assert_eq!(
        undeliverable_cause(Some(HeldReason::BoxOccupied), Some(0), started),
        UndeliverableCause::PaneMidTurn,
        "and a pane no human has ever typed into reads 0, not None"
    );
    assert_eq!(
        undeliverable_cause(Some(HeldReason::BoxOccupied), Some(started), started),
        UndeliverableCause::HumanTyping,
        "a keystroke AT the episode boundary counts as during it — the safe direction, since \
         the cost of being wrong here is a softer notice, not a missed one"
    );
    assert_eq!(
        undeliverable_cause(Some(HeldReason::Typing), Some(started + 60_000), started),
        UndeliverableCause::HumanTyping,
        "#43's typing gate lands in the same cell as #111's box gate — both mean the box"
    );

    // And the two ways to have nothing to classify from.
    assert_eq!(
        undeliverable_cause(Some(HeldReason::BoxOccupied), None, started),
        UndeliverableCause::Unknown,
        "a closed pty has no stamp — and a notice must never assert a cause it did not observe"
    );
    assert_eq!(
        undeliverable_cause(None, Some(0), started),
        UndeliverableCause::Unknown,
        "no gate, no diagnosis"
    );
}

#[test]
fn the_undeliverable_notice_is_one_marker_led_line_that_names_the_pane_and_the_cause() {
    // Maskability first (#621/#624): this text can be parked in the
    // orchestrator inbox, and `OrchNoticeInbox::park`'s own debug_assert
    // enforces the same invariant at the door. A second row here would ride an
    // orchestrator's pane unmasked and could re-arm the question gate the
    // notice is about.
    // Asserted through #632's `unmaskable_framing_rows` rather than through a
    // bare `mask_loomux_notices(..).is_empty()`, so this notice sits under the
    // SAME expression of the rule as the multi-row producers #638 brought under
    // it. The two are equivalent for a one-row notice; what the shared helper
    // buys is that a later sweep over "every loomux-authored row is maskable"
    // finds this one where it expects to, and that a regression names the rows
    // that survived instead of only asserting that something did.
    for cause in [
        UndeliverableCause::PaneMidTurn,
        UndeliverableCause::HumanTyping,
        UndeliverableCause::QuestionOnScreen,
        UndeliverableCause::Unknown,
    ] {
        let n = undeliverable_notice("w-8", 1, 3, 10, cause);
        assert_eq!(
            unmaskable_framing_rows(&n, &[]),
            Vec::<String>::new(),
            "every row of every cause must be one `mask_loomux_notices` can claim: {n:?}"
        );
        // And the distinct claim the helper does NOT make: that there is only
        // ever one row to begin with. `park`'s `debug_assert` enforces it at the
        // door, and this is the constructor-side statement of the same thing.
        assert_eq!(n.lines().count(), 1, "a parked notice must be a single line: {n:?}");
    }

    let n = undeliverable_notice("w-8", 1, 3, 10, UndeliverableCause::PaneMidTurn);
    assert!(n.contains("notice undeliverable 10 min"), "the headline the issue asked for: {n}");
    assert!(n.contains("w-8"), "which pane: {n}");
    assert!(n.contains("1 of 3"), "how much of the backlog is loomux's own: {n}");
    assert!(n.contains("pane mid-turn"), "the diagnosis: {n}");
    assert!(
        n.contains("no human keystroke since the hold began"),
        "and the evidence behind it, so a reader can check the claim rather than trust it: {n}"
    );
    assert!(
        n.contains("do not wait on it"),
        "the whole point is that this pane will not clear itself: {n}"
    );

    let human = undeliverable_notice("w-8", 1, 1, 10, UndeliverableCause::HumanTyping);
    assert!(
        human.contains("will clear when they submit it"),
        "a human mid-line is NOT a stall and must not read like one: {human}"
    );
    let many = undeliverable_notice("w-8", 2, 4, 10, UndeliverableCause::PaneMidTurn);
    assert!(many.contains("2 of 4 deliveries"), "plural reads naturally too: {many}");
    assert!(many.contains("are loomux's own notices"), "{many}");
}

// ---------- #569: the LEGACY discard scan, and what resume says about it -------
//
// Option 2 (enqueue-while-paused) made `prompt-suppressed-paused` a line no
// build writes any more: a pause queues. The scan below it is kept, and so are
// these tests, for the one window where a payload can still have been
// destroyed — a group paused under an older loomux and resumed under this one.
// Every fixture here is therefore a LEGACY timeline by construction, which is
// why they are built by hand rather than driven through `deliver_prompt`
// (whose pause branch can no longer produce one). The live, queueing behavior
// is covered in the `#569 option 2` section further down.

/// One audit entry, as `suppressed_during_pause` reads them.
pub(crate) fn audit(actor: &str, action: &str, detail: Value) -> AuditEntry {
    AuditEntry { ts_ms: 0, actor: actor.to_string(), action: action.to_string(), detail }
}

/// A `prompt-suppressed-paused` line: actor is the SENDER, `to`/`text` the
/// payload — exactly the shape `deliver_prompt`'s pause branch wrote BEFORE
/// #569 option 2. Nothing writes it now; that is what makes it a legacy
/// fixture rather than a stale duplicate of live behavior.
pub(crate) fn suppressed(from: &str, to: &str, text: &str) -> AuditEntry {
    audit(from, "prompt-suppressed-paused", json!({ "to": to, "text": text }))
}

// ---------- #569 option 2: a pause QUEUES, and resume flushes ----------
//
// The human's decision on this issue: paused-group deliveries are held in the
// target pane's durable queue and delivered on resume, not destroyed. What
// follows pins the behavior end to end; the legacy-discard scan that option 1
// shipped is covered in its own section above and is now reachable only from a
// group paused by an older build.

// ---------- #620: a kickoff held through a pause is still a kickoff ----------
//
// #569 made a paused delivery SURVIVE; it did not make it survive as what it
// is. `flush_paused_queues` started every drainer with `None`, so a
// `FreshKickoff` queued during a pause pasted at resume with `wait_ready:
// false, confirm_autopilot: false, fresh_kickoff: false`. For a copilot pane
// under `--autopilot` that is a wedge rather than a timing nit: the consent
// dialog appears AFTER the kickoff Enter, so nobody dismisses it, and #517's
// late-kickoff recovery is unarmed because the drainer was never told this was
// a kickoff. What follows pins the kind onto the entry (the only thing that
// outlives the `deliver_prompt` call) and the treatment back off it.

#[test]
fn a_queue_record_written_before_the_kind_existed_reads_as_a_plain_prompt() {
    // `QueuedDelivery` IS the on-disk record (#468), so a field added to it is
    // a change to a persisted format: a `queue.json` written by a build that
    // predates #620 has to keep parsing. It comes back as `MidSession` — the
    // conservative direction, because every treatment the kind can switch ON is
    // an action taken against a live pane, and a record that cannot say what it
    // was must trigger none of them.
    let legacy = json!({
        "version": queue::SNAPSHOT_VERSION,
        "written_ms": 1,
        "entries": [{
            "pty_id": 9, "id": 1, "agent_id": "w-1", "from": "orch-1",
            "payload": { "kind": "text", "text": "queued by an older build" },
            "reason": "group-paused", "enqueued_ms": 5, "coalesced": 0,
            "group": "g-1", "to_orchestrator": false, "session_id": null,
        }],
    });
    let (back, skipped) = queue::parse_snapshot(&legacy.to_string());
    assert_eq!((back.len(), skipped), (1, 0), "an older build's entry must still parse: {back:?}");
    assert_eq!(back[0].delivery.payload.text(), Some("queued by an older build"));
    assert_eq!(
        back[0].delivery.delivery_kind,
        Delivery::MidSession,
        "a record with no kind on it says nothing, and nothing means take no kickoff action"
    );

    // And the round trip is symmetric: what this build writes, this build reads
    // back as the same kind — the property the legacy default is the fallback
    // FOR, not a substitute for it.
    let current = json!({
        "version": queue::SNAPSHOT_VERSION,
        "written_ms": 1,
        "entries": [{
            "pty_id": 9, "id": 2, "agent_id": "w-1", "from": "orch-1",
            "payload": { "kind": "text", "text": "queued by this build" },
            "reason": "group-paused", "enqueued_ms": 5, "coalesced": 0,
            "group": "g-1", "to_orchestrator": false, "session_id": null,
            "delivery_kind": "fresh-kickoff",
        }],
    });
    let (back, skipped) = queue::parse_snapshot(&current.to_string());
    assert_eq!((back.len(), skipped), (1, 0));
    assert_eq!(back[0].delivery.delivery_kind, Delivery::FreshKickoff);
}

#[test]
fn queue_pressure_warns_before_the_cap_and_releases_on_evidence() {
    // "The delivery queue filled completely" was, before this, a fact loomux
    // only ever learned at the instant it was already throwing a payload away.
    // There was no state between "fine" and "work has just been lost", so
    // nothing could warn while warning was still useful.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 5631u32;

    // Fill to one below the near-full threshold: still ordinary.
    for i in 0..(queue::QUEUE_NEAR_FULL_AT - 1) {
        reg.enqueue_text(&g.id, &w.id, "orrerix", &format!("d-{i}"), pty, queue::EnqueueReason::BehindQueue)
            .unwrap();
    }
    assert!(
        !reg.audit_log(&g.id).iter().any(|e| e.action == "delivery-queue-pressure"),
        "a queue with headroom must stay quiet, or the warning becomes noise nobody reads"
    );
    assert!(reg.stranded_note(&w.id).is_none(), "and unbadged");

    // The admission that crosses the threshold is the last moment a warning
    // can still be a warning.
    reg.enqueue_text(&g.id, &w.id, "orrerix", "crosses", pty, queue::EnqueueReason::BehindQueue).unwrap();
    let pressure: Vec<_> = reg
        .audit_log(&g.id)
        .into_iter()
        .filter(|e| e.action == "delivery-queue-pressure")
        .collect();
    assert_eq!(pressure.len(), 1, "exactly one line on the transition — not one per arrival");
    assert_eq!(pressure[0].detail["state"], "approaching");
    assert_eq!(
        pressure[0].detail["depth"].as_u64(),
        Some(queue::QUEUE_NEAR_FULL_AT as u64)
    );
    assert_eq!(
        reg.stranded_note(&w.id).and_then(|n| n.blocker),
        Some(StrandedBlocker::QueueNearFull),
        "badged through a channel `notify_queue`'s orchestrator suppression cannot swallow"
    );

    // Sitting at pressure is not a new event every time something arrives.
    reg.enqueue_text(&g.id, &w.id, "orrerix", "another", pty, queue::EnqueueReason::BehindQueue).unwrap();
    assert_eq!(
        reg.audit_log(&g.id).iter().filter(|e| e.action == "delivery-queue-pressure").count(),
        1,
        "edge-triggered: a pane parked at 7/8 must not narrate every arrival"
    );

    // Release is on EVIDENCE — a depth that actually came back down — never on
    // elapsed time (.loomux/lessons.md). Drain back under the threshold.
    let entries = reg.queue_snapshot(pty);
    for e in entries.iter().take(2) {
        reg.pop_front_dequeued(&g.id, pty, e.id, e.enqueued_ms);
    }
    assert_eq!(
        reg.stranded_note(&w.id).and_then(|n| n.blocker),
        None,
        "a queue that has genuinely drained releases its pressure badge"
    );
    assert!(
        reg.audit_log(&g.id)
            .iter()
            .any(|e| e.action == "delivery-queue-pressure" && e.detail["state"] == "normal"),
        "and the release is in the record, not just the absence of a badge"
    );
}

#[test]
fn a_queue_full_drop_names_what_it_dropped_and_badges_the_pane() {
    // The work-loss half. At the cap the NEWEST arrival is rejected, and
    // before #563 its audit line recorded only `{to, reason, depth}`: enough
    // to know something was lost, never enough to know what. No id is minted
    // for a rejected entry, so there is nothing else in the log to join
    // against — and `audit.jsonl` rotates, so that line is the only record
    // that will ever exist. A sender can re-send a delivery it can identify.
    //
    // The other half: the rejection was announced only through `notify_queue`
    // (suppressed on an orchestrator target) and a synchronous `Err` to the
    // CALLING agent. On the pane #563 was reported on, that is nothing at all.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 5632u32;
    for i in 0..queue::QUEUE_MAX_PER_PANE {
        reg.enqueue_text(&g.id, &w.id, "orrerix", &format!("d-{i}"), pty, queue::EnqueueReason::BehindQueue)
            .unwrap();
    }

    let lost = "review round 3 findings: the gate re-arms on every retry";
    let err = reg
        .enqueue_text(&g.id, &w.id, "orchestrator", lost, pty, queue::EnqueueReason::Arrival)
        .expect_err("at cap, the newest arrival is rejected");
    assert!(err.contains(w.id.as_str()), "the synchronous error still names the target: {err}");

    let dropped = reg
        .audit_log(&g.id)
        .into_iter()
        .filter(|e| e.action == "delivery-dropped")
        .next_back()
        .expect("a rejected delivery must be audited");
    assert_eq!(
        dropped.detail["preview"], lost,
        "the drop must name WHAT was lost — an anonymous drop cannot be re-sent"
    );
    assert_eq!(dropped.detail["from"], "orchestrator", "and who sent it");
    assert_eq!(dropped.detail["bytes"].as_u64(), Some(lost.len() as u64), "and how much was lost");

    assert_eq!(
        reg.stranded_note(&w.id).and_then(|n| n.blocker),
        Some(StrandedBlocker::QueueAtCapacity),
        "and the pane is badged — on an orchestrator pane the badge is the ONLY channel that \
         survives, and before #563 the front door raised none. `QueueAtCapacity`, not \
         `QueueFull`: this caller read a DEPTH, not a refused re-send (rev-10 finding 1)"
    );
}

#[test]
fn a_dropped_preview_is_bounded_single_line_and_marks_its_own_truncation() {
    // A preview that looks complete but isn't is the same unbacked claim
    // .loomux/lessons.md catalogues — a reader would conclude they had seen
    // the whole payload.
    assert_eq!(
        queue::dropped_payload_preview("one\ntwo   three"),
        "one two three",
        "collapsed to one line so it stays readable in a log viewer"
    );
    let long = "x".repeat(queue::DROPPED_PREVIEW_MAX * 3);
    let preview = queue::dropped_payload_preview(&long);
    assert!(preview.ends_with('…'), "truncation is marked, never silent: {preview}");
    assert_eq!(preview.chars().count(), queue::DROPPED_PREVIEW_MAX + 1);
    // Chars, not bytes: slicing UTF-8 at an arbitrary byte offset panics, and
    // this runs on the delivery path where a panic is a silently dead pane.
    let multibyte = "é".repeat(queue::DROPPED_PREVIEW_MAX * 2);
    assert!(queue::dropped_payload_preview(&multibyte).ends_with('…'));
}

#[test]
fn a_dropped_preview_is_idempotent_so_re_collapsing_a_stored_one_is_free() {
    // #632 applies this function a SECOND time, at render time, to a preview
    // that was already bounded when it was audited: `pause_suppression_notice`
    // reads previews back out of a durable `audit.jsonl` that an EARLIER
    // loomux build may have written, and a preview carrying a newline would
    // split an item into two rows with only the first marker-led. Re-collapsing
    // is the cheap structural fix — but only if it is a no-op for text this
    // build wrote, or the notice would silently disagree with the audit line it
    // is reporting, and #579/#630's refusal matcher recomputes this exact
    // function and compares it to the stored `preview` for equality.
    //
    // Both branches have to be checked. The short branch is the easy one; the
    // TRUNCATED branch is the one that could plausibly differ, since its output
    // is `MAX` chars plus a `…` that a second pass has to not re-truncate or
    // double.
    for original in [
        "report: done, PR #123 is green",
        "one\ntwo   three",
        "",
        "   leading and trailing   ",
    ] {
        let once = queue::dropped_payload_preview(original);
        assert_eq!(
            queue::dropped_payload_preview(&once),
            once,
            "re-collapsing a stored preview must be a no-op: {original:?}"
        );
    }
    // The truncated branch, including the case where the cut lands on a space
    // (so the second pass sees `…` preceded by whitespace and must not shift).
    for filler in ["x", "word ", "é", "a b "] {
        let long = filler.repeat(queue::DROPPED_PREVIEW_MAX * 2);
        let once = queue::dropped_payload_preview(&long);
        assert!(once.ends_with('…'), "precondition — this case truncates: {once}");
        assert_eq!(
            queue::dropped_payload_preview(&once),
            once,
            "a truncated preview must survive a second pass unchanged, or #632's render-time \
             re-collapse would rewrite what the audit line recorded: {once:?}"
        );
    }
}

#[test]
fn capacity_state_leaves_headroom_to_warn_in() {
    // A threshold at the cap could never warn in advance, and one too close to
    // it would be crossed and exhausted inside a single drain poll.
    assert!(queue::QUEUE_NEAR_FULL_AT < queue::QUEUE_MAX_PER_PANE);
    assert_eq!(queue::capacity_state(0), queue::CapacityState::Normal);
    assert_eq!(queue::capacity_state(queue::QUEUE_NEAR_FULL_AT - 1), queue::CapacityState::Normal);
    assert_eq!(queue::capacity_state(queue::QUEUE_NEAR_FULL_AT), queue::CapacityState::Approaching);
    assert_eq!(queue::capacity_state(queue::QUEUE_MAX_PER_PANE - 1), queue::CapacityState::Approaching);
    assert_eq!(queue::capacity_state(queue::QUEUE_MAX_PER_PANE), queue::CapacityState::Full);
    assert_eq!(
        queue::capacity_state(queue::QUEUE_MAX_PER_PANE + 5),
        queue::CapacityState::Full,
        "a depth past the cap (recovery re-admission racing an arrival) is still Full, not a panic"
    );
    assert!(
        queue::QUEUE_MAX_PER_PANE - queue::QUEUE_NEAR_FULL_AT >= 2,
        "at least two slots of headroom, or the warning arrives with the loss rather than before it"
    );
}

/// #814: a queued entry, built by hand because these tests are about the
/// READING taken off a queue and what is in it is incidental — the shape
/// `queuestate.rs`'s own tests use, for the same reason.
fn queued_at(id: u64, enqueued_ms: u64) -> queue::QueuedDelivery {
    queue::QueuedDelivery {
        id,
        agent_id: "w-1".to_string(),
        from: "orch-1".to_string(),
        payload: queue::QueuedPayload::Text("hi".to_string()),
        reason: queue::EnqueueReason::Arrival,
        enqueued_ms,
        coalesced: 0,
        group: Some(parse_gid("g1")),
        to_orchestrator: false,
        session_id: None,
        delivery_kind: Delivery::MidSession,
    }
}

#[test]
fn the_queue_badge_measures_the_oldest_entry_not_the_queue_front() {
    // #814 inherits #560's defect exactly, and would have re-introduced it by
    // reading `front().enqueued_ms` — the obvious spelling. A `StrandedSubmit`
    // marker is pushed to the FRONT with a fresh stamp, so on the pane whose
    // prompt has been sitting unsubmitted the longest, the front is the
    // YOUNGEST thing in the queue: a badge keyed on it would reset its own age
    // display at the exact moment the pane got stuck, and read "0s" on a queue
    // that had been waiting an hour.
    let mut q: VecDeque<queue::QueuedDelivery> = VecDeque::new();
    q.push_back(queued_at(1, 1_000_000)); // waiting since long ago
    q.push_front(queued_at(2, 4_000_000)); // the marker, stamped just now
    assert_eq!(
        queue::oldest_enqueued_ms(&q),
        Some(1_000_000),
        "the reading must take the MINIMUM stamp, never the front entry's"
    );

    let item = queue::queue_depth_item(7, "w-1", q.len(), 1_000_000, None, 4_000_000)
        .expect("a non-empty queue always has a reading");
    assert_eq!(item.depth, 2);
    assert_eq!(item.cap, queue::QUEUE_MAX_PER_PANE, "the cap is carried, never re-spelled frontend-side");
    assert_eq!(item.waiting_ms, 3_000_000, "the age is measured from the oldest entry (50 min)");
    assert!(item.stalled, "and 50 minutes of no delivery is exactly what 'stalled' means");
    assert_eq!(queue::oldest_enqueued_ms(&VecDeque::new()), None, "an empty queue has no oldest");
    assert!(
        queue::queue_depth_item(7, "w-1", 0, 0, None, 4_000_000).is_none(),
        "and no badge at all — a pane with nothing queued must be absent from the pushed set"
    );
}

#[test]
fn the_queue_badge_never_reports_a_wait_from_a_clock_that_stepped_backward() {
    // `now_ms` and `enqueued_ms` are the same wall clock, which an NTP
    // correction can step BACKWARD mid-session. An unguarded subtraction wraps
    // to ~584 million years and the badge announces a permanently stalled queue
    // on a pane that is perfectly healthy — the "trains a human to ignore the
    // real one" harm, delivered by arithmetic.
    let item = queue::queue_depth_item(7, "w-1", 1, 5_000_000, None, 4_000_000).unwrap();
    assert_eq!(item.waiting_ms, 0, "a stamp in the future reads as no wait yet");
    assert!(!item.stalled, "and must never be reported as stalled");
}

#[test]
fn the_stall_threshold_sits_between_a_drain_poll_and_the_thirty_minute_notice() {
    // The two neighbours that size it, asserted against the constants
    // themselves so a future retune of either moves this pin instead of
    // breaking it. Too low and ordinary traffic — a burst of worker reports
    // clearing over a few 2 s polls — reads as stalled; too high and the badge
    // is no earlier than the agent-facing notice it exists to pre-empt, which
    // is the whole of #814's complaint.
    assert!(
        queue::QUEUE_STALLED_AFTER > queue::QUEUE_DRAIN_POLL * 4,
        "a handful of drain polls must not be enough to call a queue stalled"
    );
    assert!(
        queue::QUEUE_STALLED_AFTER < queue::QUEUE_STILL_QUEUED_NOTICE_AFTER,
        "a human at the window must learn this before the 30-minute agent notice does"
    );
    let stall = queue::QUEUE_STALLED_AFTER.as_millis() as u64;
    let just_under = queue::queue_depth_item(7, "w-1", 1, 0, None, stall - 1).unwrap();
    assert!(!just_under.stalled, "one millisecond short of the threshold is still merely busy");
    let at = queue::queue_depth_item(7, "w-1", 1, 0, None, stall).unwrap();
    assert!(at.stalled, "and the threshold itself trips it");
}

#[test]
fn the_badge_age_is_coarsened_to_what_it_can_render_and_never_rounds_up() {
    // The rate bound (INV-3's row for `orch-queue-depth`): the reading is
    // re-pushed on the attention tick and skipped when unchanged, so a raw
    // millisecond age — never twice the same — would defeat the skip entirely
    // and emit on every tick for as long as anything is queued. Coarsening to
    // the badge's own resolution is what makes the skip real.
    assert_eq!(queue::coarsen_waiting_ms(0), 0);
    assert_eq!(queue::coarsen_waiting_ms(999), 0, "sub-second is 0s, not a spurious 1s");
    assert_eq!(queue::coarsen_waiting_ms(12_499), 12_000, "1 s resolution under a minute");
    assert_eq!(queue::coarsen_waiting_ms(59_999), 59_000, "and never rounds up across the minute line");
    assert_eq!(queue::coarsen_waiting_ms(60_000), 60_000);
    assert_eq!(queue::coarsen_waiting_ms(119_999), 60_000, "1 min resolution above a minute");
    assert_eq!(queue::coarsen_waiting_ms(3_659_999), 3_600_000);
    for raw in [0u64, 1, 999, 1_000, 59_999, 60_000, 61_500, 600_000, 86_400_000] {
        assert!(
            queue::coarsen_waiting_ms(raw) <= raw,
            "a coarsened age may only ever UNDERSTATE the wait: {raw}"
        );
    }
    // The bound itself, stated as the property that matters: a pane stuck for an
    // hour must not produce a distinct reading on every 3 s tick.
    let a = queue::coarsen_waiting_ms(3_600_000);
    let b = queue::coarsen_waiting_ms(3_603_000);
    assert_eq!(a, b, "two ticks 3 s apart, an hour in, must coarsen to the SAME value or the skip never fires");
}

#[test]
fn queue_depth_snapshot_reports_every_pane_that_has_a_queue_and_no_others() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let a = reg.spawn_agent(&g.id, Role::Worker, "a", "t", false, None).unwrap();
    let b = reg.spawn_agent(&g.id, Role::Worker, "b", "t", false, None).unwrap();
    let (pty_a, pty_b, pty_idle) = (310u32, 305u32, 311u32);

    assert!(
        reg.queue_depth_snapshot(now_ms()).is_empty(),
        "a registry with nothing queued badges nothing — the ordinary state, and the one that has \
         to cost no event at all"
    );

    reg.enqueue_text(&g.id, &a.id, "orrerix", "one", pty_a, queue::EnqueueReason::Arrival).unwrap();
    reg.enqueue_text(&g.id, &a.id, "orrerix", "two", pty_a, queue::EnqueueReason::BehindQueue).unwrap();
    reg.enqueue_text(&g.id, &b.id, "orrerix", "solo", pty_b, queue::EnqueueReason::Arrival).unwrap();

    let items = reg.queue_depth_snapshot(now_ms());
    assert_eq!(
        items.iter().map(|i| i.pty_id).collect::<Vec<_>>(),
        vec![pty_b, pty_a],
        "sorted by pty, so an unchanged reading compares equal to the last one pushed instead of \
         depending on HashMap iteration order"
    );
    assert!(
        !items.iter().any(|i| i.pty_id == pty_idle),
        "a pane with no queue must be ABSENT, not present with depth 0 — absence is how the \
         frontend clears a badge"
    );
    let deep = items.iter().find(|i| i.pty_id == pty_a).unwrap();
    assert_eq!(deep.depth, 2);
    assert_eq!(deep.agent_id, a.id, "the reading names whose pane it is, for the tooltip");
    assert_eq!(deep.cap, queue::QUEUE_MAX_PER_PANE);
    assert!(!deep.stalled, "a queue that has existed for milliseconds is not stalled");

    reg.drop_queue(&g.id, pty_a, queue::DropReason::AgentDied);
    let after = reg.queue_depth_snapshot(now_ms());
    assert_eq!(
        after.iter().map(|i| i.pty_id).collect::<Vec<_>>(),
        vec![pty_b],
        "a pane whose queue is gone leaves the set entirely"
    );
}

#[test]
fn a_pane_held_for_twenty_minutes_reads_stalled_even_when_every_queued_entry_is_young() {
    // The stranded case, end to end through real code: the entries left behind a
    // pasted-but-unsubmitted delivery can all be seconds old while the PANE has
    // been stuck for twenty minutes. Keying the badge on entry stamps alone
    // would show "1s" there — the exact pane #814's incident was about — which
    // is why the reading takes `undelivered_since`, the same clock the
    // 30-minute still-queued notice is measured from.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 312u32;
    let now = now_ms();
    let held_since = now - 20 * 60 * 1_000;

    reg.note_hold(&g.id, &w.id, pty, HoldObservation::HeldPoll, held_since);
    reg.enqueue_text(&g.id, &w.id, "orrerix", "fresh", pty, queue::EnqueueReason::Question).unwrap();

    let item = reg
        .queue_depth_snapshot(now)
        .into_iter()
        .find(|i| i.pty_id == pty)
        .expect("a queued delivery must produce a reading");
    assert!(
        item.waiting_ms >= 19 * 60 * 1_000,
        "the age must come from the pane's open hold episode, not from the young entry: {}",
        item.waiting_ms
    );
    assert!(item.stalled, "twenty minutes of nothing delivered is the state the badge exists to show");
}

#[test]
fn queue_depth_push_emits_only_when_the_reading_the_human_would_see_changed() {
    // INV-3's declared bound for `orch-queue-depth`, pinned rather than asserted
    // in prose: an emit is a JS compile on the webview thread, and this stream
    // rides a 3 s tick, so "skip an unchanged set" is the whole of what keeps it
    // cheap. Nothing else in the app can see this decision — `run_attention`
    // needs an AppHandle no test has — which is exactly why it is a separate,
    // headless function.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 313u32;

    assert!(reg.queue_depth_push(now_ms()).is_none(), "an idle app must emit nothing at all");
    assert!(
        reg.queue_depth_push(now_ms() + 3_000).is_none(),
        "and must keep emitting nothing, tick after tick"
    );

    reg.enqueue_text(&g.id, &w.id, "orrerix", "one", pty, queue::EnqueueReason::Arrival).unwrap();
    // Every `now` below is measured from the entry's OWN stamp rather than from
    // a wall-clock reading taken before the enqueue: the admission does disk I/O
    // (`queue.json`), so on a loaded runner the two can be tens of milliseconds
    // apart — enough to straddle a coarsening boundary and make an assertion
    // about "the same second" depend on how busy CI was.
    let queued_at = reg.queue_snapshot(pty)[0].enqueued_ms;
    let first =
        reg.queue_depth_push(queued_at).expect("a new queue is a change the webview has to be told");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].depth, 1);
    assert!(
        reg.queue_depth_push(queued_at).is_none(),
        "the same tick's identical reading must not be pushed twice"
    );
    assert!(
        reg.queue_depth_push(queued_at + 500).is_none(),
        "nor a reading half a second later, which coarsens to the same second"
    );

    let ticked = reg.queue_depth_push(queued_at + 1_100).expect("a second of age IS a visible change");
    assert_eq!(ticked[0].waiting_ms, 1_000, "…and it is the coarsened age that is pushed");

    reg.enqueue_text(&g.id, &w.id, "orrerix", "two", pty, queue::EnqueueReason::BehindQueue).unwrap();
    let deeper =
        reg.queue_depth_push(queued_at + 1_100).expect("a depth change must reach the webview immediately");
    assert_eq!(deeper[0].depth, 2);

    reg.drop_queue(&g.id, pty, queue::DropReason::AgentDied);
    let drained = reg.queue_depth_push(queued_at + 1_100).expect("a drained queue is a change too");
    assert!(
        drained.is_empty(),
        "and it is pushed as an EMPTY set — the frontend clears a pane's badge by its absence, so \
         skipping this push would leave a dead badge on screen forever"
    );
    assert!(reg.queue_depth_push(queued_at + 1_100).is_none(), "then quiet again");
    assert!(
        reg.queue_depth_push(queued_at + 10 * 60 * 1_000).is_none(),
        "and an EMPTY set is never re-pushed on the heal window below — it paints no badge, so a \
         webview that missed it has nothing to be wrong about, and re-pushing would put an idle \
         app back on a cadence"
    );
}

#[test]
fn the_queue_badge_skip_releases_itself_rather_than_waiting_for_the_reading_to_change() {
    // The independent release (performance.md §2 P4), and the defect it fixes is
    // specific: the skip's signal is a MEMORY of an emit, not an acknowledgement
    // of one. A webview that reloaded — or an emit that never landed — wears no
    // badge, and on a queue stalled for an hour the coarsened reading is
    // deliberately stable, so nothing would ever change to correct it. The pane
    // the badge exists for would be the one pane with no badge.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 314u32;

    reg.enqueue_text(&g.id, &w.id, "orrerix", "one", pty, queue::EnqueueReason::Arrival).unwrap();
    let queued_at = reg.queue_snapshot(pty)[0].enqueued_ms;
    // An hour in, where the coarsening has made two ticks 3 s apart identical —
    // exactly the state an unbounded skip goes silent in.
    let hour = queued_at + 3_600_000;
    let first = reg.queue_depth_push(hour).expect("the reading itself changed, so this pushes");
    assert!(first[0].stalled);
    assert!(reg.queue_depth_push(hour + 3_000).is_none(), "3 s later nothing visible has changed");
    assert!(reg.queue_depth_push(hour + 6_000).is_none(), "…nor 6 s later");

    let healed = reg
        .queue_depth_push(hour + 30_000)
        .expect("but the suppression must release on its own window, not on the reading changing");
    assert_eq!(
        healed, first,
        "and it re-pushes the SAME reading — this is a re-assertion for a webview that may have \
         missed it, not a new fact"
    );
    assert!(reg.queue_depth_push(hour + 32_000).is_none(), "then quiet again until the next window");
}

#[test]
fn the_near_full_badge_does_not_claim_a_delivery_was_already_lost() {
    // A claim is a deliverable, even in a tooltip (.loomux/lessons.md).
    // `QueueFull`'s wording asserts loomux COULD NOT queue something, which is
    // false while the queue is still accepting — the same unbacked-claim class
    // that made `QuestionStale` a separate variant from `Question`.
    let near = stranded_detail("w-1", Some(StrandedBlocker::QueueNearFull));
    let full = stranded_detail("w-1", Some(StrandedBlocker::QueueFull));
    assert_ne!(near, full, "the two states must not read identically");
    assert!(
        !near.contains("could not"),
        "nothing has been lost yet — the badge must not say otherwise: {near}"
    );
    assert!(near.contains("nearly full"), "it names the real state: {near}");
    assert!(
        near.contains("dropped"),
        "and what happens if the pane is left alone, which is the whole point of warning early: {near}"
    );
}

#[test]
fn the_capacity_badges_state_a_hold_as_a_condition_never_as_a_fact() {
    // rev-10 finding 1, and it is the same false-claim class this whole issue
    // exists to eliminate — reached from the other side.
    //
    // `note_queue_capacity` decides on DEPTH ALONE. It never reads
    // `write_admission`, `held_escalation`, or any hold state; the raise sits
    // in `enqueue_text`'s `Admit` arm and runs on every admission. So a pane
    // whose drainer is perfectly healthy but whose senders outrun it — a fleet
    // of workers reporting into one orchestrator pane — reaches these
    // thresholds with NO hold at all. A badge that tells that human to "press
    // Enter or answer what's on screen" sends them hunting for a dialog that
    // does not exist, and a badge that wastes someone's time once is a badge
    // they discount next time. That is the "trains a human to ignore the real
    // one" harm the drainer's ChipGuard exists to prevent.
    for blocker in [StrandedBlocker::QueueNearFull, StrandedBlocker::QueueAtCapacity] {
        let detail = stranded_detail("w-1", Some(blocker));
        assert!(
            detail.contains("If it is held"),
            "{blocker:?} must offer the hold as a condition to check, not assert it: {detail}"
        );
        // The unconditional forms the first cut shipped. Each would be a claim
        // about state this caller has not read.
        for forbidden in ["is held and", "the pane is held —", "press Enter in the pane"] {
            assert!(
                !detail.contains(forbidden),
                "{blocker:?} asserts a hold it never established ({forbidden:?}): {detail}"
            );
        }
    }

    // ...and the depth-derived at-capacity badge is NOT `QueueFull`, whose
    // wording is about a refused self-heal re-send and stranded text in the
    // box — both true where `actuate_stranded` raises it, neither established
    // by a depth reading.
    let at_capacity = stranded_detail("w-1", Some(StrandedBlocker::QueueAtCapacity));
    let refused_resend = stranded_detail("w-1", Some(StrandedBlocker::QueueFull));
    assert_ne!(at_capacity, refused_resend, "two different facts must not share one sentence");
    assert!(
        !at_capacity.contains("re-send"),
        "no re-send was attempted on the depth path: {at_capacity}"
    );

    // The notices carry the same discipline — they are the other half of the
    // same report and would otherwise contradict the badge beside them.
    let pressure = queue::pressure_notice("w-1", 6, 8);
    assert!(pressure.contains("If the pane is held"), "conditional, not asserted: {pressure}");
    assert!(pressure.contains("6/8"), "and it names the numbers it actually read: {pressure}");
    let at_cap = queue::at_capacity_notice("w-1", 8);
    assert!(
        !at_cap.contains("until the pane is released"),
        "a full queue does not imply a held pane: {at_cap}"
    );
    assert!(at_cap.contains("until it drains"), "it says what actually ends the state: {at_cap}");
}

#[test]
fn a_dead_agents_stranded_badge_is_pruned() {
    // The map is latched (nothing about a wedged pane changes on its own), so
    // the one thing that must prune it is the agent going away — otherwise a
    // dead pane's badge outlives it in the registry forever.
    let (reg, _d, g, wid) = attention_setup();
    reg.mark_stranded(&g, &wid, Some(StrandedBlocker::Exhausted));
    assert!(reg.stranded_note(&wid).is_some());

    reg.mark_dead(&wid, Some(1));
    reg.attention_tick(1_000, &HashMap::new(), &no_tails(), &HashMap::new());

    assert!(reg.stranded_note(&wid).is_none(), "a dead agent's badge must not linger in the registry");
}
