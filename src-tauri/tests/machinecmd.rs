//! The runner of a machine's power commands (#3952): what it refuses before it runs
//! anything, how it plans a batch shim for `cmd.exe`, the wire shape the frontend reads,
//! and the runner's endings.
//!
//! Integration tests, not unit tests (CLAUDE.md constraint 4): they link the lib, which on
//! Windows needs the comctl32-v6 manifest `build.rs` embeds for integration-test targets.
//! The runner tests use harmless stand-ins (`cmd.exe /C echo running`, a batch file the
//! test writes), never a cloud CLI and never a real machine.

use loomux_lib::machinecmd::{
    check_argv, clamp_timeout, cmd_unsafe, is_batch_shim, plan_launch, run_argv, Launch,
    MachineCommandResult, MAX_ARGV_WORDS, MAX_TIMEOUT_MS, MAX_WORD_BYTES, MIN_TIMEOUT_MS,
};
use std::path::Path;
use std::time::Duration;

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_command_that_no_caller_should_send_is_refused_with_a_sentence() {
    assert!(check_argv(&words(&["aws", "ec2", "start-instances"])).is_ok());
    // Each refusal below has the accepting case above as its positive control.
    assert!(check_argv(&[]).is_err());
    assert!(check_argv(&words(&["  "])).is_err());
    let many: Vec<String> = (0..=MAX_ARGV_WORDS).map(|i| format!("w{i}")).collect();
    assert!(check_argv(&many).is_err());
    assert!(check_argv(&many[..MAX_ARGV_WORDS]).is_ok());
    let long = "x".repeat(MAX_WORD_BYTES + 1);
    assert!(check_argv(&[long]).is_err());
    assert!(check_argv(&["x".repeat(MAX_WORD_BYTES)]).is_ok());
    assert!(check_argv(&words(&["prog", "a\0b"])).is_err());
}

#[test]
fn a_refused_command_runs_nothing_and_says_failed() {
    let result = run_argv(&[], 5_000);
    assert!(
        matches!(result, MachineCommandResult::Failed { ref detail } if !detail.is_empty()),
        "got {result:?}"
    );
}

#[test]
fn the_deadline_is_moved_into_the_allowed_range() {
    assert_eq!(clamp_timeout(0), Duration::from_millis(MIN_TIMEOUT_MS));
    assert_eq!(
        clamp_timeout(u64::MAX),
        Duration::from_millis(MAX_TIMEOUT_MS)
    );
    assert_eq!(clamp_timeout(45_000), Duration::from_millis(45_000));
}

#[test]
fn cmd_unsafe_names_exactly_the_characters_cmd_reads_as_syntax() {
    for bad in [
        "a\"b", "50%", "a^b", "a&b", "a|b", "a<b", "a>b", "a\nb", "a\rb",
    ] {
        assert!(cmd_unsafe(bad), "{bad:?} must be unsafe");
    }
    // Positive control: ordinary words, spaces, brackets and a trailing dash pass.
    for ok in [
        "start-instances",
        "i-0123456789abcdef0",
        "--query",
        "Reservations[0].Instances[0].State.Name",
        "two words",
        "(Get-VM -Name 'x').State",
        "",
    ] {
        assert!(!cmd_unsafe(ok), "{ok:?} must be safe");
    }
}

#[test]
fn a_native_program_starts_directly_and_a_batch_file_goes_through_the_shell() {
    let shell = Path::new("C:\\Windows\\System32\\cmd.exe");
    let args = words(&["compute", "instances", "list"]);
    let direct = plan_launch(Path::new("C:\\tools\\prog.exe"), &args, shell).expect("plans");
    assert_eq!(
        direct,
        Launch::Direct {
            program: "C:\\tools\\prog.exe".into(),
            args: args.clone()
        }
    );
    assert!(is_batch_shim(Path::new("C:\\tools\\gcloud.CMD")));
    assert!(is_batch_shim(Path::new("C:\\tools\\az.bat")));
    assert!(!is_batch_shim(Path::new("C:\\tools\\prog.exe")));
    assert!(!is_batch_shim(Path::new("C:\\tools\\noext")));

    let shim =
        plan_launch(Path::new("C:\\Program Files\\g\\gcloud.cmd"), &args, shell).expect("plans");
    assert_eq!(
        shim,
        Launch::Shim {
            shell: shell.to_path_buf(),
            raw_tail:
                "/d /v:off /s /c \"\"C:\\Program Files\\g\\gcloud.cmd\" compute instances list\""
                    .to_string()
        }
    );
}

#[test]
fn a_batch_file_gets_a_quoted_word_wherever_a_batch_parser_would_split_it() {
    let shell = Path::new("cmd.exe");
    let shim = plan_launch(
        Path::new("C:\\t\\az.cmd"),
        &words(&[
            "vm",
            "get-instance-view",
            "--query",
            "a b",
            "k=v",
            "x,y",
            "",
        ]),
        shell,
    )
    .expect("plans");
    let Launch::Shim { raw_tail, .. } = shim else {
        panic!("a .cmd is planned as a shim");
    };
    assert_eq!(
        raw_tail,
        "/d /v:off /s /c \"\"C:\\t\\az.cmd\" vm get-instance-view --query \"a b\" \"k=v\" \"x,y\" \"\"\""
    );
}

#[test]
fn a_batch_file_refuses_a_word_cmd_cannot_carry_and_a_native_program_does_not() {
    let shell = Path::new("cmd.exe");
    for bad in [
        "a&b", "50%", "a\"b", "a^b", "a|b", "a<b", "a>b", "a\nb", "dir\\",
    ] {
        let refused = plan_launch(Path::new("C:\\t\\az.cmd"), &words(&["ok", bad]), shell);
        assert!(refused.is_err(), "{bad:?} must refuse a shim");
        // The same word is fine for a native program: Rust quotes it, and no shell reads it.
        let direct = plan_launch(Path::new("C:\\t\\prog.exe"), &words(&["ok", bad]), shell);
        assert!(direct.is_ok(), "{bad:?} must not refuse a native program");
    }
    // A path that holds a syntax character is refused for the same reason.
    assert!(plan_launch(Path::new("C:\\a&b\\az.cmd"), &[], shell).is_err());
    // Positive control: the same shim with safe words plans.
    assert!(plan_launch(Path::new("C:\\t\\az.cmd"), &words(&["ok", "fine"]), shell).is_ok());
}

#[test]
fn the_wire_shape_is_what_the_frontend_reads() {
    let json = |r: &MachineCommandResult| serde_json::to_value(r).expect("serializes");
    assert_eq!(
        json(&MachineCommandResult::Exited {
            code: Some(2),
            stdout_tail: "o".to_string(),
            stderr_tail: "e".to_string()
        }),
        serde_json::json!({"kind": "exited", "code": 2, "stdoutTail": "o", "stderrTail": "e"})
    );
    assert_eq!(
        json(&MachineCommandResult::TimedOut),
        serde_json::json!({"kind": "timedOut"})
    );
    assert_eq!(
        json(&MachineCommandResult::NoProgram),
        serde_json::json!({"kind": "noProgram"})
    );
    assert_eq!(
        json(&MachineCommandResult::Failed {
            detail: "d".to_string()
        }),
        serde_json::json!({"kind": "failed", "detail": "d"})
    );
}

#[test]
fn the_breadcrumb_variant_names_carry_no_foreign_text() {
    let exited = MachineCommandResult::Exited {
        code: Some(1),
        stdout_tail: "secret-looking text".to_string(),
        stderr_tail: "C:\\Users\\someone\\key".to_string(),
    };
    let failed = MachineCommandResult::Failed {
        detail: "C:\\Users\\someone\\key".to_string(),
    };
    for (result, expected) in [
        (&exited, "exited"),
        (&MachineCommandResult::TimedOut, "timed-out"),
        (&MachineCommandResult::NoProgram, "no-program"),
        (&failed, "failed"),
    ] {
        assert_eq!(result.variant(), expected);
    }
}

#[test]
fn a_program_that_is_not_there_is_no_program_not_a_panic() {
    let result = run_argv(&words(&["orrerix-no-such-program-3952", "arg"]), 5_000);
    assert_eq!(result, MachineCommandResult::NoProgram);
}

#[cfg(target_os = "windows")]
mod runner {
    use super::*;
    use loomux_lib::sshtest::READER_GRACE;
    use std::path::PathBuf;

    #[test]
    fn an_exit_code_and_both_tails_come_back_as_data() {
        let result = run_argv(
            &words(&["cmd.exe", "/C", "echo running& echo boom 1>&2& exit 3"]),
            20_000,
        );
        match result {
            MachineCommandResult::Exited {
                code,
                stdout_tail,
                stderr_tail,
            } => {
                assert_eq!(code, Some(3));
                assert!(stdout_tail.contains("running"), "stdout {stdout_tail:?}");
                assert!(stderr_tail.contains("boom"), "stderr {stderr_tail:?}");
                // Each stream holds its own text and not the other's.
                assert!(!stdout_tail.contains("boom"));
                assert!(!stderr_tail.contains("running"));
            }
            other => panic!("expected Exited, got {other:?}"),
        }
    }

    #[test]
    fn a_clean_exit_is_code_zero() {
        let result = run_argv(&words(&["cmd.exe", "/C", "echo stopped"]), 20_000);
        assert!(
            matches!(result, MachineCommandResult::Exited { code: Some(0), ref stdout_tail, .. } if stdout_tail.contains("stopped")),
            "got {result:?}"
        );
    }

    #[test]
    fn output_is_cut_to_its_tail() {
        // About 40 KB of lines, then a marker: only the end may come back.
        let result = run_argv(
            &words(&[
                "cmd.exe",
                "/C",
                "for /L %i in (1,1,2000) do @echo padding-padding-padding & echo the-end-marker",
            ]),
            60_000,
        );
        match result {
            MachineCommandResult::Exited { stdout_tail, .. } => {
                assert!(stdout_tail.len() <= loomux_lib::machinecmd::OUTPUT_TAIL_BYTES);
                assert!(stdout_tail.contains("the-end-marker"), "{stdout_tail:?}");
            }
            other => panic!("expected Exited, got {other:?}"),
        }
    }

    #[test]
    fn a_child_that_outlives_the_deadline_is_killed_with_its_tree() {
        // The grandchild holds both pipes. Without the kill-on-close job the readers wait
        // for it (60 s), bounded only by READER_GRACE per reader. With it, the verdict
        // arrives right after the one-second deadline. An elapsed-time witness.
        let started = std::time::Instant::now();
        let result = run_argv(
            &words(&[
                "cmd.exe",
                "/C",
                "start /B ping -n 60 127.0.0.1 & ping -n 60 127.0.0.1",
            ]),
            MIN_TIMEOUT_MS,
        );
        assert_eq!(result, MachineCommandResult::TimedOut);
        assert!(
            started.elapsed() < READER_GRACE.mul_f32(0.8),
            "the verdict waited {:?} for the tree",
            started.elapsed()
        );
    }

    /// A scratch folder whose name holds a space, so a shim path needs quoting.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Scratch {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir()
                .join(format!("orrerix machinecmd {}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("creates the scratch folder");
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A shim that records that it ran, echoes its first argument and exits 4.
    fn write_shim(dir: &Path) -> PathBuf {
        let shim = dir.join("fake-cloud.cmd");
        std::fs::write(
            &shim,
            "@echo off\r\necho ran> \"%~dp0ran.txt\"\r\necho stopped %~1\r\nexit /b 4\r\n",
        )
        .expect("writes the shim");
        shim
    }

    #[test]
    fn a_batch_shim_runs_through_cmd_with_its_arguments_intact() {
        let scratch = Scratch::new();
        let shim = write_shim(&scratch.0);
        let result = run_argv(
            &words(&[shim.to_str().expect("utf-8 path"), "hello world"]),
            20_000,
        );
        match result {
            MachineCommandResult::Exited {
                code, stdout_tail, ..
            } => {
                assert_eq!(code, Some(4));
                assert!(
                    stdout_tail.contains("stopped hello world"),
                    "stdout {stdout_tail:?}"
                );
            }
            other => panic!("expected Exited, got {other:?}"),
        }
        assert!(scratch.0.join("ran.txt").is_file(), "the shim ran");
    }

    #[test]
    fn a_batch_shim_with_an_unsafe_word_is_refused_and_never_runs() {
        let scratch = Scratch::new();
        let shim = write_shim(&scratch.0);
        let result = run_argv(
            &words(&[shim.to_str().expect("utf-8 path"), "x & echo injected"]),
            20_000,
        );
        assert!(
            matches!(result, MachineCommandResult::Failed { .. }),
            "got {result:?}"
        );
        // The absence needs its positive control: the same shim DOES leave this marker
        // when its words are safe (the test above), so a missing file means it did not run.
        assert!(!scratch.0.join("ran.txt").exists(), "the shim must not run");
    }
}
