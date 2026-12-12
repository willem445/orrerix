//! The Remote machines dialog's connection test (#3950): what the backend adds
//! in front of the caller's arguments, how it bounds ssh's stderr, the wire
//! shape the frontend classifier reads, and the runner's three endings.
//!
//! Integration tests, not unit tests (CLAUDE.md constraint 4): they link the
//! lib, which on Windows needs the comctl32-v6 manifest `build.rs` embeds for
//! integration-test targets. The runner tests use a stand-in program, never a
//! real ssh and never a real host.

use loomux_lib::sshtest::{
    run_ssh_test, tail, test_args, SshTestResult, NON_INTERACTIVE_OPTIONS, STDERR_TAIL_BYTES,
};
use std::time::Duration;

#[test]
fn the_non_interactive_options_come_before_everything_the_caller_sent() {
    let caller: Vec<String> = ["-o", "BatchMode=no", "-p", "2222", "host", "--", "exit 0"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let full = test_args(&caller);
    let head: Vec<&str> = full[..NON_INTERACTIVE_OPTIONS.len()]
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(head, NON_INTERACTIVE_OPTIONS.to_vec());
    assert_eq!(&full[NON_INTERACTIVE_OPTIONS.len()..], caller.as_slice());
    // The point of the order: ssh keeps the FIRST value it reads for an option,
    // so the caller's own `BatchMode=no` loses to ours. Positive control: both
    // are really present, and ours is first.
    let ours = full
        .iter()
        .position(|a| a == "BatchMode=yes")
        .expect("ours is present");
    let theirs = full
        .iter()
        .position(|a| a == "BatchMode=no")
        .expect("theirs is present");
    assert!(ours < theirs);
    assert!(full.iter().any(|a| a == "-T"));
}

#[test]
fn no_arguments_still_yields_the_options() {
    assert_eq!(test_args(&[]).len(), NON_INTERACTIVE_OPTIONS.len());
}

#[test]
fn the_stderr_tail_keeps_the_end_and_obeys_its_bound() {
    let text = format!(
        "{}{}",
        "banner line\n".repeat(500),
        "Permission denied (publickey)."
    );
    assert!(
        text.len() > STDERR_TAIL_BYTES,
        "the specimen must exceed the bound"
    );
    let kept = tail(&text, STDERR_TAIL_BYTES);
    assert!(kept.len() <= STDERR_TAIL_BYTES);
    assert!(
        kept.ends_with("Permission denied (publickey)."),
        "ssh's reason is at the END"
    );
    assert!(text.ends_with(&kept));
    // Under the bound it is returned whole.
    assert_eq!(tail("short", STDERR_TAIL_BYTES), "short");
    assert_eq!(tail("", 10), "");
    assert_eq!(tail("anything", 0), "");
}

#[test]
fn the_stderr_tail_never_splits_a_multibyte_character() {
    // Two bytes per character, and a bound that falls between them.
    let text = "é".repeat(100);
    for max in [1usize, 2, 3, 99, 100, 101, 199] {
        let kept = tail(&text, max);
        assert!(kept.len() <= max, "max {max}: kept {} bytes", kept.len());
        assert!(text.ends_with(&kept), "max {max}: not a suffix");
        assert!(
            kept.chars().all(|c| c == 'é'),
            "max {max}: a character was cut"
        );
    }
}

#[test]
fn the_wire_shape_is_what_the_frontend_classifier_reads() {
    let json = |r: &SshTestResult| serde_json::to_value(r).expect("serializes");
    assert_eq!(
        json(&SshTestResult::Exited {
            code: Some(255),
            stderr_tail: "x".to_string()
        }),
        serde_json::json!({"kind": "exited", "code": 255, "stderrTail": "x"})
    );
    assert_eq!(
        json(&SshTestResult::Exited {
            code: None,
            stderr_tail: String::new()
        }),
        serde_json::json!({"kind": "exited", "code": null, "stderrTail": ""})
    );
    assert_eq!(
        json(&SshTestResult::TimedOut),
        serde_json::json!({"kind": "timedOut"})
    );
    assert_eq!(
        json(&SshTestResult::NoSsh),
        serde_json::json!({"kind": "noSsh"})
    );
    assert_eq!(
        json(&SshTestResult::Failed {
            detail: "d".to_string()
        }),
        serde_json::json!({"kind": "failed", "detail": "d"})
    );
}

#[test]
fn the_breadcrumb_variant_names_carry_no_foreign_text() {
    let exited = SshTestResult::Exited {
        code: Some(1),
        stderr_tail: "secret-looking text".to_string(),
    };
    let failed = SshTestResult::Failed {
        detail: "C:\\Users\\someone\\key".to_string(),
    };
    for (result, expected) in [
        (&exited, "exited"),
        (&SshTestResult::TimedOut, "timed-out"),
        (&SshTestResult::NoSsh, "no-ssh"),
        (&failed, "failed"),
    ] {
        assert_eq!(result.variant(), expected);
    }
}

#[test]
fn a_program_that_cannot_start_is_failed_not_a_panic() {
    let result = run_ssh_test(
        std::path::Path::new("orrerix-no-such-ssh-client-3950"),
        &[],
        Duration::from_secs(5),
    );
    assert!(
        matches!(result, SshTestResult::Failed { .. }),
        "got {result:?}"
    );
}

#[cfg(target_os = "windows")]
mod runner {
    use super::*;
    use loomux_lib::sshtest::READER_GRACE;
    use std::path::Path;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn an_exit_code_and_stderr_come_back_as_data() {
        let result = run_ssh_test(
            Path::new("cmd.exe"),
            &args(&["/C", "echo boom 1>&2 & exit 3"]),
            Duration::from_secs(20),
        );
        match result {
            SshTestResult::Exited { code, stderr_tail } => {
                assert_eq!(code, Some(3));
                assert!(stderr_tail.contains("boom"), "stderr was {stderr_tail:?}");
            }
            other => panic!("expected Exited, got {other:?}"),
        }
    }

    #[test]
    fn a_clean_exit_is_code_zero() {
        let result = run_ssh_test(
            Path::new("cmd.exe"),
            &args(&["/C", "exit 0"]),
            Duration::from_secs(20),
        );
        assert!(
            matches!(result, SshTestResult::Exited { code: Some(0), .. }),
            "got {result:?}"
        );
    }

    #[test]
    fn a_process_the_child_left_behind_does_not_hold_the_verdict_back() {
        // The jump-host shape: the child exits, a process it started stays alive
        // and may still hold the stderr pipe. The kill-on-close job ends it, so
        // the reader finishes at once. Without the job the reader would wait for
        // the lingering process (60 s here), which only `READER_GRACE` bounds.
        // This is an elapsed-time witness: it reads the same on a machine where
        // the lingering process does not inherit the pipe.
        let started = std::time::Instant::now();
        let result = run_ssh_test(
            Path::new("cmd.exe"),
            &args(&["/C", "start /B ping -n 60 127.0.0.1 & exit 0"]),
            Duration::from_secs(20),
        );
        assert!(
            matches!(result, SshTestResult::Exited { code: Some(0), .. }),
            "got {result:?}"
        );
        assert!(
            started.elapsed() < READER_GRACE.mul_f32(0.6),
            "the verdict waited {:?} for a process the child left behind",
            started.elapsed()
        );
    }

    #[test]
    fn a_child_that_outlives_the_deadline_is_killed_and_reported_as_timed_out() {
        let started = std::time::Instant::now();
        // `ping -n 60` runs for about a minute; the deadline is one second.
        let result = run_ssh_test(
            Path::new("ping.exe"),
            &args(&["-n", "60", "127.0.0.1"]),
            Duration::from_secs(1),
        );
        assert_eq!(result, SshTestResult::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the test waited for the child instead of killing it"
        );
    }
}
