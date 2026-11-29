//! A typed slash fork: the command menu's footer, the pre-Enter question gate,
//! and the confirm bound (#3930).
//!
//! One module of the `orchestration` integration-test target (`main.rs`).
//! Design note: `docs/design/session-fork.md`, "A typed fork that takes no name".

use super::*;

/// The footer row agy's `/` command menu paints (#3930).
const PALETTE: &str = "↑/↓ navigate · enter select · tab complete";

/// A command menu with one filtered command above its footer row.
fn palette_tail() -> String {
    format!("│ /fork  Clone the current conversation thread │\n{PALETTE}")
}

#[test]
fn the_palette_footer_is_released_for_a_typed_fork_and_nothing_else_is() {
    let tail = palette_tail();
    // Without the release, the footer is a question on the menu's own terms:
    // this is the hold the bug report describes.
    assert_eq!(prompt_wait_match(&tail).map(|m| m.signal), Some("menu-footer"));
    // The one row of agy's menu footer is released for the typed fork.
    assert!(
        prompt_wait_match_with_palette(&tail, Some(PALETTE)).is_none(),
        "the palette row a typed /fork opened must not hold its Enter"
    );
    // A footer that differs by one row is not agy's palette, so it still holds.
    let other = "↑/↓ navigate · enter select";
    assert_eq!(
        prompt_wait_match_with_palette(other, Some(PALETTE)).map(|m| m.signal),
        Some("menu-footer"),
        "another menu's footer holds, even with the palette released"
    );
    // A delivery that opened no palette releases nothing.
    assert_eq!(
        prompt_wait_match_with_palette(&tail, None).map(|m| m.signal),
        Some("menu-footer"),
        "no typed fork, no release"
    );
}

#[test]
fn a_real_question_on_screen_with_the_palette_footer_still_holds() {
    // Each shape is question-shaped on its own. The palette row beside it does
    // not make the question go away, so every one still holds.
    let questions = [
        "Do you want to proceed? (y/n)",
        "❯ 1. Yes",
        "❯ Yes, allow once",
        "press enter to continue",
        "Allow command: npm test",
    ];
    for question in questions {
        let tail = format!("{question}\n{PALETTE}");
        assert!(
            prompt_wait_match_with_palette(&tail, Some(PALETTE)).is_some(),
            "{question:?} still holds beside the palette footer"
        );
    }
}

#[test]
fn the_pre_enter_gate_releases_the_palette_a_typed_fork_opened() {
    let raw = palette_tail().into_bytes();
    let sample = || QuestionSample { ring: Some(raw.clone()), visible: None };
    let released = question_hold_predicate_sampled_with_palette(
        sample,
        Some("/fork".to_string()),
        None,
        Vec::new(),
        Some(PALETTE),
    );
    assert!(!released(), "the typed fork's Enter is not held by its own palette");
    let held = question_hold_predicate_sampled_with_palette(
        sample,
        Some("/fork".to_string()),
        None,
        Vec::new(),
        None,
    );
    assert!(held(), "the same screen holds for any delivery that opened no palette");
}

#[test]
fn the_pre_enter_gate_still_holds_a_question_beside_the_palette_footer() {
    let raw = format!("Do you want to run npm test? (y/n)\n{PALETTE}").into_bytes();
    let sample = || QuestionSample { ring: Some(raw.clone()), visible: None };
    let held = question_hold_predicate_sampled_with_palette(
        sample,
        Some("/fork".to_string()),
        None,
        Vec::new(),
        Some(PALETTE),
    );
    assert!(held(), "a live yes/no beside the palette footer holds the typed fork");
}

#[test]
fn a_typed_fork_is_confirmed_only_by_its_own_human_submit_inside_the_bound() {
    // `(from, confirmed, submit_sent_ms)` of the pane's last delivery.
    assert!(typed_fork_confirmed(Some(("human", true, 1_000)), 900));
    assert!(
        !typed_fork_confirmed(Some(("human", false, 1_000)), 900),
        "an unconfirmed submit is not a confirmed fork"
    );
    assert!(
        !typed_fork_confirmed(Some(("agent-x", true, 1_000)), 900),
        "another sender's submit is not this fork's"
    );
    assert!(
        !typed_fork_confirmed(Some(("human", true, 800)), 900),
        "a submit before this fork was queued belongs to an older delivery"
    );
    assert!(!typed_fork_confirmed(None, 900), "no outcome yet is not a confirmed fork");
}
