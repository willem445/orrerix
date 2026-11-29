//! A typed fork's submit and its pane: the state the submit came to, the release
//! that is granted for the fork's own text, the way its queued text is sent, and
//! what a withdrawn fork leaves behind (#3930).
//!
//! One module of the `orchestration` integration-test target (`main.rs`).
//! Design note: `docs/design/session-fork.md`, "The submit, and the command menu".

use super::*;

/// A footer used only by these tests. It is not agy's footer.
const FOOTER: &str = "a test footer row";

fn snapshot(entered: bool, last: Option<(&str, bool, u64)>, typed: bool, alive: bool) -> TypedForkSnapshot {
    TypedForkSnapshot {
        entered,
        last: last.map(|(from, confirmed, at)| (from.to_string(), confirmed, at)),
        human_typed_since_queue: typed,
        pane_alive: alive,
        queued_ms: 900,
    }
}

#[test]
fn a_confirmed_human_submit_after_the_queue_is_the_fork() {
    assert!(typed_fork_confirmed(Some(("human", true, 1_000)), 900));
    let s = snapshot(true, Some(("human", true, 1_000)), false, true);
    assert_eq!(typed_fork_state(&s, false), Some(TypedForkState::Confirmed));
    assert_eq!(typed_fork_state(&s, true), Some(TypedForkState::Confirmed));
}

#[test]
fn an_unconfirmed_submit_is_unconfirmed_at_the_bound_and_never_closed() {
    // Pending, or a box veto: the Enter was sent, and nothing can confirm it.
    let s = snapshot(true, Some(("human", false, 1_000)), false, true);
    assert_eq!(typed_fork_state(&s, false), None, "still waiting before the bound");
    assert_eq!(typed_fork_state(&s, true), Some(TypedForkState::Unconfirmed));
}

#[test]
fn a_fork_whose_enter_was_never_sent_is_not_submitted_at_the_bound() {
    let s = snapshot(false, None, false, true);
    assert_eq!(typed_fork_state(&s, false), None, "still waiting before the bound");
    assert_eq!(typed_fork_state(&s, true), Some(TypedForkState::NotSubmitted));
}

#[test]
fn an_older_delivery_never_confirms_this_fork() {
    // The human's submit came before this fork was queued, so it belongs to another delivery.
    let older = snapshot(false, Some(("human", true, 800)), false, true);
    assert!(!typed_fork_confirmed(Some(("human", true, 800)), 900));
    assert_eq!(typed_fork_state(&older, true), Some(TypedForkState::NotSubmitted));
}

#[test]
fn a_human_who_typed_into_the_pane_keeps_it_open_and_is_never_read_as_the_fork() {
    // Before the Enter: the pane is never closed on what the human typed.
    let before_enter = snapshot(false, None, true, true);
    assert_eq!(typed_fork_state(&before_enter, false), Some(TypedForkState::HumanTyped));
    // After the Enter, with the submit unconfirmed.
    let after_enter = snapshot(true, Some(("human", false, 1_000)), true, true);
    assert_eq!(typed_fork_state(&after_enter, false), Some(TypedForkState::HumanTyped));
}

#[test]
fn a_pane_that_closed_before_any_enter_was_not_submitted() {
    let s = snapshot(false, None, false, false);
    assert_eq!(typed_fork_state(&s, false), Some(TypedForkState::NotSubmitted));
}

#[test]
fn a_pane_that_closed_after_its_enter_is_unconfirmed() {
    let s = snapshot(true, Some(("human", false, 1_000)), false, false);
    assert_eq!(typed_fork_state(&s, false), Some(TypedForkState::Unconfirmed));
}

#[test]
fn a_release_is_granted_for_this_pty_this_text_and_a_fork_in_flight_only() {
    let mut forks = TypedForks::default();
    assert_eq!(forks.release(7, "/fork"), None, "no fork in flight, nothing released");
    forks.begin(7, "/fork", Some(FOOTER));
    assert_eq!(forks.release(7, "/fork"), Some(FOOTER));
    assert_eq!(forks.release(7, " /fork "), Some(FOOTER), "the pasted text is trimmed");
    assert_eq!(forks.release(8, "/fork"), None, "another pane's text is not released");
    assert_eq!(forks.release(7, "/forkx"), None, "other text is not released");
    assert_eq!(forks.release(7, "/fork now"), None, "a longer text is not released");
    forks.end(7);
    assert_eq!(forks.release(7, "/fork"), None, "a finished fork releases nothing");
}

#[test]
fn a_fork_with_no_footer_releases_nothing_but_still_tracks_its_enter() {
    let mut forks = TypedForks::default();
    forks.begin(3, "/fork fork-1", None);
    assert_eq!(forks.release(3, "/fork fork-1"), None);
    assert!(!forks.entered(3));
    assert!(forks.mark_entered(3, "/fork fork-1"));
    assert!(forks.entered(3));
}

#[test]
fn the_first_enter_is_recorded_only_for_this_fork_on_its_own_pane() {
    let mut forks = TypedForks::default();
    forks.begin(5, "/fork", Some(FOOTER));
    assert!(!forks.mark_entered(6, "/fork"), "another pane's Enter is not this fork's");
    assert!(!forks.mark_entered(5, "something else"), "another text's Enter is not this fork's");
    assert!(!forks.entered(5));
    assert!(forks.mark_entered(5, "/fork"));
    assert!(forks.entered(5));
    assert!(forks.is_text(5, "/fork"));
    assert!(!forks.is_text(5, "/forkx"));
}

#[test]
fn a_withdrawn_fork_is_never_entered_and_its_queued_text_is_retired_once() {
    let mut forks = TypedForks::default();
    forks.begin(7, "/fork", Some(FOOTER));
    forks.withdraw(7);
    assert!(!forks.enter_typed(7, "/fork"), "a withdrawn fork's Enter never goes out");
    assert!(forks.withdrawn_text(7, "/fork"), "its queued text is retired when it reaches the front");
    forks.retire_withdrawn(7);
    assert!(!forks.withdrawn_text(7, "/fork"), "and the withdrawal is spent once it is retired");
}

#[test]
fn a_fork_entered_before_the_verdict_is_not_withdrawn() {
    // A control: the Enter already went out, so the verdict has nothing to withdraw.
    let mut forks = TypedForks::default();
    forks.begin(7, "/fork", Some(FOOTER));
    assert!(forks.enter_typed(7, "/fork"));
    forks.withdraw(7);
    assert!(!forks.withdrawn_text(7, "/fork"), "an Enter already sent is not withdrawn");
}

#[test]
fn a_withdrawn_fork_keeps_its_row_until_it_is_retired() {
    let mut forks = TypedForks::default();
    forks.begin(7, "/fork", Some(FOOTER));
    forks.withdraw(7);
    forks.end(7);
    assert!(forks.withdrawn_text(7, "/fork"), "ending the gesture does not forget the withdrawal");
}

#[test]
fn a_withdrawn_fork_releases_no_menu() {
    let mut forks = TypedForks::default();
    forks.begin(7, "/fork", Some(FOOTER));
    forks.withdraw(7);
    assert_eq!(forks.release(7, "/fork"), None, "a withdrawn fork releases no menu");
}

#[test]
fn a_withdrawn_marker_is_retired_only_when_this_fork_queued_it() {
    // The stranded marker an earlier delivery queued is not this fork's to retire.
    let mut forks = TypedForks::default();
    forks.begin(7, "/fork", Some(FOOTER));
    forks.stamp_queued(7, 100);
    forks.withdraw(7);
    assert!(!forks.withdrawn_marker(7, 50), "a marker queued before this fork is another delivery's");
    assert!(forks.withdrawn_marker(7, 150), "a marker this fork's own attempt queued is retired");
}

#[test]
fn a_withdrawn_fork_is_never_coalesced_behind_other_text() {
    assert_eq!(withdrawn_cut(&[false, true, false]), 1, "the batch stops before the withdrawn fork");
    assert_eq!(withdrawn_cut(&[false, false]), 2, "no withdrawn entry: the whole batch");
    assert_eq!(withdrawn_cut(&[true]), 1, "a withdrawn front is taken alone");
}

#[test]
fn a_typed_fork_is_sent_alone_and_bare_on_every_pass() {
    assert_eq!(typed_fork_send_plan(true, 3, true), (1, false), "not coalesced, no flush header");
    assert_eq!(typed_fork_send_plan(true, 1, false), (1, false));
    assert_eq!(typed_fork_send_plan(false, 3, true), (3, true), "other text keeps its framing");
    assert_eq!(typed_fork_send_plan(false, 1, false), (1, false));
}
