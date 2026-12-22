//! The snapshot publisher's contract (#1608, plan #1600 §3 Phase 1).
//!
//! Must be an integration test, not a unit test (CLAUDE.md constraint 4 — the
//! Windows test exe needs build.rs's comctl32-v6 manifest). Everything here
//! drives the SHIPPED `ViewPublisher` against a real `OrchRegistry` with no
//! Tauri `AppHandle` (unavailable headless) and no real agent CLI (constraint
//! 3).
//!
//! The liveness half of Phase 1 — that a published read still returns while
//! every tracked registry lock is held — lives in `tests/liveness.rs` (L1),
//! because it needs Phase 0's `hold_lock_for_test` seam. This file pins what
//! the publisher *produces*: wire identity with the ten commands it replaces,
//! the two tiers, the write-side nudge, and the staleness rule.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use loomux_lib::orchestration::views::{strip_view_payload, ViewPublisher};
use loomux_lib::orchestration::views::VIEW_USAGE_MAX_AGE;
use loomux_lib::orchestration::{
    GroupId, OrchRegistry, Role, UsageSnapshot,
};

/// Wall-clock-derived keys, which two calls a millisecond apart legitimately
/// disagree on. Each row is a **path suffix**, blanked in BOTH sides before the
/// byte comparison below, so the comparison still sees every key, every array
/// length and every other value.
///
/// The rows are argued, not convenient:
/// - `uptime_ms` — `group_summary` computes it as `now - started_ms` per agent.
/// - `now_ms` — `lock_state` stamps the instant it answered, so the frontend
///   can age holds and queue entries against one clock.
///
/// `blank_clock_keys` counts what it blanked and
/// [`a_published_view_carries_every_payload_the_ten_commands_return`] asserts
/// every row was actually hit, so a row that stops occurring (a rename, a
/// dropped field) fails loudly instead of quietly widening the exemption.
const CLOCK_KEYS: &[&str] = &["uptime_ms", "now_ms"];

/// Replace every value under a [`CLOCK_KEYS`] key with `null`, in place,
/// recording how many times each key was hit.
fn blank_clock_keys(v: &mut Value, hits: &mut BTreeMap<&'static str, usize>) {
    match v {
        Value::Object(map) => {
            for (k, val) in map.iter_mut() {
                if let Some(key) = CLOCK_KEYS.iter().find(|c| **c == k.as_str()) {
                    *hits.entry(key).or_insert(0) += 1;
                    *val = Value::Null;
                } else {
                    blank_clock_keys(val, hits);
                }
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                blank_clock_keys(item, hits);
            }
        }
        _ => {}
    }
}

/// Byte-compare two payloads after blanking the clock keys, reporting the first
/// differing path rather than two blobs.
fn assert_same_payload(section: &str, published: &Value, direct: &Value, hits: &mut BTreeMap<&'static str, usize>) {
    let mut a = published.clone();
    let mut b = direct.clone();
    blank_clock_keys(&mut a, hits);
    blank_clock_keys(&mut b, &mut BTreeMap::new());
    if a != b {
        panic!(
            "section `{section}` is NOT what the command it replaces returns.\n  \
             published: {}\n  direct:    {}\n\
             The publisher must call the SAME registry function the command calls, so the wire \
             shape cannot drift; if this differs only on a clock-derived key, that key belongs in \
             CLOCK_KEYS with its own argued row.",
            serde_json::to_string(&a).unwrap_or_default(),
            serde_json::to_string(&b).unwrap_or_default(),
        );
    }
}

fn section<'a>(payload: &'a Value, key: &str) -> &'a Value {
    payload.get(key).unwrap_or_else(|| panic!("payload has no `{key}` section: {payload}"))
}

// ---------- wire identity ----------

// ---------- the two tiers ----------

// ---------- restored (disk-only) groups: the strip lease ----------

/// A group that exists on DISK but not in the registry — a restored
/// orchestration the human has not resumed. `list_recorded` finds these by
/// reading the root directory; nothing puts them in `groups`.
///
/// Built the way the app leaves one behind: a group dir with a `usage.json`
/// carrying accrued cost. That file is the whole point — it is what the tab
/// strip's badge shows for a group with no live agents (#194 P4 LOW-8).
fn restored_group_on_disk(reg: &OrchRegistry, dir: &std::path::Path, id: &str, cost: f64) -> GroupId {
    let g = GroupId::parse(id).expect("well-formed id");
    std::fs::create_dir_all(dir.join(id)).expect("group dir");
    // Through the SHIPPED writer, not by hand. `usage.json` is a flat array of
    // `UsageSnapshot`; a hand-written blob of the wrong shape does not fail —
    // `load_usage_store` moves an unparseable file aside and starts empty — so the
    // fixture would silently describe a group with no cost, which is the very
    // state this test exists to rule out.
    reg.upsert_usage_snapshot(
        &g,
        UsageSnapshot {
            key: "sess-1".to_string(),
            agent_id: "w-1".to_string(),
            name: "w".to_string(),
            role: "worker".to_string(),
            source: "transcript".to_string(),
            block: "worker".to_string(),
            cli: "claude".to_string(),
            input_tokens: 1_000,
            output_tokens: 234,
            cache_creation_tokens: 0,
            cache_read_tokens: 0,
            cost_usd: Some(cost),
            estimated: true,
            model: Some("claude-opus-4-8".to_string()),
            current_model: Some("claude-opus-4-8".to_string()),
            updated_ms: 0,
            activity: Default::default(),
            first_context_tokens: None,
            detected_cache_ttl_minutes: None,
        },
    );
    g
}

// ---------- the write-side nudge ----------

// ---------- staleness (INV-6, #1604 review N3) ----------

// ---------- degrades ----------

// Local mirrors of the publisher's constants. Deliberately re-declared rather
// than imported, so a change to either value fails a test that has to be read
// and re-argued instead of silently re-deriving its own expectations from the
// value it is checking (the repo's "a pin must not build its expectation from
// the code under test" rule).
const VIEW_LEASE_MS_FOR_TEST: u64 = 10_000;
const STRIP_LEASE_MS_FOR_TEST: u64 = 10_000;
const VIEW_STALE_AFTER_MS_FOR_TEST: u64 = 5_000;

#[test]
fn the_published_constants_are_the_ones_these_tests_were_written_against() {
    assert_eq!(
        loomux_lib::orchestration::views::STRIP_LEASE_MS,
        STRIP_LEASE_MS_FOR_TEST,
        "the strip lease moved; the lapse test's arithmetic was written against the old value"
    );
    assert_eq!(
        loomux_lib::orchestration::views::VIEW_LEASE_MS,
        VIEW_LEASE_MS_FOR_TEST,
        "the view lease moved; the lapse test's arithmetic was written against the old value"
    );
    assert_eq!(
        loomux_lib::orchestration::views::VIEW_STALE_AFTER_MS,
        VIEW_STALE_AFTER_MS_FOR_TEST,
        "the staleness threshold moved; the edge test above was written against the old value"
    );
    assert_eq!(
        loomux_lib::orchestration::views::VIEW_PUBLISH_INTERVAL,
        Duration::from_millis(1000),
        "the publish cadence must stay equal to USAGE_POLL_MAX_AGE, so a served payload is never \
         staler than the usage memo the same poll reads today"
    );
}
