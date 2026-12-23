//! The `get_output` grid: reconstructing a composed screen from a repainting TUI's byte stream.
//!
//! One module of the `orchestration` integration-test target (`main.rs`).
//! Layout rules: docs/design/module-layout.md.

use super::*;

// ---------------------------------------------------------------------------
// #520: composed-grid reconstruction for `get_output`.
//
// The tests above pin the LINE-IDENTITY collapse, which handles a CLI that
// redraws whole lines. The fixture below is the shape that defeats it — and
// defeated it in production, at ~12k tokens per call.
// ---------------------------------------------------------------------------

/// The delivered prompt, sitting in the pane's input box and repainted on
/// every single frame — the single biggest contributor to the observed flood.
const TUI_PROMPT_LINE: &str = "> Read issue #520 and harden the get_output capture path end to end";

/// A synthesized capture of a Claude-Code-v2.1.x-shaped animated turn, as RAW
/// pty bytes (escape sequences intact — they are the whole point).
///
/// Synthesized, never recorded from a live CLI: CLAUDE.md constraint 3 rules
/// out spawning a real agent to produce a fixture, and a hand-built one pins
/// the *mechanism* rather than one session's incidental text. The mechanism,
/// straight from the issue:
///
/// - the live region is repainted in place — cursor parked, `ESC[J`, three
///   rows rewritten, cursor moved back up — so nothing scrolls and no two
///   frames are byte-identical;
/// - the status **verb cycles** and a token counter **ticks**, so a stable
///   "core" per frame doesn't exist either;
/// - most frames repaint only PART of a line (cursor re-addressed to one
///   column, digits overwritten), which is what makes the ANSI-stripped
///   stream concatenate into ever-different text;
/// - the queued prompt is inside the repainted region, so it multiplies.
fn claude_tui_animation_capture() -> Vec<u8> {
    const VERBS: [&str; 6] =
        ["Shenaniganing", "Roosting", "Creating", "Percolating", "Noodling", "Simmering"];
    const GLYPHS: [&str; 5] = ["✻", "✶", "✽", "●", "✢"];
    let mut cap: Vec<u8> = Vec::new();

    // Real, committed work output — what a triaging orchestrator is actually
    // looking for, and what the flood buried.
    for i in 1..=5 {
        cap.extend_from_slice(format!("real work line {i}\r\n").as_bytes());
    }

    // 300 frames of the animated turn: each one repaints the whole three-row
    // live region (spinner / blank / input box) and parks the cursor back at
    // its top-left, and most also tick the counter in place afterwards.
    for i in 1..=300u32 {
        cap.extend_from_slice(b"\r\x1b[J");
        cap.extend_from_slice(
            format!(
                "{} {}… (esc to interrupt · {i}s · ↓ {} tokens)\r\n",
                GLYPHS[(i % 5) as usize],
                VERBS[(i % 6) as usize],
                i * 7
            )
            .as_bytes(),
        );
        cap.extend_from_slice(b"\r\n");
        cap.extend_from_slice(TUI_PROMPT_LINE.as_bytes());
        // Back to the top-left of the live region for the next frame.
        cap.extend_from_slice(b"\r\x1b[2A");
        if i % 10 != 0 {
            // Partial-line repaint: one column re-addressed, digits rewritten.
            cap.extend_from_slice(format!("\x1b[40G{i}s").as_bytes());
        }
    }
    cap
}

#[test]
fn get_output_grid_is_what_saves_it_not_the_line_collapse() {
    // Mutation pin, and the reason the fix is a grid replay rather than a
    // smarter dedup: run the SAME bytes through the old pipeline (delete the
    // escapes, keep the text) and the flood is fully reproduced here. If a
    // future change quietly routes `get_output` back to `strip_ansi`, the
    // first assertion below is what it looks like from the caller's side.
    let capture = claude_tui_animation_capture();
    let stripped = strip_ansi(&capture);
    assert!(
        stripped.matches(TUI_PROMPT_LINE).count() > 5,
        "sanity: the raw write stream really does multiply the prompt — if it \
         doesn't, this fixture no longer reproduces #520"
    );
    assert!(
        stripped.len() > 10_000,
        "sanity: the raw write stream really is kilobytes, got {}",
        stripped.len()
    );

    let composed = loomux_lib::orchestration::termgrid::render_screen(&capture, 100, 30);
    assert!(
        composed.len() * 10 < stripped.len(),
        "replaying the same bytes onto a screen must be an order of magnitude \
         smaller than keeping the write stream — got {} composed vs {} stripped",
        composed.len(),
        stripped.len()
    );
}

#[test]
fn get_output_grid_resolves_partial_line_repaints() {
    // The exact mechanism that defeats line-identity dedup, in miniature: one
    // row, one column re-addressed, digits overwritten. Nothing here is ever
    // a repeated LINE, so no dedup can help; only replaying the writes can.
    let mut raw = b"working: 0%".to_vec();
    for pct in [10, 20, 30, 40, 50, 60, 70, 80, 90] {
        raw.extend_from_slice(format!("\x1b[10G{pct}%").as_bytes());
    }
    assert!(
        strip_ansi(&raw).contains("0%10%20%"),
        "sanity: stripping escapes really does concatenate the repaints"
    );
    assert_eq!(
        loomux_lib::orchestration::termgrid::render_screen(&raw, 40, 5),
        "working: 90%",
        "a counter ticking in place is one line showing its latest value"
    );
}

#[test]
fn get_output_grid_leaves_plain_scrolling_output_alone() {
    // The other half of "no damage": a pane that just prints (a build log, a
    // test run) has no redraws to compose, and must come back line for line —
    // including the lines that scrolled off the top of the screen.
    let mut raw = Vec::new();
    for i in 1..=100 {
        raw.extend_from_slice(format!("cargo check line {i}\r\n").as_bytes());
    }
    let composed = loomux_lib::orchestration::termgrid::render_screen(&raw, 80, 24);
    let lines: Vec<&str> = composed.lines().collect();
    assert_eq!(lines.len(), 100, "every printed line must survive, got:\n{composed}");
    assert_eq!(lines[0], "cargo check line 1", "scrollback must survive the replay");
    assert_eq!(lines[99], "cargo check line 100");
}

#[test]
fn get_output_grid_resyncs_after_a_malformed_utf8_byte() {
    // Review finding 2 (#530). The ring is a byte TAIL: it routinely begins
    // mid-codepoint, so a malformed sequence at the head of a capture is the
    // NORMAL case, not an exotic one. A decoder that assumes the width from
    // the lead byte and skips that whole window on failure eats the valid
    // text sitting behind it.
    use loomux_lib::orchestration::termgrid::render_screen;

    // The discriminating case: `0xe0` claims three bytes, so a window skip
    // swallows "he" and yields "llo". Only a one-byte resync recovers it.
    assert_eq!(
        render_screen(b"\xe0hello", 40, 5),
        "hello",
        "a bad lead byte must cost exactly itself, never the valid text behind it"
    );
    // An orphaned continuation byte — what a tail that starts mid-codepoint
    // actually looks like.
    assert_eq!(render_screen(b"\x80hello", 40, 5), "hello");
    // `0xff` is never valid UTF-8 in any position, sitting in front of real
    // multibyte content.
    let mut mixed: Vec<u8> = vec![0xff];
    mixed.extend_from_slice("✻ ok".as_bytes());
    assert_eq!(render_screen(&mixed, 40, 5), "✻ ok");
    // Truncated multibyte at the very END of the capture (the ring boundary
    // cut it): dropped cleanly, and above all not a panic.
    let mut truncated = b"done ".to_vec();
    truncated.push(0xe2); // first byte of a 3-byte '…'; the rest never arrived
    assert_eq!(render_screen(&truncated, 40, 5), "done");
}

#[test]
fn get_output_grid_history_keeps_the_newest_rows_within_its_cap() {
    // Review finding 1 (#530) is a COMPLEXITY fix (the scrolled-off history
    // was drained one row at a time off the front of a Vec, so an adversarial
    // newline flood paid O(cap) per scroll). Behavior was already correct, so
    // there is no red to show for it — this test guards what the fix could
    // plausibly break instead: swapping the container must not change which
    // rows are retained. Deliberately structural, never wall-clock — timing
    // assertions on this repo are a recorded lesson (#514/#516).
    let mut raw = Vec::new();
    for i in 1..=6000 {
        raw.extend_from_slice(format!("row {i}\r\n").as_bytes());
    }
    let composed = loomux_lib::orchestration::termgrid::render_screen(&raw, 80, 24);
    let lines: Vec<&str> = composed.lines().collect();

    assert_eq!(
        lines.last(),
        Some(&"row 6000"),
        "the newest row must always survive — it is what a monitoring read is for"
    );
    assert!(
        lines.len() < 6000,
        "history must be capped, not unbounded — got {} rows",
        lines.len()
    );
    assert!(
        !lines.iter().any(|l| *l == "row 1"),
        "the OLDEST rows are the ones the cap must drop"
    );
    // Retention is a contiguous newest-first window: no gaps, no reordering,
    // no duplicated rows introduced by the eviction path.
    let first: usize = lines[0]
        .strip_prefix("row ")
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("unexpected first row {:?}", lines[0]));
    assert_eq!(
        lines.len(),
        6000 - first + 1,
        "retained rows must be one contiguous run ending at the newest, got {} rows starting at {first}",
        lines.len()
    );
}
