//! The merge queue's registry seam, guardrails, spawn expiry, max_agents, exit surfacing, identity durability and delivery-queue bookkeeping.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

#[test]
fn kickoff_readiness_waits_for_painted_and_quiet_cli() {
    let s = Duration::from_secs;
    let ms = Duration::from_millis;
    // A slow-booting CLI (no output yet) is not ready no matter the elapsed
    // time inside the window — this is the race that ate a reviewer kickoff.
    assert!(!cli_ready(0, s(5), s(5)));
    // Output present but still actively painting (not quiet) → not ready.
    assert!(!cli_ready(4096, ms(100), s(5)));
    // Too early to judge, even if output looks settled.
    assert!(!cli_ready(4096, s(1), ms(800)));
    // Painted + quiet + past the minimum wait → ready.
    assert!(cli_ready(4096, s(2), s(3)));
}


/// `rails()` with the advanced orchestrator ON — the toggle that puts a repo's
/// `.loomux/workflow.yml` in force at all. Plain `rails()` leaves it off, which
/// is the default and is exactly the third case the queue test exercises.
pub(crate) fn advanced_rails() -> Guardrails {
    Guardrails { advanced_orchestrator: true, ..rails() }
}

/// Write a repo dir whose `.loomux/workflow.yml` declares a merge queue.
pub(crate) fn repo_with_merge_queue(tag: &str, enabled: bool) -> std::path::PathBuf {
    let repo = scratch_dir(tag);
    fs::create_dir_all(repo.join(".loomux")).unwrap();
    // `version:` is REQUIRED (no serde default) and must equal
    // `workflow::SCHEMA_VERSION` — a file without it fails the parse, which is
    // how the first cut of this test ended up asserting presence against a
    // workflow that never loaded.
    fs::write(
        repo.join(".loomux").join("workflow.yml"),
        // A workflow needs at least one block to be valid, so the file carries a
        // minimal roster it does not otherwise use. The queue's own gating is on
        // `merge_queue.enabled`, not on the roster's shape.
        format!(
            "version: {}\n\
             blocks:\n  - id: w\n    name: Worker\n    kind: worker\n    cli: claude\n    model: sonnet\n\
             merge_queue:\n  enabled: {enabled}\n  max_batch: 3\n",
            workflow::SCHEMA_VERSION
        ),
    )
    .unwrap();
    // The fixture asserts its OWN validity. Without this, a malformed fixture
    // fails the caller's `contains(...)` assertion instead — which reads as "the
    // feature is broken" when the truth is "this file never loaded", and that is
    // exactly how the first cut of this test misdiagnosed a missing `version:`.
    let loaded = workflow::load_workflow(repo.to_str().unwrap());
    assert!(
        matches!(&loaded, Ok(Some(wf)) if wf.merge_queue.enabled == enabled),
        "fixture must parse with merge_queue.enabled={enabled}, got {loaded:?}"
    );
    repo
}

// ---------- registry: guardrails, isolation, persistence, audit ----------

// ---------- #106: timed-out spawns must not resurrect as zombie panes -------

// ---------- #56: adjustable max_agents on the fly ----------

#[test]
fn agent_config_carries_token_and_server_url() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo2", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let cfg = fs::read_to_string(
        reg.state_root().join(g.id.as_str()).join("configs").join(format!("{}.json", w.id)),
    )
    .unwrap();
    assert!(cfg.contains(&w.token), "config must carry the agent token");
    assert!(cfg.contains("127.0.0.1:45999/mcp"));
}

#[test]
fn token_resolution_and_group_isolation() {
    let (reg, _d) = test_registry();
    let ga = reg.create_group("C:/tmp/repo-a", rails()).unwrap();
    let gb = reg.create_group("C:/tmp/repo-b", rails()).unwrap();
    let wa = reg.spawn_agent(&ga.id, Role::Worker, "wa", "t", false, None).unwrap();
    let wb = reg.spawn_agent(&gb.id, Role::Worker, "wb", "t", false, None).unwrap();
    let ca = reg.resolve_token(&wa.token).unwrap();
    assert_eq!(ca.group, ga.id);
    // Group A's roster never shows group B's agents.
    let roster = reg.list_agents(&ga.id).to_string();
    assert!(roster.contains(wa.id.as_str()) && !roster.contains(wb.id.as_str()));
    // Dead agents lose their token entirely.
    reg.mark_dead(&wa.id, Some(1));
    assert!(reg.resolve_token(&wa.token).is_none());
    assert!(reg.resolve_token("no-such-token").is_none());
}

#[test]
fn group_id_normalizes_path_but_separates_repos() {
    let (reg, _d) = test_registry();
    let a = reg.create_group("C:\\Tmp\\Repo", rails()).unwrap();
    let b = reg.create_group("c:/tmp/repo/", rails()).unwrap();
    let c = reg.create_group("C:/tmp/other", rails()).unwrap();
    assert_eq!(a.id, b.id, "case/separator/trailing-slash variants are the same repo");
    assert_ne!(a.id, c.id, "different repos must not share state");
}

#[test]
fn audit_log_records_lifecycle_as_json_lines() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    reg.spawn_agent(&g.id, Role::Worker, "w", "do a thing", false, None).unwrap();
    reg.set_state(&g.id, "{}").unwrap();
    let log = fs::read_to_string(reg.state_root().join(g.id.as_str()).join("audit.jsonl")).unwrap();
    let events: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(
        events.iter().any(|e| e["detail"]["task"] == "do a thing"),
        "spawn audit must capture the task brief"
    );
    let kinds: Vec<&str> = events.iter().map(|e| e["action"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"group-create"));
    assert!(kinds.contains(&"agent-spawn"));
    assert!(kinds.contains(&"state-write"));
    assert!(events.iter().all(|e| e["ts_ms"].as_u64().is_some()));
}

#[test]
fn bracketed_paste_frames_text_and_normalizes_crlf() {
    let p = bracketed_paste("line1\r\nline2");
    let s = String::from_utf8(p).unwrap();
    assert!(s.starts_with("\x1b[200~") && s.ends_with("\x1b[201~"));
    assert!(
        s.contains("line1\nline2") && !s.contains('\r'),
        "CR must not leak inside a paste — it would submit early"
    );
}

#[test]
fn submit_sequence_claude_is_a_bare_cr() {
    // Claude's submit must stay byte-identical: a single carriage return, no
    // focus prefix, no CRLF. Any drift here would regress the tuned TUI path.
    assert_eq!(submit_sequence("claude"), b"\r");
}

#[test]
fn submit_sequence_unknown_cli_falls_back_to_bare_cr() {
    // An unrecognized / future CLI gets the safe default (bare CR), never the
    // Copilot-specific focus prefix.
    assert_eq!(submit_sequence("aider"), b"\r");
    assert_eq!(submit_sequence(""), b"\r");
}

#[test]
fn submit_sequence_copilot_prefixes_focus_in_before_enter() {
    // #98: Copilot drops non-paste keystrokes on an unfocused pane, so a bare
    // CR after the paste never submits. The fix prefixes a focus-in report
    // (CSI I) that flips Copilot's focus flag true, so the CR that follows is
    // accepted. Order matters: focus-in MUST come before the CR.
    let seq = submit_sequence("copilot");
    assert_eq!(seq, b"\x1b[I\r");
    assert!(seq.starts_with(b"\x1b[I"), "focus-in must precede the Enter");
    assert!(seq.ends_with(b"\r"), "the Enter itself is still a bare CR");
    // The focus report is exactly CSI I (no params/intermediates) — that is
    // what Copilot's CSI parser maps to a focus event; a stray param would
    // parse as something else and not flip the flag.
    assert_eq!(&seq[..seq.len() - 1], b"\x1b[I");
}

#[test]
fn flush_reuses_the_per_cli_submit_sequence() {
    // The stranded-text flush presses submit once — it must use the SAME
    // per-CLI sequence as a normal submit, so Copilot's flush also carries the
    // focus-in prefix (a bare CR would be ignored on an unfocused pane, and the
    // stranded text would never clear).
    assert_eq!(submit_sequence("copilot"), b"\x1b[I\r");
    assert_eq!(submit_sequence("claude"), b"\r");
}

#[test]
fn should_flush_only_on_the_stranded_text_signature() {
    // First delivery to a pane (no prior outcome): never flush.
    assert!(!should_flush_before_paste(None, false));
    assert!(!should_flush_before_paste(None, true));
    // Previous delivery confirmed as submitted: box is empty, never flush.
    assert!(!should_flush_before_paste(Some(true), false));
    assert!(!should_flush_before_paste(Some(true), true));
    // Previous delivery unconfirmed BUT a human has typed since: their line may
    // be in the box — never blind-submit it.
    assert!(!should_flush_before_paste(Some(false), true));
    // The one case that flushes: previous unconfirmed, no human input since.
    assert!(should_flush_before_paste(Some(false), false));
}

#[test]
fn submit_confirmed_needs_a_real_output_burst() {
    // Pane reached quiet before Enter (reached_quiet = true):
    // No / trivial growth after Enter -> not confirmed (an ignored key, or idle
    // cursor-blink noise, must not read as a landed submit).
    assert!(!submit_confirmed(true, 1000, 1000));
    assert!(!submit_confirmed(true, 1000, 1010));
    // A burst clearing the threshold -> confirmed.
    assert!(submit_confirmed(true, 1000, 1024));
    assert!(submit_confirmed(true, 1000, 100_000));
    // Totals never go backwards, but a wrapped/garbage reading must not panic
    // or false-confirm.
    assert!(!submit_confirmed(true, 1000, 500));
}

#[test]
fn submit_never_confirmed_when_quiet_was_not_reached() {
    // rev-32: on a busy pane the submit-wait hits SUBMIT_MAX_WAIT without ever
    // reaching quiet, so the Enter lands mid-stream. Even a large burst is that
    // ongoing stream, not the submit — it must NOT confirm, else the prompt is
    // stranded but recorded confirmed and the next delivery skips the flush.
    assert!(!submit_confirmed(false, 1000, 100_000));
    assert!(!submit_confirmed(false, 1000, 1024));
    assert!(!submit_confirmed(false, 1000, 1000));
}

// ---------- #281: surfacing a silent early exit ----------

#[test]
fn exit_diagnostic_names_the_silent_death_when_nothing_was_ever_printed() {
    // The #281 signature: a resumed CLI that exits before printing a single
    // byte. A bare exit code can't distinguish this from "did real work, then
    // failed" — the notice must say so explicitly.
    let msg = exit_diagnostic("", 0);
    assert!(msg.contains("no output"), "must name the zero-output case: {msg}");
    assert!(
        msg.contains("session") || msg.contains("cwd") || msg.contains("flag"),
        "must suggest plausible causes so the orchestrator has somewhere to look: {msg}"
    );
}

#[test]
fn exit_diagnostic_shows_the_tail_when_the_process_actually_produced_output() {
    // A crash mid-work is a different failure than a silent DOA death — the
    // notice must carry what the CLI actually printed, not the zero-output
    // wording, and must never invent content that wasn't captured.
    let msg = exit_diagnostic("Error: something broke\npanic at line 9", 42);
    assert!(!msg.contains("no output"), "must not claim silence when bytes were produced: {msg}");
    assert!(msg.contains("something broke"), "must carry the real captured output: {msg}");
}

#[test]
fn exit_diagnostic_snippet_is_bounded_not_the_whole_captured_tail() {
    // A saturated ring can be large; the orchestrator notice is a diagnostic
    // hint, not a full transcript dump.
    let huge = "x".repeat(10_000);
    let msg = exit_diagnostic(&huge, 10_000);
    assert!(msg.len() < 1000, "snippet must be bounded, got {} chars", msg.len());
}

#[test]
fn exit_cause_never_misdiagnoses_an_expected_kill_of_a_productive_agent() {
    // The bug: `PtyManager::kill` (pty.rs) removes the pty handle from the
    // live map BEFORE the waiter thread can snapshot it, so an idle-kill or
    // kill_agent of a delegate that produced plenty of real output STILL
    // arrives here with tail="" and total_bytes==0 — indistinguishable, by
    // the numbers alone, from a genuine silent death. `expected` is the only
    // thing that tells them apart, and it must win: an expected exit is never
    // reported as "produced no output" / "missing/corrupt session", however
    // little the (unreliable, in this case) tail/total say was captured.
    let msg = exit_cause(true, "", 0);
    assert!(!msg.contains("no output"), "an expected kill must never be misdiagnosed: {msg}");
    assert!(!msg.contains("corrupt"), "must not blame a corrupt session on a deliberate stop: {msg}");
    assert!(msg.contains("stopped"), "must say loomux stopped it, got: {msg}");

    // An UNEXPECTED exit with the exact same (tail="", total=0) numbers is the
    // real #281 signature and must still get the full diagnostic.
    let msg = exit_cause(false, "", 0);
    assert!(msg.contains("no output"), "an unexpected silent exit must still be diagnosed: {msg}");
}

#[test]
fn classify_human_input_reads_box_occupancy_from_keystroke_content() {
    // Printable text → a line now sits in the box.
    assert_eq!(classify_human_input("a"), HumanInput::Content);
    assert_eq!(classify_human_input("/model"), HumanInput::Content);
    assert_eq!(classify_human_input("dfgdsfg"), HumanInput::Content);
    // Enter (any newline form) submits — the box clears. This is the fix's crux:
    // a sub-"burst" submit (empty Enter, short command) is still positively a
    // submit, so the pending flag can't get stuck (finding #2).
    assert_eq!(classify_human_input("\r"), HumanInput::Submit);
    assert_eq!(classify_human_input("\n"), HumanInput::Submit);
    assert_eq!(classify_human_input("\r\n"), HumanInput::Submit);
    assert_eq!(classify_human_input("ls\r"), HumanInput::Submit); // typed + submitted in one write
    // Text AFTER the last newline is a fresh unsubmitted line → still Content.
    assert_eq!(classify_human_input("done\rmore"), HumanInput::Content);
    // Explicit line-clear controls empty the box.
    assert_eq!(classify_human_input("\u{15}"), HumanInput::Submit); // Ctrl-U
    assert_eq!(classify_human_input("\u{03}"), HumanInput::Submit); // Ctrl-C
    // Navigation / editing that adds no visible text leaves occupancy unchanged —
    // a stray arrow or backspace must NOT mark an empty box as pending (else a
    // delivery to an idle pane would wedge).
    assert_eq!(classify_human_input("\u{1b}[C"), HumanInput::Neutral); // right arrow
    assert_eq!(classify_human_input("\u{1b}[A"), HumanInput::Neutral); // up arrow
    assert_eq!(classify_human_input("\u{7f}"), HumanInput::Neutral); // backspace/DEL
    assert_eq!(classify_human_input(""), HumanInput::Neutral);
    // A bracketed paste is text sitting UNSUBMITTED in the box → Content.
    assert_eq!(classify_human_input("\u{1b}[200~hello\u{1b}[201~"), HumanInput::Content);
    // The finding-#1 shape: a paste ENDING IN A NEWLINE. The pasted newline is
    // literal under bracketed-paste mode (the CLI holds it unsubmitted), so the
    // marker — checked before the trailing-newline rule — must keep this Content,
    // NOT Submit. Reading it as submitted would let the next delivery merge-submit
    // the human's paste (the exact #111 loss).
    assert_eq!(classify_human_input("\u{1b}[200~foo\n\u{1b}[201~"), HumanInput::Content);
    assert_eq!(classify_human_input("\u{1b}[200~foo\r\n\u{1b}[201~"), HumanInput::Content);
    // A multi-line paste (interior newlines) is likewise held unsubmitted → Content.
    assert_eq!(classify_human_input("\u{1b}[200~a\nb\nc\u{1b}[201~"), HumanInput::Content);
    // Even an empty bracketed paste carries the markers → Content (pending, the
    // safe-hold direction), never a spurious Submit.
    assert_eq!(classify_human_input("\u{1b}[200~\u{1b}[201~"), HumanInput::Content);
}

#[test]
fn paste_gate_holds_until_clear_then_pastes_or_aborts_at_the_cap() {
    let cap = Duration::from_secs(60);
    // Box empty → paste immediately (the normal delivery path).
    assert_eq!(resolve_paste_gate(false, Duration::ZERO, cap), PasteGate::Paste);
    assert_eq!(resolve_paste_gate(false, cap, cap), PasteGate::Paste);
    // Human's line still sitting, within the bound → keep holding.
    assert_eq!(resolve_paste_gate(true, Duration::from_secs(1), cap), PasteGate::Hold);
    // Bound elapsed and the line never cleared → abort (never blind-merge).
    assert_eq!(resolve_paste_gate(true, cap, cap), PasteGate::Abort);
    assert_eq!(resolve_paste_gate(true, cap + Duration::from_millis(1), cap), PasteGate::Abort);
}

// ---------- #445: delivery queue notice vocabulary ----------
//
// The old `paste_held_notice`/`question_held_notice`/`held_delivery_notice`
// (and their gate `should_notify_paste_held`) said "held: ... re-send when
// clear" — the exact honesty defect #445 exists to fix: a delivery that hit
// its hold cap was DESTROYED, not held, and re-sending was actively harmful
// once queueing made it unnecessary. They are deleted; `queue::queued_notice`
// (below) replaces them. See `queue.rs`'s own unit tests for the full
// coverage of the new notice text — these two just pin the property that
// specifically motivated the deletion.

#[test]
fn queued_notice_replaces_the_deleted_re_send_wording() {
    let msg = queue::queued_notice("w-9", queue::EnqueueReason::BoxOccupied);
    assert!(msg.starts_with("[orrerix] "), "notice is a loomux system message: {msg}");
    assert!(msg.contains("w-9"), "notice must name the target agent: {msg}");
    assert!(!msg.to_lowercase().contains("re-send when clear"), "the old misleading phrasing must be gone: {msg}");
    assert!(msg.contains("do NOT re-send"), "must warn against re-sending a queued payload: {msg}");

    let msg = queue::queued_notice("w-9", queue::EnqueueReason::Question);
    assert!(msg.contains("interactive question"), "must name the condition: {msg}");
}

// ---------- #590: no role may block a turn waiting on CI ----------
//
// Live deadlock, #577: a worker registered a `notify_when` CI watch (right)
// AND ALSO blocked its own turn on a shell-level wait for the same checks
// (fatal). The PR had gone CONFLICTING under two merges, so GitHub was never
// going to create the check-suites that wait was blocked on — and the watch's
// own CONFLICTING notice (#337, built for exactly this) is delivered by TYPING
// INTO THE PANE, which a pane mid-turn cannot accept. The turn was waiting on
// a resolution queued behind itself; a host watchdog plus a human reading the
// pane by hand broke it, 20+ minutes later.
//
// `orchestrator.md` had carried this rule for weeks ("never sit in a wait
// loop, never `sleep`"); the DELEGATE templates never got it, which is the
// whole gap #590 names. The two tests below pin it where it can actually
// regress — the live templates — rather than only in the pre222 golden, which
// fails as "re-bless me" and teaches nobody which rule went missing.

// ---------- #596: a PR body's claims are about a SHA and a scope ----------
//
// One batch, two claim families, both of them a sentence that quietly stopped
// being true while the text stayed put.
//
// (a) STALE GREEN. A run citation is a fact about a SHA, not about a PR: any
// push or rebase invalidates it and the body survives untouched. Three
// instances, two workers, one batch — #571 cited a run three commits behind
// head; #588 cited a pre-rebase run at review 1 and then the SAME pre-rebase
// run again after the rebase at review 2. Every one was caught by a reviewer,
// none by the worker who wrote it, which is why the fix has to be structural
// (re-derive) rather than an exhortation to be careful.
//
// (b) STALE SCOPE. `Closes #N` is a claim about scope, and a squash merge
// honors it out of the squashed commit message however partial the change
// actually was — #569 and #590 were both auto-closed this session with real
// scope still open and had to be reopened by hand.
//
// Pinned on the LIVE worker template rather than the pre222 golden, for the
// same reason as #590's pair above: the golden fails as "re-bless me", which
// names no rule and teaches nobody which one went missing.

// ---------- #625: choosing the right keyword is not enough ----------
//
// The rider on #596's scope half above, and the reason that half needed one:
// #569 was auto-closed by a squash a SECOND time, an hour after the first,
// through a PR (#615) that had deliberately linked `Part of #569` and argued the
// choice at length. What closed it was that argument's own last sentence, which
// asked a human to close the issue by hand and named it right after the verb.
//
// GitHub's scan is textual and context-blind: `close`/`fix`/`resolve` next to an
// issue reference, anywhere in the PR body AND in every commit message a squash
// aggregates — blockquotes, caveats, and sentences arguing against closing
// included. So #596's pin above (`Closes #N` / `Part of #N` / `squash merge`)
// could stay green while the rider that actually catches this case was
// refactored away: those three tokens survive a template that has lost it. That
// is the hole these two tests close.
//
// Pinned on the LIVE templates for the reason `:1210-1212` gives — the pre222
// golden fails as "re-bless me" and names no rule. Split by role because the two
// halves are performed by different agents: the worker writes the body, and only
// the orchestrator ever performs a merge.

// ---------- #524 / #455: identity durability ----------
//
// Two halves of one property, which is why they share a section: an agent id
// that is never re-minted is what makes the kickoff's delivery id (#455) unique
// and durable without persisting anything else.
//
// Nothing below names a function this PR introduced. The restart tests go
// through `spawn_agent` and the delivery-id tests build the expected token as a
// literal `format!` — the same independence argument `tests/fixtures/pre222`
// makes about the golden templates: an expectation derived from the code's own
// helper moves with it and pins nothing. It also means this exact test source
// compiles and runs against the base commit, which is what made the red-before-
// green evidence a behavior failure rather than a build failure.

#[test]
fn agent_ids_are_never_re_minted_after_a_restart() {
    // #524: the ids were minted from an in-memory counter that restarted at 0
    // with the process, so the first worker of every launch was `w-1` — and
    // every persisted artifact keyed by that id (a board `assignee`, an audit
    // row, an `agent/w-1` branch left in the human's repo) silently belonged to
    // someone else. #227 hit exactly that with a stale `agent/rev-8`.
    let dir = tempfile::tempdir().unwrap();
    let before: Vec<String> = {
        let reg = relaunch_registry(dir.path());
        let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
        vec![
            reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap().id,
            reg.spawn_agent(&g.id, Role::Reviewer, "r", "t", false, None).unwrap().id,
        ]
    };

    // ---- the restart: a brand-new registry over the same state root ----
    let reg = relaunch_registry(dir.path());
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let after = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap().id;

    assert!(
        !before.contains(&after),
        "a restart re-minted {after:?}, an id the previous run already handed out ({before:?}) \
         — every artifact still referencing it now points at the wrong agent (#524)"
    );
    assert!(
        id_suffix(&after) > before.iter().map(|id| id_suffix(id)).max().unwrap(),
        "the counter must RESUME above the previous run's high-water mark, not merely differ: \
         {after:?} against {before:?}"
    );
}

#[test]
fn a_missing_counter_file_reseeds_from_the_durable_roster() {
    // The install that already exists. Nothing wrote `agent-seq.json` before
    // this change, so on the first launch after upgrading the only record of
    // which ids are spent is `agents.json` — the durable roster loomux has
    // always kept. Without this fallback the protection would start working
    // only AFTER the very collision it exists to prevent.
    let dir = tempfile::tempdir().unwrap();
    // Two, not more: `rails()` caps a group at `max_agents: 2` and a third
    // spawn is refused by the guardrail, which would fail this test on an
    // unwrap instead of on the property it is about (caught by the red run —
    // the first cut asked for three).
    let before = ids_from_a_previous_run(dir.path(), 2);
    // Removing a file that does not exist is the same no-op on either side of
    // this change, so the two runs differ only in whether ids repeat.
    let _ = std::fs::remove_file(dir.path().join("agent-seq.json"));
    assert!(
        !dir.path().join("agent-seq.json").exists(),
        "the fixture must really have taken the counter file away"
    );

    let after = id_after_restart(dir.path());
    assert!(
        !before.contains(&after),
        "with the counter file gone the roster is the only durable record of spent ids, and \
         {after:?} collides with {before:?} (#524)"
    );
}

/// The numeric tail of an agent id, re-derived here rather than imported: see
/// this section's header for why no test below names a function the change
/// introduced.
fn id_suffix(id: &str) -> u32 {
    id.rsplit_once('-').and_then(|(_, n)| n.parse().ok()).unwrap_or_else(|| {
        panic!("{id:?} is not a minted `<prefix>-<seq>` agent id")
    })
}

/// Spawn `n` workers into a fresh group on `dir` and return their ids, letting
/// the registry drop — the "a previous run happened here" fixture the durability
/// tests below all start from. Capped by `rails()`'s `max_agents: 2`.
fn ids_from_a_previous_run(dir: &Path, n: usize) -> Vec<String> {
    let reg = relaunch_registry(dir);
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    (0..n).map(|_| reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap().id).collect()
}

/// Restart over `dir` and mint one more id.
fn id_after_restart(dir: &Path) -> String {
    let reg = relaunch_registry(dir);
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap().id
}

#[test]
fn a_counter_file_behind_the_roster_heals_instead_of_reissuing() {
    // rev-13's blocking finding on #604, and the case the first cut got wrong.
    //
    // `mint_agent_seq` audits a failed persist and deliberately does NOT
    // propagate it — so the id it just returned goes on to be worktreed,
    // rostered and audited while the mark that reserved it never reached disk.
    // The file then parses to a value BELOW the roster. Reading the file as
    // authoritative whenever it parses takes that lie at face value, and the
    // next restart reissues a live id: #524's own bug, through #524's own
    // degraded path.
    //
    // Not a tail risk on this repo. `atomic_write` fails on disk-full — its
    // own `sync_all()` comment calls that "the disk-full guard" — and there
    // are three recorded disk-exhaustion incidents here (#134, #320, #488),
    // one of which crashed loomux itself. "Failed write, then a restart" is
    // close to the modal way this fires.
    let dir = tempfile::tempdir().unwrap();
    let spent = ids_from_a_previous_run(dir.path(), 2);

    // Exactly the on-disk state a mint whose write failed leaves behind: the
    // roster records both agents, the counter file is a valid JSON document
    // that lags one behind.
    let stale = format!(r#"{{"high_water":{},"updated_ms":1}}"#, id_suffix(&spent[0]));
    std::fs::write(dir.path().join("agent-seq.json"), stale).unwrap();

    let after = id_after_restart(dir.path());
    assert!(
        !spent.contains(&after),
        "a counter file behind the roster must heal UP against it, not be believed: minted \
         {after:?} again after {spent:?} (rev-13 blocking, #524)"
    );
}

#[test]
fn a_counter_at_the_ceiling_saturates_instead_of_wrapping_to_one() {
    // rev-13 N1. A stored `high_water` at `u32::MAX` is the one input where
    // the parse-side clamp does not fail in the safe direction: `fetch_add`
    // wrapped the atomic to 0 and reissued from `w-1`, colliding with every
    // live id at once — and with no `overflow-checks` in `[profile.release]`
    // the shipped binary did it silently where `cargo test` would panic.
    //
    // Saturating is still a broken state, but it is broken in the direction
    // that reuses nothing, and `agent-seq-exhausted` says so in the audit.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("agent-seq.json"),
        format!(r#"{{"high_water":{},"updated_ms":1}}"#, u32::MAX),
    )
    .unwrap();

    let id = id_after_restart(dir.path());
    assert_ne!(
        id, "w-1",
        "a counter at the ceiling must never wrap to zero and reissue from the start — that \
         collides with every live id at once (rev-13 N1)"
    );
    assert_eq!(id, format!("w-{}", u32::MAX), "it should pin at the ceiling instead");
}

#[test]
fn an_unusable_counter_file_falls_back_to_the_roster() {
    // rev-13 N3: the corrupt-file paths were correct but asserted only by
    // inspection. Stated plainly, since it bears on how this evidence reads —
    // **these cases pass on the parent commit too.** Their behavior does not
    // change in this round; they are the coverage the blocking finding was
    // hiding in, and they now also pin that the `unwrap_or(0)` half of the new
    // max cannot swallow the roster when the file is unusable.
    for (label, body) in [
        ("empty", ""),
        ("not json at all", "high_water = 9"),
        ("wrong value type", r#"{"high_water":"five"}"#),
        ("negative", r#"{"high_water":-3}"#),
        ("field missing", r#"{"updated_ms":1}"#),
        ("truncated mid-write", r#"{"high_wat"#),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let spent = ids_from_a_previous_run(dir.path(), 2);
        std::fs::write(dir.path().join("agent-seq.json"), body).unwrap();

        let after = id_after_restart(dir.path());
        assert!(
            !spent.contains(&after),
            "an unusable counter file ({label}) must fall through to the roster, not read as \
             zero and reissue: minted {after:?} again after {spent:?}"
        );
    }
}

// ---------- #445: delivery queue — registry-level bookkeeping ----------
//
// `deliver_now`'s pipeline and the drainer thread cannot be exercised here
// (no live pty/app handle in test mode, and CLAUDE.md forbids spawning a
// real agent CLI) — see `queue.rs`'s module doc and the plan's own
// "Stated honestly" section. What IS testable, and pinned below: the FIFO
// admit/cap/coalesce bookkeeping, the front-door check (bypasses the
// app-handle requirement precisely because it needs no live pane), the
// dequeue/drop audit trail, and the orphan-scan derivation. Live wiring
// (drainer actually flushing a real pane) is a hand-validation item.

#[test]
fn enqueue_text_preserves_fifo_order_across_mixed_senders() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 101u32;

    reg.enqueue_text(&g.id, &w.id, "orch-1", "here is context", pty, queue::EnqueueReason::Question).unwrap();
    reg.enqueue_text(&g.id, &w.id, "orch-2", "now go", pty, queue::EnqueueReason::BehindQueue).unwrap();
    reg.enqueue_text(&g.id, &w.id, "orch-1", "a third, different ask", pty, queue::EnqueueReason::BehindQueue).unwrap();

    let snap = reg.queue_snapshot(pty);
    assert_eq!(snap.len(), 3);
    // "here is context" must never be overtaken by "now go" — the exact
    // inversion failure mode the front-door check exists to prevent.
    assert_eq!(snap[0].payload.text(), Some("here is context"));
    assert_eq!(snap[0].from, "orch-1");
    assert_eq!(snap[1].payload.text(), Some("now go"));
    assert_eq!(snap[2].payload.text(), Some("a third, different ask"));
    // Ids are strictly increasing (the monotonic AtomicU64 — no getrandom).
    assert!(snap[0].id < snap[1].id, "ids must increase monotonically");
    assert!(snap[1].id < snap[2].id, "ids must increase monotonically");
}

#[test]
fn enqueue_text_was_first_is_true_only_for_the_admission_that_finds_an_empty_queue() {
    // #470 review N2: pin `AdmitOutcome::was_first` directly by name —
    // it's the ONE fact `deliver_prompt`'s front door hangs the whole
    // unified-admission fix on (whoever observes an empty queue owns
    // spawning the drainer; everyone else best-effort nudges an existing
    // one). Previously only pinned indirectly through front-door tests.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 112u32;

    let first = reg.enqueue_text(&g.id, &w.id, "orrerix", "one", pty, queue::EnqueueReason::Arrival).unwrap();
    assert!(first.was_first, "the first admission to an empty queue must observe was_first: true");

    let second = reg.enqueue_text(&g.id, &w.id, "orrerix", "two", pty, queue::EnqueueReason::Arrival).unwrap();
    assert!(!second.was_first, "landing behind an existing entry must never report was_first: true");
    assert!(second.id > first.id, "ids still increase monotonically regardless of was_first");

    let coalesced = reg.enqueue_text(&g.id, &w.id, "orrerix", "one", pty, queue::EnqueueReason::Arrival).unwrap();
    assert!(!coalesced.was_first, "a coalesce match must never report was_first: true");
    assert_eq!(coalesced.id, first.id, "a coalesce reports the id of the entry it merged into");
    assert_eq!(reg.queue_depth(pty), 2, "the coalesced duplicate must not grow the queue");
}

#[test]
fn enqueue_text_rejects_newest_at_cap_never_evicts_oldest() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 102u32;

    for i in 0..queue::QUEUE_MAX_PER_PANE {
        reg.enqueue_text(&g.id, &w.id, "orrerix", &format!("distinct-{i}"), pty, queue::EnqueueReason::BehindQueue)
            .unwrap();
    }
    assert_eq!(reg.queue_depth(pty), queue::QUEUE_MAX_PER_PANE);

    let err = reg
        .enqueue_text(&g.id, &w.id, "orrerix", "one-too-many", pty, queue::EnqueueReason::Question)
        .unwrap_err();
    assert!(err.contains("NOT queued"), "must be a synchronous, truthful rejection: {err}");
    assert_eq!(reg.queue_depth(pty), queue::QUEUE_MAX_PER_PANE, "depth must not change on rejection");
    // The head is still the FIRST item ever queued — never evicted to make
    // room, because the head may be the kickoff everything after depends on.
    assert_eq!(reg.queue_snapshot(pty)[0].payload.text(), Some("distinct-0"));

    let dropped = reg
        .audit_log(&g.id)
        .into_iter()
        .filter(|e| e.action == "delivery-dropped" && e.detail["reason"] == json!("queue-full-at-call"))
        .count();
    assert_eq!(dropped, 1, "the rejection itself must be audited");
}

#[test]
fn enqueue_text_coalesces_a_byte_identical_repeat_and_bumps_the_counter() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 103u32;

    reg.enqueue_text(&g.id, &w.id, "orrerix", "give me a status update", pty, queue::EnqueueReason::Question).unwrap();
    reg.enqueue_text(&g.id, &w.id, "orrerix", "give me a status update", pty, queue::EnqueueReason::BehindQueue).unwrap();
    reg.enqueue_text(&g.id, &w.id, "orrerix", "give me a status update", pty, queue::EnqueueReason::BehindQueue).unwrap();

    assert_eq!(reg.queue_depth(pty), 1, "byte-identical repeats must collapse, not accumulate");
    assert_eq!(reg.queue_snapshot(pty)[0].coalesced, 2, "two duplicates coalesced into the original");

    // A DIFFERENT ask must still be admitted — coalescing never guesses at
    // semantic staleness, only exact-byte repeats.
    reg.enqueue_text(&g.id, &w.id, "orrerix", "give me a status update now", pty, queue::EnqueueReason::BehindQueue).unwrap();
    assert_eq!(reg.queue_depth(pty), 2);

    let coalesced_audits =
        reg.audit_log(&g.id).into_iter().filter(|e| e.action == "delivery-coalesced").count();
    assert_eq!(coalesced_audits, 2, "each coalesce must be individually audited");
}

#[test]
fn enqueue_stranded_front_lands_ahead_of_already_queued_text() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 104u32;

    reg.enqueue_text(&g.id, &w.id, "orrerix", "queued behind", pty, queue::EnqueueReason::BehindQueue).unwrap();
    reg.enqueue_stranded_front(&g.id, &w.id, "orrerix", pty, queue::EnqueueReason::Question)
        .unwrap();

    let snap = reg.queue_snapshot(pty);
    assert_eq!(snap.len(), 2);
    assert_eq!(snap[0].payload, queue::QueuedPayload::StrandedSubmit, "the marker must drain FIRST");
    assert_eq!(snap[1].payload.text(), Some("queued behind"));
}

#[test]
fn enqueue_stranded_front_respects_the_same_cap() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 105u32;

    for i in 0..queue::QUEUE_MAX_PER_PANE {
        reg.enqueue_text(&g.id, &w.id, "orrerix", &format!("d-{i}"), pty, queue::EnqueueReason::BehindQueue).unwrap();
    }
    let err = reg
        .enqueue_stranded_front(&g.id, &w.id, "orrerix", pty, queue::EnqueueReason::Question)
        .unwrap_err();
    assert!(err.contains("NOT queued"), "got: {err}");
}

#[test]
fn pop_front_dequeued_removes_only_a_matching_front_id_and_audits_queued_ms() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 106u32;

    reg.enqueue_text(&g.id, &w.id, "orrerix", "first", pty, queue::EnqueueReason::Question).unwrap();
    reg.enqueue_text(&g.id, &w.id, "orrerix", "second", pty, queue::EnqueueReason::BehindQueue).unwrap();
    let first_id = reg.queue_snapshot(pty)[0].id;
    let first_enqueued_ms = reg.queue_snapshot(pty)[0].enqueued_ms;

    // A stale/mismatched id must NOT pop the front (single-owner discipline
    // — see `run_queue_drainer`'s doc).
    reg.pop_front_dequeued(&g.id, pty, first_id + 999, first_enqueued_ms);
    assert_eq!(reg.queue_depth(pty), 2, "a non-matching id must not pop anything");

    reg.pop_front_dequeued(&g.id, pty, first_id, first_enqueued_ms);
    assert_eq!(reg.queue_depth(pty), 1);
    assert_eq!(reg.queue_snapshot(pty)[0].payload.text(), Some("second"));

    let dequeued = reg
        .audit_log(&g.id)
        .into_iter()
        .find(|e| e.action == "delivery-dequeued" && e.detail["id"] == json!(first_id))
        .expect("a real pop must be audited");
    assert!(dequeued.detail["queued_ms"].as_u64().is_some(), "must record how long it waited");
}
