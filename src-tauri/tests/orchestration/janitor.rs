//! The stuck-prompt chip: dismiss, the badge janitor, QueueFull retries, the polled usage view and per-block CLIs.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ---- #825 M1: the explicit human dismiss ----

// ---- #825 M2: the badge janitor — the honesty check, hoisted ----
//
// The gap this closes, precisely. `run_late_confirmation_monitor`'s
// `KeepWaiting` arm has kept a raised chip honest every 5s since #496 PR-C, so
// the latch was never really "no release logic exists" — it was that the
// release logic DIES WITH THE MONITOR at `LATE_MONITOR_MAX_LIFETIME` (4h), and
// on an idle pane nothing ever looks again. So the fix is a hoist: one matrix
// (`stranded_badge_release`), one writer (`apply_stranded_verdict`), and two
// observers that ask it the same question — the monitor while it lives, and
// `stranded_janitor_pass` for as long as the chip is up.
//
// WHAT A CLEAR IS ALLOWED TO REST ON is the whole of this section, and it is
// #819's bar unchanged: a positive `BoxReading::NotHolding` on the text the
// ledger still records, AND a human keystroke since our submit. Neither half
// alone:
//
//   - `NotHolding` alone is `StrandedRetireReason::TextGone`, which #819
//     deliberately declined to clear on — our text left the box with nobody at
//     the keyboard is exactly `StrandedBlocker::NotHolding`'s own sentence.
//   - The keystroke alone is #518's phantom, which is why the stamp only ever
//     NAMES a release a box reading has already licensed.
//
// The asymmetry between the two observers is deliberate and load-bearing.
// `saw_text_in_box` is a fact about the OBSERVER: the monitor watches one
// delivery continuously and can witness a present→absent transition; the
// janitor starts on panes whose monitor is already gone and never can, so it
// clears on the stricter bar instead.

/// The three classes #825 leaves with no release, and their audit tokens.
const JANITOR_CLASSES: [(StrandedBlocker, &str); 3] = [
    (StrandedBlocker::NotHolding, "not-holding"),
    (StrandedBlocker::Unverifiable, "box-unverifiable"),
    (StrandedBlocker::Exhausted, "heal-budget-spent"),
];

/// Every class a pane reading must NOT release: the queue and hold classes,
/// `PauseSuppressed` (a loss that already happened, so no reading of the pane
/// could ever make it untrue), and the in-flight-heal wording.
const NOT_THE_JANITORS_BUSINESS: [Option<StrandedBlocker>; 8] = [
    Some(StrandedBlocker::QueueFull),
    Some(StrandedBlocker::PauseSuppressed),
    Some(StrandedBlocker::HumanInput),
    Some(StrandedBlocker::Question),
    Some(StrandedBlocker::QuestionStale),
    Some(StrandedBlocker::QueueNearFull),
    Some(StrandedBlocker::QueueAtCapacity),
    None,
];

#[test]
fn the_janitor_clears_a_stuck_chip_only_on_819s_human_resolved_bar() {
    // The cell the whole slice exists for, and the one that has to survive the
    // monitor: text verifiably gone, a person on record at the keyboard since
    // our submit. Nothing about this depends on a monitor being alive — that
    // is the point.
    for (blocker, token) in JANITOR_CLASSES {
        assert_eq!(
            stranded_badge_release(Some(blocker), Some(BoxReading::NotHolding), true, false),
            BadgeRelease::Clear(StrandedRetireReason::HumanResolved.as_str()),
            "{token}: a gone text plus a human keystroke is the release #819 already licenses \
             on the marker path — the badge-only pane is the same pane"
        );
    }
    // The reason string is TAKEN from #819's enum, never spelled again. Two
    // vocabularies for one fact is how the drainer's retirement and this clear
    // would come to disagree in a log a human is reading to find out what
    // happened to their prompt.
    assert_eq!(StrandedRetireReason::HumanResolved.as_str(), "human-resolved");
}

#[test]
fn a_gone_text_with_nobody_at_the_keyboard_re_words_and_never_clears() {
    // The must-not-clear edge, and #819's declined cell restated where it now
    // has a second caller. `NotHolding` alone is `TextGone`: our text left the
    // box and no person is on record, which is precisely what
    // `StrandedBlocker::NotHolding` already says out loud. Clearing on it would
    // answer a question loomux cannot answer — and it would turn #828's
    // remaining false `NotHolding` (a hard mid-word wrap) into a SILENT clear
    // instead of a wording change.
    assert_eq!(
        stranded_badge_release(
            Some(StrandedBlocker::Unverifiable),
            Some(BoxReading::NotHolding),
            false,
            false,
        ),
        BadgeRelease::Reword(StrandedBlocker::NotHolding),
        "\"we could not read the box\" is a stale sentence about a box we have now read"
    );
    assert_eq!(
        stranded_badge_release(
            Some(StrandedBlocker::Exhausted),
            Some(BoxReading::NotHolding),
            false,
            false,
        ),
        BadgeRelease::Reword(StrandedBlocker::NotHolding),
        "\"a heal fired and the text still read Holds\" is likewise no longer what we know"
    );
    assert_eq!(
        stranded_badge_release(
            Some(StrandedBlocker::NotHolding),
            Some(BoxReading::NotHolding),
            false,
            false,
        ),
        BadgeRelease::Keep,
        "already the truest thing available — a re-word to itself would be audit noise"
    );
    // Said once more as the property, so a future edit that "simplifies" the
    // no-keystroke arm into a clear cannot pass by fixing three assertions.
    for (blocker, token) in JANITOR_CLASSES {
        assert!(
            !matches!(
                stranded_badge_release(Some(blocker), Some(BoxReading::NotHolding), false, false),
                BadgeRelease::Clear(_)
            ),
            "{token}: no chip comes down on a text-gone reading with nobody at the keyboard"
        );
    }
}

#[test]
fn a_reading_the_janitor_could_not_take_changes_nothing_at_all() {
    // The second must-not-clear edge, and the one where being wrong is worst.
    // `Holds` says our prompt is demonstrably still sitting in that box;
    // `Unverifiable` says we looked and could not tell; `None` says the ledger
    // has no text to look for. Three different facts, one conservative branch —
    // nothing is ever released on an absence of evidence, which is the single
    // direction that could hide an unsubmitted prompt behind a chip that went
    // away.
    for (blocker, token) in JANITOR_CLASSES {
        for reading in [Some(BoxReading::Holds), Some(BoxReading::Unverifiable), None] {
            for stamped in [true, false] {
                assert_eq!(
                    stranded_badge_release(Some(blocker), reading, stamped, false),
                    BadgeRelease::Keep,
                    "{token}: reading {reading:?} (stamped={stamped}) is not evidence of anything"
                );
            }
        }
    }
}

#[test]
fn the_classes_no_pane_reading_can_answer_are_left_alone_by_the_janitor() {
    // Each of these is somebody else's release, and saying so is the reason
    // this is a per-class matrix rather than one rule for every chip:
    // `PauseSuppressed` describes a loss that has already happened and cannot
    // become untrue, so no reading of the pane may release it (M1's explicit
    // dismiss is its release); `QueueFull` wants a RETRY when room opens, not a
    // clear (M3); the hold and depth classes already have releases keyed to the
    // condition they name.
    for blocker in NOT_THE_JANITORS_BUSINESS {
        for stamped in [true, false] {
            assert_eq!(
                stranded_badge_release(blocker, Some(BoxReading::NotHolding), stamped, false),
                BadgeRelease::Keep,
                "{blocker:?} (stamped={stamped}) is not released by a box reading"
            );
        }
    }
}

#[test]
fn only_the_monitor_can_clear_on_a_transition_and_it_outranks_the_keystroke() {
    // `saw_text_in_box` is a fact about the OBSERVER, not the pane, and this
    // pins both halves of that. The monitor watched our text sit in the box and
    // now sees it gone: a genuine present→absent transition, the strongest
    // reading available, and #496 PR-C's own clear — it holds for EVERY class
    // because a transition un-wedges the pane whatever the chip happened to say.
    for blocker in JANITOR_CLASSES
        .iter()
        .map(|(b, _)| Some(*b))
        .chain(NOT_THE_JANITORS_BUSINESS)
    {
        for stamped in [true, false] {
            assert_eq!(
                stranded_badge_release(blocker, Some(BoxReading::NotHolding), stamped, true),
                BadgeRelease::Clear("text-left-the-box"),
                "{blocker:?} (stamped={stamped}): the transition clear is unchanged by the hoist \
                 and is not narrowed to the three classes"
            );
        }
    }
    // And it OUTRANKS the keystroke-named clear: the transition is about where
    // the text went, which is a stronger claim than who was at the keyboard.
    assert_eq!(
        stranded_badge_release(
            Some(StrandedBlocker::NotHolding),
            Some(BoxReading::NotHolding),
            true,
            true,
        ),
        BadgeRelease::Clear("text-left-the-box"),
    );
    // Even a transition needs the reading: nothing clears on `Holds`.
    assert_eq!(
        stranded_badge_release(Some(StrandedBlocker::NotHolding), Some(BoxReading::Holds), true, true),
        BadgeRelease::Keep,
    );
}

// ---------- #825 M3: `QueueFull`'s release is a RETRY, not a reading ----------
//
// The last of #825's five unreleased classes, and the only one whose badge is
// not a claim about where our text is. `QueueFull` says loomux could not even
// QUEUE the re-send it had already decided to make — so the honest answer is to
// queue it once there is room, not to infer anything from the pane. Nothing here
// clears a chip: a successful re-admission RE-WORDS it to the in-flight heal
// wording and hands the pane back to the confirm/retire machinery that owns
// every other marker.
//
// It also closes a REPAIR gap, not only a badge gap. Before this, the Enter
// `actuate_stranded` decided to press and could not queue was never pressed at
// all, however much room opened afterwards, on any pane whose late monitor had
// exited.
//
// WHY THIS IS NOT A HOOK ON THE #658 DRAIN EDGE is pinned below rather than
// argued in prose, because it is the deviation from plan-312's letter: every
// production caller that can produce the `Full` → not-`Full` transition runs on
// the drainer thread, which holds its `queue_draining` registration until
// `commit_exit` — so an admission there is refused by construction, every time.

/// Dequeue the way the drainer does — the ONLY thing that produces the `Full` →
/// not-`Full` transition on a live pane — until the depth is at most `target`.
///
/// More than one pop can be needed to come off the cap, and the reason is
/// itself #658: the first drain edge is where the refusal roster is announced,
/// and on a headless registry that announcement is admitted to this very queue
/// and never drained (`deliver_prompt_as` only withdraws an entry that landed
/// FIRST). So the pane bounces back to its cap once, and the second pop is the
/// one that sticks. Bounded, so a queue that never comes down fails the test
/// rather than hanging it.
fn drain_to_depth(reg: &OrchRegistry, group: &GroupId, pty: u32, target: usize) -> usize {
    for _ in 0..(queue::QUEUE_MAX_PER_PANE * 4) {
        let depth = reg.queue_depth(pty);
        if depth <= target {
            return depth;
        }
        let front = reg.queue_snapshot(pty).into_iter().next().expect("a non-empty queue has a front");
        reg.pop_front_dequeued(group, pty, front.id, front.enqueued_ms);
    }
    panic!("the pane's queue never came down to {target}");
}

fn drain_below_cap(reg: &OrchRegistry, group: &GroupId, pty: u32) -> usize {
    drain_to_depth(reg, group, pty, queue::QUEUE_MAX_PER_PANE - 1)
}

fn marker_count(reg: &OrchRegistry, pty: u32) -> usize {
    reg.queue_snapshot(pty)
        .iter()
        .filter(|e| matches!(e.payload, queue::QueuedPayload::StrandedSubmit))
        .count()
}

#[test]
fn queuefull_readmit_gate_admits_one_class_and_only_with_room_and_no_drainer() {
    // The matrix, directly. Three conditions, and each one is a different kind
    // of "not yet": the wrong chip is somebody else's release entirely, a full
    // queue means the chip is still telling the truth, and a live drainer is
    // #496 PR-C rev-47 B1's fused-admission rule, which this pass obeys rather
    // than re-litigates.
    let cap = queue::QUEUE_MAX_PER_PANE;
    assert_eq!(
        queuefull_readmit_gate(Some(StrandedBlocker::QueueFull), cap - 1, false),
        None,
        "the one cell that admits: the chip says the re-send was refused, and there is now room"
    );

    // Every other chip, including the in-flight wording, is left alone. A pass
    // that widened to `NotHolding` / `Unverifiable` / `Exhausted` would be
    // pressing Enter on M2's evidence, which M2 deliberately never does.
    for blocker in [
        Some(StrandedBlocker::NotHolding),
        Some(StrandedBlocker::Unverifiable),
        Some(StrandedBlocker::Exhausted),
        Some(StrandedBlocker::PauseSuppressed),
        Some(StrandedBlocker::HumanInput),
        Some(StrandedBlocker::Question),
        Some(StrandedBlocker::QuestionStale),
        Some(StrandedBlocker::QueueNearFull),
        Some(StrandedBlocker::QueueAtCapacity),
        None,
    ] {
        assert_eq!(
            queuefull_readmit_gate(blocker, 0, false),
            Some("not-queue-full"),
            "{blocker:?} names no refused re-send, so there is nothing here to re-admit"
        );
    }

    // Still at cap: the condition that raised the chip has not changed, so the
    // chip is right and an attempt would only write a `delivery-dropped` line
    // every pass.
    assert_eq!(
        queuefull_readmit_gate(Some(StrandedBlocker::QueueFull), cap, false),
        Some("still-full"),
    );
    assert_eq!(
        queuefull_readmit_gate(Some(StrandedBlocker::QueueFull), cap + 1, false),
        Some("still-full"),
        "over cap counts as full too — the push asks `>=`, and so does this"
    );
    // A live drainer, named with `stranded_admission_gate`'s own word so the
    // pre-check and the check under the lock cannot drift into two vocabularies.
    assert_eq!(
        queuefull_readmit_gate(Some(StrandedBlocker::QueueFull), 0, true),
        Some("drainer-active"),
    );
    assert_eq!(stranded_admission_gate(true, false), Some("drainer-active"));
}

#[test]
fn prompt_wait_detected_ignores_quiet_non_prompts() {
    // Ordinary streaming output — even when it ends on a numbered summary list —
    // is not a selection menu, or we'd get a false-positive storm.
    assert!(
        !prompt_wait_detected(&strip_ansi(FIX_STREAMING.as_bytes())),
        "a quiet numbered summary must not be mistaken for a selection menu"
    );
    // A CLI idling at its empty input box (turn finished, no question asked) must
    // not be flagged — otherwise every parked pane lights up.
    assert!(
        !prompt_wait_detected(&strip_ansi(FIX_IDLE_BOX.as_bytes())),
        "an idle input box is not an interactive question"
    );
}

#[test]
fn prompt_wait_detected_ignores_finished_turn_prose_about_ui() {
    // #40 review: finished-turn agent output that *describes* keyboard UIs, pastes
    // a `❯` shell prompt, or echoes a `›` breadcrumb must NOT flag once the CLI's
    // idle input box has redrawn below it. These flagged before the fix — the new
    // signals are anchored (pointer must lead a line; footer read from the last
    // few lines only), so the phrases/glyphs now fall out of range.
    for (name, fixture) in [
        ("keyboard-nav prose", FIX_FP_PROSE),
        ("pasted ❯ shell prompt", FIX_FP_SHELL),
        ("› UI breadcrumb", FIX_FP_BREADCRUMB),
        ("leading ❯ repro steps", FIX_FP_LEADING_PTR),
        ("fenced ❯ command block", FIX_FP_FENCED_PTR),
        // #727: not prose about a UI — the CLI's OWN empty input box, whose
        // prompt glyph is a bare `❯` in the last painted lines. Unlike the four
        // above it cannot be pushed out of range by anything, because it IS the
        // thing the CLI redraws underneath.
        ("empty ❯ prompt box", FIX_FP_RESUMED_IDLE),
    ] {
        assert!(
            !prompt_wait_detected(&strip_ansi(fixture.as_bytes())),
            "{name}: finished-turn prose must not be mistaken for a live prompt"
        );
    }
}

#[test]
fn the_attention_scan_reads_only_the_tail_of_a_saturated_ring_never_the_whole_of_it() {
    // #717. The attention tick's ring read happens under the global `ptys`
    // mutex — the same one `write_pty`/`note_user_input` take on every
    // keystroke, and the same one the pane's reader thread queues behind to
    // append. It used to clone the WHOLE ring (up to 256 KB) and then slice the
    // last 4 KB off the result.
    //
    // The slice makes the two shapes produce byte-identical text, so no
    // assertion about the returned STRING can tell them apart. What separates
    // them is the size of the request, and that is what this pins — against a
    // real `PtyManager` whose ring is genuinely saturated, so "bounded" is a
    // measurement and not an arithmetic identity on a short buffer.
    let pm = PtyManager::default();
    let pty = 7717u32;
    pm.register_fake_for_test(pty, b"");
    // Saturate the ring the way the reader thread does (cap arithmetic and
    // all), then paint a real question as the last thing on screen.
    let chunk = vec![b'x'; 64 * 1024];
    for _ in 0..5 {
        pm.append_fake_output_for_test(pty, &chunk);
    }
    pm.append_fake_output_for_test(pty, FIX_COPILOT_ASK.as_bytes());
    assert_eq!(
        pm.output_tail(pty).unwrap().len(),
        256 * 1024,
        "the ring must actually be saturated — otherwise a bounded read proves nothing"
    );

    let requested = std::cell::Cell::new(0usize);
    let handed_back = std::cell::Cell::new(0usize);
    let tail = attention_tail(|n| {
        requested.set(n);
        let raw = pm.output_tail_bounded(pty, n);
        handed_back.set(raw.as_ref().map_or(0, Vec::len));
        raw
    })
    .expect("the fake pty is alive");

    assert_eq!(
        requested.get(),
        ATTENTION_SCAN_BYTES,
        "the scan must ask for a bounded tail; asking for the ring is the defect"
    );
    assert_eq!(
        handed_back.get(),
        ATTENTION_SCAN_BYTES,
        "and on a saturated ring that request must copy 4 KB under the lock, not 256 KB"
    );
    assert!(prompt_wait_detected(&tail), "the bounded tail still carries the live question");

    // The pre-#717 shape, written out as a control rather than described:
    // clone the whole ring, then slice the same bytes off the end. The text is
    // IDENTICAL — which is the point. A future edit that reverts the call sites
    // to `output_tail` is reverting to something this file states the cost of,
    // and no output assertion anywhere would notice.
    let whole = pm.output_tail(pty).expect("the fake pty is alive");
    let start = whole.len().saturating_sub(ATTENTION_SCAN_BYTES);
    assert_eq!(
        strip_ansi(&whole[start..]),
        tail,
        "bounding the read must not change one byte of what the detectors see"
    );
    assert_eq!(
        whole.len() / handed_back.get(),
        64,
        "the copy the old shape made under the lock was 64x this one on a saturated ring"
    );
}

/// Build a durable usage snapshot for a session, as a fresh transcript read
/// would produce.
pub(crate) fn usage_snap(key: &str, agent_id: &str, cost: f64, input: u64, output: u64) -> UsageSnapshot {
    UsageSnapshot {
        key: key.to_string(),
        agent_id: agent_id.to_string(),
        name: agent_id.to_string(),
        role: "worker".to_string(),
        source: "transcript".to_string(),
        block: "worker".to_string(),
        cli: "claude".to_string(),
        input_tokens: input,
        output_tokens: output,
        cache_creation_tokens: 0,
        cache_read_tokens: 0,
        cost_usd: Some(cost),
        estimated: true,
        model: Some("claude-opus-4-8".to_string()),
        current_model: Some("claude-opus-4-8".to_string()),
        updated_ms: 0,
        activity: Default::default(),
        first_context_tokens: None,
        detected_cache_ttl_minutes: None,
    }
}

// ---------- #1317: the POLLED usage view ----------
//
// `orch_group_usage` answered the whole LIFETIME roster — one row per agent
// the group ever had, rebuilt and re-serialized every 2 s by the group view
// and every 4 s per group-bound tab when #1317 measured it (one publisher pass
// per second since #1608). `groupview.ts` indexes that array by id
// and looks up only the agents `orch_group_summary` reports LIVE, so every
// historical row was payload with no reader, growing with session length on a
// fixed cadence. `live_usage_view` is the cut; these two tests pin that it
// folds the right rows away and that nothing goes missing when it does.

fn usage_ids_where(v: &Value, key: &str, live: bool) -> Vec<String> {
    const NO_ROWS: &[Value] = &[];
    let mut ids: Vec<String> = v[key]
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or(NO_ROWS)
        .iter()
        .filter(|a| a["live"].as_bool().unwrap_or(false) == live)
        .map(|a| a["id"].as_str().unwrap_or_default().to_string())
        .collect();
    ids.sort();
    ids
}

// ---------- #2167: an agent's CLI is its BLOCK's, not its class default's ----------

