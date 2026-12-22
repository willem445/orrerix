//! Get_output grid reconstruction and per-CLI launch posture: permission flags, autopilot, gemini, OpenCode, session association and per-block CLI pinning.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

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

// ── Single-pane autopilot flags (#101) ─────────────────────────────────────

#[test]
fn single_pane_autopilot_flags_per_cli() {
    // Claude: native Auto permission mode + the git/gh pre-approval, so a
    // standalone pane skips the interactive prompt-on-everything default.
    let claude = single_pane_autopilot_flags("claude");
    assert!(claude.contains("--permission-mode auto"),
        "claude autopilot must use the native Auto mode, got: {claude}");
    assert!(claude.contains("--allowedTools"), "claude autopilot must pre-approve tools");
    assert!(claude.contains("\"Bash(git *)\"") && claude.contains("\"Bash(gh *)\""),
        "claude autopilot must pre-approve git + gh, got: {claude}");
    assert!(!claude.contains("--dangerously-skip-permissions"),
        "autopilot must never use bypass mode");

    // Copilot: all tools + all paths pre-approved, PLUS --autopilot (#364) —
    // single panes now enter true autopilot mode too, same as the group path.
    // The resulting consent dialog is answered by a dedicated solo watcher
    // (`confirm_solo_copilot_autopilot`), not left unattended.
    let copilot = single_pane_autopilot_flags("copilot");
    assert!(copilot.contains("--allow-all-tools") && copilot.contains("--allow-all-paths"),
        "copilot autopilot must pass its unattended flags, got: {copilot}");
    assert!(copilot.contains("--autopilot"),
        "copilot autopilot must now use --autopilot (#364) — the checkbox should mean true autopilot \
         mode on single panes too, not just allow-all: {copilot}");

    // Hermes: --yolo bypasses dangerous-command approval prompts, and docs
    // show no startup consent dialog (unlike copilot's --autopilot).
    let hermes = single_pane_autopilot_flags("hermes");
    assert_eq!(hermes, "--yolo", "hermes autopilot must pass --yolo, got: {hermes}");

    // Ante: --yolo executes all tools automatically, no rule evaluation or
    // prompts (docs: configuration/permission.mdx, usage/approvals.mdx) — same
    // shape as Hermes's --yolo, no documented startup dialog either.
    let ante = single_pane_autopilot_flags("ante");
    assert_eq!(ante, "--yolo", "ante autopilot must pass --yolo, got: {ante}");

    // Case-insensitive on the program name.
    assert_eq!(single_pane_autopilot_flags("Claude"), claude);
    assert_eq!(single_pane_autopilot_flags("COPILOT"), copilot);
    assert_eq!(single_pane_autopilot_flags("Hermes"), hermes);
    assert_eq!(single_pane_autopilot_flags("Ante"), ante);

    // Gemini (#267): `--approval-mode yolo` — the documented spelling, since
    // its own CLI reference marks the bare `--yolo` alias deprecated. Built
    // from the SAME atom the group spawn path uses (#101), asserted below in
    // `gemini_launcher_and_group_paths_share_one_unattended_atom`.
    let gemini = single_pane_autopilot_flags("gemini");
    assert_eq!(
        gemini, "--approval-mode yolo",
        "gemini autopilot must use the non-deprecated approval-mode spelling, got: {gemini}"
    );
    assert_eq!(single_pane_autopilot_flags("Gemini"), gemini);

    // OpenCode (#722): `--auto` — "auto-approve permissions that are not
    // explicitly denied". The `--yolo` / `--dangerously-skip-permissions`
    // aliases are hidden in its own option table, so the documented spelling
    // is the one loomux emits. Same atom as the group path
    // (`OPENCODE_UNATTENDED_FLAGS`), asserted in
    // `opencode_launcher_and_group_paths_share_one_unattended_atom`.
    let opencode = single_pane_autopilot_flags("opencode");
    assert_eq!(
        opencode, "--auto",
        "opencode autopilot must use the documented spelling, got: {opencode}"
    );
    assert_eq!(single_pane_autopilot_flags("OpenCode"), opencode);

    // No flags on the LINE. `opencode` left this class in #722 — replaced by
    // `custom`, the placeholder this function's own doc names, so the specimen
    // count and the property both survive.
    //
    // **`codex` is in this loop for a different reason from the other three,
    // and since #2515 C1 the difference matters.** `custom`, `aider` and `""`
    // are here because nothing is known about their unattended surface, so
    // inventing flags would be guessing. codex has a real approval policy and
    // loomux really does set it — as `approval_policy` in the generated
    // profile — so its empty answer is a statement about WHERE the posture
    // lives, not about whether it exists. Reaching for `-a/--ask-for-approval`
    // here would give a pane a posture its own profile disagrees with.
    for other in ["codex", "custom", "aider", ""] {
        assert_eq!(single_pane_autopilot_flags(other), "",
            "{other:?} puts no unattended flag on the command line — must return empty");
    }
}

#[test]
fn claude_permission_mode_maps_unattended() {
    assert_eq!(claude_permission_mode(true), "auto");
    assert_eq!(claude_permission_mode(false), "acceptEdits");
}

#[test]
fn copilot_autopilot_prompt_is_detected_only_on_the_real_dialog() {
    // Positive: the exact strings the 1.0.68 TUI paints (title + enable option),
    // ANSI stripped, possibly with a box frame / numbering around them.
    let dialog = "\
        ┌ Enable autopilot mode ─────────────────────────────┐\n\
        │ Autopilot mode works best with all permissions.     │\n\
        │ ❯ 1. Enable all permissions (recommended)           │\n\
        │   2. Continue with limited permissions              │\n\
        │   3. Cancel (Esc)                                    │\n\
        └─────────────────────────────────────────────────────┘";
    assert!(copilot_autopilot_prompt_detected(dialog),
        "the real consent dialog must be recognized");
    // Case-insensitivity (the recognizer lowercases).
    assert!(copilot_autopilot_prompt_detected("ENABLE AUTOPILOT MODE ... Enable All Permissions"));

    // Absent: ordinary agent output must NOT trip it (no stray Enter into a
    // working pane). Each half-phrase alone is insufficient.
    assert!(!copilot_autopilot_prompt_detected(""));
    assert!(!copilot_autopilot_prompt_detected("copilot ready; waiting for your task"));
    assert!(!copilot_autopilot_prompt_detected(
        "I could enable autopilot mode later if you want — say the word."),
        "the title phrase alone (prose) must not match without the enable option");
    assert!(!copilot_autopilot_prompt_detected(
        "run /allow-all to enable all permissions"),
        "the option phrase alone must not match without the dialog title");

    // A DIFFERENT boot-time dialog must not be mistaken for the autopilot one
    // (rev-41): Copilot's folder-trust dialog is also a boxed menu shown at
    // startup and it even mentions "permissions", but neither anchor phrase
    // appears — so the two-anchor detector must reject it (verbatim strings from
    // the 1.0.68 bundle's "Confirm folder trust" dialog).
    let folder_trust = "\
        ┌ Confirm folder trust ───────────────────────────────────────────────┐\n\
        │ C:\\Projects\\loomux                                                   │\n\
        │ Copilot can read files in this folder and, with your permission, edit │\n\
        │ them or run code and shell commands. It will remember your            │\n\
        │ permissions for the rest of this session.                             │\n\
        │ Do you trust the files in this folder?                                │\n\
        │ ❯ 1. Yes                                                              │\n\
        │   2. Yes, and remember this folder                                    │\n\
        │   3. No, exit (Esc)                                                    │\n\
        └───────────────────────────────────────────────────────────────────────┘";
    assert!(!copilot_autopilot_prompt_detected(folder_trust),
        "the folder-trust boot dialog must never be read as the autopilot consent dialog");
    // A login/auth prompt is likewise not the autopilot dialog.
    assert!(!copilot_autopilot_prompt_detected(
        "Your GitHub token may be invalid, expired, or lacking the required permissions — sign in again."),
        "an auth prompt must not match");
}

#[test]
fn autopilot_confirm_gates_to_a_kickoff_of_an_unattended_copilot() {
    // #364: the confirm (and its fail-soft watch) must run on EVERY kickoff of
    // an unattended copilot agent — fresh boot AND resume both show (or must
    // re-show) the "Enable autopilot mode" dialog; only a mid-session delivery
    // (long past boot, no kickoff at all) skips it. `is_kickoff=true` stands in
    // for either Delivery::FreshKickoff or Delivery::ResumeKickoff here — see
    // `delivery_confirms_autopilot_dialog_on_both_fresh_and_resumed_kickoffs`
    // for the enum-level mapping that used to get this wrong (resume was
    // wired to skip it entirely).
    assert!(should_confirm_copilot_autopilot("copilot", true, true));
    // Mid-session (is_kickoff=false) → never, even for copilot.
    assert!(!should_confirm_copilot_autopilot("copilot", true, false),
        "a mid-session delivery must skip the confirm — it's long past boot, no dialog to catch");
    // Attended copilot (no --autopilot passed) shows no dialog → never.
    assert!(!should_confirm_copilot_autopilot("copilot", false, true),
        "an attended copilot agent has no --autopilot, so no dialog to confirm");
    // Claude never shows this dialog → never, regardless of the other flags.
    assert!(!should_confirm_copilot_autopilot("claude", true, true),
        "only copilot has the autopilot consent dialog");
}

#[test]
fn delivery_confirms_autopilot_dialog_on_both_fresh_and_resumed_kickoffs() {
    // #364 root cause: the gate used to be wired off `Delivery::is_fresh_boot`
    // (FreshKickoff only), so a RESUMED copilot session never got its "Enable
    // autopilot mode" dialog answered — the human's report that resume leaves
    // the dialog unanswered (or autopilot unrestored). Both kickoff deliveries
    // must confirm; only a mid-session delivery (already past boot) must not.
    assert!(Delivery::FreshKickoff.confirms_autopilot_dialog());
    assert!(Delivery::ResumeKickoff.confirms_autopilot_dialog(),
        "#364: a resumed copilot kickoff must also answer the autopilot consent dialog");
    assert!(!Delivery::MidSession.confirms_autopilot_dialog());
}

#[test]
fn solo_autopilot_wait_is_far_more_generous_than_the_group_path() {
    // #364: the group path's 12s wait is tuned to loomux's OWN kickoff Enter —
    // the dialog-triggering submit lands within milliseconds of the watch
    // starting. A solo pane's dialog-triggering submit is the HUMAN's own
    // first message, with no lower bound on how long that takes, so the solo
    // watcher needs a far more generous window or it will just miss the human
    // every time.
    assert!(SOLO_AUTOPILOT_DIALOG_WAIT > AUTOPILOT_DIALOG_WAIT,
        "solo must wait meaningfully longer than the group path's near-instant-Enter window");
}

#[test]
fn confirm_solo_copilot_autopilot_gates_on_cli_before_touching_the_app_handle() {
    // #364: a solo pane's autopilot watcher must re-check `cli` itself rather
    // than blindly trusting the caller — a non-copilot pane must no-op WITHOUT
    // even reaching for the app handle (so a claude/hermes/etc. solo launch
    // never pays for or risks a watcher it has no business starting).
    let (reg, _d) = test_registry();
    assert_eq!(reg.confirm_solo_copilot_autopilot(1, "claude"), Ok(()),
        "a non-copilot cli must no-op cleanly, never touching the (here, unset) app handle");
    assert_eq!(reg.confirm_solo_copilot_autopilot(1, "hermes"), Ok(()));

    // A copilot pane clears the gate and DOES try to act — proven here by the
    // fact that it goes on to need the app handle, which this test registry
    // never sets, so it surfaces that error instead of silently no-opping.
    let err = reg.confirm_solo_copilot_autopilot(1, "copilot").unwrap_err();
    assert!(err.contains("no app handle"),
        "a copilot cli must clear the gate and attempt to start the watcher: {err}");
}

#[test]
fn autopilot_confirm_and_stranded_flush_never_both_fire_on_a_fresh_boot() {
    // #99/#179 interaction: the autopilot confirm (Enter on the consent dialog)
    // now runs AFTER the kickoff submit, while #99's stranded-text flush (an
    // Enter to clear a previous prompt still in the box) runs before the paste.
    // Neither can fire on a fresh boot without the other being a no-op: on a
    // freshly booted pane there is no prior delivery, so the flush's own guard
    // (`should_flush_before_paste(None, _)`) is false, regardless of whether the
    // confirm itself gates on fresh-boot-only or (post-#364) fresh-or-resume.
    // This pins that composition — if either guard's contract changes, this
    // fails.
    // Fresh boot ⇒ confirm may run …
    assert!(should_confirm_copilot_autopilot("copilot", true, true));
    // … but the flush cannot: no previous delivery to key off (prev = None).
    assert!(!should_flush_before_paste(None, false),
        "a fresh-boot pane has no prior delivery, so the flush never fires alongside the confirm");
    assert!(!should_flush_before_paste(None, true));
}

#[test]
fn copilot_autopilot_confirm_reuses_the_copilot_submit_transport() {
    // #179: the confirm answers the "Enable autopilot mode" dialog copilot opens
    // in response to the kickoff submit. The dialog default "Enable all
    // permissions" is selected with Enter (menu initialIndex 0). The keys carry
    // the focus-in prefix so this stays identical to every other copilot pane
    // write (#98) — pin the two together so they can't silently drift apart.
    assert_eq!(COPILOT_AUTOPILOT_CONFIRM_KEYS, b"\x1b[I\r");
    assert!(COPILOT_AUTOPILOT_CONFIRM_KEYS.ends_with(b"\r"),
        "the selection key is Enter (menu initialIndex 0 = Enable all permissions)");
    assert_eq!(COPILOT_AUTOPILOT_CONFIRM_KEYS, submit_sequence("copilot"),
        "the autopilot confirm reuses copilot's focus-in+Enter transport");
}

#[test]
fn terminal_query_replies_are_not_read_as_human_input() {
    // #179 root cause: a fresh copilot pane queries the terminal's colors and
    // version at boot (`ESC]10;?`, `ESC]11;?`, `ESC]4;n;?`, `ESC[>q`); the
    // webview's xterm auto-answers, and those answers reach `classify_human_input`
    // through `write_pty` exactly like a keystroke. Their bodies are printable, so
    // when the classifier only skipped CSI they were read as a human's line —
    // wedging `input_pending` true and stalling the kickoff paste in the #111
    // box-clear hold until it aborted ("prompt never delivered"). A terminal
    // reply must classify Neutral (it changes no box occupancy), never Content.

    // OSC 11 (background color) reply — BEL-terminated, as xterm sends it.
    assert_eq!(classify_human_input("\x1b]11;rgb:0d0d/1111/1717\x07"), HumanInput::Neutral,
        "an OSC color-query reply is a terminal answer, not typed input");
    // OSC 10 (foreground) reply — ST-terminated (ESC \) form.
    assert_eq!(classify_human_input("\x1b]10;rgb:f0f6/f0f6/fcfc\x1b\\"), HumanInput::Neutral);
    // OSC 4 palette-entry reply.
    assert_eq!(classify_human_input("\x1b]4;1;rgb:ffff/0000/0000\x07"), HumanInput::Neutral);
    // DCS reply to XTVERSION (`ESC[>q`) — `ESC P > | xterm(...) ESC \`.
    assert_eq!(classify_human_input("\x1bP>|xterm(370)\x1b\\"), HumanInput::Neutral,
        "a DCS version reply is a terminal answer, not typed input");
    // Several batched into one write (xterm can coalesce replies) — still Neutral.
    assert_eq!(
        classify_human_input("\x1b]10;rgb:f0f6/f0f6/fcfc\x07\x1b]11;rgb:0d0d/1111/1717\x07"),
        HumanInput::Neutral,
    );
    // A CSI DA/DSR reply was already Neutral — keep it that way.
    assert_eq!(classify_human_input("\x1b[?64;1;2;6;9;15;18;21;22c"), HumanInput::Neutral);
    assert_eq!(classify_human_input("\x1b[24;80R"), HumanInput::Neutral);

    // Guardrail: a real typed line that merely *follows* a query reply in the same
    // write must still register as Content — skipping the reply must not swallow
    // the human's text after it.
    assert_eq!(classify_human_input("\x1b]11;rgb:0d0d/1111/1717\x07hello"), HumanInput::Content,
        "typed text after a query reply is still a human's unsubmitted line");
}

/// Split a shell command line into argv, honoring the two quotings
/// `build_agent_command` emits. Double quotes wrap paths and tool patterns
/// (`--add-dir "C:/a b"`, `"Bash(git *)"`, `@"C:/x"` → `@C:/x`); single quotes
/// wrap the `--agents` JSON payload, whose body is full of double quotes
/// (#222) — which is exactly why that one is single-quoted, in both PowerShell
/// and POSIX sh.
pub(crate) fn shell_tokenize(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false; // distinguishes "" (empty token) from whitespace
    for c in line.chars() {
        match c {
            '"' | '\'' if quote.is_none() => {
                quote = Some(c);
                started = true;
            }
            _ if quote == Some(c) => {
                quote = None;
                started = true;
            }
            ' ' | '\t' if quote.is_none() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            _ => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(cur);
    }
    out
}

// ── #267 stage 2: gemini as a reviewer-capable orchestration CLI ───────────

/// #267 stage 2. `SUPPORTED_CLIS` is the gate every other layer keys off — the
/// workflow parser (`parse_workflow`), the spawn guardrail (`spawn_agent_ex`)
/// and the launcher roster all consult it — so "a workflow.yml can declare a
/// gemini-backed reviewer" is, first, this membership.
///
/// Stage 1 (PR #355) shipped the docs/template nudge to run one reviewer on a
/// different CLI than the worker; with only claude and copilot in this list,
/// that nudge could only ever buy a *second Claude-family opinion*. Gemini is
/// the first genuinely different model family loomux can spawn.
#[test]
fn gemini_is_a_supported_orchestration_cli() {
    assert!(
        SUPPORTED_CLIS.contains(&"gemini"),
        "#267 stage 2: gemini must be a spawnable orchestration CLI so a workflow.yml can \
         declare a gemini-backed reviewer — SUPPORTED_CLIS is {SUPPORTED_CLIS:?}"
    );
}

/// The capability table is the *reason* a CLI is or isn't in `SUPPORTED_CLIS`,
/// so the two must not drift: a CLI marked `orchestration` with no spawn
/// adapter would panic somewhere downstream, and one with an adapter but no row
/// would have no recorded containment ceiling — i.e. `cli_can_host` would wave
/// it through for every class, which is exactly the fail-open direction #462's
/// guarantee cannot survive.
#[test]
fn supported_clis_match_the_capability_table() {
    let from_table: Vec<&str> =
        CLI_CAPS.iter().filter(|c| c.orchestration).map(|c| c.cli).collect();
    assert_eq!(
        from_table,
        SUPPORTED_CLIS.to_vec(),
        "CLI_CAPS' orchestration rows and SUPPORTED_CLIS describe the same set, in the same order"
    );
    for cli in SUPPORTED_CLIS {
        assert!(cli_caps(cli).is_some(), "{cli} is spawnable but has no capability row");
    }
}

/// Every agent CLI gets the same MCP identity, in its own spelling. Gemini's is
/// the `mcpServers` settings key with `httpUrl` + `headers` — there is no
/// `--mcp-config` equivalent flag, which is the whole reason its config travels
/// by environment variable.
#[test]
fn a_gemini_agent_reaches_the_same_loomux_mcp_server_every_other_cli_does() {
    let settings: Value =
        serde_json::from_str(&gemini_settings_json(5123, "tok-abc", Containment::NoEdits, None))
            .expect("valid JSON");
    let server = &settings["mcpServers"]["orrerix"];
    assert_eq!(
        server["httpUrl"].as_str(),
        Some("http://127.0.0.1:5123/mcp"),
        "gemini must be pointed at THIS loomux instance's port: {settings}"
    );
    assert_eq!(
        server["headers"]["X-Orrerix-Agent"].as_str(),
        Some("tok-abc"),
        "the per-agent token is what makes `review_verdict` attributable: {settings}"
    );
}

/// The settings file only reaches gemini if the pane is spawned with the
/// environment variable naming it — that env entry IS gemini's MCP delivery,
/// so its absence would be a reviewer with no `review_verdict` at all.
#[test]
fn a_gemini_panes_env_carries_its_settings_path_and_no_other_clis_does() {
    let cfg = Path::new("C:/data/group/configs/rev-1.json");
    assert_eq!(
        cli_extra_env("gemini", cfg, "tok-abc"),
        vec![(
            "GEMINI_CLI_SYSTEM_SETTINGS_PATH".to_string(),
            "C:/data/group/configs/rev-1.json".to_string()
        )]
    );
    // gemini's env names a PATH and never a token — asserted explicitly,
    // because the codex arm below put a secret into this function's output and
    // "no other CLI's env carries one" is now a property worth stating rather
    // than an obvious one.
    assert!(
        !cli_extra_env("gemini", cfg, "tok-abc").iter().any(|(_, v)| v.contains("tok-abc")),
        "gemini's settings file carries its own token; the pane env must not"
    );
    // `codex` was in this list until #2515 C1, as a member of the class
    // "delivers its MCP config on argv, so it needs no env". It has left that
    // class: its config is SELECTED on argv (`-p`) and its token rides the
    // environment. Per CLAUDE.md the specimen is relocated rather than the
    // assertion relaxed — the loop below keeps the witnesses that are still
    // inside the class, and codex gets its own assertions.
    for other in ["claude", "copilot", ""] {
        assert!(
            cli_extra_env(other, cfg, "tok-abc").is_empty(),
            "{other} names its config on argv and carries nothing in the pane environment"
        );
    }
    // pi is deliberately NOT in that loop, and was not before #2515 C1
    // either: it gets exactly one variable, and the point is that the
    // variable is not IDENTITY. Asserted rather than omitted, so "pi's env
    // carries no token" is a checked claim rather than an absence.
    let pi = cli_extra_env("pi", cfg, "tok-abc");
    assert_eq!(pi.len(), 1, "pi gets the boot-time version-check skip and nothing else: {pi:?}");
    assert!(
        !pi.iter().any(|(_, v)| v.contains("tok-abc")),
        "pi names its config on argv — its one variable must not carry the token: {pi:?}"
    );
}

/// A codex GROUP pane's token rides the environment, and the variable is the
/// one its profile names (#2515 C1).
///
/// Two halves, and the second is the one with teeth. The profile written by
/// `write_codex_profile` says `env_http_headers = { … = "ORRERIX_AGENT_TOKEN" }`
/// and holds no token; this function is what puts the value there. If the two
/// spellings drift, nothing fails at spawn — the pane boots, connects with no
/// auth header, and every tool call is refused, which reads to an agent as the
/// orchestration tools being broken.
#[test]
fn a_codex_panes_env_carries_its_token_under_the_name_its_profile_expects() {
    let cfg = Path::new("C:/Users/x/.codex/orrerix-w-3.config.toml");
    assert_eq!(
        cli_extra_env("codex", cfg, "tok-abc"),
        vec![("ORRERIX_AGENT_TOKEN".to_string(), "tok-abc".to_string())]
    );
    // The name is derived from the brand prefix rather than hard-coded twice —
    // the pairing `CODEX_TOKEN_ENV`'s doc claims.
    assert_eq!(
        cli_extra_env("codex", cfg, "tok-abc")[0].0,
        format!("{}AGENT_TOKEN", brand::ENV_PREFIX)
    );
    // The profile's own spelling of that variable, asserted against the same
    // expression — this is the drift the test exists for.
    let profile = codex_profile_toml(
        7777,
        CodexMcpAuth::EnvVar("ORRERIX_AGENT_TOKEN"),
        Path::new("C:/repo"),
        true,
        "",
        None,
        &CodexGitAccess::default(),
    );
    assert!(
        profile.contains(&format!("\"{}AGENT_TOKEN\"", brand::ENV_PREFIX)),
        "the profile must name the variable this function sets:\n{profile}"
    );
    // The path is NOT in the env: codex's config reaches it by `-p <name>` on
    // argv, so a variable naming the file would be a second, unread channel.
    assert!(
        !cli_extra_env("codex", cfg, "tok-abc").iter().any(|(_, v)| v.contains(".config.toml")),
        "codex's config is selected on argv, not named by an environment variable"
    );
    // No token, no variable. `solo_prepare`'s no-seam path mints none, and an
    // empty variable would leave the pane presenting a blank auth header —
    // which the server refuses in a way that reads like a bug rather than an
    // absence.
    assert!(cli_extra_env("codex", cfg, "").is_empty());
}

// ── OpenCode (#722 slice A) ────────────────────────────────────────────────
//
// Every assertion below is written against the BEHAVIOR the adapter must
// have, not its internals, so each one compiles — and fails — on the tree
// that predates the adapter. That is the red half of this slice's
// red-before-green evidence; the white-box pins on the generated config
// document (`opencode_config_json`) sit further down and can only exist once
// the function does.

/// The body of a `"bash": { … }` object as it is EMITTED, one per occurrence.
/// A bash object's values are all scalars, so the next `}` closes it.
///
/// The needle carries the space `to_string_pretty` emits, so a switch to the
/// compact serializer would make this return nothing — and a caller that only
/// loops over the result would then assert nothing at all while staying green.
/// Every caller must therefore assert the COUNT before looping; see the one
/// below.
fn emitted_bash_objects(doc: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = doc;
    while let Some(i) = rest.find("\"bash\": {") {
        let body = &rest[i + "\"bash\": {".len()..];
        let end = body.find('}').expect("an unterminated bash object");
        out.push(body[..end].to_string());
        rest = &body[end..];
    }
    out
}

/// **Rule order is the containment.** opencode evaluates permission rules by
/// taking the LAST one that matches — matching by wildcard on the permission
/// KEY as well as on the pattern — and it emits them in the order the config
/// document spells them. Two ways that turns a denial into nothing, both
/// pinned here:
///
/// - a `"*"` KEY (not pattern) sitting after the specific denials matches
///   every permission and silently re-allows them;
/// - a `"git *": "allow"` sitting after `"git commit*": "deny"` re-allows the
///   commit.
#[test]
fn an_opencode_denial_is_never_emitted_before_something_that_re_allows_it() {
    for unattended in [false, true] {
        let doc = loomux_lib::orchestration::opencode_config_json(
            5123,
            "tok-abc",
            Containment::ReadOnly,
            unattended,
            Some(("loomux-g-plan", Path::new("C:/g/configs/loomux-g-plan.md"))),
        );
        let cfg: Value = serde_json::from_str(&doc).expect("the generated document must be JSON");

        for (what, perm) in
            [("global", &cfg["permission"]), ("agent", &cfg["agent"]["loomux-g-plan"]["permission"])]
        {
            let keys: Vec<&String> =
                perm.as_object().expect("a permission object").keys().collect();
            assert!(
                !keys.iter().any(|k| k.as_str() == "*"),
                "the {what} permission block must never carry a `*` KEY — it matches every \
                 permission, and one emitted after the denials re-allows them: {keys:?}"
            );
        }

        let objects = emitted_bash_objects(&doc);
        // Without this the loop below can go VACUOUS and stay green: the
        // helper's needle carries the space `to_string_pretty` emits, so a
        // switch to the compact serializer would return an empty vec and
        // silently retire the whole rule-order pin. A ReadOnly pane with an
        // agent entry emits exactly two — the global posture and the
        // agent-level denials.
        assert_eq!(
            objects.len(),
            2,
            "expected the global and agent-level bash objects; a count of 0 means the helper's \
             needle stopped matching, not that the document stopped carrying them: {doc}"
        );
        for body in objects {
            let deny = body
                .find("\"deny\"")
                .unwrap_or_else(|| panic!("a ReadOnly pane denies git mutation: {body}"));
            for allow in body.match_indices("\"allow\"") {
                assert!(
                    allow.0 < deny,
                    "every allow must be emitted BEFORE the first deny — last match wins, so an \
                     allow after a deny silently reopens it: {body}"
                );
            }
        }
    }
}

/// The two postures, and the one property that separates them: an attended
/// pane must ASK, because opencode's own default is to allow everything —
/// louder than any other CLI loomux spawns, where the default is restrictive
/// and loomux widens it.
#[test]
fn an_attended_opencode_pane_narrows_the_clis_allow_everything_default() {
    use loomux_lib::orchestration::opencode_permission_json;

    let attended = opencode_permission_json(Containment::None, false);
    assert_eq!(attended["edit"], json!("ask"), "{attended}");
    assert_eq!(attended["bash"]["*"], json!("ask"), "{attended}");
    for pat in ["git *", "gh *"] {
        assert_eq!(
            attended["bash"][pat], json!("allow"),
            "the branch→commit→PR flow is pre-approved so a human isn't stopped at every \
             step: {attended}"
        );
    }

    let unattended = opencode_permission_json(Containment::None, true);
    assert_eq!(unattended["edit"], json!("allow"), "{unattended}");
    assert_eq!(unattended["bash"]["*"], json!("allow"), "{unattended}");

    // Both postures reach outside the worktree: the pane's own role
    // instructions live under the group's state dir, and this key defaults to
    // `ask`, so without it an unattended pane would stall on its own contract.
    for posture in [&attended, &unattended] {
        assert_eq!(posture["external_directory"], json!("allow"), "{posture}");
    }

    // `question` follows the HUMAN, not containment. opencode's defaults deny
    // it and only its built-in `build` agent re-allows it, so a loomux pane —
    // which always runs a config-declared agent — would otherwise answer an
    // attended worker's "should I do X?" with a permission error instead of a
    // question. Unattended it must stay denied: nobody is there to answer, and
    // a question with no answer is a stall.
    assert_eq!(attended["question"], json!("allow"), "{attended}");
    assert_eq!(unattended["question"], json!("deny"), "{unattended}");

    // Containment overrides the posture in the one direction that matters, and
    // never the other way: a contained pane denies regardless of `unattended`.
    for unattended in [false, true] {
        assert_eq!(
            opencode_permission_json(Containment::NoEdits, unattended)["edit"],
            json!("deny")
        );
        assert_eq!(
            opencode_permission_json(Containment::ReadOnly, unattended)["bash"]["git push*"],
            json!("deny")
        );
        // A reviewer keeps git: only the ReadOnly tier loses commit/push.
        assert_eq!(
            opencode_permission_json(Containment::NoEdits, unattended)["bash"]["git push*"],
            Value::Null
        );
    }
}

/// The env mapping, asserted without a spawn — including the one entry that is
/// conditional, and the one that must never be relative.
#[test]
fn opencode_pane_env_carries_the_document_the_override_and_the_group_database() {
    use loomux_lib::orchestration::opencode_pane_env;

    let db = Path::new("C:/state/groups/g-1/opencode/opencode.db");
    let env: HashMap<String, String> =
        opencode_pane_env("{\"share\":\"disabled\"}", Containment::None, false, db)
            .into_iter()
            .collect();
    assert_eq!(env["OPENCODE_CONFIG_CONTENT"], "{\"share\":\"disabled\"}");
    assert_eq!(env["OPENCODE_DISABLE_AUTOUPDATE"], "1");
    assert_eq!(
        env["OPENCODE_DB"], "C:/state/groups/g-1/opencode/opencode.db",
        "forward slashes, and absolute — a relative value resolves under the CLI's own data \
         root, i.e. NOT under the group dir"
    );
    // The permission override is the layer that survives an --agent resolution
    // failure, so it ships on every pane, contained or not.
    assert!(env.contains_key("OPENCODE_PERMISSION"), "{env:?}");
    assert!(
        !env.contains_key("OPENCODE_DISABLE_PROJECT_CONFIG"),
        "an uncontained pane keeps the repo's own opencode config: {env:?}"
    );

    for c in [Containment::NoEdits, Containment::ReadOnly] {
        let env: HashMap<String, String> = opencode_pane_env("{}", c, true, db).into_iter().collect();
        assert_eq!(
            env["OPENCODE_DISABLE_PROJECT_CONFIG"], "1",
            "a contained pane does not load the repo's config at all, so the repo cannot \
             contribute a rule to the permission merge: {env:?}"
        );
    }
}

#[test]
fn shell_tokenize_handles_quotes_and_at_marker() {
    assert_eq!(
        shell_tokenize(r#"claude --add-dir "C:/a b" --allowedTools "Bash(git *)""#),
        vec!["claude", "--add-dir", "C:/a b", "--allowedTools", "Bash(git *)"]
    );
    assert_eq!(
        shell_tokenize(r#"copilot --additional-mcp-config "@C:/x/cfg.json""#),
        vec!["copilot", "--additional-mcp-config", "@C:/x/cfg.json"]
    );
}

#[test]
fn copilot_mcp_config_includes_tools_allowlist() {
    let (reg, _d) = test_registry();
    let mut rails = rails();
    rails.agent_cli = "copilot".into();
    let g = reg.create_group("C:/tmp/copilot-repo", rails).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let cfg = fs::read_to_string(
        reg.state_root().join(g.id.as_str()).join("configs").join(format!("{}.json", w.id)),
    )
    .unwrap();
    assert!(cfg.contains("\"tools\""), "copilot expects a tools allowlist in the server entry");
    assert!(cfg.contains(&w.token));
    // #417: copilot has no PreCompact-equivalent hook (confirmed absent
    // upstream) — it stays on the pre-existing inference tier, never faked.
    assert!(!cfg.contains("\"hooks\""), "copilot must not get a hooks block it can't use: {cfg}");
}

pub(crate) fn copilot_rails() -> Guardrails {
    let mut r = rails();
    r.agent_cli = "copilot".into();
    r
}

#[test]
fn copilot_agents_spawn_without_a_preassigned_session() {
    // Copilot has no `--session-id`; a fresh copilot pane starts untracked
    // and is associated later once its session-state appears on disk.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/copilot-repo", copilot_rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    assert!(w.session_id.is_none(), "copilot cannot pre-assign a session id");
}

/// #1563 slice C2: an opencode store left mid-flight by a **killed** process —
/// the crash the human was actually recovering from — must still resolve its
/// orchestrator's session.
///
/// **The fixture is the artifacts, not a flag.** A hard kill leaves three
/// files: the main database holding whatever was last checkpointed, a `-wal`
/// holding everything committed since, and a `-shm` wal-index nobody got to
/// remove. They are built here by copying a live store's three files out from
/// under an OPEN connection and then letting that connection close the
/// *original* — so the copy has a dirty WAL and no living handle anywhere,
/// which is what `TerminateProcess` leaves and what a clean quit never does.
/// (One honest limit: the `-shm` copied this way is coherent, where a real
/// kill can leave a torn one. That is the easier case, and it is the one whose
/// success is claimed below — a torn index forces SQLite's recovery path, which
/// no test can produce deterministically.)
///
/// **The finding this test records rather than fixes.**
/// `opencodedb::open_readonly` falls back to an `immutable=1` open when the
/// plain read-only open fails, and an immutable connection reads the main
/// database file ALONE — it never consults the WAL. The last two assertions
/// prove that is not theoretical on this very store: the fallback returns
/// `Ok(None)` for a session plainly in it, with a positive control (the
/// checkpointed row it CAN see) so the miss cannot be mistaken for a store it
/// simply failed to open. Nothing in the two live arms engages that fallback,
/// because a read-only open succeeds against both artifact sets — so the
/// blindness is real and not reachable *from these fixtures*, which is why it
/// is recorded rather than papered over by rigging the fixture around it. The
/// fix, if a reachable case is ever found, is a `-shm`/`-wal` presence check
/// before falling back; see `docs/design/opencode.md`, Session identification.
#[test]
fn an_opencode_store_left_by_a_killed_process_still_resolves_the_session() {
    use loomux_lib::opencodedb;
    use loomux_lib::orchestration::session_cwd_in_store;
    let scratch = scratch_dir("opencode-killed-store");
    let live = scratch.join("live").join("opencode.db");
    let killed = scratch.join("killed").join("opencode.db");
    let swept = scratch.join("swept").join("opencode.db");
    // Written before the crash and checkpointed into the main file.
    let checkpointed = "ses_03bd2d53dffeiBvu9PvuCPjxT7";
    // Committed after it and never checkpointed — the orchestrator's own.
    let in_wal = "ses_1508a391dffext5Xb0UUF2UDjk";

    {
        let conn = open_opencode_store(&live);
        conn.execute_batch(OPENCODE_SESSION_DDL).unwrap();
        insert_opencode_session(&conn, checkpointed, "C:/Projects/loomux");
        // Everything so far lands in the main database file...
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0)).unwrap();
        // ...and everything after it stays in the -wal, which is the state a
        // kill freezes. (Autocheckpoint would not have fired on one row at its
        // 1000-page default either; off is the claim, not the coincidence.)
        conn.execute_batch("PRAGMA wal_autocheckpoint=0").unwrap();
        insert_opencode_session(&conn, in_wal, "C:/Projects/loomux-worktrees/test/x");
        for suffix in ["", "-wal", "-shm"] {
            let from = sqlite_sidecar(&live, suffix);
            if from.is_file() {
                copy_sqlite_file(&from, &sqlite_sidecar(&killed, suffix));
            }
        }
        // The same store as a reboot or a sweeper leaves it: the -shm is
        // regenerable and routinely goes missing, the -wal is not.
        for suffix in ["", "-wal"] {
            copy_sqlite_file(&sqlite_sidecar(&live, suffix), &sqlite_sidecar(&swept, suffix));
        }
    } // the LIVE store closes cleanly here — the two copies never did

    // The fixture really did leave a dirty WAL behind. Without this, every
    // assertion below would pass just as well against a store that quietly
    // checkpointed, i.e. against no crash at all.
    let wal = sqlite_sidecar(&killed, "-wal");
    assert!(wal.is_file(), "a killed store keeps its -wal: {}", wal.display());
    assert!(
        wal.metadata().unwrap().len() > 0,
        "an empty -wal holds no uncheckpointed row and would make this test vacuous"
    );
    assert!(
        sqlite_sidecar(&killed, "-shm").is_file(),
        "and the -shm index the dead process never got to remove"
    );

    // ARM 1 — the whole kill artifact set, which is what a resume actually
    // meets. `open_readonly` is deliberately NOT immutable precisely so this
    // works: a read-only connection consults the WAL and sees the last
    // committed state.
    assert_eq!(
        session_cwd_in_store("opencode", in_wal, Some(&killed), None).unwrap().as_deref(),
        Some("C:/Projects/loomux-worktrees/test/x"),
        "a session committed but never checkpointed must still resolve, or every orchestrator \
         whose app was killed comes back unresumable"
    );

    // ARM 2 — the same store after the -shm was swept. SQLite recreates the
    // wal-index from the -wal given write access to the directory, so the row
    // survives this too: the read-only flag is about the DATABASE, not the
    // sidecars.
    assert_eq!(
        session_cwd_in_store("opencode", in_wal, Some(&swept), None).unwrap().as_deref(),
        Some("C:/Projects/loomux-worktrees/test/x"),
        "a missing -shm is regenerated, not a lost session"
    );

    // ARM 3 — what the immutable fallback would cost if it ever engaged here.
    let conn = opencodedb::open_immutable(&killed).expect("an immutable open of a real store");
    assert_eq!(
        opencodedb::session_directory_on(&conn, checkpointed).unwrap().as_deref(),
        Some("C:/Projects/loomux"),
        "positive control: this connection DID open the store and can read what was \
         checkpointed — the miss below is not a failed open"
    );
    assert_eq!(
        opencodedb::session_directory_on(&conn, in_wal).unwrap(),
        None,
        "and it silently loses everything the dead process committed but never checkpointed. \
         `open_readonly`'s immutable fallback is blind to exactly the rows a crash leaves in \
         the -wal — recorded here (#1563 C2), not fixed, because nothing on these fixtures \
         reaches it: see docs/design/opencode.md, Session identification"
    );
    drop(conn);
    let _ = fs::remove_dir_all(&scratch);
}

// ── Single-pane autopilot as an argv (#3951) ───────────────────────────────

#[test]
fn single_pane_autopilot_argv_is_the_flag_string_one_word_per_element() {
    use loomux_lib::orchestration::{single_pane_autopilot_argv, split_flag_words};

    // claude carries the one quoted pair in the table: each quoted run is ONE
    // word, with the quotes gone, so a caller that quotes per word does not
    // double-quote it.
    assert_eq!(
        single_pane_autopilot_argv("claude"),
        vec!["--permission-mode", "auto", "--allowedTools", "Bash(git *)", "Bash(gh *)"],
    );
    // Same atoms as the string form: no CLI may disagree with it.
    for cli in ["claude", "copilot", "hermes", "ante", "gemini", "opencode", "pi", "codex", "agy", "custom", ""] {
        assert_eq!(
            single_pane_autopilot_argv(cli),
            split_flag_words(&single_pane_autopilot_flags(cli)),
            "{cli:?}: the argv form is the string form split, nothing else"
        );
        assert!(
            single_pane_autopilot_argv(cli).iter().all(|w| !w.contains('"')),
            "{cli:?}: no word keeps a shell quote"
        );
    }
    // Positive control for the loop above: it must have met a non-empty row,
    // and an empty one.
    assert!(!single_pane_autopilot_argv("copilot").is_empty());
    assert!(single_pane_autopilot_argv("pi").is_empty());
    assert!(single_pane_autopilot_argv("codex").is_empty());
}

#[test]
fn split_flag_words_handles_quotes_and_runs_of_space() {
    use loomux_lib::orchestration::split_flag_words;
    assert_eq!(split_flag_words(""), Vec::<String>::new());
    assert_eq!(split_flag_words("  --a   b  "), vec!["--a", "b"]);
    assert_eq!(split_flag_words("--x \"p q\" r"), vec!["--x", "p q", "r"]);
    assert_eq!(split_flag_words("a \"\" b"), vec!["a", "", "b"], "a quoted empty string is a word");
}
