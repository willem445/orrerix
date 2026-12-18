//! File transfer between this PC and a remote machine (#3962).
//!
//! The two-panel file view of an SSH pane copies files in both directions. This module is the
//! backend half: it runs the OpenSSH `sftp` client in **batch mode** and reports progress as
//! events. Nothing is installed on the far side, and the same `ssh` options as the remote reads
//! apply: the child cannot prompt (`BatchMode=yes`), has a connect timeout, and dies with the app.
//!
//! ## Why a batch of single commands, never `put -r` or `get -r`
//!
//! The app builds the command list itself, one command per line: one `put` or `get` per file,
//! with an `lcd` before the uploads of a folder and a `mkdir` for each remote folder. A recursive
//! command would let the far side pick the names that become local paths. With single commands the
//! app has seen and checked every name before it becomes a path ([`check_remote_name`]), and a
//! failure names the file it stopped on. `sftp` in batch mode stops at the first command that
//! fails, so the reported file is exact.
//!
//! ## Names, quoting and containment
//!
//! - **A remote name becomes a local path only through [`local_destination`].** It checks every
//!   segment (no `/`, `\`, `:`, `.`, `..`, no control character, no trailing dot or space, no
//!   Windows device name) and then asserts that the result is the chosen folder plus exactly
//!   those segments. A hostile machine cannot choose a name that leaves the chosen folder.
//! - **A listed row is trusted for nothing but its name.** A row whose first segment is not one
//!   of the names the human selected is dropped ([`plan_download`]). The local folders of a
//!   download come from each file's own segments, not from the machine's folder rows, and every
//!   one of them is checked ([`prepare_download_targets`]): a link or a junction anywhere on the
//!   way, or a link or folder where a file goes, fails the job.
//! - **A path in a command is escaped by [`sftp_arg`]**, in the unquoted form of the `sftp` word
//!   parser: a backslash before a space, a quote, a `#`, a backslash and `* ? [ { }`. A control
//!   character is refused, so no path can start a new command line. The OpenSSH sources read for
//!   this (8.1p1, the `sftp` of Windows 10, and the current one) keep that backslash form for the
//!   glob step of `get` and `put` and strip it for the other paths. Every path of `get`, `put`
//!   and `mkdir` is absolute (or `./name` for an upload source) so it never starts with `-`,
//!   which the option parser of `get` and `put` would read as a flag, and `sftp` never joins it
//!   to a working folder.
//! - **An upload source is a bare `./name`** after an `lcd` to its folder: `lcd` is not read as a
//!   pattern, but the first path of `put` is, by the `glob` of this PC, and the source for that
//!   (the Windows port of it) could not be read. So [`check_upload_leaf`] refuses names with
//!   `* ? [ ] { }`: such a file is skipped and counted, never sent to the wrong target. The folders
//!   above it may hold any of those characters.
//! - **Local folders are made by this module**, not by `sftp`, from the checked segments, and
//!   never through a link.
//!
//! ## The listing of a download
//!
//! A download needs the files inside the selected folders. A separate short `ssh` child runs a
//! constant `sh` script ([`enum_command`]) and reads the folder and the names from its stdin, so
//! no name is ever parsed by a shell. It prints one row per folder or file: the type, the size
//! and the path below the folder. It skips links. At most [`MAX_FILES`] rows are kept.
//!
//! ## Progress
//!
//! `sftp` echoes each command to stdout before it runs it (`sftp> put ...`) when its input is
//! not a terminal. The echo count says which command runs now. On the Windows C runtime a pipe
//! gets full buffering, so the echo may arrive late: **an upload's live progress is only as
//! early as the echo**, and it is exact once the process ends, which is what the name of a failed
//! file is read from. A download does not wait for the echo: it polls the planned local files in
//! order ([`DownloadWatch`]).
//!
//! ## What this does not do
//!
//! The host arguments come from the trusted webview and reach `ssh`, as for the connection
//! test: `-o ProxyCommand=...` runs a local command. The commands are **disabled on the
//! remote-engine roster** (`docs/design/remote-engine-protocol.md` §5.4). Nothing is logged but
//! a variant name: not a path, not a name, not a reply. Rename, delete and permission changes
//! are out of scope, and so is a Windows remote.

use crate::obs::LockExt;
use crate::remoteprobe::{check_host_words, read_bounded_line, PROBE_OPTIONS};
use crate::sshtest::{drain_tail, enrol, no_console, release, resolve_ssh};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tauri::{Emitter, Manager};

/// The event every job streams on. The payload is [`XferEvent`].
pub const EVENT: &str = "remote-xfer";

/// The most folders and files one job moves. A larger selection is refused, not cut.
pub const MAX_FILES: usize = 5_000;

/// The deepest folder tree one upload walks.
pub const MAX_DEPTH: usize = 24;

/// The most names one request selects.
pub const MAX_SELECTION: usize = 500;

/// The longest single name, in bytes.
pub const MAX_NAME_BYTES: usize = 255;

/// The longest path in a command, in bytes.
pub const MAX_PATH_BYTES: usize = 1024;

/// The most characters of `sftp`'s own words in an error.
pub const MAX_REASON_CHARS: usize = 400;

/// How long the listing of a download may take.
pub const ENUM_DEADLINE: Duration = Duration::from_secs(60);

/// The longest line the listing and the echo readers keep.
const LINE_BYTES: usize = 4096;

/// Options placed before the mapped host arguments. `ssh` keeps the FIRST value of an option,
/// so a machine's own flags cannot switch these off. `-q` keeps `sftp` from drawing a progress
/// meter and from writing a line per file.
pub const SFTP_OPTIONS: [&str; 9] = [
    "-q",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=10",
    "-o",
    "ServerAliveInterval=30",
    "-o",
    "ServerAliveCountMax=3",
];

/// What `sftp` writes before each command it runs from a batch.
const ECHO_PREFIX: &str = "sftp> ";

/// How often the runner looks at the child, the cancel flag and the local file.
const POLL: Duration = Duration::from_millis(50);

/// The shortest time between two progress events of one job.
const EMIT_GAP: Duration = Duration::from_millis(150);

/// What a cancelled job reports as its error text inside this module.
pub const CANCELLED: &str = "cancelled";

/// The message when no `sftp` client sits beside `ssh`.
pub const NO_SFTP: &str = "File transfer needs the OpenSSH sftp client, and none was found \
    beside ssh.exe. Install the OpenSSH Client feature of Windows, then try again.";

// ---------------------------------------------------------------------------
// The wire shapes
// ---------------------------------------------------------------------------

/// What a job does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum XferKind {
    /// Copy local items to a remote folder.
    Upload,
    /// Copy remote items to a local folder.
    Download,
    /// Make one new folder inside a remote folder.
    Mkdir,
}

/// One job. The wire shape of the argument of `remote_xfer_start`, mirrored by `XferRequest` in
/// `src/remotexfer.ts`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XferRequest {
    pub kind: XferKind,
    /// The host arguments of the machine (the same list the remote reads use).
    pub host_args: Vec<String>,
    /// The local folder: the source of an upload, the target of a download. Absolute.
    pub local_dir: String,
    /// The remote folder: the target of an upload or mkdir, the source of a download. Absolute.
    pub remote_dir: String,
    /// The names inside the source folder. For `mkdir`: the one new folder name.
    pub names: Vec<String>,
}

/// One progress report. The wire shape of the `remote-xfer` event, mirrored by `XferEvent` in
/// `src/remotexfer.ts`. Exactly one event per job has `done` set. On that last event the counts
/// are only meaningful when there is no `error` and no `cancelled`; the frontend keeps its last
/// progress otherwise.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct XferEvent {
    pub id: u64,
    /// What happens now: a file, or a short phrase.
    pub file: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub files_done: usize,
    pub files_total: usize,
    pub done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub cancelled: bool,
    /// Items that were left out, in one sentence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

// ---------------------------------------------------------------------------
// The sftp program and its arguments
// ---------------------------------------------------------------------------

/// The `sftp` that sits beside an `ssh`: the same directory and the same suffix. The client and
/// the transfer are then one OpenSSH. Pure: it looks at no disk.
pub fn sftp_beside(ssh_path: &Path) -> Option<PathBuf> {
    let dir = ssh_path.parent()?;
    let name = match ssh_path.extension().and_then(|e| e.to_str()) {
        Some(ext) if !ext.is_empty() => format!("sftp.{ext}"),
        _ => "sftp".to_string(),
    };
    Some(dir.join(name))
}

/// The `sftp` to run: beside the resolved `ssh`, and only there. A `sftp` found on `PATH` could
/// be another OpenSSH than the `ssh` that the panes use.
fn resolve_sftp() -> Option<PathBuf> {
    let beside = sftp_beside(&resolve_ssh()?)?;
    beside.is_file().then_some(beside)
}

/// The `sftp` argument list for the host arguments of a machine (the list `sshProbeArgs`
/// builds): the fixed options, `-b -` (commands from stdin), the mapped options, and the
/// destination last. A closed mapping: `-p N` becomes `-P N`, `-l user` becomes `-o User=user`,
/// `-i`, `-J`, `-o` and `-F` pass through with their value, `-4`, `-6` and `-C` pass through.
/// Any other option is REFUSED with its letter, never dropped: a dropped `-L` or `-A` would
/// change what the connection does without a word.
pub fn sftp_host_args(host_args: &[String]) -> Result<Vec<String>, String> {
    check_host_words(host_args)?;
    let Some((dest, opts)) = host_args.split_last() else {
        return Err("no host arguments".to_string());
    };
    let mut out: Vec<String> = SFTP_OPTIONS.iter().map(|s| (*s).to_string()).collect();
    out.push("-b".to_string());
    out.push("-".to_string());
    let mut i = 0;
    while i < opts.len() {
        let word = opts[i].as_str();
        let Some(flag) = word.strip_prefix('-') else {
            return Err("a word that is not an option comes before the destination".to_string());
        };
        let mut chars = flag.chars();
        let Some(letter) = chars.next() else {
            return Err("a bare - in the host arguments".to_string());
        };
        let attached = chars.as_str();
        i += 1;
        match letter {
            '4' | '6' | 'C' if attached.is_empty() => out.push(word.to_string()),
            'p' | 'l' | 'i' | 'J' | 'o' | 'F' => {
                let value: &str = if attached.is_empty() {
                    let Some(next) = opts.get(i) else {
                        return Err(format!("the option -{letter} has no value"));
                    };
                    i += 1;
                    next.as_str()
                } else {
                    attached
                };
                match letter {
                    'p' => {
                        let port = value.parse::<u16>().ok().filter(|p| *p > 0);
                        if port.is_none() {
                            return Err("the port is not a number from 1 to 65535".to_string());
                        }
                        out.push("-P".to_string());
                        out.push(value.to_string());
                    }
                    'l' => {
                        if value.is_empty()
                            || value.starts_with('-')
                            || value.chars().any(char::is_whitespace)
                        {
                            return Err("the login name cannot be used for file transfer".to_string());
                        }
                        out.push("-o".to_string());
                        out.push(format!("User={value}"));
                    }
                    other => {
                        out.push(format!("-{other}"));
                        out.push(value.to_string());
                    }
                }
            }
            other => {
                return Err(format!(
                    "the ssh option -{other} of this machine cannot be used for file transfer"
                ));
            }
        }
    }
    if dest.is_empty()
        || dest.contains(':')
        || dest.contains('/')
        || dest.chars().any(char::is_whitespace)
    {
        return Err("the address of this machine cannot be used for file transfer".to_string());
    }
    out.push(dest.clone());
    Ok(out)
}

// ---------------------------------------------------------------------------
// Names and quoting
// ---------------------------------------------------------------------------

/// Whether `upper` (a name's part before the first dot, in upper case) is a Windows device
/// name. Windows treats `CON.txt` as the console, so the part after a dot does not matter.
fn is_device_name(upper: &str) -> bool {
    if matches!(upper, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let rest = upper.strip_prefix("COM").or_else(|| upper.strip_prefix("LPT"));
    match rest {
        Some(r) => {
            let mut chars = r.chars();
            match (chars.next(), chars.next()) {
                (Some(d), None) => d.is_ascii_digit() || matches!(d, '¹' | '²' | '³'),
                _ => false,
            }
        }
        None => false,
    }
}

/// Whether one name may become one segment of a LOCAL path. A hostile machine chooses these
/// names, so the rule is the strict one of Windows: no separator, no drive or stream colon, no
/// control character, none of `< > " | ? *`, not `.` or `..`, no trailing dot or space, and no
/// device name (with or without an extension).
pub fn check_remote_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("an empty name".to_string());
    }
    if name.len() > MAX_NAME_BYTES {
        return Err("a name that is too long".to_string());
    }
    if name == "." || name == ".." {
        return Err("a name that is a dot".to_string());
    }
    if let Some(c) = name
        .chars()
        .find(|c| c.is_control() || "/\\:<>\"|?*".contains(*c))
    {
        return Err(format!("a name with {c:?}"));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("a name that ends in a dot or a space".to_string());
    }
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    if is_device_name(&stem.to_ascii_uppercase()) {
        return Err("a name that Windows keeps for a device".to_string());
    }
    Ok(())
}

/// Whether `text` may go in a batch line: not empty, not too long, and free of every control
/// character (a line break would start a new command).
fn check_path_text(text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Err("an empty path".to_string());
    }
    if text.len() > MAX_PATH_BYTES {
        return Err("a path that is too long".to_string());
    }
    if let Some(c) = text.chars().find(|c| c.is_control()) {
        return Err(format!("a path with {c:?} cannot go in a transfer command"));
    }
    Ok(())
}

/// A path for one batch line, in the UNQUOTED form of the `sftp` word parser (`makeargv`):
/// a backslash goes before a space, `"`, `'`, `#` (which would start a comment), `\` and
/// `* ? [ { }`. The parser keeps the backslash before `* ? [ { } \` (the glob step of `get` and
/// `put` then reads the escaped character as itself, and the paths that are not globbed have it
/// stripped by `undo_glob_escape`) and drops it before any other character. So the one form
/// gives back exactly `text` for a source, a target and a folder, and a `"` or a `\` in a name
/// needs no refusal. A control character is refused: no path can start a new line.
pub fn sftp_arg(text: &str) -> Result<String, String> {
    check_path_text(text)?;
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if matches!(c, ' ' | '"' | '\'' | '#' | '\\' | '*' | '?' | '[' | '{' | '}') {
            out.push('\\');
        }
        out.push(c);
    }
    Ok(out)
}

/// Whether `name` may be the bare source name of a `put`. The first path of `put` is read as a
/// pattern by the `glob` of this PC, and the Windows port of that could not be read, so a name
/// with `* ? [ ] { }` is left out instead of trusted to an escape: it is skipped and counted.
pub fn check_upload_leaf(name: &str) -> Result<(), String> {
    check_path_text(name)?;
    if let Some(c) = name.chars().find(|c| "*?[]{}".contains(*c)) {
        return Err(format!("sftp could read {c:?} in a file name as a pattern"));
    }
    Ok(())
}

/// Join a folder and a path below it, with `/`.
pub fn remote_join(base: &str, rel: &str) -> String {
    if rel.is_empty() {
        base.to_string()
    } else if base.ends_with('/') {
        format!("{base}{rel}")
    } else {
        format!("{base}/{rel}")
    }
}

/// The local folder `base` plus the `/`-separated `rel`, in the spelling `sftp` takes: UTF-8,
/// with `/` as the separator.
fn local_arg(base: &Path, rel: &str) -> Result<String, String> {
    let text = base
        .to_str()
        .ok_or_else(|| "a local folder whose name is not text".to_string())?;
    let mut out = text.replace('\\', "/");
    if !rel.is_empty() {
        if !out.ends_with('/') {
            out.push('/');
        }
        out.push_str(rel);
    }
    // `put`, `get` and `lcd` read a word that starts with `-` as a flag.
    if out.starts_with('-') {
        return Err("a local folder whose path starts with a dash".to_string());
    }
    Ok(out)
}

/// Where the remote path `rel` lands below the local folder `base`. Every segment is checked
/// ([`check_remote_name`]), and the result must be `base` plus exactly those segments, each a
/// plain name. A failed assertion is an error, never a path.
pub fn local_destination(base: &Path, rel: &str) -> Result<PathBuf, String> {
    let mut out = base.to_path_buf();
    let mut count = 0usize;
    for seg in rel.split('/') {
        check_remote_name(seg)?;
        out.push(seg);
        count += 1;
    }
    let Ok(tail) = out.strip_prefix(base) else {
        return Err("a path that does not stay in the chosen folder".to_string());
    };
    let parts: Vec<Component> = tail.components().collect();
    if parts.len() != count || !parts.iter().all(|p| matches!(p, Component::Normal(_))) {
        return Err("a path that does not stay in the chosen folder".to_string());
    }
    Ok(out)
}

/// Whether `name` is one plain local name: no separator, not a dot, no control character.
fn check_local_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." {
        return Err("a bad name in the selection".to_string());
    }
    if name.chars().any(|c| c.is_control() || c == '/' || c == '\\') {
        return Err("a name with a separator or a control character in the selection".to_string());
    }
    Ok(())
}

/// Whether `dir` is an absolute remote folder that can go in a command.
fn check_remote_dir(dir: &str) -> Result<(), String> {
    if !dir.starts_with('/') {
        return Err("the remote folder is not an absolute path".to_string());
    }
    check_path_text(dir)
}

// ---------------------------------------------------------------------------
// The plan: what goes where
// ---------------------------------------------------------------------------

/// One folder or file of a tree, with its path below the selected folder (`/`-separated).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub rel: String,
    pub is_dir: bool,
    pub size: u64,
}

/// One line of the batch. `file` is the index of the file it moves, `label` what the human
/// reads when the command runs or fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cmd {
    pub text: String,
    pub file: Option<usize>,
    pub label: String,
}

/// One file the batch moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanFile {
    pub rel: String,
    pub size: u64,
    /// The local path: the source of an upload, the file being written by a download.
    pub local: PathBuf,
}

/// The commands of a job, the files they move, and what was left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub commands: Vec<Cmd>,
    pub files: Vec<PlanFile>,
    /// Local folders a download makes before the batch runs.
    pub make_dirs: Vec<PathBuf>,
    /// The paths that were left out, with the reason of the first.
    pub skipped: Vec<String>,
    pub total_bytes: u64,
}

impl Plan {
    /// The batch text: one command per line, each ending in a line break.
    pub fn batch_text(&self) -> String {
        let mut out = String::new();
        for c in &self.commands {
            out.push_str(&c.text);
            out.push('\n');
        }
        out
    }
}

/// The parent of a `/`-separated path and its last segment.
fn split_rel(rel: &str) -> (&str, &str) {
    match rel.rfind('/') {
        Some(i) => (&rel[..i], &rel[i + 1..]),
        None => ("", rel),
    }
}

/// Add the `lcd` that moves this PC's side into `parent`, once per folder. Only an upload needs
/// it: `lcd` is not read as a pattern, and the source of the `put` is then a bare `./name`.
fn enter_local_folder(
    plan: &mut Plan,
    cwd: &mut Option<String>,
    parent: &str,
    local_dir: &Path,
) -> Result<(), String> {
    if cwd.as_deref() == Some(parent) {
        return Ok(());
    }
    let local = sftp_arg(&local_arg(local_dir, parent)?)?;
    let shown = if parent.is_empty() { "the source folder".to_string() } else { parent.to_string() };
    plan.commands.push(Cmd {
        text: format!("lcd {local}"),
        file: None,
        label: shown,
    });
    *cwd = Some(parent.to_string());
    Ok(())
}

/// The batch of an upload. `entries` list each folder before what it holds. An entry whose
/// name cannot go in a command is left out and named in `skipped`, together with everything
/// below it. Each file is `put ./name <absolute remote path>` after an `lcd` to its folder, so
/// the remote path is never joined to a working folder by `sftp`.
pub fn plan_upload(local_dir: &Path, remote_dir: &str, entries: &[TreeEntry]) -> Result<Plan, String> {
    check_remote_dir(remote_dir)?;
    let mut plan = Plan::default();
    let mut cwd: Option<String> = None;
    for e in entries {
        let (parent, leaf) = split_rel(&e.rel);
        let segments_ok = e.rel.split('/').all(|s| check_path_text(s).is_ok());
        let leaf_ok = e.is_dir || check_upload_leaf(leaf).is_ok();
        if !segments_ok || !leaf_ok {
            plan.skipped.push(e.rel.clone());
            continue;
        }
        let Ok(target) = sftp_arg(&remote_join(remote_dir, &e.rel)) else {
            plan.skipped.push(e.rel.clone());
            continue;
        };
        if e.is_dir {
            // A leading `-` lets the batch go on when the folder exists already. A folder that
            // cannot be made fails the `put` into it, with its own message.
            plan.commands.push(Cmd {
                text: format!("-mkdir {target}"),
                file: None,
                label: format!("creating the folder {}", e.rel),
            });
            continue;
        }
        let Ok(source) = sftp_arg(&format!("./{leaf}")) else {
            plan.skipped.push(e.rel.clone());
            continue;
        };
        if enter_local_folder(&mut plan, &mut cwd, parent, local_dir).is_err() {
            plan.skipped.push(e.rel.clone());
            continue;
        }
        let mut local = local_dir.to_path_buf();
        for seg in e.rel.split('/') {
            local.push(seg);
        }
        plan.commands.push(Cmd {
            text: format!("put {source} {target}"),
            file: Some(plan.files.len()),
            label: e.rel.clone(),
        });
        plan.total_bytes += e.size;
        plan.files.push(PlanFile {
            rel: e.rel.clone(),
            size: e.size,
            local,
        });
    }
    Ok(plan)
}

/// The batch of a download, from the listing of the machine, which is trusted for nothing but
/// names. `selected` are the names the human chose; a row whose first segment is not exactly one
/// of them is left out, so the machine cannot add files elsewhere under the chosen folder. A name
/// that cannot become a local path ([`check_remote_name`]) and a second name that Windows would
/// store as the same file are left out too. Every left-out path is named in `skipped`.
///
/// The local folders (`make_dirs`, shallowest first) come from each file's own segments and from
/// the folder rows that passed the same checks, never from the folder rows alone. Each file is
/// `get <absolute remote path> <absolute local path>`: both sides are absolute, so `sftp` joins
/// nothing to a working folder and no word starts with `-`.
pub fn plan_download(
    local_dir: &Path,
    remote_dir: &str,
    selected: &[String],
    entries: &[TreeEntry],
) -> Result<Plan, String> {
    check_remote_dir(remote_dir)?;
    let mut plan = Plan::default();
    let mut seen: HashSet<String> = HashSet::new();
    let mut dirs: Vec<String> = Vec::new();
    let mut dir_seen: HashSet<String> = HashSet::new();
    let mut want_dir = |rel: &str, dirs: &mut Vec<String>| {
        if dir_seen.insert(rel.to_lowercase()) {
            dirs.push(rel.to_string());
        }
    };
    for e in entries {
        let first = e.rel.split('/').next().unwrap_or("");
        let local = match local_destination(local_dir, &e.rel) {
            Ok(p) if selected.iter().any(|n| n == first) => p,
            _ => {
                plan.skipped.push(e.rel.clone());
                continue;
            }
        };
        if !seen.insert(e.rel.to_lowercase()) {
            plan.skipped.push(e.rel.clone());
            continue;
        }
        if e.is_dir {
            want_dir(&e.rel, &mut dirs);
            continue;
        }
        let (Ok(source), Ok(target)) = (
            sftp_arg(&remote_join(remote_dir, &e.rel)),
            local_arg(local_dir, &e.rel).and_then(|t| sftp_arg(&t)),
        ) else {
            plan.skipped.push(e.rel.clone());
            continue;
        };
        // Every folder above the file, from the file's own segments.
        let mut at = 0;
        while let Some(i) = e.rel[at..].find('/') {
            at += i;
            want_dir(&e.rel[..at], &mut dirs);
            at += 1;
        }
        plan.commands.push(Cmd {
            text: format!("get {source} {target}"),
            file: Some(plan.files.len()),
            label: e.rel.clone(),
        });
        plan.total_bytes += e.size;
        plan.files.push(PlanFile {
            rel: e.rel.clone(),
            size: e.size,
            local,
        });
    }
    dirs.sort_by_key(|d| (d.matches('/').count(), d.clone()));
    for d in &dirs {
        plan.make_dirs.push(local_destination(local_dir, d)?);
    }
    Ok(plan)
}

/// Make the local folders of a download and check what the files will be written through. Every
/// folder in `make_dirs` (shallowest first, so every folder between the chosen one and a file is
/// covered) must be a real folder or not exist: a link or a junction fails the job, and so does a
/// file in the way. A file's own place must hold nothing or a plain file: a link or a folder
/// there fails the job. The listing of the machine chooses these paths, so none of it is taken
/// on trust.
pub fn prepare_download_targets(plan: &Plan) -> Result<(), String> {
    for dir in &plan.make_dirs {
        ensure_local_dir(dir)?;
    }
    for file in &plan.files {
        match std::fs::symlink_metadata(&file.local) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(format!("a link is in the way of {}", file.rel));
            }
            Ok(m) if m.is_dir() => return Err(format!("a folder is in the way of {}", file.rel)),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot read {}: {e}", file.rel)),
        }
    }
    Ok(())
}

/// The batch that makes one folder inside `remote_dir`. Not a probe op: the probe stays
/// read-only. A name that exists already fails the job, with the message of `sftp`.
pub fn plan_mkdir(remote_dir: &str, name: &str) -> Result<Plan, String> {
    check_remote_dir(remote_dir)?;
    check_local_name(name)?;
    let target = sftp_arg(&remote_join(remote_dir, name))?;
    Ok(Plan {
        commands: vec![Cmd {
            text: format!("mkdir {target}"),
            file: None,
            label: format!("creating the folder {name}"),
        }],
        ..Plan::default()
    })
}

/// A sentence about what was left out, or none.
pub fn skip_note(skipped: &[String], extra: usize) -> Option<String> {
    let total = skipped.len() + extra;
    if total == 0 {
        return None;
    }
    let shown: Vec<&str> = skipped.iter().take(3).map(String::as_str).collect();
    if shown.is_empty() {
        return Some(format!(
            "Left out {total} item(s): links and special files are not copied."
        ));
    }
    let more = total - shown.len();
    let mut text = format!("Left out {total} item(s) that cannot be copied: {}", shown.join(", "));
    if more > 0 {
        text.push_str(&format!(" and {more} more"));
    }
    text.push('.');
    // The names are foreign text: fold them into one paragraph with no control character.
    Some(one_paragraph(&text, MAX_REASON_CHARS))
}

// ---------------------------------------------------------------------------
// Walking the local selection
// ---------------------------------------------------------------------------

/// What an upload found on this PC.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Walk {
    pub entries: Vec<TreeEntry>,
    /// Links, junctions, special files and names that are not text: not copied.
    pub skipped: usize,
}

/// Walk the selected names inside `base`, folders before their contents. A link or a junction is
/// not followed and not copied. The walk is bounded by [`MAX_FILES`] and [`MAX_DEPTH`]: a larger
/// selection is refused, not cut. `cancel` ends it with [`CANCELLED`].
pub fn walk_local(base: &Path, names: &[String], cancel: &AtomicBool) -> Result<Walk, String> {
    let mut walk = Walk::default();
    for name in names {
        check_local_name(name)?;
        visit(&base.join(name), name, 1, &mut walk, cancel)?;
    }
    Ok(walk)
}

fn visit(path: &Path, rel: &str, depth: usize, walk: &mut Walk, cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::SeqCst) {
        return Err(CANCELLED.to_string());
    }
    if depth > MAX_DEPTH {
        return Err(format!("a folder tree deeper than {MAX_DEPTH} levels"));
    }
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("cannot read {rel}: {e}"))?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        walk.skipped += 1;
        return Ok(());
    }
    if walk.entries.len() >= MAX_FILES {
        return Err(too_many());
    }
    if kind.is_dir() {
        walk.entries.push(TreeEntry {
            rel: rel.to_string(),
            is_dir: true,
            size: 0,
        });
        let mut kids: Vec<String> = Vec::new();
        let listing = std::fs::read_dir(path).map_err(|e| format!("cannot read {rel}: {e}"))?;
        for kid in listing.flatten() {
            match kid.file_name().into_string() {
                Ok(name) => kids.push(name),
                Err(_) => walk.skipped += 1,
            }
        }
        kids.sort();
        for kid in kids {
            visit(&path.join(&kid), &format!("{rel}/{kid}"), depth + 1, walk, cancel)?;
        }
    } else if kind.is_file() {
        walk.entries.push(TreeEntry {
            rel: rel.to_string(),
            is_dir: false,
            size: meta.len(),
        });
    } else {
        walk.skipped += 1;
    }
    Ok(())
}

fn too_many() -> String {
    format!("The selection holds more than {MAX_FILES} items. Select less, or copy it in parts.")
}

/// Make the local folder `path`, or accept one that exists. A link in its place is refused:
/// the files would go to wherever the link points.
fn ensure_local_dir(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            Err("a link is in the way of a local folder".to_string())
        }
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err("a file is in the way of a local folder".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(path).map_err(|e| format!("cannot make a local folder: {e}"))
        }
        Err(e) => Err(format!("cannot read a local folder: {e}")),
    }
}

// ---------------------------------------------------------------------------
// The listing of a download
// ---------------------------------------------------------------------------

/// The listing script. One line of `sh` text, a constant, with no single quote (it sits inside
/// `'...'`) and no line break. It reads the folder from the first line of stdin and one name per
/// further line, and prints `D TAB 0 TAB path` per folder and `F TAB size TAB path` per file,
/// the path below the folder. It lists no link and no name with a control character, and at
/// most `MAX_FILES + 1` rows. A name is only ever data: it is read, quoted, and never run.
const ENUM_LINES: &[&str] = &[
    r#"IFS= read -r base || exit 3;"#,
    r#"case $base in /*) ;; *) exit 3;; esac;"#,
    r#"cd -- "$base" 2>/dev/null || exit 4;"#,
    r#"while IFS= read -r n; do"#,
    r#"case $n in ""|.|..|*/*|*[[:cntrl:]]*) continue;; esac;"#,
    r#"if [ -L "./$n" ]; then continue; fi;"#,
    r#"find "./$n" ! -type l \( -type d -o -type f \) -print 2>/dev/null | while IFS= read -r f; do"#,
    r#"case $f in *[[:cntrl:]]*) continue;; esac;"#,
    r#"if [ -d "$f" ]; then printf "D\t0\t%s\n" "${f#./}"; else"#,
    r#"s=$(stat -c %s -- "$f" 2>/dev/null || stat -f %z -- "$f" 2>/dev/null) || continue;"#,
    r#"case $s in ""|*[!0-9]*) continue;; esac;"#,
    r#"printf "F\t%s\t%s\n" "$s" "${f#./}"; fi; done; done | head -n 5001"#,
];

/// The listing script as one line of text.
pub fn enum_script() -> String {
    ENUM_LINES.join(" ")
}

/// The far command of the listing: one `sh` that runs [`enum_script`]. A constant.
pub fn enum_command() -> String {
    format!("exec sh -c '{}'", enum_script())
}

/// The full `ssh` argument list of the listing: the options that stop a prompt, the host
/// arguments, `--` and the far command.
pub fn enum_args(host_args: &[String]) -> Result<Vec<String>, String> {
    check_host_words(host_args)?;
    let mut out: Vec<String> = PROBE_OPTIONS.iter().map(|s| (*s).to_string()).collect();
    out.extend(host_args.iter().cloned());
    out.push("--".to_string());
    out.push(enum_command());
    Ok(out)
}

/// One row of the listing. The path must be non-empty and the size must be digits. Nothing else
/// is checked here: [`plan_download`] checks every name before it becomes a local path.
pub fn parse_enum_line(line: &str) -> Option<TreeEntry> {
    let mut parts = line.splitn(3, '\t');
    let kind = parts.next()?;
    let size = parts.next()?;
    let rel = parts.next()?;
    if rel.is_empty() || !size.bytes().all(|b| b.is_ascii_digit()) || size.is_empty() {
        return None;
    }
    let size: u64 = size.parse().ok()?;
    match kind {
        "D" => Some(TreeEntry { rel: rel.to_string(), is_dir: true, size: 0 }),
        "F" => Some(TreeEntry { rel: rel.to_string(), is_dir: false, size }),
        _ => None,
    }
}

/// Run `program args…` as the listing child: feed it `input`, read its rows, bound the wait.
/// The seam a test drives with a stand-in program. Returns the parsed rows. Never more than
/// [`MAX_FILES`]: past that the selection is refused.
pub fn enumerate_with(
    program: &Path,
    args: &[String],
    env: &[(String, String)],
    input: String,
    cancel: &AtomicBool,
    deadline: Duration,
) -> Result<Vec<TreeEntry>, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_console(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("could not start ssh: {e}"))?;
    let job = enrol(&child);
    let (Some(mut stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        release(job);
        let _ = child.kill();
        let _ = child.wait();
        return Err("could not open the pipes of ssh".to_string());
    };
    // The writer owns stdin: it closes the pipe when it ends, which is the end of the input.
    std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
        let _ = stdin.flush();
    });
    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stdout);
        while let Ok(Some(line)) = read_bounded_line(&mut reader, LINE_BYTES) {
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });
    let (err_tx, err_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || drain_tail(stderr, 2048, err_tx));

    let started = Instant::now();
    let mut lines: Vec<String> = Vec::new();
    let ended: Result<(), String> = loop {
        if cancel.load(Ordering::SeqCst) {
            break Err(CANCELLED.to_string());
        }
        if started.elapsed() >= deadline {
            break Err("The machine did not list the files in time.".to_string());
        }
        match line_rx.recv_timeout(POLL) {
            Ok(line) => {
                if lines.len() > MAX_FILES {
                    break Err(too_many());
                }
                lines.push(line);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
        }
    };
    if let Err(e) = ended {
        release(job);
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    let status = wait_or_kill(&mut child, Duration::from_secs(3));
    release(job);
    let tail = err_rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    match status.and_then(|s| s.code()) {
        Some(3) => Err("The machine refused the folder.".to_string()),
        Some(4) => Err("The folder is not available on the machine.".to_string()),
        Some(0) => Ok(lines.iter().filter_map(|l| parse_enum_line(l)).collect()),
        _ => {
            let reason = one_paragraph(&last_lines(&tail, 3), MAX_REASON_CHARS);
            if reason.is_empty() {
                Err("The machine did not list the files.".to_string())
            } else {
                Err(format!("The machine did not list the files: {reason}"))
            }
        }
    }
}

/// Wait for a child that should be ending, at most `grace`; kill it after that.
fn wait_or_kill(child: &mut Child, grace: Duration) -> Option<ExitStatus> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if started.elapsed() < grace => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Progress and errors
// ---------------------------------------------------------------------------

/// What the echo count says about a batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// Files that are finished.
    pub files_done: usize,
    /// The bytes of those files.
    pub bytes_done: u64,
    /// The file that is moving now, if the running command moves one.
    pub current: Option<usize>,
}

/// The state of a batch after `echoed` commands have started. `sftp` echoes a command before it
/// runs it, and stops at the first failure, so every command before the last echoed one is done.
pub fn progress_at(plan: &Plan, echoed: usize) -> Progress {
    let started = echoed.min(plan.commands.len());
    let finished = started.saturating_sub(1);
    let mut files_done = 0;
    let mut bytes_done = 0u64;
    for c in &plan.commands[..finished] {
        if let Some(i) = c.file {
            files_done += 1;
            bytes_done += plan.files[i].size;
        }
    }
    let current = if started == 0 { None } else { plan.commands[started - 1].file };
    Progress { files_done, bytes_done, current }
}

/// The last `n` non-empty lines of `text`, joined by a space.
fn last_lines(text: &str, n: usize) -> String {
    let mut all: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let start = all.len().saturating_sub(n);
    all.split_off(start).join(" ")
}

/// `text` as one paragraph: white space folded to single spaces, control characters dropped, cut
/// to `max` characters with an ellipsis. `sftp`'s words are foreign text; this is how they reach
/// a message.
pub fn one_paragraph(text: &str, max: usize) -> String {
    let folded = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean: String = folded.chars().filter(|c| !c.is_control()).collect();
    if clean.chars().count() <= max {
        return clean;
    }
    let mut cut: String = clean.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// The error of a batch that ended in failure: the label of the command that was running, then
/// the end of what `sftp` wrote to stderr. One paragraph.
pub fn failure_text(plan: &Plan, echoed: usize, stderr: &str, code: Option<i32>) -> String {
    let reason = one_paragraph(&last_lines(stderr, 3), MAX_REASON_CHARS);
    let reason = if !reason.is_empty() {
        reason
    } else {
        match code {
            Some(c) => format!("sftp ended with code {c}"),
            None => "sftp ended without a code".to_string(),
        }
    };
    match echoed.checked_sub(1).and_then(|i| plan.commands.get(i)) {
        Some(c) => format!("{}: {reason}", c.label),
        None => reason,
    }
}

// ---------------------------------------------------------------------------
// Running one batch
// ---------------------------------------------------------------------------

/// How a batch ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchEnd {
    Done,
    Cancelled,
    Failed(String),
}

/// What the watch of a download saw of one planned local file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileMark {
    len: u64,
    modified: Option<SystemTime>,
}

fn mark_of(path: &Path) -> Option<FileMark> {
    std::fs::metadata(path).ok().map(|m| FileMark {
        len: m.len(),
        modified: m.modified().ok(),
    })
}

/// The progress of a download, read from the disk and not from the echo of `sftp`. On the Windows
/// C runtime a pipe gets full buffering, so the echo of a command may reach the app only when
/// `sftp` ends. The planned files are written one after the other, so the watch keeps a cursor
/// at the first file that is not finished and looks at that one (and the next) on each tick.
///
/// A file counts as written only once it differs from what it was before the job started (its
/// length or its time): a file the human is replacing holds its OLD bytes until `sftp` opens it,
/// and those must not read as progress. A file is finished when it was written and holds its
/// listed size, or when the next file has been started.
#[derive(Debug)]
pub struct DownloadWatch {
    baseline: Vec<Option<FileMark>>,
    cursor: usize,
    bytes_before: u64,
}

impl DownloadWatch {
    /// Take the baseline. Call it before the job starts.
    pub fn new(plan: &Plan) -> DownloadWatch {
        DownloadWatch {
            baseline: plan.files.iter().map(|f| mark_of(&f.local)).collect(),
            cursor: 0,
            bytes_before: 0,
        }
    }

    fn written(&self, plan: &Plan, i: usize) -> Option<FileMark> {
        let now = mark_of(&plan.files[i].local)?;
        match self.baseline[i] {
            Some(before) if before == now => None,
            _ => Some(now),
        }
    }

    /// One look at the disk. `current` is the file being written; the bytes include its part.
    pub fn look(&mut self, plan: &Plan) -> Progress {
        let n = plan.files.len();
        let mut in_file = 0u64;
        while self.cursor < n {
            let size = plan.files[self.cursor].size;
            let mine = self.written(plan, self.cursor);
            let finished = mine.is_some_and(|m| m.len >= size);
            let next_started = self.cursor + 1 < n && self.written(plan, self.cursor + 1).is_some();
            if finished || next_started {
                self.bytes_before += size;
                self.cursor += 1;
                continue;
            }
            in_file = mine.map_or(0, |m| m.len.min(size));
            break;
        }
        Progress {
            files_done: self.cursor,
            bytes_done: self.bytes_before + in_file,
            current: if self.cursor < n { Some(self.cursor) } else { None },
        }
    }
}

fn spawn_echo_reader(stdout: ChildStdout, echoed: Arc<AtomicUsize>) -> mpsc::Receiver<()> {
    let (tx, rx) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stdout);
        while let Ok(Some(line)) = read_bounded_line(&mut reader, LINE_BYTES) {
            if line.starts_with(ECHO_PREFIX) {
                echoed.fetch_add(1, Ordering::SeqCst);
            }
        }
        let _ = tx.send(());
    });
    rx
}

fn progress_event(id: u64, plan: &Plan, p: Progress, label: String) -> XferEvent {
    XferEvent {
        id,
        file: label,
        bytes_done: p.bytes_done,
        bytes_total: plan.total_bytes,
        files_done: p.files_done,
        files_total: plan.files.len(),
        done: false,
        error: None,
        cancelled: false,
        note: None,
    }
}

/// The label of the command the echo count says is running, or none.
fn echo_label(plan: &Plan, echoed: usize) -> String {
    echoed
        .checked_sub(1)
        .and_then(|i| plan.commands.get(i))
        .map(|c| c.label.clone())
        .unwrap_or_default()
}

/// Run `program args…` with the batch of `plan` on its stdin and report progress until it ends.
/// `poll_local` (a download) reads the progress off the disk with a [`DownloadWatch`] and does
/// not wait for the echo; an upload reads it from the echo count. The child runs in a
/// kill-on-close job, so closing the app or cancelling never leaves it running.
pub fn run_batch(
    id: u64,
    program: &Path,
    args: &[String],
    env: &[(String, String)],
    plan: &Plan,
    poll_local: bool,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(XferEvent),
) -> BatchEnd {
    // The baseline of the watch is taken before the child can touch a file.
    let mut watch = if poll_local { Some(DownloadWatch::new(plan)) } else { None };
    let mut cmd = Command::new(program);
    cmd.args(args)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_console(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return BatchEnd::Failed(format!("could not start sftp: {e}")),
    };
    let job = enrol(&child);
    let (Some(mut stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        release(job);
        let _ = child.kill();
        let _ = child.wait();
        return BatchEnd::Failed("could not open the pipes of sftp".to_string());
    };
    let batch = plan.batch_text();
    // The writer owns stdin. Its end closes the pipe, which ends the batch for sftp.
    std::thread::spawn(move || {
        let _ = stdin.write_all(batch.as_bytes());
        let _ = stdin.flush();
    });
    let echoed = Arc::new(AtomicUsize::new(0));
    let reader_done = spawn_echo_reader(stdout, Arc::clone(&echoed));
    let (err_tx, err_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || drain_tail(stderr, 2048, err_tx));

    let mut last_sent: Option<XferEvent> = None;
    let mut last_at: Option<Instant> = None;
    let status = loop {
        if cancel.load(Ordering::SeqCst) {
            release(job);
            let _ = child.kill();
            let _ = child.wait();
            return BatchEnd::Cancelled;
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                release(job);
                let _ = child.kill();
                let _ = child.wait();
                return BatchEnd::Failed(format!("could not watch sftp: {e}"));
            }
        }
        let due = last_at.map_or(true, |t| t.elapsed() >= EMIT_GAP);
        if due {
            let ev = match watch.as_mut() {
                Some(w) => {
                    let p = w.look(plan);
                    let label = p.current.map(|i| plan.files[i].rel.clone()).unwrap_or_default();
                    progress_event(id, plan, p, label)
                }
                None => {
                    let n = echoed.load(Ordering::SeqCst);
                    progress_event(id, plan, progress_at(plan, n), echo_label(plan, n))
                }
            };
            if last_sent.as_ref() != Some(&ev) {
                emit(ev.clone());
                last_sent = Some(ev);
                last_at = Some(Instant::now());
            }
        }
        std::thread::sleep(POLL);
    };
    // The tree dies here, before anything waits on a reader (a jump host's ssh may hold a pipe).
    release(job);
    let _ = reader_done.recv_timeout(Duration::from_secs(2));
    let tail = err_rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    if status.success() {
        BatchEnd::Done
    } else {
        BatchEnd::Failed(failure_text(plan, echoed.load(Ordering::SeqCst), &tail, status.code()))
    }
}

// ---------------------------------------------------------------------------
// One job
// ---------------------------------------------------------------------------

/// The two programs a job may run.
#[derive(Debug, Clone)]
pub struct Tools {
    pub sftp: PathBuf,
    pub ssh: PathBuf,
}

/// What a finished job reports.
struct Finished {
    files: usize,
    bytes: u64,
    note: Option<String>,
}

fn phase_event(id: u64, file: &str) -> XferEvent {
    XferEvent {
        id,
        file: file.to_string(),
        bytes_done: 0,
        bytes_total: 0,
        files_done: 0,
        files_total: 0,
        done: false,
        error: None,
        cancelled: false,
        note: None,
    }
}

fn run_job_inner(
    id: u64,
    req: &XferRequest,
    tools: &Tools,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(XferEvent),
) -> Result<Finished, String> {
    let sftp_args = sftp_host_args(&req.host_args)?;
    if req.names.is_empty() || req.names.len() > MAX_SELECTION {
        return Err(format!("Select from 1 to {MAX_SELECTION} items."));
    }
    check_remote_dir(&req.remote_dir)?;
    let local = PathBuf::from(&req.local_dir);
    let (plan, note_extra, poll_local) = match req.kind {
        XferKind::Mkdir => {
            if req.names.len() != 1 {
                return Err("A new folder needs exactly one name.".to_string());
            }
            (plan_mkdir(&req.remote_dir, &req.names[0])?, 0, false)
        }
        XferKind::Upload => {
            if !local.is_absolute() || !local.is_dir() {
                return Err("The local folder is not available.".to_string());
            }
            emit(phase_event(id, "Reading the local files"));
            let walk = walk_local(&local, &req.names, cancel)?;
            (plan_upload(&local, &req.remote_dir, &walk.entries)?, walk.skipped, false)
        }
        XferKind::Download => {
            if !local.is_absolute() || !local.is_dir() {
                return Err("The local folder is not available.".to_string());
            }
            emit(phase_event(id, "Listing the files on the machine"));
            let mut input = String::new();
            input.push_str(&req.remote_dir);
            input.push('\n');
            for name in &req.names {
                check_local_name(name)?;
                input.push_str(name);
                input.push('\n');
            }
            let rows = enumerate_with(
                &tools.ssh,
                &enum_args(&req.host_args)?,
                &[],
                input,
                cancel,
                ENUM_DEADLINE,
            )?;
            let plan = plan_download(&local, &req.remote_dir, &req.names, &rows)?;
            prepare_download_targets(&plan)?;
            (plan, 0, true)
        }
    };
    let note = skip_note(&plan.skipped, note_extra);
    if plan.commands.is_empty() {
        return Ok(Finished {
            files: 0,
            bytes: 0,
            note: note.or_else(|| Some("There was nothing to copy.".to_string())),
        });
    }
    match run_batch(id, &tools.sftp, &sftp_args, &[], &plan, poll_local, cancel, emit) {
        BatchEnd::Done => Ok(Finished {
            files: plan.files.len(),
            bytes: plan.total_bytes,
            note,
        }),
        BatchEnd::Cancelled => Err(CANCELLED.to_string()),
        BatchEnd::Failed(message) => Err(message),
    }
}

/// Run one job to its end and emit exactly one terminal event (`done` set), after any number of
/// progress events. Blocks; the command runs it on its own thread.
pub fn run_job(
    id: u64,
    req: &XferRequest,
    tools: &Tools,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(XferEvent),
) {
    let mut last = phase_event(id, "");
    last.done = true;
    match run_job_inner(id, req, tools, cancel, emit) {
        Ok(f) => {
            last.bytes_done = f.bytes;
            last.bytes_total = f.bytes;
            last.files_done = f.files;
            last.files_total = f.files;
            last.note = f.note;
        }
        Err(e) if e == CANCELLED => last.cancelled = true,
        Err(e) => last.error = Some(one_paragraph(&e, MAX_REASON_CHARS * 2)),
    }
    emit(last);
}

// ---------------------------------------------------------------------------
// The registry and the commands
// ---------------------------------------------------------------------------

/// The running jobs of the app, each with its cancel flag. Managed state, like `ProbeManager`.
/// The lock is held for a map access only, never across a wait.
#[derive(Default)]
pub struct XferRegistry {
    jobs: Mutex<HashMap<u64, Arc<AtomicBool>>>,
}

impl XferRegistry {
    /// Register job `id` and hand back its cancel flag. An id in use is refused.
    pub fn begin(&self, id: u64) -> Result<Arc<AtomicBool>, String> {
        let mut jobs = self.jobs.lock_safe();
        if jobs.contains_key(&id) {
            return Err("That transfer number is in use.".to_string());
        }
        let flag = Arc::new(AtomicBool::new(false));
        jobs.insert(id, Arc::clone(&flag));
        Ok(flag)
    }

    /// Ask job `id` to stop. No effect once it has ended.
    pub fn cancel(&self, id: u64) {
        if let Some(flag) = self.jobs.lock_safe().get(&id) {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Forget job `id` once its worker has ended.
    pub fn end(&self, id: u64) {
        self.jobs.lock_safe().remove(&id);
    }

    /// Ask every job to stop. Called where the app ends its panes.
    pub fn cancel_all(&self) {
        for flag in self.jobs.lock_safe().values() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// How many jobs are running.
    pub fn len(&self) -> usize {
        self.jobs.lock_safe().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Refuse a request that cannot run, find the two programs, register the job and start its
/// worker. Returns at once; the job streams on [`EVENT`].
fn start(app: tauri::AppHandle, id: u64, request: XferRequest) -> Result<(), String> {
    sftp_host_args(&request.host_args)?;
    let sftp = resolve_sftp().ok_or_else(|| NO_SFTP.to_string())?;
    let ssh = resolve_ssh().ok_or_else(|| NO_SFTP.to_string())?;
    let cancel = {
        let Some(registry) = app.try_state::<XferRegistry>() else {
            return Err("The transfer service is not available.".to_string());
        };
        registry.begin(id)?
    };
    let tools = Tools { sftp, ssh };
    std::thread::spawn(move || {
        let mut emit = |event: XferEvent| {
            // A failed emit means the window is gone: nobody is left to tell.
            let _ = app.emit(EVENT, event);
        };
        run_job(id, &request, &tools, &cancel, &mut emit);
        if let Some(registry) = app.try_state::<XferRegistry>() {
            registry.end(id);
        }
    });
    Ok(())
}

/// Start a transfer job (#3962): an upload, a download or a new remote folder. Returns at once.
/// The job streams `remote-xfer` events tagged with `id` (a number the frontend chooses) and
/// ends with one event that has `done` set. A request that cannot run is refused here, with a
/// one-paragraph message.
///
/// The host arguments reach `sftp` and `ssh` (a mapped, closed subset: see [`sftp_host_args`]),
/// so `-o ProxyCommand=…` runs a LOCAL command, the posture of `ssh_test_connection`. The
/// webview is trusted, and the command is disabled on the remote-engine roster.
///
/// Off-thread (`crate::blocking::run_blocking`) and **never sync**: it resolves two programs and
/// spawns the worker. The body is a one-line delegate. No panic path: every failure is a message.
///
/// **Reentrancy.** Jobs share no state but the registry map, held for one access at a time. Two
/// jobs on one machine are two `sftp` children.
#[tauri::command]
pub async fn remote_xfer_start(
    app: tauri::AppHandle,
    id: u64,
    request: XferRequest,
) -> Result<(), String> {
    crate::blocking::run_blocking(move || {
        let outcome = start(app, id, request);
        crate::obs::breadcrumb(
            "remote-xfer",
            if outcome.is_ok() { "start=ok" } else { "start=refused" },
        );
        outcome
    })
    .await
}

/// Stop transfer job `id` (#3962). Idempotent: a job that has ended is not found, which is fine.
///
/// Off-thread, never sync, no panic path. **Reentrancy.** One flag store under the map lock.
#[tauri::command]
pub async fn remote_xfer_cancel(app: tauri::AppHandle, id: u64) {
    crate::blocking::run_blocking(move || {
        if let Some(registry) = app.try_state::<XferRegistry>() {
            registry.cancel(id);
        }
    })
    .await
}

/// The home folder of this PC (#3962), or none: where the local panel of the transfer view
/// starts when it has no folder of its own for a machine yet.
///
/// Off-thread, never sync, no panic path. **Reentrancy.** A pure read of the environment.
#[tauri::command]
pub async fn remote_xfer_home() -> Option<String> {
    crate::blocking::run_blocking(|| {
        dirs::home_dir().map(|p| p.to_string_lossy().into_owned())
    })
    .await
}
