//! The delivery queue: coalesced flush, kill-exit notices, restart survival, the staged-orphan archive, read_playbook, and front-door refusals with their roster.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ---------------------------------------------------------------------------
// #533-A — coalesced queue flush: the registry half (the pure planning half
// lives in `queue.rs`'s own unit tests). `run_queue_drainer` itself still
// cannot be exercised here for the reasons the block comment above gives —
// what IS driven below is the exact registry seam the drainer calls once its
// plan is made, which is where a coalesced flush's bookkeeping can actually
// go wrong.
// ---------------------------------------------------------------------------

#[test]
fn a_coalesced_flush_closes_out_every_constituent_on_the_one_submit() {
    // #451 three-state confirmation is per-PANE (`last_delivery` keyed by
    // pty), so one combined paste yields ONE outcome — and that outcome is
    // the outcome of every constituent it carried. Leaving any of them
    // queued would replay text the pane already received.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 141u32;

    for t in ["here is the context", "now do the task", "one correction"] {
        reg.enqueue_text(&g.id, &w.id, "orch", t, pty, queue::EnqueueReason::BehindQueue).unwrap();
    }
    let batch: Vec<(u64, u64)> =
        reg.queue_snapshot(pty).iter().map(|e| (e.id, e.enqueued_ms)).collect();
    assert_eq!(batch.len(), 3);

    reg.pop_batch_dequeued(&g.id, pty, &batch);

    assert_eq!(reg.queue_depth(pty), 0, "one submit must close out ALL of its constituents");
    let dequeued: Vec<_> = reg
        .audit_log(&g.id)
        .into_iter()
        .filter(|e| e.action == "delivery-dequeued")
        .collect();
    assert_eq!(dequeued.len(), 3, "each payload's own id must still close out individually");
    for e in &dequeued {
        assert_eq!(e.detail["combined"], json!(3), "each line names the batch it went out in: {:?}", e.detail);
        assert_eq!(
            e.detail["combined_ids"].as_array().map(|a| a.len()),
            Some(3),
            "a later reader must be able to tell one paste from three: {:?}",
            e.detail
        );
    }
}

#[test]
fn a_single_entry_flush_audits_exactly_as_it_did_before_coalescing_existed() {
    // The uncontended case must be untouched: no batch fields, no claim
    // that anything was combined, because nothing was.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 142u32;

    reg.enqueue_text(&g.id, &w.id, "orch", "alone", pty, queue::EnqueueReason::Arrival).unwrap();
    let e = reg.queue_snapshot(pty)[0].clone();
    reg.pop_batch_dequeued(&g.id, pty, &[(e.id, e.enqueued_ms)]);

    let line = reg
        .audit_log(&g.id)
        .into_iter()
        .find(|a| a.action == "delivery-dequeued")
        .expect("the pop must still be audited");
    assert!(line.detail["combined"].is_null(), "a lone delivery was not combined with anything: {:?}", line.detail);
    assert!(line.detail["combined_ids"].is_null(), "{:?}", line.detail);
    assert_eq!(reg.queue_depth(pty), 0);
}

#[test]
fn drop_superseded_removes_by_id_anywhere_in_the_queue_and_audits_each() {
    // Superseded constituents must leave the queue BEFORE anything is
    // combined — and never silently: a dropped payload is audited on every
    // other drop path, and this one is no different.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 143u32;

    for t in ["first", "second", "third"] {
        reg.enqueue_text(&g.id, &w.id, "orch", t, pty, queue::EnqueueReason::BehindQueue).unwrap();
    }
    let snap = reg.queue_snapshot(pty);
    let (first, middle) = (snap[0].id, snap[1].id);
    reg.drop_superseded(&g.id, pty, &[queue::Superseded { id: middle, by: first }]);

    let snap = reg.queue_snapshot(pty);
    assert_eq!(snap.len(), 2, "only the superseded entry leaves");
    assert_eq!(snap[0].payload.text(), Some("first"), "surviving order is unchanged");
    assert_eq!(snap[1].payload.text(), Some("third"), "surviving order is unchanged");

    let dropped = reg
        .audit_log(&g.id)
        .into_iter()
        .find(|e| e.action == "delivery-dropped" && e.detail["id"] == json!(middle))
        .expect("a superseded drop must never be silent");
    assert_eq!(dropped.detail["reason"], json!("superseded"));
    assert_eq!(dropped.detail["superseded_by"], json!(first), "the record must name the survivor");
}

#[test]
fn a_superseded_drop_moves_its_repeat_count_onto_the_survivor() {
    // rev-13 F4: `admit` bumps the survivor's `coalesced` when it catches a
    // byte-identical repeat at admission; a drain-time drop must fold the
    // same way or the flush header under-reports for exactly the case the
    // drain-time re-check exists to catch.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 146u32;

    reg.enqueue_text(&g.id, &w.id, "orch", "status?", pty, queue::EnqueueReason::Question).unwrap();
    // Two admission-time repeats fold into the survivor the normal way.
    reg.enqueue_text(&g.id, &w.id, "orch", "status?", pty, queue::EnqueueReason::BehindQueue).unwrap();
    reg.enqueue_text(&g.id, &w.id, "orch", "status?", pty, queue::EnqueueReason::BehindQueue).unwrap();
    reg.enqueue_text(&g.id, &w.id, "orch", "unrelated", pty, queue::EnqueueReason::BehindQueue).unwrap();
    let survivor = reg.queue_snapshot(pty)[0].id;
    assert_eq!(reg.queue_snapshot(pty)[0].coalesced, 2, "precondition: admission folded two");

    // An id that is not in the queue must not invent a fold out of nothing.
    reg.drop_superseded(&g.id, pty, &[queue::Superseded { id: survivor + 999, by: survivor }]);
    assert_eq!(
        reg.queue_snapshot(pty)[0].coalesced, 2,
        "an id that isn't in the queue must not invent a fold"
    );

    // Now the real transfer: the second entry is dropped as superseded by
    // the first, and its own weight (itself, +1) moves onto the survivor.
    let other = reg.queue_snapshot(pty)[1].id;
    reg.drop_superseded(&g.id, pty, &[queue::Superseded { id: other, by: survivor }]);
    assert_eq!(
        reg.queue_snapshot(pty)[0].coalesced, 3,
        "the survivor absorbs the dropped entry itself (+1) on top of what it already had"
    );
    let dropped = reg
        .audit_log(&g.id)
        .into_iter()
        .find(|e| e.action == "delivery-dropped" && e.detail["id"] == json!(other))
        .expect("audited");
    assert_eq!(dropped.detail["folded_coalesced"], json!(1), "the transfer is reconstructible");
}

#[test]
fn drop_superseded_is_a_noop_when_nothing_is_superseded() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 144u32;
    reg.enqueue_text(&g.id, &w.id, "orch", "only", pty, queue::EnqueueReason::Arrival).unwrap();

    reg.drop_superseded(&g.id, pty, &[]);
    assert_eq!(reg.queue_depth(pty), 1);
    assert!(
        !reg.audit_log(&g.id).iter().any(|e| e.detail["reason"] == json!("superseded")),
        "an empty supersession list must not manufacture an audit line"
    );
}

#[test]
fn the_planner_and_the_registry_agree_on_what_one_flush_takes() {
    // The seam itself: what `queue::plan_flush` says goes out is exactly
    // what the registry then closes out. Pinned together because a drift
    // between them is silent — the queue would simply keep an entry the
    // paste already carried, and replay it.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 145u32;

    for t in ["a", "b", "c"] {
        reg.enqueue_text(&g.id, &w.id, "orch", t, pty, queue::EnqueueReason::BehindQueue).unwrap();
    }
    let snap = reg.queue_snapshot(pty);
    let plan = queue::plan_flush(&snap, queue::QUEUE_FLUSH_MAX_BYTES);
    assert_eq!(plan.batch.len(), 3, "the whole flushable backlog goes in one pass");

    reg.drop_superseded(&g.id, pty, &plan.superseded);
    let batch: Vec<(u64, u64)> = plan
        .batch
        .iter()
        .filter_map(|id| snap.iter().find(|e| e.id == *id).map(|e| (e.id, e.enqueued_ms)))
        .collect();
    reg.pop_batch_dequeued(&g.id, pty, &batch);
    assert_eq!(reg.queue_depth(pty), 0, "nothing the paste carried may stay queued");
}

// ---------------------------------------------------------------------------
// #533-B — kill-exit notices: audit-only for an exit the orchestrator (or the
// idle reaper) initiated, still a prompt for one nobody asked for.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// #468 / #467 — the delivery queue survives a loomux restart.
//
// Every test below simulates a restart the way the rest of this file already
// does (`relaunch_registry` over the SAME state dir — a fresh in-memory
// registry reading the previous process's files), because that is the only
// honest simulation available: a real restart re-mints pty ids and agent ids,
// and a test that reused either would prove a rebinding mechanism this code
// deliberately does not have. The one thing carried across is what a real
// restore carries across — the group id on disk and a resumed CLI session id.
// ---------------------------------------------------------------------------

/// Enqueue `texts` for a worker in a fresh group and hand back everything a
/// post-restart assertion needs. Kept as a helper because four tests need the
/// identical "a process died with a non-empty queue" starting state and the
/// interesting part of each is what happens AFTER.
fn queued_then_crashed(dir: &Path, texts: &[&str]) -> (GroupId, String, String) {
    let reg = relaunch_registry(dir);
    reg.set_port(45999);
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 220u32;
    for t in texts {
        reg.enqueue_text(&g.id, &w.id, "orch-1", t, pty, queue::EnqueueReason::Arrival).unwrap();
    }
    assert_eq!(reg.queue_depth(pty), texts.len(), "fixture must actually have queued everything");
    let session = w.session_id.clone().expect("a claude worker is assigned a session id at spawn");
    (g.id.clone(), w.id.clone(), session)
}

#[test]
fn the_snapshot_tracks_the_coalesced_flush_paths_too() {
    // #533 (merged as #537) added two queue mutators that this feature's own
    // invariant covers — "every mutation of `queues` rewrites the snapshot" —
    // and it was written against a base where `persist_queues` did not exist,
    // so neither inherited it. Both are load-bearing for durability:
    //
    // - `drop_superseded` removes byte-identical duplicates and moves their
    //   coalesce counts onto the survivor. Without a write, a restart
    //   RESURRECTS a delivery that was deliberately superseded and
    //   under-reports the survivor's fold count.
    // - `pop_batch_dequeued`'s multi-entry branch pops directly rather than
    //   delegating to `pop_front_dequeued`, so it does not inherit that
    //   function's write; a restart would replay an entry already pasted.
    //
    // Asserted against the FILE, not `queue_snapshot`, because the whole
    // question is what survives the process, not what is in memory.
    let (reg, dir) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 260u32;
    let path = dir.path().join(g.id.as_str()).join("queue.json");
    let on_disk = || -> Vec<String> {
        let text = fs::read_to_string(&path).expect("a snapshot must exist");
        queue::parse_snapshot(&text).0.iter()
            .filter_map(|e| e.delivery.payload.text().map(str::to_string)).collect()
    };

    reg.enqueue_text(&g.id, &w.id, "orch-1", "folded away", pty, queue::EnqueueReason::Arrival).unwrap();
    reg.enqueue_text(&g.id, &w.id, "orch-1", "survivor", pty, queue::EnqueueReason::Arrival).unwrap();
    let snap = reg.queue_snapshot(pty);
    let (first, second) = (snap[0].clone(), snap[1].clone());

    // The `Superseded` list is hand-built and fed straight in, deliberately:
    // WHEN `plan_flush` decides something is superseded is #533's policy and
    // #533's tests' business. What is asserted here is only the durability
    // contract this feature imposes on the mutator — that whatever it removes
    // from the live queue also leaves the file.
    reg.drop_superseded(&g.id, pty, &[queue::Superseded { id: first.id, by: second.id }]);
    assert_eq!(on_disk(), ["survivor"],
        "a superseded entry must leave the snapshot, or a restart re-delivers what was folded away");
    assert_eq!(reg.queue_snapshot(pty)[0].coalesced, 1,
        "and the survivor's folded count must be what the snapshot now carries");

    // And a multi-entry batch pop must not leave delivered entries on disk.
    reg.enqueue_text(&g.id, &w.id, "orch-1", "third ask", pty, queue::EnqueueReason::Arrival).unwrap();
    let live = reg.queue_snapshot(pty);
    let batch: Vec<(u64, u64)> = live.iter().map(|e| (e.id, e.enqueued_ms)).collect();
    assert_eq!(batch.len(), 2, "need a real multi-entry batch to exercise the non-delegating branch");
    reg.pop_batch_dequeued(&g.id, pty, &batch);
    assert!(on_disk().is_empty(),
        "entries delivered in one coalesced paste must leave the snapshot, or a restart replays them");
}

#[test]
fn one_groups_snapshot_never_contains_another_groups_queue() {
    // The live queue map is keyed by pty id, which is registry-GLOBAL: two
    // groups share one `OrchRegistry`. Without the entry's own `group` stamp
    // a snapshot would be written per group out of a map that isn't, and a
    // restart would replay one repo's prompts into another's panes.
    let (reg, dir) = test_registry();
    let a = reg.create_group("C:/tmp/repo-a", rails()).unwrap();
    let b = reg.create_group("C:/tmp/repo-b", rails()).unwrap();
    assert_ne!(a.id, b.id);
    let wa = reg.spawn_agent(&a.id, Role::Worker, "wa", "t", false, None).unwrap();
    let wb = reg.spawn_agent(&b.id, Role::Worker, "wb", "t", false, None).unwrap();

    reg.enqueue_text(&a.id, &wa.id, "orch-1", "for group a", 250, queue::EnqueueReason::Arrival).unwrap();
    reg.enqueue_text(&b.id, &wb.id, "orch-1", "for group b", 251, queue::EnqueueReason::Arrival).unwrap();

    for (gid, mine, theirs) in [(&a.id, "for group a", "for group b"), (&b.id, "for group b", "for group a")] {
        let body = fs::read_to_string(dir.path().join(gid.as_str()).join("queue.json")).unwrap();
        assert!(body.contains(mine), "{gid} must persist its own entry: {body}");
        assert!(!body.contains(theirs), "{gid} must NOT persist another group's entry: {body}");
    }
}

// ---------- #547: the staged-orphan archive ----------
//
// These helpers all edit `queue.json` as JSON rather than through
// `queue::serialize_snapshot`, for the reason the corrupt-snapshot test above
// does: what is being pinned is what a RESTART reads off disk, and going
// through the writer would test the writer's round trip instead. They also
// spell the policy numbers as literals rather than importing
// `queue::STAGED_*`, so every test here compiles against a build WITHOUT the
// archive and its red run is a behavioral failure rather than a missing name.

/// Make every entry in `group`'s snapshot look `by_ms` older than it is —
/// the only way to reach the age rule without a test that sleeps for a day.
fn age_snapshot(dir: &Path, group: &GroupId, by_ms: u64) {
    let path = dir.join(group.as_str()).join("queue.json");
    let mut v: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    for e in v["entries"].as_array_mut().unwrap() {
        let cur = e["enqueued_ms"].as_u64().unwrap();
        e["enqueued_ms"] = json!(cur.saturating_sub(by_ms));
    }
    fs::write(&path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
}

/// Fan `group`'s snapshot out into `n` fresh-but-unbindable entries carrying
/// `text`, ids ascending from the existing one. Reaching the entry/byte
/// backstops needs more entries than `QUEUE_MAX_PER_PANE` allows a fixture to
/// queue for real, and their AGE must stay recent or the age rule would be
/// what fired.
fn fan_out_snapshot(dir: &Path, group: &GroupId, n: usize, text: &str) -> Vec<u64> {
    let path = dir.join(group.as_str()).join("queue.json");
    let mut v: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let template = v["entries"][0].clone();
    let base = template["id"].as_u64().unwrap();
    let mut entries = Vec::new();
    let mut ids = Vec::new();
    for i in 0..n {
        let mut e = template.clone();
        e["id"] = json!(base + i as u64);
        e["payload"] = json!({ "kind": "text", "text": text });
        entries.push(e);
        ids.push(base + i as u64);
    }
    v["entries"] = json!(entries);
    fs::write(&path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
    ids
}

/// Every record currently in `group`'s archive file, in file order.
fn archive_rows(dir: &Path, group: &GroupId) -> Vec<Value> {
    let path = dir.join(group.as_str()).join("queue-orphans-archive.jsonl");
    match fs::read_to_string(&path) {
        Ok(t) => t
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str::<Value>(l).expect("every archive line must be one JSON record"))
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Payload texts `group`'s snapshot currently holds.
fn snapshot_texts(dir: &Path, group: &GroupId) -> Vec<String> {
    let body = fs::read_to_string(dir.join(group.as_str()).join("queue.json")).unwrap();
    let (entries, skipped) = queue::parse_snapshot(&body);
    assert_eq!(skipped, 0, "the fixture must leave a readable snapshot");
    entries.iter().filter_map(|e| e.delivery.payload.text().map(str::to_string)).collect()
}

/// Restart into `dir` and make ONE ordinary admission — the cheapest thing
/// that runs `persist_queues`, which is where recovery stages and where the
/// roll happens. Returns the live registry so the caller can keep asking it
/// questions.
fn restart_and_admit(dir: &Path, gid: &GroupId, pty: u32) -> OrchRegistry {
    let reg = relaunch_registry(dir);
    reg.set_port(45999);
    reg.create_group("C:/tmp/repo", rails()).unwrap();
    let fresh = reg.spawn_agent(gid, Role::Worker, "unrelated", "t", false, None).unwrap();
    reg.enqueue_text(gid, &fresh.id, "orch-1", "ordinary new work", pty, queue::EnqueueReason::Arrival)
        .unwrap();
    reg
}

#[test]
fn large_staged_payloads_are_bounded_by_the_byte_backstop() {
    // The entry count does not bound the WRITE: a queued payload is a whole
    // task brief and nothing clamps what is stored (`ORPHAN_TEXT_CAP_BYTES`
    // clamps only what `queue_orphans` hands back). Ten 16 KiB briefs are
    // well inside the 64-entry backstop and 2.5x over the 64 KiB one.
    let dir = tempfile::tempdir().unwrap();
    let (gid, _old, _session) = queued_then_crashed(dir.path(), &["big"]);
    let big = "x".repeat(16 * 1024);
    let ids = fan_out_snapshot(dir.path(), &gid, 10, &big);

    restart_and_admit(dir.path(), &gid, 945);

    let rows = archive_rows(dir.path(), &gid);
    let archived: Vec<u64> = rows.iter().map(|r| r["entry"]["id"].as_u64().unwrap()).collect();
    assert_eq!(archived, ids[..6],
        "163_840 staged bytes against a 65_536 cap: the 6 oldest roll until it fits: {archived:?}");
    assert_eq!(rows[0]["why"], json!("staged-byte-backstop"), "{:?}", rows[0]);
    let staged_bytes: usize = snapshot_texts(dir.path(), &gid)
        .iter().filter(|t| t.len() == 16 * 1024).map(|t| t.len()).sum();
    assert!(staged_bytes <= 64 * 1024,
        "the per-admission fsync must stay bounded, not grow with the install: {staged_bytes}");
}

/// Append one line to `group`'s archive exactly as given — the only way to put
/// a record this build would NOT have written into the file, which is the
/// whole point of the two tests below.
fn append_archive_line(dir: &Path, group: &GroupId, line: &str) {
    let path = dir.join(group.as_str()).join("queue-orphans-archive.jsonl");
    let mut body = fs::read_to_string(&path).unwrap_or_default();
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    body.push_str(line);
    body.push('\n');
    fs::write(&path, body).unwrap();
}

/// One record from a LATER build, derived from a real one so only the version
/// and the unknown field are unusual: a `v` this build refuses to interpret, a
/// `why` it has never heard of, a field that did not exist, and a high id.
fn newer_build_record(template: &Value, id: u64) -> String {
    let mut newer = template.clone();
    newer["v"] = json!(2);
    newer["why"] = json!("a-reason-invented-later");
    newer["expiry_ms"] = json!(1234);
    newer["entry"]["id"] = json!(id);
    newer["entry"]["payload"] = json!({ "kind": "text", "text": "written by a newer build" });
    serde_json::to_string(&newer).unwrap()
}

#[test]
fn the_id_seed_accounts_for_an_archived_id_on_a_line_it_cannot_interpret() {
    // Review B1's second consequence, same root cause. Reading archived ids
    // through `parse_archive` skips a newer build's record, so its id is
    // invisible to the `queue_seq` seed and a fresh delivery can be minted
    // carrying it — the exact collision the seed exists to prevent, arriving
    // through the compatibility mechanism meant to prevent it.
    let dir = tempfile::tempdir().unwrap();
    let (gid, _old, _session) = queued_then_crashed(dir.path(), &["rolled off"]);
    age_snapshot(dir.path(), &gid, 2 * 24 * 60 * 60 * 1000);
    {
        restart_and_admit(dir.path(), &gid, 952);
    }
    let rows = archive_rows(dir.path(), &gid);
    assert_eq!(rows.len(), 1, "precondition: something rolled off to append beside");
    append_archive_line(dir.path(), &gid, &newer_build_record(&rows[0], 9000));

    // A fresh process: the seed runs once, off the snapshot and the archive.
    let reg = relaunch_registry(dir.path());
    reg.set_port(45999);
    reg.create_group("C:/tmp/repo", rails()).unwrap();
    let fresh = reg.spawn_agent(&gid, Role::Worker, "unrelated", "t", false, None).unwrap();
    let minted = reg
        .enqueue_text(&gid, &fresh.id, "orch-1", "brand new", 953, queue::EnqueueReason::Arrival)
        .unwrap();
    assert!(minted.id > 9000,
        "the seed must read archived ids RAW — minting {} re-uses an id a newer build's record \
         still carries, and every consequence of that collision is silent", minted.id);
}

// ---------------------------------------------------------------------------
// #1683 slice 1 — `read_playbook(section)`, the on-demand playbook mechanism.
//
// The orchestrator's contract splits into a resident core (the system prompt)
// and an on-demand playbook (`<group dir>/orchestrator-playbook.md`), served
// one `## ` section at a time by this orchestrator-only tool. The failure the
// mechanism exists for is NOT an unreadable section — it is an orchestrator
// that never knows to ask — so the resident core keeps the rules and every
// moved section leaves a resident stub naming its trigger. These tests pin
// the tool half of that shape; the stub half is pinned over in
// tests/workflow/goldens.rs (`every_playbook_section_has_a_resident_stub_naming_it`).
// ---------------------------------------------------------------------------

/// The resident core's byte budget (#1683) — ONE definition, quoted by both the
/// assertion and the message it prints.
///
/// The literal used to appear three times: in the comparison, in the failure
/// message's prose, and in the surrounding comment. A change to one of them
/// leaves the message asserting a budget that is not the one enforced, and a
/// message is exactly the surface nobody re-derives (review round 2, N1).
///
/// 35,000 since #1683 slice 2b (#3367 item 4), down from the 45,000 slice 2a
/// set: slice 2a moved whole sections, 2b moved the long form of the tool
/// list and the task-board procedure into the playbook's `tool-reference` and
/// `task-board` sections, leaving every rule resident in a shortened bullet.
const RESIDENT_CORE_BUDGET: usize = 35_000;

// ---------------------------------------------------------------------------
// #579 — deliveries REFUSED at the front door.
//
// `enqueue_text`'s `RejectFull` arm returns before `queue_seq.fetch_add`, so a
// refused delivery never gets an id — and both orphan derivations open and
// close on an id (`queue::orphaned_queue_entries`, `merge_orphans`). It is
// therefore structurally invisible to them, which is why #563 split this out
// rather than folding it into #572's visibility fix. `queue_orphans` reports
// them as a second, audit-derived list.
// ---------------------------------------------------------------------------

/// A refusal line as `enqueue_text`'s `RejectFull` arm writes it. Hand-built
/// only for the shapes a real refusal cannot produce in a headless test (a
/// pre-#563 line, a marker refusal, a recovery re-admission's own reason); the
/// end-to-end tests below drive the real one.
pub(crate) fn refusal_line(ts_ms: u64, from: &str, to: &str, text: &str, enqueue_reason: &str) -> AuditEntry {
    AuditEntry {
        ts_ms,
        actor: "loomux".into(),
        action: "delivery-dropped".into(),
        detail: json!({
            "to": to, "reason": "queue-full-at-call", "depth": queue::QUEUE_MAX_PER_PANE,
            "from": from, "enqueue_reason": enqueue_reason,
            "bytes": text.len(), "preview": queue::dropped_payload_preview(text),
        }),
    }
}

/// The `prompt` line `deliver_prompt` writes — with the FULL text — immediately
/// before it admits, which is what makes a refused payload recoverable at all.
pub(crate) fn prompt_line(ts_ms: u64, from: &str, to: &str, text: &str) -> AuditEntry {
    AuditEntry {
        ts_ms,
        actor: from.into(),
        action: "prompt".into(),
        detail: json!({ "to": to, "text": text }),
    }
}

/// One audit entry as a `audit.jsonl` line — the four keys
/// `parse_audit_lines` reads. Lets a test lay down a timeline LONGER than
/// `AUDIT_VIEW_LIMIT` in one write instead of 5000 `reg.audit()` appends.
pub(crate) fn audit_jsonl_line(e: &AuditEntry) -> String {
    json!({ "ts_ms": e.ts_ms, "actor": e.actor, "action": e.action, "detail": e.detail }).to_string()
}

// ---------------------------------------------------------------------------
// #633 — the refusals that wrote no audit line at all.
//
// #579/#630 could only ever surface ONE refusal reason, because one refusal
// reason was all that wrote a record. `deliver_prompt_as` refuses two ways
// BEFORE admission — the target is dead, the target has no terminal bound yet —
// and both returned `Err` in silence; #615 created the second by turning a
// silent `Ok` into a silent `Err`, which fixed the sender's contract and left
// the log exactly as empty. A refusal with no line cannot be enumerated by the
// refusal derivation, by the id-keyed orphan derivations, or by a human
// grepping `audit.jsonl`: it is the #579 class exactly.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// #658 — the drain-time refusal roster.
//
// A refusal to a LIVE pane had no push path to that pane at all. The sender was
// told synchronously, the loss was audited (#563/#633), and #578's rider told
// an orchestrator its own queue was FULL — but nothing ever named WHO was
// refused to the pane that refused them, so a mid-session refusal surfaced only
// if an orchestrator happened to call `queue_orphans`, which its own contract
// frames as a start-of-session recovery step. These tests pin the missing half:
// the moment the pane's depth comes back below the cap, it is told.
// ---------------------------------------------------------------------------

#[test]
fn deliver_prompt_front_door_enqueues_behind_a_non_empty_queue_without_an_app_handle() {
    // #445/#470: landing BEHIND an existing entry never needs an app handle
    // of its own — a queue can only be non-empty because an EARLIER
    // delivery already had one (to spawn its drainer), so this admission
    // only best-effort nudges `ensure_drainer` and returns.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 109u32;
    reg.set_pty_for_test(&w.id, pty);

    reg.enqueue_text(&g.id, &w.id, "orrerix", "already queued", pty, queue::EnqueueReason::Question).unwrap();
    assert_eq!(reg.queue_depth(pty), 1);

    reg.deliver_prompt(&w.id, "a fresh prompt", "orch", Delivery::MidSession)
        .expect("the front door must succeed with no app handle at all");

    assert_eq!(reg.queue_depth(pty), 2, "the fresh prompt must land BEHIND the existing entry");
    let snap = reg.queue_snapshot(pty);
    assert_eq!(snap[0].payload.text(), Some("already queued"), "existing entry must not be overtaken");
    assert_eq!(snap[1].payload.text(), Some("a fresh prompt"));
    // #470: the front door always admits with `Arrival` (it IS the arrival,
    // whether or not it lands alone) — `depth` at admission time (not
    // `reason`) is what distinguishes "landed behind something" from
    // "landed alone," and this entry's own snapshot position (behind
    // "already queued") already proves that directly.
    assert_eq!(snap[1].reason, queue::EnqueueReason::Arrival);
}

#[test]
fn deliver_prompt_front_door_is_a_noop_when_the_queue_is_empty() {
    // #470: with an EMPTY queue, this delivery is admitted (briefly — it's
    // now the ONLY entry) and then, because it needs an app handle to ever
    // be processed and test mode has none, the admission is withdrawn and
    // the call fails exactly as the pre-#470 direct path always did.
    // Net-observable behavior is unchanged: no app handle, empty queue in
    // -> error out, empty queue still.
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 110u32;
    reg.set_pty_for_test(&w.id, pty);

    let err = reg.deliver_prompt(&w.id, "hello", "orch", Delivery::MidSession).unwrap_err();
    assert!(err.contains("no app handle"), "must reach the normal direct-delivery path, got: {err}");
    assert_eq!(reg.queue_depth(pty), 0, "nothing should have been queued");
}

#[test]
fn deliver_prompt_front_door_propagates_the_synchronous_full_error() {
    let (reg, _d) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let w = reg.spawn_agent(&g.id, Role::Worker, "w", "t", false, None).unwrap();
    let pty = 111u32;
    reg.set_pty_for_test(&w.id, pty);

    for i in 0..queue::QUEUE_MAX_PER_PANE {
        reg.enqueue_text(&g.id, &w.id, "orrerix", &format!("d-{i}"), pty, queue::EnqueueReason::BehindQueue).unwrap();
    }
    let err = reg.deliver_prompt(&w.id, "one too many", "orch", Delivery::MidSession).unwrap_err();
    assert!(err.contains("NOT queued"), "the ORIGINAL caller must see the truthful rejection, got: {err}");
}

#[test]
fn strip_ansi_removes_csi_osc_and_controls() {
    let raw = b"\x1b[31mred\x1b[0m and \x1b]0;title\x07plain\r\nnext";
    assert_eq!(strip_ansi(raw), "red and plain\nnext");
}

