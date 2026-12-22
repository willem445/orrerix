//! The pi and codex CLIs.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ── pi (#2126 P1) ──────────────────────────────────────────────────────────

/// The pi rails the tests below run a group on. No planner block: `cli_can_host`
/// refuses one on pi (see `pi_is_a_spawnable_cli_with_a_containment_ceiling`),
/// and declaring one here would make every spawn in this section fail for a
/// reason none of them is about.
fn pi_rails() -> Guardrails {
    Guardrails {
        max_agents: 4,
        agent_cli: "pi".into(),
        blocks: workflow::default_roster(&[
            (Role::Orchestrator, "", ""),
            (Role::Worker, "", ""),
            (Role::Reviewer, "", ""),
        ]),
        auto_ops: false,
        idle_kill_minutes: 0,
        max_spawns_per_hour: 0,
        watchdog_stall_minutes: 0,
        ..Guardrails::default()
    }
}

/// **The panic hazard, closed by data rather than by memory** (#2126).
///
/// `solo_prepare` derives `has_seam` from `CLI_CAPS` and then matches the
/// per-CLI MCP FLAG STRING. Before this, the fall-through arm was an
/// `unreachable!()` — so a row landing with `mcp_argv_seam: true` and no arm
/// beside it would have panicked inside a synchronous `#[tauri::command]`
/// running inline on the webview thread, which is an ABORT and not a degrade
/// (CLAUDE.md constraint 10). pi is the first row to make that pairing real
/// since PR #323 recorded the trap.
///
/// This drives the real function over every seam row in the table, so the row
/// and the arm cannot come apart in a later edit: a new `mcp_argv_seam: true`
/// row with no arm reddens HERE, on a test naming the CLI, instead of taking
/// the app down on somebody's first solo launch.
#[test]
fn every_argv_seam_cli_has_a_solo_mcp_arm() {
    let (reg, dir) = test_registry();
    let cwd = dir.path().to_string_lossy().into_owned();
    let seam: Vec<&str> = CLI_CAPS.iter().filter(|c| c.mcp_argv_seam).map(|c| c.cli).collect();
    for expect in ["pi", "codex"] {
        assert!(
            seam.contains(&expect),
            "this test is vacuous unless the table really has {expect} as a seam CLI: {seam:?}"
        );
    }
    for cli in seam {
        let out = reg
            .solo_prepare(cli, &cwd, &format!("solo-{cli}"))
            .unwrap_or_else(|e| panic!("solo_prepare({cli}) must not fail: {e}"));
        let args = out["mcp_args"].as_str().unwrap_or_default();
        // The flag string must name the artifact loomux just wrote for this
        // pane, and WHICH substring says so is per-CLI.
        //
        // This used to be `args.contains("mcp")`, which was true of every seam
        // CLI only while every seam flag was literally `--mcp-config` /
        // `--additional-mcp-config`. codex (#2515 C1) took the specimen out of
        // that class: its seam is `-p <profile>`, one indirection further out,
        // and the word "mcp" appears nowhere on its line. Per CLAUDE.md the
        // property is relocated onto a witness that still distinguishes rather
        // than relaxed to fit — so the map below is TOTAL over the seam set,
        // and a new seam CLI panics here asking for its row instead of
        // silently passing on a substring that means nothing for it.
        let want = match cli {
            "claude" | "copilot" | "pi" => "mcp",
            // Not "-p": that is two characters and would match almost any
            // path. The generated profile NAME is the thing only this pane's
            // own artifact can supply.
            "codex" => "orrerix-solo-",
            other => panic!(
                "{other} is declared argv-seam but this test has no row saying what its solo \
                 flags must contain — add one beside the `solo_prepare` arm rather than \
                 weakening the assertion"
            ),
        };
        assert!(
            args.contains(want),
            "{cli} is declared argv-seam, so solo_prepare must produce flags naming this pane's \
             own generated config (expected to contain {want:?}) — an empty string here is the \
             arm that used to be `unreachable!()`: {out}"
        );
        assert_eq!(
            out["delivery_only"],
            json!(false),
            "{cli} carries a real token, so the pane must be advertised as a FULL channel \
             member — `delivery_only` and the flags it depends on must not disagree: {out}"
        );
    }
    // The control: a NON-seam CLI is delivery-only and carries no flags, so
    // the loop above is asserting something the function can actually get
    // wrong rather than a property of every input.
    let gem = reg.solo_prepare("gemini", &cwd, "solo-gemini").expect("gemini solo must not fail");
    assert_eq!(gem["mcp_args"], json!(""), "{gem}");
    assert_eq!(gem["delivery_only"], json!(true), "{gem}");
}

/// The store watcher (#2515 C1, T1.6): a codex pane finds its own session by
/// the directory it runs in, refuses a contest, and never takes a session
/// another pane in the group has already claimed.
///
/// Every property here is one a wrong watcher gets wrong in its own direction,
/// and the CONTEST one is the reason this is not `Option<String>`: several
/// panes in a group routinely share a directory, so "two matched" is a
/// recurring answer rather than an edge case, and resolving it by taking the
/// newest would hand a pane somebody else's conversation.
#[test]
fn a_codex_pane_finds_its_session_by_cwd_after_the_baseline_and_refuses_a_contest() {
    use loomux_lib::sessions::{codex_session_ids, newest_new_codex_session, CodexIdentified};
    use std::collections::HashSet;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("sessions");
    let mine = "C:/repo/worktree-a";
    let theirs = "C:/repo/worktree-b";

    // Two rollouts that existed BEFORE the spawn, in two different date dirs —
    // a pane booting across local midnight lands in tomorrow's, so the walk
    // must not be scoped to one day.
    write_codex_rollout(&root, ("2026", "09", "04"), "old-a", mine);
    write_codex_rollout(&root, ("2026", "09", "05"), "old-b", mine);
    let baseline = codex_session_ids(&root);
    assert_eq!(baseline.len(), 2, "the baseline must see BOTH date dirs: {baseline:?}");

    let none = HashSet::new();
    // Nothing new yet: the ordinary answer for a booting pane, and the one
    // that must not be `Found` — the two files above are in this very
    // directory, so a watcher that ignored the baseline would bind one.
    assert_eq!(newest_new_codex_session(&root, &baseline, mine, &none), CodexIdentified::None);

    // A new rollout in ANOTHER directory is not this pane's, however new it is.
    write_codex_rollout(&root, ("2026", "09", "05"), "new-elsewhere", theirs);
    assert_eq!(
        newest_new_codex_session(&root, &baseline, mine, &none),
        CodexIdentified::None,
        "a cwd mismatch must never fall back to `the newest fresh session` — that is copilot's \
         rule, and it is wrong here because codex writes cwd in the FIRST line"
    );

    // The happy path.
    write_codex_rollout(&root, ("2026", "09", "05"), "new-mine", mine);
    assert_eq!(
        newest_new_codex_session(&root, &baseline, mine, &none),
        CodexIdentified::One("new-mine".into())
    );

    // A second pane in the SAME directory: refused, never guessed.
    write_codex_rollout(&root, ("2026", "09", "05"), "new-sibling", mine);
    assert_eq!(
        newest_new_codex_session(&root, &baseline, mine, &none),
        CodexIdentified::Contested(2)
    );

    // …unless the sibling's id is already claimed by another pane, which is
    // exactly what resolves the ordinary two-panes-one-worktree case.
    let claimed: HashSet<String> = ["new-sibling".to_string()].into_iter().collect();
    assert_eq!(
        newest_new_codex_session(&root, &baseline, mine, &claimed),
        CodexIdentified::One("new-mine".into())
    );

    // A pane with no recorded directory matches NOTHING rather than everything
    // — the fail-closed direction, and the one an `is_empty()` slip inverts.
    assert_eq!(newest_new_codex_session(&root, &baseline, "", &none), CodexIdentified::None);
}

/// A torn header is `Waiting`, not a wrong binding — the mid-write case a poll
/// on a five-second tick will hit sooner or later.
///
/// Separate from the test above because it is about a file that exists and
/// cannot be read, which is a different question from a file that names a
/// different directory. A watcher that treated an unreadable header as "close
/// enough" would bind whatever appeared next.
#[test]
fn a_torn_codex_header_leaves_the_watcher_waiting_rather_than_binding() {
    use loomux_lib::sessions::{newest_new_codex_session, CodexIdentified};
    use std::collections::HashSet;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("sessions");
    let dir = root.join("2026").join("09").join("05");
    std::fs::create_dir_all(&dir).unwrap();
    // Half a header line — what a reader sees between codex's write and its
    // flush.
    std::fs::write(
        dir.join("rollout-2026-09-05T10-00-00-torn.jsonl"),
        "{\"timestamp\":\"2026-09-05T10:00:00.000Z\",\"type\":\"session_me",
    )
    .unwrap();
    let empty = HashSet::new();
    assert_eq!(
        newest_new_codex_session(&root, &empty, "C:/repo/worktree-a", &empty),
        CodexIdentified::None,
        "an unreadable header must not match — the next poll reads it whole"
    );
    // The control: the same file, written whole, DOES match. Without this the
    // assertion above passes just as well against a walker that finds nothing
    // at all.
    write_codex_rollout(&root, ("2026", "09", "05"), "whole", "C:/repo/worktree-a");
    assert_eq!(
        newest_new_codex_session(&root, &empty, "C:/repo/worktree-a", &empty),
        CodexIdentified::One("whole".into())
    );
}

/// codex's approval overlays read as WAITING FOR INPUT (#2515 C1, T1.7).
///
/// There is no codex arm in `prompt_wait_match` and there must not be one: the
/// detector is CLI-generic on purpose, and the claim worth pinning is that
/// codex's dialogs fall inside the generic tokens rather than that someone
/// remembered to add them. Without this, an attended codex pane raising an
/// approval overlay would look idle — the attention system would never surface
/// it, and a human would find the pane stopped with no notice hours later.
///
/// **The fixtures are the vendor's own snapshots, verbatim.** Cut from
/// `tui/src/bottom_pane/snapshots/…approval_overlay…snap` at the pinned tag
/// rather than written from the plan's paraphrase, because the thing under test
/// is whether loomux's tokens match text codex actually paints. A fixture
/// written from a description would be testing the description.
///
/// The footer is read only from the last three painted lines, so each fixture
/// keeps its trailing blank/footer structure rather than being trimmed to the
/// interesting line.
#[test]
fn codex_approval_overlays_read_as_waiting_for_input() {
    // `…__approval_overlay_cross_thread_prompt.snap` — the commonest one, and
    // the one an unattended pane must never see.
    let exec = "\n  Would you like to run the following command?\n\
                \n  Reason: need filesystem access\n\
                \n  $ cat /tmp/readme.txt\n\
                \n› 1. Yes, proceed (y)\n\
                  2. No, and tell Codex what to do differently (esc)\n\
                \n  Press enter to confirm or esc to cancel\n";
    // `…__network_exec_prompt.snap` — a different title and a four-option list.
    let network = "  Do you want to approve network access to \"example.com\"?\n\
                   \n  Reason: network request blocked\n\
                   \n› 1. Yes, just this once (y)\n\
                     2. Yes, and allow this host for this conversation (a)\n\
                     3. Yes, and allow this host in the future (p)\n\
                     4. No, and tell Codex what to do differently (esc)\n\
                   \n  Press enter to confirm or esc to cancel\n";
    // `…__approval_overlay_permissions_prompt.snap` — the permissions grant.
    let perms = "  Would you like to grant these permissions?\n\
                 \n  Reason: need workspace access\n\
                 \n› 1. Yes, grant these permissions for this turn (y)\n\
                   2. Yes, grant for this turn with strict auto review (r)\n\
                   3. Yes, grant these permissions for this session (a)\n\
                   4. No, continue without permissions (d)\n\
                 \n  Press enter to confirm or esc to cancel\n";

    for (name, tail) in [("exec", exec), ("network", network), ("permissions", perms)] {
        let m = prompt_wait_match(tail);
        assert!(
            m.is_some(),
            "codex's {name} overlay must read as waiting for input — an attended codex pane \
             raising one would otherwise look idle, and nothing would tell the human:\n{tail}"
        );
    }

    // **The two signals, isolated.** The three fixtures above carry BOTH a
    // numbered menu and the footer, so they cannot tell which one is doing the
    // work — and a version of this test that only used them stayed green when
    // `"1. yes"` was removed from `NUMBERED_MENU_TOKENS` (round 16 of this
    // slice's wave). Detection surviving is the right BEHAVIOUR and the wrong
    // assertion: it made the test insensitive to losing either signal.
    //
    // So each half is fed on its own. That codex paints both is real robustness
    // — the attention system keeps working if the vendor rewords one — but it is
    // robustness only while BOTH still match, which is what these two pin.
    // The numbered menu ALONE: codex's own option rows, with the selection
    // pointer on none of them (in a real overlay it marks exactly one) and no
    // footer. This is the fixture that reddens when `"1. yes"` leaves
    // `NUMBERED_MENU_TOKENS`.
    let menu_only = "  1. Yes, proceed (y)\n\
                       2. No, and tell Codex what to do differently (esc)\n";
    assert!(
        prompt_wait_match(menu_only).is_some(),
        "codex's numbered menu must be matched on its own, with neither the pointer nor the \
         footer to carry it:\n{menu_only}"
    );

    // The selection pointer ALONE — the signal that made the first version of
    // this isolation useless, so it is pinned rather than merely avoided.
    let pointer_only = "  Would you like to run the following command?\n\
                        \n› Yes, proceed\n";
    assert!(
        prompt_wait_match(pointer_only).is_some(),
        "codex marks its highlighted option with a leading pointer, which is a signal in its \
         own right:\n{pointer_only}"
    );
    // The footer ALONE. The title line is inert — no token list matches
    // "would you like to run…", which is checkable and worth stating, because a
    // fixture whose title carried a signal would prove nothing about the footer.
    let footer_only = "  Would you like to run the following command?\n\
                       \n  Press enter to confirm or esc to cancel\n";
    assert!(
        prompt_wait_match(footer_only).is_some(),
        "codex's footer must be matched on its own, with no numbered menu to carry it:\n\
         {footer_only}"
    );

    // The negative control, and it is the half that makes the three above mean
    // something. A finished codex turn that merely TALKS about a command must
    // not read as a question — otherwise the detector would fire on ordinary
    // prose and the assertions above would be about nothing.
    let answered = "  I ran `cat /tmp/readme.txt` and it printed the readme.\n\
                    \n  The next step is to update the docs; say the word and I will.\n";
    assert!(
        prompt_wait_match(answered).is_none(),
        "a finished turn must not read as a question:\n{answered}"
    );
}

/// The launcher's autopilot toggle and the group spawn must MEAN THE SAME
/// THING on pi (#101), and on pi that meaning is "nothing".
///
/// Asserted as an equality against the shared atom rather than as two
/// independent "is empty" checks: two empty strings agree by accident, one
/// shared constant agrees by construction.
#[test]
fn pi_launcher_and_group_paths_share_one_unattended_atom() {
    assert_eq!(
        single_pane_autopilot_flags("pi"),
        PI_UNATTENDED_FLAGS,
        "the launcher toggle must build the same posture the group spawn does"
    );
    assert!(
        PI_UNATTENDED_FLAGS.is_empty(),
        "pi has no permission prompts to bypass — this is a measured claim about the vendor, \
         and `pi_launch_flags_per_posture` pins its consequence (attended == unattended)"
    );
    // The control: the atom is NOT empty for every CLI, so "they agree" is a
    // real agreement rather than the default arm answering both.
    assert!(
        !single_pane_autopilot_flags("opencode").is_empty(),
        "opencode DOES have an unattended flag — without this, the assertion above would hold \
         for a `single_pane_autopilot_flags` that returned empty for everything"
    );
}

/// Antigravity's Solo autopilot toggle (#3919, decision D3). On adds the
/// unattended flag, which agy's permission page names `always-proceed`. Off
/// adds nothing, and the pane runs in agy's default mode. The literal is pinned
/// on purpose, because it is a claim about the vendor.
#[test]
fn agy_autopilot_toggle_adds_only_the_unattended_flag() {
    assert_eq!(single_pane_autopilot_flags("agy"), "--dangerously-skip-permissions");
    // The control: an unknown program adds nothing, so the arm above is not the default arm.
    assert_eq!(single_pane_autopilot_flags("agy-not-a-cli"), "");
}

