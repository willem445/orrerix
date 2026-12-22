//! Workflow selection at launch, the usage series, tuning fingerprints and bounded reads.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ── #1689 slice D1: the launcher pins WHICH workflow a group runs ───────────

/// `create_orchestration`'s argument list with everything but the two fields under test
/// held at the launcher's own defaults, so a call site reads as the one thing it varies.
#[allow(clippy::too_many_arguments)]
pub(crate) fn launch_with_workflow(
    reg: &std::sync::Arc<OrchRegistry>,
    repo: &str,
    advanced: bool,
    workflow: Option<&str>,
) -> Result<SpawnRequest, String> {
    create_orchestration_sync(
        reg,
        repo.to_string(),
        None,
        2,
        "claude".into(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        false,
        0,
        0,
        0,
        advanced,
        workflow.map(str::to_string),
        None,
    )
}

// ===================================================================
// #2011 slice B — the persisted usage series, its sampler, its read
// command and the tuning fingerprint behind the marks.
// ===================================================================

/// Write a Claude transcript for `sid` under `proj`, with those token counts.
fn write_claude_transcript(proj: &Path, sid: &str, input: u64, output: u64) {
    let encoded = proj.join("C--tmp-repo");
    fs::create_dir_all(&encoded).unwrap();
    let text = format!(
        "{}\n{}\n",
        json!({"type":"user","message":{"content":"hi"}}),
        json!({"type":"assistant","message":{"id":format!("m{input}-{output}"),
            "model":"claude-opus-4-8",
            "usage":{"input_tokens":input,"output_tokens":output,
                     "cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}),
    );
    fs::write(encoded.join(format!("{sid}.jsonl")), text).unwrap();
}

fn series_lines(reg: &OrchRegistry, g: &GroupId) -> Vec<String> {
    let p = reg.state_root().join(g.as_str()).join("usage-series.jsonl");
    fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.to_string())
        .collect()
}

#[test]
fn a_usage_tick_appends_one_series_row_per_moved_key() {
    // The whole sampler, driven through the real tick: `group_usage` refreshes
    // each live agent's snapshot, merges it, and samples. Nothing here calls
    // the sampler directly — a test that did would pass with the call site
    // deleted, which is the one defect that matters most about a hook on a
    // hot path.
    let proj = tempfile::tempdir().unwrap();
    let (reg, _d) = test_registry();
    reg.set_claude_projects_dir(proj.path().to_path_buf());
    // A zero bucket means "the spacing has always elapsed", so the MOVED half
    // of the predicate is the only one left deciding — which is exactly what
    // this test is about. The spacing half is pinned in the engine's own unit
    // tests, where five minutes can pass for free.
    reg.set_series_bucket_ms(0);
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "task", false, None).unwrap();
    let sid = w.session_id.clone().unwrap();

    // Tick 1: nothing has been counted yet, so there is no data point.
    reg.group_usage(&g.id);
    assert!(
        series_lines(&reg, &g.id).is_empty(),
        "a zero-usage agent must not seed the series with a row"
    );

    // Tick 2: the transcript now has usage.
    write_claude_transcript(proj.path(), &sid, 1000, 500);
    reg.group_usage(&g.id);
    let after_first = series_lines(&reg, &g.id);
    assert_eq!(after_first.len(), 1, "exactly one row for the one moved key: {after_first:?}");
    let row: serde_json::Value = serde_json::from_str(&after_first[0]).unwrap();
    assert_eq!(row["kind"], "sample");
    assert_eq!(row["key"], sid.as_str(), "keyed by the CLI session, as usage.json is");
    assert_eq!(row["agent"], w.id.as_str());
    assert_eq!(row["block"], "worker", "the block, not just the capability class");
    assert_eq!(row["cli"], "claude");
    assert_eq!(row["in"].as_u64(), Some(1000));
    assert_eq!(row["out"].as_u64(), Some(500));
    assert_eq!(row["source"], "transcript");

    // Tick 3: nothing moved. The bucket has elapsed (it is zero), so ONLY the
    // moved half can refuse this row — and it must.
    reg.group_usage(&g.id);
    assert_eq!(
        series_lines(&reg, &g.id).len(),
        1,
        "an idle tick must append nothing, however long the bucket has been up"
    );

    // Tick 4: it moved again. Cumulative, not a delta — a reader differences
    // them, so a row that never landed costs resolution and never spend.
    write_claude_transcript(proj.path(), &sid, 4000, 900);
    reg.group_usage(&g.id);
    let rows = series_lines(&reg, &g.id);
    assert_eq!(rows.len(), 2, "the moved tick appends: {rows:?}");
    let second: serde_json::Value = serde_json::from_str(&rows[1]).unwrap();
    assert_eq!(second["in"].as_u64(), Some(4000), "cumulative, not the 3000 delta");
    assert_eq!(second["out"].as_u64(), Some(900));
}

/// Append one Claude assistant line for `sid` under `proj`, on `model`.
///
/// Appends rather than rewrites: the usage tick reads through a byte cursor,
/// and an append is the shape a live transcript actually takes.
fn append_claude_turn(proj: &Path, sid: &str, id: &str, model: &str, input: u64, output: u64) {
    use std::io::Write;
    let encoded = proj.join("C--tmp-repo");
    fs::create_dir_all(&encoded).unwrap();
    let line = json!({"type":"assistant","message":{"id":id,"model":model,
        "usage":{"input_tokens":input,"output_tokens":output,
                 "cache_creation_input_tokens":0,"cache_read_input_tokens":0}}});
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(encoded.join(format!("{sid}.jsonl")))
        .unwrap();
    writeln!(f, "{line}").unwrap();
}

#[test]
fn a_claude_series_sample_carries_the_current_model_not_the_priced_one() {
    // #3415: the token chart splits spend by model and marks a switch off each
    // sample's `model`. On claude the usage snapshot's `model` is a PRICING
    // pick — the model of the single largest message — so a pane that switched
    // after a long first answer would keep sampling the old model. This drives
    // the real tick (as the test above does) through exactly that session and
    // asserts the row written AT the switch tick names the new model, while the
    // usage panel's "priced against" figure is left as it was.
    let proj = tempfile::tempdir().unwrap();
    let (reg, _d) = test_registry();
    reg.set_claude_projects_dir(proj.path().to_path_buf());
    reg.set_series_bucket_ms(0);
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "task", false, None).unwrap();
    let sid = w.session_id.clone().unwrap();

    // Tick 1: the largest message of the whole session, on fable.
    append_claude_turn(proj.path(), &sid, "f1", "claude-fable-5-1", 10, 900);
    reg.group_usage(&g.id);
    // Tick 2: the switch. Opus never out-writes fable's 900.
    append_claude_turn(proj.path(), &sid, "o1", "claude-opus-5-5", 10, 100);
    let usage = reg.group_usage(&g.id);

    let rows = series_lines(&reg, &g.id);
    assert_eq!(rows.len(), 2, "one row per moved tick: {rows:?}");
    let first: serde_json::Value = serde_json::from_str(&rows[0]).unwrap();
    let second: serde_json::Value = serde_json::from_str(&rows[1]).unwrap();
    assert_eq!(first["model"], "claude-fable-5-1", "before the switch");
    assert_eq!(
        second["model"], "claude-opus-5-5",
        "the sample at the switch tick names the model the pane is now on"
    );

    let agent = usage["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == w.id.as_str())
        .expect("the live agent has a usage row");
    assert_eq!(
        agent["model"], "claude-fable-5-1",
        "the usage panel's priced-against model is still the pricing pick"
    );
}

#[test]
fn a_claude_series_sample_carries_effort_from_its_context_signal() {
    let proj = tempfile::tempdir().unwrap();
    let (reg, _d) = test_registry();
    reg.set_claude_projects_dir(proj.path().to_path_buf());
    reg.set_series_bucket_ms(0);
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "task", false, None).unwrap();
    let sid = w.session_id.clone().unwrap();
    write_claude_transcript(proj.path(), &sid, 1000, 500);

    let agent_id = loomux_engine::pathseg::PathSegment::parse(&w.id).unwrap();
    let snapshot = loomux_lib::orchestration::statusline_snapshot_path(&reg.state_root(), &g.id, &agent_id);
    fs::create_dir_all(snapshot.parent().unwrap()).unwrap();
    fs::write(&snapshot, json!({"session_id": sid, "effort": {"level": "high"}}).to_string()).unwrap();

    reg.group_usage(&g.id);
    let rows = series_lines(&reg, &g.id);
    assert_eq!(rows.len(), 1, "the agent's counted usage writes a single sample: {rows:?}");
    let row: serde_json::Value = serde_json::from_str(&rows[0]).unwrap();
    assert_eq!(row["effort"], "high", "the sample carries the context signal's live effort");
}

#[test]
fn a_pi_series_sample_persists_the_effort_its_session_reports() {
    // #3571's other pi arm: the flag must be set ONLY for the fallback. Making
    // it unconditionally true would silence every pi effort mark while the
    // fallback test below stayed green. The block's knob (`high`) differs from
    // the level the file names (`low`), so the row says which one it carries.
    let (reg, _d) = test_registry();
    reg.set_series_bucket_ms(0);
    let mut pi_rails = rails();
    pi_rails.agent_cli = "pi".into();
    let worker = pi_rails.blocks.iter_mut().find(|block| block.kind == Role::Worker).unwrap();
    worker.cli = "pi".into();
    worker.effort = "high".into();
    let g = reg.create_group("C:/tmp/pi-repo", pi_rails).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "task", false, None).unwrap();
    let sid = w.session_id.clone().expect("pi pre-mints its session id");

    let pi_dir = reg.pi_sessions_dir(&g.id);
    fs::create_dir_all(&pi_dir).unwrap();
    let header = json!({"type":"session", "version":3, "id":sid, "cwd":"C:/tmp/pi-repo"});
    let level = json!({"type":"thinking_level_change", "id":"e0", "parentId":null, "thinkingLevel":"low"});
    let turn = json!({"type":"message", "id":"e1", "parentId":"e0", "message":{
        "role":"assistant", "provider":"openrouter", "model":"moonshotai/kimi-k2.6",
        "usage":{"input":100, "output":5, "cacheRead":0, "cacheWrite":0, "totalTokens":105}
    }});
    let path = pi_dir.join(format!("2026-09-03T03-06-45-266Z_{sid}.jsonl"));
    fs::write(path, format!("{header}\n{level}\n{turn}\n")).unwrap();

    reg.group_usage(&g.id);
    let rows = series_lines(&reg, &g.id);
    assert_eq!(rows.len(), 1, "the usage-bearing pi session writes a sample: {rows:?}");
    let row: serde_json::Value = serde_json::from_str(&rows[0]).unwrap();
    assert_eq!(row["effort"], "low", "a level the session reports is persisted, not the knob");
}

#[test]
fn a_pi_series_sample_does_not_persist_the_launch_effort_fallback() {
    let (reg, _d) = test_registry();
    reg.set_series_bucket_ms(0);
    let mut pi_rails = rails();
    pi_rails.agent_cli = "pi".into();
    let worker = pi_rails.blocks.iter_mut().find(|block| block.kind == Role::Worker).unwrap();
    worker.cli = "pi".into();
    worker.effort = "high".into();
    let g = reg.create_group("C:/tmp/pi-repo", pi_rails).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "task", false, None).unwrap();
    let sid = w.session_id.clone().expect("pi pre-mints its session id");

    // No thinking_level_change: the only effort in the context signal is the
    // launch knob fallback, which must not be mistaken for a live reading.
    let pi_dir = reg.pi_sessions_dir(&g.id);
    fs::create_dir_all(&pi_dir).unwrap();
    let header = json!({"type":"session", "version":3, "id":sid, "cwd":"C:/tmp/pi-repo"});
    let turn = json!({"type":"message", "id":"e1", "parentId":null, "message":{
        "role":"assistant", "provider":"openrouter", "model":"moonshotai/kimi-k2.6",
        "usage":{"input":100, "output":5, "cacheRead":0, "cacheWrite":0, "totalTokens":105}
    }});
    let path = pi_dir.join(format!("2026-09-03T03-06-45-266Z_{sid}.jsonl"));
    fs::write(path, format!("{header}\n{turn}\n")).unwrap();

    reg.group_usage(&g.id);
    let rows = series_lines(&reg, &g.id);
    assert_eq!(rows.len(), 1, "the usage-bearing pi session writes a sample: {rows:?}");
    let row: serde_json::Value = serde_json::from_str(&rows[0]).unwrap();
    assert!(row.as_object().unwrap().contains_key("effort"), "the sample persists the optional field");
    assert_eq!(row["effort"], Value::Null, "a launch-knob fallback is not a reported effort");
}

#[test]
fn a_dead_agents_frozen_snapshot_is_never_resampled() {
    // `merge_usage_snapshots` returns live AND historical rows, so the sampler
    // is handed snapshots whose counters can never move again. Without the
    // live-key filter each of those would look "moved" to a fresh process
    // (there is no previous row in memory) and write one duplicate row per app
    // restart, forever.
    let proj = tempfile::tempdir().unwrap();
    let (reg, _d) = test_registry();
    reg.set_claude_projects_dir(proj.path().to_path_buf());
    reg.set_series_bucket_ms(0);
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "task", false, None).unwrap();
    let sid = w.session_id.clone().unwrap();
    write_claude_transcript(proj.path(), &sid, 1000, 500);
    reg.group_usage(&g.id);
    assert_eq!(series_lines(&reg, &g.id).len(), 1, "the live tick sampled");

    reg.mark_dead(&w.id, Some(0));
    // The snapshot survives in usage.json — that is the #42 guarantee — and is
    // still returned by the merge on every later tick.
    let usage = reg.group_usage(&g.id);
    assert_eq!(usage["lifetime_tokens"].as_u64(), Some(1500), "the spend is still counted");
    assert_eq!(
        series_lines(&reg, &g.id).len(),
        1,
        "but it is not re-sampled: a frozen counter is not a new data point"
    );

    // **The discriminating half, and it needs a RESTART.** Within one process
    // the sampler's in-memory `last` row already refuses the dead key, because
    // its counters have not moved — so everything above holds with the
    // live-key filter deleted (measured: that mutation came back GREEN against
    // the assertions above alone). A fresh registry over the same state root
    // has no `last` for that key, `usage.json` still hands it back on the
    // merge, and the filter is then the ONLY thing between a dead agent and one
    // duplicate row per app start, forever.
    let reg2 = relaunch_registry(_d.path());
    reg2.set_claude_projects_dir(proj.path().to_path_buf());
    reg2.set_series_bucket_ms(0);
    let after = reg2.group_usage(&g.id);
    assert_eq!(
        after["lifetime_tokens"].as_u64(),
        Some(1500),
        "the restarted process still reads the historical snapshot — the fixture that \
         makes the next assertion discriminating rather than vacuous"
    );
    assert_eq!(
        series_lines(&reg2, &g.id).len(),
        1,
        "and still appends nothing for it across a restart"
    );
}

#[test]
fn the_series_read_filters_by_since_ms_and_reports_its_coverage_floor() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let dir = reg.state_root().join(g.id.as_str());
    fs::create_dir_all(&dir).unwrap();

    // An absent file is an empty series, never an error: a group that has not
    // spent yet is a normal state, and the floor for it is `null` rather than
    // a fabricated timestamp.
    let empty = reg.usage_series(&g.id, 0);
    assert_eq!(empty["rows"].as_array().unwrap().len(), 0);
    assert!(empty["first_ts_ms"].is_null(), "no rows, no floor: {empty}");
    assert_eq!(empty["skipped"].as_u64(), Some(0));

    let row = |ts: u64, key: &str| {
        json!({"ts_ms":ts,"kind":"sample","key":key,"agent":"w-1","block":"worker",
               "cli":"claude","role":"worker","in":ts,"out":0,"cache_w":0,"cache_r":0,
               "cost_usd":null,"estimated":false,"source":"transcript","model":null})
        .to_string()
    };
    fs::write(
        dir.join("usage-series.jsonl"),
        format!("{}\n{}\n{{ not json\n{}\n", row(100, "s1"), row(200, "s1"), row(300, "s1")),
    )
    .unwrap();

    let all = reg.usage_series(&g.id, 0);
    assert_eq!(all["rows"].as_array().unwrap().len(), 3, "{all}");
    assert_eq!(all["skipped"].as_u64(), Some(1), "the bad line is COUNTED, not hidden");

    let since = reg.usage_series(&g.id, 200);
    let rows = since["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "since_ms is inclusive of its own bucket: {since}");
    assert_eq!(rows[0]["ts_ms"].as_u64(), Some(200));
    assert_eq!(
        since["first_ts_ms"].as_u64(),
        Some(100),
        "the coverage floor is the file's own oldest row, NOT the filtered window's — \
         it is what tells the panel how far back the history really goes"
    );
}

#[test]
fn the_series_read_labels_its_agents_and_a_dead_ones_cli_survives_in_its_rows() {
    // The `agents` half of the payload: the projection attributes rows by
    // agent, so a row whose agent has since exited must still label. The CLI
    // for a dead agent is read off the ROWS it wrote, never reversed out of its
    // persisted role string — `workflow::kind_from_str` is a capability
    // vocabulary with no arm for two of the classes, so that reversal is both
    // lossy and a widening of a grant.
    let proj = tempfile::tempdir().unwrap();
    let (reg, _d) = test_registry();
    reg.set_claude_projects_dir(proj.path().to_path_buf());
    reg.set_series_bucket_ms(0);
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "brief text", false, None).unwrap();
    write_claude_transcript(proj.path(), w.session_id.as_deref().unwrap(), 1000, 500);
    reg.group_usage(&g.id);

    let live = reg.usage_series(&g.id, 0);
    let entry = live["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == w.id.as_str())
        .expect("the live agent is listed")
        .clone();
    assert_eq!(entry["block"], "worker");
    assert_eq!(entry["cli"], "claude");
    assert_eq!(entry["role"], "worker");
    assert_eq!(entry["task"], "brief text");
    assert_eq!(entry["session"], w.session_id.as_deref().unwrap());

    // **The discriminating half needs a RESTART, not a kill.** `mark_dead`
    // leaves the entry in the in-memory agent map with a dead STATUS, so the
    // live lookup still answers for it and the row fallback is never reached.
    // (Measured: the round-13 scratch mutation, which deletes that fallback,
    // came back GREEN against a kill alone.) A fresh registry over the same
    // state root has no agent map at all, and the rows the agent wrote while
    // alive are then the only surviving record of which CLI it ran.
    reg.mark_dead(&w.id, Some(0));
    let reg2 = relaunch_registry(_d.path());
    let after = reg2.usage_series(&g.id, 0);
    let gone = after["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == w.id.as_str())
        .expect("a restarted process still lists the agent, off the persisted roster")
        .clone();
    assert_eq!(gone["cli"], "claude", "recovered from the rows it wrote while alive");
    assert_eq!(gone["block"], "worker");
}

#[test]
fn an_oversize_series_is_reported_not_truncated() {
    // #2941 review finding 2. Nothing rotates or compacts this file, so the
    // whole-file read has a size at which it stops being cheap — and a
    // residual with no number in it is one nobody can tell has been reached.
    // The ceiling is a REPORT: crossing it must never shorten the answer,
    // because a chart that silently truncates its own history is worse than a
    // slow one.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let dir = reg.state_root().join(g.id.as_str());
    fs::create_dir_all(&dir).unwrap();
    let row = |ts: u64| {
        json!({"ts_ms":ts,"kind":"sample","key":"s1","agent":"w-1","block":"worker",
               "cli":"claude","role":"worker","in":ts,"out":0,"cache_w":0,"cache_r":0,
               "cost_usd":null,"estimated":false,"source":"transcript","model":null})
        .to_string()
    };
    let body = format!("{}\n{}\n{}\n", row(100), row(200), row(300));
    fs::write(dir.join("usage-series.jsonl"), &body).unwrap();

    // Under the ceiling: not oversize, and `bytes` is the file's real size
    // rather than a figure derived from the parsed rows.
    let under = reg.usage_series(&g.id, 0);
    assert_eq!(under["oversize"], false);
    assert_eq!(
        under["bytes"].as_u64(),
        Some(body.len() as u64),
        "the size is read off the file: {under}"
    );
    assert_eq!(under["rows"].as_array().unwrap().len(), 3);

    // Over it: the flag flips and NOTHING ELSE CHANGES. Same row count, same
    // coverage floor — that is what makes it a report rather than a limit.
    reg.set_series_revisit_bytes((body.len() as u64) - 1);
    let over = reg.usage_series(&g.id, 0);
    assert_eq!(over["oversize"], true, "the ceiling is crossed: {over}");
    assert_eq!(
        over["rows"].as_array().unwrap().len(),
        3,
        "every row is still returned — a report, never a truncation"
    );
    assert_eq!(over["first_ts_ms"].as_u64(), Some(100), "and the floor is unmoved");
    assert_eq!(over["bytes"], under["bytes"]);

    // Exactly AT the ceiling is not over it: the comparison is strict, so a
    // file the size of the trigger does not report itself.
    reg.set_series_revisit_bytes(body.len() as u64);
    assert_eq!(reg.usage_series(&g.id, 0)["oversize"], false);
}

/// The `poll-read-failed` rows in a group's audit log, read with the poll
/// ceiling lifted — the audit read is itself one of the bounded readers, so a
/// test that lowered the ceiling has to lift it before looking.
fn poll_read_failures(reg: &OrchRegistry, g: &GroupId) -> Vec<AuditEntry> {
    reg.set_poll_read_limit(None);
    reg.audit_log(g).into_iter().filter(|e| e.action == "poll-read-failed").collect()
}

#[test]
fn a_series_read_over_its_limit_fails_soft_and_reports_once() {
    // #3469. orrerix died on `handle_alloc_error` because a refused
    // allocation had no way to be anything but an abort. The chart's read is
    // polled every 30 s, so the property is: a read that cannot be served
    // costs THAT TICK — the command's existing `Null` degrade — plus one
    // audited report, and the next read that can be served is served in full.
    // The refusal is injected through the reader's own limit, never by
    // exhausting memory; `boundedread`'s own tests pin that a refused
    // reservation takes the same `Err` path.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let dir = reg.state_root().join(g.id.as_str());
    fs::create_dir_all(&dir).unwrap();
    let row = |ts: u64| {
        json!({"ts_ms":ts,"kind":"sample","key":"s1","agent":"w-1","block":"worker",
               "cli":"claude","role":"worker","in":ts,"out":0,"cache_w":0,"cache_r":0,
               "cost_usd":null,"estimated":false,"source":"transcript","model":null})
        .to_string()
    };
    let body = format!("{}\n{}\n{}\n", row(100), row(200), row(300));
    fs::write(dir.join("usage-series.jsonl"), &body).unwrap();
    let len = body.len() as u64;

    // Positive control: at exactly the limit the read is served, whole.
    reg.set_poll_read_limit(Some(len));
    let at = reg.usage_series(&g.id, 0);
    assert_eq!(at["rows"].as_array().map(Vec::len), Some(3), "a file AT the limit is read: {at}");
    assert!(poll_read_failures(&reg, &g.id).is_empty(), "and nothing is reported for it");

    // One byte over: the tick is skipped, not the process.
    reg.set_poll_read_limit(Some(len - 1));
    assert_eq!(reg.usage_series(&g.id, 0), Value::Null, "an over-limit read degrades to Null");
    // Still failing: still Null, and the report is NOT repeated per poll.
    reg.set_poll_read_limit(Some(len - 1));
    assert_eq!(reg.usage_series(&g.id, 0), Value::Null);
    let rows = poll_read_failures(&reg, &g.id);
    assert_eq!(rows.len(), 1, "one report per failing episode, not one per poll: {rows:?}");
    assert_eq!(rows[0].detail["reader"], json!("usage-series"));
    let err = rows[0].detail["error"].as_str().unwrap_or_default();
    assert!(err.contains("read limit"), "the row says WHY the read failed: {err}");

    // Recovered: the next servable read is whole again, and it re-arms the
    // report, so a later episode is reported rather than swallowed.
    let back = reg.usage_series(&g.id, 0);
    assert_eq!(back["rows"].as_array().map(Vec::len), Some(3), "recovery serves every row: {back}");
    reg.set_poll_read_limit(Some(len - 1));
    assert_eq!(reg.usage_series(&g.id, 0), Value::Null);
    assert_eq!(poll_read_failures(&reg, &g.id).len(), 2, "a second episode is a second report");
}

#[test]
fn an_audit_window_over_its_limit_fails_soft_as_a_truncated_window() {
    // #3469, the audit half. The window is read by the viewer's follow poll
    // and by derivations. The degrade is an EMPTY window marked TRUNCATED, so
    // the two that read the flag (`front_door_refusals`, `refusal_roster`) see
    // a partial window rather than a confident empty timeline. `audit_log`'s
    // callers drop the flag and see it as empty, which is what the §1c table
    // in crash-observability.md says.
    let (reg, d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let orch = reg.spawn_agent(&g.id, Role::Orchestrator, "orch", "", false, None).unwrap();
    let text = "a refused report";
    let lines = [
        audit_jsonl_line(&prompt_line(1_000, "w-1", &orch.id, text)),
        audit_jsonl_line(&refusal_line(1_001, "w-1", &orch.id, text, "arrival")),
    ];
    let body = lines.join("\n") + "\n";
    fs::write(d.path().join(g.id.as_str()).join("audit.jsonl"), &body).unwrap();

    // Positive control: under the limit the refusal is seen, untruncated.
    let seen = reg.front_door_refusals(&g.id);
    assert_eq!((seen.total, seen.window_truncated), (1, false), "the fixture is readable: {:?}", seen.items);

    reg.set_poll_read_limit(Some(body.len() as u64 - 1));
    let err = reg.try_audit_log_windowed(&g.id).expect_err("an over-limit generation is an Err");
    assert!(err.contains("audit.jsonl") && err.contains("read limit"), "the error names the file and why: {err}");
    let (entries, truncated) = reg.audit_log_windowed(&g.id);
    assert!(entries.is_empty() && truncated, "the degrade is an empty window marked truncated");
    let r = reg.front_door_refusals(&g.id);
    assert!(r.window_truncated, "a derivation over the degrade reports a partial window, not a complete zero");

    let rows = poll_read_failures(&reg, &g.id);
    assert_eq!(rows.len(), 1, "reported once: {rows:?}");
    assert_eq!(rows[0].detail["reader"], json!("audit"));
    // And the read is whole again once it can be served.
    assert_eq!(reg.front_door_refusals(&g.id).total, 1);
}

#[test]
fn the_bounded_audit_window_matches_the_whole_log_trim_across_both_generations() {
    // #3469 changed HOW the window is built — per generation, into a deque
    // capped at `AUDIT_VIEW_LIMIT`, instead of concatenating both files and
    // trimming a Vec of every entry — and the answer must not move. The
    // fixture straddles the rotation boundary so the order across the two
    // files is part of what is pinned, and the rotated file has no trailing
    // newline (the case the old concatenation had a guard for).
    let (reg, d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let dir = d.path().join(g.id.as_str());
    let entry = |seq: usize| {
        audit_jsonl_line(&AuditEntry {
            ts_ms: seq as u64,
            actor: "loomux".into(),
            action: "seeded".into(),
            detail: json!({ "seq": seq }),
        })
    };
    let write = |total: usize| {
        let split = total / 2;
        let old: Vec<String> = (0..split).map(entry).collect();
        let new: Vec<String> = (split..total).map(entry).collect();
        fs::write(dir.join("audit.1.jsonl"), old.join("\n")).unwrap(); // no trailing newline
        fs::write(dir.join("audit.jsonl"), new.join("\n") + "\n").unwrap();
    };

    write(AUDIT_VIEW_LIMIT);
    let (all, cut) = reg.audit_log_windowed(&g.id);
    assert!(!cut, "exactly the limit is not a cut");
    assert_eq!(all.len(), AUDIT_VIEW_LIMIT);
    assert_eq!(all[0].detail["seq"], json!(0));

    write(AUDIT_VIEW_LIMIT + 1);
    let (w, cut) = reg.audit_log_windowed(&g.id);
    assert!(cut, "one over the limit is a cut");
    assert_eq!(w.len(), AUDIT_VIEW_LIMIT);
    let seqs: Vec<u64> = w.iter().map(|e| e.detail["seq"].as_u64().unwrap()).collect();
    let want: Vec<u64> = (1..=AUDIT_VIEW_LIMIT as u64).collect();
    assert!(seqs == want, "the OLDEST entry is the one dropped, and order holds across the rotation");
    // #3493 review N2: the window never holds more than the limit's worth of
    // slots. `Vec::from(VecDeque)` keeps the deque's buffer, so the returned
    // capacity IS the window's reservation.
    assert!(w.capacity() <= AUDIT_VIEW_LIMIT, "a full window is capped at the limit: {}", w.capacity());

    // And a short log reserves a short window, not all 5000 slots up front.
    write(10);
    let (short, cut) = reg.audit_log_windowed(&g.id);
    assert!(!cut);
    assert_eq!(short.len(), 10);
    assert!(short.capacity() < 100, "a 10-entry log must not reserve the whole window: {}", short.capacity());
}

#[test]
fn an_mcp_group_usage_call_is_a_writer_to_the_series() {
    // #2941 review W1. Four permanent surfaces used to say the sampler runs on
    // "the view publisher thread". It does not: `compute_group_usage` has one
    // caller (`group_usage_memoed`) and three ways in, and the MCP
    // `group_usage` tool is one of them — it asks with `Duration::ZERO`, so it
    // never serves the memo, always recomputes, and therefore always samples.
    //
    // This pins the PROPERTY the corrected docs now claim, rather than the
    // prose: a caller that is not the publisher writes rows. `group_usage` is
    // that call's own entry point (`mcp.rs`'s tool arm calls exactly this), so
    // driving it here exercises the same chain without standing up an MCP
    // server.
    let proj = tempfile::tempdir().unwrap();
    let (reg, _d) = test_registry();
    reg.set_claude_projects_dir(proj.path().to_path_buf());
    reg.set_series_bucket_ms(0);
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "task", false, None).unwrap();
    write_claude_transcript(proj.path(), w.session_id.as_deref().unwrap(), 1000, 500);

    assert!(series_lines(&reg, &g.id).is_empty(), "nothing sampled yet");
    // The un-memoed entry point, which is what the MCP tool arm calls.
    reg.group_usage(&g.id);
    assert_eq!(
        series_lines(&reg, &g.id).len(),
        1,
        "a non-publisher caller of group_usage appends to the series"
    );
}

#[test]
fn the_coverage_floor_is_the_oldest_ts_not_the_first_row_appended() {
    // #2941 review round 2 premortem. Rows land in WRITE order, and
    // `should_sample` deliberately treats a backwards clock as "elapsed" so a
    // wall-clock correction cannot wedge a key — so after one correction the
    // first row in the file is not the oldest one in it. The floor is a claim
    // about how far back the history goes ("series since …"), so reading it off
    // the first row would print a floor LATER than the panel's own data, which
    // is the one thing that number exists to prevent.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let dir = reg.state_root().join(g.id.as_str());
    fs::create_dir_all(&dir).unwrap();
    let row = |ts: u64| {
        json!({"ts_ms":ts,"kind":"sample","key":"s1","agent":"w-1","block":"worker",
               "cli":"claude","role":"worker","in":ts,"out":0,"cache_w":0,"cache_r":0,
               "cost_usd":null,"estimated":false,"source":"transcript","model":null})
        .to_string()
    };
    // Written in this order; the clock went backwards between the first and the
    // second, which is exactly the case `should_sample` keeps sampling through.
    fs::write(
        dir.join("usage-series.jsonl"),
        format!("{}\n{}\n{}\n", row(5_000), row(1_000), row(9_000)),
    )
    .unwrap();

    let view = reg.usage_series(&g.id, 0);
    assert_eq!(
        view["first_ts_ms"].as_u64(),
        Some(1_000),
        "the floor is the oldest ts in the file, not the first row appended: {view}"
    );
    // The discriminating control: the first row's ts is a DIFFERENT value, so
    // this cannot pass under an implementation that reads `all.first()`.
    assert_ne!(view["first_ts_ms"].as_u64(), Some(5_000));
    assert_eq!(view["rows"].as_array().unwrap().len(), 3, "and nothing is dropped");
}

// ---------- the statusline cost figure ----------

#[test]
fn parse_session_cost_reads_the_lowest_statusline_dollar() {
    // Typical Claude statusline at the bottom of the pane.
    let pane = "some agent output\n$ ran a command\nmodel: sonnet · $0.42 · 12k tokens";
    assert_eq!(parse_session_cost(pane), Some(0.42));
    // Thousands separators tolerated; bottom-most render wins.
    assert_eq!(parse_session_cost("cost $1.00\ntotal $1,234.56 session"), Some(1234.56));
    // A bare "$" or "$." with no digits is not a cost.
    assert_eq!(parse_session_cost("price: $ TBD\nsee $.foo"), None);
    // No dollar figure at all.
    assert_eq!(parse_session_cost("just some\noutput lines"), None);
    // Whole-dollar amount.
    assert_eq!(parse_session_cost("session cost $3"), Some(3.0));
}
