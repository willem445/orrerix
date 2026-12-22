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

// ---------------------------------------------------------------------------
// #3407 review round 1: the drive arms of "in flight" (N1), the re-baseline
// across a source flip (N2), and the honest Compact-now reply (N3).
// ---------------------------------------------------------------------------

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

