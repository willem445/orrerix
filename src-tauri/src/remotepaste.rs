//! Paste an image into a remote agent pane (#3979).
//!
//! In a remote agent pane the agent CLI runs on another machine, so its own image paste reads
//! the clipboard of THAT machine, not the clipboard of the human at this desk. This module is
//! the backend half of the fix. It copies an image from this PC's clipboard, or a file dropped
//! on the pane, to the machine, and returns the absolute path of the copy. The frontend types
//! that path into the prompt. Design note: `docs/design/remote-image-paste.md`.
//!
//! ## One short ssh child per file, a constant script, values on stdin
//!
//! Each file is one `ssh` child with the no-prompt options of the remote reads
//! ([`PROBE_OPTIONS`]), the pane's host arguments, `--` and one far command:
//! `exec sh -c '<PASTE_SCRIPT>'`. The script is a constant ([`paste_script`]). It holds no
//! single quote (it sits inside `'...'`) and no line break. The name and the byte count reach
//! it as the first two lines of stdin, and the bytes follow until the end of input. The script
//! checks both lines with `case` before it uses them, and uses them only inside double quotes,
//! so no value from this PC is ever parsed as shell code on the machine.
//!
//! One child per file, not one framed stream for many: a frame needs a reader that stops at a
//! byte count (`head -c`), and only GNU `head` is known to stop reading there. One child per
//! file needs only `cat`.
//!
//! ## The backend makes the name
//!
//! The machine never chooses a name, and no text from the caller becomes a name except through
//! [`sanitize_leaf`]. A clipboard image is `<unix seconds>-<16 hex>.<ext>`, with the hex from
//! std's OS-seeded `RandomState` ([`new_nonce`], CLAUDE.md constraint 2) and `ext` from a closed
//! list that the bytes must match ([`check_image_signature`]). A dropped file is
//! `<unix seconds>-<16 hex>-<leaf>`, the leaf cut down to `[A-Za-z0-9._-]`.
//!
//! ## Where the file goes on the machine
//!
//! `${XDG_CACHE_HOME:-$HOME/.cache}/orrerix/paste`, outside any repository. The script sets
//! `umask 077` and makes both folders `0700`, so the file is `0600`. It writes a `.part` file,
//! compares its size with the header, and only then renames it, so a dropped connection never
//! leaves a short image under its final name. Every upload first removes the files in the
//! folder that are 7 days old or older. Nothing removes a file when a pane closes: a CLI can
//! read an image from an earlier turn, and no code here knows when a conversation ends.
//!
//! ## The reply
//!
//! The script prints `P TAB <path>`. A login banner or an rc file can print other lines first,
//! so the last such line counts ([`pick_reply`]), and it counts only when it is an absolute path
//! with no control character, at most [`MAX_REPLY_PATH_BYTES`] long, that ends in `/` plus the
//! exact name this module sent ([`check_reply_path`]).
//!
//! ## What this does not do
//!
//! The host arguments come from the trusted webview and reach `ssh`, as for the connection test
//! and the file transfer: `-o ProxyCommand=...` runs a local command. `BatchMode=yes` means a
//! machine that needs a typed password cannot take an upload. Nothing is logged but a variant
//! name: not a path, not a name, not a byte. A `cmd` machine is out of scope; the frontend
//! never sends one.

use crate::obs::LockExt;
use crate::remoteprobe::{check_host_words, new_nonce, read_bounded_line, PROBE_OPTIONS};
use crate::remotexfer::one_paragraph;
use crate::sshtest::{drain_tail, enrol, no_console, release, resolve_ssh};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tauri::Manager;

// ---------------------------------------------------------------------------
// Limits. `src/remotepastemodel.ts` mirrors the first three for an early refusal, and
// `test/remotepastemodel.test.ts` reads this file to keep the two equal.
// ---------------------------------------------------------------------------

/// The largest clipboard image, in bytes.
pub const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

/// The largest dropped file, in bytes.
pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

/// The most files one drop uploads. A larger drop is refused, not cut.
pub const MAX_DROP_FILES: usize = 10;

/// The longest base64 text of a clipboard image: the encoded length of [`MAX_IMAGE_BYTES`].
/// Checked BEFORE the text is decoded, so an oversized text never becomes a buffer.
pub const MAX_IMAGE_B64_LEN: usize = (MAX_IMAGE_BYTES as usize).div_ceil(3) * 4;

/// The longest leaf of a dropped file's remote name, in bytes, after the prefix.
pub const MAX_LEAF_BYTES: usize = 80;

/// The longest path the machine may reply with, in bytes.
pub const MAX_REPLY_PATH_BYTES: usize = 1024;

/// The most characters of `ssh`'s own words in an error.
pub const MAX_REASON_CHARS: usize = 400;

/// The image types a clipboard image may have. The frontend sends one of these names.
pub const IMAGE_EXTS: [&str; 4] = ["png", "jpg", "gif", "webp"];

/// The deadline of one file: this much, plus one second per [`DEADLINE_BYTES_PER_SEC`] bytes,
/// at most [`MAX_DEADLINE`].
pub const BASE_DEADLINE: Duration = Duration::from_secs(30);

/// The bytes that buy one more second of deadline.
pub const DEADLINE_BYTES_PER_SEC: u64 = 64 * 1024;

/// The longest deadline of one file.
pub const MAX_DEADLINE: Duration = Duration::from_secs(15 * 60);

/// The longest line the stdout reader keeps.
const LINE_BYTES: usize = 4096;

/// How long the stderr tail is.
const STDERR_TAIL_BYTES: usize = 2048;

/// The step of the wait loop. A cancel takes effect within one step.
const POLL: Duration = Duration::from_millis(25);

/// How long a child that closed its stdout may take to exit before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(3);

/// How long to wait for the stderr reader once the child is gone.
const STDERR_GRACE: Duration = Duration::from_secs(2);

/// The start of the reply line.
const REPLY_PREFIX: &str = "P\t";

// ---------------------------------------------------------------------------
// Messages. Each one is a single paragraph (CLAUDE.md: no line break, no run of spaces).
// ---------------------------------------------------------------------------

/// The answer of a cancelled upload.
pub const CANCELLED: &str = "The upload was cancelled, so nothing was pasted.";

/// The answer when the machine did not finish in time.
pub const TIMED_OUT: &str = "The machine did not take the upload in time, so nothing was pasted.";

/// The answer when the bytes that arrived are not the bytes that were sent (exit 5 or 6).
pub const NOT_WHOLE: &str = "The upload did not arrive whole, so nothing was pasted.";

/// The answer when the paste folder cannot be made on the machine (exit 4).
pub const NO_FOLDER: &str =
    "The machine has no usable folder for pasted files (~/.cache/orrerix/paste), so nothing was pasted.";

/// The answer when the script refused the header (exit 3). The backend makes every name, so
/// this means the far side is not the script this module sent.
pub const REFUSED: &str = "The machine refused the upload, so nothing was pasted.";

/// The answer when the machine's reply is not a path this module accepts.
pub const BAD_REPLY: &str = "The machine did not return a usable path, so nothing was pasted.";

/// The answer when there is no local `ssh` client.
pub const NO_SSH: &str =
    "Image paste needs the OpenSSH ssh client on this PC, and none was found.";

/// Added when `ssh` says the login was refused: `BatchMode=yes` cannot type a password.
const LOAD_KEY_HINT: &str = "Load the key with ssh-add. A machine that needs a typed password cannot take an upload.";

/// The refusal of a folder or a link, which names the view that can copy one.
fn not_a_file(leaf: &str) -> String {
    format!("{leaf} is not a regular file. Use the Files view to copy folders and links.")
}

// ---------------------------------------------------------------------------
// The far side
// ---------------------------------------------------------------------------

/// The upload script, one clause per line, joined by a space into ONE line. It holds no single
/// quote (it sits inside `'...'`) and no line break. Exit codes: 3 a header line is missing or
/// refused, 4 the folder cannot be made private, 5 the write or the rename failed, 6 the byte
/// count differs from the header. On success it prints `P TAB <absolute path>`.
const PASTE_LINES: &[&str] = &[
    r#"umask 077;"#,
    r#"IFS= read -r name || exit 3;"#,
    r#"IFS= read -r size || exit 3;"#,
    r#"case $name in ""|.*|*[!A-Za-z0-9._-]*) exit 3;; esac;"#,
    r#"case $size in ""|*[!0-9]*) exit 3;; esac;"#,
    r#"base=${XDG_CACHE_HOME:-$HOME/.cache};"#,
    r#"case $base in /*) ;; *) exit 4;; esac;"#,
    r#"d=$base/orrerix/paste;"#,
    r#"mkdir -p -- "$d" || exit 4;"#,
    r#"chmod 700 "$base/orrerix" "$d" || exit 4;"#,
    r#"find "$d" -maxdepth 1 -type f -mtime +6 -exec rm -f -- {} \; 2>/dev/null;"#,
    r#"tmp=$d/.part.$$.$name;"#,
    r#"cat > "$tmp" || { rm -f -- "$tmp"; exit 5; };"#,
    r#"got=$(wc -c < "$tmp" | tr -d " ");"#,
    r#"[ "$got" = "$size" ] || { rm -f -- "$tmp"; exit 6; };"#,
    r#"mv -f -- "$tmp" "$d/$name" || { rm -f -- "$tmp"; exit 5; };"#,
    r#"printf "P\t%s\n" "$d/$name""#,
];

/// The upload script as one line of text.
pub fn paste_script() -> String {
    PASTE_LINES.join(" ")
}

/// The far command: one `sh` that runs [`paste_script`]. A constant. `exec` so no login shell
/// stays between `ssh` and the script.
pub fn paste_command() -> String {
    format!("exec sh -c '{}'", paste_script())
}

/// The full `ssh` argument list: the options that stop a prompt, the host arguments, `--` and
/// the far command. Refuses host arguments that [`check_host_words`] refuses, which includes a
/// word after the destination (ssh would run it as a remote command before ours).
pub fn paste_args(host_args: &[String]) -> Result<Vec<String>, String> {
    check_host_words(host_args)
        .map_err(|e| format!("The connection settings of this machine cannot be used ({e})."))?;
    let mut out: Vec<String> = PROBE_OPTIONS.iter().map(|s| (*s).to_string()).collect();
    out.extend(host_args.iter().cloned());
    out.push("--".to_string());
    out.push(paste_command());
    Ok(out)
}

/// The first two lines of stdin: the name and the byte count.
pub fn frame_header(name: &str, size: u64) -> String {
    format!("{name}\n{size}\n")
}

// ---------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------

/// `<unix seconds>-<16 hex>`: the prefix every remote name starts with. Seconds, not a calendar
/// date: std has no calendar arithmetic and the name needs none.
fn name_prefix() -> String {
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let hex: String = new_nonce().chars().take(16).collect();
    format!("{secs}-{hex}")
}

/// The remote name of a clipboard image. `ext` must be one of [`IMAGE_EXTS`].
pub fn remote_name_for_image(ext: &str) -> Result<String, String> {
    if !IMAGE_EXTS.contains(&ext) {
        return Err("Only PNG, JPEG, GIF and WebP images can be pasted.".to_string());
    }
    // The dot and the extension are joined outside the template: the extension is a value
    // from the closed list above, not a literal of this format string.
    let mut name = name_prefix();
    name.push('.');
    name.push_str(ext);
    Ok(name)
}

/// The leaf of a dropped file's remote name: every character outside `[A-Za-z0-9._-]` becomes
/// `_`, a leading `.` becomes `_`, the result is cut to [`MAX_LEAF_BYTES`], and an empty
/// result is `file`. Every output byte is in that alphabet, so the cut never splits a character.
pub fn sanitize_leaf(leaf: &str) -> String {
    let mut out: String = leaf
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '_' })
        .collect();
    if out.starts_with('.') {
        out.replace_range(..1, "_");
    }
    out.truncate(MAX_LEAF_BYTES);
    if out.is_empty() {
        out.push_str("file");
    }
    out
}

/// The remote name of a dropped file, from the local file name `leaf`.
pub fn remote_name_for_file(leaf: &str) -> String {
    let mut name = name_prefix();
    name.push('-');
    name.push_str(&sanitize_leaf(leaf));
    name
}

/// Do the bytes start with the signature of `ext`? A clipboard image whose bytes are not the
/// type it claims is refused rather than renamed.
pub fn check_image_signature(ext: &str, bytes: &[u8]) -> Result<(), String> {
    let ok = match ext {
        "png" => bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        "jpg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "webp" => bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP",
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err("The clipboard image is not the type it claims to be.".to_string())
    }
}

// ---------------------------------------------------------------------------
// The reply
// ---------------------------------------------------------------------------

/// The path of the LAST reply line among `lines`, or none. Lines before it (a banner, an rc
/// file's output, an earlier reply) are ignored.
pub fn pick_reply<S: AsRef<str>>(lines: &[S]) -> Option<&str> {
    lines.iter().rev().find_map(|l| l.as_ref().strip_prefix(REPLY_PREFIX))
}

/// Accept the machine's path only when it is absolute, has no control character, is at most
/// [`MAX_REPLY_PATH_BYTES`] long and ends with `/` plus the exact name that was sent.
pub fn check_reply_path(path: &str, name: &str) -> Result<(), String> {
    let ends = path
        .strip_suffix(name)
        .is_some_and(|head| head.ends_with('/'));
    if path.starts_with('/')
        && path.len() <= MAX_REPLY_PATH_BYTES
        && !path.chars().any(char::is_control)
        && ends
    {
        Ok(())
    } else {
        Err(BAD_REPLY.to_string())
    }
}

/// How one upload ended, from the exit code, the reply line, the name that was sent and the
/// end of stderr. Pure, so a test feeds it each case.
pub fn outcome(code: Option<i32>, reply: Option<&str>, name: &str, stderr: &str) -> Result<String, String> {
    match code {
        Some(0) => {
            let path = reply.ok_or_else(|| BAD_REPLY.to_string())?;
            check_reply_path(path, name)?;
            Ok(path.to_string())
        }
        Some(3) => Err(REFUSED.to_string()),
        Some(4) => Err(NO_FOLDER.to_string()),
        Some(5) | Some(6) => Err(NOT_WHOLE.to_string()),
        _ => {
            let reason = one_paragraph(&last_lines(stderr, 3), MAX_REASON_CHARS);
            let mut text = if reason.is_empty() {
                "The upload failed, so nothing was pasted.".to_string()
            } else {
                format!("The upload failed, so nothing was pasted: {reason}")
            };
            if reason.contains("Permission denied") {
                text.push(' ');
                text.push_str(LOAD_KEY_HINT);
            }
            Err(text)
        }
    }
}

/// The last `n` non-empty lines of `text`, joined by a space.
fn last_lines(text: &str, n: usize) -> String {
    let mut all: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let start = all.len().saturating_sub(n);
    all.split_off(start).join(" ")
}

/// The deadline of a file of `size` bytes.
pub fn deadline_for(size: u64) -> Duration {
    let extra = Duration::from_secs(size / DEADLINE_BYTES_PER_SEC);
    (BASE_DEADLINE + extra).min(MAX_DEADLINE)
}

// ---------------------------------------------------------------------------
// The request and its plan
// ---------------------------------------------------------------------------

/// What to upload: the clipboard image, or the files of a drop.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PasteSource {
    /// Clipboard bytes as base64. `ext` is one of [`IMAGE_EXTS`].
    #[serde(rename_all = "camelCase")]
    Image { data_b64: String, ext: String },
    /// Local paths from a drop, in drop order.
    Files { paths: Vec<String> },
}

/// One paste request: the host arguments of the pane's machine and what to upload.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasteRequest {
    pub host_args: Vec<String>,
    pub source: PasteSource,
}

/// The absolute remote paths, in the order of the request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PasteReply {
    pub paths: Vec<String>,
}

/// Where the bytes of one upload come from.
#[derive(Debug, Clone)]
pub enum Body {
    /// Bytes already in memory: a decoded clipboard image.
    Bytes(Arc<[u8]>),
    /// A local regular file, checked when the plan was made.
    File(PathBuf),
}

/// One planned upload: the remote name, the byte count and the bytes.
#[derive(Debug, Clone)]
pub struct Upload {
    pub name: String,
    pub size: u64,
    pub body: Body,
}

/// The last segment of a local path, for a message. Never logged.
fn leaf_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "The dropped item".to_string())
}

/// Check the source and plan its uploads. Starts no child: every refusal happens here, before
/// anything leaves this PC.
pub fn plan(source: &PasteSource) -> Result<Vec<Upload>, String> {
    match source {
        PasteSource::Image { data_b64, ext } => {
            if !IMAGE_EXTS.contains(&ext.as_str()) {
                return Err("Only PNG, JPEG, GIF and WebP images can be pasted.".to_string());
            }
            if data_b64.len() > MAX_IMAGE_B64_LEN {
                return Err(image_too_large());
            }
            let bytes = B64
                .decode(data_b64.as_bytes())
                .map_err(|_| "The clipboard image could not be read.".to_string())?;
            if bytes.is_empty() {
                return Err("The clipboard image is empty.".to_string());
            }
            if bytes.len() as u64 > MAX_IMAGE_BYTES {
                return Err(image_too_large());
            }
            check_image_signature(ext, &bytes)?;
            let name = remote_name_for_image(ext)?;
            Ok(vec![Upload { name, size: bytes.len() as u64, body: Body::Bytes(Arc::from(bytes)) }])
        }
        PasteSource::Files { paths } => {
            if paths.is_empty() {
                return Err("Nothing was dropped.".to_string());
            }
            if paths.len() > MAX_DROP_FILES {
                return Err(format!(
                    "Drop at most {MAX_DROP_FILES} files at a time. Use the Files view to copy more."
                ));
            }
            let mut out = Vec::with_capacity(paths.len());
            for p in paths {
                let path = PathBuf::from(p);
                let leaf = leaf_of(&path);
                if !path.is_absolute() {
                    return Err(format!("{leaf} could not be read."));
                }
                let meta = std::fs::symlink_metadata(&path)
                    .map_err(|_| format!("{leaf} could not be read."))?;
                if !meta.file_type().is_file() {
                    return Err(not_a_file(&leaf));
                }
                if meta.len() > MAX_FILE_BYTES {
                    return Err(format!(
                        "{leaf} is larger than {} MiB. Use the Files view to copy it.",
                        MAX_FILE_BYTES / (1024 * 1024)
                    ));
                }
                out.push(Upload { name: remote_name_for_file(&leaf), size: meta.len(), body: Body::File(path) });
            }
            Ok(out)
        }
    }
}

fn image_too_large() -> String {
    format!(
        "The clipboard image is larger than {} MiB, so it was not pasted.",
        MAX_IMAGE_BYTES / (1024 * 1024)
    )
}

/// A request that passed every check: the `ssh` arguments and the planned uploads.
pub struct Prepared {
    pub args: Vec<String>,
    pub uploads: Vec<Upload>,
}

/// Check the host arguments and plan the uploads. Starts no child.
pub fn prepare(request: &PasteRequest) -> Result<Prepared, String> {
    let args = paste_args(&request.host_args)?;
    let uploads = plan(&request.source)?;
    Ok(Prepared { args, uploads })
}

/// Run one upload per planned file through `upload`. Stops at the first failure: a batch that
/// fails pastes nothing, and the files already sent age out on the machine.
pub fn run_uploads<F>(prepared: &Prepared, cancel: &AtomicBool, mut upload: F) -> Result<PasteReply, String>
where
    F: FnMut(&[String], &Upload, &AtomicBool, Duration) -> Result<String, String>,
{
    let mut paths = Vec::with_capacity(prepared.uploads.len());
    for u in &prepared.uploads {
        if cancel.load(Ordering::SeqCst) {
            return Err(CANCELLED.to_string());
        }
        paths.push(upload(&prepared.args, u, cancel, deadline_for(u.size))?);
    }
    Ok(PasteReply { paths })
}

/// Check the request, then run its uploads through `upload`: the seam a test drives, counting
/// the children a request starts. The command runs the same two steps over the real `ssh`.
pub fn run_paste_with<F>(request: &PasteRequest, cancel: &AtomicBool, upload: F) -> Result<PasteReply, String>
where
    F: FnMut(&[String], &Upload, &AtomicBool, Duration) -> Result<String, String>,
{
    run_uploads(&prepare(request)?, cancel, upload)
}

// ---------------------------------------------------------------------------
// The runner
// ---------------------------------------------------------------------------

/// Open the bytes of one upload, before any child starts.
fn open_body(upload: &Upload) -> Result<Box<dyn Read + Send>, String> {
    match &upload.body {
        Body::Bytes(bytes) => Ok(Box::new(std::io::Cursor::new(Arc::clone(bytes)))),
        Body::File(path) => {
            let file = std::fs::File::open(path)
                .map_err(|_| format!("{} could not be read.", leaf_of(path)))?;
            // Exactly the planned count: a file that grew since the plan still sends the count
            // the header names, and one that shrank arrives short and fails the size check.
            Ok(Box::new(file.take(upload.size)))
        }
    }
}

/// Run `program args...` as one upload: send the header and the bytes on stdin, read the
/// reply, bound the wait. The seam a test drives with a stand-in program. Returns the checked
/// remote path.
///
/// One writer thread owns stdin and closes it when the bytes are sent, which is the end of
/// the input. Stdout is read as bounded lines and only reply lines are kept. The child is
/// killed on cancel and at the deadline, and the kill-on-close job is released on every path.
pub fn upload_with(
    program: &Path,
    args: &[String],
    env: &[(String, String)],
    upload: &Upload,
    cancel: &AtomicBool,
    deadline: Duration,
) -> Result<String, String> {
    let mut body = open_body(upload)?;
    let header = frame_header(&upload.name, upload.size);
    let mut cmd = Command::new(program);
    cmd.args(args)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_console(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| one_paragraph(&format!("Could not start ssh: {e}"), MAX_REASON_CHARS))?;
    let job = enrol(&child);
    let (Some(mut stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        release(job);
        let _ = child.kill();
        let _ = child.wait();
        return Err("Could not open the pipes of ssh.".to_string());
    };
    // The writer owns stdin: dropping it at the end of this thread closes the pipe. A write
    // error means the child is gone, which the wait below reports.
    std::thread::spawn(move || {
        if stdin.write_all(header.as_bytes()).is_ok() {
            let _ = std::io::copy(&mut body, &mut stdin);
        }
        let _ = stdin.flush();
    });
    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stdout);
        while let Ok(Some(line)) = read_bounded_line(&mut reader, LINE_BYTES) {
            // Only reply lines travel: a banner of any length costs nothing to keep.
            if line.starts_with(REPLY_PREFIX) && line_tx.send(line).is_err() {
                break;
            }
        }
    });
    let (err_tx, err_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || drain_tail(stderr, STDERR_TAIL_BYTES, err_tx));

    let started = Instant::now();
    let mut replies: Vec<String> = Vec::new();
    let ended: Result<(), &str> = loop {
        if cancel.load(Ordering::SeqCst) {
            break Err(CANCELLED);
        }
        if started.elapsed() >= deadline {
            break Err(TIMED_OUT);
        }
        match line_rx.recv_timeout(POLL) {
            Ok(line) => {
                // The last reply wins; keep only that one.
                replies.clear();
                replies.push(line);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
        }
    };
    if let Err(e) = ended {
        release(job);
        let _ = child.kill();
        let _ = child.wait();
        return Err(e.to_string());
    }
    let status = wait_or_kill(&mut child, EXIT_GRACE);
    release(job);
    let tail = err_rx.recv_timeout(STDERR_GRACE).unwrap_or_default();
    outcome(status.and_then(|s| s.code()), pick_reply(&replies), &upload.name, &tail)
}

/// Wait for a child that should be ending, at most `grace`; kill it after that.
fn wait_or_kill(child: &mut Child, grace: Duration) -> Option<ExitStatus> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if started.elapsed() < grace => std::thread::sleep(POLL),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The registry and the commands
// ---------------------------------------------------------------------------

/// The running pastes of the app, each with its cancel flag. Managed state, like
/// `XferRegistry`. The lock is held for a map access only, never across a wait.
#[derive(Default)]
pub struct PasteRegistry {
    jobs: Mutex<HashMap<u64, Arc<AtomicBool>>>,
}

impl PasteRegistry {
    /// Register paste `id` and hand back its cancel flag. An id in use is refused.
    pub fn begin(&self, id: u64) -> Result<Arc<AtomicBool>, String> {
        let mut jobs = self.jobs.lock_safe();
        if jobs.contains_key(&id) {
            return Err("That paste number is in use.".to_string());
        }
        let flag = Arc::new(AtomicBool::new(false));
        jobs.insert(id, Arc::clone(&flag));
        Ok(flag)
    }

    /// Ask paste `id` to stop. No effect once it has ended.
    pub fn cancel(&self, id: u64) {
        if let Some(flag) = self.jobs.lock_safe().get(&id) {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Forget paste `id` once it has ended.
    pub fn end(&self, id: u64) {
        self.jobs.lock_safe().remove(&id);
    }

    /// Ask every paste to stop. Called where the app ends its panes.
    pub fn cancel_all(&self) {
        for flag in self.jobs.lock_safe().values() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// How many pastes are running.
    pub fn len(&self) -> usize {
        self.jobs.lock_safe().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The body of [`remote_paste_upload`], with the variant name of its outcome for the breadcrumb.
/// The id is registered FIRST, before the request is checked or decoded, so a cancel that
/// arrives while a large image is still being decoded finds its flag. The id is released on
/// every path after that.
fn upload_blocking(app: &tauri::AppHandle, id: u64, request: &PasteRequest) -> (Result<PasteReply, String>, &'static str) {
    let Some(registry) = app.try_state::<PasteRegistry>() else {
        return (Err("The paste service is not available.".to_string()), "refused");
    };
    let cancel = match registry.begin(id) {
        Ok(flag) => flag,
        Err(e) => return (Err(e), "refused"),
    };
    let outcome = upload_registered(request, &cancel);
    registry.end(id);
    outcome
}

/// Check the request, find `ssh` and run the uploads, for a paste whose cancel flag is
/// registered. A refusal never waits on `ssh`.
fn upload_registered(request: &PasteRequest, cancel: &AtomicBool) -> (Result<PasteReply, String>, &'static str) {
    let prepared = match prepare(request) {
        Ok(p) => p,
        Err(e) => return (Err(e), "refused"),
    };
    let Some(ssh) = resolve_ssh() else {
        return (Err(NO_SSH.to_string()), "no-ssh");
    };
    let result = run_uploads(&prepared, cancel, |args, upload, cancel, deadline| {
        upload_with(&ssh, args, &[], upload, cancel, deadline)
    });
    let variant = match &result {
        Ok(_) => "ok",
        Err(e) if e == CANCELLED => "cancelled",
        Err(_) => "failed",
    };
    (result, variant)
}

/// Upload the clipboard image or the dropped files of a paste to the pane's machine and return
/// their absolute remote paths, in order (#3979). `id` is a number the frontend chooses, so
/// [`remote_paste_cancel`] can stop it. Waits for the end of the upload: a paste is short, and
/// the caller needs the paths. Every failure is a one-paragraph message.
///
/// The host arguments reach `ssh`, so `-o ProxyCommand=...` runs a LOCAL command, the posture
/// of `ssh_test_connection` and `remote_xfer_start`. The webview is trusted.
///
/// Off-thread (`crate::blocking::run_blocking`) and **never sync**: it spawns `ssh` and waits
/// for it. The body is a one-line delegate. No panic path: no `unwrap` on input, and every lock
/// is taken with `lock_safe`. One breadcrumb with the outcome's variant name, never a path.
///
/// **Reentrancy.** Pastes share no state but the registry map, held for one access at a time.
#[tauri::command]
pub async fn remote_paste_upload(
    app: tauri::AppHandle,
    id: u64,
    request: PasteRequest,
) -> Result<PasteReply, String> {
    crate::blocking::run_blocking(move || {
        let (outcome, variant) = upload_blocking(&app, id, &request);
        crate::obs::breadcrumb("remote-paste", &format!("upload={variant}"));
        outcome
    })
    .await
}

/// Stop paste `id` (#3979): the running child is killed within one poll step. Idempotent: a
/// paste that has ended is not found, which is fine.
///
/// Off-thread, never sync, no panic path. **Reentrancy.** One flag store under the map lock.
#[tauri::command]
pub async fn remote_paste_cancel(app: tauri::AppHandle, id: u64) {
    crate::blocking::run_blocking(move || {
        if let Some(registry) = app.try_state::<PasteRegistry>() {
            registry.cancel(id);
        }
    })
    .await
}
