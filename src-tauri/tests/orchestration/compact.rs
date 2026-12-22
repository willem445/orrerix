//! The compact nudge, its hooks (PreCompact, promptsubmit) and the delivery-confirmation tiers.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ---------- compact-nudge: periodic /compact at natural lulls (#287) ----------

/// Guardrails on Claude with compact-nudge set to `minutes` (0 = off) for the
/// given `roles` (lowercase `Role::as_str()` names), other fields mirroring
/// `rails()`.
pub(crate) fn compact_rails(minutes: u32, roles: &[&str]) -> Guardrails {
    Guardrails {
        compact_nudge_minutes: minutes,
        compact_nudge_roles: roles.iter().map(|s| s.to_string()).collect(),
        // #429: explicit opt-out — this helper is for compact-nudge/idle-tick
        // coexistence tests, not the intake gate; without this, `rails()`'s
        // unset `intake_poll_minutes` smart-defaults ON the moment
        // `set_autonomous` is called and a repeated idle-tick assertion below
        // would silently start exercising suppression instead.
        intake_poll_minutes: Some(0),
        ..rails()
    }
}

/// rev-42 delta (round 2): a `delivery_confirmations` map reporting a
/// CONFIRMED delivery to `agent_id` at `submit_sent_ms` — what a real
/// `deliver_prompt` background thread would eventually record, supplied
/// directly since unit tests have no live pty/app handle to exercise it for
/// real (see `DeliveryConfirmation`'s doc). `from` is the PRE-RENAME host
/// sender on purpose (#1153 phase 3): every existing caller uses this to
/// simulate this app's OWN reinjection delivery confirming, never a
/// human/other-agent message, and a confirmation restored from a record
/// written before the flag day is exactly what `brand::is_host_actor` has to
/// keep recognising for the inference-arm cooldown to hold across an upgrade.
pub(crate) fn confirmed_delivery(agent_id: &str, submit_sent_ms: u64) -> HashMap<String, DeliveryConfirmation> {
    [(agent_id.to_string(), DeliveryConfirmation { submit_sent_ms, confirmed: true, from: "loomux".to_string() })]
        .into_iter()
        .collect()
}

/// Group with a live (Running, headless) orchestrator and compact-nudge
/// enabled for `minutes` on the default (orchestrator-only) role set. Returns
/// (reg, tempdir, group id, orchestrator id).
pub(crate) fn compact_nudge_setup(minutes: u32) -> (OrchRegistry, tempfile::TempDir, GroupId, String) {
    let (reg, dir) = test_registry();
    let g = reg.create_group("C:/tmp/repo", compact_rails(minutes, &["orchestrator"])).unwrap();
    let o = reg.spawn_agent(&g.id, Role::Orchestrator, "orch", "", false, None).unwrap();
    (reg, dir, g.id, o.id)
}

/// Write a hook marker file with an EXPLICIT mtime, `offset_ms` (signed)
/// after `base_ms` (both real wall-clock ms since the epoch) — never a bare
/// `fs::write` right after spawning an agent, whose own `started_ms` is
/// sampled from the SAME real clock a few statements earlier: two real-clock
/// reads landing in the same millisecond (or a filesystem mtime-write
/// buffering delay) would otherwise make the product's `ts >= a.started_ms`
/// gate an intermittent test flake instead of a deterministic pass/fail.
pub(crate) fn write_hook_marker(path: &Path, base_ms: u64, offset_ms: i64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let f = fs::File::create(path).unwrap();
    let ms = (base_ms as i64 + offset_ms).max(0) as u64;
    f.set_modified(UNIX_EPOCH + Duration::from_millis(ms)).unwrap();
}

// ─────────────── #417 correction round: Copilot's own PreCompact hook ───────────────
//
// An earlier round of this feature wrongly asserted Copilot has no compaction hooks at
// all upstream. It does: `preCompact` (docs.github.com/en/copilot/reference/hooks-
// reference), with a payload nearly identical to Claude's. What it does NOT have is any
// `sessionStart` source value indicating a post-compaction resume (`source` is exactly
// `"startup" | "resume" | "new"` — confirmed by the docs, not ambiguous) or a
// `postCompact` event of any kind — so Copilot gets the TRUSTED ARM half of #417
// (`compact_pending_trusted = true`, same as Claude's own `precompact`-only case) but
// never the native-`additionalContext` / N3-suppression half, which stays Claude-only.
// The marker-consumption path itself (the B1 fix: `ts >= a.started_ms`, delete-on-
// consume) is CLI-agnostic — it reads `<group_dir>/hooks/<agent_id>.precompact.json`
// with no idea which CLI wrote it, so the tests below reuse it unchanged; only the
// SETUP (a copilot-CLI group) and the one new CLI-admission gate differ from the
// Claude tests above.

// ───────── rev-4 review round 3: PreCompact can BLOCK compaction — exit-0 safety ─────────
//
// Claude's own hooks reference (code.claude.com/docs/en/hooks) confirms `PreCompact` is a
// BLOCKING event: exit code 2 (or `{"decision":"block"}`) prevents the compaction from
// happening at all. Copilot's reference documents the same for its own `preCompact`. A
// marker-write failure (a full disk, a permissions problem, a path collision) must degrade
// to "no hook signal, the inference tier still catches it" — NEVER to "the user's
// compaction silently didn't happen." These tests run the ACTUAL generated script/command
// text under an induced failure and assert the real process exit code, rather than
// reasoning about shell semantics from the Rust side only.

/// `sh` to run a hook script with — `locate_sh_exe`'s absolute Windows path, or a bare `sh`
/// (a POSIX guarantee) everywhere else. `None` only when Windows genuinely has no `sh.exe`
/// anywhere (same "skip, don't fail" precedent as the #335 shim tests).
pub(crate) fn resolve_test_sh() -> Option<String> {
    #[cfg(windows)]
    {
        locate_sh_exe()
    }
    #[cfg(not(windows))]
    {
        Some("sh".to_string())
    }
}

// ─────── #112: the `promptsubmit` hook arm — real-execution safety + content tests ───────
//
// SAFETY-CRITICAL (see `COMPACT_HOOK_SCRIPT`'s doc): `UserPromptSubmit` exit code 2
// ERASES the user's prompt, and exit-0 stdout is injected as context the model sees.
// So this arm is held to a STRICTER bar than precompact/sessionstart-compact above —
// not just "always exits 0" but "never prints anything to its own stdout", on every
// path including the induced-failure one.

#[test]
fn promptsubmit_hook_script_sh_exits_zero_and_prints_nothing_when_the_marker_dir_cant_be_created() {
    let Some(sh) = resolve_test_sh() else {
        eprintln!("SKIP promptsubmit_hook_script_sh_exits_zero_and_prints_nothing_when_the_marker_dir_cant_be_created: no sh found");
        return;
    };
    use std::io::Write;
    use std::process::Stdio;
    let td = tempfile::tempdir().unwrap();
    let blocked_group_dir = td.path().join("blocked-group-dir");
    fs::write(&blocked_group_dir, "occupies the path; not a directory").unwrap();
    let script_path = td.path().join("compact-hook.sh");
    fs::write(&script_path, COMPACT_HOOK_SCRIPT).unwrap();

    let mut child = std::process::Command::new(&sh)
        .arg(&script_path)
        .arg("promptsubmit")
        .arg(blocked_group_dir.display().to_string())
        .arg("agent-1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sh must run");
    child.stdin.take().unwrap().write_all(br#"{"prompt":"do the thing"}"#).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "must never erase the user's prompt (exit 2) just because its own marker write failed — \
         stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        output.stdout.is_empty(),
        "stdout on exit 0 is injected as context the model sees — this arm must print NOTHING, \
         got: {:?}",
        String::from_utf8_lossy(&output.stdout),
    );
}

#[test]
fn promptsubmit_hook_script_sh_appends_stdin_verbatim_with_no_stdout() {
    let Some(sh) = resolve_test_sh() else {
        eprintln!("SKIP promptsubmit_hook_script_sh_appends_stdin_verbatim_with_no_stdout: no sh found");
        return;
    };
    use std::io::Write;
    use std::process::Stdio;
    let td = tempfile::tempdir().unwrap();
    let group_dir = td.path().join("group");
    fs::create_dir_all(&group_dir).unwrap();
    let script_path = td.path().join("compact-hook.sh");
    fs::write(&script_path, COMPACT_HOOK_SCRIPT).unwrap();
    let payload = r#"{"session_id":"abc123","hook_event_name":"UserPromptSubmit","prompt":"implement #112"}"#;

    // Two firings, to prove APPEND (not overwrite) — the whole point of a
    // byte-offset baseline.
    for _ in 0..2 {
        let mut child = std::process::Command::new(&sh)
            .arg(&script_path)
            .arg("promptsubmit")
            .arg(group_dir.display().to_string())
            .arg("agent-1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("sh must run");
        child.stdin.take().unwrap().write_all(payload.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0));
        assert!(output.stdout.is_empty(), "no stdout: {:?}", String::from_utf8_lossy(&output.stdout));
    }

    let marker = group_dir.join("hooks").join("agent-1.promptsubmit.jsonl");
    let content = fs::read_to_string(&marker).unwrap();
    let records = promptsubmit_records_since(&content, 0);
    assert_eq!(records.len(), 2, "two firings must yield two APPENDED lines, not one overwritten line: {content:?}");
    for r in &records {
        assert_eq!(r.text.as_deref(), Some("implement #112"));
    }
}

#[test]
fn copilot_promptsubmit_hook_bash_exits_zero_when_the_marker_dir_cant_be_created() {
    let Some(sh) = resolve_test_sh() else {
        eprintln!("SKIP copilot_promptsubmit_hook_bash_exits_zero_when_the_marker_dir_cant_be_created: no sh found");
        return;
    };
    let td = tempfile::tempdir().unwrap();
    let blocked_group_dir = td.path().join("blocked-group-dir");
    fs::write(&blocked_group_dir, "occupies the path; not a directory").unwrap();

    let output = std::process::Command::new(&sh)
        .arg("-c")
        .arg(COPILOT_PROMPTSUBMIT_HOOK_BASH)
        .env("LOOMUX_GROUP_DIR", blocked_group_dir.display().to_string())
        .env("LOOMUX_AGENT_ID", "agent-1")
        .output()
        .expect("sh must run");
    assert_eq!(output.status.code(), Some(0), "stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.stdout.is_empty());
}

#[test]
fn copilot_promptsubmit_hook_bash_appends_an_existence_marker() {
    let Some(sh) = resolve_test_sh() else {
        eprintln!("SKIP copilot_promptsubmit_hook_bash_appends_an_existence_marker: no sh found");
        return;
    };
    let td = tempfile::tempdir().unwrap();
    let group_dir = td.path().join("group");

    for _ in 0..2 {
        let output = std::process::Command::new(&sh)
            .arg("-c")
            .arg(COPILOT_PROMPTSUBMIT_HOOK_BASH)
            .env("LOOMUX_GROUP_DIR", group_dir.display().to_string())
            .env("LOOMUX_AGENT_ID", "agent-1")
            .output()
            .expect("sh must run");
        assert_eq!(output.status.code(), Some(0));
        assert!(output.stdout.is_empty());
    }
    let marker = group_dir.join("hooks").join("agent-1.promptsubmit.jsonl");
    let content = fs::read_to_string(&marker).unwrap();
    let records = promptsubmit_records_since(&content, 0);
    assert_eq!(records.len(), 2, "two firings, two existence records: {content:?}");
    assert!(records.iter().all(|r| r.text.is_none()), "Copilot never captures prompt text: {records:?}");
}

// ─────── #993 S1: the `statusline` hook arm — real-execution tests ───────
//
// Claude Code runs a `statusLine` command on every assistant message, pipes it
// a JSON payload, and SHOWS whatever it prints. loomux's `--settings` entry
// outranks the human's own, so this arm must save the payload for loomux and
// hand it to the human's own command, printing nothing of its own — the human's
// line must look identical in an orrerix pane. Every test runs the real script
// under a real `sh` against a faked stdin; no claude is spawned (constraint 3).

/// Run the hook script's `statusline` arm with `payload` on stdin. `chain` is
/// passed as `$4` exactly as the script receives it.
fn run_statusline_arm(sh: &str, script: &Path, group_dir: &Path, chain: Option<&str>, payload: &str) -> std::process::Output {
    use std::io::Write;
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(sh);
    cmd.arg(script).arg("statusline").arg(group_dir.display().to_string()).arg("agent-1");
    if let Some(c) = chain {
        cmd.arg(c);
    }
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("sh must run");
    child.stdin.take().unwrap().write_all(payload.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

const STATUSLINE_PAYLOAD: &str = r#"{"session_id":"abc123","model":{"id":"claude-opus-5-5","display_name":"Opus"},"context_window":{"total_input_tokens":15500,"context_window_size":200000,"used_percentage":8,"current_usage":{"input_tokens":8500}},"effort":{"level":"high"}}"#;

#[test]
fn statusline_hook_writes_the_payload_verbatim_and_prints_nothing_without_a_chain() {
    let Some(sh) = resolve_test_sh() else {
        eprintln!("SKIP statusline_hook_writes_the_payload_verbatim_and_prints_nothing_without_a_chain: no sh found");
        return;
    };
    let td = tempfile::tempdir().unwrap();
    let group_dir = td.path().join("group");
    fs::create_dir_all(&group_dir).unwrap();
    let script = td.path().join("compact-hook.sh");
    fs::write(&script, COMPACT_HOOK_SCRIPT).unwrap();
    let snap = group_dir.join("hooks").join("agent-1.statusline.json");

    let out = run_statusline_arm(&sh, &script, &group_dir, None, STATUSLINE_PAYLOAD);
    assert_eq!(out.status.code(), Some(0), "stderr={:?}", String::from_utf8_lossy(&out.stderr));
    assert!(
        out.stdout.is_empty(),
        "with no human status line to chain to, the arm must print nothing of its own; got {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    let written = fs::read_to_string(&snap).expect("the snapshot must be written");
    assert_eq!(written.trim_end(), STATUSLINE_PAYLOAD, "the payload is saved verbatim");

    // A second firing REPLACES the snapshot (only the latest reading means
    // anything), and the temp file is renamed away rather than left behind.
    let second = STATUSLINE_PAYLOAD.replace("15500", "16000");
    let out = run_statusline_arm(&sh, &script, &group_dir, None, &second);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(fs::read_to_string(&snap).unwrap().trim_end(), second, "replaced, not appended");
    assert!(!group_dir.join("hooks").join("agent-1.statusline.json.tmp").exists(), "the .tmp is renamed into place");
}

#[test]
fn statusline_hook_chains_to_the_users_command_through_the_real_command_line() {
    let Some(sh) = resolve_test_sh() else {
        eprintln!("SKIP statusline_hook_chains_to_the_users_command_through_the_real_command_line: no sh found");
        return;
    };
    use std::io::Write;
    use std::process::Stdio;
    let td = tempfile::tempdir().unwrap();
    let group_dir = td.path().join("group");
    fs::create_dir_all(&group_dir).unwrap();
    let script = td.path().join("compact-hook.sh");
    fs::write(&script, COMPACT_HOOK_SCRIPT).unwrap();
    // The human's command carries every character single-quoting must survive:
    // a `'` inside, a `$` that must NOT expand, and a double-quoted word. It
    // prints a prefix and then echoes the payload it was fed.
    let users = r#"printf '%s|' "it's" '$HOME'; cat"#;
    // The command line exactly as `compact_hook_settings` assembles it —
    // forward-slashed, double-quoted argv, the chain single-quoted as `$4` —
    // and run the way Claude runs it: through a shell.
    let fwd = |p: &Path| p.display().to_string().replace('\\', "/");
    let base = format!("\"{}\" \"{}\" statusline \"{}\" \"agent-1\"", sh.replace('\\', "/"), fwd(&script), fwd(&group_dir));
    let line = loomux_lib::modelstate::with_chained_command(&base, Some(users));
    let mut child = std::process::Command::new(&sh)
        .arg("-c")
        .arg(&line)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sh must run");
    child.stdin.take().unwrap().write_all(STATUSLINE_PAYLOAD.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "line={line} stderr={:?}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("it's|$HOME|{STATUSLINE_PAYLOAD}\n"),
        "the pane shows the human's own output, fed the same payload, with their command intact: {line}"
    );
    // And loomux still got its copy.
    let snap = group_dir.join("hooks").join("agent-1.statusline.json");
    assert_eq!(fs::read_to_string(snap).unwrap().trim_end(), STATUSLINE_PAYLOAD);
}

#[test]
fn statusline_hook_exits_zero_with_an_unwritable_dir_and_still_runs_the_chain() {
    let Some(sh) = resolve_test_sh() else {
        eprintln!("SKIP statusline_hook_exits_zero_with_an_unwritable_dir_and_still_runs_the_chain: no sh found");
        return;
    };
    let td = tempfile::tempdir().unwrap();
    // A regular FILE where the group dir should be: `mkdir -p` and the touch
    // gate both fail, portably (the precompact test's technique).
    let blocked = td.path().join("blocked-group-dir");
    fs::write(&blocked, "occupies the path; not a directory").unwrap();
    let script = td.path().join("compact-hook.sh");
    fs::write(&script, COMPACT_HOOK_SCRIPT).unwrap();

    let out = run_statusline_arm(&sh, &script, &blocked, None, STATUSLINE_PAYLOAD);
    assert_eq!(out.status.code(), Some(0), "stderr={:?}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stdout.is_empty(), "a failed write prints nothing: {:?}", String::from_utf8_lossy(&out.stdout));

    // A broken hooks dir costs loomux its reading, never the human their line:
    // the chain still gets the whole payload.
    let out = run_statusline_arm(&sh, &script, &blocked, Some("cat"), STATUSLINE_PAYLOAD);
    assert_eq!(out.status.code(), Some(0), "stderr={:?}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{STATUSLINE_PAYLOAD}\n"));
}

#[test]
fn statusline_hook_exits_zero_whatever_the_users_command_does() {
    let Some(sh) = resolve_test_sh() else {
        eprintln!("SKIP statusline_hook_exits_zero_whatever_the_users_command_does: no sh found");
        return;
    };
    let td = tempfile::tempdir().unwrap();
    let group_dir = td.path().join("group");
    fs::create_dir_all(&group_dir).unwrap();
    let script = td.path().join("compact-hook.sh");
    fs::write(&script, COMPACT_HOOK_SCRIPT).unwrap();

    // A failing command: its output still shows, the arm still exits 0.
    let out = run_statusline_arm(&sh, &script, &group_dir, Some("echo hi; exit 3"), STATUSLINE_PAYLOAD);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hi\n");
    // A syntax error: `eval` is a special built-in, so this is fatal to the
    // shell that runs it — which must be a child, never the script. (bash and
    // dash already fork the pipeline stage, so this pins the exit status, not
    // the explicit parentheses; those matter on ksh/zsh only.)
    let out = run_statusline_arm(&sh, &script, &group_dir, Some("if then fi ("), STATUSLINE_PAYLOAD);
    assert_eq!(out.status.code(), Some(0), "stderr={:?}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stdout.is_empty());
    // The human's command sees no positional parameters, as under `sh -c`.
    let out = run_statusline_arm(&sh, &script, &group_dir, Some(r#"echo "n=$#""#), STATUSLINE_PAYLOAD);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "n=0\n");
}

#[cfg(windows)]
#[test]
fn copilot_promptsubmit_hook_powershell_exits_zero_when_the_marker_dir_cant_be_created() {
    let td = tempfile::tempdir().unwrap();
    let blocked_group_dir = td.path().join("blocked-group-dir");
    fs::write(&blocked_group_dir, "occupies the path; not a directory").unwrap();

    let output = std::process::Command::new("powershell")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(COPILOT_PROMPTSUBMIT_HOOK_POWERSHELL)
        .env("LOOMUX_GROUP_DIR", blocked_group_dir.display().to_string())
        .env("LOOMUX_AGENT_ID", "agent-1")
        .output()
        .expect("powershell must run on a Windows CI runner");
    assert_eq!(output.status.code(), Some(0), "stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.stdout.is_empty());
}

// ───────────────────── #112: pure decision-function tests ─────────────────────

#[test]
fn promptsubmit_records_since_parses_jsonl_and_tolerates_a_partial_trailing_line() {
    let content = "{\"prompt\":\"first\"}\n{\"prompt\":\"second\"}\n{\"prom";
    let all = promptsubmit_records_since(content, 0);
    assert_eq!(all.len(), 3, "the torn trailing line still counts as existence evidence, not dropped");
    assert_eq!(all[0].text.as_deref(), Some("first"));
    assert_eq!(all[1].text.as_deref(), Some("second"));
    assert_eq!(all[2].text, None, "unparseable JSON degrades to an existence-only record");

    // Offset baseline: a record BEFORE the offset must never appear, even
    // though it's syntactically identical to one after — this is the whole
    // mechanism that makes a stale/earlier-delivery record unable to satisfy
    // a later delivery's confirmation.
    let first_line_len = content.find('\n').unwrap() + 1;
    let since = promptsubmit_records_since(content, first_line_len);
    assert_eq!(since.len(), 2);
    assert_eq!(since[0].text.as_deref(), Some("second"));

    // Offset past the end (or on an invalid boundary) degrades to "no new
    // records" rather than panicking.
    assert!(promptsubmit_records_since(content, content.len() + 100).is_empty());
    assert!(promptsubmit_records_since(content, content.len()).is_empty());
}

#[test]
fn promptsubmit_records_since_tolerates_unknown_fields_and_legacy_field_names() {
    // The documented Claude field is `prompt` — verbatim from the live
    // hooks reference (code.claude.com/docs/en/hooks, "UserPromptSubmit
    // input"): "UserPromptSubmit hooks receive the `prompt` field
    // containing the text the user submitted." `user_input`/`user_prompt`
    // are tolerated fallback field names only (neither appears anywhere on
    // that page — round 1 review caught an earlier version of this module
    // citing `user_input` as primary, which was simply wrong), and
    // unrelated fields never break parsing.
    let content = "{\"session_id\":\"x\",\"prompt\":\"a\"}\n\
                   {\"user_input\":\"b\"}\n\
                   {\"user_prompt\":\"c\"}\n\
                   {\"hook_event_name\":\"UserPromptSubmit\"}\n";
    let records = promptsubmit_records_since(content, 0);
    assert_eq!(records.len(), 4);
    assert_eq!(records[0].text.as_deref(), Some("a"), "the documented field, `prompt`");
    assert_eq!(records[1].text.as_deref(), Some("b"), "legacy fallback `user_input`");
    assert_eq!(records[2].text.as_deref(), Some("c"), "legacy fallback `user_prompt`");
    assert_eq!(records[3].text, None, "no recognized text field at all — existence only");
}

#[test]
fn promptsubmit_records_since_prefers_the_documented_field_over_legacy_fallbacks() {
    // If a single record somehow carried more than one of these fields, the
    // documented `prompt` field must win — the fallbacks exist for CLIs/
    // versions that DON'T send `prompt`, never to shadow it when it's present.
    let content = "{\"prompt\":\"real\",\"user_input\":\"stale-or-wrong\"}\n";
    let records = promptsubmit_records_since(content, 0);
    assert_eq!(records[0].text.as_deref(), Some("real"));
}

#[test]
fn prompt_landed_matches_exact_and_crlf_and_trailing_whitespace() {
    let exact = vec![PromptSubmitRecord { text: Some("implement #112".to_string()) }];
    assert_eq!(prompt_landed(&exact, "implement #112"), PromptLandedMatch::Content { merged: false });

    let crlf = vec![PromptSubmitRecord { text: Some("implement\r\n#112\r\n".to_string()) }];
    assert_eq!(prompt_landed(&crlf, "implement\n#112\n"), PromptLandedMatch::Content { merged: false },
        "CRLF-vs-LF and trailing whitespace must wash out of the comparison");

    let mismatched = vec![PromptSubmitRecord { text: Some("something else entirely".to_string()) }];
    assert_eq!(prompt_landed(&mismatched, "implement #112"), PromptLandedMatch::None);
}

#[test]
fn prompt_landed_containment_flags_a_merged_submission() {
    // The exact #112 root-cause shape: our paste merged with human-typed
    // `/model` text, and the CLI's own record shows the LARGER merged string.
    // Still landed (the agent DID receive the task text — plan-14 decision
    // #3), but flagged as merged rather than a clean exact match.
    let merged = vec![PromptSubmitRecord { text: Some("/modelimplement #112".to_string()) }];
    assert_eq!(prompt_landed(&merged, "implement #112"), PromptLandedMatch::Content { merged: true });

    // The reverse — our paste is a SUPERSET of the record — must NOT match:
    // containment only goes one direction (the record must contain what we
    // pasted, not the other way around).
    let too_short = vec![PromptSubmitRecord { text: Some("implement".to_string()) }];
    assert_eq!(prompt_landed(&too_short, "implement #112"), PromptLandedMatch::None);
}

#[test]
fn prompt_landed_existence_tier_for_textless_records() {
    // Copilot's shape: a record fired, but carries no text at all.
    let copilot = vec![PromptSubmitRecord { text: None }];
    assert_eq!(prompt_landed(&copilot, "implement #112"), PromptLandedMatch::Existence);

    // No records at all: nothing to trust.
    assert_eq!(prompt_landed(&[], "implement #112"), PromptLandedMatch::None);

    // A textless record mixed with a non-matching text record still resolves
    // to Existence (never silently promoted to Content, never demoted to None).
    let mixed = vec![
        PromptSubmitRecord { text: Some("unrelated".to_string()) },
        PromptSubmitRecord { text: None },
    ];
    assert_eq!(prompt_landed(&mixed, "implement #112"), PromptLandedMatch::Existence);
}

#[test]
fn prompt_landed_never_trivially_matches_empty_pasted_text() {
    // Guards the containment check: an empty normalized paste would
    // trivially be a substring of ANY text, which must never happen (deliver_
    // prompt never pastes empty text, but the pure fn must not rely on that).
    let records = vec![PromptSubmitRecord { text: Some("anything at all".to_string()) }];
    assert_eq!(prompt_landed(&records, ""), PromptLandedMatch::None);
    assert_eq!(prompt_landed(&records, "   \n\t  "), PromptLandedMatch::None);
}

// ───────────────────── #112 round 2: Tier 1 (box consumption) + 3-state ─────────────────────

#[test]
fn box_holds_paste_detects_presence_and_absence_at_the_tail_end() {
    let pasted = "implement #112 end to end";
    // Present, verbatim, at the tail end -- still holding.
    assert!(box_holds_paste("some earlier output\n> implement #112 end to end", pasted));
    // Gone -- the box redrew to something else entirely.
    assert!(!box_holds_paste("some earlier output\n[thinking...]", pasted));
}

#[test]
fn box_holds_paste_tolerates_crlf_and_whitespace_noise() {
    let pasted = "line one\nline two";
    assert!(box_holds_paste("boxed:\r\nline one\r\nline two\r\n", pasted));
}

#[test]
fn box_holds_paste_ignores_a_match_scrolled_out_of_the_tail_window() {
    // The whole point of windowing on the TAIL END: once enough new content
    // has appeared after our paste, its presence far earlier in the buffer
    // must not still read as "still holding" -- that would mean Tier 1 could
    // never confirm a delivery that got accepted and echoed into scrollback
    // history, which is exactly the false-negative the tail-end restriction
    // (vs. "appears anywhere") exists to prevent.
    let pasted = "short prompt";
    let filler = "x ".repeat(500); // far more than BOX_TAIL_WINDOW_SLACK + len(pasted)
    let tail = format!("short prompt\n{filler}\n[a fresh empty prompt]");
    assert!(!box_holds_paste(&tail, pasted));
}

#[test]
fn box_holds_paste_never_trivially_matches_an_empty_paste() {
    assert!(!box_holds_paste("anything at all sitting in the tail", ""));
    assert!(!box_holds_paste("anything at all sitting in the tail", "   \n\t  "));
}

#[test]
fn box_holds_paste_is_the_documented_precondition_check_and_post_enter_signal_alike() {
    // The SAME function serves both of Tier 1's uses -- verified by using it
    // for both without any special-casing needed.
    let pasted = "the orchestrator's kickoff brief";
    let pre_enter_tail = "> the orchestrator's kickoff brief";
    assert!(box_holds_paste(pre_enter_tail, pasted), "precondition check: literal text present");
    let post_enter_tail_accepted = "[orrerix] thinking...";
    assert!(!box_holds_paste(post_enter_tail_accepted, pasted), "post-Enter: box consumed it");
}

// ───────── #821: a per-row gutter through a multi-row paste is not an absence ─────────
//
// `normalize_prompt_text` flattens the whole tail, so copilot's framed composer
// — which draws `┃ ` down EVERY row it wrapped a paste onto — puts its gutter
// *inside* the haystack, interleaved through the needle. Containment fails on
// text plainly still in the box, and the reading is not merely wrong but
// CONFIDENTLY wrong: the only guard between a failed containment and
// `NotHolding` is a length test, and decoration ADDS characters, so the tail is
// always longer than the paste it just failed to contain.
//
// Post-#819 that reading LICENSES retirement (`stranded_marker_action` retires
// on `Some(BoxReading::NotHolding)`), and #819's safety argument — "nothing
// retires on an absence of evidence" — does not cover counterfeit evidence OF
// an absence. So a false negative here retires a marker whose text is still in
// the box: the Enter that would have submitted it is never pressed, and the
// next queue entry pastes on top and submits both merged, which is the
// #81/#84/#111 collision that licence exists to prevent.

/// Copilot's framed composer holding a multi-row loomux paste. Reconstructed
/// from the shapes cited in #820 (`copilot-cli#4116`'s verbatim composer
/// paste), not captured — constraint 3 forbids a live copilot.
pub(crate) const FIX_BOX_GUTTER_MULTIROW: &str =
    include_str!("../fixtures/attention/copilot-framed-composer-multirow-paste.txt");
/// The same, plus the scrollbar track on the RIGHT edge (`copilot-cli#4009` —
/// `┃` serves as both composer border and scrollbar). `deframe` strips LEADING
/// decoration only, so this stays unreadable by design: it is the shape the
/// partial-match probe exists for.
pub(crate) const FIX_BOX_GUTTER_SCROLLBAR: &str =
    include_str!("../fixtures/attention/copilot-framed-composer-scrollbar.txt");
/// The exact text loomux pasted into the pane both fixtures show.
pub(crate) const GUTTER_PASTE_TEXT: &str = "Review requested changes on PR #814.\n\
     Read the findings on the PR itself and address every item.\n\
     Push fixes to the same branch and report when ready for re-review.";

#[test]
fn h1_a_gutter_through_a_multirow_paste_does_not_read_as_gone() {
    let tail = strip_ansi(FIX_BOX_GUTTER_MULTIROW.as_bytes());

    // Preconditions, so this fails for the reason it claims: the gutter really
    // is on every row of our paste, and the tail really is longer than the
    // paste — which is what makes the length guard useless here.
    assert_eq!(
        tail.lines().filter(|l| l.contains('┃')).count(),
        3,
        "precondition: the gutter is on EVERY row of the paste, not just the first: {tail:?}"
    );
    assert!(
        tail.split_whitespace().collect::<Vec<_>>().join(" ").len()
            > GUTTER_PASTE_TEXT.split_whitespace().collect::<Vec<_>>().join(" ").len(),
        "precondition: the decorated tail is LONGER than the paste, so the length guard \
         cannot catch the miss — that is the whole shape of #821"
    );

    assert!(
        box_holds_paste(&tail, GUTTER_PASTE_TEXT),
        "our text is sitting in the box behind a per-row gutter — that is still holding"
    );
}

#[test]
fn h2_a_gutter_through_our_paste_never_licenses_a_retirement() {
    // The consequence, at the decision #819 keyed on the reading. This is the
    // test that says what the bug COSTS rather than that a helper is wrong.
    let tail = strip_ansi(FIX_BOX_GUTTER_MULTIROW.as_bytes());
    let reading = box_reading(Some(&tail), GUTTER_PASTE_TEXT);
    assert_eq!(reading, BoxReading::Holds, "the box holds our text; say so");

    let action = stranded_marker_action(
        Some(false),
        Some(reading),
        false,
        HumanInputBlock::None,
        false,
        || false,
    );
    assert!(
        !matches!(action, StrandedMarkerAction::Retire(_)),
        "retiring here strands our own text forever AND lets the next delivery paste on top \
         of it — the #81/#84/#111 collision #819's licence exists to prevent: got {action:?}"
    );
}

#[test]
fn h3_decoration_we_cannot_account_for_reads_unverifiable_rather_than_absent() {
    // The arm that makes this robust to decoration nobody has catalogued.
    // `deframe` removes LEADING decoration, so a trailing scrollbar `┃` still
    // defeats containment — and it must not therefore read as absence.
    let tail = strip_ansi(FIX_BOX_GUTTER_SCROLLBAR.as_bytes());
    assert!(
        !box_holds_paste(&tail, GUTTER_PASTE_TEXT),
        "precondition: trailing decoration is genuinely NOT handled by de-framing — this test \
         is about the fallback, and would prove nothing if containment already succeeded"
    );
    assert_eq!(
        box_reading(Some(&tail), GUTTER_PASTE_TEXT),
        BoxReading::Unverifiable,
        "our paste's own line is still visibly on screen: we looked and could not tell, which \
         is not the same as it being gone"
    );
    let action = stranded_marker_action(
        Some(false),
        Some(BoxReading::Unverifiable),
        true,
        HumanInputBlock::Blocked,
        false,
        || false,
    );
    assert!(
        !matches!(action, StrandedMarkerAction::Retire(_)),
        "#819 already treats Unverifiable as no evidence — that is what makes this arm safe"
    );
}

#[test]
fn h4_a_genuinely_consumed_box_still_reads_as_gone_and_still_retires() {
    // The floor, and the cost of getting the probe wrong. `Unverifiable` falls
    // through to the ordinary gates, so a probe that fired on everything would
    // erode #813/#819's repair back toward the deadlock it exists to break.
    // Long enough to clear the length guard on its own, or this would pass as
    // `Unverifiable` for a reason that has nothing to do with the probe.
    let consumed = "● Reading src-tauri/src/orchestration/mod.rs to find the delivery gate.\n\
         ● The queue drainer re-reads write_admission every poll, so the hold lives there\n\
           rather than inside deliver_now's own capped waits.\n\
         ● Working on it.\n\n\
         ┃                                                                  ┃\n\
         \x20 @ files · # issues";
    assert!(
        consumed.split_whitespace().collect::<Vec<_>>().join(" ").len()
            > GUTTER_PASTE_TEXT.split_whitespace().collect::<Vec<_>>().join(" ").len(),
        "precondition: the tail clears the length guard, so `NotHolding` below is the probe's \
         verdict and not the length test's"
    );
    assert_eq!(
        box_reading(Some(consumed), GUTTER_PASTE_TEXT),
        BoxReading::NotHolding,
        "no fragment of our paste is on screen — this is a real absence and must stay one"
    );
    assert!(
        matches!(
            stranded_marker_action(
                Some(false), Some(BoxReading::NotHolding), false,
                HumanInputBlock::None, false, || false,
            ),
            StrandedMarkerAction::Retire(StrandedRetireReason::TextGone)
        ),
        "and #819's repair still fires"
    );

    // A paste with no line long enough to be evidence yields no probe at all,
    // so it keeps the pre-#821 reading rather than a coincidence-prone one.
    assert_eq!(
        box_reading(Some("● idle\n┃ ok ┃\n  @ files"), "ok\nfine"),
        BoxReading::NotHolding,
        "short lines are not evidence; absence of a probe is not a licence to invent one"
    );
}

/// Copilot's chevron composer in a NARROW pane (~35 columns — a four-way
/// split, which is this product's premise), wrapping a brief line immediately
/// before a mid-line `|`. Reconstructed from #820's cited shapes, not captured.
const FIX_BOX_NARROW_PIPE_WRAP: &str =
    include_str!("../fixtures/attention/copilot-narrow-pane-pipe-wrap.txt");
/// The line that fixture's composer is holding. The `|` is MID-line here and
/// row-LEADING there, which is the whole mechanism.
const NARROW_PIPE_PASTE_TEXT: &str = "Check the queue depth with ps aux | grep loomux and report it";

#[test]
fn h6_de_framing_never_costs_a_match_the_flat_comparison_would_have_found() {
    // rev-306 B1. De-framing is a strict IMPROVEMENT or it is a regression;
    // there is no third option, because the reading it feeds is one where a
    // false `NotHolding` is the expensive error.
    //
    // A wrap that pushes a mid-line `|` (or `*`, `•`, `●`, `◆`, `│`, `┃`) to a
    // row START strips it from the TAIL — `deframe` sees a row-leading frame
    // char — while the NEEDLE keeps it, because there it is mid-line and
    // `deframe` is leading-only. Containment then fails on text that is
    // verbatim on screen. The length arm cannot fire (the tail is longer, as
    // always here), and the probe carries the same `|` from the same line, so
    // it fails for the same reason: `NotHolding`, where the pre-#821 flat
    // comparison read `Holds`.
    //
    // A wrap boundary lands inside the probe's 48-character sample exactly when
    // the composer is under 48 columns, so this needs no degenerate pane — a
    // 25-47 column split is ordinary. An earlier residual bounded this at
    // "sub-24-character lines", which governs only whether a probe is FORMED,
    // never whether a formed probe MATCHES.
    let tail = strip_ansi(FIX_BOX_NARROW_PIPE_WRAP.as_bytes());

    // Preconditions — the geometry this depends on, asserted rather than
    // assumed, since a fixture that drifts would pass for the wrong reason.
    let widest = tail.lines().map(|l| l.chars().count()).max().unwrap_or(0);
    assert!(
        (25..=47).contains(&widest),
        "precondition: an ORDINARY narrow pane, not a degenerate one — that is the whole \
         disagreement about reach: {widest} columns"
    );
    assert!(
        tail.lines().any(|l| l.trim_start().starts_with('|')),
        "precondition: a wrapped row LEADS with the pipe, which is what `deframe` strips: {tail:?}"
    );
    assert!(
        NARROW_PIPE_PASTE_TEXT.contains(" | "),
        "precondition: and the same pipe is MID-line in our own text, where `deframe` keeps it"
    );

    assert!(
        box_holds_paste(&tail, NARROW_PIPE_PASTE_TEXT),
        "the text is verbatim on screen and the pre-#821 comparison found it — de-framing must \
         never LOSE a match, only add one"
    );
    assert_eq!(box_reading(Some(&tail), NARROW_PIPE_PASTE_TEXT), BoxReading::Holds);

    // The consequence, at the decision that spends the reading — the same shape
    // as `h2`, because this is the same harm arriving by a different route.
    let action = stranded_marker_action(
        Some(false),
        Some(box_reading(Some(&tail), NARROW_PIPE_PASTE_TEXT)),
        false,
        HumanInputBlock::None,
        false,
        || false,
    );
    assert!(
        !matches!(action, StrandedMarkerAction::Retire(_)),
        "a regression into `NotHolding` retires the marker over our own un-submitted text — the \
         #81/#84/#111 collision this change exists to close: got {action:?}"
    );
}

/// A frame-heavy paste: every line is a markdown table row, so `deframe`
/// strips a leading `|` from each and the de-framed needle is materially
/// shorter than the flat one (192 vs 204 characters normalized — a 12-char
/// gap, two per line).
const FRAME_HEAVY_PASTE: &str = "| record | rev-306 | re-record the verdict on the final head |\n\
     | step | owner | notes |\n\
     | rebase | w-300 | onto main |\n\
     | verify | rev-306 | matrix |\n\
     | merge | human | gated |\n\
     | sweep | w-300 | disjuncts |";

#[test]
fn h7_a_short_read_is_unverifiable_on_either_routes_arithmetic() {
    // rev-307. Once `box_holds_paste` became a disjunction, every arm BELOW it
    // had to be asked of both routes too — and the length arm was still asking
    // one. De-framing shrinks a frame-heavy needle (a markdown table: 204 flat,
    // 192 de-framed) more than it shrinks an un-gutted tail, so a truncated read
    // whose length falls in that 12-character gap is:
    //
    //   * too short for the FLAT needle      -> pre-#821 said `Unverifiable`
    //   * long enough for the DE-FRAMED one  -> the de-framed arm stays silent
    //
    // and the probe cannot rescue it, because truncating from the FRONT removes
    // the longest line the probe is sampled from. `NotHolding` — our text may
    // well be in that box, and we have just told `stranded_marker_action` it is
    // not. Same direction as the containment defect, narrower trigger (it needs
    // a short read as well), same class.
    let screen = format!("● Ready.\n{FRAME_HEAVY_PASTE}\n  @ files · # issues");
    let flat = screen.split_whitespace().collect::<Vec<_>>().join(" ");
    // Truncate from the FRONT — a real short read keeps the tail END.
    let tail: String = flat.chars().skip(flat.chars().count() - 197).collect();

    // Preconditions: the shape this depends on, so a drifting fixture fails
    // loudly rather than passing for an unrelated reason.
    assert!(
        FRAME_HEAVY_PASTE.lines().all(|l| l.trim_start().starts_with('|')),
        "precondition: FRAME-heavy — every line leads with a character `deframe` strips, which \
         is what opens the gap between the two normalized needle lengths"
    );
    assert!(
        !box_holds_paste(&tail, FRAME_HEAVY_PASTE),
        "precondition: neither containment route finds it, so the reading is decided by the \
         arms below — this test is about those, not about containment"
    );
    let flat_needle = FRAME_HEAVY_PASTE.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        tail.chars().count() < flat_needle.chars().count(),
        "precondition: a genuinely SHORT read — the flat arithmetic says we could not have seen \
         the whole paste, which is exactly what `Unverifiable` means"
    );

    assert_eq!(
        box_reading(Some(&tail), FRAME_HEAVY_PASTE),
        BoxReading::Unverifiable,
        "a read too short for either route's needle is one we could not take — `NotHolding` here \
         is a confident absence asserted from a partial view"
    );

    // The consequence, at the decision that spends it — the third time this
    // same harm arrives by a new route (`h2` gutter, `h6` wrap, `h7` short read).
    let action = stranded_marker_action(
        Some(false),
        Some(box_reading(Some(&tail), FRAME_HEAVY_PASTE)),
        false,
        HumanInputBlock::None,
        false,
        || false,
    );
    assert!(
        !matches!(action, StrandedMarkerAction::Retire(_)),
        "#819 retires only on a POSITIVE `NotHolding`; a truncated read is not one: got {action:?}"
    );
}

#[test]
fn h5_a_markdown_bullet_in_a_brief_is_not_mistaken_for_box_framing() {
    // The trap in de-framing only the TAIL. `is_frame_char` counts `*`, `•` and
    // `|` as framing, so a brief carrying an ordinary bullet list or table
    // would have those stripped from the tail and kept in the needle — every
    // such paste would fail containment, clear the length guard (the tail being
    // longer, exactly as in the gutter case) and read as a confident absence.
    // That is the #821 failure re-introduced by the #821 fix, so it is pinned.
    let bulleted = "Do these in order:\n\
         * rebase onto main and re-read the findings\n\
         * push the fix and wait for the full matrix\n\
         | step | owner |";
    let rendered = "● Ready.\n\
         ┃ Do these in order:\n\
         ┃ * rebase onto main and re-read the findings\n\
         ┃ * push the fix and wait for the full matrix\n\
         ┃ | step | owner |\n\
         \x20 @ files · # issues";
    assert!(
        box_holds_paste(rendered, bulleted),
        "a bullet is our own text, not the CLI's frame — and it is on both sides, so it cancels"
    );
    assert_eq!(box_reading(Some(rendered), bulleted), BoxReading::Holds);
}

#[test]
fn confirm_state_for_maps_each_source_to_the_correct_three_state_outcome() {
    // Pinned directly: a mutation swapping any one of these arms is exactly
    // backwards and must fail this test, not just some downstream behavior.
    assert_eq!(confirm_state_for(ConfirmSource::Box), DeliveryConfirmState::Confirmed);
    assert_eq!(confirm_state_for(ConfirmSource::Hook), DeliveryConfirmState::Confirmed);
    assert_eq!(confirm_state_for(ConfirmSource::Burst), DeliveryConfirmState::Confirmed);
    assert_eq!(confirm_state_for(ConfirmSource::BoxVeto), DeliveryConfirmState::Failed);
    assert_eq!(confirm_state_for(ConfirmSource::Idle), DeliveryConfirmState::Failed);
    assert_eq!(confirm_state_for(ConfirmSource::None), DeliveryConfirmState::Pending);
}

#[test]
fn confirm_source_and_state_as_str_cover_every_variant() {
    for (src, state, src_str, state_str) in [
        (ConfirmSource::Box, DeliveryConfirmState::Confirmed, "box", "confirmed"),
        (ConfirmSource::Hook, DeliveryConfirmState::Confirmed, "hook", "confirmed"),
        (ConfirmSource::Burst, DeliveryConfirmState::Confirmed, "burst", "confirmed"),
        (ConfirmSource::BoxVeto, DeliveryConfirmState::Failed, "box_veto", "failed"),
        (ConfirmSource::Idle, DeliveryConfirmState::Failed, "idle", "failed"),
        (ConfirmSource::None, DeliveryConfirmState::Pending, "none", "pending"),
    ] {
        assert_eq!(src.as_str(), src_str);
        assert_eq!(state.as_str(), state_str);
        assert_eq!(confirm_state_for(src), state);
    }
}

#[test]
fn delivery_confirmed_late_notice_names_the_agent_and_reads_as_a_correction() {
    let notice = delivery_confirmed_late_notice("w-13");
    assert!(notice.contains("w-13"));
    assert!(notice.to_lowercase().contains("correction"), "{notice}");
    // Must NOT read as a fresh success notice -- it corrects a specific
    // prior alarm, so it should reference that the earlier one was wrong.
    assert!(notice.to_lowercase().contains("wrong") || notice.to_lowercase().contains("unconfirmed"), "{notice}");
}

// ─────────── #112 round 3 (rev-20): the polarity pins for B1/B2/B3 ───────────

#[test]
fn tier1_trusted_requires_no_human_input_since_our_own_submit() {
    assert!(tier1_trusted(1000, 1000), "input at exactly submit time is not AFTER it");
    assert!(tier1_trusted(999, 1000), "input strictly before submit is fine");
    assert!(!tier1_trusted(1001, 1000), "any input after submit contaminates the reading");
}

#[test]
fn final_window_outcome_vetoes_only_on_natural_exhaustion_with_everything_else_aligned() {
    // The one case that SHOULD veto: nothing else decided, Tier 1 governs,
    // it never saw the box clear, the window ran to natural exhaustion, and
    // no human touched the pane since submit.
    assert_eq!(
        final_window_outcome(ConfirmSource::None, true, Some(true), true, true),
        ConfirmSource::BoxVeto,
    );
}

#[test]
fn final_window_outcome_never_vetoes_off_an_early_exit_rev20_b2() {
    // THE blocking finding, pinned directly: a question-pending or human-
    // typing exit from the retry loop must never produce BoxVeto, no matter
    // how "still holding" Tier 1's own reading looks. Every other input is
    // held at the values that WOULD veto if this one flag didn't override —
    // proving this flag alone is what's protecting the polarity.
    assert_eq!(
        final_window_outcome(ConfirmSource::None, true, Some(true), /* exhausted */ false, true),
        ConfirmSource::None,
        "an early exit must leave the delivery Pending (None), never Failed (BoxVeto)",
    );
}

#[test]
fn final_window_outcome_never_vetoes_or_confirms_once_a_human_touched_the_pane_rev20_b3() {
    // The other blocking finding: human input since submit must suppress a
    // veto too (not just a confirm) -- Tier 1's reading is contaminated in
    // BOTH directions, exactly as the design note (now truthfully) claims.
    assert_eq!(
        final_window_outcome(ConfirmSource::None, true, Some(true), true, /* trusted */ false),
        ConfirmSource::None,
    );
}

#[test]
fn final_window_outcome_never_invents_an_outcome_when_a_precondition_fails() {
    // Tier 1 not governing this delivery at all: never vetoes even with a
    // "still holding" reading and a natural-exhaustion, trusted window --
    // that reading was never authoritative for this delivery to begin with.
    assert_eq!(
        final_window_outcome(ConfirmSource::None, /* governs */ false, Some(true), true, true),
        ConfirmSource::None,
    );
    // Tier 1's own reading was never "still holding" at the end (it cleared,
    // or was never observed) -- no veto.
    assert_eq!(
        final_window_outcome(ConfirmSource::None, true, Some(false), true, true),
        ConfirmSource::None,
    );
    assert_eq!(
        final_window_outcome(ConfirmSource::None, true, None, true, true),
        ConfirmSource::None,
    );
}

#[test]
fn final_window_outcome_never_overrides_a_decision_already_made() {
    // A veto is only for the genuinely undecided case -- an already-decided
    // `confirm_source` (hook/burst/box already confirmed it, e.g.) must ride
    // through completely unchanged, even with every other veto precondition
    // satisfied.
    for already in [ConfirmSource::Hook, ConfirmSource::Burst, ConfirmSource::Box] {
        assert_eq!(final_window_outcome(already, true, Some(true), true, true), already);
    }
}

#[test]
fn late_monitor_tick_supersession_wins_over_everything_including_a_hook_match() {
    // rev-20 B1: a stale monitor must exit before it can write or notify
    // ANYTHING, even a hook match that would otherwise look like a genuine
    // resolution -- that match may well be the RE-SEND's own record, and
    // confirming off it would still be the clobber/false-correction hazard.
    assert_eq!(
        late_monitor_tick(
            /* superseded */ true,
            PromptLandedMatch::Existence,
            /* already_failed */ true,
            /* expired */ true,
            /* quiet_long_enough */ true,
            /* showing_question */ false,
        ),
        MonitorAction::Superseded,
    );
}

#[test]
fn late_monitor_tick_a_hook_match_confirms_and_flags_correction_only_when_already_failed() {
    assert_eq!(
        late_monitor_tick(false, PromptLandedMatch::Existence, false, false, false, false),
        MonitorAction::Confirm { merged: false, correction: false },
        "upgrading a still-pending delivery is not a correction -- no alarm was ever sent",
    );
    assert_eq!(
        late_monitor_tick(false, PromptLandedMatch::Content { merged: true }, true, false, false, false),
        MonitorAction::Confirm { merged: true, correction: true },
        "resolving an already-failed delivery IS a correction, and the merge flag must ride through",
    );
}

#[test]
fn late_monitor_tick_never_declares_failed_while_a_question_is_on_screen() {
    // The guard the human specified must hold in the monitor's own decision
    // function, not just in the ad-hoc code that used to implement it.
    assert_eq!(
        late_monitor_tick(false, PromptLandedMatch::None, false, false, true, /* showing_question */ true),
        MonitorAction::KeepWaiting,
        "quiet long enough is not sufficient on its own -- a visible question must override it",
    );
    assert_eq!(
        late_monitor_tick(false, PromptLandedMatch::None, false, false, true, false),
        MonitorAction::DeclareFailed,
        "quiet long enough AND no question is what actually declares failure",
    );
}

#[test]
fn late_monitor_tick_never_redeclares_failed_and_never_expires_over_a_hook_match() {
    // Already failed, no new hook: nothing left to do but keep watching.
    assert_eq!(
        late_monitor_tick(false, PromptLandedMatch::None, true, false, true, false),
        MonitorAction::KeepWaiting,
    );
    // Expired AND a hook match on the same tick: the match must still win --
    // resolving on the very last possible tick beats timing out.
    assert_eq!(
        late_monitor_tick(false, PromptLandedMatch::Existence, false, true, false, false),
        MonitorAction::Confirm { merged: false, correction: false },
    );
    // Expired with nothing else going on: times out.
    assert_eq!(
        late_monitor_tick(false, PromptLandedMatch::None, false, true, false, false),
        MonitorAction::Expired,
    );
}

#[test]
fn poll_promptsubmit_hook_degrades_to_none_for_a_missing_or_unreadable_file() {
    let td = tempfile::tempdir().unwrap();
    let missing = td.path().join("nope").join("agent.promptsubmit.jsonl");
    assert_eq!(poll_promptsubmit_hook(&missing, 0, "implement #112"), PromptLandedMatch::None);
}

#[test]
fn poll_promptsubmit_hook_respects_a_baseline_that_excludes_a_stale_record() {
    // The end-to-end impure glue: a record from an EARLIER delivery (or a
    // human's own prompt) sitting before this delivery's baseline offset must
    // never satisfy confirmation, even though its text matches exactly.
    let td = tempfile::tempdir().unwrap();
    let marker = td.path().join("agent.promptsubmit.jsonl");
    fs::write(&marker, "{\"prompt\":\"implement #112\"}\n").unwrap();
    let baseline = promptsubmit_marker_len(&marker);

    assert_eq!(
        poll_promptsubmit_hook(&marker, baseline, "implement #112"),
        PromptLandedMatch::None,
        "a record entirely before this delivery's own baseline must not confirm it",
    );

    // A NEW record appended after the baseline (this delivery's own submit)
    // does confirm.
    use std::io::Write as _;
    let mut f = std::fs::OpenOptions::new().append(true).open(&marker).unwrap();
    f.write_all(b"{\"prompt\":\"implement #112\"}\n").unwrap();
    drop(f);
    assert_eq!(
        poll_promptsubmit_hook(&marker, baseline, "implement #112"),
        PromptLandedMatch::Content { merged: false },
    );
}

#[test]
fn promptsubmit_marker_path_matches_the_hooks_dir_convention() {
    let root = Path::new("C:/state");
    let path = promptsubmit_marker_path(
        root,
        &parse_gid("group-1"),
        &loomux_lib::orchestration::PathSegment::parse("agent-1").unwrap(),
    );
    assert_eq!(path, root.join("group-1").join("hooks").join("agent-1.promptsubmit.jsonl"));
}

// ---------- compact-nudge expansion: request_compact, checklist warning, ----
// ---------- context escalation, mandatory re-injection (#328) --------------

// ---------- compact-nudge min-context floor (benchtest finding + smart default) ----------

// The previous version of this test used "copilot" as its non-Claude
// example CLI, proving `request_compact` rejected it — #417 correction
// round 2 made that claim wrong (Copilot has its own `/compact` too), so that
// assertion inverted to `request_compact_now_accepts_a_copilot_caller`
// below. #413 S4 made the rejection reachable again through the public API:
// the gate is now the `CliCaps.compact_command` row (`compact_command_for`),
// and gemini — a spawnable CLI — has none; see
// `request_compact_refuses_a_cli_with_no_compact_command_with_its_caps_note`.

/// The texts `deliver_prompt` was handed for `agent` after audit row `from`.
/// A test registry's panes have no terminal, so every delivery is refused at
/// the front door and audited as `delivery-dropped` carrying its full `text` —
/// which makes that row the record of exactly what reached `deliver_prompt`.
fn delivered_texts(reg: &OrchRegistry, group: &GroupId, agent: &str, from: usize) -> Vec<String> {
    reg.audit_log(group)
        .into_iter()
        .skip(from)
        .filter(|e| e.action == "delivery-dropped" && e.detail["to"] == agent)
        .filter_map(|e| e.detail["text"].as_str().map(str::to_owned))
        .collect()
}

/// Drive a reinjection to the point where its delivery-confirmation phase is
/// live (attempt 1 fired at `FAR + 2_000`, nothing confirmed), returning that
/// attempt's `attempted_ms`. The heuristic is off and the arm comes from
/// `request_compact` — same isolation reason as the two pre-#535 tests above:
/// a heuristic window would spuriously re-arm across the multi-minute spans
/// these tests cross.
///
/// `grew` must be the SAME map on every later tick: `compact_nudge_tick`
/// rebaselines its own output counter on every observation, so a constant
/// total reads as "no growth" — i.e. a QUIET pane — from the third tick on.
/// That is what the pre-#535 tests relied on and what #535's busy-deferral
/// test deliberately breaks by advancing the total instead.
pub(crate) fn reinject_awaiting_confirmation(reg: &OrchRegistry, oid: &str, grew: &HashMap<String, u64>) -> u64 {
    let empty = HashMap::new();
    reg.request_compact(oid).unwrap();
    let _ = reg.compact_nudge_tick(FAR, &empty, &HashMap::new(), &HashMap::new(), &HashMap::new(), &HashMap::new(), &HashMap::new());
    let _ = reg.compact_nudge_tick(FAR + 1_000, grew, &HashMap::new(), &HashMap::new(), &HashMap::new(), &HashMap::new(), &HashMap::new());
    let _ = reg.compact_nudge_tick(FAR + 2_000, grew, &HashMap::new(), &HashMap::new(), &HashMap::new(), &HashMap::new(), &HashMap::new());
    FAR + 2_000
}

pub(crate) const REINJECT_TIMEOUT_MS: u64 = 5 * 60 * 1000; // REINJECT_CONFIRM_TIMEOUT_MS
/// REINJECT_ACK_SETTLE_MS — the ordinary (i.e. UNCONDITIONAL) submit path's
/// worst case, stage by stage, deliberately spelled as addends rather than a
/// total so this stays a tripwire rather than a copy:
///   1. echo-verified typing: `ECHO_ATTEMPTS` (3) × (`ECHO_WINDOW` 2000 +
///      `ECHO_RETRY_DELAY` 1500) = 10_500 — the retry sleep runs after the
///      final attempt too
///   2. `PASTE_SUBMIT_DELAY` 500
///   3. `SUBMIT_MAX_WAIT` 45_000
///   4. `SUBMIT_CONFIRM_WINDOW` 600
///   5. sum of `SUBMIT_RETRY_DELAYS` 2_500 + 4_500 — sequential sleeps, so the
///      last blind Enter lands at +7s, not +4.5s
/// Activity before this cannot be a response to the paste on that path
/// (#535, rev-22 D1 + rev-28 Q1).
pub(crate) const REINJECT_ACK_SETTLE_MS: u64 =
    3 * (2_000 + 1_500) + 500 + 45_000 + 600 + 2_500 + 4_500;

fn summary_context(reg: &OrchRegistry, gid: &GroupId, agent: &str) -> Value {
    let s = reg.group_summary(gid);
    s["agents"].as_array().unwrap().iter().find(|a| a["id"] == agent).unwrap()["context"].clone()
}

