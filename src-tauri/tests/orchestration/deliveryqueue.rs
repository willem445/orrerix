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
fn strip_ansi_removes_csi_osc_and_controls() {
    let raw = b"\x1b[31mred\x1b[0m and \x1b]0;title\x07plain\r\nnext";
    assert_eq!(strip_ansi(raw), "red and plain\nnext");
}

