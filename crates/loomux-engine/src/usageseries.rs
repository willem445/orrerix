//! The persisted usage **time series** — the file the token time-plot reads
//! (#2011 slice B).
//!
//! # Why a file at all
//!
//! `usage.json` is cumulative-to-now per CLI session and carries no history:
//! it answers "what has this group spent" and cannot answer "when". The audit
//! log carries no usage rows either (the only usage-touching action is
//! `usage-corrupt`), and it rotates at 8 MB, so it is the wrong file to keep
//! history in. Deriving a series from the CLIs' own transcripts at read time is
//! a full transcript scan on every poll (a long-lived transcript reaches
//! hundreds of MB), and opencode keeps no timestamped
//! per-message record loomux reads at all. So the app **samples** what it has
//! already computed: `compute_group_usage` refreshes every live agent's
//! snapshot on its own tick, and one compare per key turns that into a row.
//!
//! # The shape, and why it is cumulative
//!
//! Every [`Sample`] carries the snapshot's counters **as of `ts_ms`**, not the
//! delta since the previous row. That is the property that makes a torn or
//! missing row harmless: a reader differences consecutive rows per key
//! ([`diff_series`]), so a row that never landed costs resolution and never
//! double-counts, where a delta-encoded series would lose that spend forever.
//! It is also what lets the file be append-only with **one writer at a time**
//! and no rotation — see `append_series_line` in `src-tauri`, which is
//! `append_ledger_line`'s single-`write_all` shape for that reason. That is
//! mutual exclusion, **not** thread identity: the sampler runs on whichever
//! caller won the group's usage memo cell, and `src-tauri`'s
//! `OrchRegistry::series_sample` names the three and says what serializes them.
//!
//! # What this module is NOT
//!
//! It is not a rebuild path. The series is never reconstructed from
//! `audit.jsonl` or from a transcript: history starts when the build that
//! writes it was first run against a group, and the panel says so rather than
//! drawing a line that pretends otherwise. [`diff_series`] enforces the honest
//! half of that — the FIRST row for a key is a baseline and yields no delta,
//! because its counters are lifetime-to-that-instant and charging them to one
//! five-minute bucket would draw a spike that never happened.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Minimum spacing between two rows for one key, in ms (5 minutes).
///
/// A **spacing**, deliberately not a wall-clock grid: bucketing by
/// `ts_ms / BUCKET` would write two rows ten seconds apart whenever a tick
/// straddles a boundary, which is the one case a budget on this file cares
/// about. The projection re-buckets on read, so the writer's only job is to
/// bound how often it writes.
pub const SERIES_BUCKET_MS: u64 = 5 * 60 * 1000;

/// The tuning fingerprint: component name -> hash (or, for `version`, the
/// literal version string). A map rather than a struct because this crate does
/// not know which surfaces `src-tauri`'s `tuningfp` chooses to hash, and a row
/// written by a later build that hashes one more surface must still parse.
pub type Fp = BTreeMap<String, String>;

/// One row of `<group>/usage-series.jsonl`.
///
/// Internally tagged on `kind`, so the JSON is flat — `{"ts_ms":…,
/// "kind":"sample", "key":…}` — and a reader can branch on `kind` without
/// knowing the rest of the schema.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SeriesRow {
    Sample(Sample),
    Mark(Mark),
}

impl SeriesRow {
    pub fn ts_ms(&self) -> u64 {
        match self {
            SeriesRow::Sample(s) => s.ts_ms,
            SeriesRow::Mark(m) => m.ts_ms,
        }
    }
}

/// A usage sample for one key, with **cumulative** counters as of `ts_ms`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub ts_ms: u64,
    /// The `UsageSnapshot` key: the CLI session id, else `agent:<id>`.
    pub key: String,
    /// The agent occupying that key **at write time**. `usage.json` keeps the
    /// last occupant only; the series keeps every one, in order.
    pub agent: String,
    /// The agent's block label. Empty on a row written before the field
    /// existed — never guessed. Old rows may carry the name of a removed
    /// workflow block.
    #[serde(default)]
    pub block: String,
    /// The CLI that agent runs (`claude`, `opencode`, `pi`, …). Empty on a
    /// pre-field row, and never derived from `source`: the two answer
    /// different questions, and `source` has `statusline`/`none` values off
    /// which no CLI can be read at all.
    #[serde(default)]
    pub cli: String,
    pub role: String,
    #[serde(rename = "in")]
    pub input: u64,
    #[serde(rename = "out")]
    pub output: u64,
    pub cache_w: u64,
    pub cache_r: u64,
    pub cost_usd: Option<f64>,
    pub estimated: bool,
    pub source: String,
    pub model: Option<String>,
    /// The live reasoning effort at sample time, when the context reader has it.
    #[serde(default)]
    pub effort: Option<String>,
}

impl Sample {
    /// The four counters summed — what "has anything been counted yet" asks.
    pub fn total(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_w)
            .saturating_add(self.cache_r)
    }

    fn counters_differ(&self, other: &Sample) -> bool {
        self.input != other.input
            || self.output != other.output
            || self.cache_w != other.cache_w
            || self.cache_r != other.cache_r
    }
}

/// A tuning **mark**: the moment the repo's agent-facing configuration changed.
///
/// The projection draws these as verticals so a before/after readout can be
/// taken across one. `changed` is derived from `fp` vs `prev` at write time and
/// stored, so a reader need not re-derive it from two maps whose key set may
/// have grown between the builds that wrote them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub ts_ms: u64,
    /// Component names whose hash differs from `prev`, sorted. Includes a
    /// component present on one side only.
    pub changed: Vec<String>,
    pub fp: Fp,
    /// The previous mark's fingerprint, or an empty map for the first mark of
    /// a group's life.
    #[serde(default)]
    pub prev: Fp,
    /// The fingerprint walk hit one of its caps (a file over the size limit, a
    /// directory past the depth limit), so `fp` describes **most** of the
    /// surface rather than all of it. A mark is still worth writing — a change
    /// it did see is still a real change — but a reader must not read an
    /// unchanged component as proof that nothing under it moved.
    #[serde(default)]
    pub fp_partial: bool,
}

/// Component names whose value differs between two fingerprints, sorted.
///
/// A component present on one side only counts as changed: that is the shape a
/// build which hashes a new surface produces, and calling it "unchanged" would
/// hide the very first mark after such an upgrade.
pub fn fp_changed(prev: &Fp, now: &Fp) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (k, v) in now {
        if prev.get(k) != Some(v) {
            out.push(k.clone());
        }
    }
    for k in prev.keys() {
        if !now.contains_key(k) {
            out.push(k.clone());
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Whether `now` is worth appending, given the last row written for that key.
///
/// Two conditions, and **both** must hold:
///
/// 1. **A counter moved.** An agent idle for an hour writes nothing; its line
///    in the plot is flat because the row before it says so, not because sixty
///    identical rows say it. With no previous row, "moved" means the snapshot
///    has actually counted something — a freshly spawned pane whose transcript
///    is still empty is not a data point, and writing it would put a
///    `source: "none"` zero row at the head of every key.
/// 2. **The bucket elapsed.** At most one row per key per
///    [`SERIES_BUCKET_MS`], measured from the last row WRITTEN — see that
///    constant for why this is a spacing rather than a grid.
///
/// A `ts_ms` that goes backwards (a wall-clock correction between two ticks)
/// counts as elapsed: the alternative is a key that stops sampling until the
/// clock catches up, which is a silent hole exactly when the timestamps are
/// already untrustworthy.
pub fn should_sample(prev: Option<&Sample>, now: &Sample, bucket_ms: u64) -> bool {
    let Some(prev) = prev else {
        return now.total() > 0;
    };
    if !prev.counters_differ(now) {
        return false;
    }
    now.ts_ms < prev.ts_ms || now.ts_ms.saturating_sub(prev.ts_ms) >= bucket_ms
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(ts_ms: u64, key: &str, input: u64) -> Sample {
        Sample {
            ts_ms,
            key: key.to_string(),
            agent: "w-1".to_string(),
            block: "worker".to_string(),
            cli: "claude".to_string(),
            role: "worker".to_string(),
            input,
            output: 0,
            cache_w: 0,
            cache_r: 0,
            cost_usd: None,
            estimated: false,
            source: "transcript".to_string(),
            model: None,
            effort: None,
        }
    }

    #[test]
    fn a_sample_is_taken_only_when_a_counter_moved_and_the_bucket_elapsed() {
        let prev = sample(1_000_000, "s1", 100);

        // Both conditions met — the discriminating positive, so the refusals
        // below are not merely "always false".
        let moved_and_late = sample(1_000_000 + SERIES_BUCKET_MS, "s1", 101);
        assert!(should_sample(Some(&prev), &moved_and_late, SERIES_BUCKET_MS));

        // The bucket elapsed but NOTHING moved — an idle agent writes no row.
        let mut idle = moved_and_late.clone();
        idle.input = prev.input;
        assert!(
            !should_sample(Some(&prev), &idle, SERIES_BUCKET_MS),
            "an idle agent must not write a row every bucket"
        );

        // A counter moved but the bucket has NOT elapsed — the app's usage tick
        // is ~1 s, so without this the file would grow once a second per key.
        let mut early = moved_and_late.clone();
        early.ts_ms = prev.ts_ms + 1_000;
        assert!(
            !should_sample(Some(&prev), &early, SERIES_BUCKET_MS),
            "a moved counter one second later must not write a row"
        );

        // No previous row: the first sample lands only once something has been
        // counted, so a freshly spawned pane does not seed every key with a
        // zero row.
        assert!(should_sample(None, &sample(1, "s1", 1), SERIES_BUCKET_MS));
        assert!(
            !should_sample(None, &sample(1, "s1", 0), SERIES_BUCKET_MS),
            "a zero-usage snapshot is not a data point"
        );

        // A wall-clock correction must not wedge a key: backwards counts as
        // elapsed.
        let mut backwards = sample(prev.ts_ms - 60_000, "s1", 200);
        backwards.output = 5;
        assert!(should_sample(Some(&prev), &backwards, SERIES_BUCKET_MS));
    }

    #[test]
    fn every_counter_can_move_a_sample_on_its_own() {
        // The "did anything move" comparison reads FOUR counters, and a
        // one-counter fixture would leave three of them unpinned — the axis a
        // `self.input != other.input` typo would silently narrow it to.
        let prev = sample(0, "s1", 100);
        for (i, mutate) in [
            (|s: &mut Sample| s.input += 1) as fn(&mut Sample),
            |s: &mut Sample| s.output += 1,
            |s: &mut Sample| s.cache_w += 1,
            |s: &mut Sample| s.cache_r += 1,
        ]
        .into_iter()
        .enumerate()
        {
            let mut now = sample(SERIES_BUCKET_MS, "s1", 100);
            mutate(&mut now);
            assert!(
                should_sample(Some(&prev), &now, SERIES_BUCKET_MS),
                "counter {i} alone must be enough to move a sample"
            );
        }
        // The negative control for the same loop: nothing moved at all.
        let still = sample(SERIES_BUCKET_MS, "s1", 100);
        assert!(!should_sample(Some(&prev), &still, SERIES_BUCKET_MS));
    }

    #[test]
    fn a_mark_is_emitted_only_on_fingerprint_change() {
        let mut a: Fp = BTreeMap::new();
        a.insert("workflow".into(), "aaa".into());
        a.insert("claude_md".into(), "bbb".into());
        a.insert("version".into(), "1.3.0".into());

        assert!(fp_changed(&a, &a).is_empty(), "an identical fingerprint is not a mark");

        let mut b = a.clone();
        b.insert("workflow".into(), "zzz".into());
        assert_eq!(fp_changed(&a, &b), vec!["workflow".to_string()], "only that component");

        // A build that hashes one MORE surface must not report the new
        // component as unchanged — the first mark after such an upgrade is
        // exactly the one a reader needs to see.
        let mut c = a.clone();
        c.insert("lessons".into(), "ccc".into());
        assert_eq!(fp_changed(&a, &c), vec!["lessons".to_string()]);
        // And the reverse direction (a component that went away) counts too.
        assert_eq!(fp_changed(&c, &a), vec!["lessons".to_string()]);

        // The very first mark of a group's life diffs against an empty map and
        // reports every component, which is what makes it a mark at all.
        let empty: Fp = BTreeMap::new();
        assert_eq!(fp_changed(&empty, &a).len(), 3);
    }

}
