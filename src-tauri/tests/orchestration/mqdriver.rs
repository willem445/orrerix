//! The per-CLI model-knob capability rows, the polled group-usage memo and concurrent solo adoption.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ─────────── the per-CLI model-knob capability rows (#687) ────────────

/// The capability table's #687 rows are the single source of truth the parser,
/// `clamped()` and the launcher all read, so its own invariants are worth
/// pinning: every row's values come from loomux's closed vocabulary, and every
/// row — including the ones with NO values — carries a reason.
///
/// The empty-with-a-reason rule is the one that matters. A CLI whose knob
/// loomux cannot deliver renders disabled in the launcher and refused by the
/// parser, and both surfaces quote this note. A row with an empty note would
/// degrade the honest "copilot reads effortLevel from ~/.copilot/settings.json"
/// into a bare "unsupported", which reads as loomux having forgotten.
#[test]
fn every_cli_row_explains_both_knobs() {
    for row in CLI_CAPS {
        for v in row.effort_levels {
            assert!(
                EFFORT_LEVELS.contains(v),
                "{}'s effort_levels names {v:?}, which is not in loomux's vocabulary",
                row.cli
            );
        }
        for v in row.context_variants {
            assert!(
                CONTEXT_VARIANTS.contains(v),
                "{}'s context_variants names {v:?}, which is not in loomux's vocabulary",
                row.cli
            );
        }
        assert!(!row.effort_note.is_empty(), "{} must say why its effort set is what it is", row.cli);
        assert!(!row.context_note.is_empty(), "{} must say why its context set is what it is", row.cli);
    }
    // The vendor facts this round rests on, asserted rather than assumed.
    //
    // EFFORT and CONTEXT are no longer the same list of CLIs, and that split is
    // the point of asserting them separately rather than as "only claude has a
    // seam": pi's --thinking is a session-scoped flag over a SUPERSET of
    // loomux's five levels (#2126), so two CLIs can set effort, while claude is
    // still alone on context because the [1m] suffix has no analogue anywhere
    // else.
    //
    // codex joins them with #2515 C1, and it is the one whose seam is NOT a
    // flag: `model_reasoning_effort` is a key in the profile file loomux
    // generates and selects with `-p`. The set is still all five, because
    // `ReasoningEffort::from_str` at the pinned tag maps `"max" => Max`
    // alongside `none`/`minimal`/`ultra`/`persistent` and a `Custom(String)`
    // catch-all — a strict superset of loomux's vocabulary. #2515's slice plan
    // claimed the opposite ("loomux's `max` is not deliverable"); the
    // correction is recorded on the issue, and this is where it is pinned, so
    // narrowing the row back has to argue with a test rather than with prose.
    for cli in ["claude", "pi", "codex"] {
        assert_eq!(
            cli_caps(cli).unwrap().effort_levels,
            EFFORT_LEVELS,
            "{cli} can be given every level loomux can ask for"
        );
    }
    assert_eq!(cli_caps("claude").unwrap().context_variants, CONTEXT_VARIANTS);
    for cli in ["copilot", "gemini", "opencode", "pi", "codex"] {
        assert!(
            cli_caps(cli).unwrap().context_variants.is_empty(),
            "{cli}'s context window is model-determined, not loomux-settable"
        );
    }
    for cli in ["copilot", "gemini", "opencode"] {
        assert!(
            cli_caps(cli).unwrap().effort_levels.is_empty(),
            "{cli} has no flag/env seam for effort"
        );
    }
}

/// `agent_cli_knobs`' wire shape (#687), which the launcher's selector reads to
/// decide enabled-vs-disabled-with-a-reason. Asserted on the pure body so no
/// tauri runtime is needed.
#[test]
fn agent_cli_knobs_reports_the_capability_row_verbatim() {
    let claude = cli_knobs_json("claude");
    assert_eq!(claude["known"], true);
    assert_eq!(claude["effort"]["values"], json!(["low", "medium", "high", "xhigh", "max"]));
    assert_eq!(claude["context"]["values"], json!(["1m"]));
    assert_eq!(claude["effort"]["note"], cli_caps("claude").unwrap().effort_note);

    // An unsupported knob is an EMPTY value set plus a non-empty reason — the
    // shape the launcher needs to render "disabled, because <vendor fact>"
    // instead of hiding the control.
    let copilot = cli_knobs_json("copilot");
    assert_eq!(copilot["known"], true);
    assert_eq!(copilot["effort"]["values"], json!([]));
    assert!(copilot["effort"]["note"].as_str().unwrap().contains("settings.json"));
    assert_eq!(copilot["context"]["values"], json!([]));
    assert!(!copilot["context"]["note"].as_str().unwrap().is_empty());

    // A CLI loomux has never evaluated: every knob off, and it says so rather
    // than pretending the claude answer applies.
    let unknown = cli_knobs_json("totally-unknown-cli");
    assert_eq!(unknown["known"], false);
    assert_eq!(unknown["effort"]["values"], json!([]));
    assert_eq!(unknown["context"]["values"], json!([]));
}

// ---------------------------------------------------------------------------
// #743 S4 — the poll path: memoised hot reads, and the polled commands moving
// off the webview main thread. The census (#743 parts 1-2) ranked these as the
// app's #1 GUI-thread duty cycle while a human types.
// ---------------------------------------------------------------------------

/// Fixture: a claude session transcript under `<projects>/<encoded-cwd>/`, the
/// shape `compute_usage_snapshot`'s primary source reads.
fn write_usage_transcript(dir: &Path, sid: &str, input: u64, output: u64) {
    fs::create_dir_all(dir).unwrap();
    let text = format!(
        "{}\n{}\n",
        json!({"type":"user","message":{"content":"hi"}}),
        json!({"type":"assistant","message":{"id":"m1","model":"claude-opus-4-8",
            "usage":{"input_tokens":input,"output_tokens":output,
                     "cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}),
    );
    fs::write(dir.join(format!("{sid}.jsonl")), text).unwrap();
}

// ---------------------------------------------------------------------------
// #762 (F2 of #743) — concurrency pins for the two behaviour changes the
// dispatch conversion required. Both exist because moving these command bodies
// off the webview thread removed an ACCIDENTAL mutual exclusion: one thread ran
// every command, so no two could interleave. These pin what replaced it.
// ---------------------------------------------------------------------------

