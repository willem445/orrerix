//! Forking a session, fork lineage, scratch worktree cleanup and the suggestion-only input box.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// #3318 — forking a session. F1: the claude fork line. F2: codex, pi and
// opencode lines, the builder's loud refusal for a CLI with no seam (#3331
// item 2), and the `fork_session` tool / `fork_agent` registry method.
// ---------------------------------------------------------------------------

const FORK_PARENT: &str = "11111111-2222-3333-4444-555555555555";
const FORK_CHILD: &str = "99999999-8888-7777-6666-555555555555";

/// One fork-test line: the string form for `cli`, with every other input held
/// at one value so two calls differ only in `session`/`resume`/`fork_of`.
fn fork_test_line(
    reg: &OrchRegistry,
    cli: &str,
    session: Option<&str>,
    resume: bool,
    fork_of: Option<&str>,
) -> Result<String, String> {
    reg.build_agent_command_ex(
        cli, "sonnet", workflow::ModelKnobs::default(), false, Path::new("C:/x/orrerix-w-1.config.toml"),
        None, Path::new("C:/data/group"), Path::new("C:/repo"), session, resume, Containment::None,
        &PersonaInject::default(), Role::Worker, None, fork_of,
    )
}

/// [`fork_test_line`]'s argv twin.
fn fork_test_argv(
    reg: &OrchRegistry,
    cli: &str,
    session: Option<&str>,
    resume: bool,
    fork_of: Option<&str>,
) -> Result<Vec<String>, String> {
    reg.build_agent_argv_ex(
        cli, "sonnet", workflow::ModelKnobs::default(), false, Path::new("C:/x/orrerix-w-1.config.toml"),
        None, Path::new("C:/data/group"), Path::new("C:/repo"), session, resume, Containment::None,
        &PersonaInject::default(), Role::Worker, None, fork_of,
    )
}

/// The fork line is the RESUME line plus exactly the documented token, and it
/// names the parent with `--resume` while pre-minting the child with
/// `--session-id` (`CLAUDE_FORK_PREMINTS_CHILD_ID`, live check L1 on #3318).
///
/// Asserted as a DIFFERENCE against the resume line rather than against a
/// literal: a fork must never be able to change the model, the permission mode,
/// the allow list or anything else a resume already got right, and a literal
/// would pass just as well if it had.
#[test]
fn a_claude_fork_line_is_the_resume_line_plus_exactly_the_fork_token() {
    let (reg, _d) = test_registry();
    let resume = fork_test_line(&reg, "claude", Some(FORK_PARENT), true, None).unwrap();
    let fork = fork_test_line(&reg, "claude", Some(FORK_CHILD), false, Some(FORK_PARENT)).unwrap();

    // The parent is still the session being opened, and the child's id is
    // pre-minted ahead of it.
    assert!(
        fork.starts_with(&format!("claude --session-id {FORK_CHILD} --resume {FORK_PARENT} ")),
        "fork line: {fork}"
    );
    // ...and the ONLY other difference from the resume line is the fork token.
    let normalised = fork
        .replace(
            &format!("--session-id {FORK_CHILD} --resume {FORK_PARENT}"),
            &format!("--resume {FORK_PARENT}"),
        )
        .replace(" --fork-session", "");
    assert_eq!(normalised, resume, "a fork must differ from a resume in the fork token alone");
    // The token is emitted once, and it is the documented spelling.
    assert_eq!(fork.matches("--fork-session").count(), 1, "fork line: {fork}");
}

/// **The constant is what decides, and this is the test that makes the
/// documented flip real.** `CLAUDE_FORK_PREMINTS_CHILD_ID` is compile-time, so
/// the counterfactual cannot be executed at runtime — but the assertion can
/// read the SAME constant the builder reads (through claude's row, since F2)
/// and require the line to agree with it. Flip the constant and the line
/// follows, and this still passes; flip it while the builder ignores it and
/// this goes red.
#[test]
fn the_claude_fork_arm_is_selected_by_the_constant_not_by_the_caller() {
    let (reg, _d) = test_registry();
    // The caller offers a child id in BOTH runs. What changes the answer is the
    // constant, so offering one and not getting it is the learned arm working.
    let line = fork_test_line(&reg, "claude", Some(FORK_CHILD), false, Some(FORK_PARENT)).unwrap();
    let argv = fork_test_argv(&reg, "claude", Some(FORK_CHILD), false, Some(FORK_PARENT)).unwrap();

    // The row carries the constant; the builder reads the row. Pinned so the
    // row cannot quietly stop carrying it.
    assert_eq!(
        cli_caps("claude").unwrap().fork.premints_child(),
        CLAUDE_FORK_PREMINTS_CHILD_ID,
        "claude's row must carry the L1 constant as its premints_child"
    );
    if CLAUDE_FORK_PREMINTS_CHILD_ID {
        assert!(
            line.starts_with(&format!("claude --session-id {FORK_CHILD} --resume {FORK_PARENT} ")),
            "pre-mint arm: {line}"
        );
        assert_eq!(
            argv.iter().take(5).cloned().collect::<Vec<_>>(),
            vec!["claude", "--session-id", FORK_CHILD, "--resume", FORK_PARENT]
        );
    } else {
        assert!(line.starts_with(&format!("claude --resume {FORK_PARENT} ")), "learned arm: {line}");
        assert!(
            !line.contains("--session-id"),
            "the learned arm pre-mints nothing, even when the caller offers an id: {line}"
        );
        assert!(!argv.iter().any(|t| t == "--session-id"), "{argv:?}");
    }

    // Either way the parent is named and the fork token is emitted once — the
    // half of the shape the constant does NOT get to change.
    assert!(line.contains(&format!("--resume {FORK_PARENT}")), "{line}");
    assert_eq!(line.matches("--fork-session").count(), 1, "{line}");
}

/// #3318 F2 — **opencode**: `--session <parent> --fork`. The fork line is the
/// resume line with exactly one token added, directly after the session it
/// forks ("use with `--continue` or `--session`"), and it carries no child id
/// even when offered one: opencode has no flag that could name it.
#[test]
fn an_opencode_fork_line_is_the_resume_line_plus_exactly_the_fork_token() {
    let (reg, _d) = test_registry();
    let resume = fork_test_line(&reg, "opencode", Some(FORK_PARENT), true, None).unwrap();
    let fork = fork_test_line(&reg, "opencode", Some(FORK_CHILD), false, Some(FORK_PARENT)).unwrap();
    assert_eq!(
        fork,
        resume.replacen(
            &format!("--session {FORK_PARENT}"),
            &format!("--session {FORK_PARENT} --fork"),
            1
        ),
        "an opencode fork is its resume line plus `--fork` after the session, and nothing else"
    );
    assert_ne!(fork, resume, "positive control: the two lines really differ");
    assert!(!fork.contains(FORK_CHILD), "opencode cannot pre-mint a child: {fork}");
}

/// #3318 F2 — **codex**: `fork <parent>` in the slot `resume <parent>` holds,
/// last on the line after every root option. Everything before it — `-C`, the
/// profile, the model — is the resume line's, byte for byte.
#[test]
fn a_codex_fork_line_is_the_resume_line_with_fork_in_the_subcommand_slot() {
    let (reg, _d) = test_registry();
    let resume = fork_test_line(&reg, "codex", Some(FORK_PARENT), true, None).unwrap();
    let fork = fork_test_line(&reg, "codex", Some(FORK_CHILD), false, Some(FORK_PARENT)).unwrap();
    assert!(resume.ends_with(&format!(" resume {FORK_PARENT}")), "the premise: {resume}");
    assert!(fork.ends_with(&format!(" fork {FORK_PARENT}")), "fork line: {fork}");
    assert_eq!(
        fork.strip_suffix(&format!(" fork {FORK_PARENT}")),
        resume.strip_suffix(&format!(" resume {FORK_PARENT}")),
        "a codex fork differs from its resume in the subcommand word alone"
    );
    assert!(!fork.contains(FORK_CHILD), "codex cannot pre-mint a child: {fork}");
    assert!(!fork.contains(" resume "), "a fork line resumes nothing: {fork}");
}

/// #3318 F2 — **pi**: `--session-id <child> --fork <parent>`. The installed pi
/// (0.85.1) accepts that pair and writes the child under the given id, so the
/// fork line is the child's FRESH line plus exactly `--fork <parent>`, placed
/// beside the id it composes with.
#[test]
fn a_pi_fork_line_is_the_childs_line_plus_exactly_fork_parent() {
    let (reg, _d) = test_registry();
    let fresh = fork_test_line(&reg, "pi", Some(FORK_CHILD), false, None).unwrap();
    let fork = fork_test_line(&reg, "pi", Some(FORK_CHILD), false, Some(FORK_PARENT)).unwrap();
    assert_eq!(
        fork,
        fresh.replacen(
            &format!("--session-id {FORK_CHILD}"),
            &format!("--session-id {FORK_CHILD} --fork {FORK_PARENT}"),
            1
        ),
        "a pi fork is the child's own line plus `--fork <parent>`, and nothing else"
    );
    assert_ne!(fork, fresh, "positive control: the two lines really differ");
    assert_eq!(fork.matches("--session-id").count(), 1, "one id flag, naming the child: {fork}");
}

/// The two spawn forms agree on the fork exactly as they agree on everything
/// else — the string line tokenizes to the argv vector — for every CLI with a
/// seam, since each spells its fork in a different place on the line.
#[test]
fn every_fork_line_tokenizes_to_its_argv_form() {
    let (reg, _d) = test_registry();
    let mut checked = 0;
    for cli in ["claude", "codex", "opencode", "pi"] {
        let line = fork_test_line(&reg, cli, Some(FORK_CHILD), false, Some(FORK_PARENT)).unwrap();
        let argv = fork_test_argv(&reg, cli, Some(FORK_CHILD), false, Some(FORK_PARENT)).unwrap();
        assert_eq!(shell_tokenize(&line), argv, "{cli}: argv must equal the tokenized fork line\n  line: {line}");
        assert!(argv.iter().any(|t| t == FORK_PARENT), "{cli}: the parent is on the line: {argv:?}");
        checked += 1;
    }
    assert_eq!(checked, 4);
    // Position, not just presence, for claude: the token must sit AFTER the
    // last `--allowedTools` value, never between that flag and its values (#610).
    let argv = fork_test_argv(&reg, "claude", Some(FORK_CHILD), false, Some(FORK_PARENT)).unwrap();
    let allow = argv.iter().position(|t| t == "--allowedTools").expect("allow flag");
    let forked = argv.iter().position(|t| t == "--fork-session").expect("fork flag");
    assert!(forked > allow, "fork token must not sever the allow list: {argv:?}");
}

/// **#3331 item 2 — the builder REFUSES a fork it cannot spell, in the row's
/// own words**, on both forms. F1's builder dropped `fork_of` silently here and
/// returned the plain line, which `fork_session` would have launched as though
/// it were a fork.
///
/// Each refused row carries its own control: the SAME call with `fork_of: None`
/// builds a line, so the `Err` is caused by the fork request and not by
/// anything else about the CLI. `hermes` is an unrecognized CLI and is in the
/// list on purpose — it falls through to claude's arm, and that arm must not
/// fork on its behalf.
///
/// copilot (#3898) is refused by the builder for a DIFFERENT reason than the
/// other two: it can fork, but only by a typed `/fork` in a Solo pane, so a
/// builder line — always a delegate's — is refused with
/// `fork_delegate_refusal`'s sentence, not with a "no fork" one.
#[test]
fn a_cli_with_no_fork_seam_is_refused_by_the_builder_in_its_own_words() {
    let (reg, _d) = test_registry();
    for cli in ["copilot", "gemini", "hermes", "agy"] {
        let want = fork_delegate_refusal(cli).unwrap_or_else(|| panic!("{cli} has no line fork"));
        let line = fork_test_line(&reg, cli, Some(FORK_PARENT), true, Some(FORK_PARENT));
        assert_eq!(line, Err(want.clone()), "{cli}: the string builder refuses with the row's note");
        let argv = fork_test_argv(&reg, cli, Some(FORK_PARENT), true, Some(FORK_PARENT));
        assert_eq!(argv, Err(want), "{cli}: the argv builder refuses identically");
        assert!(
            fork_test_line(&reg, cli, Some(FORK_PARENT), true, None).is_ok(),
            "{cli}: control — without a fork request the same call builds a line"
        );
    }
    // Positive control: a CLI WITH a seam is not refused by the same call.
    assert!(fork_test_line(&reg, "claude", Some(FORK_CHILD), false, Some(FORK_PARENT)).is_ok());
}

/// `fork_refusal` is the predicate a fork GESTURE asks, and it quotes the row's
/// own note so a rejected fork says what is missing rather than "unsupported".
#[test]
fn a_cli_with_no_fork_seam_is_refused_with_its_own_note() {
    // The five CLIs that can fork are the positive controls and they come
    // FIRST: a refusal test whose subject refuses everything passes just as
    // well broken. copilot joined them in #3898 (a typed `/fork`, Solo only).
    for cli in ["claude", "codex", "copilot", "opencode", "pi"] {
        assert_eq!(fork_refusal(cli), None, "{cli} has a fork seam (#3318 F2, #3898)");
    }
    for cli in ["gemini"] {
        let refusal = fork_refusal(cli).unwrap_or_else(|| panic!("{cli} must be refused"));
        assert!(refusal.contains(cli), "the refusal names the CLI: {refusal}");
        let ForkSeam::None(note) = cli_caps(cli).expect("row").fork else {
            panic!("{cli} has a fork seam but no argv fork exists for it");
        };
        assert!(refusal.contains(note), "the refusal quotes the row's note: {refusal}");
    }
    // An unknown CLI is refused too, rather than falling through to claude's arm.
    let unknown = fork_refusal("hermes").expect("an unknown CLI is refused");
    assert!(unknown.contains("hermes"), "{unknown}");
}

/// agy's typed fork takes no name (#3919). The command is typed bare, and no
/// marker follows it. The follow-up PR will learn the child from the pane's hook
/// file instead.
#[test]
fn agy_typed_fork_is_the_bare_command() {
    assert_eq!(slash_fork_text("agy", "my-pane-fork-3f9a2c"), Ok("/fork".to_string()));
    assert_eq!(cli_caps("agy").unwrap().fork.token(), Some("/fork"));
}

/// Every row states its fork position, and every `None` row explains it — the
/// same "empty is a claim, not an omission" rule `effort_note` already carries.
#[test]
fn every_cli_row_states_its_fork_position() {
    for caps in CLI_CAPS {
        match caps.fork {
            ForkSeam::Flag { flag, .. } | ForkSeam::ParentFlag(flag) => assert!(
                flag.starts_with("--") && flag.len() > 2,
                "{}: a fork flag must be a real token",
                caps.cli
            ),
            ForkSeam::Subcommand(word) => assert!(
                !word.starts_with('-') && !word.is_empty(),
                "{}: a fork subcommand is a word, not a flag",
                caps.cli
            ),
            ForkSeam::Slash(command) => assert!(
                command.starts_with('/') && command.len() > 1 && !command.contains(' '),
                "{}: a typed fork is one slash command",
                caps.cli
            ),
            ForkSeam::SlashBare(command) => assert!(
                command.starts_with('/') && command.len() > 1 && !command.contains(' '),
                "{}: a typed bare fork is one slash command",
                caps.cli
            ),
            ForkSeam::None(note) => assert!(
                note.len() > 20,
                "{}: a None fork row must explain itself",
                caps.cli
            ),
        }
    }
    // The set F2 wires, stated rather than left to be noticed in review: a
    // widened or narrowed table changes this list WITH the row. copilot since
    // #3898, as a typed fork.
    let mut wired: Vec<&str> = CLI_CAPS.iter().filter(|c| c.fork.token().is_some()).map(|c| c.cli).collect();
    wired.sort();
    assert_eq!(wired, vec!["agy", "claude", "codex", "copilot", "opencode", "pi"]);
    assert_eq!(cli_caps("copilot").unwrap().fork, ForkSeam::Slash("/fork"), "copilot's fork is its typed /fork");
    // …and exactly the CLIs that can name the child up front pre-mint one: pi
    // always, claude per L1. codex, opencode and copilot never can.
    for (cli, premints) in [("pi", true), ("codex", false), ("opencode", false), ("copilot", false)] {
        assert_eq!(cli_caps(cli).unwrap().fork.premints_child(), premints, "{cli}");
    }
}

// ---------- `fork_session` / `fork_agent` (#3318 F2) ----------

/// The one text a Solo fork pane may be TYPED (#3898): copilot's row command
/// and a marker held to one token of `[a-z0-9-]`, never `worktree`. The
/// positive control comes first — a grammar that refused everything would pass
/// every refusal below.
#[test]
fn the_typed_fork_text_is_the_rows_command_and_one_safe_marker() {
    assert_eq!(slash_fork_text("copilot", "my-pane-fork-3f9a2c"), Ok("/fork my-pane-fork-3f9a2c".to_string()));
    assert_eq!(slash_fork_text("copilot", "a"), Ok("/fork a".to_string()), "the shortest marker");
    let long = "a".repeat(64);
    assert_eq!(slash_fork_text("copilot", &long), Ok(format!("/fork {long}")), "64 is the cap, inclusive");
    for bad in [
        "",                     // nothing to name the child by
        "worktree",             // `/fork worktree` is a fork into a new git worktree
        "-x",                   // could read as an option
        "two words",            // NAME's parsing is undocumented — one token only
        "Upper",                // the frontend slugs to lowercase; anything else is not its marker
        "a/b",                  // a path-ish or command-ish character
        "x\r/fork y",           // a second line, i.e. a second command
        "@file",                // copilot's file-mention marker
    ] {
        assert!(slash_fork_text("copilot", bad).is_err(), "{bad:?} must be refused");
    }
    assert!(slash_fork_text("copilot", &"a".repeat(65)).is_err(), "65 is over the cap");
    // Only a typed-fork CLI may be typed a fork: this is not a door for
    // arbitrary text into a claude or gemini pane.
    for cli in ["claude", "codex", "opencode", "pi", "gemini", "hermes"] {
        assert!(slash_fork_text(cli, "ok").is_err(), "{cli} has no typed fork");
    }
}

/// `deliver_solo_fork` is the backend door the Solo gesture types `/fork`
/// through (#3898). Each refusal fires on exactly its own fact, and the
/// admitted call reaches the delivery queue: in a bare test registry there is
/// no app handle, so the admission is withdrawn with `no app handle` — which
/// is only reachable AFTER every refusal here has passed, and after the
/// `solo-fork-typed` row naming the parent and the marker is written.
#[test]
fn a_typed_fork_is_delivered_only_into_a_bound_copilot_solo_pane() {
    let (reg, _d) = test_registry();
    let parent = "11111111-2222-3333-4444-555555555555";
    let solo = |cli: &str, pty: Option<u32>| -> String {
        let p = reg.solo_prepare(cli, "C:/tmp/solo", "fork").unwrap();
        let id = p["agent_id"].as_str().unwrap().to_string();
        if let Some(pty) = pty {
            reg.solo_bind(&id, pty).unwrap();
        }
        id
    };
    let copilot = solo("copilot", Some(7101));
    // The admitted call first — the control every refusal below is measured
    // against.
    let err = reg.deliver_solo_fork(&copilot, parent, "fork-3f9a2c").expect_err("no app handle in a test");
    assert!(err.contains("no app handle"), "the call reached the delivery queue: {err}");
    let typed: Vec<_> =
        reg.audit_log(solo_group_id()).into_iter().filter(|e| e.action == "solo-fork-typed").collect();
    assert_eq!(typed.len(), 1, "one audited typed fork");
    assert_eq!(typed[0].detail["parent_session"], json!(parent));
    assert_eq!(typed[0].detail["marker"], json!("fork-3f9a2c"));
    assert_eq!(typed[0].detail["agent"], json!(copilot));

    let refusals: Vec<(String, String, &str, &str)> = vec![
        ("an unknown agent".into(), "solo-404".into(), "fork-1", "unknown agent"),
        ("a claude Solo pane".into(), solo("claude", Some(7102)), "fork-1", "no typed fork"),
        ("an unbound copilot Solo pane".into(), solo("copilot", None), "fork-1", "not bound"),
        ("a bad marker".into(), copilot.clone(), "worktree", "worktree"),
    ];
    for (what, agent, marker, needle) in refusals {
        let err = reg.deliver_solo_fork(&agent, parent, marker).expect_err(&what);
        assert!(err.contains(needle), "{what}: {err}");
        assert!(!err.contains("no app handle"), "{what}: refused before the queue: {err}");
    }
    // A parent that is not a session id never reaches a delivery either.
    let err = reg.deliver_solo_fork(&copilot, "../x", "fork-1").expect_err("bad parent");
    assert!(err.contains("not a session id"), "{err}");
    // A DELEGATE is not a Solo pane, whatever its CLI.
    let g = reg.create_group("C:/tmp/repo", Guardrails { agent_cli: "copilot".into(), ..rails() }).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "", false, None).unwrap();
    reg.set_pty_for_test(&w.id, 7103);
    let err = reg.deliver_solo_fork(&w.id, parent, "fork-1").expect_err("a delegate");
    assert!(err.contains("standalone pane"), "{err}");
    assert_eq!(
        reg.audit_log(solo_group_id()).into_iter().filter(|e| e.action == "solo-fork-typed").count(),
        1,
        "no refused call was audited as typed"
    );
}

/// The roster field is additive in both directions: a pre-F2 row decodes to
/// `None`, and a row that is not a fork never GAINS the key on a rewrite.
#[test]
fn forked_from_is_additive_on_the_durable_roster() {
    let old = r#"{"id":"w-1","role":"worker","name":"w","session":"s","cwd":"C:/r","status":"running","updated_ms":1}"#;
    let rec: AgentRecord = serde_json::from_str(old).unwrap();
    assert_eq!(rec.forked_from, None, "a pre-F2 row reads as not-a-fork");
    let back = serde_json::to_string(&rec).unwrap();
    assert!(!back.contains("forked_from"), "a non-fork row does not gain the key: {back}");
    let fork = AgentRecord { forked_from: Some("p".into()), ..rec };
    assert!(serde_json::to_string(&fork).unwrap().contains(r#""forked_from":"p""#));
}

// ---------------------------------------------------------------------------
// #3368 — a fork's name and its parent, as the session browser reads them.
// ---------------------------------------------------------------------------

// ───────── #3443: a reviewer's scratch worktree goes with its pane ─────────

// ---- #3426: an input box holding only the CLI's own suggestion is idle ----
//
// After a turn, Claude Code writes a guess at the next prompt into its empty
// input box as placeholder text, painted faint (chalk `dim`, SGR 2) with the
// block cursor in inverse over its first character while the terminal has
// focus. As TEXT that row is `❯ <content>`: a pointer-option row to the ring and
// to `pointer_rendered`, and a composer that is not empty to
// `idle_prompt_row_rendered`. Pane w-3078 was held thirty minutes on exactly
// that, with `idle_row:false` on every record, so #903's idle release never
// fired and the fifteen-minute override never collected an idle read.

/// One Claude Code screen after a finished turn: prose, the turn footer, the
/// composer between its two rules, and a faint statusline. `composer` is the
/// raw bytes of the input row AFTER the `❯ ` — the thing each test varies.
fn claude_idle_screen(prose: &str, composer: &str) -> Vec<u8> {
    let rule = "─".repeat(60);
    let row = format!("❯ {composer}");
    painted(&[
        prose,
        "",
        "✻ Worked for 27s · done 5:30 PM",
        "",
        rule.as_str(),
        row.as_str(),
        rule.as_str(),
        "  \x1b[2m⏵⏵ auto mode on (shift+tab to cycle)\x1b[22m",
    ])
}

const SUGGESTION_3426: &str = "main is green now — rebase onto origin/main and re-run CI";

/// The suggestion as a focused pane paints it: inverse first character (the
/// cursor), faint remainder.
fn suggestion_focused() -> String {
    let mut chars = SUGGESTION_3426.chars();
    let first = chars.next().unwrap();
    format!("\x1b[7m{first}\x1b[27m\x1b[2m{}\x1b[22m", chars.as_str())
}

/// …and as an unfocused one paints it: all faint, no cursor.
fn suggestion_unfocused() -> String {
    format!("\x1b[2m{SUGGESTION_3426}\x1b[22m")
}

/// Both readings from ONE raw stream, the way production's `question_sample`
/// takes them — the grid through `question_visible`, which is the change.
fn sample_3426(raw: &[u8]) -> QuestionSample {
    QuestionSample {
        ring: Some(raw[raw.len().saturating_sub(4096)..].to_vec()),
        visible: question_visible(raw, 100, 20),
    }
}

/// Run one poll of the production predicate; return (holding, witness).
fn poll_3426(raw: Vec<u8>) -> (bool, Option<QuestionWitnessed>) {
    let witness: QuestionWitness = Default::default();
    let pred = question_hold_predicate_sampled(
        move || sample_3426(&raw),
        None,
        Some(std::rc::Rc::clone(&witness)),
        Vec::new(),
    );
    let holding = pred();
    let seen = witness.borrow().clone();
    (holding, seen)
}

#[test]
fn an_idle_pane_whose_box_holds_only_the_cli_suggestion_takes_the_delivery() {
    let prose = "● Rebased #3414 onto origin/main and pushed; reporting once CI is green.";
    for (label, composer) in [("focused", suggestion_focused()), ("unfocused", suggestion_unfocused())] {
        let raw = claude_idle_screen(prose, &composer);

        // Positive control: the wedge is really in this fixture. The ring fires
        // on the suggestion row itself, and the pre-#3426 composition (plain
        // `render_visible`) holds on it.
        let control = raw.clone();
        let pred = question_hold_predicate_sampled(
            move || QuestionSample {
                ring: Some(control.clone()),
                visible: trustworthy_composition(
                    loomux_lib::orchestration::termgrid::render_visible(&control, 100, 20),
                ),
            },
            None,
            None,
            Vec::new(),
        );
        assert!(pred(), "{label}: control — the text-only composition must hold on the suggestion row");

        let (holding, seen) = poll_3426(raw);
        let seen = seen.unwrap_or_else(|| panic!("{label}: the ring must still match, or nothing was tested"));
        assert_eq!(seen.matched.signal, "pointer-option", "{label}: the suggestion row is what fired");
        assert!(
            !holding,
            "{label}: an idle pane showing only the CLI's suggestion must take the delivery: {seen:?}"
        );
        assert_eq!(seen.grid, GridEvidence::IdlePrompt, "{label}: released as an idle composer");
        assert!(
            seen.idle_row,
            "{label}: the override's own term must read the suggestion-only box as idle, \
             never as the human's typing"
        );
    }
}

#[test]
fn the_incidents_prose_match_is_released_by_a_suggestion_only_composer() {
    // w-3078's recorded match was `prose-permission-phrase` on prose still on
    // screen (`grid: still-rendered`) — the class #903's idle release exists
    // for. The grid must answer `IdlePrompt` for it with the suggestion in the
    // box, which is the release the suggestion was blocking.
    let prose = "● Rebased; waiting for your go-ahead before acting on the note.";
    let m = prompt_wait_match(prose).expect("control: the prose alone matches");
    assert_eq!(m.signal, "prose-permission-phrase");
    for composer in [suggestion_focused(), suggestion_unfocused()] {
        let raw = claude_idle_screen(prose, &composer);
        let visible = question_visible(&raw, 100, 20).expect("a populated screen composes");
        assert!(visible.contains("waiting for your"), "control: the matched prose is on screen");
        assert_eq!(
            grid_evidence_for(&m, Some(Composed::plain(&visible))),
            GridEvidence::IdlePrompt,
            "the suggestion must not stop the idle-composer release:\n{visible}"
        );
    }
}

#[test]
fn a_line_the_human_typed_still_holds() {
    let prose = "● Rebased #3414 onto origin/main and pushed; reporting once CI is green.";
    let rest: String = SUGGESTION_3426.chars().skip(1).collect();
    for (label, composer) in [
        // Typed at normal intensity, the cursor an inverse space after it.
        ("typed", format!("{SUGGESTION_3426}\x1b[7m \x1b[27m")),
        // Typed text beside faint text: one normal cell refuses the lot.
        ("mixed", format!("wait\x1b[2m {SUGGESTION_3426}\x1b[22m")),
        // An inverse first cell is allowed only because the rest is faint —
        // here the rest is typed.
        ("cursor-on-typed", format!("\x1b[7mm\x1b[27m{rest}")),
    ] {
        let (holding, seen) = poll_3426(claude_idle_screen(prose, &composer));
        let seen = seen.unwrap_or_else(|| panic!("{label}: the ring must match"));
        assert!(holding, "{label}: a line a human could have typed must still hold");
        assert!(!seen.idle_row, "{label}: and must not feed the override an idle read");
    }
}

#[test]
fn a_real_dialog_still_holds_with_a_faint_prompt_row_above_it() {
    // A permission dialog: its highlighted choice is painted at normal
    // intensity, so the lowest prompt-glyph row is the dialog's and nothing is
    // cleared. The faint `❯` row ABOVE it is transcript; clearing it too would
    // hand the override an "empty composer" over a live dialog.
    let raw = painted(&[
        "\x1b[2m❯ run the tests again\x1b[22m",
        "",
        "Bash command",
        "  npm test",
        "Do you want to proceed?",
        "❯ 1. Yes",
        "  2. No, and tell Claude what to do differently",
        "\x1b[2mEsc to cancel\x1b[22m",
    ]);
    let (holding, seen) = poll_3426(raw);
    let seen = seen.expect("the ring must match the dialog");
    assert!(holding, "a live dialog must hold: {seen:?}");
    assert!(!seen.idle_row, "and the override must not read an idle composer on it");

    let (holding, _) = poll_3426(FIX_CLAUDE_ASK.as_bytes().to_vec());
    assert!(holding, "AskUserQuestion (faint footer, no pointer glyph) must still hold");
}

#[test]
fn residual_a_faint_prompt_row_above_a_glyphless_dialog_reads_as_an_idle_composer() {
    // The residual `docs/design/question-gate-authorship.md` states, pinned so
    // the disclosure cannot go false silently. With no prompt glyph in the
    // dialog, the lowest glyph-led row is whatever faint row sits above it (here
    // a past prompt; a dim `$`/`>` hint line would do the same), and it is
    // cleared: the WEAK idle reading turns true. The gate itself still holds, on the
    // menu structure the strong reading requires to be absent.
    let raw = painted(&[
        "\x1b[2m❯ pick an auth approach\x1b[22m",
        "Which authentication approach should we use?",
        "\x1b[7m  1. OAuth 2.0 with PKCE  \x1b[27m",
        "   2. Personal access tokens",
        "\x1b[2mEnter to select · ↑↓ to navigate · Esc to cancel\x1b[22m",
    ]);
    let (holding, seen) = poll_3426(raw);
    let seen = seen.expect("the ring must match the footer");
    assert!(holding, "the strong reading still holds on the menu structure: {seen:?}");
    assert!(seen.idle_row, "the residual: the weak reading reads this as an idle composer");
}

// ---------------------------------------------------------------------------
