//! Ending a kept remote session (#3980): the id checks, the constant end script, the argument
//! list, the parser of the child's lines, and the runner's deadline and failure texts.
//!
//! Integration tests, not unit tests (CLAUDE.md constraint 4): they link the lib, which on
//! Windows needs the comctl32-v6 manifest `build.rs` embeds for integration-test targets. No
//! test starts `ssh` and none contacts a host. Three stand-ins take its place:
//!
//! - **A fake child.** This test binary, started again with `LOOMUX_FAKE_TMUXEND` set, runs
//!   `fake_tmuxend_child_entry`: it answers the end protocol, fails like ssh, or hangs. It runs
//!   on every platform.
//! - **The real end script under a local `sh`** with a stub `tmux` on `PATH`, on unix only.
//! - **The real tmux** on a scratch socket folder, on unix only, when tmux is installed. On a
//!   Linux CI runner it must be.

use loomux_lib::remoteprobe::PROBE_OPTIONS;
use loomux_lib::tmuxend::{
    end_command, end_script, end_with, is_keep_id, parse_end_lines, plan_end, run_end, TmuxEndResult, MAX_IDS,
};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const ID: &str = "orx-0123456789abcdef";
const ID2: &str = "orx-fedcba9876543210";

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn host() -> Vec<String> {
    words(&["-p", "2222", "dev@box"])
}

/// A message a human reads is one paragraph: no line break, no run of leaked indentation.
fn is_one_paragraph(msg: &str) -> bool {
    !msg.contains('\n') && !msg.contains("          ")
}

// ---------------------------------------------------------------------------
// The fake child
// ---------------------------------------------------------------------------

/// The fake child's body. A normal run returns at once (the variable is unset). Modes: `ok`
/// prints a banner, then `K` for every stdin id and a `G` row for an id nobody asked for;
/// `gone` prints `G` for every id; `notmux` prints `N` and ends 5; `fail` writes ssh's
/// connection refusal to stderr on two lines and ends 255; `hang` never ends.
#[test]
fn fake_tmuxend_child_entry() {
    let Ok(mode) = std::env::var("LOOMUX_FAKE_TMUXEND") else {
        return;
    };
    use std::io::{BufRead, Write};
    let out = std::io::stdout();
    let mut out = out.lock();
    let _ = out.write_all(b"\nWelcome to the box\n");
    let ids: Vec<String> = std::io::stdin().lock().lines().map_while(Result::ok).collect();
    match mode.as_str() {
        "ok" => {
            for id in &ids {
                let _ = writeln!(out, "K\t{id}");
            }
            let _ = writeln!(out, "G\torx-1111111111111111");
        }
        "gone" => {
            for id in &ids {
                let _ = writeln!(out, "G\t{id}");
            }
        }
        "notmux" => {
            let _ = writeln!(out, "N");
            let _ = out.flush();
            std::process::exit(5);
        }
        "fail" => {
            let _ = out.flush();
            eprintln!("ssh: connect to host box port 22:");
            eprintln!("          Connection refused");
            std::process::exit(255);
        }
        "hang" => std::thread::sleep(Duration::from_secs(60)),
        _ => {}
    }
    let _ = out.flush();
    std::process::exit(0);
}

fn fake(mode: &str, ids: &[&str], deadline: Duration) -> TmuxEndResult {
    let program = std::env::current_exe().expect("the test binary has a path");
    let args = words(&["fake_tmuxend_child_entry", "--exact", "--nocapture", "--test-threads=1"]);
    let env = vec![("LOOMUX_FAKE_TMUXEND".to_string(), mode.to_string())];
    let asked = words(ids);
    let input: String = ids.iter().map(|id| format!("{id}\n")).collect();
    run_end(&program, &args, &env, input, &asked, deadline)
}

// ---------------------------------------------------------------------------
// Ids and refusals
// ---------------------------------------------------------------------------

#[test]
fn the_id_pattern_is_enforced() {
    assert!(is_keep_id(ID), "the control: a real id passes");
    for bad in [
        "orz-0123456789abcdef",
        "orx-0123456789ABCDEF",
        "orx-0123456789abcde.",
        "orx-0123456789abcde:",
        "orx-0123456789abcdef0",
        "orx-0123456789abcde",
        "orx-012345678 abcdef",
        "orx-",
        "",
        "x; touch pwned",
    ] {
        assert!(!is_keep_id(bad), "{bad:?} must be refused");
    }
}

#[test]
fn a_refused_request_spawns_nothing() {
    let spawns = Cell::new(0usize);
    let program = PathBuf::from("ssh");
    let count = |_: &Path, _: &[String], _: String| {
        spawns.set(spawns.get() + 1);
        TmuxEndResult::Ended { ended: vec![], gone: vec![] }
    };
    let seventeen: Vec<String> = (0..=MAX_IDS).map(|i| format!("orx-{i:016x}")).collect();
    assert_eq!(seventeen.len(), 17);
    for (hosts, ids) in [
        (host(), seventeen.clone()),
        (host(), vec![]),
        (host(), words(&["orx-bad"])),
        (host(), words(&[ID, "x; touch pwned"])),
        (vec![], words(&[ID])),
        (words(&["box", "extra"]), words(&[ID])),
        (words(&["--", "box"]), words(&[ID])),
        (words(&["box\nrm"]), words(&[ID])),
    ] {
        let r = end_with(&hosts, &ids, Some(program.as_path()), count);
        assert!(matches!(r, TmuxEndResult::Refused { .. }), "{hosts:?} {ids:?} gave {r:?}");
        if let TmuxEndResult::Refused { detail } = &r {
            assert!(is_one_paragraph(detail), "{detail:?}");
        }
    }
    assert_eq!(spawns.get(), 0, "nothing was spawned for a refused request");
    // No ssh client: no spawn either, and the variant says so.
    assert_eq!(end_with(&host(), &words(&[ID]), None, count), TmuxEndResult::NoSsh);
    assert_eq!(spawns.get(), 0);
    // The control: a good request reaches the runner exactly once, with the planned input.
    let seen = std::cell::RefCell::new(String::new());
    let r = end_with(&host(), &words(&[ID, ID2]), Some(program.as_path()), |_, _, input| {
        spawns.set(spawns.get() + 1);
        *seen.borrow_mut() = input;
        TmuxEndResult::NoTmux
    });
    assert_eq!(r, TmuxEndResult::NoTmux);
    assert_eq!(spawns.get(), 1);
    assert_eq!(*seen.borrow(), format!("{ID}\n{ID2}\n"));
    let sixteen: Vec<String> = seventeen[..MAX_IDS].to_vec();
    assert!(plan_end(&host(), &sixteen).is_ok(), "exactly the cap is accepted");
}

// ---------------------------------------------------------------------------
// The script and the argument list
// ---------------------------------------------------------------------------

#[test]
fn the_end_script_is_one_constant_line_with_no_single_quote() {
    let script = end_script();
    assert!(!script.contains('\''), "a single quote ends the quoted word");
    assert!(!script.contains('\n') && !script.contains('\r') && !script.contains('\0'));
    assert!(!script.contains("\\\\"), "fish reads a doubled backslash in single quotes as one");
    assert!(script.contains("read -r id"), "the ids come from stdin");
    assert!(script.contains("tmux -L orrerix -f /dev/null kill-session -t \"=$id\""));
    assert_eq!(end_script(), end_script(), "nothing per call is in it");
    let cmd = end_command();
    assert!(cmd.starts_with("exec \"$SHELL\" -l -i -c '"), "{cmd}");
    assert!(cmd.contains(&script.replace('\'', "")), "the script rides inside the command");
}

#[test]
fn the_argument_list_has_the_fixed_options_first_and_the_constant_last() {
    let (args, input) = plan_end(&host(), &words(&[ID])).expect("a good request plans");
    let n = PROBE_OPTIONS.len();
    let head: Vec<&str> = args[..n].iter().map(String::as_str).collect();
    assert_eq!(head, PROBE_OPTIONS.to_vec());
    assert_eq!(&args[n..n + 3], host().as_slice());
    assert_eq!(args[args.len() - 2], "--");
    assert_eq!(args[args.len() - 1], end_command());
    assert_eq!(input, format!("{ID}\n"));
    assert!(plan_end(&words(&["dev@box", "kill-server"]), &words(&[ID])).is_err(), "a word after the destination");
}

#[test]
fn the_parser_keeps_asked_rows_and_ignores_banners() {
    let asked = words(&[ID, ID2]);
    let lines = words(&["Welcome!", "K\torx-0123456789abcdef", "G\torx-fedcba9876543210", "K\torx-9999999999999999", "K orx-0123456789abcdef", ""]);
    assert_eq!(
        parse_end_lines(&lines, &asked),
        Some(TmuxEndResult::Ended { ended: words(&[ID]), gone: words(&[ID2]) })
    );
    assert_eq!(parse_end_lines(&words(&["motd", "N"]), &asked), Some(TmuxEndResult::NoTmux));
    assert_eq!(parse_end_lines(&words(&["only a banner"]), &asked), None);
}

// ---------------------------------------------------------------------------
// The runner, against the fake child
// ---------------------------------------------------------------------------

#[test]
fn the_runner_reads_k_and_g_rows_past_a_banner() {
    assert_eq!(
        fake("ok", &[ID, ID2], Duration::from_secs(20)),
        TmuxEndResult::Ended { ended: words(&[ID, ID2]), gone: vec![] },
        "the unasked G row is ignored"
    );
    assert_eq!(fake("gone", &[ID], Duration::from_secs(20)), TmuxEndResult::Ended { ended: vec![], gone: words(&[ID]) });
    assert_eq!(fake("notmux", &[ID], Duration::from_secs(20)), TmuxEndResult::NoTmux);
}

#[test]
fn a_failed_login_is_one_paragraph_from_ssh_own_words() {
    match fake("fail", &[ID], Duration::from_secs(20)) {
        TmuxEndResult::Failed { detail } => {
            assert!(detail.contains("Connection refused"), "{detail}");
            assert!(is_one_paragraph(&detail), "{detail:?}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
}

#[test]
fn a_hang_is_killed_at_the_deadline() {
    let started = Instant::now();
    assert_eq!(fake("hang", &[ID], Duration::from_millis(1500)), TmuxEndResult::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(15), "the deadline holds: {:?}", started.elapsed());
}

#[test]
fn a_program_that_cannot_start_is_a_one_paragraph_failure() {
    let r = run_end(Path::new("/nonexistent/orrerix-no-ssh"), &[], &[], String::new(), &[], Duration::from_secs(5));
    match r {
        TmuxEndResult::Failed { detail } => assert!(is_one_paragraph(&detail), "{detail:?}"),
        other => panic!("expected Failed, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// The real script under sh (unix)
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod real_sh {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "orrerix-tmuxend-{tag}-{}-{}",
            std::process::id(),
            loomux_lib::remoteprobe::new_nonce()
        ));
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn run_script(path_dir: Option<&Path>, env: &[(&str, &str)], cwd: &Path, input: &str) -> (i32, String) {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(end_script()).current_dir(cwd);
        if let Some(dir) = path_dir {
            let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap_or_default());
            cmd.env("PATH", path);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("sh starts");
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
    }

    #[test]
    fn the_stub_tmux_sees_only_checked_ids_and_nothing_is_injected() {
        let dir = scratch("stub");
        let work = scratch("work");
        let log = dir.join("tmux.log");
        let stub = dir.join("tmux");
        fs::write(
            &stub,
            format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 0\n", log.display()),
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        let input = format!("{ID}\nx; touch pwned\n../a\n\n$(touch pwned)\n{ID2}\n");
        let (code, out) = run_script(Some(&dir), &[], &work, &input);
        assert_eq!(code, 0, "{out}");
        let logged = fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(
            logged,
            format!("-L orrerix -f /dev/null kill-session -t ={ID}\n-L orrerix -f /dev/null kill-session -t ={ID2}\n")
        );
        assert_eq!(out, format!("K\t{ID}\nK\t{ID2}\n"));
        assert!(!work.join("pwned").exists() && !dir.join("pwned").exists(), "no line was run as code");
    }

    #[test]
    fn no_tmux_on_path_says_n_and_ends_5() {
        // A PATH holding only a link to sh: no tmux anywhere on it. The script needs nothing
        // else, since `command -v` and `printf` are built in.
        let only_sh = scratch("notmux");
        let work = scratch("notmux-work");
        let sh = Command::new("sh").arg("-c").arg("command -v sh").output().unwrap();
        let sh_path = PathBuf::from(String::from_utf8_lossy(&sh.stdout).trim());
        std::os::unix::fs::symlink(&sh_path, only_sh.join("sh")).unwrap();
        let mut cmd = Command::new(only_sh.join("sh"));
        cmd.arg("-c").arg(end_script()).current_dir(&work).env("PATH", only_sh.display().to_string());
        let out = cmd.stdin(Stdio::null()).output().unwrap();
        assert_eq!(out.status.code(), Some(5));
        assert_eq!(String::from_utf8_lossy(&out.stdout), "N\n");
    }

    fn tmux_found() -> bool {
        Command::new("tmux").arg("-V").output().map(|o| o.status.success()).unwrap_or(false)
    }

    #[test]
    fn the_real_tmux_gate_is_honest_on_linux_ci() {
        if std::env::var_os("CI").is_some() && cfg!(target_os = "linux") {
            assert!(tmux_found(), "tmux must be installed on the Linux CI leg");
        }
    }

    #[test]
    fn with_the_real_tmux_a_detached_session_is_ended_then_gone() {
        if !tmux_found() {
            return;
        }
        let tmp = scratch("realtmux");
        let tmp_s = tmp.display().to_string();
        let tm = |args: &[&str]| {
            Command::new("tmux")
                .args(["-L", "orrerix", "-f", "/dev/null"])
                .args(args)
                .env("TMUX_TMPDIR", &tmp_s)
                .env_remove("TMUX")
                .output()
                .unwrap()
        };
        assert!(tm(&["new-session", "-d", "-s", ID, "sleep", "60"]).status.success());
        let env = [("TMUX_TMPDIR", tmp_s.as_str())];
        let (code, out) = run_script(None, &env, &tmp, &format!("{ID}\n"));
        assert_eq!((code, out.as_str()), (0, format!("K\t{ID}\n").as_str()));
        assert!(!tm(&["has-session", "-t", &format!("={ID}")]).status.success(), "the session is gone");
        let (_, again) = run_script(None, &env, &tmp, &format!("{ID}\n"));
        assert_eq!(again, format!("G\t{ID}\n"), "a second end says gone");
        let _ = tm(&["kill-server"]);
    }
}
