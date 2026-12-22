//! The next-prompt cost estimate's backend half (#3831): what the usage row
//! carries for `src/promptcost.ts` to compute from, and that the two fields it
//! adds to the persisted row are additive in both directions.
//!
//! One module of the `orchestration` integration-test target (`main.rs`).
//! Layout rules: docs/design/module-layout.md. The TTL ladder and the idle
//! backstop's half of #3831 are in `cacheage.rs`, beside the rest of the TTL.

use super::*;
use std::collections::{BTreeMap, BTreeSet};

const MIN: u64 = 60_000;

fn cost_row<'a>(usage: &'a Value, agent: &str) -> &'a Value {
    usage["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == agent)
        .unwrap_or_else(|| panic!("no usage row for {agent}: {usage}"))
}

/// Append one Claude assistant line for `sid`, with the cache write split into
/// the two buckets the API reports. Appends, because the usage tick reads
/// through a byte cursor and an append is the shape a live transcript takes.
#[allow(clippy::too_many_arguments)]
fn append_turn(proj: &Path, sid: &str, id: &str, model: &str, input: u64, w5: u64, w60: u64, read: u64) {
    use std::io::Write;
    let encoded = proj.join("C--tmp-repo");
    fs::create_dir_all(&encoded).unwrap();
    let line = json!({"type":"assistant","message":{"id":id,"model":model,
        "usage":{"input_tokens":input,"output_tokens":50,
                 "cache_creation_input_tokens":w5 + w60,"cache_read_input_tokens":read,
                 "cache_creation":{"ephemeral_5m_input_tokens":w5,"ephemeral_1h_input_tokens":w60}}}});
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(encoded.join(format!("{sid}.jsonl")))
        .unwrap();
    writeln!(f, "{line}").unwrap();
}

/// The six keys of `prompt_cost` that come off the price table.
const PRICE_KEYS: [&str; 6] =
    ["price_model", "price_per_mtok", "price_long_prompt", "price_basis", "price_dated", "chars_per_token"];

/// A `usage.json` as the build before #3831 wrote it: seven rows cut out of a
/// real store, one per `source`. The file is named for v1.3.1-beta7, and its
/// field set is the one `UsageSnapshot` still had at v1.3.1-beta8 — the
/// release this change is cut from — so it is that build's shape too. See
/// `fixtures/usagestore/README.md`.
const USAGE_BEFORE_3831: &str = include_str!("../fixtures/usagestore/usage-v1.3.1-beta7.json");

/// The row as a build BEFORE #3831 declares it — the same seventeen fields,
/// and like `UsageSnapshot` no `deny_unknown_fields`. Reading today's file
/// through this is what "an older build still reads what this one writes"
/// means.
#[derive(serde::Deserialize)]
#[allow(dead_code)]
struct RowBefore3831 {
    key: String,
    agent_id: String,
    name: String,
    role: String,
    source: String,
    #[serde(default)]
    block: String,
    #[serde(default)]
    cli: String,
    input_tokens: u64,
    output_tokens: u64,
    cache_creation_tokens: u64,
    cache_read_tokens: u64,
    cost_usd: Option<f64>,
    estimated: bool,
    model: Option<String>,
    #[serde(default)]
    current_model: Option<String>,
    updated_ms: u64,
    #[serde(default)]
    activity: Value,
}

/// The key set of every row in a `usage.json`, by the row's `key`.
fn row_keys(text: &str) -> BTreeMap<String, BTreeSet<String>> {
    let rows: Vec<Value> = serde_json::from_str(text).expect("a row list");
    rows.iter()
        .map(|r| {
            let obj = r.as_object().expect("a row object");
            (obj["key"].as_str().unwrap().to_string(), obj.keys().cloned().collect())
        })
        .collect()
}

