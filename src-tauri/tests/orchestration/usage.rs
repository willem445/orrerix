//! Workflow selection at launch, the usage series, tuning fingerprints and bounded reads.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ── #1689 slice D1: the launcher pins WHICH workflow a group runs ───────────

// ===================================================================
// #2011 slice B — the persisted usage series, its sampler, its read
// command and the tuning fingerprint behind the marks.
// ===================================================================

/// Write a Claude transcript for `sid` under `proj`, with those token counts.
fn write_claude_transcript(proj: &Path, sid: &str, input: u64, output: u64) {
    let encoded = proj.join("C--tmp-repo");
    fs::create_dir_all(&encoded).unwrap();
    let text = format!(
        "{}\n{}\n",
        json!({"type":"user","message":{"content":"hi"}}),
        json!({"type":"assistant","message":{"id":format!("m{input}-{output}"),
            "model":"claude-opus-4-8",
            "usage":{"input_tokens":input,"output_tokens":output,
                     "cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}),
    );
    fs::write(encoded.join(format!("{sid}.jsonl")), text).unwrap();
}

/// Append one Claude assistant line for `sid` under `proj`, on `model`.
///
/// Appends rather than rewrites: the usage tick reads through a byte cursor,
/// and an append is the shape a live transcript actually takes.
fn append_claude_turn(proj: &Path, sid: &str, id: &str, model: &str, input: u64, output: u64) {
    use std::io::Write;
    let encoded = proj.join("C--tmp-repo");
    fs::create_dir_all(&encoded).unwrap();
    let line = json!({"type":"assistant","message":{"id":id,"model":model,
        "usage":{"input_tokens":input,"output_tokens":output,
                 "cache_creation_input_tokens":0,"cache_read_input_tokens":0}}});
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(encoded.join(format!("{sid}.jsonl")))
        .unwrap();
    writeln!(f, "{line}").unwrap();
}

// ---------- the statusline cost figure ----------

#[test]
fn parse_session_cost_reads_the_lowest_statusline_dollar() {
    // Typical Claude statusline at the bottom of the pane.
    let pane = "some agent output\n$ ran a command\nmodel: sonnet · $0.42 · 12k tokens";
    assert_eq!(parse_session_cost(pane), Some(0.42));
    // Thousands separators tolerated; bottom-most render wins.
    assert_eq!(parse_session_cost("cost $1.00\ntotal $1,234.56 session"), Some(1234.56));
    // A bare "$" or "$." with no digits is not a cost.
    assert_eq!(parse_session_cost("price: $ TBD\nsee $.foo"), None);
    // No dollar figure at all.
    assert_eq!(parse_session_cost("just some\noutput lines"), None);
    // Whole-dollar amount.
    assert_eq!(parse_session_cost("session cost $3"), Some(3.0));
}
