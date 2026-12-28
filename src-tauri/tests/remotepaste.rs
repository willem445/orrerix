//! Image paste into a remote agent pane (#3979): the far script, the `ssh` arguments, the
//! remote names, the image and reply checks, the limits, the runner and the registry.
//!
//! Integration tests, not unit tests (CLAUDE.md constraint 4): they link the lib, which on
//! Windows needs the comctl32-v6 manifest `build.rs` embeds for integration-test targets. No
//! test starts `ssh` or an agent CLI, and none contacts a host. Two stand-ins take their place:
//!
//! - **A fake far side.** This test binary, started again with `LOOMUX_FAKE_PASTE` set, runs
//!   `fake_paste_child_entry`. It reads the header and the body the way the script does, and
//!   writes the body to a file the test names. It runs on every platform, so it is also the
//!   proof that the stdin pipe carries bytes unchanged on Windows.
//! - **The real script under a local `sh`**, on unix only, with `HOME` and `XDG_CACHE_HOME`
//!   pointed at a scratch folder.

use loomux_lib::remotepaste::{
    check_image_signature, check_reply_path, deadline_for, frame_header, outcome, paste_args,
    paste_command, paste_script, pick_reply, plan, remote_name_for_file, remote_name_for_image,
    run_paste_with, sanitize_leaf, upload_with, Body, PasteRegistry, PasteRequest, PasteSource,
    Upload, BAD_REPLY, BASE_DEADLINE, CANCELLED, MAX_DEADLINE, MAX_DROP_FILES, MAX_FILE_BYTES,
    MAX_IMAGE_B64_LEN, MAX_IMAGE_BYTES, MAX_LEAF_BYTES, MAX_REPLY_PATH_BYTES, NOT_WHOLE,
    NO_FOLDER, REFUSED, TIMED_OUT,
};
use loomux_lib::remoteprobe::PROBE_OPTIONS;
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
        "orrerix-remotepaste-{tag}-{}-{}",
        std::process::id(),
        loomux_lib::remoteprobe::new_nonce()
    ));
    fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

/// The shape CLAUDE.md asks of every user-facing message: no line break and no run of ten
/// spaces (the leak a wrapped Rust literal produces).
fn is_one_paragraph(text: &str) -> bool {
    !text.contains('\n') && !text.contains("          ")
}

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F'];
const GIF: &[u8] = b"GIF89a\x01\x00\x01\x00";
const WEBP: &[u8] = b"RIFF\x24\x00\x00\x00WEBPVP8 ";

fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn image_request(bytes: &[u8], ext: &str) -> PasteRequest {
    PasteRequest {
        host_args: words(&["-p", "22", "me@box"]),
        source: PasteSource::Image { data_b64: b64(bytes), ext: ext.to_string() },
    }
}

fn files_request(paths: Vec<String>) -> PasteRequest {
    PasteRequest { host_args: words(&["me@box"]), source: PasteSource::Files { paths } }
}

fn bytes_upload(name: &str, bytes: Vec<u8>) -> Upload {
    Upload { name: name.to_string(), size: bytes.len() as u64, body: Body::Bytes(Arc::from(bytes)) }
}

// ---------------------------------------------------------------------------
// The fake far side
// ---------------------------------------------------------------------------

/// The fake child's body. A normal run returns at once (the variable is unset). Modes: `ok`
/// reads the two header lines and the body, checks the count, writes the body to the file named
/// by `LOOMUX_FAKE_PASTE_OUT` and prints the reply line; `noise` prints banner lines and a stale
/// reply first, then does what `ok` does; `short` reads everything and exits 6; `hang` never
/// answers.
#[test]
fn fake_paste_child_entry() {
    let Ok(mode) = std::env::var("LOOMUX_FAKE_PASTE") else {
        return;
    };
    use std::io::{BufRead, Read, Write};
    let out_path = std::env::var("LOOMUX_FAKE_PASTE_OUT").ok();
    let out = std::io::stdout();
    let mut out = out.lock();
    // The test harness prints `test ... ` without a line break just before this runs.
    let _ = out.write_all(b"\n");
    let _ = out.flush();
    if mode == "hang" {
        std::thread::sleep(Duration::from_secs(60));
        std::process::exit(0);
    }
    let stdin = std::io::stdin();
    let mut input = std::io::BufReader::new(stdin.lock());
    let mut name = Vec::new();
    let mut size = Vec::new();
    let _ = input.read_until(b'\n', &mut name);
    let _ = input.read_until(b'\n', &mut size);
    let mut body = Vec::new();
    let _ = input.read_to_end(&mut body);
    if mode == "short" {
        std::process::exit(6);
    }
    let name = String::from_utf8_lossy(&name).trim_end_matches('\n').to_string();
    let size: usize = String::from_utf8_lossy(&size).trim_end().parse().unwrap_or(usize::MAX);
    if body.len() != size {
        std::process::exit(6);
    }
    if let Some(p) = out_path {
        if fs::write(&p, &body).is_err() {
            std::process::exit(5);
        }
    }
    if mode == "noise" {
        let _ = out.write_all(b"Welcome to the box.\nLast login: yesterday\nP\t/stale/earlier\n");
    }
    let _ = writeln!(out, "P\t/home/me/.cache/orrerix/paste/{name}");
    let _ = out.flush();
    std::process::exit(0);
}

fn fake_child() -> (PathBuf, Vec<String>) {
    (
        std::env::current_exe().expect("the test binary has a path"),
        words(&["fake_paste_child_entry", "--exact", "--nocapture", "--test-threads=1"]),
    )
}

fn fake_env(mode: &str, out: Option<&Path>) -> Vec<(String, String)> {
    let mut env = vec![("LOOMUX_FAKE_PASTE".to_string(), mode.to_string())];
    if let Some(p) = out {
        env.push(("LOOMUX_FAKE_PASTE_OUT".to_string(), p.display().to_string()));
    }
    env
}

// ---------------------------------------------------------------------------
// The script and the arguments
// ---------------------------------------------------------------------------

#[test]
fn the_script_is_one_constant_line_with_no_single_quote() {
    let script = paste_script();
    assert!(!script.contains('\''), "a single quote would end the quoted far command");
    assert!(!script.contains('\n') && !script.contains('\r'), "a line break would split it");
    assert_eq!(paste_command(), format!("exec sh -c '{script}'"));
    // Positive controls: the clauses the rest of this file relies on are in it.
    assert!(script.contains("umask 077;"));
    assert!(script.contains(r#"case $name in ""|.*|*[!A-Za-z0-9._-]*) exit 3;; esac;"#));
    assert!(script.contains("-mtime +6"));
}

#[test]
fn the_arguments_have_the_fixed_options_then_the_host_then_the_command() {
    let host = words(&["-p", "2222", "-i", "C:\\keys\\id", "me@box"]);
    let args = paste_args(&host).expect("good host arguments");
    let n = PROBE_OPTIONS.len();
    assert_eq!(&args[..n], &PROBE_OPTIONS.map(String::from)[..]);
    assert_eq!(&args[n..n + host.len()], &host[..]);
    assert_eq!(args[n + host.len()], "--");
    assert_eq!(args.last().unwrap(), &paste_command());
    assert_eq!(args.len(), n + host.len() + 2);
}

#[test]
fn a_word_after_the_destination_and_other_bad_host_words_are_refused() {
    for bad in [
        words(&["me@box", "rm -rf ~"]),
        words(&[]),
        words(&["me@box", "--"]),
        words(&["-p", "22"]),
        words(&["me@box\nx"]),
    ] {
        let err = paste_args(&bad).expect_err(&format!("{bad:?} must be refused"));
        assert!(is_one_paragraph(&err), "{err}");
    }
}

// ---------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------

fn is_image_name(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else { return false };
    let Some((secs, hex)) = stem.split_once('-') else { return false };
    ["png", "jpg", "gif", "webp"].contains(&ext)
        && (9..=11).contains(&secs.len())
        && secs.bytes().all(|b| b.is_ascii_digit())
        && hex.len() == 16
        && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[test]
fn an_image_name_is_seconds_then_random_hex_then_its_type_and_never_repeats() {
    for ext in ["png", "jpg", "gif", "webp"] {
        let a = remote_name_for_image(ext).unwrap();
        let b = remote_name_for_image(ext).unwrap();
        assert!(is_image_name(&a), "{a}");
        assert!(a.ends_with(&format!(".{ext}")), "{a}");
        assert_ne!(a, b, "two pastes in one second must not share a name");
    }
    // The checker itself can fail.
    assert!(!is_image_name("1700000000-0123456789abcdef.bmp"));
    assert!(!is_image_name("x-0123456789abcdef.png"));
    for bad in ["bmp", "PNG", "", "png;x", "../png"] {
        assert!(remote_name_for_image(bad).is_err(), "{bad}");
    }
}

fn in_alphabet(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

#[test]
fn a_dropped_leaf_comes_out_inside_the_alphabet_without_a_leading_dot_and_bounded() {
    let long = "a".repeat(300);
    let cases = ["my report (1).pdf", ".env", "../x", long.as_str(), "!@#$%^&*()", "", "日本.png"];
    for leaf in cases {
        let clean = sanitize_leaf(leaf);
        assert!(in_alphabet(&clean), "{leaf:?} -> {clean:?}");
        assert!(!clean.starts_with('.'), "{leaf:?} -> {clean:?}");
        assert!(!clean.is_empty() && clean.len() <= MAX_LEAF_BYTES, "{leaf:?} -> {clean:?}");
        let name = remote_name_for_file(leaf);
        let (prefix, rest) = name.split_at(name.len() - clean.len());
        assert_eq!(rest, clean);
        assert!(prefix.ends_with('-') && in_alphabet(prefix), "{name}");
    }
    assert_eq!(sanitize_leaf("my report (1).pdf"), "my_report__1_.pdf");
    assert_eq!(sanitize_leaf(".env"), "_env");
    assert_eq!(sanitize_leaf("../x"), "_._x");
    assert_eq!(sanitize_leaf(""), "file");
    assert_eq!(sanitize_leaf("shot.png"), "shot.png", "a plain name is kept");
}

// ---------------------------------------------------------------------------
// Image signatures
// ---------------------------------------------------------------------------

#[test]
fn each_image_type_passes_with_its_own_signature_and_fails_with_another() {
    let all: [(&str, &[u8]); 4] = [("png", PNG), ("jpg", JPEG), ("gif", GIF), ("webp", WEBP)];
    for (ext, bytes) in all {
        assert!(check_image_signature(ext, bytes).is_ok(), "{ext}");
        for (other, other_bytes) in all {
            if other != ext {
                assert!(check_image_signature(ext, other_bytes).is_err(), "{ext} with {other}'s bytes");
            }
        }
        assert!(check_image_signature(ext, b"hello, world").is_err(), "{ext} with text");
        assert!(check_image_signature(ext, b"").is_err(), "{ext} empty");
    }
    assert!(check_image_signature("gif", b"GIF87a....").is_ok(), "the older GIF signature");
}

// ---------------------------------------------------------------------------
// The reply
// ---------------------------------------------------------------------------

#[test]
fn the_reply_path_must_be_absolute_clean_bounded_and_end_with_the_name_sent() {
    let name = "1700000000-0123456789abcdef.png";
    let good = format!("/home/me/.cache/orrerix/paste/{name}");
    assert!(check_reply_path(&good, name).is_ok());
    assert!(check_reply_path(&format!("/home/my user/x/{name}"), name).is_ok(), "a space is data");
    let long = format!("/{}/{name}", "d".repeat(MAX_REPLY_PATH_BYTES));
    for bad in [
        format!("home/me/{name}"),
        format!("/home/me\x07/{name}"),
        format!("/home/me/{name}\r"),
        "/home/me/1700000000-0123456789abcdef.jpg".to_string(),
        format!("/home/me/x{name}"),
        format!("/home/me/{name}/../../etc/passwd"),
        long,
        String::new(),
    ] {
        assert_eq!(check_reply_path(&bad, name), Err(BAD_REPLY.to_string()), "{bad:?}");
    }
}

#[test]
fn the_last_reply_line_is_used_and_lines_before_it_are_ignored() {
    let lines = words(&["Welcome", "P\t/first", "motd P\t/not-a-reply", "P\t/second", "bye"]);
    assert_eq!(pick_reply(&lines), Some("/second"));
    assert_eq!(pick_reply(&words(&["banner", "PX/no tab"])), None);
    let none: Vec<String> = Vec::new();
    assert_eq!(pick_reply(&none), None);
}

#[test]
fn each_exit_code_has_its_own_one_paragraph_answer() {
    let name = "n.png";
    assert_eq!(outcome(Some(0), Some("/h/n.png"), name, ""), Ok("/h/n.png".to_string()));
    assert_eq!(outcome(Some(0), None, name, ""), Err(BAD_REPLY.to_string()));
    assert_eq!(outcome(Some(0), Some("/h/other.png"), name, ""), Err(BAD_REPLY.to_string()));
    assert_eq!(outcome(Some(3), None, name, ""), Err(REFUSED.to_string()));
    assert_eq!(outcome(Some(4), None, name, ""), Err(NO_FOLDER.to_string()));
    assert_eq!(outcome(Some(5), None, name, ""), Err(NOT_WHOLE.to_string()));
    assert_eq!(outcome(Some(6), None, name, ""), Err(NOT_WHOLE.to_string()));
    let denied = outcome(Some(255), None, name, "debug1: x\nme@box: Permission denied (publickey).\n")
        .unwrap_err();
    assert!(denied.contains("Permission denied (publickey)."), "{denied}");
    assert!(denied.contains("ssh-add"), "a refused login says how to fix it: {denied}");
    let unreachable = outcome(None, None, name, "ssh: connect to host box port 22: Connection timed out\n")
        .unwrap_err();
    assert!(unreachable.contains("Connection timed out"), "{unreachable}");
    assert!(!unreachable.contains("ssh-add"), "only a refused login gets the key hint");
    for text in [
        BAD_REPLY, REFUSED, NO_FOLDER, NOT_WHOLE, CANCELLED, TIMED_OUT,
        denied.as_str(), unreachable.as_str(),
        loomux_lib::remotepaste::NO_SSH,
    ] {
        assert!(is_one_paragraph(text), "{text:?}");
    }
}

// ---------------------------------------------------------------------------
// Limits, planned before any child starts
// ---------------------------------------------------------------------------

/// Run a request through the seam and count the children it would start.
fn spawns_for(request: &PasteRequest) -> (Result<Vec<String>, String>, usize) {
    let mut spawned = 0usize;
    let cancel = AtomicBool::new(false);
    let result = run_paste_with(request, &cancel, |_, upload, _, _| {
        spawned += 1;
        Ok(format!("/h/{}", upload.name))
    });
    (result.map(|r| r.paths), spawned)
}

#[test]
fn an_image_text_over_the_cap_is_refused_before_it_is_decoded() {
    // Not valid base64 at all: a decode would fail with ANOTHER message, so the size
    // message proves the length check ran first.
    let request = PasteRequest {
        host_args: words(&["me@box"]),
        source: PasteSource::Image { data_b64: "!".repeat(MAX_IMAGE_B64_LEN + 1), ext: "png".to_string() },
    };
    let (result, spawned) = spawns_for(&request);
    let err = result.unwrap_err();
    assert!(err.contains("larger than 20 MiB"), "{err}");
    assert_eq!(spawned, 0);
    // Control: the same bad text under the cap reaches the decoder and fails there.
    let request = PasteRequest {
        host_args: words(&["me@box"]),
        source: PasteSource::Image { data_b64: "!".repeat(8), ext: "png".to_string() },
    };
    assert_eq!(spawns_for(&request).0.unwrap_err(), "The clipboard image could not be read.");
    assert_eq!(MAX_IMAGE_B64_LEN, (MAX_IMAGE_BYTES as usize).div_ceil(3) * 4);
}

#[test]
fn a_good_image_starts_one_child_and_a_bad_one_none() {
    let (ok, spawned) = spawns_for(&image_request(PNG, "png"));
    let paths = ok.expect("a png passes");
    assert_eq!((paths.len(), spawned), (1, 1));
    assert!(is_image_name(paths[0].trim_start_matches("/h/")), "{paths:?}");
    for (bytes, ext) in [(JPEG, "png"), (PNG, "bmp"), (&b""[..], "png")] {
        let (result, spawned) = spawns_for(&image_request(bytes, ext));
        assert!(result.is_err(), "{ext}");
        assert_eq!(spawned, 0, "{ext}");
    }
    let mut bad_host = image_request(PNG, "png");
    bad_host.host_args = words(&["me@box", "touch pwned"]);
    assert_eq!(spawns_for(&bad_host).1, 0);
}

#[test]
fn a_drop_is_refused_whole_when_any_item_breaks_a_limit_and_no_child_starts() {
    let dir = scratch("limits");
    let file = |n: &str| {
        let p = dir.join(n);
        fs::write(&p, b"data").unwrap();
        p.display().to_string()
    };
    let one = file("one.txt");
    // Positive control: ten regular files pass and start ten children, in order.
    let ten: Vec<String> = (0..MAX_DROP_FILES).map(|i| file(&format!("f{i}.txt"))).collect();
    let (ok, spawned) = spawns_for(&files_request(ten.clone()));
    let paths = ok.expect("ten files pass");
    assert_eq!(spawned, MAX_DROP_FILES);
    for (i, p) in paths.iter().enumerate() {
        assert!(p.ends_with(&format!("-f{i}.txt")), "order is kept: {paths:?}");
    }

    let mut eleven = ten.clone();
    eleven.push(one.clone());
    let folder = dir.join("sub");
    fs::create_dir_all(&folder).unwrap();
    let big = dir.join("big.bin");
    fs::File::create(&big).unwrap().set_len(MAX_FILE_BYTES + 1).unwrap();
    let cases: Vec<(Vec<String>, &str)> = vec![
        (eleven, "at most 10 files"),
        (vec![], "Nothing was dropped."),
        (vec![one.clone(), folder.display().to_string()], "Use the Files view"),
        (vec![one.clone(), dir.join("missing.txt").display().to_string()], "could not be read"),
        (vec![big.display().to_string()], "larger than 50 MiB"),
        (vec!["relative.txt".to_string()], "could not be read"),
    ];
    for (paths, want) in cases {
        let (result, spawned) = spawns_for(&files_request(paths.clone()));
        let err = result.expect_err(&format!("{paths:?}"));
        assert!(err.contains(want), "{err} should say {want}");
        assert!(is_one_paragraph(&err), "{err}");
        assert_eq!(spawned, 0, "{paths:?} started a child");
    }
    let _ = fs::remove_file(&big);
}

#[cfg(unix)]
#[test]
fn a_symlink_is_refused_even_to_a_regular_file() {
    let dir = scratch("link");
    let target = dir.join("real.png");
    fs::write(&target, PNG).unwrap();
    let link = dir.join("link.png");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let (result, spawned) = spawns_for(&files_request(vec![link.display().to_string()]));
    assert!(result.unwrap_err().contains("Use the Files view"));
    assert_eq!(spawned, 0);
    // Control: the target itself passes.
    assert!(spawns_for(&files_request(vec![target.display().to_string()])).0.is_ok());
}

#[test]
fn the_deadline_grows_with_the_size_and_has_a_ceiling() {
    assert_eq!(deadline_for(0), BASE_DEADLINE);
    assert_eq!(deadline_for(64 * 1024 * 10), BASE_DEADLINE + Duration::from_secs(10));
    assert_eq!(deadline_for(u64::MAX), MAX_DEADLINE);
    let planned = plan(&image_request(PNG, "png").source).unwrap();
    assert_eq!(planned[0].size, PNG.len() as u64);
}

// ---------------------------------------------------------------------------
// The runner, against the fake far side
// ---------------------------------------------------------------------------

#[test]
fn the_bytes_that_arrive_are_the_bytes_that_were_sent() {
    let (program, args) = fake_child();
    let dir = scratch("bytes");
    let mut mixed: Vec<u8> = vec![0x00, 0x0A, 0x0D, 0x1A, 0xFF, 0x0D, 0x0A];
    mixed.extend((0..(1024 * 1024)).map(|i: u32| (i.wrapping_mul(2_654_435_761) >> 13) as u8));
    for (tag, body) in [("tiny", vec![0x00, 0x0A, 0x0D, 0x1A, 0xFF]), ("mixed", mixed)] {
        let out = dir.join(tag);
        let name = format!("1700000000-0123456789abcdef-{tag}.bin");
        let upload = bytes_upload(&name, body.clone());
        let cancel = AtomicBool::new(false);
        let path = upload_with(&program, &args, &fake_env("ok", Some(&out)), &upload, &cancel, Duration::from_secs(60))
            .expect("the fake far side accepts the upload");
        assert_eq!(path, format!("/home/me/.cache/orrerix/paste/{name}"));
        let got = fs::read(&out).expect("the body was written");
        assert_eq!(got.len(), body.len(), "{tag}: byte count");
        assert!(got == body, "{tag}: the stdin pipe changed the bytes");
    }
}

#[test]
fn a_dropped_file_is_sent_from_the_disk_exactly() {
    let (program, args) = fake_child();
    let dir = scratch("file");
    let src = dir.join("shot.png");
    let body: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
    fs::write(&src, &body).unwrap();
    let planned = plan(&PasteSource::Files { paths: vec![src.display().to_string()] }).unwrap();
    let out = dir.join("out");
    let cancel = AtomicBool::new(false);
    let path = upload_with(&program, &args, &fake_env("ok", Some(&out)), &planned[0], &cancel, Duration::from_secs(60))
        .expect("accepted");
    assert!(path.ends_with("-shot.png"), "{path}");
    assert!(fs::read(&out).unwrap() == body);
}

#[test]
fn a_banner_before_the_reply_is_ignored_and_the_last_reply_wins() {
    let (program, args) = fake_child();
    let dir = scratch("noise");
    let upload = bytes_upload("1700000000-0123456789abcdef.png", PNG.to_vec());
    let cancel = AtomicBool::new(false);
    let path = upload_with(&program, &args, &fake_env("noise", Some(&dir.join("o"))), &upload, &cancel, Duration::from_secs(60));
    assert_eq!(path, Ok("/home/me/.cache/orrerix/paste/1700000000-0123456789abcdef.png".to_string()));
}

#[test]
fn a_short_arrival_says_it_did_not_arrive_whole() {
    let (program, args) = fake_child();
    let upload = bytes_upload("1700000000-0123456789abcdef.png", PNG.to_vec());
    let cancel = AtomicBool::new(false);
    let err = upload_with(&program, &args, &fake_env("short", None), &upload, &cancel, Duration::from_secs(60))
        .unwrap_err();
    assert_eq!(err, NOT_WHOLE);
}

#[test]
fn the_deadline_kills_a_far_side_that_never_answers() {
    let (program, args) = fake_child();
    let upload = bytes_upload("1700000000-0123456789abcdef.png", PNG.to_vec());
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    let err = upload_with(&program, &args, &fake_env("hang", None), &upload, &cancel, Duration::from_millis(1500))
        .unwrap_err();
    assert_eq!(err, TIMED_OUT);
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
}

#[test]
fn cancel_kills_the_child_within_a_bound() {
    let (program, args) = fake_child();
    let upload = bytes_upload("1700000000-0123456789abcdef.png", PNG.to_vec());
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let setter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        flag.store(true, Ordering::SeqCst);
        Instant::now()
    });
    let err = upload_with(&program, &args, &fake_env("hang", None), &upload, &cancel, Duration::from_secs(60))
        .unwrap_err();
    let returned = Instant::now();
    let set_at = setter.join().unwrap();
    assert_eq!(err, CANCELLED);
    assert!(returned.duration_since(set_at) < Duration::from_secs(2), "{:?}", returned.duration_since(set_at));
}

#[test]
fn a_program_that_cannot_start_is_a_message_not_a_panic() {
    let upload = bytes_upload("1700000000-0123456789abcdef.png", PNG.to_vec());
    let cancel = AtomicBool::new(false);
    let err = upload_with(Path::new("/no/such/ssh-3979"), &[], &[], &upload, &cancel, Duration::from_secs(5))
        .unwrap_err();
    assert!(err.starts_with("Could not start ssh"), "{err}");
    assert!(is_one_paragraph(&err), "{err}");
}

#[test]
fn the_header_is_the_name_line_then_the_count_line() {
    assert_eq!(frame_header("a.png", 12), "a.png\n12\n");
}

// ---------------------------------------------------------------------------
// The registry
// ---------------------------------------------------------------------------

#[test]
fn the_registry_refuses_an_id_in_use_and_cancel_all_reaches_every_flag() {
    let reg = PasteRegistry::default();
    let a = reg.begin(1).unwrap();
    let b = reg.begin(2).unwrap();
    assert!(reg.begin(1).is_err(), "an id in use is refused");
    assert_eq!(reg.len(), 2);
    reg.cancel(1);
    assert!(a.load(Ordering::SeqCst) && !b.load(Ordering::SeqCst), "cancel reaches one flag only");
    reg.cancel_all();
    assert!(b.load(Ordering::SeqCst));
    reg.end(1);
    reg.end(2);
    assert!(reg.is_empty());
    assert!(reg.begin(1).is_ok(), "an ended id can be used again");
    reg.cancel(99); // an unknown id is not an error
}

// ---------------------------------------------------------------------------
// The real script, under a local sh
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod real_script {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    /// Run the far command with `home` as `HOME`, no `XDG_CACHE_HOME` unless `xdg` is given,
    /// `cwd` as the working folder and `input` on stdin. Returns the exit code and stdout.
    ///
    /// It runs [`paste_command`] (`exec sh -c '<script>'`) under an outer `sh -c`, the way a
    /// login shell receives it from sshd, so the outer single quoting is exercised too, not only
    /// the script inside it.
    fn run_in(home: &Path, cwd: &Path, xdg: Option<&Path>, input: &[u8]) -> (i32, String) {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(paste_command())
            .current_dir(cwd)
            .env("HOME", home)
            .env_remove("XDG_CACHE_HOME")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(x) = xdg {
            cmd.env("XDG_CACHE_HOME", x);
        }
        let mut child = cmd.spawn().expect("sh starts");
        let mut stdin = child.stdin.take().unwrap();
        let _ = stdin.write_all(input);
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn framed(name: &str, body: &[u8]) -> Vec<u8> {
        let mut v = frame_header(name, body.len() as u64).into_bytes();
        v.extend_from_slice(body);
        v
    }

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    /// Every path below `root`, sorted: the "nothing changed" instrument.
    fn tree(root: &Path) -> Vec<String> {
        fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
            for e in fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                out.push(p.strip_prefix(root).unwrap().display().to_string());
                if p.is_dir() {
                    walk(&p, root, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out.sort();
        out
    }

    #[test]
    fn the_file_lands_private_with_its_exact_bytes_and_the_path_is_printed() {
        let home = scratch("sh-home");
        let name = "1700000000-0123456789abcdef.png";
        let mut body = PNG.to_vec();
        body.extend([0x00, 0x0A, 0x0D, 0x1A, 0xFF]);
        let (code, out) = run_in(&home, &home, None, &framed(name, &body));
        assert_eq!(code, 0, "{out}");
        let dir = home.join(".cache/orrerix/paste");
        let file = dir.join(name);
        assert_eq!(out, format!("P\t{}\n", file.display()));
        let printed = out.trim_end().strip_prefix("P\t").unwrap();
        assert!(printed.starts_with('/'), "{printed}");
        assert!(check_reply_path(printed, name).is_ok());
        assert_eq!(fs::read(&file).unwrap(), body);
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&home.join(".cache/orrerix")), 0o700);
        assert_eq!(tree(&dir), vec![name.to_string()], "no .part file is left behind");
    }

    #[test]
    fn xdg_cache_home_is_used_when_it_is_set() {
        let home = scratch("sh-xdg-home");
        let xdg = scratch("sh-xdg");
        let name = "1700000000-0123456789abcdef.gif";
        let (code, out) = run_in(&home, &home, Some(&xdg), &framed(name, GIF));
        assert_eq!(code, 0);
        assert_eq!(out, format!("P\t{}\n", xdg.join("orrerix/paste").join(name).display()));
        assert!(!home.join(".cache").exists());
    }

    #[test]
    fn an_old_file_is_swept_and_a_fresh_one_is_spared() {
        let home = scratch("sh-sweep");
        let dir = home.join(".cache/orrerix/paste");
        fs::create_dir_all(&dir).unwrap();
        let old = dir.join("1600000000-0000000000000000.png");
        let fresh = dir.join("1700000000-1111111111111111.png");
        fs::write(&old, PNG).unwrap();
        fs::write(&fresh, PNG).unwrap();
        let eight_days = std::time::SystemTime::now() - Duration::from_secs(8 * 24 * 3600);
        fs::File::options().write(true).open(&old).unwrap().set_modified(eight_days).unwrap();
        let (code, _) = run_in(&home, &home, None, &framed("1700000001-2222222222222222.png", PNG));
        assert_eq!(code, 0);
        assert!(!old.exists(), "the 8-day-old file is removed");
        assert!(fresh.exists(), "the fresh file stays");
    }

    #[test]
    fn a_hostile_or_empty_name_line_exits_3_and_creates_nothing() {
        let home = scratch("sh-names");
        let before = tree(&home);
        for name in ["$(touch pwned)", "../x", "a b", "", ".hidden", "a/b", "`touch pwned`"] {
            let (code, _) = run_in(&home, &home, None, &framed(name, PNG));
            assert_eq!(code, 3, "{name:?}");
            assert_eq!(tree(&home), before, "{name:?} changed the scratch tree");
        }
        // A size line that is not a number is refused the same way.
        let (code, _) = run_in(&home, &home, None, b"1700000000-0123456789abcdef.png\n12x\n");
        assert_eq!(code, 3);
        assert_eq!(tree(&home), before);
        // Positive control: a good name does change the tree, so the instrument can see one.
        let (code, _) = run_in(&home, &home, None, &framed("1700000000-0123456789abcdef.png", PNG));
        assert_eq!(code, 0);
        assert_ne!(tree(&home), before);
    }

    #[test]
    fn a_body_shorter_than_its_header_exits_6_and_leaves_nothing_under_the_final_name() {
        let home = scratch("sh-short");
        let name = "1700000000-0123456789abcdef.png";
        let mut input = frame_header(name, 100).into_bytes();
        input.extend_from_slice(PNG);
        let (code, out) = run_in(&home, &home, None, &input);
        assert_eq!(code, 6);
        assert_eq!(out, "", "no reply for a short body");
        let dir = home.join(".cache/orrerix/paste");
        assert!(tree(&dir).is_empty(), "neither the file nor its .part is left: {:?}", tree(&dir));
    }

    #[test]
    fn a_relative_cache_folder_exits_4() {
        let home = scratch("sh-rel");
        let (code, _) = run_in(&home, &home, Some(Path::new("relative/cache")), &framed("1700000000-0123456789abcdef.png", PNG));
        assert_eq!(code, 4);
        assert!(!home.join("relative").exists());
    }
}
