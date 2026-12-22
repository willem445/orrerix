//! The pane cache-age timer's backend half.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// #3407 — the pane cache-age timer's backend half: the activity fold on the
// usage merge, the resolved TTL on each usage row, the human "Compact now",
// and the orchestrator's idle-compact backstop.
// ---------------------------------------------------------------------------

const MIN: u64 = 60_000;

/// One usage row, `input` tokens, observed at `at` — the shape the usage tick
/// writes, with a distinctive key so it cannot collide with a live agent's.
fn cache_snap(input: u64, cache_read: u64, cost: f64, at: u64) -> UsageSnapshot {
    UsageSnapshot {
        cache_read_tokens: cache_read,
        updated_ms: at,
        ..usage_snap("sess-cacheage", "w-cacheage", cost, input, 0)
    }
}

fn usage_row<'a>(usage: &'a Value, key_agent: &str) -> &'a Value {
    usage["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == key_agent)
        .unwrap_or_else(|| panic!("no usage row for {key_agent}: {usage}"))
}

#[test]
fn a_usage_row_records_when_its_counters_last_moved_and_what_the_wake_cost() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let t0 = 1_000 * MIN;
    // First sighting: the row arrives carrying history, so nothing is known
    // about when its last request was — the fold refuses to charge a
    // cumulative total to one wake.
    reg.upsert_usage_snapshot(&g.id, cache_snap(100, 0, 1.0, t0));
    let u = reg.group_usage(&g.id);
    let row = usage_row(&u, "w-cacheage");
    assert_eq!(row["last_active_ms"], Value::Null, "first sighting is unknown: {row}");
    assert_eq!(row["last_wake"], Value::Null);

    // Ten quiet minutes, then the counters move: a wake, carrying the DELTA.
    let t1 = t0 + 10 * MIN;
    reg.upsert_usage_snapshot(&g.id, cache_snap(150, 900_000, 1.5, t1));
    let u = reg.group_usage(&g.id);
    let row = usage_row(&u, "w-cacheage");
    assert_eq!(row["last_active_ms"], json!(t1));
    assert_eq!(row["last_wake"]["at_ms"], json!(t1));
    assert_eq!(row["last_wake"]["input_tokens"], json!(50));
    assert_eq!(row["last_wake"]["cache_read_tokens"], json!(900_000));
    assert_eq!(row["last_wake"]["idle_before_ms"], Value::Null, "the gap before a first-ever movement is unknown");

    // Movement inside the wake gap is the same turn: the clock advances, the
    // recorded wake stands.
    let t2 = t1 + 20_000;
    reg.upsert_usage_snapshot(&g.id, cache_snap(160, 900_000, 1.6, t2));
    let row = usage_row(&reg.group_usage(&g.id), "w-cacheage").clone();
    assert_eq!(row["last_active_ms"], json!(t2));
    assert_eq!(row["last_wake"]["at_ms"], json!(t1));

    // An unmoved reading is not a request, whatever its timestamp.
    reg.upsert_usage_snapshot(&g.id, cache_snap(160, 900_000, 1.6, t2 + 30 * MIN));
    let row = usage_row(&reg.group_usage(&g.id), "w-cacheage").clone();
    assert_eq!(row["last_active_ms"], json!(t2), "no growth, no activity");

    // The next wake after a real gap carries its measured gap.
    let t3 = t2 + 7 * MIN;
    reg.upsert_usage_snapshot(&g.id, cache_snap(170, 1_000_000, 1.7, t3));
    let row = usage_row(&reg.group_usage(&g.id), "w-cacheage").clone();
    assert_eq!(row["last_wake"]["idle_before_ms"], json!(7 * MIN));
    assert_eq!(row["last_wake"]["cache_read_tokens"], json!(100_000));

    // The activity is durable: it is on disk in usage.json, not only in the
    // value this call computed.
    let disk = fs::read_to_string(reg.state_root().join(g.id.as_str()).join("usage.json")).unwrap();
    assert!(disk.contains(&format!("\"last_active_ms\": {t3}")), "{disk}");
}

#[test]
fn a_usage_row_carries_its_resolved_ttl_from_the_cli_or_the_block() {
    let (reg, _d) = test_registry();
    let mut r = rails();
    let g = reg.create_group("C:/tmp/repo", r.clone()).unwrap();
    reg.upsert_usage_snapshot(&g.id, cache_snap(1, 0, 0.0, MIN));
    let row = usage_row(&reg.group_usage(&g.id), "w-cacheage").clone();
    // The row's block is `worker`, on claude: CliCaps' conservative five.
    assert_eq!(row["cache_ttl_minutes"], json!(5));
    assert_eq!(row["cache_cooling_after_ms"], json!(3 * MIN));
    assert_eq!(row["compact_supported"], json!(true));

    // The block override wins over the CLI default.
    r.blocks.iter_mut().find(|b| b.id == "worker").unwrap().cache_ttl_minutes = Some(60);
    let g2 = reg.create_group("C:/tmp/repo2", r.clone()).unwrap();
    reg.upsert_usage_snapshot(&g2.id, cache_snap(1, 0, 0.0, MIN));
    let row = usage_row(&reg.group_usage(&g2.id), "w-cacheage").clone();
    assert_eq!(row["cache_ttl_minutes"], json!(60));
    assert_eq!(row["cache_cooling_after_ms"], json!(48 * MIN));

    // `0` is "unknown": no TTL, so no cooling threshold either.
    r.blocks.iter_mut().find(|b| b.id == "worker").unwrap().cache_ttl_minutes = Some(0);
    let g3 = reg.create_group("C:/tmp/repo3", r).unwrap();
    reg.upsert_usage_snapshot(&g3.id, cache_snap(1, 0, 0.0, MIN));
    let row = usage_row(&reg.group_usage(&g3.id), "w-cacheage").clone();
    assert_eq!(row["cache_ttl_minutes"], Value::Null);
    assert_eq!(row["cache_cooling_after_ms"], Value::Null);
}

pub(crate) fn pct(oid: &str, p: u32) -> HashMap<String, u32> {
    [(oid.to_string(), p)].into_iter().collect()
}

// ---------------------------------------------------------------------------
// #3831: the TTL a session's own cache writes show, as the middle rung of the
// one resolver — on the usage row, and on the idle-compact backstop.
// ---------------------------------------------------------------------------

/// A usage row for `agent` stored under `key`, whose session was last seen
/// writing to a cache of `detected` minutes.
fn detected_snap(key: &str, agent: &str, detected: Option<u32>) -> UsageSnapshot {
    UsageSnapshot { detected_cache_ttl_minutes: detected, ..usage_snap(key, agent, 1.0, 100, 0) }
}

#[test]
fn a_detected_ttl_sits_between_the_blocks_and_the_clis_on_the_usage_row() {
    let row_for = |declared: Option<u32>, detected: Option<u32>| -> Value {
        let (reg, _d) = test_registry();
        let mut r = rails();
        r.blocks.iter_mut().find(|b| b.id == "worker").unwrap().cache_ttl_minutes = declared;
        let g = reg.create_group("C:/tmp/repo", r).unwrap();
        reg.upsert_usage_snapshot(&g.id, detected_snap("sess-ttl", "w-ttl", detected));
        usage_row(&reg.group_usage(&g.id), "w-ttl").clone()
    };
    let read = |row: &Value| (row["cache_ttl_minutes"].clone(), row["cache_ttl_source"].clone(), row["cache_cooling_after_ms"].clone());

    // Three values that differ pairwise — 30 declared, 60 detected, 5 from the
    // CLI — so no rung can be mistaken for another.
    assert_eq!(read(&row_for(Some(30), Some(60))), (json!(30), json!("block"), json!(24 * MIN)));
    assert_eq!(read(&row_for(None, Some(60))), (json!(60), json!("session"), json!(48 * MIN)));
    assert_eq!(read(&row_for(None, None)), (json!(5), json!("cli"), json!(3 * MIN)));
    // A block's `0` is a decision to infer nothing; the detected hour below it
    // does not get a turn.
    assert_eq!(read(&row_for(Some(0), Some(60))), (Value::Null, Value::Null, Value::Null));
    // A persisted value no provider describes is ignored, not trusted.
    assert_eq!(read(&row_for(None, Some(0))), (json!(5), json!("cli"), json!(3 * MIN)));
    assert_eq!(read(&row_for(None, Some(100_000))), (json!(5), json!("cli"), json!(3 * MIN)));
}

// ---------------------------------------------------------------------------
// #3407 review round 1: the drive arms of "in flight" (N1), the re-baseline
// across a source flip (N2), and the honest Compact-now reply (N3).
// ---------------------------------------------------------------------------

#[test]
fn a_statusline_read_between_two_transcript_reads_never_reports_the_whole_history_as_a_wake() {
    // N2's sequence through the real merge: a transcript row with a session's
    // history, one tick where a zero-token statusline read carrying a dollar
    // figure replaces it (the no-downgrade rule lets a priced read win), then the
    // transcript again with ONE request's growth.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let t0 = 1_000 * MIN;
    reg.upsert_usage_snapshot(&g.id, cache_snap(100_000, 5_000_000, 9.0, t0));
    reg.upsert_usage_snapshot(&g.id, cache_snap(100_000, 5_000_000, 9.0, t0 + MIN));
    let statusline = UsageSnapshot {
        source: "statusline".to_string(),
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_tokens: 0,
        cache_read_tokens: 0,
        ..cache_snap(0, 0, 9.0, t0 + 2 * MIN)
    };
    reg.upsert_usage_snapshot(&g.id, statusline);
    reg.upsert_usage_snapshot(&g.id, cache_snap(100_010, 5_900_000, 9.4, t0 + 12 * MIN));
    let row = usage_row(&reg.group_usage(&g.id), "w-cacheage").clone();
    assert_eq!(row["last_active_ms"], json!(t0 + 12 * MIN), "the one request is activity: {row}");
    assert_eq!(row["last_wake"]["input_tokens"], json!(10), "the wake is ONE request, not the session: {row}");
    assert_eq!(row["last_wake"]["cache_read_tokens"], json!(900_000));
}

// #3831 PR A — the chip on solo, lead and plain agent panes. A solo pane's
// usage is read as ITS OWN CLI and ITS OWN session: `__solo__` is one group
// across panes running different CLIs, so the group's class default answers
// nothing for them.

/// One Claude assistant turn for `sid` with `input` tokens, under `proj`. The
/// transcript is found by session id under every project directory, so the
/// directory name only has to be one.
fn write_solo_claude_turn(proj: &Path, sid: &str, input: u64) {
    let dir = proj.join("C--tmp-solo");
    fs::create_dir_all(&dir).unwrap();
    let line = json!({"type":"assistant","message":{"id":format!("m{input}"),
        "model":"claude-opus-4-8",
        "usage":{"input_tokens":input,"output_tokens":0,
                 "cache_creation_input_tokens":0,"cache_read_input_tokens":0}}});
    fs::write(dir.join(format!("{sid}.jsonl")), format!("{line}\n")).unwrap();
}

#[test]
fn a_solo_panes_usage_row_is_read_from_its_own_session() {
    let proj = tempfile::tempdir().unwrap();
    let (reg, _d) = test_registry();
    reg.set_claude_projects_dir(proj.path().to_path_buf());
    let prepared = reg.solo_prepare("claude", "C:/tmp/solo", "my solo").unwrap();
    let agent = prepared["agent_id"].as_str().unwrap().to_string();
    reg.solo_bind(&agent, 7001).unwrap();
    reg.human_pane_session(&agent, "solo-claude-session")
        .expect("a bound solo pane takes its session id");

    // Before the first prompt there is no transcript to read.
    let before = reg.group_usage(solo_group_id());
    assert_eq!(usage_row(&before, &agent)["source"], "none");

    // The first prompt lands in the transcript; the next tick reads it.
    write_solo_claude_turn(proj.path(), "solo-claude-session", 1000);
    let after = reg.group_usage(solo_group_id());
    let row = usage_row(&after, &agent);
    assert_eq!(row["source"], "transcript", "the pane's own session is the source: {row}");
    assert_eq!(row["tokens"]["input"], json!(1000));
    assert!(row["last_active_ms"].is_number(), "the request is observed, so the chip has a reading: {row}");
}

#[test]
fn the_usage_collector_reads_a_solo_panes_cli_off_its_own_record() {
    // The class default is `claude`. A pi pane answering to that default would
    // read the wrong transcript store and carry the wrong TTL on its chip.
    let (reg, _d) = test_registry();
    let prepared = reg.solo_prepare("pi", "C:/tmp/solo", "pi solo").unwrap();
    let agent = prepared["agent_id"].as_str().unwrap().to_string();
    let u = reg.group_usage(solo_group_id());
    let row = usage_row(&u, &agent);
    assert_eq!(row["cli"], "pi", "a pi pane is read as pi: {row}");
    assert_eq!(row["cache_ttl_minutes"], Value::Null, "pi documents no fixed cache lifetime: {row}");
}

#[test]
fn an_adopted_plain_pane_is_read_as_its_own_cli_and_session() {
    // A plain agent pane is adopted at spawn with the CLI and session the
    // launcher already holds, so it reads the same way a solo pane does.
    let proj = tempfile::tempdir().unwrap();
    let (reg, _d) = test_registry();
    reg.set_claude_projects_dir(proj.path().to_path_buf());
    let adopted = reg
        .solo_adopt(7101, "plain claude", "C:/tmp/solo", Some("claude"), Some("adopted-session"))
        .unwrap();
    let agent = adopted["agent_id"].as_str().unwrap().to_string();
    write_solo_claude_turn(proj.path(), "adopted-session", 500);
    let u = reg.group_usage(solo_group_id());
    let row = usage_row(&u, &agent);
    assert_eq!(row["source"], "transcript", "{row}");
    assert_eq!(row["cli"], "claude", "{row}");
    assert!(row["cache_ttl_minutes"].is_number(), "claude's documented TTL reaches the row: {row}");

    // A CLI loomux does not know is refused rather than stored as a name
    // nothing reads.
    assert!(
        reg.solo_adopt(7102, "mystery", "C:/tmp/solo", Some("not-a-cli"), None).is_err(),
        "an unknown CLI must not be recorded on the pane"
    );
}

#[test]
fn a_session_id_is_taken_once_by_a_solo_or_lead_pane_and_only_as_a_path_segment() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let worker = reg.spawn_agent(&g.id, Role::Worker, "w", "task", false, None).unwrap();
    assert!(
        reg.human_pane_session(&worker.id, "worker-session").is_err(),
        "a delegate learns its session from its own CLI, never from the human"
    );

    let prepared = reg.solo_prepare("claude", "C:/tmp/solo", "solo").unwrap();
    let agent = prepared["agent_id"].as_str().unwrap().to_string();
    assert!(
        reg.human_pane_session(&agent, "../escape").is_err(),
        "a session id names a transcript file, so it must be one path component"
    );
    assert_eq!(reg.agent(&agent).unwrap().session_id, None, "a refused id is not recorded");

    reg.human_pane_session(&agent, "first-session").unwrap();
    assert!(
        reg.human_pane_session(&agent, "second-session").is_err(),
        "an id already set is never overwritten"
    );
    assert_eq!(reg.agent(&agent).unwrap().session_id.as_deref(), Some("first-session"));
}

#[test]
fn a_session_a_live_pane_holds_is_refused_to_a_second_pane_until_that_pane_exits() {
    // Two live panes on one transcript merge into one usage row, so the second
    // claim is refused and the holder keeps its session. The claim frees up once
    // the holder's pty has exited.
    let (reg, _d) = test_registry();
    let first = reg.solo_prepare("claude", "C:/tmp/solo", "first").unwrap();
    let first_id = first["agent_id"].as_str().unwrap().to_string();
    reg.human_pane_session(&first_id, "shared-session").expect("the first claim lands");

    let second = reg.solo_prepare("claude", "C:/tmp/solo", "second").unwrap();
    let second_id = second["agent_id"].as_str().unwrap().to_string();
    assert!(reg.human_pane_session(&second_id, "shared-session").is_err(), "a live pane holds this session");
    assert!(
        reg.solo_adopt(7301, "third", "C:/tmp/solo", Some("claude"), Some("shared-session")).is_err(),
        "adoption refuses a held session the same way"
    );
    assert_eq!(reg.agent(&second_id).unwrap().session_id, None, "a refused claim is not recorded");
    assert_eq!(reg.agent(&first_id).unwrap().session_id.as_deref(), Some("shared-session"), "the holder keeps it");
    assert!(
        reg.human_pane_session(&first_id, "shared-session").is_ok(),
        "the holder re-reporting its own id is still a success"
    );

    reg.mark_dead(&first_id, Some(0));
    reg.human_pane_session(&second_id, "shared-session")
        .expect("a dead pane has given its session up, so the claim frees");
}

/// `solo_adopt`'s one-holder rule must survive two adoptions at once, not just
/// two in sequence (the test above covers sequence).
///
/// "Does a live pane hold this session?" and the insert that makes the new pane
/// its holder are ONE critical section (#3831, deferred from #3837's review).
/// With the check under one lock acquisition and the insert under another, two
/// panes adopted on one session at the same moment both pass the check — the
/// whole mint sits in that window — and the registry then holds two live
/// entries on one transcript, which the usage tick reads into one row.
///
/// The assertion is exact rather than statistical: however the two threads
/// interleave, exactly one adoption may succeed and exactly one live entry may
/// hold the session. Forty rounds, because one round of the split form passes
/// by luck about as often as its race is lost.
#[test]
fn two_panes_adopted_on_one_session_at_once_leave_exactly_one_holder() {
    let (reg, _d) = test_registry();
    let reg = std::sync::Arc::new(reg);
    // Every LIVE agent the roster holds on this session.
    let holders = |session: &str| -> Vec<String> {
        reg.list_agents(solo_group_id())
            .as_array()
            .expect("a roster")
            .iter()
            .filter(|a| a["session"] == session && a["status"] != "dead")
            .map(|a| a["id"].as_str().unwrap().to_string())
            .collect()
    };
    let mut refused = 0;
    for round in 0u32..40 {
        let session = format!("raced-session-{round}");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = (0..2u32)
            .map(|side| {
                let reg = std::sync::Arc::clone(&reg);
                let barrier = std::sync::Arc::clone(&barrier);
                let session = session.clone();
                // Two DIFFERENT ptys, so the by-pty claim cannot be what
                // decides it: only the session can.
                let pty = 7_500 + round * 2 + side;
                std::thread::spawn(move || {
                    barrier.wait(); // start both inside the window, not one after the other
                    reg.solo_adopt(pty, "raced", "C:/tmp/solo", Some("claude"), Some(session.as_str()))
                })
            })
            .collect();
        let results: Vec<Result<Value, String>> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let won: Vec<&Value> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
        let lost: Vec<&String> = results.iter().filter_map(|r| r.as_ref().err()).collect();
        assert_eq!(
            (won.len(), lost.len()),
            (1, 1),
            "round {round}: two concurrent adoptions of session {session:?} must be one success and \
             one refusal; both succeeding means the check and the insert were not one critical \
             section, and two live panes now share one transcript: {results:?}"
        );
        assert!(lost[0].contains("already held by live pane"), "the loser is told why: {}", lost[0]);
        refused += lost.len();
        // The registry agrees with what the callers were told: one live entry
        // holds the session, and it is the winner's.
        let winner = won[0]["agent_id"].as_str().unwrap();
        assert_eq!(holders(&session), vec![winner.to_string()], "round {round}: exactly the winner holds {session:?}");
    }
    // Control: forty refusals were SEEN, counted off the results themselves —
    // so the loop ran, and one adoption lost in every round of it.
    assert_eq!(refused, 40);
    // The refused racer leaves nothing behind: one adoption audited per round.
    assert_eq!(audit_count(&reg, solo_group_id(), "solo-adopt"), 40);
}

/// The two doors that give a pane a session — `solo_adopt` and
/// `human_pane_session` — decide under the same lock, so racing one against the
/// other on one session also leaves exactly one holder.
///
/// **The report is started a little later each round, on purpose.** Released
/// together, the report always wins: it is one short critical section, and the
/// adoption has a pre-flight and a whole mint ahead of its insert. That
/// interleaving is safe even with the adoption's check split from its insert —
/// its pre-flight simply sees the reporter — so a test that only ever produced
/// it could not fail. The interleaving that matters is the report landing
/// AFTER the adoption's pre-flight and BEFORE its insert, inside the mint. The
/// stagger walks the report's start across that window, 25 microseconds a
/// round; it changes which interleaving is exercised and never the answer,
/// which is one winner however the two are ordered.
#[test]
fn an_adoption_racing_a_session_report_on_one_session_leaves_exactly_one_holder() {
    let (reg, _d) = test_registry();
    let reg = std::sync::Arc::new(reg);
    for round in 0u32..40 {
        let session = format!("crossed-session-{round}");
        let prepared = reg.solo_prepare("claude", "C:/tmp/solo", "reporter").unwrap();
        let reporter = prepared["agent_id"].as_str().unwrap().to_string();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let adopt = {
            let (reg, barrier, session) = (std::sync::Arc::clone(&reg), std::sync::Arc::clone(&barrier), session.clone());
            std::thread::spawn(move || {
                barrier.wait();
                reg.solo_adopt(7_700 + round, "adopter", "C:/tmp/solo", Some("claude"), Some(session.as_str()))
                    .map(|v| v["agent_id"].as_str().unwrap().to_string())
            })
        };
        let report = {
            let (reg, barrier, session, reporter) =
                (std::sync::Arc::clone(&reg), std::sync::Arc::clone(&barrier), session.clone(), reporter.clone());
            std::thread::spawn(move || {
                barrier.wait();
                // A spin, not a sleep: a sleep's granularity is far coarser
                // than the window being aimed at.
                let start = std::time::Instant::now() + std::time::Duration::from_micros(25 * u64::from(round));
                while std::time::Instant::now() < start {
                    std::hint::spin_loop();
                }
                reg.human_pane_session(&reporter, &session).map(|()| reporter)
            })
        };
        let results = [adopt.join().unwrap(), report.join().unwrap()];
        let won: Vec<&String> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
        assert_eq!(won.len(), 1, "round {round}: exactly one of the two doors may win {session:?}: {results:?}");
        assert_eq!(
            reg.agent(won[0]).and_then(|a| a.session_id),
            Some(session.clone()),
            "round {round}: the winner holds the session"
        );
        // The reporter either won, or was refused and holds nothing.
        if won[0] != &reporter {
            assert_eq!(reg.agent(&reporter).unwrap().session_id, None, "round {round}: a refused report records nothing");
        }
    }
}

/// What a restart does to the chip (#3831 review round 2): a restored pane
/// resumes its SESSION, a usage row is keyed by session id, and the row's
/// activity is persisted with it. So the row this build finds on disk is the
/// restored pane's own, and its chip reads the age that session had on record
/// — it does not wait for another request. The pane that does wait is one
/// whose session has nothing on record, which is the control here.
#[test]
fn a_restored_panes_row_keeps_the_activity_its_session_had_on_record() {
    const BEFORE_RESTART: u64 = 1_759_900_000_000;
    let proj = tempfile::tempdir().unwrap();
    let (reg, _d) = test_registry();
    reg.set_claude_projects_dir(proj.path().to_path_buf());

    // What the previous run left on disk: one row for this session, with a
    // request on record, under the pane identity it had THEN.
    let dir = reg.state_root().join(solo_group_id().as_str());
    fs::create_dir_all(&dir).unwrap();
    let stored = json!([{
        "key": "restored-session", "agent_id": "solo-before-restart", "name": "before", "role": "solo",
        "source": "transcript", "block": "solo", "cli": "claude",
        "input_tokens": 1000, "output_tokens": 0, "cache_creation_tokens": 0, "cache_read_tokens": 0,
        "cost_usd": 0.005, "estimated": true,
        "model": "claude-opus-4-8", "current_model": "claude-opus-4-8",
        "updated_ms": BEFORE_RESTART,
        "activity": { "last_active_ms": BEFORE_RESTART, "last_wake": null, "baseline": null },
    }]);
    fs::write(dir.join("usage.json"), serde_json::to_string_pretty(&stored).unwrap()).unwrap();
    // The transcripts as the sessions left them: nothing has been sent since.
    write_solo_claude_turn(proj.path(), "restored-session", 1000);
    write_solo_claude_turn(proj.path(), "never-seen-session", 700);

    // The restart: a NEW pane identity resumes the old session...
    let prepared = reg.solo_prepare("claude", "C:/tmp/solo", "restored").unwrap();
    let restored = prepared["agent_id"].as_str().unwrap().to_string();
    reg.solo_bind(&restored, 7_801).unwrap();
    reg.human_pane_session(&restored, "restored-session").unwrap();
    // ...and a second pane resumes a session this store has never seen.
    let unseen = reg
        .solo_adopt(7_802, "no record", "C:/tmp/solo", Some("claude"), Some("never-seen-session"))
        .unwrap();
    let unseen = unseen["agent_id"].as_str().unwrap().to_string();

    let usage = reg.group_usage(solo_group_id());
    let row = usage_row(&usage, &restored);
    assert_eq!(row["source"], "transcript", "control: the restored pane's session is read: {row}");
    assert_eq!(row["live"], json!(true));
    assert_eq!(
        row["last_active_ms"],
        json!(BEFORE_RESTART),
        "the restored pane's reading is the activity its session had on record: {row}"
    );
    assert_eq!(row["last_wake"], Value::Null, "resuming a session is not a request: {row}");
    // The stored row was taken over by the new identity, not doubled beside it.
    let rows = usage["agents"].as_array().unwrap();
    assert!(rows.iter().all(|r| r["id"] != "solo-before-restart"), "the old identity keeps no row: {usage}");
    assert_eq!(rows.iter().filter(|r| r["id"] == restored.as_str()).count(), 1);

    // Control: a session with nothing on record is a first sighting, and that
    // is the pane whose chip reads `cache —` until its next request.
    let row = usage_row(&usage, &unseen);
    assert_eq!(row["source"], "transcript", "control: this pane's session is read too: {row}");
    assert_eq!(row["last_active_ms"], Value::Null, "nothing on record, nothing to read: {row}");
}
