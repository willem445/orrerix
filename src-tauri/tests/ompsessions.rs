//! omp's session store (#3983): where it is, which files in it are sessions,
//! the Sessions tab row, and the usage and context figures read from a file.
//!
//! An integration test, per repo constraint 4: it links the full lib.
//!
//! **No omp is ever run** (constraint 3). The fixtures are written here from
//! the format `can1357/oh-my-pi` documents in `docs/session.md` at `33ee0cb3`:
//! a 256-byte `type:"title"` line, the `session` header, then entries.

use loomux_engine::pathseg::PathSegment;
use loomux_engine::sessions::{omp_live_session, omp_session_dir_name};
use loomux_lib::modelstate::{omp_compaction_signal_at, set_probe_windows_for_test, ContextSource, ReportedWindow};
use loomux_lib::orchestration::{solo_group_id, OrchRegistry};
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
use std::time::{Duration, UNIX_EPOCH};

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
    assert_eq!(find_omp_session_file(&s.omp, &seg(OTHER), None), None);
    assert!(find_omp_session_file(&s.omp, &seg(ID), None).is_some(), "control: the session itself is found");
}

// ---------------------------------------------------------------------------
// Where a pane's session went (rewind, edit, retry)
// ---------------------------------------------------------------------------

const CHILD: &str = "11111111-1111-4111-8111-111111111111";
const GRANDCHILD: &str = "22222222-2222-4222-8222-222222222222";
const FORKED: &str = "33333333-3333-4333-8333-333333333333";
const FORK_REWIND: &str = "44444444-4444-4444-8444-444444444444";
const CONTINUED: &str = "55555555-5555-4555-8555-555555555555";

fn seg(id: &str) -> PathSegment {
    PathSegment::parse(id).unwrap()
}

/// A header with the lineage fields omp writes. `links` is the extra JSON,
/// leading comma included.
fn linked(id: &str, links: &str) -> String {
    format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{id}\",\"cwd\":\"/r\"{links}}}\n")
}

fn made_from(parent: &Path, trigger: &str, branch_of: &str) -> String {
    let parent = parent.to_string_lossy().replace('\\', "\\\\");
    format!(",\"parentSession\":\"{parent}\",\"forkTrigger\":\"{trigger}\",\"branchOf\":\"{branch_of}\"")
}

/// Write a session named for minute `at`, last written at `at` seconds.
fn session_at(dir: &Path, at: u64, id: &str, links: &str, rest: &str) -> PathBuf {
    let name = format!("2026-12-01T00-{at:02}-00-000Z_{id}.jsonl");
    let path = write(dir, &name, &format!("{}{}{rest}", title_slot("t"), linked(id, links)));
    stamp(&path, at);
    path
}

fn stamp(path: &Path, at: u64) {
    let f = fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + at)).unwrap();
}

fn live(root: &Path, id: &str) -> Option<String> {
    omp_live_session(root, &seg(id), None).map(|s| s.id)
}

#[test]
fn a_rewind_then_an_edit_move_the_pane_to_the_grandchild() {
    let s = seam();
    let dir = s.omp.join("-proj");
    let original = session_at(&dir, 1, ID, "", &user("first"));
    assert_eq!(live(&s.omp, ID).as_deref(), Some(ID), "control: nothing moved yet");

    let child = session_at(&dir, 2, CHILD, &made_from(&original, "rewind", ID), &user("rewound"));
    assert_eq!(live(&s.omp, ID).as_deref(), Some(CHILD));

    // The edit goes back into the ORIGINAL's turns, so `branchOf` is an
    // ancestor of the session it was made from.
    session_at(&dir, 3, GRANDCHILD, &made_from(&child, "edit", ID), &user("edited"));
    assert_eq!(live(&s.omp, ID).as_deref(), Some(GRANDCHILD));
    assert_eq!(live(&s.omp, CHILD).as_deref(), Some(GRANDCHILD));
}

#[test]
fn a_deliberate_fork_and_its_own_rewind_are_not_followed() {
    let s = seam();
    let dir = s.omp.join("-proj");
    let original = session_at(&dir, 1, ID, "", "");
    let parent = original.to_string_lossy().replace('\\', "\\\\");
    let forked = session_at(&dir, 2, FORKED, &format!(",\"parentSession\":\"{parent}\",\"forkTrigger\":\"fork\""), "");
    // Rewound inside the fork, back into the original's turns.
    session_at(&dir, 3, FORK_REWIND, &made_from(&forked, "rewind", ID), "");
    assert_eq!(live(&s.omp, ID).as_deref(), Some(ID));
    assert_eq!(live(&s.omp, FORKED).as_deref(), Some(FORK_REWIND), "control: the fork's pane does follow");
}

#[test]
fn the_session_written_last_wins_and_a_continuation_is_followed() {
    let s = seam();
    let dir = s.omp.join("-proj");
    let original = session_at(&dir, 1, ID, "", "");
    session_at(&dir, 2, CHILD, &made_from(&original, "retry", ID), "");
    // The human went back to the original with omp's own /resume and kept on.
    stamp(&original, 40);
    assert_eq!(live(&s.omp, ID).as_deref(), Some(ID));
    session_at(&dir, 50, CONTINUED, &format!(",\"parentSession\":\"{ID}\",\"continuationOf\":\"{ID}\""), "");
    assert_eq!(live(&s.omp, ID).as_deref(), Some(CONTINUED));
    assert_eq!(live(&s.omp, OTHER), None, "a session with no file has no live one");
}

#[test]
fn the_panes_folder_is_read_first_and_a_miss_is_not_walked_again_at_once() {
    let s = seam();
    let cwd = std::env::temp_dir().join("omp-lookup-proj");
    let name = omp_session_dir_name(&cwd, None, &std::env::temp_dir());
    assert_eq!(name, "-tmp-omp-lookup-proj");
    let cwd = cwd.to_string_lossy().into_owned();
    let elsewhere = s.omp.join("-elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();

    assert_eq!(find_omp_session_file(&s.omp, &seg(ID), Some(&cwd)), None);
    // Written somewhere only a full walk would find it: the miss is believed.
    write(&elsewhere, &session_name(ID), &header(ID, "/r"));
    assert_eq!(find_omp_session_file(&s.omp, &seg(ID), Some(&cwd)), None);
    // In the pane's own folder it is seen at once.
    let own = write(&s.omp.join(&name), &session_name(ID), &header(ID, "/r"));
    assert_eq!(find_omp_session_file(&s.omp, &seg(ID), Some(&cwd)), Some(own));
}

#[test]
fn the_folder_name_follows_omps_three_forms() {
    let (home, temp) = (Path::new("/home/w"), Path::new("/home/w/tmp"));
    let name = |cwd: &str| omp_session_dir_name(Path::new(cwd), Some(home), temp);
    assert_eq!(name("/home/w/a/b"), "-a-b");
    assert_eq!(name("/home/w"), "-");
    assert_eq!(name("/home/w/tmp/x"), "-tmp-x", "the temp root is checked first");
    assert_eq!(name("/srv/x:y"), "--srv-x-y--");
}

// ---------------------------------------------------------------------------
// The lifetime total across a move
// ---------------------------------------------------------------------------

/// The original session: one turn the rewind keeps (100 in, 1 out, $0.10) and
/// one after the rewind point (50 in, 1 out, $0.05).
fn original_turns() -> String {
    format!("{}{}", assistant(100, 1, 0, 0.10), assistant(50, 1, 0, 0.05))
}

/// The rewound session: a copy of the kept turn, then a new one (700 in, 1 out,
/// $0.70).
fn rewound_turns() -> String {
    format!("{}{}", assistant(100, 1, 0, 0.10), assistant(700, 1, 0, 0.70))
}

/// `(rows, lifetime tokens, lifetime dollars in cents)` for the standalone
/// panes' group, computed afresh.
fn lifetime(reg: &OrchRegistry) -> (usize, u64, i64) {
    let v = reg.group_usage_within(solo_group_id(), Duration::ZERO);
    let cents = (v["lifetime_cost_usd"].as_f64().unwrap_or(0.0) * 100.0).round() as i64;
    (v["agents"].as_array().unwrap().len(), v["lifetime_tokens"].as_u64().unwrap(), cents)
}

/// The keys of the usage rows on disk.
fn stored_keys(state: &Path) -> Vec<String> {
    let text = fs::read_to_string(state.join(solo_group_id().as_str()).join("usage.json")).unwrap();
    let rows: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
    rows.iter().map(|r| r["key"].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_rewind_and_move_leave_the_live_sessions_total_alone_in_the_lifetime_figure() {
    let s = seam();
    set_probe_windows_for_test(Some(Default::default()));
    let dir = s.omp.join("-proj");
    let original = session_at(&dir, 1, ID, "", &original_turns());
    let state = tempfile::tempdir().unwrap();
    let reg = OrchRegistry::new(state.path().to_path_buf());
    let agent = reg.solo_adopt(4102, "o", "/r", Some("omp"), Some(ID)).unwrap()["agent_id"]
        .as_str()
        .unwrap()
        .to_string();
    // Control: the first row exists, under the original id.
    assert_eq!(lifetime(&reg), (1, 152, 15));
    assert_eq!(stored_keys(state.path()), vec![ID.to_string()]);

    session_at(&dir, 2, CHILD, &made_from(&original, "rewind", ID), &rewound_turns());
    // The move itself retires the old row, with no usage read in between.
    reg.human_pane_session(&agent, CHILD).unwrap();
    assert_eq!(stored_keys(state.path()), vec![CHILD.to_string()]);
    // The rewound session alone: not 954 tokens, which counts the kept turn twice.
    assert_eq!(lifetime(&reg), (1, 802, 80));
    set_probe_windows_for_test(None);
}

/// The usage poll sees a rewind before the pane takes the new id. It must not
/// write the new file's figures beside the old row.
#[test]
fn the_row_of_a_session_the_pane_left_goes_before_any_move_is_reported() {
    let s = seam();
    set_probe_windows_for_test(Some(Default::default()));
    let dir = s.omp.join("-proj");
    let original = session_at(&dir, 1, ID, "", &original_turns());
    let state = tempfile::tempdir().unwrap();
    let reg = OrchRegistry::new(state.path().to_path_buf());
    reg.solo_adopt(4103, "o", "/r", Some("omp"), Some(ID)).unwrap();
    assert_eq!(lifetime(&reg), (1, 152, 15), "control");

    session_at(&dir, 2, CHILD, &made_from(&original, "rewind", ID), &rewound_turns());
    assert_eq!(lifetime(&reg), (1, 802, 80), "the pane still records the original id");
    assert_eq!(stored_keys(state.path()), vec![CHILD.to_string()]);
    set_probe_windows_for_test(None);
}

/// A restart can resume the new session while the old row is still stored. The
/// rewound file names the session it left, so the old row goes.
#[test]
fn a_restart_onto_a_rewound_session_drops_the_stored_row_of_the_original() {
    let s = seam();
    set_probe_windows_for_test(Some(Default::default()));
    let dir = s.omp.join("-proj");
    let original = session_at(&dir, 1, ID, "", &original_turns());
    let state = tempfile::tempdir().unwrap();
    let before = OrchRegistry::new(state.path().to_path_buf());
    before.solo_adopt(4104, "o", "/r", Some("omp"), Some(ID)).unwrap();
    assert_eq!(lifetime(&before), (1, 152, 15), "control: the old row is stored");
    drop(before);

    session_at(&dir, 2, CHILD, &made_from(&original, "rewind", ID), &rewound_turns());
    let after = OrchRegistry::new(state.path().to_path_buf());
    after.solo_adopt(4105, "o", "/r", Some("omp"), Some(CHILD)).unwrap();
    assert_eq!(lifetime(&after), (1, 802, 80));
    assert_eq!(stored_keys(state.path()), vec![CHILD.to_string()]);
    set_probe_windows_for_test(None);
}

/// The registry reads usage and context from the session the pane is on, not the
/// one it recorded.
#[test]
fn usage_and_context_follow_the_pane_through_a_rewind() {
    let s = seam();
    let dir = s.omp.join("-proj");
    let original = session_at(&dir, 1, ID, "", &assistant(100, 1, 0, 0.0));
    let state = tempfile::tempdir().unwrap();
    let reg = OrchRegistry::new(state.path().to_path_buf());
    let adopted = reg.solo_adopt(4101, "o", "/r", Some("omp"), Some(ID)).unwrap();
    let agent = adopted["agent_id"].as_str().unwrap().to_string();
    set_probe_windows_for_test(Some(Default::default()));
    let read = || {
        let entry = reg.agent(&agent).unwrap();
        let usage = reg.compute_usage_snapshot(&entry, "omp").input_tokens;
        let context = reg.agent_context_signals_for_group(None).get(&agent).and_then(|c| c.tokens);
        (usage, context)
    };
    assert_eq!(read(), (100, Some(100)), "control: the recorded session");

    session_at(&dir, 2, CHILD, &made_from(&original, "rewind", ID), &assistant(700, 1, 0, 0.0));
    assert_eq!(read(), (700, Some(700)));
    set_probe_windows_for_test(None);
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

/// omp's own total counts a `task` result's `details.usage`, the spend of the
/// subagents it ran, and no other tool's details.
#[test]
fn a_task_results_subagent_spend_is_counted() {
    let s = seam();
    let result = |tool: &str| {
        format!(
            "{{\"type\":\"message\",\"id\":\"r\",\"parentId\":\"a1\",\"message\":{{\"role\":\"toolResult\",\
             \"toolName\":\"{tool}\",\"content\":[],\"details\":{{\"usage\":{{\"input\":400,\"output\":40,\
             \"cacheRead\":0,\"cacheWrite\":0,\"cost\":{{\"total\":1.0}}}}}}}}}}\n"
        )
    };
    let body = format!("{}{}{}{}", header(ID, "/r"), assistant(1000, 200, 0, 0.5), result("task"), result("bash"));
    write(&s.omp.join("-p"), &session_name(ID), &body);
    let u = TranscriptCursors::default()
        .session_usage(TranscriptKind::Omp, &s.omp, ID)
        .expect("the store holds the session");
    assert_eq!((u.tokens.input_tokens, u.tokens.output_tokens), (1400, 240));
    assert_eq!(u.cost_usd, Some(1.5));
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
