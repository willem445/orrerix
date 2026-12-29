//! omp's session store (#3983): where it is, which files in it are sessions,
//! the Sessions tab row, and the usage and context figures read from a file.
//!
//! An integration test, per repo constraint 4: it links the full lib.
//!
//! **No omp is ever run** (constraint 3). The fixtures are written here from
//! the format `can1357/oh-my-pi` documents in `docs/session.md` at `33ee0cb3`:
//! a 256-byte `type:"title"` line, the `session` header, then entries.

use loomux_lib::modelstate::{omp_compaction_signal_at, ContextSource, ReportedWindow};
use loomux_lib::sessions::{
    find_omp_session_file, find_session_cwd, list_sessions_for_test, omp_sessions_root_from,
    set_claude_projects_root_for_test, set_codex_sessions_root_for_test,
    set_copilot_session_state_root_for_test, set_launch_intent_path_for_test,
    set_legacy_copilot_posture_path_for_test, set_omp_sessions_root_for_test,
    set_opencode_store_for_test, set_pi_sessions_root_for_test, set_session_index_path_for_test,
    OmpEnv, SessionInfo,
};
use loomux_lib::usage::{TranscriptCursors, TranscriptKind};
use std::fs;
use std::path::{Path, PathBuf};

const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const OTHER: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

// ---------------------------------------------------------------------------
// Where the store is
// ---------------------------------------------------------------------------

fn root(env: OmpEnv<'_>, existing: &[&str]) -> Option<PathBuf> {
    let existing: Vec<PathBuf> = existing.iter().map(PathBuf::from).collect();
    omp_sessions_root_from(env, Some(Path::new("/home/w")), &|p| existing.iter().any(|e| e == p))
}

fn expect(parts: &[&str]) -> Option<PathBuf> {
    Some(parts.iter().collect())
}

#[test]
fn the_store_follows_omps_own_variables_in_omps_order() {
    assert_eq!(root(OmpEnv::default(), &[]), expect(&["/home/w", ".omp", "agent", "sessions"]));
    assert_eq!(
        root(OmpEnv { session_dir: Some("/s"), agent_dir: Some("/a"), ..Default::default() }, &[]),
        expect(&["/s"]),
        "the named sessions directory wins"
    );
    assert_eq!(
        root(OmpEnv { agent_dir: Some("/a"), ..Default::default() }, &[]),
        expect(&["/a", "sessions"])
    );
    assert_eq!(
        root(OmpEnv { config_dir: Some(".cfg"), ..Default::default() }, &[]),
        expect(&["/home/w", ".cfg", "agent", "sessions"])
    );
    assert_eq!(
        root(OmpEnv { session_dir: Some("  "), agent_dir: Some(""), ..Default::default() }, &[]),
        expect(&["/home/w", ".omp", "agent", "sessions"]),
        "a blank variable is unset"
    );
}

#[test]
fn a_named_profile_keeps_its_own_store_and_ignores_the_agent_dir() {
    let env = OmpEnv { omp_profile: Some("work"), agent_dir: Some("/a"), ..Default::default() };
    assert_eq!(root(env, &[]), expect(&["/home/w", ".omp", "profiles", "work", "agent", "sessions"]));
    assert_eq!(
        root(OmpEnv { pi_profile: Some("legacy"), ..Default::default() }, &[]),
        expect(&["/home/w", ".omp", "profiles", "legacy", "agent", "sessions"])
    );
    // An explicitly empty OMP_PROFILE selects the default over PI_PROFILE.
    assert_eq!(
        root(OmpEnv { omp_profile: Some(""), pi_profile: Some("legacy"), ..Default::default() }, &[]),
        expect(&["/home/w", ".omp", "agent", "sessions"])
    );
    for refused in ["default", "../up", "Upper", "a.", ".."] {
        assert_eq!(
            root(OmpEnv { omp_profile: Some(refused), ..Default::default() }, &[]),
            expect(&["/home/w", ".omp", "agent", "sessions"]),
            "{refused:?} is not a profile directory"
        );
    }
}

#[test]
fn an_xdg_store_is_read_only_when_it_exists_and_nothing_moved_the_agent_dir() {
    let env = OmpEnv { xdg_data_home: Some("/x"), ..Default::default() };
    let moved: PathBuf = ["/x", "omp"].iter().collect();
    let moved = moved.to_string_lossy().into_owned();
    assert_eq!(root(env, &[&moved]), expect(&["/x", "omp", "sessions"]));
    assert_eq!(root(env, &[]), expect(&["/home/w", ".omp", "agent", "sessions"]));
    assert_eq!(
        root(OmpEnv { agent_dir: Some("/a"), ..env }, &[&moved]),
        expect(&["/a", "sessions"])
    );
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

struct Seam {
    _tmp: tempfile::TempDir,
    omp: PathBuf,
    pi: PathBuf,
}

/// Every store the scan walks, bound inside one tempdir, so no row and no count
/// depends on the developer's own history.
fn seam() -> Seam {
    let tmp = tempfile::tempdir().unwrap();
    let dir = |name: &str| {
        let d = tmp.path().join(name);
        fs::create_dir_all(&d).unwrap();
        d
    };
    let omp = dir("omp-sessions");
    let pi = dir("pi-sessions");
    set_omp_sessions_root_for_test(Some(omp.clone()));
    set_pi_sessions_root_for_test(Some(pi.clone()));
    set_claude_projects_root_for_test(Some(dir("claude-projects")));
    set_copilot_session_state_root_for_test(Some(dir("copilot-session-state")));
    set_codex_sessions_root_for_test(Some(dir("codex-sessions")));
    set_session_index_path_for_test(Some(tmp.path().join("session-index.json")));
    set_launch_intent_path_for_test(Some(tmp.path().join("launch-intent.json")));
    set_legacy_copilot_posture_path_for_test(Some(tmp.path().join("copilot-posture.json")));
    set_opencode_store_for_test(Some(tmp.path().join("opencode").join("opencode.db")));
    Seam { _tmp: tmp, omp, pi }
}

impl Drop for Seam {
    fn drop(&mut self) {
        set_omp_sessions_root_for_test(None);
        set_pi_sessions_root_for_test(None);
        set_claude_projects_root_for_test(None);
        set_copilot_session_state_root_for_test(None);
        set_codex_sessions_root_for_test(None);
        set_session_index_path_for_test(None);
        set_launch_intent_path_for_test(None);
        set_legacy_copilot_posture_path_for_test(None);
        set_opencode_store_for_test(None);
    }
}

/// omp's fixed 256-byte title line, newline included.
fn title_slot(title: &str) -> String {
    let head = format!("{{\"type\":\"title\",\"v\":1,\"title\":\"{title}\",\"updatedAt\":\"2026-12-01T00:00:00.000Z\",\"pad\":\"");
    let line = format!("{head}{}\"}}\n", " ".repeat(256 - head.len() - 3));
    assert_eq!(line.len(), 256, "fixture: the slot is exactly 256 bytes");
    line
}

fn header(id: &str, cwd: &str) -> String {
    format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{id}\",\"timestamp\":\"2026-12-01T00:00:00.000Z\",\"cwd\":\"{cwd}\"}}\n")
}

fn user(text: &str) -> String {
    format!("{{\"type\":\"message\",\"id\":\"u1\",\"parentId\":null,\"message\":{{\"role\":\"user\",\"content\":\"{text}\"}}}}\n")
}

fn write(dir: &Path, name: &str, body: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    path
}

fn session_name(id: &str) -> String {
    format!("2026-12-01T00-00-00-000Z_{id}.jsonl")
}

fn rows_of<'a>(rows: &'a [SessionInfo], source: &str) -> Vec<&'a SessionInfo> {
    rows.iter().filter(|r| r.source == source).collect()
}

// ---------------------------------------------------------------------------
// The rows and the lookup
// ---------------------------------------------------------------------------

#[test]
fn an_omp_session_becomes_a_row_titled_from_its_title_line_that_resumes_omp() {
    let s = seam();
    write(
        &s.omp.join("-proj"),
        &session_name(ID),
        &format!("{}{}{}", title_slot("Fix the login bug"), header(ID, "/home/w/proj"), user("please fix it")),
    );
    // A session from before omp wrote the title line starts at the header.
    write(
        &s.omp.join("-proj"),
        &session_name(OTHER),
        &format!("{}{}", header(OTHER, "/home/w/proj"), user("legacy prompt")),
    );

    let (rows, _) = list_sessions_for_test();
    let mut omp: Vec<(&str, &str, &str, &str)> = rows_of(&rows, "omp")
        .iter()
        .map(|r| (r.id.as_str(), r.title.as_str(), r.cwd.as_str(), r.resume_command.as_str()))
        .collect();
    omp.sort();
    let resume = |id: &str| format!("omp --resume {id}");
    let (a, b) = (resume(ID), resume(OTHER));
    assert_eq!(
        omp,
        vec![
            (ID, "Fix the login bug", "/home/w/proj", a.as_str()),
            (OTHER, "legacy prompt", "/home/w/proj", b.as_str()),
        ]
    );
    assert!(rows_of(&rows, "pi").is_empty(), "an omp file is not a pi row");
}

#[test]
fn a_subagent_transcript_beside_a_session_is_not_a_session() {
    let s = seam();
    // The flat layout of a named sessions directory: the artifact directory is
    // then one level under the root, where the walk looks.
    let main = write(
        &s.omp,
        &session_name(ID),
        &format!("{}{}", header(ID, "/r"), user("main")),
    );
    let artifacts = main.with_extension("");
    write(&artifacts, &session_name(OTHER), &format!("{}{}", header(OTHER, "/r"), user("subagent")));

    let (rows, _) = list_sessions_for_test();
    let ids: Vec<&str> = rows_of(&rows, "omp").iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec![ID]);
    let seg = loomux_engine::pathseg::PathSegment::parse(OTHER).unwrap();
    assert_eq!(find_omp_session_file(&s.omp, &seg), None);
}

#[test]
fn an_omp_id_is_looked_up_in_omps_store_and_never_in_claudes() {
    let s = seam();
    write(&s.omp.join("-p"), &session_name(ID), &format!("{}{}", title_slot(""), header(ID, "/work/p")));
    assert_eq!(find_session_cwd("omp", ID), Ok(Some("/work/p".to_string())));
    assert_eq!(find_session_cwd("omp", OTHER), Ok(None));
    // Controls: the same id is not a pi or claude session.
    assert_eq!(find_session_cwd("pi", ID), Ok(None));
    assert_eq!(find_session_cwd("claude", ID), Ok(None));
}

#[test]
fn one_store_shared_with_pi_lists_each_file_once_under_the_cli_that_wrote_it() {
    let s = seam();
    // `PI_CODING_AGENT_SESSION_DIR` is read by both CLIs.
    set_omp_sessions_root_for_test(Some(s.pi.clone()));
    write(&s.pi, &session_name(ID), &format!("{}{}", title_slot("from omp"), header(ID, "/r")));
    write(&s.pi, &session_name(OTHER), &format!("{}{}", header(OTHER, "/r"), user("from pi")));

    let (rows, _) = list_sessions_for_test();
    let omp: Vec<&str> = rows_of(&rows, "omp").iter().map(|r| r.id.as_str()).collect();
    let pi: Vec<&str> = rows_of(&rows, "pi").iter().map(|r| r.id.as_str()).collect();
    assert_eq!(omp, vec![ID]);
    assert_eq!(pi, vec![OTHER]);
}

// ---------------------------------------------------------------------------
// Usage and context
// ---------------------------------------------------------------------------

fn assistant(input: u64, output: u64, cache_read: u64, cost: f64) -> String {
    format!(
        "{{\"type\":\"message\",\"id\":\"a1\",\"parentId\":\"u1\",\"message\":{{\"role\":\"assistant\",\
         \"provider\":\"anthropic\",\"model\":\"claude-sonnet-4-5\",\"content\":[],\
         \"usage\":{{\"input\":{input},\"output\":{output},\"cacheRead\":{cache_read},\"cacheWrite\":0,\
         \"cost\":{{\"total\":{cost}}}}}}}}}\n"
    )
}

#[test]
fn usage_sums_the_turns_and_the_model_calls_outside_the_conversation() {
    let s = seam();
    let model_usage = "{\"type\":\"model_usage\",\"id\":\"x\",\"parentId\":\"a1\",\"purpose\":\"compaction:soft\",\
        \"provider\":\"anthropic\",\"model\":\"claude-haiku-4-5\",\
        \"usage\":{\"input\":100,\"output\":10,\"cacheRead\":0,\"cacheWrite\":0,\"cost\":{\"total\":0.25}}}\n";
    write(
        &s.omp.join("-p"),
        &session_name(ID),
        &format!("{}{}{}{}", title_slot("t"), header(ID, "/r"), assistant(1000, 200, 50, 0.5), model_usage),
    );
    let u = TranscriptCursors::default()
        .session_usage(TranscriptKind::Omp, &s.omp, ID)
        .expect("the store holds the session");
    assert_eq!(
        (u.tokens.input_tokens, u.tokens.output_tokens, u.tokens.cache_read_tokens),
        (1100, 210, 50)
    );
    assert_eq!(u.cost_usd, Some(0.75));
    assert_eq!(u.model.as_deref(), Some("anthropic/claude-sonnet-4-5"), "the pane's model is the turn's");
}

#[test]
fn the_context_reading_takes_omps_model_change_shape_and_skips_role_assignments() {
    let s = seam();
    let change = |model: &str, role: &str| {
        format!("{{\"type\":\"model_change\",\"id\":\"c\",\"parentId\":null,\"model\":\"{model}\"{role}}}\n")
    };
    let body = format!(
        "{}{}{}{}{}",
        header(ID, "/r"),
        assistant(1000, 1, 500, 0.0),
        change("openai/gpt-5", ""),
        change("google/gemini-3-flash", ",\"role\":\"smol\""),
        "{\"type\":\"thinking_level_change\",\"id\":\"t\",\"parentId\":null,\"thinkingLevel\":\"high\"}\n",
    );
    let path = write(&s.omp.join("-p"), &session_name(ID), &body);
    let window = |model: &str| {
        (model == "openai/gpt-5").then_some(ReportedWindow { tokens: 400_000, rounded: false })
    };
    let signal = omp_compaction_signal_at(&path, &window).expect("the file has a turn");
    assert_eq!(signal.source, ContextSource::OmpSession);
    assert_eq!(signal.model.as_deref(), Some("openai/gpt-5"), "a role assignment is not the pane's model");
    assert_eq!(signal.tokens, Some(1500));
    assert_eq!(signal.window_tokens, Some(400_000));
    assert_eq!(signal.effort.as_deref(), Some("high"));
}
