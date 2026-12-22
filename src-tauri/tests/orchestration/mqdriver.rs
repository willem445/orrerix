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

/// #743 S4b: `group_usage_live_within` is the heaviest thing on a cadence in
/// this app. Three callers asked for it inside the same ~2 s tick (group view,
/// tab bar, and `orch_autonomy`'s budget meter) until #1608 made the publisher
/// the only frontend-facing caller. Inside one window they must share ONE
/// computation; past it, the next caller recomputes.
#[test]
fn group_usage_serves_one_snapshot_per_window_and_recomputes_past_it() {
    let proj = tempfile::tempdir().unwrap();
    let (reg, _d) = test_registry();
    reg.set_claude_projects_dir(proj.path().to_path_buf());
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg
        .spawn_agent(&g.id, Role::Worker, "w", "task", false, None)
        .unwrap();
    let sid = w.session_id.clone().expect("a claude worker gets a session id");
    let encoded = proj.path().join("C--tmp-repo");
    write_usage_transcript(&encoded, &sid, 1000, 500);

    // Far longer than any real poll gap, so the window — not the clock — is
    // what the assertions are about.
    let window = Duration::from_secs(3600);

    assert_eq!(
        reg.group_usage_within(&g.id, window)["lifetime_tokens"].as_u64(),
        Some(1500),
        "the first read computes"
    );

    // The agent keeps working: the live answer is now 3000 tokens.
    write_usage_transcript(&encoded, &sid, 2000, 1000);

    assert_eq!(
        reg.group_usage_within(&g.id, window)["lifetime_tokens"].as_u64(),
        Some(1500),
        "#743 S4b: a second polled caller inside the window must be served the stored \
         snapshot — not a second per-live-agent transcript scan and usage-store merge"
    );
    assert_eq!(
        reg.group_usage_within(&g.id, Duration::ZERO)["lifetime_tokens"].as_u64(),
        Some(3000),
        "the window is a BOUND, not a cache: a zero window recomputes"
    );
    assert_eq!(
        reg.group_usage(&g.id)["lifetime_tokens"].as_u64(),
        Some(3000),
        "and the public `group_usage` keeps its uncached contract — the MCP tool, the \
         autonomy anchor, and the budget enforcer all still read live"
    );
}

/// #1239: the polled usage path now resumes a per-transcript cursor instead of
/// re-parsing the file, so the regression it could introduce is STALENESS — an
/// agent whose spend stops moving because the cursor never advances past what
/// it read first. `tests/usage_cursor.rs` pins the reader's own contract (work
/// bound, resets, partial lines); this pins the freshness of the answer
/// `group_usage` actually serves, which is what a human reads off the group
/// view.
#[test]
fn group_usage_stays_fresh_across_a_transcript_append() {
    let proj = tempfile::tempdir().unwrap();
    let (reg, _d) = test_registry();
    reg.set_claude_projects_dir(proj.path().to_path_buf());
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg
        .spawn_agent(&g.id, Role::Worker, "w", "task", false, None)
        .unwrap();
    let sid = w.session_id.clone().expect("a claude worker gets a session id");
    let encoded = proj.path().join("C--tmp-repo");
    write_usage_transcript(&encoded, &sid, 1000, 500);

    assert_eq!(
        reg.group_usage(&g.id)["lifetime_tokens"].as_u64(),
        Some(1500),
        "positive control: the first read finds and folds the transcript"
    );

    // The agent keeps working: one more assistant line APPENDED, exactly the
    // way Claude Code writes one — no rewrite of anything already there.
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(encoded.join(format!("{sid}.jsonl")))
        .unwrap();
    let next = json!({"type":"assistant","message":{"id":"m2","model":"claude-opus-4-8",
        "usage":{"input_tokens":30,"output_tokens":20,
                 "cache_creation_input_tokens":0,"cache_read_input_tokens":0}}});
    std::io::Write::write_all(&mut f, format!("{next}\n").as_bytes()).unwrap();
    drop(f);

    assert_eq!(
        reg.group_usage(&g.id)["lifetime_tokens"].as_u64(),
        Some(1550),
        "#1239: the appended line is folded onto the cursor. A cursor that never \
         advanced would still report 1500 here, and `upsert_usage_snapshot`'s \
         never-downgrade merge would then keep reporting it forever"
    );
}

/// #743 S4b: `mark_dead` captures an exiting agent's spend by writing
/// `usage.json` from OUTSIDE the usage computation, so it must drop the memo.
/// Without that, a killed agent keeps rendering as live in the group view until
/// the window expires.
#[test]
fn a_kill_snapshot_invalidates_the_polled_usage_memo() {
    let proj = tempfile::tempdir().unwrap();
    let (reg, _d) = test_registry();
    reg.set_claude_projects_dir(proj.path().to_path_buf());
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg
        .spawn_agent(&g.id, Role::Worker, "w", "task", false, None)
        .unwrap();
    let sid = w.session_id.clone().unwrap();
    write_usage_transcript(&proj.path().join("C--tmp-repo"), &sid, 1000, 500);

    let window = Duration::from_secs(3600);
    let is_live = |v: &serde_json::Value| -> bool {
        v["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == w.id.as_str())
            .expect("the worker has a usage row")["live"]
            == true
    };

    assert!(
        is_live(&reg.group_usage_within(&g.id, window)),
        "the worker is live"
    );

    reg.mark_dead(&w.id, Some(0));

    assert!(
        !is_live(&reg.group_usage_within(&g.id, window)),
        "#743 S4b: the kill's own usage write must invalidate the memo, so the very next \
         polled read reports the agent dead instead of serving a snapshot taken while it \
         was still live"
    );
}


// ---------------------------------------------------------------------------
// #762 (F2 of #743) — concurrency pins for the two behaviour changes the
// dispatch conversion required. Both exist because moving these command bodies
// off the webview thread removed an ACCIDENTAL mutual exclusion: one thread ran
// every command, so no two could interleave. These pin what replaced it.
// ---------------------------------------------------------------------------

/// `solo_adopt`'s idempotence-by-pty must survive two callers at once, not just
/// two in sequence (the sibling test above covers sequence).
///
/// Its check-then-insert — read `by_pty`, mint an id, insert — is two lock
/// acquisitions with a mint between them, and until #762 the webview thread was
/// the only thing that stopped a second Connect gesture landing inside that
/// window. The failure it would produce is the silent kind: TWO delivery-only
/// identities for one pane, with both calls returning an id that looks fine.
///
/// The fix is a vacant-entry claim on `by_pty`, so the assertion is exact
/// rather than statistical: however the two threads interleave, the registry
/// must hold exactly one Solo agent for this pty and both callers must be told
/// the same id.
#[test]
fn concurrent_solo_adopts_of_one_pty_mint_exactly_one_identity() {
    let (reg, _d) = test_registry();
    let reg = std::sync::Arc::new(reg);
    // Several ptys, each adopted twice at once: one round would pass by luck
    // roughly as often as the race loses.
    for pty in 2000u32..2040 {
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let reg = std::sync::Arc::clone(&reg);
                let barrier = std::sync::Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait(); // start both inside the window, not one after the other
                    reg.solo_adopt(pty, "already running", "C:/tmp/x", None, None).unwrap()
                })
            })
            .collect();
        let ids: Vec<String> = handles
            .into_iter()
            .map(|h| h.join().unwrap()["agent_id"].as_str().unwrap().to_string())
            .collect();

        assert_eq!(
            ids[0], ids[1],
            "pty {pty}: two concurrent adopts returned different agent ids, so one pane now has \
             two identities — the check-then-insert lost its race (#762)"
        );
    }

    // One `solo-adopt` audit line per pty, and no more. The loser of the claim
    // returns before it audits, so this counts WINNERS — the direct observable
    // for "exactly one identity was minted per pane".
    let adopted = audit_count(&reg, solo_group_id(), "solo-adopt");
    assert_eq!(
        adopted, 40,
        "expected one adoption per pty across 40 ptys, got {adopted} — a second identity for one \
         pane is exactly what the check-then-insert used to allow (#762)"
    );
}

