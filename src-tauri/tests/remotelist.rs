//! Listing a machine's kept sessions and session history (#3987): the constant script, the
//! argument list, the parser of the reply, and the runner's bounds.
//!
//! Integration tests, not unit tests (CLAUDE.md constraint 4). No test starts `ssh` or an agent
//! CLI, and none contacts a host. Three stand-ins take their place:
//!
//! - **A fake child.** This test binary, started again with `LOOMUX_FAKE_LIST` set, runs
//!   `fake_list_child_entry`. It runs on every platform.
//! - **The real script under a local `sh`** over a fixture `HOME`, with stub `tmux` and `ps`
//!   on `PATH`, on unix only.
//! - **The real tmux** on a scratch socket folder, on unix only, when tmux is installed. On a
//!   Linux CI runner it must be. The pane's process is `sh`, never an agent CLI.

use loomux_lib::remotelist::{
    clean_text, is_session_id, list_command, list_script, list_with, parse_listing, plan_list, run_list, KeptState,
    Listing, RemoteListResult, MAX_KEPT, MAX_OUTPUT_BYTES, MAX_PER_CLI, STORES,
};
use loomux_lib::remoteprobe::PROBE_OPTIONS;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const ID: &str = "orx-0123456789abcdef";
const ID2: &str = "orx-fedcba9876543210";
const UUID: &str = "0f0e0d0c-1234-4abc-8def-000000000001";
const UUID2: &str = "0f0e0d0c-1234-4abc-8def-000000000002";

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn host() -> Vec<String> {
    words(&["-p", "2222", "dev@box"])
}

fn is_one_paragraph(msg: &str) -> bool {
    !msg.contains('\n') && !msg.contains("          ")
}

fn parse(lines: &[&str]) -> Listing {
    parse_listing(&words(lines)).expect("the begin marker is present")
}

fn claude_user_line(cwd: &str, text: &str) -> String {
    format!(r#"L	{{"type":"user","cwd":"{cwd}","message":{{"content":"{text}"}}}}"#)
}

// ---------------------------------------------------------------------------
// The script and the argument list
// ---------------------------------------------------------------------------

#[test]
fn the_list_script_is_one_constant_line_with_no_single_quote() {
    let script = list_script();
    assert!(!script.contains('\''), "a single quote ends the quoted word");
    assert!(!script.contains('\n') && !script.contains('\r') && !script.contains('\0'));
    assert!(!script.contains("\\\\"), "fish reads a doubled backslash in single quotes as one");
    assert!(script.contains("tmux -L orrerix -f /dev/null -u"), "our own tmux server");
    assert!(!script.contains("@MAX@") && !script.contains("@KEPT@"), "every placeholder is filled");
    assert!(!STORES.is_empty());
    for s in STORES {
        assert!(script.contains(&format!("st {} \"{}\"", s.cli, s.root)), "{} is in the script", s.cli);
    }
    assert_eq!(list_script(), script, "nothing per call is in it");
    let cmd = list_command();
    assert!(cmd.starts_with("exec \"$SHELL\" -l -i -c '"), "{cmd}");
}

#[test]
fn the_argument_list_has_the_fixed_options_first_and_the_constant_last() {
    let args = plan_list(&host()).expect("a good request plans");
    let n = PROBE_OPTIONS.len();
    let head: Vec<&str> = args[..n].iter().map(String::as_str).collect();
    assert_eq!(head, PROBE_OPTIONS.to_vec());
    assert_eq!(&args[n..n + 3], host().as_slice());
    assert_eq!(args[args.len() - 2], "--");
    assert_eq!(args[args.len() - 1], list_command());
}

#[test]
fn a_refused_request_spawns_nothing() {
    let spawns = Cell::new(0usize);
    let program = PathBuf::from("ssh");
    let count = |_: &Path, _: &[String]| {
        spawns.set(spawns.get() + 1);
        RemoteListResult::TimedOut
    };
    for hosts in [vec![], words(&["box", "rm -rf"]), words(&["--", "box"]), words(&["box\nrm"])] {
        let r = list_with(&hosts, Some(program.as_path()), count);
        assert!(matches!(r, RemoteListResult::Refused { .. }), "{hosts:?} gave {r:?}");
    }
    assert_eq!(list_with(&host(), None, count), RemoteListResult::NoSsh);
    assert_eq!(spawns.get(), 0);
    assert_eq!(list_with(&host(), Some(program.as_path()), count), RemoteListResult::TimedOut);
    assert_eq!(spawns.get(), 1, "the control: a good request reaches the runner once");
}

// ---------------------------------------------------------------------------
// The parser
// ---------------------------------------------------------------------------

#[test]
fn kept_and_history_rows_are_read_past_a_banner() {
    let user = claude_user_line("/work/app", "Fix the build");
    let f = format!("F\tclaude\t1700000100.5\t/home/u/.claude/projects/-work-app/{UUID}.jsonl");
    let k = format!("K\t{ID}\t1700000000\t1\trunning\t/work/app\tsh -c x orrerix-run claude");
    let listing = parse(&["Welcome!", "K\tignored before the marker", "@@ORX-BEGIN", "N\t1700000200", &k, &f, &user, "@@ORX-END", "after"]);
    assert_eq!(listing.now_sec, 1_700_000_200);
    assert!(!listing.truncated);
    assert_eq!(listing.kept.len(), 1);
    let kept = &listing.kept[0];
    assert_eq!((kept.id.as_str(), kept.created_sec, kept.attached, kept.state), (ID, 1_700_000_000, 1, KeptState::Running));
    assert_eq!(kept.cwd, "/work/app");
    assert_eq!(listing.history.len(), 1);
    let row = &listing.history[0];
    assert_eq!((row.cli.as_str(), row.id.as_str(), row.modified_sec), ("claude", UUID, 1_700_000_100));
    assert_eq!((row.title.as_str(), row.cwd.as_str()), ("Fix the build", "/work/app"));
}

#[test]
fn a_reply_with_no_marker_is_not_an_answer_and_one_with_no_end_is_truncated() {
    assert_eq!(parse_listing(&words(&["motd", "N\t1"])), None);
    let listing = parse(&["@@ORX-BEGIN", "N\t1700000000"]);
    assert!(listing.truncated, "no end marker: there may be more");
}

#[test]
fn hostile_rows_are_dropped_or_cleaned() {
    let good = format!("K\t{ID}\t1\t0\tended\t/w\tcmd");
    let lines: Vec<String> = [
        "@@ORX-BEGIN".to_string(),
        "K\torx-NOTHEX0000000000\t1\t0\trunning\t/w\tc".to_string(),
        "K\t$(touch pwned)\t1\t0\trunning\t/w\tc".to_string(),
        "K\torx-0123456789abcdef\t1\t0\trunning\t/w".to_string(),
        format!("K\t{ID2}\t1\t0\trunning\t/w\tc\textra"),
        good.clone(),
        good,
        format!("F\tevil\t1\t/x/{UUID}.jsonl"),
        format!("F\tclaude\tnot-a-time\t/x/{UUID}.jsonl"),
        "F\tclaude\t1\t/x/; rm -rf.jsonl".to_string(),
        "F\tclaude\t1\t/x/agent-abc.jsonl".to_string(),
        format!("F\tclaude\t1\t/x/{UUID}.jsonl"),
        claude_user_line("/w", "\\u001b[31mred\\u001b[0m \\u202eevil\\u0007 \\u001b]0;title\\u0007done"),
        format!("L\t{}", "x".repeat(200_000)),
        "@@ORX-END".to_string(),
    ]
    .into_iter()
    .collect();
    let listing = parse_listing(&lines).expect("begin marker");
    assert_eq!(listing.kept.len(), 1, "only the well-formed, unique kept row: {:?}", listing.kept);
    assert_eq!(listing.kept[0].state, KeptState::Ended);
    assert_eq!(listing.history.len(), 1, "{:?}", listing.history);
    let title = &listing.history[0].title;
    assert_eq!(title, "red evil  done", "escapes, bell and override are gone");
}

#[test]
fn the_caps_hold() {
    let mut lines = vec!["@@ORX-BEGIN".to_string()];
    for i in 0..(MAX_KEPT + 10) {
        lines.push(format!("K\torx-{i:016x}\t1\t0\trunning\t/w\tc"));
    }
    for i in 0..(MAX_PER_CLI + 10) {
        lines.push(format!("F\tclaude\t{i}\t/x/0f0e0d0c-1234-4abc-8def-{i:012x}.jsonl"));
    }
    let listing = parse_listing(&lines).expect("begin marker");
    assert_eq!(listing.kept.len(), MAX_KEPT);
    assert_eq!(listing.history.len(), MAX_PER_CLI);
}

#[test]
fn each_store_reads_its_own_head() {
    let pi = format!("F\tpi\t10\t/h/.pi/agent/sessions/--w--/2026-01-01T00-00-00-000Z_{UUID}.jsonl");
    let codex = format!("F\tcodex\t9\t/h/.codex/sessions/2026/01/01/rollout-2026-01-01T00-00-00-{UUID}.jsonl");
    let zst = format!("F\tcodex\t8\t/h/.codex/sessions/2026/01/01/rollout-2026-01-01T00-00-00-{UUID2}.jsonl.zst");
    let copilot = "F\tcopilot\t7\t/h/.copilot/session-state/x/workspace.yaml".to_string();
    let listing = parse(&[
        "@@ORX-BEGIN",
        &pi,
        &format!(r#"L	{{"type":"session","id":"{UUID}","cwd":"/pi/dir"}}"#),
        r#"L	{"type":"message","message":{"role":"user","content":"pi prompt"}}"#,
        &codex,
        &format!(r#"L	{{"type":"session_meta","payload":{{"id":"{UUID}","cwd":"/codex/dir"}}}}"#),
        r#"L	{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"codex prompt"}]}}"#,
        &zst,
        &copilot,
        &format!("L\tid: {UUID2}"),
        "L\tname: copilot name",
        "L\tcwd: /copilot/dir",
        "@@ORX-END",
    ]);
    let rows: Vec<(&str, &str, &str, &str)> = listing
        .history
        .iter()
        .map(|r| (r.cli.as_str(), r.id.as_str(), r.title.as_str(), r.cwd.as_str()))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("pi", UUID, "pi prompt", "/pi/dir"),
            ("codex", UUID, "codex prompt", "/codex/dir"),
            ("codex", UUID2, "(no prompt)", ""),
            ("copilot", UUID2, "copilot name", "/copilot/dir"),
        ]
    );
}

#[test]
fn ids_and_text_rules() {
    assert!(is_session_id(UUID));
    for bad in ["", "abc", "-abcdef12", "abcdef1g", "abcdef12 x", "abcdef12;x", &"a".repeat(65)] {
        assert!(!is_session_id(bad), "{bad:?}");
    }
    assert_eq!(clean_text("a\tb\nc\u{0}d", 100), "a b c d");
    assert_eq!(clean_text("\u{1b}[1;32mok\u{1b}[0m \u{1b}]8;;http://x\u{1b}\\link", 100), "ok link");
    assert_eq!(clean_text(&"é".repeat(50), 10), "é".repeat(10));
}

// ---------------------------------------------------------------------------
// The runner, against the fake child
// ---------------------------------------------------------------------------

/// The fake child's body. A normal run returns at once (the variable is unset).
#[test]
fn fake_list_child_entry() {
    let Ok(mode) = std::env::var("LOOMUX_FAKE_LIST") else {
        return;
    };
    use std::io::Write;
    let out = std::io::stdout();
    let mut out = out.lock();
    let _ = out.write_all(b"\nWelcome to the box\n");
    match mode.as_str() {
        "ok" => {
            let _ = writeln!(out, "@@ORX-BEGIN\nN\t5\nK\t{ID}\t1\t0\trunning\t/w\tc\n@@ORX-END");
        }
        "cut" => {
            let _ = writeln!(out, "@@ORX-BEGIN\nN\t5");
        }
        "dropped" => {
            let _ = writeln!(out, "@@ORX-BEGIN\nN\t5");
            let _ = out.flush();
            eprintln!("Connection closed by remote host");
            std::process::exit(255);
        }
        "flood" => {
            let _ = writeln!(out, "@@ORX-BEGIN\nK\t{ID}\t1\t0\trunning\t/w\tc");
            let line = "x".repeat(4096);
            for _ in 0..(MAX_OUTPUT_BYTES / 4096 + 100) {
                let _ = writeln!(out, "{line}");
            }
            let _ = writeln!(out, "@@ORX-END");
        }
        "banner" => {}
        "fail" => {
            let _ = out.flush();
            eprintln!("dev@box: Permission denied (publickey).");
            std::process::exit(255);
        }
        "hang" => std::thread::sleep(Duration::from_secs(60)),
        _ => {}
    }
    let _ = out.flush();
    std::process::exit(0);
}

fn fake(mode: &str, deadline: Duration) -> RemoteListResult {
    let program = std::env::current_exe().expect("the test binary has a path");
    let args = words(&["fake_list_child_entry", "--exact", "--nocapture", "--test-threads=1"]);
    let env = vec![("LOOMUX_FAKE_LIST".to_string(), mode.to_string())];
    run_list(&program, &args, &env, deadline)
}

fn listed(r: RemoteListResult) -> Listing {
    match r {
        RemoteListResult::Listed(l) => l,
        other => panic!("expected Listed, got {other:?}"),
    }
}

#[test]
fn the_runner_reads_a_listing_past_a_banner() {
    let l = listed(fake("ok", Duration::from_secs(20)));
    assert_eq!((l.now_sec, l.kept.len(), l.truncated), (5, 1, false));
    assert!(listed(fake("cut", Duration::from_secs(20))).truncated);
}

#[test]
fn a_reply_over_the_cap_is_cut_and_marked() {
    let l = listed(fake("flood", Duration::from_secs(60)));
    assert!(l.truncated);
    assert_eq!(l.kept.len(), 1, "what came before the cap is kept");
}

#[test]
fn a_failure_is_one_paragraph_from_ssh_own_words() {
    for (mode, expect) in [("fail", "Permission denied"), ("dropped", "Connection closed"), ("banner", "did not answer")] {
        match fake(mode, Duration::from_secs(20)) {
            RemoteListResult::Failed { detail } => {
                assert!(detail.contains(expect), "{mode}: {detail}");
                assert!(is_one_paragraph(&detail), "{detail:?}");
            }
            other => panic!("{mode}: expected Failed, got {other:?}"),
        }
    }
}

#[test]
fn a_hang_is_killed_at_the_deadline() {
    let started = Instant::now();
    assert_eq!(fake("hang", Duration::from_millis(1500)), RemoteListResult::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(15), "the deadline holds: {:?}", started.elapsed());
}

// ---------------------------------------------------------------------------
// The real script under sh (unix)
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod real_sh {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "orrerix-list-{tag}-{}-{}",
            std::process::id(),
            loomux_lib::remoteprobe::new_nonce()
        ));
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn write_at(path: &Path, text: &str, mtime_sec: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(mtime_sec)).unwrap();
    }

    fn stub(dir: &Path, name: &str, body: &str) {
        let p = dir.join(name);
        fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Run the script with `HOME` at `home`, `stubs` first on `PATH` and no store variables.
    fn run_script(home: &Path, path: &str, env: &[(&str, &str)]) -> Listing {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(list_script())
            .current_dir(home)
            .env("HOME", home)
            .env("PATH", path)
            .env_remove("CODEX_HOME")
            .env_remove("COPILOT_HOME")
            .env_remove("PI_CODING_AGENT_SESSION_DIR")
            .env_remove("PI_CODING_AGENT_DIR");
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.stdin(Stdio::null()).output().expect("sh starts");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "{}: {text}", out.status);
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        let listing = parse_listing(&lines).unwrap_or_else(|| panic!("no begin marker: {text}"));
        assert!(!listing.truncated, "no end marker: {text}");
        listing
    }

    fn with_stubs(stubs: &Path) -> String {
        format!("{}:{}", stubs.display(), std::env::var("PATH").unwrap_or_default())
    }

    /// A tmux that answers the two commands the script sends, and a ps in which process 4242
    /// has a child and 4343 has none.
    fn stubs() -> PathBuf {
        let dir = scratch("stubs");
        stub(
            &dir,
            "tmux",
            &format!(
                r##"shift 5
case $1 in
list-sessions) printf '%s\n' {ID} {ID2} not-ours 'x; touch pwned' orx-short ;;
display-message)
  t=$4; f=$5
  case "$t|$f" in
  "={ID}:|#{{pane_pid}}") echo 4242 ;;
  "={ID2}:|#{{pane_pid}}") echo 4343 ;;
  *"#{{session_created}}") echo 1700000000 ;;
  "={ID}:|#{{session_attached}}") echo 1 ;;
  *"#{{session_attached}}") echo 0 ;;
  *"#{{pane_dead}}") echo 0 ;;
  "={ID}:|#{{pane_current_path}}") printf '/work/a\nK\t{ID2}\t9\t9\trunning\t/forged\tx\n' ;;
  *"#{{pane_current_path}}") echo /work/b ;;
  *"#{{pane_start_command}}") echo 'sh -c "x" orrerix-run claude --session-id {UUID}' ;;
  esac ;;
esac"##
            ),
        );
        stub(&dir, "ps", "printf '    1\\n 4242\\n'");
        dir
    }

    fn fixture_home() -> PathBuf {
        let home = scratch("home");
        let claude = home.join(".claude/projects/-work-app");
        write_at(
            &claude.join(format!("{UUID}.jsonl")),
            "{\"type\":\"user\",\"cwd\":\"/work/app\",\"message\":{\"content\":\"newest claude\"}}\n",
            1_700_000_300,
        );
        write_at(
            &claude.join(format!("{UUID2}.jsonl")),
            "{\"type\":\"user\",\"cwd\":\"/work/app\",\"message\":{\"content\":\"older claude\"}}\n",
            1_700_000_100,
        );
        // A subagent transcript, and a file name that would forge a row: neither is listed.
        write_at(&claude.join("agent-1.jsonl"), "{}\n", 1_700_000_900);
        write_at(&claude.join(format!("x\nK\t{ID}.jsonl")), "{}\n", 1_700_000_901);
        write_at(
            &home.join(format!(".pi/agent/sessions/--w--/2026-01-01T00-00-00-000Z_{UUID}.jsonl")),
            &format!(
                "{{\"type\":\"session\",\"id\":\"{UUID}\",\"cwd\":\"/pi/dir\"}}\n{{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":\"pi prompt\"}}}}\n"
            ),
            1_700_000_200,
        );
        write_at(
            &home.join(format!(".codex/sessions/2026/01/01/rollout-2026-01-01T00-00-00-{UUID}.jsonl")),
            &format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{UUID}\",\"cwd\":\"/codex/dir\"}}}}\n"),
            1_700_000_150,
        );
        write_at(
            &home.join(".copilot/session-state/s1/workspace.yaml"),
            &format!("id: {UUID2}\nname: copilot name\ncwd: /copilot/dir\n"),
            1_700_000_120,
        );
        home
    }

    #[test]
    fn the_script_lists_kept_sessions_and_every_store() {
        let home = fixture_home();
        let stubs = stubs();
        let listing = run_script(&home, &with_stubs(&stubs), &[]);
        assert!(listing.now_sec > 1_700_000_000);
        let kept: Vec<(&str, KeptState, u32, &str)> =
            listing.kept.iter().map(|k| (k.id.as_str(), k.state, k.attached, k.cwd.as_str())).collect();
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert_eq!((kept[0].0, kept[0].1, kept[0].2), (ID, KeptState::Running, 1));
        assert!(kept[0].3.starts_with("/work/a K"), "the line break in a folder forged no row: {:?}", kept[0].3);
        assert_eq!(kept[1], (ID2, KeptState::Ended, 0, "/work/b"));
        assert!(listing.kept[0].start_command.contains("orrerix-run claude"));
        assert!(!home.join("pwned").exists(), "no session name was run as code");

        let rows: Vec<(&str, &str)> = listing.history.iter().map(|r| (r.cli.as_str(), r.title.as_str())).collect();
        assert_eq!(
            rows,
            vec![
                ("claude", "newest claude"),
                ("claude", "older claude"),
                ("pi", "pi prompt"),
                ("codex", "(no prompt)"),
                ("copilot", "copilot name"),
            ]
        );
        assert_eq!(listing.history[0].modified_sec, 1_700_000_300);
        assert_eq!(listing.history[0].cwd, "/work/app");
    }

    #[test]
    fn the_store_variables_move_the_stores() {
        let home = scratch("vars");
        let store = scratch("pi-flat");
        write_at(
            &store.join(format!("2026-01-01T00-00-00-000Z_{UUID}.jsonl")),
            "{\"type\":\"session\",\"cwd\":\"/flat\"}\n",
            1_700_000_000,
        );
        let codex = scratch("codex-home");
        write_at(
            &codex.join(format!("sessions/2026/01/01/rollout-2026-01-01T00-00-00-{UUID2}.jsonl.zst")),
            "\u{1}\u{2}not text",
            1_600_000_000,
        );
        let stubs = stubs();
        let listing = run_script(
            &home,
            &with_stubs(&stubs),
            &[
                ("PI_CODING_AGENT_SESSION_DIR", store.to_str().unwrap()),
                ("CODEX_HOME", codex.to_str().unwrap()),
            ],
        );
        let rows: Vec<(&str, &str, &str)> =
            listing.history.iter().map(|r| (r.cli.as_str(), r.id.as_str(), r.cwd.as_str())).collect();
        assert_eq!(rows, vec![("pi", UUID, "/flat"), ("codex", UUID2, "")]);
    }

    #[test]
    fn only_the_newest_files_of_a_store_are_read() {
        let home = scratch("cap");
        let dir = home.join(".claude/projects/p");
        for i in 0..(MAX_PER_CLI + 3) {
            write_at(&dir.join(format!("0f0e0d0c-1234-4abc-8def-{i:012x}.jsonl")), "{}\n", 1_700_000_000 + i as u64);
        }
        let stubs = stubs();
        let listing = run_script(&home, &with_stubs(&stubs), &[]);
        assert_eq!(listing.history.len(), MAX_PER_CLI);
        assert_eq!(listing.history[0].modified_sec, 1_700_000_000 + (MAX_PER_CLI + 2) as u64);
        assert!(listing.history.iter().all(|r| r.modified_sec >= 1_700_000_003), "the oldest three are left out");
    }

    #[test]
    fn a_machine_with_no_tmux_and_no_stores_is_an_empty_list() {
        // A PATH holding only what the script needs, and no tmux.
        let bin = scratch("bin");
        for tool in ["sh", "date", "find", "stat", "sort", "head", "sed", "tr", "ps"] {
            let found = Command::new("sh").arg("-c").arg(format!("command -v {tool}")).output().unwrap();
            let real = PathBuf::from(String::from_utf8_lossy(&found.stdout).trim());
            std::os::unix::fs::symlink(&real, bin.join(tool)).unwrap();
        }
        let home = scratch("empty-home");
        let listing = run_script(&home, &bin.display().to_string(), &[]);
        assert!(listing.kept.is_empty() && listing.history.is_empty());
        assert!(listing.now_sec > 0, "the control: the script did run");
    }

    fn tmux_found() -> bool {
        Command::new("tmux").arg("-V").output().map(|o| o.status.success()).unwrap_or(false)
    }

    #[test]
    fn with_the_real_tmux_a_kept_session_is_listed() {
        if !tmux_found() {
            assert!(!(std::env::var_os("CI").is_some() && cfg!(target_os = "linux")), "tmux must be on the Linux CI leg");
            return;
        }
        let tmp = scratch("realtmux");
        let work = scratch("folder with space");
        let tmp_s = tmp.display().to_string();
        let work_s = work.display().to_string();
        let tm = |args: &[&str]| {
            Command::new("tmux")
                .args(["-L", "orrerix", "-f", "/dev/null"])
                .args(args)
                .env("TMUX_TMPDIR", &tmp_s)
                .env_remove("TMUX")
                .output()
                .unwrap()
        };
        // The launch's shape: a wrapper `sh` whose child is the program. The program words are
        // only words here: `sh -c` gets them as positional parameters and runs `sleep`.
        let running = tm(&[
            "new-session", "-d", "-s", ID, "-c", &work_s, "sh", "-c", "sleep 60; true", "orrerix-run", "claude",
            "--session-id", UUID,
        ]);
        assert!(running.status.success(), "{}", String::from_utf8_lossy(&running.stderr));
        let waiting = tm(&["new-session", "-d", "-s", ID2, "sh", "-c", "read x", "orrerix-run", "pi"]);
        assert!(waiting.status.success(), "{}", String::from_utf8_lossy(&waiting.stderr));
        std::thread::sleep(Duration::from_millis(500));

        let home = scratch("realtmux-home");
        let path = std::env::var("PATH").unwrap_or_default();
        let listing = run_script(&home, &path, &[("TMUX_TMPDIR", tmp_s.as_str())]);
        let _ = tm(&["kill-server"]);

        assert_eq!(listing.kept.len(), 2, "{:?}", listing.kept);
        let a = listing.kept.iter().find(|k| k.id == ID).expect("the running session");
        assert_eq!((a.state, a.attached), (KeptState::Running, 0), "{a:?}");
        assert!(a.cwd.ends_with(work.file_name().unwrap().to_str().unwrap()), "{a:?}");
        assert!(a.start_command.contains("orrerix-run") && a.start_command.contains("claude"), "{a:?}");
        assert!(a.start_command.contains(UUID), "{a:?}");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        assert!(a.created_sec > now - 120 && a.created_sec <= now + 5, "{a:?}");
        let b = listing.kept.iter().find(|k| k.id == ID2).expect("the waiting session");
        assert_eq!(b.state, KeptState::Ended, "a wrapper with no child waits for Enter: {b:?}");
    }
}
