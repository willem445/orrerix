//! Discovery of resumable AI agent sessions on the local machine.
//!
//! Claude Code:    ~/.claude/projects/<encoded-path>/<uuid>.jsonl
//! Copilot CLI:    ~/.copilot/session-state/<uuid>/workspace.yaml
//! OpenCode:       <xdg-data>/opencode/opencode.db (one SQLite store, #722)
//! pi:             ~/.pi/agent/sessions/--<encoded-path>--/<ts>_<uuid>.jsonl (#2126)
//! codex:          ~/.codex/sessions/<YYYY>/<MM>/<DD>/rollout-<ts>-<uuid>.jsonl (#2515)
//!
//! Every scanner is best-effort: unreadable or malformed entries are
//! skipped, and a missing tool simply yields an empty list. New agent
//! sources can be added by implementing another `scan_*` function and
//! extending `list_sessions`.
//!
//! Four of the five enumerate FILES, one queries a DATABASE, and that shows
//! up in the shape of the scan below: the candidate/`session-index.json`
//! machinery (#493) exists to avoid re-reading the head of a file that hasn't
//! changed, which is a cost opencode's store simply doesn't have — see
//! `scan_opencode`. pi is on the file side, so it is one
//! `collect_pi_candidates` plus one `parse_candidate` arm and gets the index
//! for free, and codex (#2515 C2) the same.
//!
//! **The pure discovery core lives in [`loomux_engine::sessions`]** (#888 slice
//! A4, batch 14) — store roots, one session's record, and the by-id cwd
//! lookup. This file keeps the Tauri commands and everything that reaches
//! `crate::uistate`/`crate::opencodedb`/`crate::blocking`: the launch-intent
//! posture store, the `session-index.json` cache, the candidate machinery and
//! the opencode scanner. The re-export block below is the seam.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

// ---------- the engine's discovery core, re-exported (#888 slice A4, batch 14) ----------
//
// A **curated item list** (#988), never `pub use loomux_engine::sessions::{self}`:
// a module self-export would hand every future engine item an
// `crate::sessions::…` path nobody chose, and — the reason it matters here —
// this lift force-widened eleven items to `pub` on the engine side, five of
// which were bare module-private before. What each caller may spell is decided
// here instead, by copying each item's OLD visibility keyword onto its
// re-export:
//
//   * `pub use`         — was `pub` in this file (unchanged reach).
//   * `pub(crate) use`  — was `pub(crate)` in this file.
//   * bare `use`        — was module-private in this file; only this module can
//                         name it, exactly as before.
//
// What a re-export CANNOT narrow is the item itself: every one of these is
// `pub` in `loomux-engine` now, so `loomux_engine::sessions::…` reaches it from
// any sibling crate in this workspace. That is forced (an item must be `pub`
// there to cross the boundary at all) and harmless (`publish = false` — see
// that crate's manifest); it is stated rather than papered over, per
// `loomux-engine/src/model.rs`'s standing correction.

// Reach unchanged: these were already `pub` here. `set_pi_sessions_root_for_test`
// (#2126 P2) joins them for the same reason its three siblings are here — a
// `tests/*.rs` integration test cannot reach a `#[cfg(test)]` hook, and the pi
// scan tests must never read the developer's own `~/.pi`.
pub use loomux_engine::sessions::{
    detect_orch_signature, find_session_cwd, set_claude_projects_root_for_test,
    set_codex_sessions_root_for_test, set_copilot_session_state_root_for_test,
    set_pi_sessions_root_for_test,
};

// Was `pub(crate)`: `opencodedb`'s `norm_path` comparison, `digest`'s
// `yaml_field` read, and the four `orchestration/mod.rs` spawn-path calls all
// stayed in this crate.
pub(crate) use loomux_engine::sessions::{
    claude_projects_root, claude_session_ids, codex_sessions_root, copilot_session_dir_at,
    copilot_session_ids, copilot_session_state_root, newest_new_copilot_session, norm_path,
    yaml_field,
};

// The codex store WATCHER's three names (#2515 C1). `pub` rather than
// `pub(crate)` for the reason `pi_sessions_root_from` above is: the watcher's
// decision — cwd match required, contest refused, claimed ids excluded — is
// pinned by `tests/orchestration/`, and an integration test can only reach
// this crate's surface. The spawn and resume paths
// (`orchestration/registry/persist.rs`, `orchestration/clis/resume.rs`) are
// the only other callers.
#[doc(hidden)] // pub for integration tests
pub use loomux_engine::sessions::{
    codex_session_ids, newest_new_codex_session, CodexIdentified,
};

// Was module-private: only the scan machinery below calls these, so a bare
// `use` keeps them reachable from nowhere else, exactly as before.
use loomux_engine::sessions::{
    codex_rollout_thread_id_of, pi_sessions_root, read_copilot_session,
    scan_claude_jsonl, scan_codex_jsonl, scan_pi_jsonl, tidy_title, walk_codex_session_files,
    walk_pi_session_files,
};

// `pi_sessions_root_from` is the pure resolver behind `pi_sessions_root`; the
// scan machinery never calls it, but `tests/pisessions.rs` pins each of its
// three branches, and a test binary can only reach it through this crate.
#[doc(hidden)] // pub for integration tests
pub use loomux_engine::sessions::pi_sessions_root_from;

// `codex_sessions_root_from` is the pure resolver behind `codex_sessions_root`,
// re-exported for the same reason and reachable from nowhere else:
// `tests/codexsessions.rs` pins each of its branches, and a test binary can
// only reach it through this crate.
#[doc(hidden)] // pub for integration tests
pub use loomux_engine::sessions::codex_sessions_root_from;

// The head-scan budget, for the test that pins it. A test cannot assert a bound
// it has to hard-code: a literal here would keep passing if the const moved, and
// the fixture has to be built FROM the cap to sit either side of it.
#[doc(hidden)] // pub for integration tests
pub use loomux_engine::sessions::{CODEX_HEAD_MAX_BYTES, CODEX_HEAD_MAX_LINES};

#[derive(Serialize)]
pub struct SessionInfo {
    /// Session id understood by the agent's `--resume` flag.
    pub id: String,
    /// Which agent owns the session: "claude" | "copilot" | "opencode" | "pi" |
    /// "codex" | "agy".
    ///
    /// The frontend declares this same set as a union type
    /// (`SessionInfo["source"]` in `src/pty.ts`), and nothing checks the two
    /// against each other — the row crosses an IPC boundary as a plain string.
    /// A source added here without widening that type there is a row the
    /// frontend silently mis-handles rather than fails on, which is why #722
    /// landed both halves together.
    pub source: String,
    /// Human-readable one-liner (first prompt or session name).
    pub title: String,
    /// Working directory the session ran in.
    pub cwd: String,
    /// Last-modified time, unix millis.
    pub modified_ms: u64,
    /// Shell command line that resumes this session.
    pub resume_command: String,
    /// Orchestration role detected from the transcript's loomux kickoff or
    /// notice signatures ("orchestrator" | "worker" | "reviewer"). Content
    /// fallback for sessions that predate the durable roster.
    pub orch_role: Option<String>,
    /// Orchestration group detected alongside `orch_role`.
    pub orch_group: Option<String>,
}

/// One session file the scan *might* index, discovered from directory metadata
/// alone — nothing inside the file has been read yet.
///
/// #493: collecting candidates before parsing any of them is what lets the scan
/// sort by mtime and cut to `LIST_LIMIT` FIRST, so the expensive part (a
/// head-parse per file) costs `O(LIST_LIMIT)` instead of `O(every session ever
/// recorded on this machine)`. On the machine #493 was measured on, that alone
/// is 826 head-parses down to 300 — and the rows dropped by the truncate were
/// always parsed for nothing, since `list_sessions` has capped its result at
/// 300 since long before this change.
struct Candidate {
    /// The file whose `(mtime, len)` both keys and validates this session's
    /// index entry: claude's `<id>.jsonl`, copilot's `workspace.yaml`, pi's
    /// `<timestamp>_<id>.jsonl`, codex's `rollout-<ts>-<id>.jsonl` — or, for a
    /// rollout codex has since compressed, that same name plus `.zst`.
    path: PathBuf,
    /// "claude" | "copilot" | "pi" | "codex" — which parser this candidate needs.
    source: &'static str,
    /// Claude's filename IS the session id, so it's free at collection time;
    /// copilot's only authoritative id lives inside `workspace.yaml` (see
    /// `parse_candidate`), so it stays `None` until the file is parsed.
    ///
    /// pi's filename CARRIES the id (after the last `_`) and its header line
    /// also states it. Both are filled in: the filename half here, so a file
    /// whose head cannot be read still yields a row rather than vanishing, and
    /// the header half in `parse_candidate`, which OVERRIDES it — the header is
    /// what `--session <id>` is matched against, and a file someone renamed
    /// would otherwise hand the resume command an id pi has never heard of.
    id: Option<String>,
    modified_ms: u64,
    len: u64,
}

/// `(mtime_ms, len)` for a candidate — the pair that both timestamps the row and
/// validates its index entry.
///
/// Deliberately `fs::metadata` and not the cheaper `DirEntry::metadata`, even
/// though the caller has the entry in hand: `DirEntry::metadata` does not
/// traverse symlinks, so a symlinked session file would be timestamped and
/// (worse) cache-validated by the LINK's mtime/len — stable while the target it
/// points at changes, which is the one way this index could serve a stale row.
/// `fs::metadata` follows the link, matching exactly what the pre-#493 scan's
/// `mtime_ms` did. The extra `stat` is real but immaterial here: measured at
/// ~40ms across 826 files, against a head-parse it exists to avoid entirely.
fn candidate_meta(path: &Path) -> Option<(u64, u64)> {
    let m = fs::metadata(path).ok()?;
    let ms = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Some((ms, m.len()))
}

/// Every claude session file, as metadata-only candidates.
///
/// #457: routes through the SAME testable root lookup `find_claude_session_cwd`
/// already uses, rather than a second, untestable `dirs::home_dir()` inline
/// (the pre-existing gap that made this function unable to honor
/// `set_claude_projects_root_for_test` at all).
///
/// #493: a file whose metadata can't be read at all is skipped rather than
/// listed with a zero timestamp. Pre-#493 such a file was listed (with
/// `modified_ms: 0`, so dead last in the sort) — which in practice meant it was
/// dropped by the same 300-row truncate anyway on any store big enough for the
/// distinction to be reachable.
fn collect_claude_candidates(out: &mut Vec<Candidate>) {
    let Some(root) = claude_projects_root() else {
        return;
    };
    let Ok(projects) = fs::read_dir(&root) else {
        return;
    };
    for project in projects.flatten() {
        let Ok(files) = fs::read_dir(project.path()) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()).map(str::to_string) else {
                continue;
            };
            let Some((modified_ms, len)) = candidate_meta(&path) else {
                continue;
            };
            out.push(Candidate { path, source: "claude", id: Some(id), modified_ms, len });
        }
    }
}

/// Every copilot session directory, as metadata-only candidates. One
/// `fs::metadata` per session directory (the `workspace.yaml` inside it, whose
/// mtime is the session's timestamp — same file the pre-#493 scan timestamped
/// from), and no read of its contents: a directory with no `workspace.yaml`
/// (session not yet written) drops out here exactly as it used to drop out of
/// `read_copilot_session`.
fn collect_copilot_candidates(out: &mut Vec<Candidate>) {
    let Some(root) = copilot_session_state_root() else {
        return;
    };
    let Ok(entries) = fs::read_dir(&root) else {
        return;
    };
    for entry in entries.flatten() {
        let ws = entry.path().join("workspace.yaml");
        let Some((modified_ms, len)) = candidate_meta(&ws) else {
            continue;
        };
        out.push(Candidate { path: ws, source: "copilot", id: None, modified_ms, len });
    }
}

/// Every pi session file in the human's OWN store, as metadata-only candidates
/// (#2126 P2).
///
/// **Which store is the whole question, exactly as it is for opencode.** loomux
/// points a GROUP's pi panes at `<group dir>/pi/sessions` with `--session-dir`,
/// and a solo pane — the only kind this tab can offer to reopen — is launched
/// with no such flag, so it writes where an unadorned `pi` writes. That is the
/// one enumerated here; a group's sessions are reopened THROUGH the group, with
/// its roster, board and MCP identity (`resumeOrchSession`), never as a bare
/// `--session` pane.
///
/// Routes through the engine's testable `pi_sessions_root()` rather than a
/// second `dirs::home_dir()` inline — the #457 gap, not reopened.
///
/// **Both of pi's layouts**, through the engine's `walk_pi_session_files` — the
/// nested default (`<root>/--<encoded cwd>--/<file>.jsonl`) and the FLAT one an
/// explicit `--session-dir`/`PI_CODING_AGENT_SESSION_DIR` produces. Walking only
/// the nested shape, as this first did, meant an env-override store yielded zero
/// rows: every `.jsonl` was `read_dir`-ed as a directory and skipped. That
/// walker is shared with `find_pi_session_cwd` so the browser and the by-id
/// lookup cannot disagree about where a pi store keeps its files (review round 1,
/// finding 1); its doc carries the vendor citations.
///
/// A file whose metadata cannot be read is skipped (#493), and a `.jsonl` whose
/// name carries no `_` is skipped too: it cannot be one of pi's, whose names are
/// always `<timestamp>_<uuid>`.
fn collect_pi_candidates(out: &mut Vec<Candidate>) {
    let Some(root) = pi_sessions_root() else {
        return;
    };
    // Always `None`, so the walk never short-circuits and every file is seen;
    // the rows accumulate through the captured `out`.
    walk_pi_session_files(&root, |path| -> Option<()> {
        // The id is everything after the LAST `_` — `rsplit_once`, not
        // `split_once`: pi's timestamp segment contains no `_` today, but a
        // left split would silently start returning the timestamp if it ever
        // did, and an id is the one field a resume command cannot be wrong
        // about.
        let id = match path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.rsplit_once('_')) {
            Some((_, id)) if !id.is_empty() => id.to_string(),
            _ => return None,
        };
        let (modified_ms, len) = candidate_meta(path)?;
        out.push(Candidate {
            path: path.to_path_buf(),
            source: "pi",
            id: Some(id),
            modified_ms,
            len,
        });
        None
    });
}

/// Every codex rollout in the human's OWN store, as metadata-only candidates
/// (#2515 C2).
///
/// **Which store is the whole question, exactly as it is for opencode and pi.**
/// A solo pane — the only kind this tab can offer to reopen — is launched with
/// no `CODEX_HOME` of loomux's own, so it writes where an unadorned `codex`
/// writes. That is the one enumerated here; a group's sessions are reopened
/// THROUGH the group, with its roster, board and MCP identity
/// (`resumeOrchSession`), never as a bare `resume` pane.
///
/// Routes through the engine's testable `codex_sessions_root()` rather than a
/// second `dirs::home_dir()` inline — the #457 gap, not reopened — and through
/// the engine's `walk_codex_session_files`, so the browser and the by-id lookup
/// cannot disagree about which files a codex store holds. That walker's doc
/// carries the vendor citations, the local-date reasoning, the skipped
/// `archived_sessions/` residual, and why both `.jsonl` and `.jsonl.zst` are
/// visited.
///
/// **The id comes from the file NAME here, and the header overrides it in**
/// `parse_candidate` — the same two-source rule pi's rows follow. It matters
/// more for codex than for pi, because a COMPRESSED rollout has no header this
/// crate can read at all: the name is then the only source of an id, and
/// without it a week-old session would have no row rather than a row with an
/// unknown workspace.
///
/// A file whose metadata cannot be read is skipped (#493), and so is one whose
/// name does not parse as a rollout's — the walker has already refused
/// everything that is not `rollout-*.jsonl[.zst]`, so what is left here is the
/// narrower "well-formed prefix, no id in it".
fn collect_codex_candidates(out: &mut Vec<Candidate>) {
    let Some(root) = codex_sessions_root() else {
        return;
    };
    // Always `None`, so the walk never short-circuits and every file is seen;
    // the rows accumulate through the captured `out`.
    walk_codex_session_files(&root, |path| -> Option<()> {
        let id = codex_id_from_rollout_name(path)?;
        let (modified_ms, len) = candidate_meta(path)?;
        out.push(Candidate {
            path: path.to_path_buf(),
            source: "codex",
            id: Some(id),
            modified_ms,
            len,
        });
        None
    });
}

/// The thread id a walked rollout's file name carries, for the row's `id` before
/// anything is parsed.
///
/// A thin `&Path` wrapper over the engine's own name grammar rather than a
/// second copy of it: the `.zst` strip and the
/// "offset 20 up to `_` or the end" rule live once, next to the vendor citation
/// that justifies them, and this side only decides which `&Path` to ask about.
/// Widening the engine's own helper to take a `&Path` was the alternative and is
/// worse: it would push a filesystem type into a pure string parser for one
/// caller's convenience.
fn codex_id_from_rollout_name(path: &Path) -> Option<String> {
    let name = path.file_name().and_then(|s| s.to_str())?;
    loomux_engine::sessions::codex_rollout_thread_id_of(name).map(str::to_string)
}

// ---------- opencode: the human's OWN store (#722 slice C2) ----------
//
// Which database is the whole question here. loomux points a GROUP's panes at
// a per-group file through `OPENCODE_DB` (`orchestration::OPENCODE_DB_ENV`),
// but a solo pane — the only kind this tab can offer to reopen at all — is
// launched with no such variable, so it writes where an unadorned `opencode`
// writes: the human's own global store. That is the one this scanner reads,
// and the group stores are deliberately NOT scanned: a group's sessions are
// reopened through the group, with its roster, board and MCP identity
// (`resumeOrchSession`), never as a bare `--session` pane.

thread_local! {
    /// Test seam for `opencode_store_path()`, with the same thread-scoping
    /// rationale as `CLAUDE_PROJECTS_ROOT_OVERRIDE` — and the same necessity:
    /// a scan test that left this unbound would read the DEVELOPER'S real
    /// opencode history, making its row counts a fact about that machine.
    static OPENCODE_STORE_OVERRIDE: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Test-only seam: fixture the SQLite store `scan_opencode` reads, for the
/// calling thread only. See `set_claude_projects_root_for_test` for why this is
/// a real `pub` function rather than `#[cfg(test)]`.
#[doc(hidden)] // pub for integration tests
pub fn set_opencode_store_for_test(path: Option<PathBuf>) {
    OPENCODE_STORE_OVERRIDE.with(|c| *c.borrow_mut() = path);
}

/// The store an `opencode` launched from THIS process's environment would use,
/// as a pure function of the three inputs the vendor's own resolution reads —
/// so both branches are testable without `std::env::set_var`, which is
/// unsynchronized mutation racing every other test thread in the binary.
///
/// A faithful port of `database.ts::path()` + `global.ts`'s `Path.data`
/// (`SOURCE-VERIFIED`, `anomalyco/opencode@f67e80c2`, recorded on #722's
/// slice-V memo §1a): `OPENCODE_DB` wins — absolute (or `:memory:`) as-is, a
/// bare name resolved under the data directory — and otherwise the store is
/// `<xdgData>/opencode/opencode.db`, where `xdgData` is `XDG_DATA_HOME` or
/// `<home>/.local/share` (that fallback on Windows too, which is why the
/// observed path there is `%USERPROFILE%\.local\share\opencode`).
///
/// **The default channel's file, and only that one.** opencode names the
/// database after its installation channel (`opencode-<channel>.db` outside
/// `latest`/`beta`/`prod`, same source). This does not go hunting for those
/// siblings, because a listed row is only worth showing if the resume command
/// beside it works — and that command is a bare `opencode`, which reads
/// exactly the file resolved here. Rows out of another channel's store would
/// offer the human sessions their `opencode` cannot open.
#[doc(hidden)] // pub for integration tests
pub fn opencode_store_from(
    db_flag: Option<&str>,
    xdg_data_home: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    let data = || {
        match xdg_data_home {
            Some(p) if !p.as_os_str().is_empty() => Some(p.to_path_buf()),
            _ => home.map(|h| h.join(".local").join("share")),
        }
        .map(|d| d.join("opencode"))
    };
    match db_flag.map(str::trim).filter(|f| !f.is_empty()) {
        // `is_absolute() || has_root()`, not `is_absolute()` alone, because
        // the vendor's test is Node's `path.isAbsolute` — which on Windows
        // calls a ROOTED path absolute (`\opencode.db`, drive-relative but
        // rooted) as well as a fully-qualified one. Rust's `is_absolute`
        // requires both a prefix and a root, so it alone would resolve such a
        // value UNDER the data directory while opencode used it as given, and
        // loomux would list a store the human's own CLI never writes to.
        // `has_root` adds exactly that case and nothing else (`C:opencode.db`,
        // which Node also calls relative, stays relative). On unix the two are
        // the same predicate, so this changes nothing there.
        Some(f) if f == ":memory:" || Path::new(f).is_absolute() || Path::new(f).has_root() => {
            Some(PathBuf::from(f))
        }
        Some(f) => Some(data()?.join(f)),
        None => Some(data()?.join("opencode.db")),
    }
}

fn opencode_store_path() -> Option<PathBuf> {
    if let Some(p) = OPENCODE_STORE_OVERRIDE.with(|c| c.borrow().clone()) {
        return Some(p);
    }
    opencode_store_from(
        std::env::var("OPENCODE_DB").ok().as_deref(),
        std::env::var("XDG_DATA_HOME").ok().map(PathBuf::from).as_deref(),
        dirs::home_dir().as_deref(),
    )
}

// ---------- launch-intent store: autopilot posture (#456, generalized #457) ----------
//
// #457's corrected premise, stated here because the next person to touch
// this file should read it before touching restore paths again: replaying a
// loomux-RECORDED launch command (the tab-restore path, `panerestore.ts`'s
// `agentResumeCommand`/`agentFreshCommand`) is NOT the anti-pattern — it
// carries every flag baked into that command forward by construction, so
// the *next* per-CLI launch semantic added there survives for free. The
// actual anti-pattern, and the one #456's investigation actually named, is
// `scan_claude`/`scan_copilot` RECONSTRUCTING a resume command from the CLI
// VENDOR'S OWN session files — which cannot know what loomux originally
// launched with, because that information never lived there. This module is
// loomux's own record of launch intent, captured at the one moment that
// information exists (launch time), so the scanners can re-derive it
// instead of guessing from a foreign source.
//
// Before this generalization, `scan_claude` carried NO record at all: every
// Sessions-tab resume of a claude session emitted a bare `claude --resume
// <id>`, unconditionally — not "one flag lost" like the copilot case #456
// diagnosed, but every flag, always. That was never identified as its own
// bug before this file's #457 pass.
//
// Keyed two ways, chosen per CLI by what loomux actually knows at launch:
//
//   - `IntentKey::Session` — claude solo panes always mint a session id
//     before launch (`launcher.ts`), so the record can key on it exactly.
//     A session id is unique by construction (no code path mints the same
//     id for two different launches), so a `Session`-keyed entry can NEVER
//     become `Conflicted` — see `record_claude_launch_posture_impl`, and
//     `session_keyed_entries_are_never_conflicted` for the pin. This makes
//     claude strictly better off than copilot here, and retires — for the
//     claude case only — the eviction-ambiguity residual #460 documented as
//     a follow-up for this issue.
//   - `IntentKey::Cwd` — copilot solo panes never get an id at launch (it
//     mints its own, invisibly, and `spawn_session_watcher` in
//     orchestration/registry/persist.rs learns one after the fact only for GROUP
//     agents), so this reuses #460's original cwd-keyed, conflict-tracked
//     machinery verbatim, just moved under this wider key type. Precise
//     per-session keying for copilot solo is still tracked as further
//     follow-up, not attempted here — it needs the same class of watcher
//     machinery #460 already deferred.
//
// THE RULE THIS MODULE ENFORCES (#460, now binding on BOTH key shapes): on a
// permission decision, ambiguity resolves to the smaller grant, never the
// larger one — and that includes under STORE PRESSURE (review B1) and
// across FILESYSTEM CASE SENSITIVITY (review B2) for the cwd-keyed half, not
// just in the ordinary lookup. Because a `Cwd` key is only a cwd, TWO
// copilot sessions launched in the same folder at different times can
// disagree (toggle on, then later off, or vice versa) — cwd alone can't
// tell which record belongs to which session being restored. Ideally this
// would resolve by matching each record against the resumed session's own
// start time, but copilot's `workspace.yaml` documents no reliable creation
// timestamp we can act on (undocumented internal format — see the module
// doc's docs-not-inference rule) and the file's OS birth time is not a safe
// proxy (copilot may rewrite it turn-to-turn, resetting it). So: a cwd with
// only ONE posture ever recorded resolves to that posture; a cwd where BOTH
// true and false have been recorded is CONFLICTED and resolves to `None`
// (no flags) — losing autopilot on restore is a shift+tab away, but silently
// granting `--allow-all-paths` to a session the user deliberately launched
// without it is not something they could ever notice or undo. A claude
// session with NO recorded intent (foreign, pre-upgrade with no migrated
// record, or evicted) resolves the same way, to `None` — flags only where
// there is a recorded intent saying so, never by inference, never by
// default. This is a genuine behavior WIDENING versus before this PR (a
// claude Sessions-tab restore previously carried no flags ever; now it can,
// where — and only where — loomux itself recorded that it should).
//
// Conflict is derived and stored AT WRITE TIME, as one sticky enum value per
// key (`Posture::Conflicted`) — never re-derived at read time from a list of
// raw records. This is what makes the guarantee survive eviction (review
// B1, caught with a runnable counter-test against the original flat
// per-write log: capping-and-evicting individual records could drop the
// OFF half of a conflict and leave a lone ON record, silently flipping a
// permanently-ambiguous cwd back to granting autopilot). With one entry per
// key, the cap counts ENTRIES (of either key shape, one shared pool) and
// evicts the least-recently-TOUCHED one whole — "touched" meaning written OR
// re-confirmed, so an actively-used folder/session is never the eviction
// target — and eviction can only ever move a key from {True | False |
// Conflicted} to NO RECORD, which resolves to `None` right alongside every
// other "nothing to go on" case. There is no path from eviction to a larger
// grant than the key already had.
//
// SOFT MIGRATION (#457): this store's file was `copilot-posture.json`
// (copilot-only, cwd-only) before this PR. `load_launch_intent` below reads
// that file, read-only, EXACTLY ONCE — only when the new file has never
// been written on this machine — and folds its entries in as `Cwd`-keyed
// copilot records. A cold reset (ignore the old file, start empty) would be
// safe by the same "no record → no flags" rule above, but it would also
// silently re-inflict the exact annoyance #456 was filed to fix ("I have to
// toggle autopilot manually, per folder") on the very release that fixes
// it — a bad trade for a few lines of migration code, so this reads the old
// file instead of resetting.
//
// Migration does NOT re-derive the platform key (`posture_key`/
// `posture_key_for`) — it copies each legacy entry's `cwd` field VERBATIM
// into the new store (see `load_launch_intent`'s match arm below). This is
// deliberate, not an oversight: `cfg!(windows)` is a COMPILE-TIME constant
// baked into one built binary, so a single loomux install's write-time
// keying and read-time keying (migration or ordinary lookup, doesn't
// matter) are always performed by the SAME code in the SAME process —
// there is no runtime path where they could disagree on which arm to use.
// The only way a legacy key and a lookup could apply DIFFERENT arms is the
// underlying file traveling between a case-folding (Windows) and a
// case-sensitive (macOS/Linux) install — and `data_root()` resolves to
// `dirs::data_dir()`, an OS-NATIVE per-machine path (`%APPDATA%` vs.
// `~/Library/Application Support` vs. XDG) that does not coincide across
// platforms by default; getting two different-OS installs to share this
// file at all requires deliberately pointing `LOOMUX_DATA_DIR` at a synced
// location on both. That scoping property is #460's, unchanged by this PR:
// the original single-arm-per-store design never supported cross-platform
// key portability, migration or not, and a verbatim-copy migration can't
// make that any better OR any worse than it already was — it only has to
// preserve whatever a same-binary write already produced, which it does by
// construction. Pinned (not just asserted) by
// `soft_migration_preserves_the_legacy_cwd_key_exactly_regardless_of_which_
// platform_wrote_it`, mutation-verified against re-normalizing a second
// time (see that test's own doc comment for why a same-host test alone
// can't catch that mutation).
const LAUNCH_INTENT_CAP: usize = 300;

/// Makes one launch-intent record a single read-modify-write (#746).
///
/// **What it replaces.** Both `record_*_launch_posture_impl`s load the whole
/// store, patch one entry, cap-and-evict, and write the file back. That is a
/// read-modify-write with no lock, and until #746 it did not need one: the two
/// commands were synchronous, so Tauri ran them alone on the webview thread and
/// no second writer could exist. E1's own debt row said as much — "There is no
/// lock: concurrent-write safety rests on rename atomicity alone, which the
/// conversion must preserve rather than assume."
///
/// Rename atomicity is not enough on its own, and that is the point: it
/// guarantees a reader never sees half a file, not that a writer's read is still
/// current when it writes. Two concurrent records both load the pre-write store
/// and the second's rename discards the first's entry entirely — a launch whose
/// posture was recorded and then silently was not, which a later Sessions-tab
/// resume reads as "no record" and guesses at (#456/#457's whole subject).
///
/// So the load, the patch, the cap and the write are held here as one unit.
/// It costs nothing anybody waits on: this is a per-launch gesture on the
/// blocking pool, not a poll path, so the lock is a leaf held across a small
/// file's read and write and INV-5 has no quarrel with it.
static LAUNCH_INTENT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Posture {
    True,
    False,
    /// Sticky: once a key sees both `True` and `False` writes, it stays
    /// `Conflicted` forever (until evicted entirely) — never flips back to a
    /// single value no matter what's written or evicted afterward. Only
    /// ever reached via `IntentKey::Cwd` — see the module doc's claim that a
    /// `Session`-keyed entry can never become this.
    Conflicted,
}

/// What a launch-intent entry is keyed by — chosen per CLI, see the module
/// doc above for why each CLI gets the shape it does.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
enum IntentKey {
    /// claude solo: the session id minted at launch (`launcher.ts`) — exact,
    /// no ambiguity possible.
    Session { id: String },
    /// copilot solo: the launch cwd, normalized via `posture_key` — #460's
    /// original keying, reused verbatim under this wider enum.
    Cwd { cli: String, cwd: String },
}

#[derive(Clone, Serialize, Deserialize)]
struct LaunchIntentEntry {
    key: IntentKey,
    autopilot: Posture,
    /// Bumped on every write to this key, including a repeat of the same
    /// value — this is what "touched" means for LRU eviction, not merely
    /// "created".
    touched_ms: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct LaunchIntentStore {
    entries: Vec<LaunchIntentEntry>,
}

/// The pre-#457 shape of this store: copilot-only, cwd-only, no `kind` tag.
/// Read-only migration source for `load_launch_intent` — never written
/// again once `launch-intent.json` exists. Field names match the original
/// exactly so `serde_json` can parse a real pre-upgrade file on disk.
#[derive(Deserialize)]
struct LegacyCopilotPostureEntry {
    cwd: String,
    posture: Posture,
    touched_ms: u64,
}

#[derive(Default, Deserialize)]
struct LegacyCopilotPostureStore {
    entries: Vec<LegacyCopilotPostureEntry>,
}

thread_local! {
    /// Test seam for `launch_intent_path()`, same thread-scoping rationale
    /// as `COPILOT_SESSION_STATE_ROOT_OVERRIDE` above — a real env-var
    /// override would race a concurrently-running test on another thread.
    static LAUNCH_INTENT_PATH_OVERRIDE: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
    /// Test seam for `legacy_copilot_posture_path()` — the pre-#457 file
    /// `load_launch_intent`'s soft migration reads from. Separate cell from
    /// the one above: a migration test needs to fixture BOTH paths
    /// independently (new file absent, old file present with content).
    static LEGACY_COPILOT_POSTURE_PATH_OVERRIDE: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Test-only seam: fixture the file `launch_intent_path()` returns, for the
/// calling thread only. See `set_claude_projects_root_for_test` for why.
#[doc(hidden)] // pub for integration tests
pub fn set_launch_intent_path_for_test(path: Option<PathBuf>) {
    LAUNCH_INTENT_PATH_OVERRIDE.with(|c| *c.borrow_mut() = path);
}

/// Test-only seam: fixture the file `legacy_copilot_posture_path()` returns,
/// for the calling thread only — see `set_launch_intent_path_for_test`.
#[doc(hidden)] // pub for integration tests
pub fn set_legacy_copilot_posture_path_for_test(path: Option<PathBuf>) {
    LEGACY_COPILOT_POSTURE_PATH_OVERRIDE.with(|c| *c.borrow_mut() = path);
}

fn launch_intent_path() -> PathBuf {
    if let Some(p) = LAUNCH_INTENT_PATH_OVERRIDE.with(|c| c.borrow().clone()) {
        return p;
    }
    crate::obs::data_root().join("launch-intent.json")
}

/// The pre-#457 store this module's soft migration reads from, read-only —
/// see the module doc's "SOFT MIGRATION" section.
fn legacy_copilot_posture_path() -> PathBuf {
    if let Some(p) = LEGACY_COPILOT_POSTURE_PATH_OVERRIDE.with(|c| c.borrow().clone()) {
        return p;
    }
    crate::obs::data_root().join("copilot-posture.json")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Best-effort load: a missing NEW-file-and-no-legacy-file is "no history
/// yet" (empty store); a corrupt new file is quarantined (via
/// `uistate::load_or_quarantine`, the same fail-safe `tabs.json`/
/// `settings.json` use) and treated as empty too — a lost intent history
/// degrades to the safe "no record" behavior below, never a crash or a
/// stale grant.
///
/// SOFT MIGRATION (#457, see module doc): when `launch-intent.json` has
/// never been written on this machine, read `copilot-posture.json` instead
/// — read-only, and only on this "new file doesn't exist yet" branch, never
/// as a fallback for a new file that exists but failed to parse (that stays
/// "quarantine and start empty", the same as every other store here — a
/// corrupt CURRENT file must never resurrect a possibly-stale legacy one).
/// The very next `record_*_launch_posture` write lands on the new path, so
/// this branch is taken at most once per machine.
fn load_launch_intent() -> LaunchIntentStore {
    let path = launch_intent_path();
    if path.exists() {
        return crate::uistate::load_or_quarantine(&path)
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
    }
    let legacy: Option<LegacyCopilotPostureStore> =
        crate::uistate::load_or_quarantine(&legacy_copilot_posture_path())
            .and_then(|raw| serde_json::from_str(&raw).ok());
    match legacy {
        Some(store) => LaunchIntentStore {
            entries: store
                .entries
                .into_iter()
                .map(|e| LaunchIntentEntry {
                    key: IntentKey::Cwd { cli: "copilot".to_string(), cwd: e.cwd },
                    autopilot: e.posture,
                    touched_ms: e.touched_ms,
                })
                .collect(),
        },
        None => LaunchIntentStore::default(),
    }
}

/// Evict the least-recently-touched entries wholesale (never a partial
/// record of one) until back at `LAUNCH_INTENT_CAP` — shared by both write
/// paths (claude session-keyed, copilot cwd-keyed) so the cap is one shared
/// pool, not tracked separately per key shape.
fn cap_and_evict(store: &mut LaunchIntentStore) {
    if store.entries.len() > LAUNCH_INTENT_CAP {
        store.entries.sort_by_key(|e| e.touched_ms);
        let excess = store.entries.len() - LAUNCH_INTENT_CAP;
        store.entries.drain(0..excess);
    }
}

/// Normalize a cwd into the posture store's PERMISSION key (review B2).
/// Deliberately DIFFERENT from `norm_path` (`loomux_engine::sessions`,
/// re-exported above), which is right for
/// SESSION-CWD MATCHING (a miss there just falls back to "newest session
/// wins" — low-stakes) but wrong reused as a permission key: `norm_path`
/// unconditionally case-folds, which is correct on Windows (the filesystem
/// itself is case-insensitive) but WRONG on Linux/macOS, where `/foo` and
/// `/Foo` are genuinely different directories — folding them onto one key
/// would let a session from one inherit the other's `--allow-all-paths`
/// grant, a cross-directory permission leak. Case-folding here happens ONLY
/// under `windows`; everywhere else the key is exact-match, so a
/// case-differing path simply fails to match and resolves to `None` (no
/// flags) — fails safe on every platform, one rule, no platform branching in
/// the CALLERS. Trailing-separator trimming is safe unconditionally (it
/// never collapses two distinct directories onto one key).
///
/// `windows` is a parameter (not `cfg!(windows)` inlined) so both branches
/// are directly unit-testable from any host, per review B2's ask for a
/// mutation-verified pin — see `copilot_posture_tests`.
fn posture_key_for(s: &str, windows: bool) -> String {
    if windows {
        s.replace('/', "\\").trim_end_matches('\\').to_lowercase()
    } else {
        s.trim_end_matches('/').to_string()
    }
}

fn posture_key(s: &str) -> String {
    posture_key_for(s, cfg!(windows))
}

/// Record what the Autopilot toggle was set to for a solo copilot launch in
/// `cwd`, so a later Sessions-tab resume of a session from this folder can
/// re-derive the posture (#456) instead of guessing. Called for BOTH toggle
/// states — recording `false` matters exactly as much as recording `true`,
/// since a later restore must be able to tell "explicitly off" from "no
/// record". A cwd with only one posture ever written stays that posture; a
/// cwd that sees both becomes (and stays) `Conflicted` — see the module
/// section's ambiguity rule. Best-effort and capped (review B1: one entry
/// per key, LRU-evicted whole, never a flat log of individual writes) — this
/// is a convenience record, not a durable-correctness store, and must never
/// block or fail a launch.
///
/// Off-thread (#746 — `crate::blocking::run_blocking`, P1 of
/// `docs/design/performance.md`): it reads the intent file and writes it back
/// fsync-ed and renamed, which Tauri used to do on the thread that services
/// paint, at the exact moment the user is launching something.
///
/// **Reentrancy.** [`LAUNCH_INTENT_LOCK`] — see its doc. This is the one shape
/// where rename atomicity alone is not the guard: a read-modify-write can lose
/// an update where a single syscall cannot.
#[tauri::command]
pub async fn record_copilot_launch_posture(cwd: String, autopilot: bool) -> Result<(), String> {
    crate::blocking::run_blocking(move || record_copilot_launch_posture_impl(&cwd, autopilot)).await
}

fn record_copilot_launch_posture_impl(cwd: &str, autopilot: bool) -> Result<(), String> {
    let _one_writer = crate::obs::LockExt::lock_safe(&LAUNCH_INTENT_LOCK);
    let mut store = load_launch_intent();
    let key = IntentKey::Cwd { cli: "copilot".to_string(), cwd: posture_key(cwd) };
    let now = now_ms();
    let incoming = if autopilot { Posture::True } else { Posture::False };
    match store.entries.iter_mut().find(|e| e.key == key) {
        Some(entry) => {
            // Already conflicted stays conflicted; a fresh disagreement
            // BECOMES conflicted; agreement just refreshes the touch time.
            if entry.autopilot != incoming {
                entry.autopilot = Posture::Conflicted;
            }
            entry.touched_ms = now;
        }
        None => store.entries.push(LaunchIntentEntry { key, autopilot: incoming, touched_ms: now }),
    }
    cap_and_evict(&mut store);
    let body = serde_json::to_string(&store).map_err(|e| e.to_string())?;
    crate::uistate::write_atomic(&launch_intent_path(), &body)
}

/// Record what the Autopilot toggle was set to for a solo CLAUDE launch that
/// minted `session_id` (#457) — claude's half of the module doc's launch-
/// intent record, keyed exactly (no ambiguity, ever) instead of by cwd.
/// Same best-effort contract as the copilot command above. A blank id is a
/// no-op: nothing reliable to key on (mirrors the copilot command's cwd
/// guard, `posture_in`'s empty-string check).
///
/// Off-thread and serialized exactly as the copilot command above (#746) —
/// same file, same [`LAUNCH_INTENT_LOCK`], same reason.
#[tauri::command]
pub async fn record_claude_launch_posture(
    session_id: String,
    autopilot: bool,
) -> Result<(), String> {
    crate::blocking::run_blocking(move || {
        record_claude_launch_posture_impl(&session_id, autopilot)
    })
    .await
}

fn record_claude_launch_posture_impl(session_id: &str, autopilot: bool) -> Result<(), String> {
    if session_id.trim().is_empty() {
        return Ok(());
    }
    let _one_writer = crate::obs::LockExt::lock_safe(&LAUNCH_INTENT_LOCK);
    let mut store = load_launch_intent();
    let key = IntentKey::Session { id: session_id.to_string() };
    let now = now_ms();
    let incoming = if autopilot { Posture::True } else { Posture::False };
    match store.entries.iter_mut().find(|e| e.key == key) {
        // Deliberately NEVER sets `Conflicted` here, unlike the cwd-keyed
        // branch above: a session id is unique by construction (no code
        // path mints the same id for two different launches), so two writes
        // for the same key can only be a repeat of the SAME launch's own
        // record — there is no legitimate disagreement to detect. A repeat
        // write just overwrites the value and refreshes the touch time.
        // This is what makes a `Session`-keyed entry provably never
        // `Conflicted` — see `session_keyed_entries_are_never_conflicted`.
        Some(entry) => {
            entry.autopilot = incoming;
            entry.touched_ms = now;
        }
        None => store.entries.push(LaunchIntentEntry { key, autopilot: incoming, touched_ms: now }),
    }
    cap_and_evict(&mut store);
    let body = serde_json::to_string(&store).map_err(|e| e.to_string())?;
    crate::uistate::write_atomic(&launch_intent_path(), &body)
}

/// The recorded posture for `key`, per the ambiguity rule documented above
/// the module section: `Some(v)` only when this key's stored posture is
/// unambiguously `v`; `None` (no flags) when there is no record at all, OR
/// the stored posture is `Conflicted`. Takes an already-loaded store so a
/// caller resolving many sessions in one pass (`scan_claude`/`scan_copilot`)
/// reads the file once, not once per session (review NB3).
fn intent_for(store: &LaunchIntentStore, key: &IntentKey) -> Option<bool> {
    match store.entries.iter().find(|e| &e.key == key)?.autopilot {
        Posture::True => Some(true),
        Posture::False => Some(false),
        Posture::Conflicted => None,
    }
}

/// `intent_for` for copilot's cwd-keyed half — applies the same `posture_key`
/// normalization at lookup time that `record_copilot_launch_posture_impl`
/// applies at write time (must stay the same normalization on both sides,
/// or a write and its own later lookup could silently disagree). An empty
/// cwd never matches (review B2's empty-key guard, carried forward).
fn copilot_posture_in(store: &LaunchIntentStore, cwd: &str) -> Option<bool> {
    let want = posture_key(cwd);
    if want.is_empty() {
        return None;
    }
    intent_for(store, &IntentKey::Cwd { cli: "copilot".to_string(), cwd: want })
}

/// `intent_for` for claude's session-keyed half. An empty id never matches,
/// mirroring `copilot_posture_in`'s empty-cwd guard.
fn claude_posture_in(store: &LaunchIntentStore, session_id: &str) -> Option<bool> {
    if session_id.trim().is_empty() {
        return None;
    }
    intent_for(store, &IntentKey::Session { id: session_id.to_string() })
}

/// `copilot_posture_in`, loading the store fresh — for the (rare,
/// single-lookup) caller that doesn't already have one loaded. `scan_copilot`
/// below loads once and calls `copilot_posture_in` directly instead.
fn copilot_launch_posture(cwd: &str) -> Option<bool> {
    copilot_posture_in(&load_launch_intent(), cwd)
}

/// The Sessions-tab resume command for `cli`/`session_id`, re-deriving
/// loomux's own recorded launch intent (#457) instead of reconstructing from
/// the CLI's own session files — see the module doc's corrected premise.
/// `cwd` is only consulted for `cli == "copilot"` (the one CLI keyed by cwd
/// rather than session id — see `IntentKey`'s doc). No record (never
/// launched by loomux, evicted, or genuinely conflicting history) → bare
/// resume, never a guess — #460's rule, now enforced identically for both
/// CLIs. Reuses the SAME flag atoms a fresh launch builds
/// (`single_pane_autopilot_flags`/`COPILOT_GROUP_AUTOPILOT_FLAGS`) — one
/// seam, never a second copy that could drift.
///
/// **THIS COMMAND IS FOR A PLAIN SESSION ONLY, and the frontend is what keeps
/// it that way (#781).** Nothing here carries orchestration wiring — no
/// `--additional-mcp-config`, no `--add-dir`, no `--model`, no persona, no
/// group binding — because a session that HAS a recorded orchestration
/// membership never reaches this string: `sessionroute.ts` routes it to
/// `resume_recorded_session`, which rebuilds the full spawn command. This
/// string is what a session with no such record honestly is. It was also, for
/// every copilot orchestration session, what one silently GOT until #781, and
/// on copilot that failure is near-invisible: per the CLI's changelog (1.0.76,
/// 2026-07-29 — "Resuming a session now restores its autopilot or plan mode
/// instead of reverting to interactive"), a bare `copilot --resume` comes back
/// IN autopilot mode, so a pane with none of the wiring still reads as a
/// healthy autopilot agent.
fn build_resume_command(cli: &str, session_id: &str, cwd: &str, store: &LaunchIntentStore) -> String {
    match cli {
        "copilot" => {
            let base = format!("copilot --resume={session_id}"); // #458: `=` form, untouched by #457
            if copilot_posture_in(store, cwd) == Some(true) {
                format!("{base} {}", crate::orchestration::COPILOT_GROUP_AUTOPILOT_FLAGS)
            } else {
                base
            }
        }
        // #722 slice C2. `--session <id>` CONTINUES an existing session — the
        // same flag, in the same space form, `build_agent_command`'s opencode
        // arm already emits on a resume (opencode has no `--session-id` to
        // pre-assign an id with, so there is nothing else it could be).
        //
        // No posture arm, and that is #460's rule rather than an omission:
        // nothing records a launch intent for an opencode pane
        // (`record_claude_launch_posture`/`record_copilot_launch_posture` are
        // the only two), so there is no unambiguous ON record to honor and a
        // bare resume is the smaller grant. `--auto` is never inferred here.
        //
        // Without this arm the `_` fallback below would answer for opencode —
        // emitting `claude --resume ses_…`, i.e. the WRONG CLI handed an id
        // belonging to another vendor's store.
        // #3919. agy's own flag, as its resume page documents it.
        "agy-absent" => format!("agy --conversation {session_id}"),
        "opencode" => format!("opencode --session {session_id}"),
        // #2126 P2. `--session <id>` CONTINUES an existing session, matching a
        // stored file by exact id or a partial UUID (`DOCS` `sessions.md`), and
        // it is the right flag here even though pi ALSO has `--session-id`,
        // which opens-or-CREATES. This string reopens a session the human
        // already has: `--session` fails honestly on a file they have deleted,
        // where `--session-id` would silently mint an empty conversation
        // wearing the id of the one they asked for — a pane that looks resumed
        // and has lost their history. (The group path is the other case and
        // takes the other flag: `build_agent_command`'s pi arm emits
        // `--session-id` precisely because it may be resuming a pane that was
        // never prompted, so the file may legitimately not exist yet.)
        //
        // No `--session-dir`: this row came out of the human's OWN store, which
        // is where an unadorned `pi` looks. No posture arm either, and that is
        // #460's rule rather than an omission — nothing records a launch intent
        // for a pi pane, and pi has no unattended flags to grant anyway
        // (`PI_UNATTENDED_FLAGS` is empty: it has no permission prompts to
        // bypass).
        //
        // Without this arm the `_` fallback below would answer for pi —
        // emitting `claude --resume <id>`, i.e. the WRONG CLI handed an id
        // belonging to another vendor's store.
        // #2515 C2. `codex resume <id>` continues a recorded session:
        // "Session id (UUID) or session name. UUIDs take precedence if it
        // parses" (`codex resume --help`, 0.153.4), resolved by id over the
        // WHOLE store rather than per-cwd, which is what makes a bare resume
        // line work from anywhere.
        //
        // A subcommand, not a flag, and that is the one structural difference
        // from every other arm here — it is why `panerestore.ts` excises a
        // trailing `resume <id>` positionally rather than by flag name.
        //
        // No `-C <cwd>`: this row came out of the human's OWN store and the
        // pane is opened in the session's own recorded directory by the
        // caller, so codex is already launched where the session ran and has
        // no cwd question to prompt about. No `-p`/profile either — that is
        // loomux's group wiring, and a session with a recorded orchestration
        // membership never reaches this string (see the module doc above).
        //
        // No posture arm, and that is #460's rule rather than an omission:
        // nothing records a launch intent for a codex pane, so there is no
        // unambiguous ON record to honor and a bare resume is the smaller
        // grant. An approval posture is never inferred here.
        //
        // Without this arm the `_` fallback below would answer for codex —
        // emitting `claude --resume <id>`, i.e. the WRONG CLI handed an id
        // belonging to another vendor's store.
        "codex" => format!("codex resume {session_id}"),
        "pi" => format!("pi --session {session_id}"),
        _ => {
            let base = format!("claude --resume {session_id}");
            if claude_posture_in(store, session_id) == Some(true) {
                format!("{base} {}", crate::orchestration::single_pane_autopilot_flags("claude"))
            } else {
                base
            }
        }
    }
}

/// Most rows `list_sessions` returns — and, since #493, also the scan's PARSE
/// BUDGET. The cap itself is not new (the pre-#493 scan sorted by mtime and
/// truncated to the same 300); what's new is that the rows beyond it are no
/// longer parsed first and thrown away.
///
/// `pub` so the #493 tests can pin "parses are bounded by the row limit" against
/// the limit itself rather than against a hard-coded 300 that would silently
/// stop meaning anything if this changed.
pub const LIST_LIMIT: usize = 300;

/// What one session file's head-parse yielded — everything that depends on the
/// file's CONTENT and nothing that doesn't (see `to_session_info` for the
/// deliberately-not-cached derivations).
struct Parsed {
    id: String,
    title: String,
    cwd: String,
    /// Orchestration role detected in the transcript, and the group id the
    /// transcript itself named (a kickoff). `orch_role: Some`/`orch_gid: None`
    /// is the notice-only detection — role known, group not stated.
    orch_role: Option<String>,
    orch_gid: Option<String>,
}

/// One session's cached head-parse (#493). Keyed by the session file's own
/// path; validated by `(modified_ms, len)`, so an appended-to or replaced
/// transcript is re-parsed and only a byte-for-byte-unchanged file is trusted.
///
/// What is deliberately NOT in here: `resume_command` and the on-disk group
/// check. Both are derived from state that changes independently of the
/// transcript (loomux's launch-intent record, a group directory that can be
/// deleted), so caching them would let this file answer with something that was
/// true once. They're re-derived on every scan instead — see `to_session_info`.
#[derive(Serialize, Deserialize, Clone)]
struct IndexEntry {
    /// Lossy-stringified for JSON. A path that doesn't survive that round trip
    /// (not reachable through Windows' own UTF-16 paths in practice) simply never
    /// matches its candidate again, so that one session is re-parsed every scan —
    /// a cost, never a wrong row.
    path: String,
    modified_ms: u64,
    len: u64,
    id: String,
    title: String,
    cwd: String,
    #[serde(default)]
    orch_role: Option<String>,
    #[serde(default)]
    orch_gid: Option<String>,
}

/// The persisted index. `version` is a hard gate, not a hint: a file written by
/// a different shape of this struct is discarded wholesale rather than
/// partially trusted, which is what makes adding a field to `IndexEntry` later
/// a safe one-line change instead of a migration.
#[derive(Default, Serialize, Deserialize)]
struct SessionIndex {
    version: u32,
    entries: Vec<IndexEntry>,
}

const SESSION_INDEX_VERSION: u32 = 1;

thread_local! {
    /// Test seam for `session_index_path()`, same thread-scoping rationale as
    /// `LAUNCH_INTENT_PATH_OVERRIDE` — and doubly necessary here: a test that
    /// scanned against the REAL index would both read another run's cached rows
    /// and write its fixture's rows back over the developer's own file.
    static SESSION_INDEX_PATH_OVERRIDE: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Test-only seam: fixture the file the session index lives in, for the calling
/// thread only. See `set_claude_projects_root_for_test` for why this is a real
/// `pub` function rather than `#[cfg(test)]`.
#[doc(hidden)] // pub for integration tests
pub fn set_session_index_path_for_test(path: Option<PathBuf>) {
    SESSION_INDEX_PATH_OVERRIDE.with(|c| *c.borrow_mut() = path);
}

fn session_index_path() -> PathBuf {
    if let Some(p) = SESSION_INDEX_PATH_OVERRIDE.with(|c| c.borrow().clone()) {
        return p;
    }
    crate::obs::data_root().join("session-index.json")
}

/// Best-effort load, keyed by path for O(1) lookup during the scan. Every
/// failure mode — absent, corrupt, or written by another version — degrades to
/// an empty index, i.e. "parse everything this once", never to a wrong answer.
/// A corrupt file is quarantined by `load_or_quarantine`, the same fail-safe
/// `tabs.json`/`launch-intent.json` use.
fn load_session_index() -> HashMap<String, IndexEntry> {
    let path = session_index_path();
    let Some(raw) = crate::uistate::load_or_quarantine(&path) else {
        return HashMap::new();
    };
    let Ok(index) = serde_json::from_str::<SessionIndex>(&raw) else {
        return HashMap::new();
    };
    if index.version != SESSION_INDEX_VERSION {
        return HashMap::new();
    }
    index.entries.into_iter().map(|e| (e.path.clone(), e)).collect()
}

/// Persist the index, atomically (`write_atomic`: a crash mid-write leaves the
/// old valid file, never a truncated one — the #133 hazard).
///
/// Entries are sorted by path so the serialized bytes are a function of the
/// content alone, which is what lets the caller skip the write entirely when
/// nothing changed. Best-effort: a failed write costs the NEXT scan its cache,
/// nothing more, so it is never surfaced as an error to the UI.
fn save_session_index(entries: Vec<IndexEntry>) {
    let mut entries = entries;
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let index = SessionIndex { version: SESSION_INDEX_VERSION, entries };
    if let Ok(json) = serde_json::to_string(&index) {
        let _ = crate::uistate::write_atomic(&session_index_path(), &json);
    }
}

/// Read one candidate's head. `None` drops the row: a copilot directory whose
/// `workspace.yaml` is gone or carries no `id` (exactly the pre-#493
/// `read_copilot_session` behavior). A claude row is never dropped here — an
/// unreadable jsonl yields the same "(no prompt)" row it did before, since its
/// id comes from the filename and needs no parse at all.
///
/// A dropped candidate gets no index entry, so it is re-read on every scan.
/// That's deliberate: caching "this wasn't parseable" would mean a session
/// finishing its `workspace.yaml` write stayed invisible until something else
/// changed. The cost is bounded by how many malformed files exist.
fn parse_candidate(c: &Candidate) -> Option<Parsed> {
    if c.source == "claude" {
        let (title, cwd, orch) = scan_claude_jsonl(&c.path);
        let (orch_role, orch_gid) = match orch {
            Some((role, gid)) => (Some(role), gid),
            None => (None, None),
        };
        return Some(Parsed { id: c.id.clone()?, title, cwd, orch_role, orch_gid });
    }
    if c.source == "pi" {
        let head = scan_pi_jsonl(&c.path);
        let (orch_role, orch_gid) = match head.orch {
            Some((role, gid)) => (Some(role), gid),
            None => (None, None),
        };
        // The header's id WINS over the one collection read off the filename,
        // and falls back to it when the header carries none (a file whose first
        // line was truncated mid-write). The filename is a convenience; the
        // header is what pi itself matched `--session <id>` against when it
        // wrote the file, so a renamed or hand-copied file yields a resume
        // command that works rather than one that names a session pi has never
        // heard of. A row with NEITHER is dropped, like a copilot directory
        // whose `workspace.yaml` carries no `id`.
        let id = match (head.id.is_empty(), c.id.clone()) {
            (false, _) => head.id,
            (true, Some(from_name)) => from_name,
            (true, None) => return None,
        };
        return Some(Parsed { id, title: head.title, cwd: head.cwd, orch_role, orch_gid });
    }
    if c.source == "codex" {
        let head = scan_codex_jsonl(&c.path);
        let (orch_role, orch_gid) = match head.orch {
            Some((role, gid)) => (Some(role), gid),
            None => (None, None),
        };
        // Same two-source rule as pi's arm above: the header's id WINS over the
        // one collection read off the file name, and falls back to it when the
        // header carries none. `codex resume <id>` is matched against what the
        // header recorded, so a renamed or hand-copied rollout yields a resume
        // command that works rather than one naming a thread codex has never
        // heard of.
        //
        // The fallback is not an edge case for codex the way it is for pi: a
        // COMPRESSED rollout has no header this crate can read, so every
        // session older than a week takes the file-name branch. That is
        // precisely why the row is not dropped when the head is empty — see
        // `collect_codex_candidates`.
        let id = match (head.id.is_empty(), c.id.clone()) {
            (false, _) => head.id,
            (true, Some(from_name)) => from_name,
            (true, None) => return None,
        };
        return Some(Parsed { id, title: head.title, cwd: head.cwd, orch_role, orch_gid });
    }
    let s = read_copilot_session(c.path.parent()?)?;
    Some(Parsed {
        id: s.id,
        title: tidy_title(&s.title, 90),
        cwd: s.cwd,
        // Copilot transcripts carry no loomux kickoff to detect a role from —
        // the pre-#493 scan set both of these to None for every copilot row too.
        orch_role: None,
        orch_gid: None,
    })
}

/// Build the row the frontend sees from a cached/just-parsed head plus the
/// state that must NOT be cached with it.
///
/// #457: `resume_command` re-derives loomux's own recorded launch intent
/// (autopilot posture, if any unambiguous record exists) via the shared
/// `build_resume_command` — see the module doc above. `=`, never a space,
/// between `--resume` and a copilot id (#458): copilot's CLI reference
/// documents the flag as optional-value — `` `-r`, `--resume[=VALUE]` ``
/// (raw-fetched via
/// `curl -sL https://docs.github.com/api/article/body?pathname=/en/copilot/reference/copilot-cli-reference/cli-command-reference`,
/// grepped for `--resume`) — and the CLI's OWN generated hint after a
/// `-p`/`--prompt` run is spelled the same unambiguous way: "The exit summary
/// includes a `copilot --resume=SESSION-ID` hint for continuing the session."
/// The docs never show `--resume <id>` as a literal invocation (one unrelated
/// prose line pairs `--remote` with `--resume <TASK-ID>` informally, not as a
/// syntax example), so whether the space form is silently mis-parsed by the
/// underlying arg parser is UNVERIFIED rather than confirmed broken.
/// `--resume=<id>` is documented, costs nothing, and can never be misread as a
/// bare `--resume` (its own documented failure mode: an interactive picker, or
/// — where no TTY is available for one — a loud error, never a silent
/// wrong-session attach) plus a stray positional.
fn to_session_info(source: &str, e: &IndexEntry, intent: &LaunchIntentStore) -> SessionInfo {
    // Notice-only detections carry no group id; derive it from the session's
    // cwd, keeping it only if that group exists on disk. #493: this is derived
    // EVERY scan and never cached — a group directory can be deleted while the
    // transcript that named it stays byte-identical, so a cached `orch_group`
    // would keep claiming a group that isn't there any more.
    // #904: both arms re-validate. The `Some(gid)` arm reads a group id back
    // out of the PERSISTED session index — a file an older build wrote, and one
    // nothing re-checks on load — and the derived arm builds a path from it. An
    // id that no longer satisfies `GroupId::parse` reads as "no group" rather
    // than travelling on to `resume_orch_session`, which would join it.
    let (orch_role, orch_group) = match (&e.orch_role, &e.orch_gid) {
        (Some(role), Some(gid)) => (
            Some(role.clone()),
            crate::orchestration::GroupId::parse(gid)
                .ok()
                .map(|g| g.into_string()),
        ),
        (Some(role), None) if !e.cwd.is_empty() => {
            let gid = crate::orchestration::group_id_for_repo(&e.cwd);
            let exists = crate::orchestration::GroupId::parse(&gid).is_ok_and(|g| {
                // #904: through the one assembly point, not a local join —
                // this file is outside `orchestration`, which is exactly the
                // kind of distance a second opinion grows in.
                crate::orchestration::group_dir_at(
                    &crate::orchestration::OrchRegistry::default_root(),
                    &g,
                )
                .join("group.json")
                .is_file()
            });
            (Some(role.clone()), exists.then_some(gid))
        }
        (Some(role), None) => (Some(role.clone()), None),
        (None, _) => (None, None),
    };
    SessionInfo {
        resume_command: build_resume_command(source, &e.id, &e.cwd, intent),
        id: e.id.clone(),
        source: source.to_string(),
        title: e.title.clone(),
        cwd: e.cwd.clone(),
        modified_ms: e.modified_ms,
        orch_role,
        orch_group,
    }
}

/// The newest `limit` opencode sessions in the human's own store, as rows the
/// Sessions tab can show (#722 slice C2).
///
/// **No candidates, no index entry — deliberately.** `session-index.json`
/// (#493) exists to avoid re-reading the head of a TRANSCRIPT that hasn't
/// changed, a per-file cost this source does not have: one indexed `SELECT`
/// returns every column these rows need, for every session, at once. Reusing
/// the index here would also be wrong-shaped rather than merely unnecessary —
/// it is keyed by file PATH and validated by `(mtime, len)`, and every session
/// in this store shares one file whose mtime moves on every write, so all N
/// rows would collide on a single key and invalidate together on any one
/// session's turn.
///
/// Reads through `opencodedb::open_readonly` — the one sanctioned path to this
/// store (slices B and C), never a second connection mechanism. Every
/// `Unavailable` degrades to no rows: an absent store (opencode has never run
/// here) reads exactly like a missing `~/.claude/projects`, and a drifted
/// schema is a vendor's internal detail moving under us, never a reason to
/// fail a scan that has three other sources to report.
fn scan_opencode(limit: usize, intent: &LaunchIntentStore) -> Vec<SessionInfo> {
    let Some(db) = opencode_store_path() else {
        return Vec::new();
    };
    let Ok(rows) = crate::opencodedb::recent_sessions(&db, limit) else {
        return Vec::new();
    };
    rows.into_iter()
        .map(|r| {
            let title = tidy_title(&r.title, 90);
            SessionInfo {
                resume_command: build_resume_command("opencode", &r.id, &r.directory, intent),
                id: r.id,
                source: "opencode".to_string(),
                // `title` is `NOT NULL` but a session titles itself from its
                // first turn, so a store can hold a genuinely empty one —
                // named the same way an untitled copilot session is.
                title: if title.is_empty() { "OpenCode session".to_string() } else { title },
                cwd: r.directory,
                modified_ms: r.updated_ms,
                // A session in the GLOBAL store was written by a pane that had
                // no `OPENCODE_DB` — which is to say never by a loomux group
                // agent, since every one of those is pointed at its group's own
                // file. So there is no orchestration identity to be found here.
                // Unlike copilot's `None` (a transcript this scanner simply
                // doesn't parse), that is structural, not a gap.
                orch_role: None,
                orch_group: None,
            }
        })
        .collect()
}

/// Antigravity conversations (#3919). Their rows come from the agy store on
/// every scan, and not from the session index. A workspace folder names only
/// its last conversation there, and a `brain/` folder names no folder at all.
/// Nothing in the store is parsed beyond its names and modification times.
fn scan_agy(limit: usize, intent: &LaunchIntentStore) -> Vec<SessionInfo> {
    let Some(root) = loomux_engine::sessions::agy_store_root() else {
        return Vec::new();
    };
    loomux_engine::sessions::agy_conversations(&root, limit)
        .into_iter()
        .map(|c| SessionInfo {
            resume_command: build_resume_command("agy", &c.id, &c.cwd, intent),
            id: c.id,
            source: "agy".to_string(),
            // agy documents no title for a conversation. The row names the
            // source and claims nothing else.
            title: "Antigravity conversation".to_string(),
            cwd: c.cwd,
            modified_ms: c.modified_ms,
            orch_role: None,
            orch_group: None,
        })
        .collect()
}

/// What one scan actually did. Exposed (via `list_sessions_for_test`) so the
/// #493 tests can pin the SHAPE of the work — "no file was opened twice", "the
/// parse count is bounded by the row limit, not by history" — instead of
/// asserting on a wall-clock duration, which would be flaky on CI and would
/// pass for the wrong reason on a fast disk.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ScanStats {
    /// Session files found on disk, before the row limit.
    pub files_seen: usize,
    /// Rows returned.
    pub rows: usize,
    /// Files whose head was actually opened and parsed this scan.
    pub parsed: usize,
    /// Files served from the persisted index without being opened.
    pub reused: usize,
    /// Root sessions read out of opencode's store this scan, before the row
    /// limit's final cut (#722 slice C2). Counted apart from `files_seen`/
    /// `parsed`/`reused` because none of those three describe it: it is one
    /// query, not a file per session, so there is nothing to head-parse and
    /// nothing an index could save.
    pub opencode: usize,
}

/// Scan of every session this machine has recorded — claude's, copilot's and
/// pi's files, plus opencode's store (#722 slice C2, merged at the end) — with
/// the file half bounded two ways (#493).
///
/// The cost this replaces (issue #342, measured in #493): a machine with a long
/// orchestration history accumulates thousands of `.claude/projects/**/*.jsonl`
/// files across every past project, and the pre-#493 scan opened and head-read
/// EVERY one of them on EVERY scan — 826 files in 13–17s on the machine #493
/// was reported from, for a list that has always shown at most 300 rows.
///
/// Two bounds, in this order:
///
///  1. **Metadata first.** Candidates are collected from directory enumeration
///     alone, sorted by mtime, and cut to `LIST_LIMIT` BEFORE anything is
///     parsed. The rows a growing history adds now cost one `stat` each, not a
///     head-parse — so the scan stops degrading monotonically with history,
///     which was #493's third question.
///  2. **A persisted index.** Each survivor's head-parse is cached in
///     `session-index.json`, keyed by path and validated by `(mtime, len)`, so
///     an unchanged file is never opened again on a later launch. A steady-state
///     launch parses only what actually changed since the last one.
///
/// The row set is unchanged: same "newest 300 by mtime" the pre-#493 scan
/// returned, in the same order (same comparator over the same enumeration
/// order), because sorting on metadata sorts on the identical `modified_ms` the
/// rows carried before.
///
/// A breadcrumb records the timing and the parsed/reused split, so a
/// slow-startup report still has an actual number to point at (and so a
/// regression that quietly stops using the index is visible in the log).
fn scan_sessions() -> (Vec<SessionInfo>, ScanStats) {
    let mut candidates = Vec::new();
    collect_claude_candidates(&mut candidates);
    collect_copilot_candidates(&mut candidates);
    collect_pi_candidates(&mut candidates);
    collect_codex_candidates(&mut candidates);
    let files_seen = candidates.len();
    candidates.sort_by(|a, b| b.modified_ms.cmp(&a.modified_ms));
    candidates.truncate(LIST_LIMIT);

    let cached = load_session_index();
    // #456 review NB3 / #457: one load for the whole scan, not one per session
    // — the store is read-only here, so there's nothing to keep fresh across
    // iterations.
    let intent = load_launch_intent();
    let mut out = Vec::with_capacity(candidates.len());
    let mut fresh: Vec<IndexEntry> = Vec::with_capacity(candidates.len());
    let mut parsed = 0usize;
    let mut reused = 0usize;

    for c in &candidates {
        let key = c.path.to_string_lossy().into_owned();
        let hit = cached
            .get(&key)
            .filter(|e| e.modified_ms == c.modified_ms && e.len == c.len)
            .cloned();
        let entry = match hit {
            Some(e) => {
                reused += 1;
                e
            }
            None => {
                parsed += 1;
                let Some(p) = parse_candidate(c) else {
                    continue;
                };
                IndexEntry {
                    path: key,
                    modified_ms: c.modified_ms,
                    len: c.len,
                    id: p.id,
                    title: p.title,
                    cwd: p.cwd,
                    orch_role: p.orch_role,
                    orch_gid: p.orch_gid,
                }
            }
        };
        out.push(to_session_info(c.source, &entry, &intent));
        fresh.push(entry);
    }

    // Nothing parsed AND the same entry count means the index on disk already
    // equals what we'd write (the only way an entry can differ is by having been
    // re-parsed), so a steady-state launch does no write at all. The index is
    // also self-pruning: it only ever holds the file-backed rows this scan
    // considered, so it can't grow past `LIST_LIMIT` however long the history
    // gets. (A row the opencode merge below pushes past the limit still keeps
    // its entry — the index caches a PARSE, and that parse is still valid; what
    // it must never do is grow without bound, which it still cannot.)
    if parsed > 0 || fresh.len() != cached.len() {
        save_session_index(fresh);
    }

    // #722 slice C2. Merged by a re-sort rather than appended, so `LIST_LIMIT`
    // keeps meaning what it has always meant: the newest N sessions ON THIS
    // MACHINE, whichever CLI wrote them — not N per source, which would let a
    // long opencode history push out claude rows newer than every row it added
    // (or vice versa). The sort is stable and `out` is already newest-first, so
    // rows that tie on a timestamp keep exactly the order they had before this
    // source existed.
    let opencode = scan_opencode(LIST_LIMIT, &intent);
    let opencode_rows = opencode.len();
    out.extend(opencode);
    out.sort_by(|a, b| b.modified_ms.cmp(&a.modified_ms));
    out.truncate(LIST_LIMIT);

    // #3919. Antigravity rows, merged the same way as opencode's.
    out.extend(scan_agy(LIST_LIMIT, &intent));
    out.sort_by(|a, b| b.modified_ms.cmp(&a.modified_ms));
    out.truncate(LIST_LIMIT);

    let stats =
        ScanStats { files_seen, rows: out.len(), parsed, reused, opencode: opencode_rows };
    (out, stats)
}

/// Test-only entry point: the scan plus the stats a #493 test asserts on,
/// synchronously on the CALLING thread — which is also what makes the
/// thread-local test seams (`set_claude_projects_root_for_test`,
/// `set_session_index_path_for_test`, …) apply to it at all, unlike the
/// `spawn_blocking` production path below.
#[doc(hidden)] // pub for integration tests
pub fn list_sessions_for_test() -> (Vec<SessionInfo>, ScanStats) {
    scan_sessions()
}

fn list_sessions_sync() -> Vec<SessionInfo> {
    let start = std::time::Instant::now();
    let (sessions, s) = scan_sessions();
    crate::obs::breadcrumb(
        "startup",
        &format!(
            "list_sessions: {} file(s) seen, {} listed ({} parsed, {} from index, \
             {} from opencode's store) in {:?}",
            s.files_seen,
            s.rows,
            s.parsed,
            s.reused,
            s.opencode,
            start.elapsed()
        ),
    );
    sessions
}

/// Tauri dispatches a *synchronous* `#[tauri::command]` by calling it directly
/// on the webview main thread (see the identical note in `git.rs`, issue
/// #207/#399) — so the full disk scan above ran on the UI thread every time
/// this was invoked. Off-thread via `spawn_blocking`; a panicked scan degrades
/// to an empty list rather than propagating, matching every existing caller's
/// already-tolerant "best-effort, assume resumable on failure" handling.
#[tauri::command]
pub async fn list_sessions() -> Vec<SessionInfo> {
    crate::blocking::spawn_counted(list_sessions_sync)
        .await
        .unwrap_or_default()
}

#[cfg(test)]
mod launch_intent_tests {
    // #456/#457: the launch-intent record (claude session-keyed + copilot
    // cwd-keyed) + the ambiguity rule it feeds `scan_claude`/`scan_copilot`.
    // Each test binds BOTH `set_launch_intent_path_for_test` (the new store)
    // and `set_legacy_copilot_posture_path_for_test` (the migration source)
    // to fresh, not-yet-existing files inside a private tempdir, so tests
    // never share (or race on) the real `<data root>` files, and never
    // silently trigger a migration read against the real
    // `copilot-posture.json` on the machine running the suite.
    use super::{
        claude_posture_in, copilot_launch_posture, load_launch_intent, posture_key_for,
        record_claude_launch_posture_impl, record_copilot_launch_posture_impl, scan_sessions,
        set_claude_projects_root_for_test, set_copilot_session_state_root_for_test,
        set_codex_sessions_root_for_test, set_launch_intent_path_for_test,
        set_legacy_copilot_posture_path_for_test, set_opencode_store_for_test,
        set_pi_sessions_root_for_test, set_session_index_path_for_test, IntentKey, Posture,
        SessionInfo,
    };
    use std::fs;

    /// `claude_posture_in`, loading the store fresh — the claude-side
    /// counterpart of `copilot_launch_posture`, test-only (no production
    /// caller needs a fresh-load single lookup for claude; `scan_claude`
    /// loads once for the whole scan like `scan_copilot` does).
    #[cfg(test)]
    fn claude_launch_posture(session_id: &str) -> Option<bool> {
        claude_posture_in(&load_launch_intent(), session_id)
    }

    /// Bind the launch-intent store's test seams to fresh, not-yet-existing
    /// files inside a fresh tempdir (both the new store AND the legacy
    /// migration source, so a test that isn't specifically about migration
    /// starts from a deterministic "no record anywhere" state), and return
    /// the guard the caller must hold to keep the tempdir alive.
    fn posture_seam() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        set_launch_intent_path_for_test(Some(d.path().join("launch-intent.json")));
        set_legacy_copilot_posture_path_for_test(Some(d.path().join("copilot-posture.json")));
        // #493: the scan now consults a persisted index. Bound to this tempdir
        // too, so a scan test neither reads another run's cached rows nor writes
        // its fixtures over the developer's real `session-index.json`.
        set_session_index_path_for_test(Some(d.path().join("session-index.json")));
        // EVERY file-backed source, not just the two these tests assert about
        // (#2515 C2). `scan_rows` below is `scan_sessions()`, which is ONE pass
        // over all of them, so a root left unbound here is the developer's real
        // history walked by a unit test — slow, non-deterministic, and able to
        // push the test's own fixtures past `LIST_LIMIT`. claude and copilot are
        // bound per-test below; these three were not bound anywhere, and the
        // `scan_rows` doc claimed otherwise.
        //
        // codex is the one that made this urgent — `~/.codex` is where the
        // OpenAI desktop app writes, so it exists on a machine that has never
        // run `codex` from a terminal — but pi (#2126) and opencode (#722) had
        // the same hole and are fixed with it rather than left two-thirds true.
        //
        // The two directory roots are CREATED; opencode's is a database PATH
        // that nothing creates, so "no store" is its deterministic empty.
        let codex = d.path().join("codex-sessions");
        let pi = d.path().join("pi-sessions");
        fs::create_dir_all(&codex).unwrap();
        fs::create_dir_all(&pi).unwrap();
        set_codex_sessions_root_for_test(Some(codex));
        set_pi_sessions_root_for_test(Some(pi));
        set_opencode_store_for_test(Some(d.path().join("opencode").join("opencode.db")));
        d
    }

    fn clear_seam() {
        set_launch_intent_path_for_test(None);
        set_legacy_copilot_posture_path_for_test(None);
        set_session_index_path_for_test(None);
        set_codex_sessions_root_for_test(None);
        set_pi_sessions_root_for_test(None);
        set_opencode_store_for_test(None);
    }

    /// The rows the real `list_sessions` would return, for the scan tests
    /// below. #493 merged the per-CLI scans into one pass, so each of these
    /// tests must also fixture EVERY OTHER source's root to an empty tempdir —
    /// otherwise the scan walks the developer's real history, which is slow,
    /// non-deterministic, and big enough to push the test's own fixtures past
    /// the row limit.
    ///
    /// claude and copilot are bound per-test; codex, pi and opencode are bound
    /// once in `posture_seam` (#2515 C2 — see the comment there for why all
    /// three, and why this sentence used to name only two).
    fn scan_rows() -> Vec<SessionInfo> {
        scan_sessions().0
    }

    #[test]
    fn no_record_is_none() {
        let _d = posture_seam();
        assert_eq!(copilot_launch_posture("C:/work/x"), None);
        assert_eq!(claude_launch_posture("some-session-id"), None, "same rule for claude's session key");
        clear_seam();
    }

    #[test]
    fn a_single_recorded_value_round_trips() {
        let _d = posture_seam();
        record_copilot_launch_posture_impl("C:/work/x", true).unwrap();
        assert_eq!(copilot_launch_posture("C:/work/x"), Some(true));

        record_copilot_launch_posture_impl("C:/work/y", false).unwrap();
        assert_eq!(copilot_launch_posture("C:/work/y"), Some(false));
        clear_seam();
    }

    #[test]
    fn concurrent_records_do_not_lose_each_other() {
        // #746's reentrancy pin. Recording a posture is load → patch → cap →
        // write-the-whole-file-back, and what made it one unit was Tauri
        // running the synchronous command alone on the webview thread. Off-
        // thread that exclusion is gone, so `LAUNCH_INTENT_LOCK` has to be it:
        // without it two writers both load the pre-write store and the second
        // rename discards the first's entry, i.e. a launch whose posture was
        // recorded and then silently was not.
        //
        // The property is an equality on the whole key set — every id written
        // must be readable afterwards — so a partial loss is as red as a total
        // one. The seams are thread-local (see `set_launch_intent_path_for_test`),
        // so each worker binds them to the SAME file inside this test's tempdir.
        let d = tempfile::tempdir().unwrap();
        let store = d.path().join("launch-intent.json");
        let legacy = d.path().join("copilot-posture.json");
        set_launch_intent_path_for_test(Some(store.clone()));
        set_legacy_copilot_posture_path_for_test(Some(legacy.clone()));

        const WRITERS: usize = 8;
        const PER_WRITER: usize = 25; // 200 keys, under LAUNCH_INTENT_CAP (300)
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(WRITERS));
        let mut handles = Vec::new();
        for w in 0..WRITERS {
            let (store, legacy, barrier) = (store.clone(), legacy.clone(), barrier.clone());
            handles.push(std::thread::spawn(move || {
                set_launch_intent_path_for_test(Some(store));
                set_legacy_copilot_posture_path_for_test(Some(legacy));
                barrier.wait();
                for i in 0..PER_WRITER {
                    record_claude_launch_posture_impl(&format!("sess-{w}-{i}"), i % 2 == 0)
                        .unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let loaded = load_launch_intent();
        let missing: Vec<String> = (0..WRITERS)
            .flat_map(|w| (0..PER_WRITER).map(move |i| format!("sess-{w}-{i}")))
            .filter(|id| claude_posture_in(&loaded, id).is_none())
            .collect();
        assert!(
            missing.is_empty(),
            "{} of {} recorded postures were lost to a concurrent write — a read-modify-write \
             needs a lock, not just an atomic rename (missing e.g. {:?})",
            missing.len(),
            WRITERS * PER_WRITER,
            &missing[..missing.len().min(5)]
        );
        // …and each survivor kept its OWN value, not another writer's.
        for w in 0..WRITERS {
            for i in 0..PER_WRITER {
                assert_eq!(
                    claude_posture_in(&loaded, &format!("sess-{w}-{i}")),
                    Some(i % 2 == 0),
                    "sess-{w}-{i} came back with the wrong posture"
                );
            }
        }
        clear_seam();
    }

    #[test]
    fn claude_session_key_round_trips() {
        let _d = posture_seam();
        record_claude_launch_posture_impl("sess-a", true).unwrap();
        assert_eq!(claude_launch_posture("sess-a"), Some(true));

        record_claude_launch_posture_impl("sess-b", false).unwrap();
        assert_eq!(claude_launch_posture("sess-b"), Some(false));
        // Distinct ids never collide, unlike two copilot sessions sharing a cwd.
        assert_eq!(claude_launch_posture("sess-a"), Some(true), "sess-b's write must not disturb sess-a");
        clear_seam();
    }

    /// THE property the orchestrator asked to see pinned explicitly (design
    /// intake, #457): a `Session`-keyed entry can NEVER become `Conflicted`,
    /// because a session id is unique by construction — two writes for the
    /// SAME id can only be a repeat of the same launch's own record, never a
    /// genuine disagreement between two different sessions the way two
    /// copilot launches can disagree in the same cwd. A disagreeing repeat
    /// write (which should never happen in practice, since launcher.ts
    /// writes each minted id's record exactly once) still resolves to the
    /// LATEST value, never to `None` — proving by observation that this key
    /// shape has no ambiguous state to fall into, unlike `conflicting_
    /// records_for_the_same_cwd_resolve_to_none_not_latest` below.
    #[test]
    fn session_keyed_entries_are_never_conflicted() {
        let _d = posture_seam();
        record_claude_launch_posture_impl("sess-x", true).unwrap();
        record_claude_launch_posture_impl("sess-x", false).unwrap();
        assert_eq!(
            claude_launch_posture("sess-x"),
            Some(false),
            "a repeat write for the SAME session id overwrites (last write wins) — it must never \
             resolve to None the way a genuinely ambiguous cwd-keyed record does"
        );
        clear_seam();
    }

    #[test]
    fn lookup_is_case_and_slash_insensitive_on_windows_only() {
        // The real posture_key follows the actual build target (cfg!(windows)),
        // so this end-to-end test's expectation must too — it's genuinely
        // different behavior on Windows vs. everywhere else (review B2), not a
        // bug on either side.
        let _d = posture_seam();
        record_copilot_launch_posture_impl("C:/Work/Project", true).unwrap();
        let looked_up = copilot_launch_posture("c:\\work\\project");
        if cfg!(windows) {
            assert_eq!(looked_up, Some(true), "Windows: case/slash-insensitive path equality is correct");
        } else {
            assert_eq!(looked_up, None, "non-Windows: a case-differing path must NOT match (review B2)");
        }
        clear_seam();
    }

    /// THE B2 property (review): a posture record only ever applies to the
    /// EXACT directory it was recorded for — never to a merely
    /// similarly-spelled one. Case is the concrete way this broke (review
    /// B2): folding case in the permission key would let `/Proj` and `/proj`
    /// — genuinely DIFFERENT directories on a case-sensitive filesystem —
    /// collide onto one key, so a session from one could inherit the
    /// other's `--allow-all-paths` grant. Exercised directly against BOTH
    /// branches of `posture_key_for` (not `cfg(windows)`-gated), so this is
    /// mutation-verified and enforced on every host that runs the suite —
    /// including this one — rather than only on whichever OS happens to
    /// build it.
    #[test]
    fn posture_key_never_folds_two_distinct_directories_into_one_on_a_case_sensitive_platform() {
        // Windows (case-insensitive filesystem): folding is correct — these
        // spellings genuinely name the SAME directory.
        assert_eq!(
            posture_key_for("C:/Work/Project", true),
            posture_key_for("c:\\work\\project", true),
            "same directory, different spelling, same platform key — expected on Windows"
        );
        // Everywhere else (case-sensitive filesystem): these are DIFFERENT
        // directories and must never produce the same key.
        assert_ne!(
            posture_key_for("/home/user/Project", false),
            posture_key_for("/home/user/project", false),
            "different directories must never fold onto the same permission key off Windows"
        );
    }

    #[test]
    fn empty_cwd_never_matches() {
        let _d = posture_seam();
        record_copilot_launch_posture_impl("", true).unwrap();
        assert_eq!(copilot_launch_posture(""), None);
        clear_seam();
    }

    /// THE rule this whole module exists to enforce: a folder launched with
    /// autopilot on, then later off (or vice versa), must NOT resolve to
    /// whichever came last — that would silently hand `--allow-all-paths` to
    /// a session the human deliberately launched without it the moment an
    /// OLDER, differently-postured session in the same folder gets restored.
    /// Disagreement must resolve to `None` (no flags), permanently, for that
    /// cwd — the smaller grant, never the larger one.
    #[test]
    fn conflicting_records_for_the_same_cwd_resolve_to_none_not_latest() {
        let _d = posture_seam();
        record_copilot_launch_posture_impl("C:/work/x", true).unwrap();
        record_copilot_launch_posture_impl("C:/work/x", false).unwrap();
        assert_eq!(
            copilot_launch_posture("C:/work/x"),
            None,
            "ambiguous history must never resolve to the larger (autopilot) grant"
        );

        // Same in the other order — order must not matter, only agreement.
        let _d2 = posture_seam();
        record_copilot_launch_posture_impl("C:/work/y", false).unwrap();
        record_copilot_launch_posture_impl("C:/work/y", true).unwrap();
        assert_eq!(copilot_launch_posture("C:/work/y"), None);
        clear_seam();
    }

    #[test]
    fn store_caps_and_evicts_the_least_recently_touched_cwd() {
        let _d = posture_seam();
        // One past the cap, each a distinct cwd so none collide/cancel out.
        for i in 0..=super::LAUNCH_INTENT_CAP {
            record_copilot_launch_posture_impl(&format!("C:/work/{i}"), true).unwrap();
        }
        let store = super::load_launch_intent();
        assert_eq!(store.entries.len(), super::LAUNCH_INTENT_CAP, "must stay capped, not grow unbounded — one entry per cwd");
        // The very first recorded (cwd "C:/work/0") was never touched again — evicted.
        assert_eq!(copilot_launch_posture("C:/work/0"), None);
        // The most recently touched survives.
        assert_eq!(copilot_launch_posture(&format!("C:/work/{}", super::LAUNCH_INTENT_CAP)), Some(true));
        clear_seam();
    }

    #[test]
    fn re_touching_a_cwd_protects_it_from_eviction() {
        // A repeat write of the SAME value must count as a touch (bumping
        // eviction priority), not merely dedupe silently — otherwise an
        // actively-relaunched folder could still be evicted ahead of one
        // nobody has opened in months, which defeats the point of LRU.
        let _d = posture_seam();
        record_copilot_launch_posture_impl("C:/work/active", true).unwrap();
        for i in 0..super::LAUNCH_INTENT_CAP {
            record_copilot_launch_posture_impl(&format!("C:/work/filler{i}"), true).unwrap();
            // Re-confirm the active cwd on every iteration — it must never
            // be the least-recently-touched entry.
            record_copilot_launch_posture_impl("C:/work/active", true).unwrap();
        }
        assert_eq!(
            copilot_launch_posture("C:/work/active"),
            Some(true),
            "a repeatedly re-touched cwd must survive eviction even under sustained store pressure"
        );
        clear_seam();
    }

    /// THE B1 property (review): a cwd with conflicting posture history
    /// never yields flags — no matter how much OTHER store activity happens
    /// afterward, including enough to push the store arbitrarily far past
    /// its cap. Mutation-verified against the pre-fix design: reverting to
    /// "one entry per WRITE, oldest evicted individually" (rather than one
    /// sticky `Conflicted` entry per cwd, decided at write time) makes this
    /// red — the OFF half of the conflict ages out of the flat log first,
    /// leaving a lone surviving ON record that resolves to `Some(true)`.
    /// This generalizes the review's own repro (which pushed just short of
    /// one cap's worth of other activity) by pushing several cap's worth,
    /// proving the guarantee holds under sustained pressure, not merely at
    /// the boundary.
    #[test]
    fn conflicted_cwd_never_yields_flags_no_matter_how_much_other_activity_follows() {
        let _d = posture_seam();
        record_copilot_launch_posture_impl("C:/work/conflicted", false).unwrap();
        record_copilot_launch_posture_impl("C:/work/conflicted", true).unwrap();
        assert_eq!(copilot_launch_posture("C:/work/conflicted"), None);

        // The precise pressure that exposes a flat, per-write log (review
        // B1's actual failure shape): exactly enough OTHER activity to push
        // eviction to the boundary where it would claim just ONE record —
        // the older of the two conflicting writes — leaving a lone survivor.
        // A test that pushes activity far past this boundary evicts BOTH
        // sides together and passes for the wrong reason (nothing left to
        // resolve at all) — this exact size is what must be asserted at.
        for i in 0..super::LAUNCH_INTENT_CAP - 1 {
            record_copilot_launch_posture_impl(&format!("C:/other/{i}"), true).unwrap();
        }
        assert_eq!(
            copilot_launch_posture("C:/work/conflicted"),
            None,
            "eviction at the exact boundary that claims only the older half of a conflict must \
             not resolve the cwd to the surviving (larger-grant) half"
        );

        // Now generalize past the boundary: keep pushing activity for a long
        // stretch afterward — the property must hold arbitrarily far out,
        // not just at the one boundary above.
        for round in 0..3 {
            for i in 0..super::LAUNCH_INTENT_CAP {
                record_copilot_launch_posture_impl(&format!("C:/later/{round}/{i}"), true).unwrap();
            }
        }
        assert_eq!(
            copilot_launch_posture("C:/work/conflicted"),
            None,
            "a conflicted cwd must never resolve to a grant, no matter how much other store \
             activity happens after it — eviction may only ever move it to NO record, never to \
             a single surviving value"
        );
        clear_seam();
    }

    /// THE property the module doc states but, until this test, nothing
    /// pinned: **eviction is one shared pool across BOTH key shapes**
    /// (`cap_and_evict` sorts on `touched_ms` alone — it has no idea
    /// `IntentKey::Session` and `IntentKey::Cwd` are different variants).
    /// Every eviction test above (`store_caps_and_evicts_the_least_recently_
    /// touched_cwd`, `re_touching_a_cwd_protects_it_from_eviction`,
    /// `conflicted_cwd_never_yields_flags_no_matter_how_much_other_activity_
    /// follows`) only ever populated ONE key shape at a time — none of them
    /// could have caught a shape-biased eviction change.
    ///
    /// This matters specifically, not generically: **eviction is exactly
    /// where #460's own B1 finding broke this store's guarantee before** —
    /// cap eviction silently un-conflicting a directory into a grant, caught
    /// only by a runnable counter-test that drove the store past its cap and
    /// asserted the SPECIFIC value the broken design produced. #457 widened
    /// the key space eviction operates over; leaving the mixed-shape case
    /// unpinned in the PR that does the widening is exactly how a future
    /// "prefer evicting session keys" (or the reverse) optimization changes
    /// LRU behavior with nothing going red.
    ///
    /// Both directions, because a one-directional pin could pass by
    /// accident (e.g. a mutation that only biases eviction ONE way):
    /// an old `Session` entry evicted by a volume of fresh `Cwd` writes, and
    /// an old `Cwd` entry evicted by a volume of fresh `Session` writes —
    /// each proving eviction crosses the shape boundary, not merely that it
    /// works within one shape.
    ///
    /// Mutation-verified: sorting eviction by `(is_session, touched_ms)`
    /// instead of `touched_ms` alone — biasing eviction toward `Session`
    /// entries regardless of freshness, the exact "optimization" this test
    /// exists to catch — leaves the FIRST direction's assertion accidentally
    /// still true (the lone session entry gets evicted either way) but makes
    /// the SECOND direction's assertion fail: the old `Cwd` entry survives
    /// (a stale grant kept alive) while a freshly-written `Session` entry is
    /// evicted instead. This is exactly why both directions are asserted,
    /// not one.
    #[test]
    fn mixed_key_shapes_share_one_eviction_pool() {
        let _d = posture_seam();
        // Direction 1: one old Session entry, then enough fresh Cwd writes
        // to push the store one past the cap.
        record_claude_launch_posture_impl("sess-old", true).unwrap();
        for i in 0..super::LAUNCH_INTENT_CAP {
            record_copilot_launch_posture_impl(&format!("C:/work/{i}"), true).unwrap();
        }
        assert_eq!(
            claude_launch_posture("sess-old"),
            None,
            "a Session-keyed entry must be evictable under Cwd-keyed pressure — one shared pool, \
             not a separate, effectively-uncapped bucket per key shape"
        );
        assert_eq!(
            copilot_launch_posture(&format!("C:/work/{}", super::LAUNCH_INTENT_CAP - 1)),
            Some(true),
            "the newest Cwd entry must survive — eviction removed exactly the oldest overall"
        );
        clear_seam();

        // Direction 2: the reverse — one old Cwd entry, then enough fresh
        // Session writes to push the store one past the cap.
        let _d2 = posture_seam();
        record_copilot_launch_posture_impl("C:/work/old", true).unwrap();
        for i in 0..super::LAUNCH_INTENT_CAP {
            record_claude_launch_posture_impl(&format!("sess-{i}"), true).unwrap();
        }
        assert_eq!(
            copilot_launch_posture("C:/work/old"),
            None,
            "same property, opposite direction — a Cwd-keyed entry must be evictable under \
             Session-keyed pressure"
        );
        assert_eq!(
            claude_launch_posture(&format!("sess-{}", super::LAUNCH_INTENT_CAP - 1)),
            Some(true),
            "the newest Session entry must survive"
        );
        clear_seam();
    }

    /// The restore-path regression pin (#456): a Sessions-tab resume of a
    /// copilot session must carry the SAME autopilot flags a fresh launch in
    /// that folder would, when — and only when — loomux's own record is
    /// unambiguous. This exercises `scan_copilot` end to end, the exact
    /// function `list_sessions` (and so the Sessions tab / app restore) call.
    #[test]
    fn scan_copilot_restores_autopilot_flags_only_when_unambiguous() {
        let session_root = tempfile::tempdir().unwrap();
        set_copilot_session_state_root_for_test(Some(session_root.path().to_path_buf()));
        // Empty claude root: this test is about copilot rows, and #493's single
        // scan pass would otherwise reach the real `~/.claude` (see `scan_rows`).
        let claude_root = tempfile::tempdir().unwrap();
        set_claude_projects_root_for_test(Some(claude_root.path().to_path_buf()));
        let posture_dir = posture_seam();

        let write_session = |id: &str, cwd: &str| {
            let dir = session_root.path().join(id);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("workspace.yaml"),
                format!("id: {id}\nname: test session\ncwd: {cwd}\n"),
            )
            .unwrap();
        };

        // Unambiguous ON: the resumed command must carry the same flags a
        // fresh launch builds (`COPILOT_GROUP_AUTOPILOT_FLAGS`).
        write_session("sess-on", "C:/work/on");
        record_copilot_launch_posture_impl("C:/work/on", true).unwrap();

        // Unambiguous OFF: bare resume, exactly today's behavior.
        write_session("sess-off", "C:/work/off");
        record_copilot_launch_posture_impl("C:/work/off", false).unwrap();

        // No record at all: bare resume — the pre-#456 behavior, safe default.
        write_session("sess-unknown", "C:/work/unknown");

        // Ambiguous: bare resume, per the smaller-grant-wins rule, even
        // though the MOST RECENT record here is `true`.
        write_session("sess-ambiguous", "C:/work/ambiguous");
        record_copilot_launch_posture_impl("C:/work/ambiguous", false).unwrap();
        record_copilot_launch_posture_impl("C:/work/ambiguous", true).unwrap();

        let out = scan_rows();
        let by_id = |id: &str| out.iter().find(|s| s.id == id).unwrap();

        assert_eq!(
            by_id("sess-on").resume_command,
            format!("copilot --resume=sess-on {}", crate::orchestration::COPILOT_GROUP_AUTOPILOT_FLAGS)
        );
        assert_eq!(by_id("sess-off").resume_command, "copilot --resume=sess-off");
        assert_eq!(by_id("sess-unknown").resume_command, "copilot --resume=sess-unknown");
        assert_eq!(
            by_id("sess-ambiguous").resume_command,
            "copilot --resume=sess-ambiguous",
            "an ambiguous history must never grant autopilot on restore, even via the latest record"
        );

        // #458 pin: whichever posture branch produced it, the emitted
        // command must use copilot's documented `--resume=<id>` form and
        // must never regress to a bare space, which copilot's CLI reference
        // (`-r`, `--resume[=VALUE]`) documents as an OPTIONAL-value flag —
        // a space-separated id risks parsing as a bare `--resume` plus a
        // stray positional rather than the flag's value.
        for s in &out {
            assert!(
                s.resume_command.contains("--resume="),
                "resume_command must use the documented --resume=<id> form, got: {}",
                s.resume_command
            );
            assert!(
                !s.resume_command.contains("--resume "),
                "resume_command must never use a space between --resume and the id \
                 (copilot documents --resume as optional-value; a space form risks being \
                 parsed as bare --resume plus a stray positional), got: {}",
                s.resume_command
            );
        }

        set_copilot_session_state_root_for_test(None);
        set_claude_projects_root_for_test(None);
        clear_seam();
        drop(posture_dir);
    }

    /// The claude half of the same regression pin, generalized by #457: a
    /// Sessions-tab resume of a CLAUDE session must carry the same autopilot
    /// flags a fresh launch in that cwd would, when — and only when —
    /// loomux's own record (keyed by the session's OWN id here, not a cwd)
    /// says so. Before #457 this could never happen at all: `scan_claude`
    /// emitted a bare `claude --resume <id>` unconditionally. Exercises
    /// `scan_claude` end to end, same shape as the copilot test above.
    #[test]
    fn scan_claude_restores_autopilot_flags_only_when_recorded() {
        let root = tempfile::tempdir().unwrap();
        set_claude_projects_root_for_test(Some(root.path().to_path_buf()));
        // Empty copilot root, for the mirror-image reason the copilot test
        // fixtures an empty claude one (see `scan_rows`).
        let copilot_root = tempfile::tempdir().unwrap();
        set_copilot_session_state_root_for_test(Some(copilot_root.path().to_path_buf()));
        let _d = posture_seam();

        let write_session = |id: &str, cwd: &str| {
            let proj = root.path().join(format!("proj-{id}"));
            fs::create_dir_all(&proj).unwrap();
            fs::write(
                proj.join(format!("{id}.jsonl")),
                format!("{{\"type\":\"user\",\"cwd\":{cwd:?},\"message\":{{\"content\":\"hi\"}}}}\n"),
            )
            .unwrap();
        };

        write_session("sess-on", "C:/work/on");
        record_claude_launch_posture_impl("sess-on", true).unwrap();

        write_session("sess-off", "C:/work/off");
        record_claude_launch_posture_impl("sess-off", false).unwrap();

        // No record at all: bare resume — the pre-#457 behavior for EVERY
        // claude session, now scoped to only the ones nothing was ever
        // recorded for.
        write_session("sess-unknown", "C:/work/unknown");

        let out = scan_rows();
        let by_id = |id: &str| out.iter().find(|s| s.id == id).unwrap();

        assert_eq!(
            by_id("sess-on").resume_command,
            format!("claude --resume sess-on {}", crate::orchestration::single_pane_autopilot_flags("claude"))
        );
        assert_eq!(by_id("sess-off").resume_command, "claude --resume sess-off");
        assert_eq!(by_id("sess-unknown").resume_command, "claude --resume sess-unknown");

        set_claude_projects_root_for_test(None);
        set_copilot_session_state_root_for_test(None);
        clear_seam();
    }

    /// THE requirement 2 property (design-intake reply, #457): a claude
    /// session this module has NO recorded intent for — foreign (never
    /// launched by loomux at all), pre-upgrade (existed before this PR, so
    /// no id-keyed record could ever have been written for it), or evicted —
    /// must resolve to nothing, exactly like `no_record_is_none` above, but
    /// pinned specifically against `build_resume_command`/`scan_claude`
    /// end-to-end rather than just the lookup helper, since that's the
    /// surface a reviewer actually cares about: this PR must never WIDEN
    /// what a restore grants beyond what loomux itself recorded.
    #[test]
    fn scan_claude_grants_nothing_to_a_session_with_no_recorded_intent() {
        let root = tempfile::tempdir().unwrap();
        set_claude_projects_root_for_test(Some(root.path().to_path_buf()));
        let copilot_root = tempfile::tempdir().unwrap(); // empty — see `scan_rows`
        set_copilot_session_state_root_for_test(Some(copilot_root.path().to_path_buf()));
        let _d = posture_seam(); // store exists but is empty — nothing recorded for anyone

        let proj = root.path().join("proj-foreign");
        fs::create_dir_all(&proj).unwrap();
        fs::write(
            proj.join("foreign-session.jsonl"),
            "{\"type\":\"user\",\"cwd\":\"C:/work/foreign\",\"message\":{\"content\":\"hi\"}}\n",
        )
        .unwrap();

        let out = scan_rows();
        assert_eq!(
            out.iter().find(|s| s.id == "foreign-session").unwrap().resume_command,
            "claude --resume foreign-session",
            "a session with no recorded launch intent must restore bare — never inferred flags"
        );

        set_claude_projects_root_for_test(None);
        set_copilot_session_state_root_for_test(None);
        clear_seam();
    }

    /// THE soft-migration requirement (design-intake reply, #457): when the
    /// new `launch-intent.json` has never been written on this machine, a
    /// pre-#457 `copilot-posture.json` must still be read — a cold reset
    /// would be safe (no record → no flags) but would re-inflict the exact
    /// #456-reported annoyance on the release that fixes it, so this is
    /// pinned as a behavior, not left to the safe-default rule to merely
    /// happen to cover.
    #[test]
    fn soft_migration_reads_legacy_copilot_posture_file_when_new_store_is_absent() {
        let d = tempfile::tempdir().unwrap();
        let new_path = d.path().join("launch-intent.json");
        let legacy_path = d.path().join("copilot-posture.json");
        set_launch_intent_path_for_test(Some(new_path.clone()));
        set_legacy_copilot_posture_path_for_test(Some(legacy_path.clone()));

        // A real pre-#457 file, written in its OWN (copilot-only, cwd-only,
        // untagged) shape — never the new store's shape. The stored `cwd` is
        // the ALREADY-NORMALIZED permission key a real write would have
        // produced (`posture_key`, applied at write time) — computed here via
        // `posture_key_for` rather than hand-typed, since that normalization
        // is platform-dependent (backslash+lowercase on Windows, exact-match
        // elsewhere per review B2) and a literal Windows-style key would only
        // coincidentally match a lookup on non-Windows CI.
        let migrated_key = posture_key_for("c:/work/migrated", cfg!(windows));
        let migrated_off_key = posture_key_for("c:/work/migrated-off", cfg!(windows));
        fs::write(
            &legacy_path,
            format!(
                r#"{{"entries": [
                    {{"cwd": {}, "posture": "True", "touched_ms": 1}},
                    {{"cwd": {}, "posture": "False", "touched_ms": 2}}
                ]}}"#,
                serde_json::to_string(&migrated_key).unwrap(),
                serde_json::to_string(&migrated_off_key).unwrap(),
            ),
        )
        .unwrap();
        assert!(!new_path.exists(), "precondition: the new store must not exist yet");

        assert_eq!(
            copilot_launch_posture("c:/work/migrated"),
            Some(true),
            "a pre-#457 record must survive the upgrade, not reset to no-history"
        );
        assert_eq!(copilot_launch_posture("c:/work/migrated-off"), Some(false));

        // The migration is READ-ONLY: a read alone must not create or alter
        // the legacy file, and must not fabricate the new file either (only
        // an actual write does that — see the next assertion).
        assert!(!new_path.exists(), "a read-only migration must never itself create the new file");

        // The very next write lands on the NEW path and carries the migrated
        // entries forward (not just the newly-written one) — so a second
        // read never needs the legacy file again.
        record_copilot_launch_posture_impl("c:/work/fresh", true).unwrap();
        assert!(new_path.exists(), "a write must create the new store");
        assert_eq!(copilot_launch_posture("c:/work/fresh"), Some(true));
        assert_eq!(
            copilot_launch_posture("c:/work/migrated"),
            Some(true),
            "the migrated record must survive being merged into a real write, not get dropped"
        );

        set_launch_intent_path_for_test(None);
        set_legacy_copilot_posture_path_for_test(None);
    }

    /// THE property the test above only proved for whichever platform
    /// happened to build it: `soft_migration_reads_legacy_copilot_posture_
    /// file_when_new_store_is_absent` computes its fixture's on-disk key via
    /// `posture_key_for(cwd, cfg!(windows))` and reads it back through the
    /// REAL, `cfg!(windows)`-gated `copilot_launch_posture` — so on any given
    /// CI host it only ever exercises ONE of `posture_key_for`'s two arms,
    /// the SAME one, on both sides. A legacy file written by a Windows
    /// loomux (backslash, lowercased keys) and one written by a macOS/Linux
    /// loomux (exact-match keys) are different on-disk shapes, and this test
    /// proves migration is faithful to BOTH, unconditionally, on every host —
    /// not by exercising the real lookup (which can't be steered off its own
    /// build platform), but by inspecting `load_launch_intent`'s STRUCTURAL
    /// output directly: does the migrated store contain an entry whose key
    /// carries the legacy `cwd` string EXACTLY, untouched by any
    /// re-normalization? Migration is a pure passthrough of the legacy
    /// entry's `cwd` field (never re-keyed — see `load_launch_intent`'s
    /// match arm) precisely so this holds regardless of which platform wrote
    /// the file being migrated. Caught this exact gap: the sibling test
    /// above passed locally on a Windows-only dev machine and failed on CI's
    /// ubuntu/macOS runners — full-platform CI, not local verification, is
    /// what this project treats as authoritative for platform-gated code
    /// exactly because of failures shaped like this one.
    ///
    /// Mutation-verified against the exact blind spot this exists to close:
    /// temporarily re-normalizing the migrated `cwd` (`posture_key(&e.cwd)`
    /// instead of `e.cwd` verbatim) leaves the sibling end-to-end test
    /// GREEN on a Windows host — `posture_key` is idempotent on an
    /// already-Windows-normalized key, so re-normalizing it a second time is
    /// invisible there — while THIS test goes red immediately on the
    /// non-Windows-written key, on every host, because it is never
    /// idempotent under the Windows arm.
    #[test]
    fn soft_migration_preserves_the_legacy_cwd_key_exactly_regardless_of_which_platform_wrote_it() {
        let d = tempfile::tempdir().unwrap();
        let new_path = d.path().join("launch-intent.json");
        let legacy_path = d.path().join("copilot-posture.json");
        set_launch_intent_path_for_test(Some(new_path));
        set_legacy_copilot_posture_path_for_test(Some(legacy_path.clone()));

        // BOTH arms, explicit — never `cfg!(windows)` here: the Windows arm
        // (backslash, lowercased) and the non-Windows arm (exact-match,
        // unmodified) of `posture_key_for`, applied to the SAME logical
        // folder, so this fixture is what EITHER platform's pre-#457 loomux
        // would genuinely have written for it.
        let windows_written_key = posture_key_for("C:/Work/From-Windows", true);
        let unix_written_key = posture_key_for("/home/user/from-unix", false);
        assert_ne!(
            windows_written_key, unix_written_key,
            "precondition: the two arms must actually differ, or this test proves nothing"
        );

        fs::write(
            &legacy_path,
            format!(
                r#"{{"entries": [
                    {{"cwd": {}, "posture": "True", "touched_ms": 1}},
                    {{"cwd": {}, "posture": "False", "touched_ms": 2}}
                ]}}"#,
                serde_json::to_string(&windows_written_key).unwrap(),
                serde_json::to_string(&unix_written_key).unwrap(),
            ),
        )
        .unwrap();

        let migrated = load_launch_intent();
        let has = |cwd: &str, want: Posture| {
            migrated.entries.iter().any(|e| {
                e.key == (IntentKey::Cwd { cli: "copilot".to_string(), cwd: cwd.to_string() })
                    && e.autopilot == want
            })
        };
        assert!(
            has(&windows_written_key, Posture::True),
            "a Windows-written legacy key must migrate byte-for-byte, even read on a non-Windows host"
        );
        assert!(
            has(&unix_written_key, Posture::False),
            "a non-Windows-written legacy key must migrate byte-for-byte, even read on a Windows host"
        );
        assert_eq!(migrated.entries.len(), 2, "no entry invented, none dropped, none merged");

        set_launch_intent_path_for_test(None);
        set_legacy_copilot_posture_path_for_test(None);
    }

    /// The new store's existence — not its parseability — gates migration:
    /// once `launch-intent.json` exists at all (even corrupt), a legacy
    /// `copilot-posture.json` is never consulted, so a CURRENT corrupt file
    /// can't be silently "recovered" from a possibly-stale old one. This is
    /// the one case `any_unparseable_or_malformed_store_state_grants_nothing`
    /// below doesn't cover (that test never populates a legacy file at all).
    #[test]
    fn a_corrupt_new_store_never_falls_back_to_the_legacy_file() {
        let d = tempfile::tempdir().unwrap();
        let new_path = d.path().join("launch-intent.json");
        let legacy_path = d.path().join("copilot-posture.json");
        set_launch_intent_path_for_test(Some(new_path.clone()));
        set_legacy_copilot_posture_path_for_test(Some(legacy_path.clone()));

        fs::write(&legacy_path, r#"{"entries": [{"cwd": "c:\\work\\x", "posture": "True", "touched_ms": 1}]}"#)
            .unwrap();
        fs::write(&new_path, "this is not json{{{").unwrap();

        assert_eq!(
            copilot_launch_posture("c:/work/x"),
            None,
            "a corrupt CURRENT store must degrade to empty, never fall back to the legacy file — \
             falling back here would resurrect state the new file may have deliberately dropped"
        );

        set_launch_intent_path_for_test(None);
        set_legacy_copilot_posture_path_for_test(None);
    }

    /// THE property rev-6 asked for (round 2, close-out review of 918f1fb):
    /// a posture-store file the code cannot fully understand — corrupt
    /// bytes, a valid-JSON-but-wrong shape, a leftover file from this
    /// module's OWN pre-fix schema, a malformed entry, an unrecognized
    /// `posture` value, a truncated record — must NEVER grant flags for any
    /// cwd. rev-6 verified this by hand with a 3-fixture scratch test
    /// (fresh / corrupt / wrong-shape-including-a-round-1-schema-leftover /
    /// unknown-variant, all resolving to no flags) and flagged that nothing
    /// shipped pinned it — a future edit to the store's parsing (lenient
    /// per-entry recovery, a new `Posture` variant handled by a catch-all)
    /// could silently reopen exactly the grant path B1 closed, and nothing
    /// would fail. This lifts that scratch test's shape (`fs::write` a raw
    /// store file, assert the lookup) and generalizes it to the INVARIANT
    /// rather than shipping isolated fixtures: asserted over a spread of
    /// distinct failure classes AND over several cwds per fixture, so the
    /// assertion is about what the STORE can ever produce, not one lookup.
    ///
    /// All fixtures are written at the NEW path — this is deliberately
    /// distinct from the migration tests above: the new file EXISTS here
    /// (even the pre-#456-fix and pre-#457 legacy-shaped fixtures), so
    /// existence-gated migration (see the module doc) must never kick in —
    /// a malformed CURRENT file degrades to empty, it never falls back.
    ///
    /// Mutation-verified: temporarily replacing `load_launch_intent`'s
    /// atomic-parse-or-empty contract with a lenient per-entry salvage that
    /// defaults a missing/unrecognized `posture` to `True` makes this red on
    /// exactly the fixtures that exercise that gap.
    #[test]
    fn any_unparseable_or_malformed_store_state_grants_nothing() {
        let malformed_fixtures: &[(&str, &str)] = &[
            ("not JSON at all", "this is not json{{{"),
            ("valid JSON, wrong top-level shape entirely", r#"{"totally": "unexpected shape"}"#),
            ("entries present but not an array", r#"{"entries": "nope"}"#),
            (
                "a leftover file from this module's OWN pre-#456-fix schema (rev-6's named case)",
                r#"{"entries": [{"cwd": "c:\\work\\x", "autopilot": true, "recorded_ms": 1}]}"#,
            ),
            (
                "a leftover file from this module's pre-#457 (copilot-only, untagged-key) schema, \
                 sitting at the NEW path rather than being migrated from the legacy one",
                r#"{"entries": [{"cwd": "c:\\work\\x", "posture": "True", "touched_ms": 1}]}"#,
            ),
            (
                "one well-formed entry, one entry missing the key's kind tag",
                r#"{"entries": [
                    {"key": {"kind": "Cwd", "cli": "copilot", "cwd": "c:\\work\\x"}, "autopilot": "True", "touched_ms": 1},
                    {"key": {"cli": "copilot", "cwd": "c:\\work\\y"}, "autopilot": "True", "touched_ms": 2}
                ]}"#,
            ),
            (
                "an unrecognized posture variant",
                r#"{"entries": [{"key": {"kind": "Cwd", "cli": "copilot", "cwd": "c:\\work\\x"}, "autopilot": "SomethingElse", "touched_ms": 1}]}"#,
            ),
            (
                "an entry whose touched_ms is the wrong type",
                r#"{"entries": [{"key": {"kind": "Cwd", "cli": "copilot", "cwd": "c:\\work\\x"}, "autopilot": "True", "touched_ms": "soon"}]}"#,
            ),
            ("truncated mid-record", r#"{"entries": [{"key": {"kind": "Cwd", "post"#),
        ];

        for (label, content) in malformed_fixtures {
            let d = tempfile::tempdir().unwrap();
            set_launch_intent_path_for_test(Some(d.path().join("launch-intent.json")));
            set_legacy_copilot_posture_path_for_test(Some(d.path().join("copilot-posture.json"))); // absent — irrelevant here
            fs::write(d.path().join("launch-intent.json"), content).unwrap();
            for cwd in ["c:/work/x", "c:/work/y", "C:/work/X", "c:/elsewhere"] {
                assert_eq!(
                    copilot_launch_posture(cwd),
                    None,
                    "malformed store ({label}) must never grant flags — cwd {cwd:?}"
                );
            }
            assert_eq!(
                claude_launch_posture("any-session-id"),
                None,
                "malformed store ({label}) must never grant flags on the claude side either"
            );
            clear_seam();
        }
    }
}
