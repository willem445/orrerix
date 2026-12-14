//! File transfer for a remote machine (#3962): the arguments `sftp` gets, the names that may
//! become a local path or a quoted word, the batch each job sends, the progress it reports and
//! how it ends.
//!
//! Integration tests, not unit tests (CLAUDE.md constraint 4): they link the lib, which on
//! Windows needs the comctl32-v6 manifest `build.rs` embeds for integration-test targets. No
//! test starts `sftp` or `ssh` and none contacts a host. Two stand-ins take their place:
//!
//! - **A fake child.** This test binary, started again with `LOOMUX_FAKE_XFER` set, runs
//!   `fake_xfer_child_entry`. It echoes each stdin line the way `sftp` does in batch mode
//!   (`sftp> <line>`), fails or hangs on request, and answers the listing child's protocol.
//!   It runs on every platform.
//! - **The real listing script under a local `sh`**, on unix only.

use loomux_lib::remotexfer::{
    check_file_leaf, check_remote_name, enum_args, enum_command, enum_script, enumerate_with,
    failure_text, local_destination, one_paragraph, parse_enum_line, plan_download, plan_mkdir,
    plan_upload, progress_at, quote_sftp_arg, remote_join, run_batch, sftp_beside, sftp_host_args,
    skip_note, walk_local, BatchEnd, Plan, TreeEntry, XferEvent, XferKind, XferRegistry,
    XferRequest, CANCELLED, MAX_DEPTH, MAX_FILES, MAX_NAME_BYTES, NO_SFTP, SFTP_OPTIONS,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "orrerix-remotexfer-{tag}-{}-{}",
        std::process::id(),
        loomux_lib::remoteprobe::new_nonce()
    ));
    fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn dir_entry(rel: &str) -> TreeEntry {
    TreeEntry { rel: rel.to_string(), is_dir: true, size: 0 }
}

fn file_entry(rel: &str, size: u64) -> TreeEntry {
    TreeEntry { rel: rel.to_string(), is_dir: false, size }
}

fn texts(plan: &Plan) -> Vec<&str> {
    plan.commands.iter().map(|c| c.text.as_str()).collect()
}

// ---------------------------------------------------------------------------
// The fake child
// ---------------------------------------------------------------------------

/// The fake child's body. A normal run returns at once (the variable is unset). Modes:
/// `ok` echoes every line and ends; `slow` pauses after each line; `failN` fails the N-th
/// command with a message on stderr; `hang` echoes one line and never ends; `enum` answers the
/// listing protocol; `enum4` ends with code 4; `enumhang` never answers; `enummany` prints more
/// rows than a job may keep. `LOOMUX_FAKE_XFER_LOG` names a file that receives the stdin text.
#[test]
fn fake_xfer_child_entry() {
    let Ok(mode) = std::env::var("LOOMUX_FAKE_XFER") else {
        return;
    };
    use std::io::{BufRead, Write};
    let log = std::env::var("LOOMUX_FAKE_XFER_LOG").ok();
    let write_log = |text: &str| {
        if let Some(path) = &log {
            let _ = fs::write(path, text);
        }
    };
    let out = std::io::stdout();
    let mut out = out.lock();
    // The test harness prints `test … ` without a line break just before this runs.
    let _ = out.write_all(b"\n");
    let _ = out.flush();
    let stdin = std::io::stdin();
    let mut received = String::new();
    if mode.starts_with("enum") {
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            received.push_str(&line);
            received.push('\n');
        }
        write_log(&received);
        match mode.as_str() {
            "enum4" => std::process::exit(4),
            "enumhang" => std::thread::sleep(Duration::from_secs(60)),
            "enummany" => {
                for i in 0..(MAX_FILES + 10) {
                    let _ = writeln!(out, "F\t1\tf{i}");
                }
                let _ = out.flush();
            }
            _ => {
                let _ = out.write_all(b"D\t0\tdir\nF\t5\tdir/a.txt\nF\t7\tb.txt\nbad row\nF\tx\tno\n");
                let _ = out.flush();
            }
        }
        std::process::exit(0);
    }
    let fail_at: usize = mode
        .strip_prefix("fail")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let mut count = 0usize;
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        count += 1;
        received.push_str(&line);
        received.push('\n');
        let _ = writeln!(out, "sftp> {line}");
        let _ = out.flush();
        write_log(&received);
        if mode == "hang" {
            std::thread::sleep(Duration::from_secs(60));
        }
        if mode == "slow" {
            std::thread::sleep(Duration::from_millis(250));
        }
        if fail_at == count {
            eprintln!("remote open(\"/srv/in box/x\"): Permission denied");
            std::process::exit(1);
        }
    }
    write_log(&received);
    std::process::exit(0);
}

fn fake_child() -> (PathBuf, Vec<String>) {
    (
        std::env::current_exe().expect("the test binary has a path"),
        words(&["fake_xfer_child_entry", "--exact", "--nocapture", "--test-threads=1"]),
    )
}

fn fake_env(mode: &str, log: Option<&Path>) -> Vec<(String, String)> {
    let mut env = vec![("LOOMUX_FAKE_XFER".to_string(), mode.to_string())];
    if let Some(p) = log {
        env.push(("LOOMUX_FAKE_XFER_LOG".to_string(), p.display().to_string()));
    }
    env
}

/// A plan of three uploads in three folders: eleven commands.
fn sample_upload_plan() -> Plan {
    let entries = vec![
        dir_entry("photos"),
        file_entry("photos/a.jpg", 10),
        dir_entry("photos/raw"),
        file_entry("photos/raw/b.cr2", 20),
        file_entry("notes.txt", 5),
    ];
    plan_upload(Path::new("/home/me/src"), "/srv/in box", &entries).expect("a plan")
}

// ---------------------------------------------------------------------------
// The sftp program and its arguments
// ---------------------------------------------------------------------------

#[test]
fn sftp_sits_beside_the_ssh_that_was_resolved() {
    // Separators are native on both sides, like `ssh_add_beside`'s own test: a Windows-spelled
    // literal has no parent on a unix host.
    let dir = Path::new("OpenSSH");
    assert_eq!(sftp_beside(&dir.join("ssh.exe")), Some(dir.join("sftp.exe")));
    assert_eq!(sftp_beside(&dir.join("ssh")), Some(dir.join("sftp")));
}

#[test]
fn the_mapped_host_arguments_keep_the_fixed_options_first_and_the_destination_last() {
    let host = words(&[
        "-p", "2222", "-i", "C:/k/id", "-J", "ops@bastion", "-o", "ServerAliveInterval=30",
        "-o", "BatchMode=no", "user@host",
    ]);
    let args = sftp_host_args(&host).expect("a plain machine maps");
    let mut expected: Vec<String> = SFTP_OPTIONS.iter().map(|s| s.to_string()).collect();
    expected.extend(words(&[
        "-b", "-", "-P", "2222", "-i", "C:/k/id", "-J", "ops@bastion", "-o",
        "ServerAliveInterval=30", "-o", "BatchMode=no", "user@host",
    ]));
    assert_eq!(args, expected);
    // ssh keeps the FIRST value of an option, so ours must come before the machine's own.
    let ours = args.iter().position(|a| a == "BatchMode=yes").expect("ours");
    let theirs = args.iter().position(|a| a == "BatchMode=no").expect("theirs");
    assert!(ours < theirs);
    assert_eq!(&args[..2], ["-q", "-o"]);
}

#[test]
fn every_form_of_a_mapped_option_is_read() {
    let tail = |host: &[&str]| -> Vec<String> {
        let args = sftp_host_args(&words(host)).expect("accepted");
        args[SFTP_OPTIONS.len() + 2..].to_vec()
    };
    assert_eq!(tail(&["-l", "bob", "h"]), words(&["-o", "User=bob", "h"]));
    assert_eq!(tail(&["-lbob", "h"]), words(&["-o", "User=bob", "h"]));
    assert_eq!(tail(&["-p22", "h"]), words(&["-P", "22", "h"]));
    assert_eq!(tail(&["-oUser=x", "h"]), words(&["-o", "User=x", "h"]));
    assert_eq!(tail(&["-F", "cfg", "-4", "-C", "h"]), words(&["-F", "cfg", "-4", "-C", "h"]));
    assert_eq!(tail(&["-6", "u@h"]), words(&["-6", "u@h"]));
    assert_eq!(tail(&["h"]), words(&["h"]));
}

#[test]
fn an_option_the_mapping_does_not_know_is_refused_not_dropped() {
    // Each of these would change what the connection does if it were silently dropped.
    for bad in [
        vec!["-L", "8080:x:80", "h"],
        vec!["-A", "h"],
        vec!["-X", "h"],
        vec!["-v", "h"],
        vec!["-D", "1080", "h"],
        vec!["-t", "h"],
        vec!["-R", "1:x:2", "h"],
        vec!["-4C", "h"],
        vec!["-W", "x:1", "h"],
    ] {
        let err = sftp_host_args(&words(&bad)).expect_err(&format!("{bad:?} must be refused"));
        assert!(err.contains("cannot be used for file transfer"), "{err}");
    }
    // The letter is named, so the human knows which option of the machine to change.
    assert!(sftp_host_args(&words(&["-L", "1:x:2", "h"])).unwrap_err().contains("-L"));
}

#[test]
fn bad_values_and_bad_destinations_are_refused() {
    for bad in [
        vec!["-p", "abc", "h"],
        vec!["-p", "0", "h"],
        vec!["-p", "70000", "h"],
        vec!["-l", "a b", "h"],
        vec!["-l", "-x", "h"],
        vec!["-i"],
        vec!["u@h", "rm"],
        vec!["-p", "22"],
        vec!["h:/x"],
        vec!["h/x"],
        vec!["fe80::1"],
        vec!["h", "--"],
        vec!["h\nx"],
    ] {
        assert!(sftp_host_args(&words(&bad)).is_err(), "{bad:?} must be refused");
    }
    assert!(sftp_host_args(&[]).is_err());
    // Positive control for the destination rule: a plain one passes.
    assert!(sftp_host_args(&words(&["me@build-box.example"])).is_ok());
}

// ---------------------------------------------------------------------------
// Names and quoting
// ---------------------------------------------------------------------------

#[test]
fn a_name_that_windows_can_store_is_accepted() {
    for ok in [
        "file.txt", "My Docs", "a.b.c", "日本語.txt", ".hidden", "conx", "com10", "CONSOLE",
        "lpt", "name-with_chars()!@#$%^&", "[1].txt", "a'b", "x y.tar.gz",
    ] {
        assert!(check_remote_name(ok).is_ok(), "{ok:?} must pass");
    }
    assert!(check_remote_name(&"a".repeat(MAX_NAME_BYTES)).is_ok());
}

#[test]
fn a_name_that_could_leave_the_folder_or_name_a_device_is_refused() {
    for bad in [
        "", ".", "..", "a/b", "a\\b", "a:b", "C:", "a<b", "a\"b", "a|b", "a?b", "a*b", "a\nb",
        "a\rb", "a\tb", "a\u{0}b", "a\u{7f}b", "a\u{85}b", "trail.", "trail ", "CON", "con",
        "Nul.txt", "COM1", "lpt9", "COM\u{b9}", "aux.tar.gz", "CONIN$", "con .txt", "PRN",
    ] {
        assert!(check_remote_name(bad).is_err(), "{bad:?} must be refused");
    }
    assert!(check_remote_name(&"a".repeat(MAX_NAME_BYTES + 1)).is_err());
}

#[test]
fn a_path_in_a_batch_line_is_quoted_and_cannot_start_another_line_or_end_its_quote() {
    // Positive controls: spaces, shell words and quotes of the other kind are just text.
    assert_eq!(quote_sftp_arg("/srv/in box/a b").unwrap(), "\"/srv/in box/a b\"");
    assert_eq!(quote_sftp_arg("/srv/$(id);`x`'y'").unwrap(), "\"/srv/$(id);`x`'y'\"");
    assert_eq!(quote_sftp_arg("/srv/日本").unwrap(), "\"/srv/日本\"");
    for bad in [
        "", "a\nput x", "a\rb", "a\u{0}b", "a\tb", "a\"b", "a\\b", "a\u{1b}[31m", "a\u{7f}",
        "a\u{85}b",
    ] {
        assert!(quote_sftp_arg(bad).is_err(), "{bad:?} must be refused");
    }
    assert!(quote_sftp_arg(&"a".repeat(1025)).is_err());
    assert!(quote_sftp_arg(&"a".repeat(1024)).is_ok());
}

#[test]
fn a_file_name_that_sftp_would_read_as_a_pattern_is_refused() {
    for ok in ["a.txt", "a b.txt", "a'b", "a$b", "日本.md", "a(1).txt", "a#b"] {
        assert!(check_file_leaf(ok).is_ok(), "{ok:?} must pass");
    }
    for bad in ["a*", "a?", "a[1]", "a]", "a{b,c}", "~x", "a~", "a\"b", "a\\b", "a\nb", ""] {
        assert!(check_file_leaf(bad).is_err(), "{bad:?} must be refused");
    }
}

#[test]
fn remote_paths_join_with_one_slash() {
    assert_eq!(remote_join("/srv", "a/b"), "/srv/a/b");
    assert_eq!(remote_join("/srv/", "a"), "/srv/a");
    assert_eq!(remote_join("/", "a"), "/a");
    assert_eq!(remote_join("/srv", ""), "/srv");
}

// ---------------------------------------------------------------------------
// Where a remote name may land
// ---------------------------------------------------------------------------

#[test]
fn a_remote_path_lands_below_the_chosen_folder_and_nowhere_else() {
    let base = scratch("dest");
    let ok = local_destination(&base, "proj/src/main.rs").expect("a plain path");
    assert_eq!(ok, base.join("proj").join("src").join("main.rs"));
    assert!(ok.starts_with(&base));
    for bad in [
        "../x", "a/../../b", "/etc/passwd", "C:\\x", "a\\..\\b", "..", ".", "", "a//b", "a/./b",
        "nul", "COM1.txt", "aux.c", "a. ", "x\u{0}y", "\\\\server\\share", "a/b/..", "~/x/../..",
        "a/C:/b",
    ] {
        assert!(local_destination(&base, bad).is_err(), "{bad:?} must be refused");
    }
}

#[test]
fn a_hostile_listing_never_produces_a_local_path_outside_the_folder() {
    let base = scratch("hostile");
    let remote = "/srv/p";
    let rows = vec![
        dir_entry("proj"),
        file_entry("proj/ok.txt", 4),
        file_entry("proj/../../escape.txt", 4),
        file_entry("../outside.txt", 4),
        file_entry("/etc/passwd", 4),
        file_entry("proj/C:/win.ini", 4),
        file_entry("proj\\..\\..\\x.txt", 4),
        file_entry("proj/con.txt", 4),
        file_entry("proj/a:stream", 4),
        file_entry("proj/trailing.", 4),
        file_entry("proj/nul", 4),
    ];
    let plan = plan_download(&base, remote, &rows).expect("a plan");
    // Positive control: the good entries are there, so "nothing escaped" is not "nothing ran".
    assert_eq!(plan.files.len(), 1, "{:?}", plan.files);
    assert_eq!(plan.files[0].rel, "proj/ok.txt");
    assert_eq!(plan.skipped.len(), rows.len() - 2, "{:?}", plan.skipped);
    for f in &plan.files {
        assert!(f.local.starts_with(&base), "{:?}", f.local);
    }
    for d in &plan.make_dirs {
        assert!(d.starts_with(&base), "{d:?}");
    }
    // No hostile text reached a command either.
    for c in &plan.commands {
        assert!(!c.text.contains(".."), "{}", c.text);
    }
}

// ---------------------------------------------------------------------------
// The batch of each job
// ---------------------------------------------------------------------------

#[test]
fn an_upload_makes_each_folder_then_moves_each_file_from_its_own_folder() {
    let plan = sample_upload_plan();
    assert_eq!(
        texts(&plan),
        vec![
            "-mkdir \"/srv/in box/photos\"",
            "lcd \"/home/me/src/photos\"",
            "cd \"/srv/in box/photos\"",
            "put \"a.jpg\"",
            "-mkdir \"/srv/in box/photos/raw\"",
            "lcd \"/home/me/src/photos/raw\"",
            "cd \"/srv/in box/photos/raw\"",
            "put \"b.cr2\"",
            "lcd \"/home/me/src\"",
            "cd \"/srv/in box\"",
            "put \"notes.txt\"",
        ]
    );
    assert_eq!(plan.total_bytes, 35);
    assert_eq!(plan.files.len(), 3);
    let moves: Vec<Option<usize>> = plan.commands.iter().map(|c| c.file).collect();
    assert_eq!(
        moves,
        vec![None, None, None, Some(0), None, None, None, Some(1), None, None, Some(2)]
    );
    assert_eq!(plan.files[1].local, Path::new("/home/me/src").join("photos").join("raw").join("b.cr2"));
    // A batch text is one command per line: the line count is the command count.
    let text = plan.batch_text();
    assert_eq!(text.lines().count(), plan.commands.len());
    assert!(text.ends_with('\n') && !text.contains("\n\n"));
    // No recursive command is ever built.
    assert!(!text.contains(" -r") && !text.contains("put -") && !text.contains("get -"));
}

#[test]
fn an_upload_leaves_out_what_cannot_be_named_in_a_command_and_says_so() {
    let entries = vec![
        dir_entry("d"),
        file_entry("d/ok.txt", 1),
        file_entry("d/star*.txt", 1),
        file_entry("d/[1].txt", 1),
        dir_entry("we\"ird"),
        file_entry("we\"ird/in.txt", 1),
    ];
    let plan = plan_upload(Path::new("/home/me"), "/srv", &entries).expect("a plan");
    assert_eq!(plan.files.len(), 1);
    assert_eq!(plan.skipped, vec!["d/star*.txt", "d/[1].txt", "we\"ird", "we\"ird/in.txt"]);
    let note = skip_note(&plan.skipped, 2).expect("a note");
    assert!(note.contains("Left out 6"), "{note}");
    assert!(!note.contains('\n') && !note.contains("          "));
    // A folder or a file name never starts a second line.
    for line in plan.batch_text().lines() {
        let verb = line.split(' ').next().unwrap_or("");
        assert!(["-mkdir", "lcd", "cd", "put"].contains(&verb), "{line}");
    }
    assert!(skip_note(&[], 0).is_none());
}

#[test]
fn a_download_makes_its_folders_here_and_names_what_it_left_out() {
    let base = PathBuf::from("/home/me/dl");
    let rows = vec![
        dir_entry("proj"),
        file_entry("proj/main.rs", 100),
        file_entry("proj/con.txt", 5),
        file_entry("proj/a:b", 3),
        dir_entry("proj/src"),
        file_entry("proj/src/lib.rs", 50),
        file_entry("proj/SRC/lib.rs", 50),
        file_entry("proj/[1].txt", 1),
    ];
    let plan = plan_download(&base, "/srv/p", &rows).expect("a plan");
    assert_eq!(
        texts(&plan),
        vec![
            "lcd \"/home/me/dl/proj\"",
            "cd \"/srv/p/proj\"",
            "get \"main.rs\"",
            "lcd \"/home/me/dl/proj/src\"",
            "cd \"/srv/p/proj/src\"",
            "get \"lib.rs\"",
        ]
    );
    assert_eq!(plan.make_dirs, vec![base.join("proj"), base.join("proj").join("src")]);
    assert_eq!(plan.total_bytes, 150);
    // "proj/SRC/lib.rs" would be the same file as "proj/src/lib.rs" on Windows: it is the second
    // one that is left out, with the names Windows cannot store and the pattern name.
    assert_eq!(plan.skipped, vec!["proj/con.txt", "proj/a:b", "proj/SRC/lib.rs", "proj/[1].txt"]);
}

#[test]
fn a_new_folder_is_one_plain_mkdir_that_fails_when_the_name_is_taken() {
    let plan = plan_mkdir("/srv/in box", "new folder").expect("a plan");
    // No leading `-`: an existing folder is an error here, unlike the folders of an upload.
    assert_eq!(texts(&plan), vec!["mkdir \"/srv/in box/new folder\""]);
    for bad in ["", ".", "..", "a/b", "a\\b", "a\nb"] {
        assert!(plan_mkdir("/srv", bad).is_err(), "{bad:?} must be refused");
    }
    assert!(plan_mkdir("relative", "x").is_err());
    assert!(plan_mkdir("/srv/\"x", "x").is_err());
}

#[test]
fn a_remote_folder_must_be_absolute_and_quotable() {
    let entries = vec![file_entry("a.txt", 1)];
    assert!(plan_upload(Path::new("/h"), "/srv", &entries).is_ok());
    for bad in ["srv", "", "~/x", "/srv/a\"b", "/srv/a\nb"] {
        assert!(plan_upload(Path::new("/h"), bad, &entries).is_err(), "{bad:?}");
        assert!(plan_download(Path::new("/h"), bad, &entries).is_err(), "{bad:?}");
    }
}

// ---------------------------------------------------------------------------
// The listing of a download
// ---------------------------------------------------------------------------

#[test]
fn the_listing_command_is_one_constant_line_with_no_single_quote() {
    let script = enum_script();
    assert!(!script.contains('\''), "a single quote ends the word");
    assert!(!script.contains('\n') && !script.contains('\r') && !script.contains('\0'));
    assert_eq!(enum_command(), format!("exec sh -c '{script}'"));
    assert_eq!(enum_command(), enum_command(), "nothing per call is in it");
    // What it carries: the folder and the names come from stdin, never from the command.
    assert!(script.contains("read -r base"));
    assert!(script.contains("read -r n"));
    assert!(script.contains("-type l"), "a link is never listed");
}

#[test]
fn the_listing_arguments_have_the_fixed_options_first_and_the_command_last() {
    let host = words(&["-o", "BatchMode=no", "-p", "2222", "user@host"]);
    let full = enum_args(&host).expect("plain host arguments are accepted");
    let probe = loomux_lib::remoteprobe::PROBE_OPTIONS;
    let head: Vec<&str> = full[..probe.len()].iter().map(String::as_str).collect();
    assert_eq!(head, probe.to_vec());
    assert_eq!(&full[probe.len()..probe.len() + host.len()], host.as_slice());
    assert_eq!(full[full.len() - 2], "--");
    assert_eq!(full[full.len() - 1], enum_command());
    // A word after the destination would run as a command before ours.
    for bad in [vec!["u@h", "rm"], vec![], vec!["h", "--"], vec!["h\nx"]] {
        assert!(enum_args(&words(&bad)).is_err(), "{bad:?}");
    }
}

#[test]
fn a_listing_row_has_a_kind_a_size_and_a_path() {
    assert_eq!(parse_enum_line("D\t0\tproj"), Some(dir_entry("proj")));
    assert_eq!(parse_enum_line("F\t12\tproj/a b.txt"), Some(file_entry("proj/a b.txt", 12)));
    // A tab in a name stays in the path, where the name check then refuses it.
    assert_eq!(parse_enum_line("F\t1\ta\tb"), Some(file_entry("a\tb", 1)));
    for bad in ["", "x", "D\t0", "D\t0\t", "F\tx\ta", "F\t\ta", "F\t-1\ta", "L\t1\ta", "d\t0\ta", "F 1 a"] {
        assert_eq!(parse_enum_line(bad), None, "{bad:?}");
    }
}

#[test]
fn the_listing_child_gets_the_folder_and_the_names_on_stdin_and_is_read_to_its_end() {
    let (program, args) = fake_child();
    let log = scratch("enumlog").join("stdin.txt");
    let rows = enumerate_with(
        &program,
        &args,
        &fake_env("enum", Some(log.as_path())),
        "/srv/x\ndir\nb.txt\n".to_string(),
        &AtomicBool::new(false),
        Duration::from_secs(30),
    )
    .expect("rows");
    assert_eq!(rows, vec![dir_entry("dir"), file_entry("dir/a.txt", 5), file_entry("b.txt", 7)]);
    assert_eq!(fs::read_to_string(&log).unwrap(), "/srv/x\ndir\nb.txt\n");
}

#[test]
fn a_listing_that_fails_says_why_in_one_paragraph() {
    let (program, args) = fake_child();
    let err = enumerate_with(
        &program,
        &args,
        &fake_env("enum4", None),
        "/srv/x\na\n".to_string(),
        &AtomicBool::new(false),
        Duration::from_secs(30),
    )
    .unwrap_err();
    assert!(err.contains("not available"), "{err}");
    let err = enumerate_with(
        Path::new("this-program-does-not-exist-3962"),
        &[],
        &[],
        String::new(),
        &AtomicBool::new(false),
        Duration::from_secs(5),
    )
    .unwrap_err();
    assert!(err.contains("could not start"), "{err}");
}

#[test]
fn a_listing_is_bounded_by_count_by_time_and_by_cancel() {
    let (program, args) = fake_child();
    let err = enumerate_with(
        &program,
        &args,
        &fake_env("enummany", None),
        "/srv/x\na\n".to_string(),
        &AtomicBool::new(false),
        Duration::from_secs(60),
    )
    .unwrap_err();
    assert!(err.contains(&MAX_FILES.to_string()), "{err}");
    let started = Instant::now();
    let err = enumerate_with(
        &program,
        &args,
        &fake_env("enumhang", None),
        "/srv/x\na\n".to_string(),
        &AtomicBool::new(false),
        Duration::from_millis(600),
    )
    .unwrap_err();
    assert!(err.contains("in time"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(30));
    // Cancel ends it at once and says so with the cancel marker.
    let flag = Arc::new(AtomicBool::new(false));
    let setter = Arc::clone(&flag);
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        setter.store(true, Ordering::SeqCst);
    });
    let err = enumerate_with(
        &program,
        &args,
        &fake_env("enumhang", None),
        "/srv/x\na\n".to_string(),
        &flag,
        Duration::from_secs(60),
    )
    .unwrap_err();
    handle.join().unwrap();
    assert_eq!(err, CANCELLED);
}

// ---------------------------------------------------------------------------
// Progress and errors
// ---------------------------------------------------------------------------

#[test]
fn the_echo_count_says_which_files_are_finished_and_which_one_moves() {
    let plan = sample_upload_plan();
    let at = |n: usize| progress_at(&plan, n);
    // Nothing echoed yet: nothing started.
    assert_eq!((at(0).files_done, at(0).bytes_done, at(0).current), (0, 0, None));
    // `put a.jpg` is the fourth command. While it runs, it is current and nothing is finished.
    assert_eq!((at(4).files_done, at(4).bytes_done, at(4).current), (0, 0, Some(0)));
    // The next command started, so the first file is finished.
    assert_eq!((at(5).files_done, at(5).bytes_done, at(5).current), (1, 10, None));
    assert_eq!((at(8).files_done, at(8).bytes_done, at(8).current), (1, 10, Some(1)));
    assert_eq!((at(11).files_done, at(11).bytes_done, at(11).current), (2, 30, Some(2)));
    // A count past the end is the end, never a panic.
    assert_eq!(at(500), at(11));
}

#[test]
fn a_failure_names_the_command_that_was_running_and_what_sftp_said() {
    let plan = sample_upload_plan();
    let said = "Couldn't create directory: Failure\nremote open(\"/srv/in box/photos/a.jpg\"): Permission denied\n";
    let text = failure_text(&plan, 4, said, Some(1));
    assert!(text.starts_with("photos/a.jpg: "), "{text}");
    assert!(text.contains("Permission denied"), "{text}");
    assert!(!text.contains('\n') && !text.contains("          "));
    // Before any command ran, there is no file to name.
    let early = failure_text(&plan, 0, "Permission denied (publickey).\n", Some(255));
    assert_eq!(early, "Permission denied (publickey).");
    // sftp said nothing: the code is the reason.
    assert_eq!(failure_text(&plan, 0, "", Some(255)), "sftp ended with code 255");
    assert_eq!(failure_text(&plan, 0, "   \n", None), "sftp ended without a code");
}

#[test]
fn foreign_text_becomes_one_bounded_paragraph() {
    let wild = format!("a\n\n   b\t\tc\u{1b}[31m{}d", " ".repeat(40));
    let one = one_paragraph(&wild, 400);
    assert!(!one.contains('\n') && !one.contains('\t') && !one.contains('\u{1b}'));
    assert!(!one.contains("          "), "{one:?}");
    assert!(one.starts_with("a b c"), "{one:?}");
    let long = one_paragraph(&"word ".repeat(500), 50);
    assert_eq!(long.chars().count(), 50);
    assert!(long.ends_with('…'));
    assert_eq!(one_paragraph("short", 50), "short");
    // The fixed message about a missing client has the same shape.
    assert!(!NO_SFTP.contains('\n') && !NO_SFTP.contains("          "));
}

// ---------------------------------------------------------------------------
// Walking the local selection
// ---------------------------------------------------------------------------

#[test]
fn a_selection_is_walked_folders_first_in_name_order() {
    let base = scratch("walk");
    fs::create_dir_all(base.join("d/sub")).unwrap();
    fs::write(base.join("d/a.txt"), "12345").unwrap();
    fs::write(base.join("d/sub/b.txt"), "xy").unwrap();
    fs::write(base.join("f.txt"), "").unwrap();
    let walk = walk_local(&base, &words(&["d", "f.txt"]), &AtomicBool::new(false)).expect("a walk");
    assert_eq!(
        walk.entries,
        vec![
            dir_entry("d"),
            file_entry("d/a.txt", 5),
            dir_entry("d/sub"),
            file_entry("d/sub/b.txt", 2),
            file_entry("f.txt", 0),
        ]
    );
    assert_eq!(walk.skipped, 0);
    // A name that is a path, a dot or empty is not a name in the folder.
    for bad in ["", ".", "..", "d/sub", "d\\sub", "a\nb"] {
        assert!(walk_local(&base, &words(&[bad]), &AtomicBool::new(false)).is_err(), "{bad:?}");
    }
    // A name that is not there is an error with the name, never a silent skip.
    assert!(walk_local(&base, &words(&["gone"]), &AtomicBool::new(false)).is_err());
}

#[cfg(unix)]
#[test]
fn a_link_is_not_followed_and_not_copied() {
    let base = scratch("links");
    fs::create_dir_all(base.join("d")).unwrap();
    fs::write(base.join("d/a.txt"), "1").unwrap();
    std::os::unix::fs::symlink("a.txt", base.join("d/link")).unwrap();
    std::os::unix::fs::symlink("d", base.join("dirlink")).unwrap();
    let walk = walk_local(&base, &words(&["d", "dirlink"]), &AtomicBool::new(false)).unwrap();
    let names: Vec<&str> = walk.entries.iter().map(|e| e.rel.as_str()).collect();
    assert_eq!(names, vec!["d", "d/a.txt"], "positive control: the real entries are walked");
    assert_eq!(walk.skipped, 2);
}

#[test]
fn the_walk_is_bounded_by_depth_by_count_and_by_cancel() {
    let base = scratch("bounds");
    let mut deep = base.join("deep");
    for i in 0..(MAX_DEPTH + 2) {
        deep = deep.join(format!("l{i}"));
    }
    fs::create_dir_all(&deep).unwrap();
    let err = walk_local(&base, &words(&["deep"]), &AtomicBool::new(false)).unwrap_err();
    assert!(err.contains("deeper"), "{err}");
    // Exactly the cap passes; one more is refused with the number.
    let wide = base.join("wide");
    fs::create_dir_all(&wide).unwrap();
    for i in 0..(MAX_FILES - 1) {
        fs::write(wide.join(format!("f{i}")), "").unwrap();
    }
    let ok = walk_local(&base, &words(&["wide"]), &AtomicBool::new(false)).expect("at the cap");
    assert_eq!(ok.entries.len(), MAX_FILES);
    fs::write(wide.join("one-more"), "").unwrap();
    let err = walk_local(&base, &words(&["wide"]), &AtomicBool::new(false)).unwrap_err();
    assert!(err.contains(&MAX_FILES.to_string()), "{err}");
    let err = walk_local(&base, &words(&["wide"]), &AtomicBool::new(true)).unwrap_err();
    assert_eq!(err, CANCELLED);
}

// ---------------------------------------------------------------------------
// Running a batch
// ---------------------------------------------------------------------------

#[test]
fn a_batch_reaches_the_child_whole_and_progress_only_moves_forward() {
    let (program, args) = fake_child();
    let plan = sample_upload_plan();
    let log = scratch("batchlog").join("stdin.txt");
    let mut events: Vec<XferEvent> = Vec::new();
    let end = run_batch(
        7,
        &program,
        &args,
        &fake_env("slow", Some(log.as_path())),
        &plan,
        false,
        &AtomicBool::new(false),
        &mut |e: XferEvent| events.push(e),
    );
    assert_eq!(end, BatchEnd::Done);
    // The child read exactly the commands, one per line.
    assert_eq!(fs::read_to_string(&log).unwrap(), plan.batch_text());
    // Positive control: progress was reported while it ran, not only at the end.
    assert!(events.len() >= 2, "{events:?}");
    let mut files = 0;
    for e in &events {
        assert_eq!(e.id, 7);
        assert!(!e.done && e.error.is_none() && !e.cancelled, "{e:?}");
        assert_eq!((e.bytes_total, e.files_total), (35, 3));
        assert!(e.files_done >= files, "files went back: {events:?}");
        assert!(e.bytes_done <= e.bytes_total);
        files = e.files_done;
    }
    assert!(events.iter().any(|e| e.files_done >= 1), "{events:?}");
}

#[test]
fn a_failed_command_stops_the_batch_and_the_job_names_its_file() {
    let (program, args) = fake_child();
    let plan = sample_upload_plan();
    // The fourth command is `put a.jpg`.
    let end = run_batch(
        1,
        &program,
        &args,
        &fake_env("fail4", None),
        &plan,
        false,
        &AtomicBool::new(false),
        &mut |_e: XferEvent| {},
    );
    let BatchEnd::Failed(message) = end else {
        panic!("expected a failure, got {end:?}");
    };
    assert!(message.starts_with("photos/a.jpg: "), "{message}");
    assert!(message.contains("Permission denied"), "{message}");
    assert!(!message.contains('\n') && !message.contains("          "), "{message:?}");
}

#[test]
fn cancel_ends_the_child_and_returns_at_once() {
    let (program, args) = fake_child();
    let plan = sample_upload_plan();
    let flag = Arc::new(AtomicBool::new(false));
    let setter = Arc::clone(&flag);
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        setter.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let end = run_batch(
        2,
        &program,
        &args,
        &fake_env("hang", None),
        &plan,
        false,
        &flag,
        &mut |_e: XferEvent| {},
    );
    handle.join().unwrap();
    assert_eq!(end, BatchEnd::Cancelled);
    // The child would have slept a minute: the return came from the kill.
    assert!(started.elapsed() < Duration::from_secs(30), "{:?}", started.elapsed());
}

#[test]
fn a_program_that_cannot_start_is_a_failure_not_a_panic() {
    let plan = sample_upload_plan();
    let end = run_batch(
        3,
        Path::new("this-program-does-not-exist-3962"),
        &[],
        &[],
        &plan,
        false,
        &AtomicBool::new(false),
        &mut |_e: XferEvent| {},
    );
    let BatchEnd::Failed(message) = end else {
        panic!("expected a failure, got {end:?}");
    };
    assert!(message.contains("could not start"), "{message}");
}

#[test]
fn a_download_reads_the_size_of_the_file_being_written() {
    let base = scratch("poll");
    let (program, args) = fake_child();
    let entries = vec![file_entry("big.bin", 1000)];
    let plan = plan_download(&base, "/srv", &entries).expect("a plan");
    // `get "big.bin"` is the third command (lcd, cd, get). Write half of it before the run: the
    // child echoes the three commands slowly, so the poll sees the file at 400 bytes.
    fs::write(base.join("big.bin"), vec![0u8; 400]).unwrap();
    let mut events: Vec<XferEvent> = Vec::new();
    let end = run_batch(
        4,
        &program,
        &args,
        &fake_env("slow", None),
        &plan,
        true,
        &AtomicBool::new(false),
        &mut |e: XferEvent| events.push(e),
    );
    assert_eq!(end, BatchEnd::Done);
    let polled: Vec<u64> = events.iter().filter(|e| e.file == "big.bin").map(|e| e.bytes_done).collect();
    assert!(!polled.is_empty(), "no event while the get ran: {events:?}");
    assert!(polled.iter().all(|b| *b == 400), "{polled:?}");
    // An upload does not poll: the same file size is not read as progress.
    let up = plan_upload(&base, "/srv", &entries).expect("a plan");
    let mut up_events: Vec<XferEvent> = Vec::new();
    let _ = run_batch(
        5,
        &program,
        &args,
        &fake_env("slow", None),
        &up,
        false,
        &AtomicBool::new(false),
        &mut |e: XferEvent| up_events.push(e),
    );
    assert!(up_events.iter().all(|e| e.bytes_done == 0), "{up_events:?}");
}

// ---------------------------------------------------------------------------
// The registry and the wire
// ---------------------------------------------------------------------------

#[test]
fn the_registry_hands_out_one_flag_per_id_and_cancel_reaches_it() {
    let reg = XferRegistry::default();
    assert!(reg.is_empty());
    let a = reg.begin(1).expect("first");
    let b = reg.begin(2).expect("second");
    assert!(reg.begin(1).is_err(), "an id in use is refused");
    assert_eq!(reg.len(), 2);
    reg.cancel(1);
    assert!(a.load(Ordering::SeqCst));
    assert!(!b.load(Ordering::SeqCst), "cancel touches one job only");
    reg.cancel(99); // no such job: no effect, no panic
    reg.cancel_all();
    assert!(b.load(Ordering::SeqCst));
    reg.end(1);
    assert_eq!(reg.len(), 1);
    assert!(reg.begin(1).is_ok(), "an ended id can be used again");
}

#[test]
fn the_wire_shapes_the_frontend_reads_and_sends() {
    let event = XferEvent {
        id: 9,
        file: "a.txt".to_string(),
        bytes_done: 5,
        bytes_total: 10,
        files_done: 1,
        files_total: 2,
        done: false,
        error: None,
        cancelled: false,
        note: None,
    };
    let json: serde_json::Value = serde_json::to_value(&event).unwrap();
    for key in ["id", "file", "bytesDone", "bytesTotal", "filesDone", "filesTotal", "done", "cancelled"] {
        assert!(json.get(key).is_some(), "{key} missing in {json}");
    }
    assert!(json.get("error").is_none() && json.get("note").is_none(), "{json}");
    let failed = XferEvent { error: Some("x".into()), note: Some("n".into()), ..event };
    let json: serde_json::Value = serde_json::to_value(&failed).unwrap();
    assert_eq!((json["error"].as_str(), json["note"].as_str()), (Some("x"), Some("n")));

    let request: XferRequest = serde_json::from_str(
        r#"{"kind":"upload","hostArgs":["-p","22","u@h"],"localDir":"C:/x","remoteDir":"/srv","names":["a","b"]}"#,
    )
    .expect("the request the frontend sends");
    assert_eq!(request.kind, XferKind::Upload);
    assert_eq!(request.host_args, words(&["-p", "22", "u@h"]));
    assert_eq!((request.local_dir.as_str(), request.remote_dir.as_str()), ("C:/x", "/srv"));
    assert_eq!(request.names, words(&["a", "b"]));
    for (text, kind) in [("download", XferKind::Download), ("mkdir", XferKind::Mkdir)] {
        let r: XferRequest = serde_json::from_str(&format!(
            r#"{{"kind":"{text}","hostArgs":["h"],"localDir":"","remoteDir":"/","names":["a"]}}"#
        ))
        .unwrap();
        assert_eq!(r.kind, kind);
    }
    assert!(serde_json::from_str::<XferRequest>(
        r#"{"kind":"delete","hostArgs":["h"],"localDir":"","remoteDir":"/","names":["a"]}"#
    )
    .is_err());
}

// ---------------------------------------------------------------------------
// The real listing script, under a local sh
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod real_listing {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn run(input: &str) -> (i32, Vec<String>) {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(enum_script())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("sh starts");
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let mut lines: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect();
        lines.sort();
        (out.status.code().unwrap_or(-1), lines)
    }

    #[test]
    fn the_script_lists_folders_and_files_below_the_chosen_ones_and_never_a_link() {
        let base = scratch("enum");
        let proj = base.join("proj");
        fs::create_dir_all(proj.join("sub")).unwrap();
        fs::write(proj.join("a.txt"), "12345").unwrap();
        fs::write(proj.join("sub/b.txt"), "xy").unwrap();
        fs::write(base.join("top.txt"), "abc").unwrap();
        std::os::unix::fs::symlink("a.txt", proj.join("link")).unwrap();
        std::os::unix::fs::symlink("sub", proj.join("sublink")).unwrap();
        std::os::unix::fs::symlink("proj", base.join("toplink")).unwrap();
        let input = format!(
            "{}\nproj\ntop.txt\ntoplink\nmissing\n..\n.\na/b\n\n",
            base.display()
        );
        let (code, rows) = run(&input);
        assert_eq!(code, 0);
        let mut expected = vec![
            "D\t0\tproj".to_string(),
            "D\t0\tproj/sub".to_string(),
            "F\t2\tproj/sub/b.txt".to_string(),
            "F\t3\ttop.txt".to_string(),
            "F\t5\tproj/a.txt".to_string(),
        ];
        expected.sort();
        assert_eq!(rows, expected);
    }

    #[test]
    fn the_script_refuses_a_relative_or_missing_folder_with_its_own_codes() {
        assert_eq!(run("relative\nx\n").0, 3);
        assert_eq!(run("/nonexistent-3962\nx\n").0, 4);
        assert_eq!(run("").0, 3);
    }

    #[test]
    fn a_name_is_data_never_code() {
        let base = scratch("enumcode");
        let marker = base.join("pwned");
        fs::create_dir_all(base.join("$(touch pwned)")).unwrap();
        fs::write(base.join("$(touch pwned)/f"), "1").unwrap();
        fs::write(base.join("`touch pwned`"), "1").unwrap();
        let input = format!(
            "{}\n$(touch pwned)\n`touch pwned`\nx; touch pwned\n",
            base.display()
        );
        let (code, rows) = run(&input);
        assert_eq!(code, 0);
        assert!(!marker.exists(), "a name ran as code");
        // Positive control: the names were listed, as text.
        assert!(rows.iter().any(|r| r == "F\t1\t$(touch pwned)/f"), "{rows:?}");
        assert!(rows.iter().any(|r| r == "F\t1\t`touch pwned`"), "{rows:?}");
    }
}
