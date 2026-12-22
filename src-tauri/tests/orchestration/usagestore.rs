//! The group usage store (#3677): what a usage tick writes, what it leaves
//! alone, and what survives a restart, a kill and an older build's file.
//!
//! One module of the `orchestration` integration-test target (`main.rs`).
//! Layout rules: docs/design/module-layout.md. Design:
//! docs/design/usage-store.md.
//!
//! **How "wrote" and "did not write" are observed.** Off the filesystem, never
//! off a counter in the code under test: a file's length, a digest of its bytes
//! and its modification time, before and after. Every store write is a temp file renamed into
//! place, so a write that happened is a file whose modification time moved
//! even where its bytes came out the same.

use super::*;

/// A row list exactly as a store written by v1.3.0 holds it: no
/// `current_model`, no `activity`. See `fixtures/usagestore/README.md`.
const USAGE_V1_3_0: &str = include_str!("../fixtures/usagestore/usage-v1.3.0.json");
/// The same rows as v1.3.1-beta7 wrote them, cut from a real store.
const USAGE_V1_3_1_BETA7: &str = include_str!("../fixtures/usagestore/usage-v1.3.1-beta7.json");
/// Summed off the fixture by a separate script, not by the code under test:
/// the four token counters of its seven rows.
const FIXTURE_TOKENS: u64 = 10_528_902;
const FIXTURE_COST: f64 = 2.5809207900000004;
const FIXTURE_ROWS: usize = 7;

/// What is on disk at a path. A digest rather than the bytes themselves so a
/// failed comparison prints three numbers, not a few hundred kilobytes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct OnDisk {
    len: usize,
    digest: u64,
    modified: SystemTime,
}

/// The file at `path`, or `None` when nothing is there.
fn file_state(path: &Path) -> Option<OnDisk> {
    use std::hash::{Hash, Hasher};
    let bytes = fs::read(path).ok()?;
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    Some(OnDisk { len: bytes.len(), digest: h.finish(), modified })
}

/// Both of the store's files at once.
fn store_state(dir: &Path) -> (Option<OnDisk>, Option<OnDisk>) {
    (file_state(&dir.join("usage.json")), file_state(&dir.join("usage-live.json")))
}

fn rows_in(path: &Path) -> Vec<UsageSnapshot> {
    serde_json::from_slice(&fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())))
        .unwrap_or_else(|e| panic!("{} is not a row list: {e}", path.display()))
}

fn row_tokens(r: &UsageSnapshot) -> u64 {
    r.input_tokens + r.output_tokens + r.cache_creation_tokens + r.cache_read_tokens
}

/// One more assistant turn on a claude transcript, APPENDED the way the CLI
/// writes one. Each turn needs its own `id`: the reader counts a message once.
fn spend(proj: &Path, sid: &str, id: &str, input: u64, output: u64) {
    use std::io::Write;
    let encoded = proj.join("C--tmp-repo");
    fs::create_dir_all(&encoded).unwrap();
    let line = json!({"type":"assistant","message":{"id":id,"model":"claude-opus-4-8",
        "usage":{"input_tokens":input,"output_tokens":output,
                 "cache_creation_input_tokens":0,"cache_read_input_tokens":0}}});
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(encoded.join(format!("{sid}.jsonl")))
        .unwrap();
    writeln!(f, "{line}").unwrap();
}

