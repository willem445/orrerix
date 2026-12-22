//! Generated agent files, atomic writes, the low-disk backstop and promoting a pane to orchestrator.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ─────────── #502: generated custom-agent file lifecycle ───────────
//
// The incident: 1,219 generated agent files (67MB) had accumulated in
// `~/.claude/agents` against 13 live groups, enough to trip Claude Code's
// own aggregate agent-description token cap and degrade every session that
// loaded the roster.
//
// The cause was that loomux's own test suite could write into the real
// `~/.claude/agents` at all; #464's startup sweep reclaims what was already
// written, and these cover the write side plus `end_group`'s own reclaim.
//
// Where a case needs a file "loomux wrote", it COPIES one a real spawn
// genuinely generated rather than hand-authoring the bytes — cheap, and it
// keeps the fixture honest if the generated shape ever changes.

#[test]
fn a_throwaway_registry_never_rewrites_the_users_real_copilot_hook_config() {
    // Same containment rule, the other direction it leaked: auditing every
    // `dirs::home_dir()` in this module after the agent-file leak turned up
    // one more — `copilot_hooks_dir` (`compact_hook_dir` was already
    // root-relative). Much smaller blast radius: ONE idempotent file the
    // real app rewrites anyway, never one per group, so it never
    // accumulated the way the agent files did. But a throwaway registry
    // still has no business rewriting the user's real Copilot hook config,
    // and it was observed doing exactly that during a test run.
    //
    // Built the UNGUARDED way on purpose (no override), like the test in
    // this file that pins the agent-dir half.
    let dir = tempfile::tempdir().unwrap();
    let reg = OrchRegistry::new(dir.path().to_path_buf()); // containment-pin (#502)
    reg.set_port(45999);
    let g = reg.create_group("C:/tmp/copilot-repo", copilot_rails()).unwrap();
    reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();

    // Asserting the CONTAINED path exists is what proves the resolver never
    // reached for the home directory — the real `~/.copilot/hooks` file
    // legitimately exists on a developer's box (the app writes it), so its
    // mere presence would prove nothing either way.
    let contained = dir.path().join("copilot-home").join("hooks").join("loomux-compact.json");
    assert!(
        contained.is_file(),
        "a copilot spawn's hook config must land inside this registry's own root: {contained:?}",
    );
}

#[test]
fn a_throwaway_registry_never_writes_the_users_real_copilot_trusted_folders() {
    // rev-38 review (B1): the THIRD uncontained home write, and the worst of
    // the three. `pre_trust_copilot_folder` appends the spawn's workspace
    // path to `trustedFolders` in the user's real `~/.copilot/config.json`.
    //
    // Two things make it worse than the agent files it shipped alongside:
    // `trustedFolders` is a SECURITY setting (it suppresses Copilot's
    // folder-trust prompt), and the entries are per-workspace PATHS — so a
    // suite spawning into fresh temp dirs appends a NEW entry every run and
    // grows without bound. The real config on the machine this was found on
    // had already collected 36 such entries.
    //
    // It was missed by the first audit because it was a free function with no
    // registry to ask, which is why the containment rule now lives in one
    // predicate every home-resolving path consults.
    let dir = tempfile::tempdir().unwrap();
    let reg = OrchRegistry::new(dir.path().to_path_buf()); // containment-pin (#502)
    reg.set_port(45999);
    let g = reg.create_group("C:/tmp/copilot-repo", copilot_rails()).unwrap();
    reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();

    // Asserting the CONTAINED file exists is what proves the resolver never
    // reached for the home directory — the real `~/.copilot/config.json`
    // legitimately exists on a developer's box, so its presence proves
    // nothing either way.
    let contained = dir.path().join("copilot-home").join("config.json");
    assert!(
        contained.is_file(),
        "a copilot spawn's folder-trust write must land inside this registry's own root: {contained:?}",
    );
    let text = fs::read_to_string(&contained).unwrap();
    assert!(
        text.contains("trustedFolders") && text.contains("C:/tmp/copilot-repo"),
        "and it must be the real pre-trust write, not an empty file: {text}",
    );

    // #802 added a SECOND, documented permission surface to the same write —
    // it must be contained by the same rule, or the containment audit this
    // test exists for would have a fresh hole the day it shipped.
    let perms = dir.path().join("copilot-home").join("permissions-config.json");
    assert!(
        perms.is_file(),
        "the permissions-config write must land inside this registry's own root too: {perms:?}",
    );
    let perms_text = fs::read_to_string(&perms).unwrap();
    assert!(
        perms_text.contains("C:/tmp/copilot-repo") && perms_text.contains("orrerix"),
        "and carry the real grant, not an empty file: {perms_text}",
    );
}

#[test]
fn hold_guard_proceeds_immediately_when_quiet() {
    // No keystrokes recorded (0) → the loop never holds and never reports.
    let quiet = Duration::from_millis(50);
    let cap = Duration::from_secs(5);
    let poll = Duration::from_millis(5);
    assert_eq!(hold_until_quiet(|| 0, quiet, cap, poll), None);
}

#[test]
fn hold_guard_caps_so_reports_are_not_starved() {
    // u64::MAX = "typed in the future" → always inside the quiet window, so the
    // ONLY way the loop can exit is the max-hold cap. That it returns at all
    // proves the starvation backstop fires; the value proves it held ~the cap.
    let cap = Duration::from_millis(40);
    let held = hold_until_quiet(|| u64::MAX, Duration::from_millis(50), cap, Duration::from_millis(5))
        .expect("a capped hold must report its held duration");
    assert!(held >= 30, "must have held near the cap before delivering, got {held}ms");
    assert!(held < 2000, "cap must bound the hold, got {held}ms");
}

#[test]
fn hold_guard_releases_once_the_human_goes_quiet() {
    use std::sync::atomic::{AtomicU64, Ordering};
    // "Typing" (future stamp) for the first few polls, then an ancient stamp
    // (quiet). The loop must hold while typing, then release well before the
    // cap — exercising the poll loop that consults should_hold_for_user, not
    // just the pure decision (the #40 wiring lesson).
    let calls = AtomicU64::new(0);
    let source = move || {
        if calls.fetch_add(1, Ordering::Relaxed) < 3 { u64::MAX } else { 1 }
    };
    let held = hold_until_quiet(source, Duration::from_millis(50), Duration::from_secs(5), Duration::from_millis(5))
        .expect("it must release once the human goes quiet");
    assert!(held < 4000, "must release on quiet, not ride the cap, got {held}ms");
}

// --- #111 pre-paste human-input hold: the loop that drives the pure gate ---

pub(crate) const HB_POLL: Duration = Duration::from_millis(5);

#[test]
fn paste_hold_proceeds_immediately_when_box_is_empty() {
    // Not pending → the box is empty; paste at once with no hold.
    let out = hold_for_human_input(|| false, Duration::from_secs(5), HB_POLL);
    assert_eq!(out, PasteDecision::Paste { held_ms: 0 });
}

#[test]
fn paste_hold_aborts_when_the_line_never_clears() {
    // A human line sits and they never submit/clear it: the box stays pending for
    // the whole bounded wait → abort rather than merge-submit. A small cap keeps
    // the test fast. Importantly, the decision is independent of any output the
    // pane streams meanwhile (finding #1: ambient output can't false-clear it).
    let cap = Duration::from_millis(40);
    let out = hold_for_human_input(|| true, cap, HB_POLL);
    match out {
        PasteDecision::Abort { held_ms } => {
            assert!(held_ms >= 30, "must have held near the cap before aborting, got {held_ms}ms");
            assert!(held_ms < 2000, "cap must bound the hold, got {held_ms}ms");
        }
        other => panic!("expected Abort, got {other:?}"),
    }
}

#[test]
fn paste_hold_releases_once_the_human_submits() {
    use std::sync::atomic::{AtomicU64, Ordering};
    // The line sits for the first few polls, then the human presses Enter and the
    // pending flag flips false: the loop must release with Paste — exercising the
    // poll loop, not just the pure gate (#40 lesson).
    let polls = AtomicU64::new(0);
    let pending = move || polls.fetch_add(1, Ordering::Relaxed) < 3;
    let out = hold_for_human_input(pending, Duration::from_secs(5), HB_POLL);
    match out {
        PasteDecision::Paste { held_ms } => {
            assert!(held_ms < 4000, "must release on submit, not ride the cap, got {held_ms}ms");
        }
        other => panic!("expected Paste after the submit, got {other:?}"),
    }
}

#[test]
fn output_growth_never_flips_input_pending() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    // Finding #1's real property, tested end-to-end rather than tautologically:
    // occupancy responds ONLY to keystroke content — output arriving never clears
    // a sitting line. `feed` mirrors write_pty's exact flag update (pty.rs); the
    // `output` counter models the output pump, which — like the real pump — has no
    // reference to the flag. We interleave large output growth with keystrokes and
    // assert the flag tracks the keystrokes alone.
    let pending = AtomicBool::new(false);
    let output = AtomicU64::new(0);
    let feed = |data: &str| match classify_human_input(data) {
        HumanInput::Content => pending.store(true, Ordering::Relaxed),
        HumanInput::Submit => pending.store(false, Ordering::Relaxed),
        HumanInput::Neutral => {}
    };

    // Human types a line → pending.
    feed("dfgdsfg");
    assert!(pending.load(Ordering::Relaxed));
    // The pane streams a massive burst of output (agent mid-turn, keystroke
    // redraws — the old ≥24-byte false-clear source). It cannot touch the flag.
    output.fetch_add(1_000_000, Ordering::Relaxed);
    assert!(pending.load(Ordering::Relaxed), "output growth must not clear a sitting line");
    // The delivery guard, reading only the flag, holds to the cap and aborts —
    // never merge-submitting the still-sitting line, whatever the pane printed.
    let out = hold_for_human_input(|| pending.load(Ordering::Relaxed), Duration::from_millis(40), HB_POLL);
    assert!(matches!(out, PasteDecision::Abort { .. }), "sitting line must not paste: {out:?}");
    // Only an Enter clears it; more output in between changes nothing.
    output.fetch_add(1_000_000, Ordering::Relaxed);
    feed("\r");
    assert!(!pending.load(Ordering::Relaxed), "only a submit keystroke clears the flag");
    let out2 = hold_for_human_input(|| pending.load(Ordering::Relaxed), Duration::from_secs(60), HB_POLL);
    assert_eq!(out2, PasteDecision::Paste { held_ms: 0 });
}

#[test]
fn sub_floor_submit_does_not_wedge_future_deliveries() {
    // Finding #2 (adversarial ordering): a human submit whose output burst is tiny
    // (empty Enter, short command) must not leave the box "pending" forever and
    // wedge every later delivery in a 60s hold→abort loop. With keystroke-content
    // tracking, the Enter positively clears occupancy: classify a sub-floor submit
    // as Submit, and a delivery consulting the resulting (false) flag pastes at
    // once with no hold.
    assert_eq!(classify_human_input("\r"), HumanInput::Submit); // empty Enter
    assert_eq!(classify_human_input("q\r"), HumanInput::Submit); // one-char command + Enter
    // The flag those submits leave (false) drives an immediate paste — no wedge.
    let out = hold_for_human_input(|| false, Duration::from_secs(60), HB_POLL);
    assert_eq!(out, PasteDecision::Paste { held_ms: 0 });
}

#[test]
fn box_occupancy_delta_counts_typed_characters_and_backspaces() {
    // #171: the counter half of occupancy tracking. Printable content adds,
    // backspace/DEL removes, everything else nets zero.
    assert_eq!(box_occupancy_delta("a"), 1);
    assert_eq!(box_occupancy_delta("hello"), 5);
    assert_eq!(box_occupancy_delta("\u{7f}"), -1, "DEL removes one character");
    assert_eq!(box_occupancy_delta("\u{08}"), -1, "BS removes one character too");
    assert_eq!(box_occupancy_delta("\u{7f}\u{7f}\u{7f}"), -3, "three backspaces in one write");
    // Arrows and other CSI sequences are pure navigation — no occupancy change.
    assert_eq!(box_occupancy_delta("\u{1b}[C"), 0); // right arrow
    assert_eq!(box_occupancy_delta("\u{1b}[A"), 0); // up arrow
    assert_eq!(box_occupancy_delta(""), 0);
    // A bracketed paste's markers are CSI-shaped and skipped; only the pasted
    // text itself counts.
    assert_eq!(box_occupancy_delta("\u{1b}[200~hi\u{1b}[201~"), 2);

    // #179 regression guard: a terminal query-reply echo must never read as a
    // removal OR an addition, exactly like it must never read as Content.
    assert_eq!(box_occupancy_delta("\x1b]11;rgb:0d0d/1111/1717\x07"), 0);
    assert_eq!(box_occupancy_delta("\x1bP>|xterm(370)\x1b\\"), 0);
}

#[test]
fn box_occupancy_delta_counts_multibyte_characters_not_bytes() {
    // #171 review follow-up: counting raw UTF-8 BYTES over-counted non-ASCII
    // input — a 3-byte CJK character or 4-byte emoji added 3/4 to the
    // counter for one keystroke, but the single backspace that deletes it
    // only ever subtracts 1 (backspace/DEL is always a single control byte,
    // regardless of what it deletes). That mismatch reproduced #171's exact
    // stuck-occupied symptom for anyone typing non-ASCII: the counter could
    // never get back down to zero by backspacing alone.
    //
    // "日" (U+65E5) is a 3-byte UTF-8 sequence — one character, one keystroke.
    assert_eq!(box_occupancy_delta("日"), 1, "one CJK character is one occupancy unit, not 3 bytes");
    // "😀" (U+1F600) is a 4-byte UTF-8 sequence — same story.
    assert_eq!(box_occupancy_delta("😀"), 1, "one emoji is one occupancy unit, not 4 bytes");
    // A run of each, plus a mix, still counts one per character.
    assert_eq!(box_occupancy_delta("日本語"), 3);
    assert_eq!(box_occupancy_delta("a日😀b"), 4);
}

#[test]
fn backspacing_a_cjk_or_emoji_character_reads_the_box_as_empty_again() {
    // #171 review follow-up, the end-to-end version of the byte-vs-character
    // fix: type one non-ASCII character, backspace it once, and the box must
    // read empty — exactly like the all-ASCII case just above. Before the
    // byte-vs-character fix this got stuck (delta +3 for "日", only -1 for
    // the one backspace, net +2 forever).
    use std::sync::atomic::Ordering;
    let counter = std::sync::atomic::AtomicI64::new(0);
    let feed = |data: &str| {
        match classify_human_input(data) {
            HumanInput::Submit => counter.store(0, Ordering::Relaxed),
            HumanInput::Content | HumanInput::Neutral => {
                let delta = box_occupancy_delta(data);
                if delta != 0 {
                    let cur = counter.load(Ordering::Relaxed);
                    counter.store((cur + delta as i64).max(0), Ordering::Relaxed);
                }
            }
        }
    };
    let pending = || counter.load(Ordering::Relaxed) > 0;

    // A CJK IME commit typically arrives as one write per composed character.
    feed("日");
    assert!(pending(), "a typed CJK character must occupy the box");
    feed("\u{7f}");
    assert!(!pending(), "backspacing the one character out must read the box as empty again");

    // Same story for an emoji (4-byte UTF-8).
    feed("😀");
    assert!(pending());
    feed("\u{7f}");
    assert!(!pending(), "backspacing the one emoji out must read the box as empty again");

    // A mixed multi-character line backspaced out character-by-character.
    feed("a日😀b");
    assert!(pending());
    feed("\u{7f}");
    feed("\u{7f}");
    feed("\u{7f}");
    assert!(pending(), "three of four characters backspaced — still occupied");
    feed("\u{7f}");
    assert!(!pending(), "the fourth backspace empties a 4-character mixed-width line");
}

#[test]
fn backspacing_a_typed_line_all_the_way_out_reads_the_box_as_empty_again() {
    // #171: the incident this issue reports — start typing, backspace back out,
    // and (before this fix) `input_pending` stayed stuck true because every
    // individual backspace classified as `Neutral`, indistinguishable from an
    // arrow key. A subsequent delivery then held for the full 60s and aborted
    // instead of pasting into a pane whose box was, in fact, empty — "blocks
    // the loomux prompts" from the human's report.
    //
    // This models write_pty's fixed logic exactly (pty.rs): `Submit` resets the
    // counter to zero directly; everything else applies `box_occupancy_delta`,
    // clamped at zero. `xterm.js` delivers one write per keystroke, so three
    // typed characters and three backspaces arrive as six separate writes.
    use std::sync::atomic::Ordering;
    let counter = std::sync::atomic::AtomicI64::new(0);
    let feed = |data: &str| {
        match classify_human_input(data) {
            HumanInput::Submit => counter.store(0, Ordering::Relaxed),
            HumanInput::Content | HumanInput::Neutral => {
                let delta = box_occupancy_delta(data);
                if delta != 0 {
                    let cur = counter.load(Ordering::Relaxed);
                    counter.store((cur + delta as i64).max(0), Ordering::Relaxed);
                }
            }
        }
    };
    let pending = || counter.load(Ordering::Relaxed) > 0;

    // Human starts typing "abc" — box occupied.
    feed("a");
    feed("b");
    feed("c");
    assert!(pending(), "typed content must occupy the box");
    // ...then backspaces it all out, one keystroke at a time.
    feed("\u{7f}");
    feed("\u{7f}");
    assert!(pending(), "two of three characters backspaced — still occupied");
    feed("\u{7f}");
    assert!(!pending(), "the box is empty again once every typed character is backspaced out");

    // A delivery landing right after must paste immediately, not hold for 60s.
    let out = hold_for_human_input(pending, Duration::from_secs(60), HB_POLL);
    assert_eq!(out, PasteDecision::Paste { held_ms: 0 });

    // Over-backspacing an already-empty box must never go negative and get
    // "stuck occupied" on the next keystroke because of a lingering negative
    // counter absorbing it.
    feed("\u{7f}");
    feed("\u{7f}");
    assert!(!pending(), "backspacing past empty must clamp at zero, not go negative");
    feed("x");
    assert!(pending(), "a fresh keystroke after clamped-empty occupies the box normally");
}

// ---------- #133: atomic durable writes ----------

#[cfg(windows)]
#[test]
fn failed_task_write_leaves_board_intact() {
    // #133: the incident — a disk-full write over tasks.json truncated it and
    // wiped 13 live tasks. Fault-inject by making tasks.json read-only so the
    // atomic rename-over AND the direct-write fallback both fail; the previous
    // good board must survive, not come back empty.
    //
    // Windows-gated: rename-over-existing fails on a read-only *file* here — the
    // OS the incident happened on. POSIX rename keys on directory write, not
    // file perms, so this injection wouldn't bite there.
    let (reg, d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let t1 = reg.upsert_task(&g.id, "orch", None, patch(Some("keep me"), None, None)).unwrap();
    reg.upsert_task(&g.id, "orch", None, patch(Some("keep me too"), None, None)).unwrap();

    let board = d.path().join(g.id.as_str()).join("tasks.json");
    let before = fs::read_to_string(&board).unwrap();

    let mut perms = fs::metadata(&board).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&board, perms).unwrap();

    // A failed durable write must surface as an error, not silent data loss.
    let res = reg.upsert_task(&g.id, "orch", Some(&t1.id), patch(None, Some("in-progress"), None));
    assert!(res.is_err(), "a failed durable write must return Err, not swallow it");

    // The last good board is byte-for-byte intact — the whole point of #133.
    let after = fs::read_to_string(&board).unwrap();
    assert_eq!(after, before, "the previous good tasks.json survived the failed write");
    assert_eq!(reg.tasks(&g.id).len(), 2, "the board is not empty after a failed write");

    // Restore write so the TempDir can be cleaned up.
    let mut perms = fs::metadata(&board).unwrap().permissions();
    perms.set_readonly(false);
    fs::set_permissions(&board, perms).unwrap();
}

// ---------- #134: low-disk backstop ----------

// ---------- pane-only CLIs at group launch (#3939) ----------

// ── #407: promoting a standalone pane to orchestrator ───────────────────────
//
// No real CLI is ever launched (CLAUDE.md constraint 3): the promote path is
// driven through `promote_to_orchestrator_sync` and the composed `SpawnRequest`
// is INSPECTED, never executed, exactly as every other spawn-composition test
// in this file does. The claude session store the validation reads is a
// fixtured temp directory (`fixture_claude_session` + the thread-local override
// `set_claude_projects_root_for_test`), the same seam the orchestrator-resume
// tests above use.

/// Every group id with a `group.json` on disk. The building block for
/// [`group_fingerprints`], which is what the refusal tests actually assert on.
fn groups_on_disk(reg: &OrchRegistry) -> Vec<GroupId> {
    let mut out: Vec<GroupId> = fs::read_dir(reg.state_root())
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.path().join("group.json").is_file())
                .filter_map(|e| GroupId::parse(&e.file_name().to_string_lossy()).ok())
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// Every group's `group.json` text and audit-log length, keyed by id — "what
/// did that refusal touch?", which is the half of a refusal that is easy to get
/// wrong, and the half that is only *half* answered by a list of ids: a promote
/// can be refused after REWRITING an existing group rather than after creating
/// a new one, and the id list is identical either way. `group.json` carries a
/// `created_ms` stamped at each write, so a rewrite shows up here even when it
/// persists byte-identical guardrails.
///
/// Every refusal test asserts on this (rev-2 N3), including the five that run
/// against a state root with no groups at all, where it degrades to the same
/// emptiness check a name list would give — uniform, and one less thing for the
/// next person adding a refusal to have to choose between.
fn group_fingerprints(reg: &OrchRegistry) -> Vec<(GroupId, String, usize)> {
    let mut out: Vec<(GroupId, String, usize)> = groups_on_disk(reg)
        .into_iter()
        .map(|id| {
            let json = fs::read_to_string(reg.state_root().join(id.as_str()).join("group.json"))
                .unwrap_or_default();
            let audit = reg.audit_log(&id).len();
            (id, json, audit)
        })
        .collect();
    out.sort();
    out
}

