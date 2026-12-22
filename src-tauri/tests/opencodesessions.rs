//! OpenCode session identification (#722 slice C): which session a pane owns.
//!
//! Three layers, each pinned where it decides something:
//!
//! 1. `opencodedb::identify_session` — the candidate rule and the refusal.
//! 2. `OrchRegistry::capture_session_baseline` / `search_for_session` — the
//!    wiring that turns that rule into a pane's session id, including the
//!    claim exclusion that only exists because a group's store is shared.
//! 3. `sanitize_session` and the resume-cwd router, reached through the public
//!    paths that were broken for opencode before this slice.
//!
//! An integration test, not inline `#[cfg(test)]`, per repo constraint #4 — a
//! unit-test binary linking the full lib misses the comctl32-v6 manifest
//! `build.rs` only embeds for integration-test targets.
//!
//! **No opencode is ever run** (constraint 3). Every fixture store is built
//! here from the DDL recorded on issue #722 (slice-V memo §1b), read off
//! `anomalyco/opencode@f67e80c2` (tag `v1.18.11`) — the same DDL
//! `tests/opencodeusage.rs` builds from, kept as a literal in each file
//! because Rust compiles every integration test as its own crate.

use loomux_lib::opencodedb::{self, Identified, Unavailable};
use loomux_lib::orchestration::{
    self, workflow, Guardrails, OrchRegistry, Role, SessionBaseline, SessionSearch,
};
use rusqlite::Connection;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn session_ddl() -> &'static str {
    "CREATE TABLE session (
        id text PRIMARY KEY, project_id text NOT NULL, parent_id text,
        slug text NOT NULL, directory text NOT NULL, title text NOT NULL,
        version text NOT NULL, share_url text, permission text,
        time_created integer NOT NULL, time_updated integer NOT NULL,
        time_compacting integer, time_archived integer, workspace_id text,
        path text, agent text, model text,
        cost real DEFAULT 0 NOT NULL,
        tokens_input integer DEFAULT 0 NOT NULL,
        tokens_output integer DEFAULT 0 NOT NULL,
        tokens_reasoning integer DEFAULT 0 NOT NULL,
        tokens_cache_read integer DEFAULT 0 NOT NULL,
        tokens_cache_write integer DEFAULT 0 NOT NULL,
        metadata text)"
}

/// One `session` row's worth of the fields these tests vary. `directory` is
/// spelled with forward slashes because that is how opencode writes the column
/// (`LOCAL-OBSERVED`: `C:/Projects/loomux`) — a pane's cwd arrives with
/// backslashes, and the gap between the two is a thing under test, not an
/// accident of the fixture.
struct Row<'a> {
    id: &'a str,
    parent: Option<&'a str>,
    directory: &'a str,
    created: i64,
}

impl<'a> Row<'a> {
    fn new(id: &'a str) -> Self {
        Row { id, parent: None, directory: "C:/Projects/loomux", created: 1_785_703_307_950 }
    }
}

fn insert(conn: &Connection, r: &Row) {
    conn.execute(
        "INSERT INTO session (id, project_id, parent_id, slug, directory, title, version,
                              time_created, time_updated)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![
            r.id,
            // sha1("git-remote:" + this repo's pre-#1153-rename GitHub remote)
            // — the real project id for this repo (see tests/opencodeusage.rs
            // for why it is frozen rather than recomputed for the new slug).
            // Every loomux worktree shares it, which is the whole reason
            // identification cannot key on the project.
            "f9dd9fcdf18a51fa9de041f787210d1ce5e0d1e7",
            r.parent,
            "loomux",
            r.directory,
            "a title",
            "1.18.11",
            r.created,
            r.created,
        ],
    )
    .unwrap();
}

/// A store at `path` holding `rows`, in WAL — the journal mode opencode opens
/// its database in (`SOURCE`, `database/database.ts`).
fn store(path: &Path, rows: &[Row]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get::<_, String>(0)).unwrap();
    conn.execute_batch(session_ddl()).unwrap();
    for r in rows {
        insert(&conn, r);
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir()
            .join(format!("opencode-sessions-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
    fn db(&self) -> PathBuf {
        self.0.join("opencode.db")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Real ids from the slice-V memo, and same-shape siblings: `ses_` + 12 hex +
/// 14 base62 (`SOURCE`, `id.ts`).
const OLD: &str = "ses_03bd2d53dffeiBvu9PvuCPjxT7";
const NEW: &str = "ses_1508a391dffext5Xb0UUF2UDjk";
const OTHER: &str = "ses_15089ff54ffeQ2mSoRBFxdH2mS";

const SUB: &str = "ses_1508b00120ffZZmSoRBFxdH2mS";

/// The pane's cwd as loomux holds it: Windows-native separators, which is NOT
/// how the column is spelled.
const CWD: &str = r"C:\Projects\loomux";

fn ids(v: &[&str]) -> HashSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn none() -> HashSet<String> {
    HashSet::new()
}

// ---------------------------------------------------------------------------
// 1. The candidate rule
// ---------------------------------------------------------------------------

#[test]
fn the_session_that_appeared_since_the_spawn_is_the_panes_own() {
    let s = Scratch::new("baseline");
    store(&s.db(), &[Row::new(OLD), Row::new(NEW)]);

    // `OLD` was in the store when this pane was spawned; `NEW` was not. Both
    // sit in the same directory, on the same project — the baseline is the
    // only thing that separates them.
    let got = opencodedb::identify_session(&s.db(), CWD, &ids(&[OLD]), &none()).unwrap();
    assert_eq!(got, Identified::One(NEW.to_string()));
}

#[test]
fn the_column_is_matched_across_the_separator_and_case_difference() {
    let s = Scratch::new("norm");
    store(&s.db(), &[Row::new(NEW)]);

    // opencode writes `C:/Projects/loomux`; loomux holds `C:\Projects\loomux`.
    // A raw string compare matches nothing on Windows, so a pane would never
    // identify at all — the failure this normalization exists to prevent.
    assert_eq!(
        opencodedb::identify_session(&s.db(), CWD, &none(), &none()).unwrap(),
        Identified::One(NEW.to_string()),
        "a backslash cwd must match the forward-slash column"
    );
    assert_eq!(
        opencodedb::identify_session(&s.db(), r"c:\projects\LOOMUX\", &none(), &none()).unwrap(),
        Identified::One(NEW.to_string()),
        "case and a trailing separator must not decide a Windows path comparison"
    );
}

#[test]
fn a_pane_in_another_worktree_is_not_offered_this_ones_session() {
    let s = Scratch::new("dir");
    store(
        &s.db(),
        &[Row { directory: "C:/Projects/loomux-worktrees/agent/rev-163", ..Row::new(NEW) }],
    );

    // Every loomux worktree hashes to ONE project id, so the project cannot
    // separate panes and `directory` is the only thing that does. A pane in
    // the repo root must not be handed a worktree's session.
    assert_eq!(
        opencodedb::identify_session(&s.db(), CWD, &none(), &none()).unwrap(),
        Identified::None
    );
}

#[test]
fn a_subagent_session_is_never_adopted_as_the_panes_own() {
    let s = Scratch::new("subagent");
    // Both rows are new since the spawn, both in the pane's directory. The
    // subagent is a `session` row like any other and differs ONLY by
    // `parent_id`.
    store(&s.db(), &[Row::new(NEW), Row { parent: Some(NEW), ..Row::new(SUB) }]);

    // Not `Contested` either: a subagent is not an ambiguous candidate, it is
    // not a candidate. Binding a pane to its own subagent would make every
    // later read — usage, resume, digest — answer about the wrong
    // conversation, while looking perfectly healthy.
    assert_eq!(
        opencodedb::identify_session(&s.db(), CWD, &none(), &none()).unwrap(),
        Identified::One(NEW.to_string())
    );
}

#[test]
fn a_session_another_pane_already_took_is_not_a_candidate() {
    let s = Scratch::new("claimed");
    // Two panes in the SAME directory — the orchestrator and a reviewer both
    // run in the repo root — each with a session that appeared after this
    // pane's baseline was taken.
    store(&s.db(), &[Row::new(NEW), Row::new(OTHER)]);

    // Without the claim exclusion this is a contest and NEITHER pane
    // identifies; with it, the pane whose sibling already bound `OTHER`
    // resolves cleanly.
    assert_eq!(
        opencodedb::identify_session(&s.db(), CWD, &none(), &ids(&[OTHER])).unwrap(),
        Identified::One(NEW.to_string())
    );
}

#[test]
fn two_unclaimed_candidates_refuse_rather_than_bind_the_wrong_conversation() {
    let s = Scratch::new("contested");
    store(&s.db(), &[Row::new(NEW), Row { created: 1_785_703_400_000, ..Row::new(OTHER) }]);

    // Newest-wins would answer `OTHER` here, confidently and possibly wrongly.
    // The refusal is the point: a wrong bind reports one agent's spend as
    // another's and resumes a human into someone else's conversation, with
    // nothing to see. `docs/design/session-id-learning.md`'s ambiguity policy.
    assert_eq!(
        opencodedb::identify_session(&s.db(), CWD, &none(), &none()).unwrap(),
        Identified::Contested(2),
        "two candidates must refuse, and say how many were in contention"
    );
}

#[test]
fn a_pane_with_no_recorded_directory_never_matches_a_row_with_none_either() {
    let s = Scratch::new("nocwd");
    // The row that makes this testable rather than decorative: a session whose
    // own `directory` is empty. Without the guard, "I don't know where this
    // pane is" and "this session recorded nowhere" normalize to the same key
    // and MATCH — an unknown pane would adopt it.
    store(&s.db(), &[Row { directory: "", ..Row::new(NEW) }]);

    assert_eq!(
        opencodedb::identify_session(&s.db(), "", &none(), &none()).unwrap(),
        Identified::None,
        "two unknowns must not compare equal"
    );
    // And a pane that DOES know where it is still isn't handed it.
    assert_eq!(
        opencodedb::identify_session(&s.db(), CWD, &none(), &none()).unwrap(),
        Identified::None
    );
}

#[test]
fn the_baseline_is_every_id_in_the_store_including_subagents() {
    let s = Scratch::new("ids");
    store(&s.db(), &[Row::new(OLD), Row { parent: Some(OLD), ..Row::new(SUB) }]);

    assert_eq!(
        opencodedb::session_ids(&s.db()).unwrap(),
        ids(&[OLD, SUB]),
        "a baseline is what was already here; a row missing from it must mean 'new'"
    );
}

#[test]
fn an_absent_store_is_an_empty_baseline_not_a_failure() {
    let s = Scratch::new("absent");
    // The ordinary state of the first opencode pane in a group: `OPENCODE_DB`
    // names a file opencode has not created yet.
    assert_eq!(opencodedb::session_ids(&s.db()), Err(Unavailable::Absent));
    assert_eq!(opencodedb::identify_session(&s.db(), CWD, &none(), &none()), Err(Unavailable::Absent));
}

#[test]
fn a_drifted_schema_degrades_instead_of_panicking() {
    let s = Scratch::new("drift");
    std::fs::create_dir_all(s.db().parent().unwrap()).unwrap();
    let conn = Connection::open(s.db()).unwrap();
    // A real database, a `session` table — without the columns this reads.
    // The vendor promises nothing about this schema, so drift is a when.
    conn.execute_batch("CREATE TABLE session (id text PRIMARY KEY)").unwrap();
    drop(conn);

    match opencodedb::identify_session(&s.db(), CWD, &none(), &none()) {
        Err(Unavailable::Query(_)) => {}
        other => panic!("schema drift must degrade to Unavailable::Query, got {other:?}"),
    }
}

#[test]
fn a_sessions_recorded_directory_is_readable_for_resume() {
    let s = Scratch::new("dirread");
    store(&s.db(), &[Row { directory: "C:/Projects/loomux-worktrees/feat/x", ..Row::new(NEW) }]);

    assert_eq!(
        opencodedb::session_directory(&s.db(), NEW).unwrap().as_deref(),
        Some("C:/Projects/loomux-worktrees/feat/x")
    );
    assert_eq!(
        opencodedb::session_directory(&s.db(), OTHER).unwrap(),
        None,
        "a readable store with no such session is None, not an error"
    );
}

// ---------------------------------------------------------------------------
// 2. The wiring
// ---------------------------------------------------------------------------

fn rails(cli: &str) -> Guardrails {
    Guardrails {
        max_agents: 4,
        agent_cli: cli.into(),
        blocks: workflow::default_roster(&[
            (Role::Orchestrator, "", ""),
            (Role::Worker, "", ""),
            (Role::Reviewer, "", ""),
            (Role::Planner, "", ""),
        ]),
        auto_ops: false,
        idle_kill_minutes: 0,
        max_spawns_per_hour: 0,
        watchdog_stall_minutes: 0,
        ..Guardrails::default()
    }
}

/// A registry rooted at `root`, with every agent-dir override pointed at a
/// scratch path under it. THE one raw `OrchRegistry::new` in this file: a
/// second would leak a generated agent file into the real `~/.claude` /
/// `~/.copilot` on its first spawn, which
/// `no_registry_construction_bypasses_the_test_agent_dir_overrides`
/// (tests/orchestration/, #464) refuses by scanning the source. Taking a
/// `root` rather than minting its own tempdir is what lets a test open a
/// SECOND registry over the SAME root  an app restart  without bypassing it.
fn registry_at(root: &Path) -> OrchRegistry {
    let reg = OrchRegistry::new(root.to_path_buf());
    reg.set_port(45996);
    reg.set_claude_projects_dir(root.join("claude-projects"));
    reg.set_claude_agents_dir_override(root.join("claude-agents"));
    reg.set_copilot_agents_dir_override(root.join("copilot-agents"));
    reg.set_compact_hook_dir_override(root.join("compacthook"));
    reg.set_copilot_hooks_dir_override(root.join("copilot-hooks"));
    reg
}

fn test_registry() -> (OrchRegistry, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry_at(dir.path());
    (reg, dir)
}

// ---------------------------------------------------------------------------
// 3. What an opencode pane could not do at all
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 3. The Orchestrations list (#1563 slice B)
// ---------------------------------------------------------------------------

