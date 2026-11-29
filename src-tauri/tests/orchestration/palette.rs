//! A typed slash fork: the command menu's footer, the pre-Enter question gate, and
//! the release that is granted only for the typed command's own menu (#3930).
//!
//! One module of the `orchestration` integration-test target (`main.rs`).
//! Design note: `docs/design/session-fork.md`, "The submit, and the command menu".

use super::*;

/// The footer row agy's `/` command menu paints (#3930).
const PALETTE: &str = "↑/↓ navigate · enter select · tab complete";

/// The release a typed `/fork` is granted: its menu's footer, and the command typed.
fn release() -> PaletteRelease {
    PaletteRelease { footer: PALETTE, command: "/fork".to_string() }
}

/// A command menu with the typed command's own row above its footer row.
fn palette_tail() -> String {
    format!("│ /fork  Clone the current conversation thread │\n{PALETTE}")
}

#[test]
fn the_palette_footer_is_released_for_a_typed_fork_and_nothing_else_is() {
    let tail = palette_tail();
    // Without the release, the footer is a question on the menu's own terms: this is
    // the hold the bug report describes.
    assert_eq!(prompt_wait_match(&tail).map(|m| m.signal), Some("menu-footer"));
    // The one footer row is released for the typed fork, with its command row above it.
    assert!(
        prompt_wait_match_with_palette(&tail, Some(&release())).is_none(),
        "the palette row a typed /fork opened must not hold its Enter"
    );
    // A footer that differs by one row is not agy's palette, so it still holds.
    let other = "↑/↓ navigate · enter select";
    assert_eq!(
        prompt_wait_match_with_palette(other, Some(&release())).map(|m| m.signal),
        Some("menu-footer"),
        "another menu's footer holds, even with the release granted"
    );
    // A delivery that opened no palette releases nothing.
    assert_eq!(
        prompt_wait_match_with_palette(&tail, None).map(|m| m.signal),
        Some("menu-footer"),
        "no typed fork, no release"
    );
}

#[test]
fn a_release_needs_the_typed_commands_own_row_above_the_footer() {
    // The footer alone is not a menu of the typed command, so it still holds.
    assert!(
        prompt_wait_match_with_palette(PALETTE, Some(&release())).is_some(),
        "a footer with no command row above it still holds"
    );
    // The command's own row above the footer is what grants the release.
    assert!(
        prompt_wait_match_with_palette(&palette_tail(), Some(&release())).is_none(),
        "the command's own row above the footer releases it"
    );
    // A command row BELOW the footer is not the menu's list, so it does not release.
    let below = format!("{PALETTE}\n│ /fork  Clone the current conversation thread │");
    assert!(
        prompt_wait_match_with_palette(&below, Some(&release())).is_some(),
        "a command row below the footer does not release it"
    );
}

#[test]
fn a_pointer_anywhere_in_the_window_still_holds_a_released_menu() {
    // A pointer on an option four rows above the footer holds the released menu too.
    let tail = format!("❯ Yes, allow once\nx\nx\nx\n│ /fork  Clone the current conversation thread │\n{PALETTE}");
    assert!(
        prompt_wait_match_with_palette(&tail, Some(&release())).is_some(),
        "a pointer option in the window holds, even when the footer is released"
    );
}

#[test]
fn a_real_question_on_screen_with_the_palette_footer_still_holds() {
    // Each shape is question-shaped on its own. The palette row beside it does not make
    // the question go away, so every one still holds.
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
            prompt_wait_match_with_palette(&tail, Some(&release())).is_some(),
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
        Some(release()),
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
        Some(release()),
    );
    assert!(held(), "a live yes/no beside the palette footer holds the typed fork");
}
