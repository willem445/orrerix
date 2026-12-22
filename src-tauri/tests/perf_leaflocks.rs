//! Request-sized-read pins for the statusline cost poll (#743 S7) — the
//! enforcement `docs/design/performance.md` INV-5 says a source scan cannot
//! give it, because no scan can see how much a read takes.
//!
//! Must be an integration test, not a unit test (CLAUDE.md constraint 4 — the
//! Windows test exe needs build.rs's comctl32-v6 manifest). Everything here
//! drives the SHIPPED function against a real `PtyManager` with a fake pane
//! ring, with no Tauri `AppHandle` (unavailable headless) and no real agent CLI
//! (constraint 3).
//!
//! Reverting the statusline bound (a whole-ring `output_tail` instead of
//! `output_tail_bounded`) reds the bounded-read test on the value it produces.

use loomux_lib::orchestration::statusline_cost;
use loomux_lib::pty::PtyManager;

// ---------- INV-5: request-sized reads on the usage poll ----------

/// Filler with no `$` in it, so only the planted figure can ever be parsed.
fn filler(bytes: usize) -> Vec<u8> {
    let line = b"streaming output with no cost figure on it at all\r\n";
    line.iter().copied().cycle().take(bytes).collect()
}

#[test]
fn the_statusline_read_is_bounded_to_what_the_pane_is_showing() {
    // The usage poll (`orch_group_usage`, 2 s + 4 s per group-bound view, per
    // agent) took the WHOLE ≤256 KiB ring and ANSI-stripped it to find one
    // dollar figure that is by construction the last thing painted. A figure
    // buried 128 KiB back is not on screen and is not what the CLI is
    // reporting now — reading that far is cost with no consumer.
    const PANE: u32 = 74304;
    let pm = PtyManager::default();
    let mut ring = b"session cost so far: $9.99\r\n".to_vec();
    ring.extend_from_slice(&filler(128 * 1024));
    pm.register_fake_for_test(PANE, &ring);

    assert_eq!(
        statusline_cost(&pm, PANE),
        None,
        "the statusline read must be request-sized: a figure 128 KiB behind the visible \
         tail is scrollback, not a statusline (#743 S7, performance.md INV-5)"
    );
}

#[test]
fn the_statusline_read_still_finds_the_figure_the_pane_is_showing() {
    // The other half of the bound, and the one that matters for correctness:
    // narrowing the window must not stop the poll seeing the live statusline.
    const PANE: u32 = 74305;
    let pm = PtyManager::default();
    let mut ring = filler(128 * 1024);
    ring.extend_from_slice(b"\x1b[2m total cost: $1.23 \x1b[0m\r\n");
    pm.register_fake_for_test(PANE, &ring);

    assert_eq!(
        statusline_cost(&pm, PANE),
        Some(1.23),
        "the figure the CLI is painting right now must still be read"
    );
}

#[test]
fn a_pane_that_is_gone_reports_no_statusline_cost() {
    // The fail-safe direction, unchanged by the bound: no pane, no figure —
    // never a stale or fabricated one.
    let pm = PtyManager::default();
    assert_eq!(statusline_cost(&pm, 74306), None);
}
