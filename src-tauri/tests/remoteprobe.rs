//! The background ssh session of the remote reads (#3953): the far command that never
//! varies, what is refused before a byte is written, how a reply is framed and bounded,
//! and how a session ends.
//!
//! Integration tests, not unit tests (CLAUDE.md constraint 4): they link the lib, which
//! on Windows needs the comctl32-v6 manifest `build.rs` embeds for integration-test
//! targets. No test starts ssh and none contacts a host. Two stand-ins take its place:
//!
//! - **A fake child.** This test binary, started again with `LOOMUX_FAKE_PROBE` set, runs
//!   `fake_probe_child_entry`, which speaks the protocol on stdin and stdout. It runs on
//!   every platform, so the framing, the bounds, the deadline and `kill_all` are tested
//!   on Windows too. Its first output is a line break, because the test harness prints
//!   `test … ` without one just before the entry runs.
//! - **The real far loop under a local `sh`**, on unix only: the loop text itself is
//!   exercised against a scratch home folder.

use loomux_lib::remoteprobe::{
    check_host_shape, check_request, clamp_deadline, encode_request, loop_script, new_nonce, probe_args,
    read_bounded_line, remote_command, Frame, FrameParser, Outcome, ProbeManager,
    ProbeOpenResult, ProbeReply, ProbeSession, MAX_ARG_BYTES, MAX_LINE_BYTES, MAX_REPLY_BYTES,
    LS_MAX_ENTRIES, MAX_REQUEST_MS, MIN_REQUEST_MS, OPS, PROBE_OPTIONS,
};
use std::io::Cursor;
use std::path::PathBuf;
use std::time::Duration;

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

// ---------------------------------------------------------------------------
// The fake child
// ---------------------------------------------------------------------------

/// The fake child's body. A normal run returns at once (the env var is unset). When the
/// parent starts this binary again with `LOOMUX_FAKE_PROBE`, it speaks the protocol and
/// ends the process.
#[test]
fn fake_probe_child_entry() {
    let Ok(mode) = std::env::var("LOOMUX_FAKE_PROBE") else {
        return;
    };
    use std::io::{BufRead, Write};
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let nonce = lines.next().and_then(|l| l.ok()).unwrap_or_default();
    if mode == "dead" {
        eprintln!("Permission denied (publickey).");
        std::process::exit(255);
    }
    let out = std::io::stdout();
    let mut out = out.lock();
    let _ = out.write_all(b"\nnoise before the first marker\n");
    let mut seen = 0u32;
    for line in lines {
        let Ok(line) = line else { break };
        let mut it = line.splitn(3, '\t');
        let id: u64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let op = it.next().unwrap_or("").to_string();
        let arg = it.next().unwrap_or("").to_string();
        seen += 1;
        let body: Vec<String> = match (op.as_str(), arg.as_str()) {
            ("now", _) => vec![seen.to_string()],
            ("ls-dirs", "echo") => vec!["Pecho".to_string()],
            ("ls-dirs", "marker") => vec![
                format!("@@E WRONGNONCE {id} 0"),
                format!("@@E {nonce} {} 0", id + 1),
                format!("@@B {nonce} {id}"),
                "tail line".to_string(),
            ],
            ("ls-dirs", "big") => (0..20_000).map(|_| "x".repeat(100)).collect(),
            ("ls-dirs", "long") => vec!["y".repeat(100_000)],
            ("git-branch", "hang") => {
                std::thread::sleep(Duration::from_secs(30));
                vec![]
            }
            ("git-branch", "slow") => {
                std::thread::sleep(Duration::from_millis(700));
                vec!["Bslow".to_string()]
            }
            ("git-branch", "die") => std::process::exit(3),
            ("git-branch", other) => vec![format!("B{other}")],
            _ => vec![],
        };
        let mut text = format!("@@B {nonce} {id}\n");
        for l in body {
            text.push_str(&l);
            text.push('\n');
        }
        text.push_str(&format!("@@E {nonce} {id} 0\n"));
        if out.write_all(text.as_bytes()).is_err() || out.flush().is_err() {
            break;
        }
    }
    std::process::exit(0);
}

fn fake_child() -> (PathBuf, Vec<String>) {
    (
        std::env::current_exe().expect("the test binary has a path"),
        words(&[
            "fake_probe_child_entry",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ]),
    )
}

fn open_fake(mgr: &ProbeManager, machine: &str) -> ProbeOpenResult {
    let (program, args) = fake_child();
    mgr.open_with(
        machine,
        &program,
        &args,
        &[("LOOMUX_FAKE_PROBE".to_string(), "1".to_string())],
    )
}

fn fake_session() -> ProbeSession {
    let (program, args) = fake_child();
    ProbeSession::spawn_with(
        &program,
        &args,
        &[("LOOMUX_FAKE_PROBE".to_string(), "1".to_string())],
    )
    .expect("the fake child starts")
}

fn ok_lines(reply: &ProbeReply) -> Vec<String> {
    match reply {
        ProbeReply::Ok { lines, .. } => lines.clone(),
        other => panic!("expected an answer, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// The far command and the arguments
// ---------------------------------------------------------------------------

#[test]
fn the_far_command_is_one_constant_line_with_no_single_quote() {
    let script = loop_script();
    // It sits inside `'…'` in a command a login shell parses, so a quote or a line break
    // in it would end the word or split the command.
    assert!(!script.contains('\''), "a single quote ends the word");
    assert!(!script.contains('\n') && !script.contains('\r'));
    assert!(!script.contains('\0'));
    let command = remote_command();
    assert_eq!(command, format!("exec sh -c '{script}'"));
    // Constant: nothing per call or per machine is in it.
    assert_eq!(remote_command(), command);
    // Positive control on what it carries: the nonce comes from stdin, not an argument.
    assert!(script.contains("read -r n"));
    // The ops the loop dispatches are exactly the ops the backend allows.
    // An arm reads ` op) out=`, with the space before it: a bare `ls)` would also match the
    // tail of another word, and the check would then pass with no arm at all.
    for op in OPS {
        assert!(
            script.contains(&format!(" {op}) out=")),
            "the loop has no arm for {op}"
        );
    }
    assert!(!script.contains(" nosuchop) out="), "positive control: the arm test can fail");
}

#[test]
fn the_ls_reply_cap_in_the_loop_is_one_more_than_the_cap_the_app_reads() {
    // The app treats an entry past LS_MAX_ENTRIES as "the folder holds more". If the loop
    // stopped at the cap itself, a folder of exactly that size would read as cut.
    assert!(
        loop_script().contains(&format!("head -n {}", LS_MAX_ENTRIES + 1)),
        "the loop's ls cap must be LS_MAX_ENTRIES + 1"
    );
    assert_eq!(LS_MAX_ENTRIES, 1000);
}

#[test]
fn the_fixed_options_come_first_and_the_far_command_last() {
    let host = words(&["-o", "BatchMode=no", "-p", "2222", "user@host"]);
    let full = probe_args(&host).expect("plain host arguments are accepted");
    let head: Vec<&str> = full[..PROBE_OPTIONS.len()]
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(head, PROBE_OPTIONS.to_vec());
    assert_eq!(&full[PROBE_OPTIONS.len()..PROBE_OPTIONS.len() + host.len()], host.as_slice());
    assert_eq!(full[full.len() - 2], "--");
    assert_eq!(full[full.len() - 1], remote_command());
    // ssh keeps the FIRST value of an option, so ours beat the machine's own. Positive
    // control: both are present, and ours is first.
    let ours = full.iter().position(|a| a == "BatchMode=yes").expect("ours");
    let theirs = full.iter().position(|a| a == "BatchMode=no").expect("theirs");
    assert!(ours < theirs);
    assert!(full.iter().any(|a| a == "-T"));
}

#[test]
fn host_arguments_that_could_end_early_or_carry_a_line_are_refused() {
    assert!(probe_args(&words(&["host"])).is_ok());
    assert!(probe_args(&[]).is_err());
    assert!(probe_args(&words(&["host", "--", "rm"])).is_err());
    assert!(probe_args(&words(&["host\nrm"])).is_err());
    assert!(probe_args(&words(&["ho\0st"])).is_err());
    assert!(probe_args(&words(&["host\r"])).is_err());
}

#[test]
fn a_word_after_the_destination_is_refused_because_ssh_would_run_it() {
    // The shapes the frontend builds: options (some with a value word), then the destination.
    for ok in [
        vec!["host"],
        vec!["-p", "22", "-i", "/k/id", "-J", "ops@b", "-o", "ServerAliveInterval=30", "u@h"],
        vec!["-oStrictHostKeyChecking=yes", "-4", "-v", "u@h"],
        vec!["-p22", "u@h"],
    ] {
        assert!(check_host_shape(&words(&ok)).is_ok(), "{ok:?}");
    }
    // A word after the destination is ssh's remote command: it would run before our own.
    for bad in [
        vec!["u@h", "touch", "x"],
        vec!["-p", "22", "u@h", "id"],
        vec!["-o", "A=b", "u@h", "-p", "22"],
        vec!["u@h", "u@h2"],
    ] {
        assert!(check_host_shape(&words(&bad)).is_err(), "{bad:?}");
        assert!(probe_args(&words(&bad)).is_err(), "{bad:?} through probe_args");
    }
    // No destination at all, and a value word that is not mistaken for one.
    assert!(check_host_shape(&words(&["-p", "22"])).is_err());
    assert!(check_host_shape(&[]).is_err());
    assert!(check_host_shape(&words(&["-o", "RemoteCommand=x", "h"])).is_ok(), "an option value is not a command word");
}

#[test]
fn a_request_that_could_carry_code_is_refused_before_it_is_written() {
    // Positive controls: each op's own good shape.
    assert!(check_request("now", "").is_ok());
    assert!(check_request("ls-dirs", "~/my project").is_ok());
    assert!(check_request("ls-dirs", "/a/$(touch x)/`id`").is_ok(), "data, not code");
    assert!(check_request("git-branch", "/srv/app").is_ok());
    assert!(check_request("ls", "~/a b").is_ok());
    assert!(check_request("ls", "/a/$(touch x)/`id`").is_ok(), "data, not code");
    assert!(check_request("sessions", "copilot 1700000000").is_ok());
    assert!(check_request("sessions", "codex 0").is_ok());
    // The refusals.
    for bad in ["a\tb", "a\nb", "a\rb", "a\0b", "a\u{1b}b", "a\u{7f}b"] {
        assert!(check_request("ls-dirs", bad).is_err(), "{bad:?} must be refused");
    }
    assert!(check_request("rm", "x").is_err());
    assert!(check_request("", "x").is_err());
    assert!(check_request("NOW", "").is_err(), "an op is matched exactly");
    assert!(check_request("now", "x").is_err());
    assert!(check_request("ls-dirs", "").is_err());
    assert!(check_request("ls", "").is_err());
    assert!(check_request("ls", "a\tb").is_err());
    assert!(check_request("ls", "a\nb").is_err());
    assert!(check_request("git-branch", "   ").is_err());
    let long = "a".repeat(MAX_ARG_BYTES + 1);
    assert!(check_request("ls-dirs", &long).is_err());
    assert!(check_request("ls-dirs", &long[..MAX_ARG_BYTES]).is_ok());
    for bad in [
        "claude 5",
        "copilot",
        "copilot x",
        "copilot 5 6",
        "copilot -1",
        "copilot 1234567890123",
        " copilot 5",
    ] {
        assert!(check_request("sessions", bad).is_err(), "{bad:?} must be refused");
    }
}

#[test]
fn the_request_line_has_three_tab_separated_fields_and_one_line_break() {
    let line = encode_request(7, "ls-dirs", "~/a b");
    assert_eq!(line, "7\tls-dirs\t~/a b\n");
    assert_eq!(line.matches('\t').count(), 2);
    assert_eq!(line.matches('\n').count(), 1);
    assert_eq!(encode_request(8, "now", ""), "8\tnow\t\n");
}

#[test]
fn a_nonce_is_128_bits_of_hex_and_differs_per_call() {
    let a = new_nonce();
    let b = new_nonce();
    assert_eq!(a.len(), 32);
    assert!(a.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    assert_ne!(a, b);
}

#[test]
fn the_request_deadline_is_moved_into_its_range() {
    assert_eq!(clamp_deadline(0), Duration::from_millis(MIN_REQUEST_MS));
    assert_eq!(clamp_deadline(u64::MAX), Duration::from_millis(MAX_REQUEST_MS));
    assert_eq!(clamp_deadline(5_000), Duration::from_millis(5_000));
}

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

fn feed_all(parser: &mut FrameParser, lines: &[&str]) -> Option<Frame> {
    let mut done = None;
    for l in lines {
        if let Some(frame) = parser.feed(l) {
            done = Some(frame);
        }
    }
    done
}

#[test]
fn a_reply_is_read_between_its_own_markers() {
    let mut p = FrameParser::new("abc", 4);
    let frame = feed_all(
        &mut p,
        &[
            "banner before",
            "@@B abc 3",
            "a stale body line",
            "@@E abc 3 0",
            "@@B abc 4",
            "one",
            "two",
            "@@E abc 4 7",
        ],
    )
    .expect("the end marker arrives");
    assert_eq!(frame.code, 7);
    assert_eq!(frame.lines, vec!["one", "two"]);
    assert!(!frame.truncated);
    // Positive control: the stale frame (id 3) ended nothing, so a parser for id 3 would
    // have stopped there.
    let mut stale = FrameParser::new("abc", 3);
    let early = feed_all(&mut stale, &["@@B abc 3", "x", "@@E abc 3 0"]).expect("ends");
    assert_eq!(early.lines, vec!["x"]);
}

#[test]
fn marker_like_text_in_a_reply_is_data() {
    let mut p = FrameParser::new("abc", 4);
    let frame = feed_all(
        &mut p,
        &[
            "@@B abc 4",
            "@@E zzz 4 0",   // another nonce
            "@@E abc 5 0",   // another id
            "@@B abc 4",     // a second begin
            "@@Eabc 4 0",    // no space
            "  @@E abc 4 0", // leading space
            "real",
            "@@E abc 4 0",
        ],
    )
    .expect("only the real end ends it");
    assert_eq!(frame.code, 0);
    assert_eq!(frame.lines.len(), 6, "{:?}", frame.lines);
    assert_eq!(frame.lines[5], "real");
    // The id is part of the end marker: 4 is not a prefix match for 40.
    let mut q = FrameParser::new("abc", 4);
    assert!(q.feed("@@B abc 4").is_none());
    assert!(q.feed("@@E abc 40 0").is_none());
}

#[test]
fn an_oversized_reply_is_cut_and_says_so() {
    let line = "x".repeat(99);
    let count = MAX_REPLY_BYTES / 100 + 500;
    let mut p = FrameParser::new("n", 1);
    assert!(p.feed("@@B n 1").is_none());
    for _ in 0..count {
        assert!(p.feed(&line).is_none());
    }
    let frame = p.feed("@@E n 1 0").expect("the end still arrives");
    assert!(frame.truncated);
    let kept: usize = frame.lines.iter().map(|l| l.len() + 1).sum();
    assert!(kept <= MAX_REPLY_BYTES, "kept {kept}");
    assert!(frame.lines.len() < count);
    // Positive control: a small reply is whole and not marked.
    let mut small = FrameParser::new("n", 2);
    let whole = feed_all(&mut small, &["@@B n 2", "a", "@@E n 2 0"]).expect("ends");
    assert!(!whole.truncated);
}

#[test]
fn a_line_is_read_whole_up_to_its_bound_and_cut_beyond() {
    let mut r = Cursor::new(b"first\r\nsecond\nthird".to_vec());
    assert_eq!(read_bounded_line(&mut r, 100).unwrap().as_deref(), Some("first"));
    assert_eq!(read_bounded_line(&mut r, 100).unwrap().as_deref(), Some("second"));
    assert_eq!(
        read_bounded_line(&mut r, 100).unwrap().as_deref(),
        Some("third"),
        "a last line with no break is still a line"
    );
    assert_eq!(read_bounded_line(&mut r, 100).unwrap(), None);
    // A line past the bound is cut, and the NEXT line is intact.
    let mut text = "z".repeat(MAX_LINE_BYTES + 5_000).into_bytes();
    text.extend_from_slice(b"\nnext\n");
    let mut r = Cursor::new(text);
    let first = read_bounded_line(&mut r, MAX_LINE_BYTES).unwrap().expect("a line");
    assert_eq!(first.len(), MAX_LINE_BYTES);
    assert_eq!(read_bounded_line(&mut r, MAX_LINE_BYTES).unwrap().as_deref(), Some("next"));
    // Bytes that are not UTF-8 never panic.
    let mut r = Cursor::new(vec![0xff, 0xfe, b'\n']);
    assert!(read_bounded_line(&mut r, 10).unwrap().is_some());
}

// ---------------------------------------------------------------------------
// A session against the fake child
// ---------------------------------------------------------------------------

#[test]
fn a_session_answers_through_the_nonce_and_skips_noise() {
    let mgr = ProbeManager::default();
    assert_eq!(open_fake(&mgr, "m1"), ProbeOpenResult::Ready { reused: false });
    assert_eq!(mgr.len(), 1);
    // Positive control: the child really answers and the handshake counted as request 1.
    let first = mgr.request("m1", "ls-dirs", "echo", 5_000);
    assert_eq!(ok_lines(&first), vec!["Pecho"]);
    // A second open of the same machine shares the session.
    assert_eq!(open_fake(&mgr, "m1"), ProbeOpenResult::Ready { reused: true });
    assert_eq!(mgr.len(), 1);
    mgr.kill_all();
}

#[test]
fn a_reply_that_quotes_marker_text_is_not_cut_short() {
    let mgr = ProbeManager::default();
    open_fake(&mgr, "m1");
    let reply = mgr.request("m1", "ls-dirs", "marker", 5_000);
    let lines = ok_lines(&reply);
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert_eq!(lines[3], "tail line");
    assert!(lines[0].starts_with("@@E WRONGNONCE"));
    // The session is still in step afterwards.
    assert_eq!(ok_lines(&mgr.request("m1", "ls-dirs", "echo", 5_000)), vec!["Pecho"]);
    mgr.kill_all();
}

#[test]
fn a_huge_reply_and_a_huge_line_are_bounded_and_the_session_survives() {
    let mgr = ProbeManager::default();
    open_fake(&mgr, "m1");
    match mgr.request("m1", "ls-dirs", "big", 30_000) {
        ProbeReply::Ok { lines, truncated, .. } => {
            assert!(truncated);
            let kept: usize = lines.iter().map(|l| l.len() + 1).sum();
            assert!(kept <= MAX_REPLY_BYTES);
        }
        other => panic!("expected an answer, got {other:?}"),
    }
    match mgr.request("m1", "ls-dirs", "long", 30_000) {
        ProbeReply::Ok { lines, .. } => {
            assert_eq!(lines.len(), 1);
            assert_eq!(lines[0].len(), MAX_LINE_BYTES, "a long line is cut at its bound");
        }
        other => panic!("expected an answer, got {other:?}"),
    }
    assert_eq!(ok_lines(&mgr.request("m1", "ls-dirs", "echo", 5_000)), vec!["Pecho"]);
    mgr.kill_all();
}

#[test]
fn a_request_past_its_deadline_ends_the_session() {
    let mgr = ProbeManager::default();
    open_fake(&mgr, "m1");
    let started = std::time::Instant::now();
    assert_eq!(mgr.request("m1", "git-branch", "hang", 200), ProbeReply::TimedOut);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the deadline, not the child's 30 s sleep, ended the wait"
    );
    // The half-read session is gone, not left out of step.
    assert_eq!(mgr.len(), 0);
    assert_eq!(mgr.request("m1", "ls-dirs", "echo", 5_000), ProbeReply::NotOpen);
    // A new open starts a new session.
    assert_eq!(open_fake(&mgr, "m1"), ProbeOpenResult::Ready { reused: false });
    mgr.kill_all();
}

#[test]
fn a_late_reply_to_an_earlier_request_is_dropped_by_the_next_one() {
    let session = fake_session();
    assert!(matches!(
        session.request("now", "", Duration::from_secs(10)),
        Outcome::Done(_)
    ));
    // The child sleeps 700 ms before it answers this one.
    assert_eq!(
        session.request("git-branch", "slow", Duration::from_millis(150)),
        Outcome::TimedOut
    );
    assert!(session.is_alive(), "a bare session survives a timeout");
    // The next request first sees the stale reply (id 2) and must skip it.
    match session.request("git-branch", "next", Duration::from_secs(10)) {
        Outcome::Done(frame) => assert_eq!(frame.lines, vec!["Bnext"]),
        other => panic!("expected the answer to the second request, got {other:?}"),
    }
    session.kill();
    assert!(!session.is_alive());
    assert_eq!(
        session.request("now", "", Duration::from_secs(1)),
        Outcome::Dead
    );
}

#[test]
fn a_session_whose_child_ends_is_dead_and_forgotten() {
    let mgr = ProbeManager::default();
    open_fake(&mgr, "m1");
    assert_eq!(mgr.request("m1", "git-branch", "die", 10_000), ProbeReply::Dead);
    assert_eq!(mgr.len(), 0);
    assert_eq!(mgr.request("m1", "ls-dirs", "echo", 5_000), ProbeReply::NotOpen);
}

#[test]
fn a_refused_request_never_reaches_the_child() {
    let mgr = ProbeManager::default();
    open_fake(&mgr, "m1");
    // The fake's `now` answers with how many requests it has read. The handshake was 1.
    assert!(matches!(
        mgr.request("m1", "ls-dirs", "a\nb", 5_000),
        ProbeReply::Refused { .. }
    ));
    assert!(matches!(
        mgr.request("m1", "ls-dirs", "a\tb", 5_000),
        ProbeReply::Refused { .. }
    ));
    assert!(matches!(
        mgr.request("m1", "rm", "x", 5_000),
        ProbeReply::Refused { .. }
    ));
    assert_eq!(ok_lines(&mgr.request("m1", "now", "", 5_000)), vec!["2"]);
    mgr.kill_all();
}

#[test]
fn a_request_for_a_machine_with_no_session_says_so() {
    let mgr = ProbeManager::default();
    assert_eq!(mgr.request("nobody", "now", "", 1_000), ProbeReply::NotOpen);
    // Closing what is not open is harmless.
    mgr.close("nobody");
    assert!(mgr.is_empty());
}

#[test]
fn close_ends_one_machine_and_kill_all_ends_every_machine() {
    let mgr = ProbeManager::default();
    open_fake(&mgr, "m1");
    open_fake(&mgr, "m2");
    open_fake(&mgr, "m3");
    assert_eq!(mgr.len(), 3);
    mgr.close("m2");
    assert_eq!(mgr.len(), 2);
    assert_eq!(mgr.request("m2", "now", "", 1_000), ProbeReply::NotOpen);
    assert!(matches!(mgr.request("m1", "now", "", 5_000), ProbeReply::Ok { .. }));
    mgr.kill_all();
    assert_eq!(mgr.len(), 0);
    assert_eq!(mgr.request("m1", "now", "", 1_000), ProbeReply::NotOpen);
    assert_eq!(mgr.request("m3", "now", "", 1_000), ProbeReply::NotOpen);
}

#[test]
fn a_child_that_ends_before_answering_is_unavailable_with_its_reason() {
    let (program, args) = fake_child();
    let mgr = ProbeManager::default();
    let result = mgr.open_with(
        "m1",
        &program,
        &args,
        &[("LOOMUX_FAKE_PROBE".to_string(), "dead".to_string())],
    );
    match result {
        ProbeOpenResult::Unavailable { stderr_tail } => {
            assert!(stderr_tail.contains("Permission denied"), "{stderr_tail:?}");
        }
        other => panic!("expected unavailable, got {other:?}"),
    }
    assert!(mgr.is_empty(), "a failed open stores nothing");
}

#[test]
fn a_child_that_says_nothing_times_out_at_the_open_deadline() {
    // The child is this test binary running `fake_probe_silent_entry`, which reads
    // nothing and answers nothing, so only the deadline can end the open.
    let mgr = ProbeManager::default();
    let (program, _) = fake_child();
    let result = mgr.open_with_deadline(
        "m1",
        &program,
        &words(&["fake_probe_silent_entry", "--exact", "--nocapture"]),
        &[("LOOMUX_FAKE_SILENT".to_string(), "1".to_string())],
        Duration::from_millis(400),
    );
    assert_eq!(result, ProbeOpenResult::TimedOut);
    assert!(mgr.is_empty());
}

/// The silent child: reads stdin and answers nothing for 20 s.
#[test]
fn fake_probe_silent_entry() {
    if std::env::var("LOOMUX_FAKE_SILENT").is_err() {
        return;
    }
    std::thread::sleep(Duration::from_secs(20));
    std::process::exit(0);
}

#[test]
fn a_program_that_cannot_start_is_a_failure_not_a_panic() {
    let mgr = ProbeManager::default();
    let result = mgr.open_with(
        "m1",
        &PathBuf::from("definitely-not-a-program-3953"),
        &[],
        &[],
    );
    assert!(matches!(result, ProbeOpenResult::Failed { .. }), "{result:?}");
    assert!(mgr.is_empty());
}

#[test]
fn the_wire_shapes_the_frontend_reads() {
    assert_eq!(
        json(&ProbeReply::Ok { code: 0, lines: vec!["a".to_string()], truncated: false }),
        r#"{"kind":"ok","code":0,"lines":["a"],"truncated":false}"#
    );
    assert_eq!(json(&ProbeReply::NotOpen), r#"{"kind":"notOpen"}"#);
    assert_eq!(json(&ProbeReply::TimedOut), r#"{"kind":"timedOut"}"#);
    assert_eq!(
        json(&ProbeOpenResult::Ready { reused: true }),
        r#"{"kind":"ready","reused":true}"#
    );
    assert_eq!(
        json(&ProbeOpenResult::Unavailable { stderr_tail: "x".to_string() }),
        r#"{"kind":"unavailable","stderrTail":"x"}"#
    );
    assert_eq!(json(&ProbeOpenResult::NoSsh), r#"{"kind":"noSsh"}"#);
}

fn json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).expect("serializes")
}

// ---------------------------------------------------------------------------
// The real far loop, under a local sh
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod real_loop {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "orrerix-remoteprobe-{tag}-{}-{}",
            std::process::id(),
            new_nonce()
        ));
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn session_in(home: &Path) -> ProbeSession {
        ProbeSession::spawn_with(
            Path::new("sh"),
            &["-c".to_string(), loop_script()],
            &[("HOME".to_string(), home.display().to_string())],
        )
        .expect("sh starts")
    }

    fn ask(s: &ProbeSession, op: &str, arg: &str) -> Frame {
        match s.request(op, arg, Duration::from_secs(20)) {
            Outcome::Done(frame) => frame,
            other => panic!("{op} {arg:?}: {other:?}"),
        }
    }

    #[test]
    fn now_is_the_far_clock_in_seconds() {
        let home = scratch("now");
        let s = session_in(&home);
        let frame = ask(&s, "now", "");
        assert_eq!(frame.code, 0);
        let secs: u64 = frame.lines[0].parse().expect("digits");
        let local = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(secs.abs_diff(local) < 60, "far {secs} vs local {local}");
    }

    #[test]
    fn an_op_the_loop_does_not_know_is_refused_there_too() {
        let s = session_in(&scratch("unknown"));
        let frame = ask(&s, "bogus", "x");
        assert_eq!(frame.code, 2);
        assert!(frame.lines.is_empty());
        // And the loop is still in step.
        assert_eq!(ask(&s, "now", "").code, 0);
    }

    #[test]
    fn ls_dirs_lists_visible_subfolders_and_resolves_the_tilde() {
        let home = scratch("ls");
        fs::create_dir_all(home.join("proj/alpha")).unwrap();
        fs::create_dir_all(home.join("proj/with space")).unwrap();
        fs::create_dir_all(home.join("proj/.hidden")).unwrap();
        fs::write(home.join("proj/file.txt"), "x").unwrap();
        let s = session_in(&home);
        for arg in ["~/proj", "proj", &format!("{}/proj", home.display())] {
            let frame = ask(&s, "ls-dirs", arg);
            assert_eq!(frame.code, 0, "{arg}");
            let dirs: Vec<&str> = frame
                .lines
                .iter()
                .filter_map(|l| l.strip_prefix('D'))
                .collect();
            assert_eq!(dirs, vec!["alpha", "with space"], "{arg}: {:?}", frame.lines);
            let resolved = frame.lines[0].strip_prefix('P').expect("the folder first");
            assert!(resolved.ends_with("/proj"), "{resolved}");
        }
        // A folder that does not exist answers nothing at all, with code 0.
        let none = ask(&s, "ls-dirs", "~/missing");
        assert_eq!((none.code, none.lines.len()), (0, 0));
    }

    /// The rows of an `ls` answer: the folder, then each entry as (type, size, mtime, name).
    fn ls_rows(frame: &Frame) -> (Option<String>, Vec<(String, String, String, String)>) {
        let mut folder = None;
        let mut rows = Vec::new();
        for line in &frame.lines {
            if let Some(p) = line.strip_prefix('P') {
                folder = Some(p.to_string());
            } else if let Some(rest) = line.strip_prefix("E\t") {
                let mut it = rest.splitn(4, '\t');
                rows.push((
                    it.next().unwrap_or("").to_string(),
                    it.next().unwrap_or("").to_string(),
                    it.next().unwrap_or("").to_string(),
                    it.next().unwrap_or("").to_string(),
                ));
            }
        }
        rows.sort_by(|a, b| a.3.cmp(&b.3));
        (folder, rows)
    }

    #[test]
    fn ls_lists_files_and_folders_with_type_size_and_time_hidden_ones_too() {
        let home = scratch("lsfiles");
        let dir = home.join("proj");
        fs::create_dir_all(dir.join("alpha")).unwrap();
        fs::create_dir_all(dir.join("with space")).unwrap();
        fs::create_dir_all(dir.join(".hidden")).unwrap();
        fs::write(dir.join("file.txt"), "12345").unwrap();
        fs::write(dir.join("we ird [1].txt"), "xy").unwrap();
        fs::write(dir.join(".dotfile"), "").unwrap();
        std::os::unix::fs::symlink("file.txt", dir.join("link")).unwrap();
        let s = session_in(&home);
        let expected = |rows: &Vec<(String, String, String, String)>| {
            let find = |name: &str| rows.iter().find(|r| r.3 == name).unwrap_or_else(|| panic!("{name} missing in {rows:?}"));
            assert_eq!(find("alpha").0, "d");
            assert_eq!(find("with space").0, "d");
            assert_eq!(find(".hidden").0, "d");
            assert_eq!(find("file.txt").0, "f");
            assert_eq!(find("file.txt").1, "5", "the size in bytes");
            assert_eq!(find("we ird [1].txt").1, "2");
            assert_eq!(find(".dotfile").1, "0");
            assert_eq!(find("link").0, "l", "a link is reported as a link, never followed");
            let mtime: f64 = find("file.txt").2.parse().expect("seconds, maybe with a fraction");
            assert!(mtime > 1_000_000_000.0, "{mtime}");
            assert_eq!(rows.len(), 7, "{rows:?}");
        };
        for arg in ["~/proj", "proj", &format!("{}/proj", home.display())] {
            let frame = ask(&s, "ls", arg);
            assert_eq!(frame.code, 0, "{arg}");
            let (folder, rows) = ls_rows(&frame);
            assert!(folder.expect("the folder first").ends_with("/proj"), "{arg}");
            assert_eq!(frame.lines[0].chars().next(), Some('P'), "the folder row comes first");
            expected(&rows);
        }
        // A folder that does not exist answers nothing at all, with code 0. An empty folder
        // answers its own name and no entries: the two are told apart by the P row.
        let none = ask(&s, "ls", "~/missing");
        assert_eq!((none.code, none.lines.len()), (0, 0));
        fs::create_dir_all(home.join("empty")).unwrap();
        let empty = ask(&s, "ls", "~/empty");
        assert_eq!(empty.lines.len(), 1, "{:?}", empty.lines);
        assert!(empty.lines[0].starts_with('P'));
    }

    #[test]
    fn ls_leaves_out_a_name_with_a_control_character_so_it_cannot_forge_a_row() {
        let home = scratch("lsforge");
        let dir = home.join("d");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("good.txt"), "12").unwrap();
        // A name that holds a line break and then a whole row of its own: unless it is left out,
        // the listing would show an entry "forged" that is not there.
        fs::write(dir.join("a\nE\tf\t1\t1\tforged"), "").unwrap();
        fs::write(dir.join("tab\there"), "").unwrap();
        fs::write(dir.join("esc\u{1b}[31m"), "").unwrap();
        let fast = session_in(&home);
        let slow_text = loop_script().replace("find . -maxdepth 0 -printf \"\"", "false");
        assert_ne!(slow_text, loop_script(), "the probe of find was not swapped out");
        let slow = ProbeSession::spawn_with(
            Path::new("sh"),
            &["-c".to_string(), slow_text],
            &[("HOME".to_string(), home.display().to_string())],
        )
        .expect("sh starts");
        for (label, session) in [("find -printf", &fast), ("the loop", &slow)] {
            let frame = ask(session, "ls", "~/d");
            let (folder, rows) = ls_rows(&frame);
            assert!(folder.is_some(), "{label}");
            // Positive control: the plain name is listed, so "nothing forged" is not "nothing read".
            let names: Vec<&str> = rows.iter().map(|r| r.3.as_str()).collect();
            assert_eq!(names, vec!["good.txt"], "{label}: {:?}", frame.lines);
            assert!(
                !frame.lines.iter().any(|l| l.contains("forged")),
                "{label}: a name forged a row: {:?}",
                frame.lines
            );
        }
    }

    #[test]
    fn ls_stops_one_row_past_the_cap_and_the_slow_path_lists_the_same_rows() {
        let home = scratch("lscap");
        let dir = home.join("big");
        fs::create_dir_all(&dir).unwrap();
        for i in 0..LS_MAX_ENTRIES + 20 {
            fs::write(dir.join(format!("f{i}")), "").unwrap();
        }
        let s = session_in(&home);
        let frame = ask(&s, "ls", "~/big");
        let (_, rows) = ls_rows(&frame);
        assert_eq!(rows.len(), LS_MAX_ENTRIES + 1, "the cap, plus the one row that says more");
        // Positive control: a smaller folder is not cut.
        fs::create_dir_all(home.join("few")).unwrap();
        fs::write(home.join("few/a"), "").unwrap();
        assert_eq!(ls_rows(&ask(&s, "ls", "~/few")).1.len(), 1);
        // The fallback for a find without -printf lists the same names, types and sizes.
        let slow = loop_script().replace("find . -maxdepth 0 -printf \"\"", "false");
        assert_ne!(slow, loop_script(), "the probe of find was not swapped out");
        let slow_session = ProbeSession::spawn_with(
            Path::new("sh"),
            &["-c".to_string(), slow],
            &[("HOME".to_string(), home.display().to_string())],
        )
        .expect("sh starts");
        fs::write(home.join("few/b"), "xyz").unwrap();
        let fast_rows = ls_rows(&ask(&s, "ls", "~/few")).1;
        let slow_rows = ls_rows(&ask(&slow_session, "ls", "~/few")).1;
        let key = |rows: &Vec<(String, String, String, String)>| -> Vec<(String, String, String)> {
            rows.iter().map(|r| (r.0.clone(), r.1.clone(), r.3.clone())).collect()
        };
        assert_eq!(key(&fast_rows), key(&slow_rows));
        assert_eq!(fast_rows.len(), 2);
    }

    #[test]
    fn an_argument_is_data_never_code() {
        let home = scratch("inject");
        let marker = home.join("pwned");
        let s = session_in(&home);
        for arg in [
            format!("$(touch {})", marker.display()),
            format!("`touch {}`", marker.display()),
            format!("x; touch {}", marker.display()),
            format!("x' ; touch {} ; '", marker.display()),
            format!("x\" ; touch {} ; \"", marker.display()),
        ] {
            let _ = ask(&s, "ls-dirs", &arg);
            let _ = ask(&s, "ls", &arg);
            let _ = ask(&s, "git-branch", &arg);
        }
        assert!(!marker.exists(), "an argument ran as code");
        // A folder NAMED like a command substitution is listed, not run. Positive control.
        fs::create_dir_all(home.join("x/$(touch pwned2)")).unwrap();
        let frame = ask(&s, "ls-dirs", "~/x");
        assert!(frame.lines.iter().any(|l| l == "D$(touch pwned2)"), "{:?}", frame.lines);
        assert!(!home.join("pwned2").exists());
    }

    fn git_available() -> bool {
        std::process::Command::new("git")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    #[test]
    fn git_branch_names_the_branch_the_hash_when_detached_and_nothing_elsewhere() {
        if !git_available() {
            eprintln!("git is not installed here; the branch op is not exercised");
            return;
        }
        let home = scratch("git");
        let repo = home.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.email=a@b.c", "-c", "user.name=n"])
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .expect("git runs");
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["init", "-q", "-b", "feat/probe"]);
        git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        let s = session_in(&home);
        assert_eq!(ask(&s, "git-branch", "~/repo").lines, vec!["Bfeat/probe"]);
        let hash = git(&["rev-parse", "--short", "HEAD"]);
        git(&["checkout", "-q", "--detach"]);
        assert_eq!(ask(&s, "git-branch", "~/repo").lines, vec![format!("H{hash}")]);
        // Not a repository, and not a folder: empty, code 0.
        fs::create_dir_all(home.join("plain")).unwrap();
        for arg in ["~/plain", "~/nowhere"] {
            let frame = ask(&s, "git-branch", arg);
            assert_eq!((frame.code, frame.lines.len()), (0, 0), "{arg}");
        }
    }

    #[test]
    fn sessions_lists_copilot_and_codex_files_changed_since() {
        let home = scratch("sessions");
        let copilot_id = "11111111-aaaa-bbbb-cccc-222222222222";
        let cdir = home.join(".copilot/session-state").join(copilot_id);
        fs::create_dir_all(&cdir).unwrap();
        fs::write(
            cdir.join("workspace.yaml"),
            "id: x\ncwd: /srv/app\ncreated_at: 2026-12-12T10:00:00.000Z\n",
        )
        .unwrap();
        let codex_id = "33333333-4444-5555-6666-777777777777";
        let xdir = home.join(".codex/sessions/2026/12/12");
        fs::create_dir_all(&xdir).unwrap();
        fs::write(
            xdir.join(format!("rollout-2026-12-12T10-00-00-{codex_id}.jsonl")),
            "{\"timestamp\":\"2026-12-12T10:05:00.500Z\",\"type\":\"session_meta\",\"payload\":{\"id\":\"i\",\"cwd\":\"/srv/app\",\"instructions\":\"{\\\"cwd\\\":\\\"/evil\\\"}\"}}\nsecond\n",
        )
        .unwrap();
        // A file whose name has no uuid, and a folder that is not an id, are skipped.
        fs::write(xdir.join("rollout-bad-name.jsonl"), "{}\n").unwrap();
        let bad = home.join(".copilot/session-state/not an id");
        fs::create_dir_all(&bad).unwrap();
        fs::write(bad.join("workspace.yaml"), "cwd: /x\n").unwrap();
        let s = session_in(&home);
        let rows = |cli: &str, since: u64| -> Vec<Vec<String>> {
            let frame = ask(&s, "sessions", &format!("{cli} {since}"));
            assert_eq!(frame.code, 0);
            frame
                .lines
                .iter()
                .map(|l| l.split('\t').map(str::to_string).collect())
                .collect()
        };
        let copilot = rows("copilot", 0);
        assert_eq!(copilot.len(), 1, "{copilot:?}");
        assert_eq!(copilot[0][0], "S");
        assert_eq!(copilot[0][1], copilot_id);
        assert!(copilot[0][2].parse::<u64>().unwrap() > 1_000_000_000);
        assert_eq!(copilot[0][3], "2026-12-12T10:00:00.000Z", "the session's own start, not the file's mtime");
        assert_eq!(copilot[0][4], "/srv/app");
        let codex = rows("codex", 0);
        assert_eq!(codex.len(), 1, "{codex:?}");
        assert_eq!(codex[0][1], codex_id);
        assert_eq!(codex[0][3], "2026-12-12T10:05:00.500Z", "the first timestamp on the line");
        assert_eq!(codex[0][4], "/srv/app", "the first cwd, not the one quoted in the text");
        // A `since` in the far future finds nothing. Positive control: the same call with
        // 0 found both rows above.
        let far = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 10 * 24 * 3600;
        assert!(rows("copilot", far).is_empty());
        assert!(rows("codex", far).is_empty());
        // A copilot file with no `created_at` still lists, with an EMPTY start: the app then
        // refuses to adopt it rather than guess from the file's mtime.
        let old = home.join(".copilot/session-state/99999999-aaaa-bbbb-cccc-000000000000");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("workspace.yaml"), "cwd: /srv/app\n").unwrap();
        let after = rows("copilot", 0);
        let bare = after.iter().find(|r| r[1] == "99999999-aaaa-bbbb-cccc-000000000000").expect("listed");
        assert_eq!(bare[3], "", "{bare:?}");
        // No store at all is an empty answer.
        let empty = session_in(&scratch("nostore"));
        let frame = ask(&empty, "sessions", "copilot 0");
        assert_eq!((frame.code, frame.lines.len()), (0, 0));
    }
}
