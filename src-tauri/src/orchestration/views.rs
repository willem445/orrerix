//! The snapshot publisher for the tab strip's polled read (#1608).
//!
//! # Why a snapshot
//!
//! The tab strip polls `orch_strip_view` every few seconds. Computing that
//! payload takes registry mutexes, and `lock_safe` is an infallible acquire, so
//! one long hold anywhere would park every poller and, one blocking-pool thread
//! at a time, starve the pool until no pane accepted input.
//!
//! **The polled read never needed the live registry; it needed a view of it.**
//! One owned thread computes the payload on a cadence, under the registry locks,
//! and publishes an immutable snapshot into a
//! [`Published`](loomux_engine::published::Published) cell. Every polled read
//! is then a pointer clone: no registry lock, so no possible wait, so a wedged
//! registry yields a **stale panel** — visible, bounded, recoverable — instead
//! of an unbounded queue of parked threads. Exactly one thread parks: this
//! module's.
//!
//! # What is published
//!
//! One tier, the **strip tier** (`summary`, `usage`), computed every tick for
//! every group the registry knows, PLUS every id a tab strip has named as bound
//! within [`STRIP_LEASE_MS`]. The second half is not an optimisation: a tab can
//! be bound to a RESTORED group, which lives on disk and never enters `groups`,
//! so a tier built from the registry alone would drop that tab's badge.
//!
//! # Freshness is per group, never per snapshot
//!
//! [`GroupView::computed_at`] stamps each group individually, and every
//! `age_ms`/`stale` decision reads *that*, not the snapshot's own publication
//! stamp. The snapshot stamp would be a lie in two ways that both really
//! happen: a group that kept a section's previous value keeps that value's age,
//! and a group added between passes is younger than the map it arrives in.
//! [`strip_view_payload`] reports the **oldest** group's age for
//! the same reason — "nothing in this payload is older than this" is a claim
//! that survives a partial pass; an average or a snapshot stamp is not.
//!
//! # Staleness
//!
//! `meta.stale = age_ms > `[`VIEW_STALE_AFTER_MS`]. It is **entered on the
//! clock and released only on evidence**: nothing clears the badge but the next
//! successful `store`, which re-stamps `computed_at`. A timer-released badge
//! would come down while the registry was still wedged.
//!
//! `meta.partial` is true when a section hit a `Busy` timeout and kept its
//! previous value.
//!
//! See `docs/design/polled-views.md` for the wire contract this file implements.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use loomux_engine::budget;
use loomux_engine::published::{Published, Stamped};

use crate::obs::LockExt;

use super::{GroupId, OrchRegistry, USAGE_POLL_MAX_AGE};

/// How often the publisher recomputes. Equal to `USAGE_POLL_MAX_AGE`, so a
/// served payload is never staler than the usage memo it is built from.
pub const VIEW_PUBLISH_INTERVAL: Duration = Duration::from_millis(1000);

/// How long a STRIP lease stays fresh after `orch_strip_view` stamps it: two
/// and a half ticks of the 4 s strip poll, because a tab that stops being
/// bound should stop being computed promptly.
pub const STRIP_LEASE_MS: u64 = 10_000;

/// Past this age a payload is `stale` and the frontend badges it. The same
/// number as Phase 0's long-hold breadcrumb threshold, deliberately: one
/// definition of "stuck" in the app, not two.
pub const VIEW_STALE_AFTER_MS: u64 = 5_000;

/// The usage-memo window the publisher computes `usage` with — the same `USAGE_POLL_MAX_AGE` the two commands pass today, re-exposed so a
/// wire-identity test can make the IDENTICAL call rather than re-guessing the
/// number (a pin that re-derives its own expectation pins nothing).
pub const VIEW_USAGE_MAX_AGE: Duration = USAGE_POLL_MAX_AGE;

/// One group's published payloads, with the stamp every freshness claim about
/// them is made from.
#[derive(Debug, Clone)]
pub struct GroupView {
    /// `orch_group_summary`'s payload.
    pub summary: Value,
    /// `orch_group_usage`'s payload.
    pub usage: Value,
    /// The instant the pass that produced this group STARTED. Every
    /// `age_ms`/`stale` decision reads this, never the snapshot's own
    /// publication stamp — see the module doc.
    ///
    /// Pass-start rather than compute-end for two reasons: it is the clock the
    /// pass was given, so a test can inject one and reason about staleness
    /// without sleeping; and it is the conservative end of the interval, so a
    /// payload is never reported fresher than it is.
    pub computed_at: Instant,
    /// Wall-clock stamp for the payload a human reads. Never what staleness is
    /// decided from — and, unlike `computed_at`, not injectable: it is always
    /// the real clock, so under an injected `at` the two deliberately disagree.
    /// That is safe precisely because nothing decides anything from this field.
    pub computed_unix_ms: u64,
    /// What this group's pass cost, in ms.
    pub compute_ms: u32,
    /// At least one section of THIS group kept its previous value because
    /// the acquisition it needed ran out of budget (#1609).
    ///
    /// Per group rather than per snapshot, because the badge is per panel: a
    /// busy section while computing group A says nothing about group B, and
    /// a snapshot-level flag would put "partly stale" on every panel open.
    pub partial: bool,
}

/// What one publish pass produced.
#[derive(Debug, Default)]
pub struct ViewSnapshot {
    /// `Arc` per group so a pass that keeps a group's previous entry clones a
    /// POINTER rather than the `serde_json::Value` trees.
    pub groups: HashMap<GroupId, Arc<GroupView>>,
    /// Whether ANY group in this snapshot is partial — a section that hit a
    /// `Busy` timeout and kept its previous value (#1609).
    ///
    /// Derived from the per-group flags rather than tracked separately, so
    /// the two can never disagree. This one is what [`strip_view_payload`] reports, because the
    /// strip is one payload over many groups and its age is already the
    /// oldest group's — "nothing in this payload is better than this" is the
    /// claim both fields make together.
    pub partial: bool,
}

/// Owns the publish thread's state: the published cell, the strip leases, and
/// the compute counter the lease test reads.
#[derive(Debug)]
pub struct ViewPublisher {
    published: Published<ViewSnapshot>,
    /// `group -> when the tab strip last named it as bound`.
    ///
    /// The strip's tier cannot be derived from the registry alone: a tab can
    /// be bound to a RESTORED orchestration, which lives on disk and is not in
    /// `groups` at all. Publishing only registry-known groups dropped those
    /// tabs' badges entirely (#1625 review round 2) — a regression against the
    /// per-tab reads this replaced, which answered for any bound id.
    ///
    /// Released in [`ViewPublisher::publish_pass_at`]: an entry whose lease
    /// has aged out is dropped, so a closed tab stops being computed within one
    /// lease window.
    strip_leases: Mutex<HashMap<GroupId, Instant>>,
    /// Serializes the read-modify-write half of a publish — never the
    /// compute, which stays outside it. The publish is a load -> modify ->
    /// store, which is a lost update with no lock if two publishers ever run.
    ///
    /// **No reader ever takes this.** `load()` goes to the `Published` cell
    /// directly, so nothing about the liveness property depends on it, and
    /// its own critical section is a map clone plus a pointer swap — no
    /// registry lock, no IO, nothing that can park.
    publish_lock: Mutex<()>,
    strip_tier_computes: AtomicU64,
}

impl Default for ViewPublisher {
    fn default() -> Self {
        Self::new()
    }
}

impl ViewPublisher {
    pub fn new() -> Self {
        Self {
            published: Published::new(ViewSnapshot::default()),
            strip_leases: Mutex::new(HashMap::new()),
            publish_lock: Mutex::new(()),
            strip_tier_computes: AtomicU64::new(0),
        }
    }

    /// The current snapshot — a read-lock, a pointer clone, and release. This
    /// is the whole of what a polled command does with the registry: nothing.
    ///
    /// The name is load-bearing: `perf_dispatch.rs`'s L6 guard asserts that
    /// every command reached from a poll site has `views.load(` in its body,
    /// which is how "a polled read reads the published cell" stops being a
    /// claim in a doc comment and becomes something a test refuses to let drift.
    pub fn load(&self) -> Arc<Stamped<ViewSnapshot>> {
        self.published.load()
    }

    /// Stamp a group's STRIP lease at `now` — the tab strip naming a group it
    /// is bound to. Called by `orch_strip_view` for every id its caller sends,
    /// so the publisher covers a bound tab whether or not the registry knows
    /// its group.
    pub fn note_strip_lease_at(&self, group: &GroupId, now: Instant) {
        self.strip_leases.lock_safe().insert(group.clone(), now);
    }

    /// Group ids whose strip lease is younger than [`STRIP_LEASE_MS`] at `now`.
    fn fresh_strip_leases_at(&self, now: Instant) -> Vec<GroupId> {
        self.strip_leases
            .lock_safe()
            .iter()
            .filter(|(_, at)| {
                now.saturating_duration_since(**at).as_millis() as u64 <= STRIP_LEASE_MS
            })
            .map(|(g, _)| g.clone())
            .collect()
    }

    /// How many times a strip tier has been computed. A counter rather than
    /// a timing observation, because "it was slower" is not evidence about
    /// which branch ran.
    pub fn strip_tier_computes(&self) -> u64 {
        self.strip_tier_computes.load(Ordering::Relaxed)
    }

    /// One publish pass at `now`: recompute every group the registry knows and
    /// swap the result in.
    ///
    /// **No registry lock is held across a compute.** The group id list is
    /// cloned out from under the `groups` mutex and the guard released before
    /// the first payload is built — the payload builders take their own locks,
    /// and holding `groups` across them would reintroduce exactly the
    /// cross-group hold this file exists to remove (INV-5).
    pub fn publish_pass_at(&self, reg: &OrchRegistry, now: Instant) {
        // Every group the registry knows, PLUS every group a tab strip has
        // named as bound. The second half is not redundant: a tab can be bound
        // to a restored orchestration, which lives on disk and never enters
        // `groups`. Covering only the first half is what dropped those tabs'
        // badges (#1625 review round 2).
        // The pass's ENTRY acquisition is BOUNDED (#1609). A wedged `groups`
        // used to park the publisher thread here for as long as the hold
        // lasted; now the pass is skipped and the previous snapshot stands and
        // ages, which is INV-6's shape — a skipped tick is bounded by the next
        // tick, and the stale badge is what says so. Skipping here is also what
        // keeps `section`'s aggregate cost off the table in the fully-wedged
        // case: there is no point paying `sections x POLL_LOCK_BUDGET` per group
        // to discover what this one acquisition already established.
        let mut ids: Vec<GroupId> = match reg.groups.lock_within(budget::TICK_LOCK_BUDGET) {
            Ok(guard) => guard.keys().cloned().collect(),
            Err(busy) => {
                // Its own breadcrumb (#1609 review N6). `lock_within` writes
                // `lock-busy`, which names the lock and its holder — but not
                // that a publish pass was skipped, and a reader working out
                // why a panel is stale needs the second fact as much as the
                // first. `tick_gate` writes `tick-skipped` for this reason;
                // this is the same event from the publisher.
                crate::obs::breadcrumb(
                    "tick-skipped",
                    &format!("tick=views_publish_pass {}", busy.detail()),
                );
                return;
            }
        };
        for leased in self.fresh_strip_leases_at(now) {
            if !ids.contains(&leased) {
                ids.push(leased);
            }
        }

        // Strip leases are released by AGE, not by registry membership — the
        // whole point is that a leased group need not be in `groups`.
        self.strip_leases.lock_safe().retain(|_, at| {
            now.saturating_duration_since(*at).as_millis() as u64 <= STRIP_LEASE_MS
        });

        // Read BEFORE computing: a section that runs out of budget falls back
        // to its previously published value, so the pass needs the old snapshot
        // in hand. Lock-free — one `Arc` clone.
        let prior = self.published.load();

        let started = Instant::now();
        let mut computed: HashMap<GroupId, Arc<GroupView>> = HashMap::with_capacity(ids.len());
        // Ids computed but deliberately NOT published this pass; carried
        // forward from whatever the swap-time snapshot has for them.
        let mut withheld: Vec<GroupId> = Vec::new();
        for id in ids {
            let previous = prior.value.groups.get(&id).map(|g| g.as_ref());
            let view = self.compute_group(reg, &id, now, previous);
            // A group that went partial with NOTHING to inherit must not be
            // published (#1671's rule: a snapshot in front of per-item reads
            // inherits what those reads answered).
            //
            // Its every busy section is `Null` and — with no previous stamp to
            // take — its `computed_at` is THIS pass, so it would render as a
            // group that simply has nothing, with no stale badge to say
            // otherwise. That is the silent "nothing here" the rule names, and
            // the class it bites is the one #1625 round 2 already found: a
            // restored-but-not-resumed group arrives through a STRIP LEASE and
            // has no prior entry by construction, so its first pass is exactly
            // the pass that can hit this.
            //
            // Withholding is not a new degrade: absence already means "a group
            // created since the last pass — keep your previous render, ask again
            // shortly" to both payload builders, and the next pass retries. An
            // entry full of nulls is strictly worse, because it asserts
            // something.
            if view.partial && previous.is_none() {
                withheld.push(id);
                continue;
            }
            computed.insert(id.clone(), Arc::new(view));
        }
        let compute_ms = elapsed_ms(started);

        // The swap, under `publish_lock` and with the compute already done.
        //
        // A pass stamps every group with its own START instant. An entry that
        // landed WHILE this pass was computing carries a strictly later stamp
        // and must win: storing this pass wholesale would revert it to data read
        // before it. Keeping the later stamp is monotone: the NEXT pass
        // replaces it with genuinely fresher data.
        let _swap = self.publish_lock.lock_safe();
        let previous = self.published.load();
        let mut groups: HashMap<GroupId, Arc<GroupView>> = HashMap::with_capacity(computed.len());
        for (id, fresh) in computed {
            match previous.value.groups.get(&id) {
                Some(prev) if prev.computed_at > fresh.computed_at => {
                    groups.insert(id, Arc::clone(prev));
                }
                _ => {
                    groups.insert(id, fresh);
                }
            }
        }
        // A withheld group had no entry when this pass STARTED; another publish
        // may have stored one while it ran. Dropping that would turn a
        // withheld-and-retried group into a group the strip loses, which is the
        // very miss the withholding exists to avoid.
        for id in withheld {
            if let Some(prev) = previous.value.groups.get(&id) {
                groups.insert(id, Arc::clone(prev));
            }
        }
        // Derived, never tracked separately, so the snapshot flag and the
        // per-group flags cannot disagree.
        let partial = groups.values().any(|g| g.partial);
        self.published.store(ViewSnapshot { groups, partial }, compute_ms);
    }

    /// [`ViewPublisher::publish_pass_at`] at the current instant.
    pub fn publish_pass(&self, reg: &OrchRegistry) {
        self.publish_pass_at(reg, Instant::now());
    }

    /// Compute ONE published section under [`budget::POLL_LOCK_BUDGET`].
    ///
    /// On `Busy` the section keeps `fallback` — its previous published value —
    /// and the group is marked partial. No breadcrumb here on purpose: the
    /// `lock-busy` edge-trigger inside `lock_within` already names the lock and
    /// its holder ONCE per hold, and a line per section per pass would be a
    /// breadcrumb every second for as long as a hold lasted — the evidence
    /// trail drowning exactly when it is needed.
    ///
    /// **The aggregate cost is stated rather than capped**, because capping it
    /// cannot be done with one constant: an enclosing `read_budget` frame would
    /// always own the deadline (nesting takes the TIGHTER one, and two frames
    /// with the same budget make the outer one earlier), so every timeout would
    /// unwind past these frames and lose the per-section localisation that is
    /// the whole point. So a wedged registry costs a group up to
    /// `sections x POLL_LOCK_BUDGET` per pass. That is affordable for reasons
    /// Phase 1 bought: the publisher is ONE thread, so a slow pass costs passes
    /// rather than pool threads; the delay is disclosed by the same stale badge;
    /// and the fully-wedged case never reaches here at all, because
    /// [`ViewPublisher::publish_pass_at`]'s entry acquisition is bounded by
    /// `TICK_LOCK_BUDGET` and skips the pass instead.
    ///
    /// **An expired budget costs an UNCONTENDED lock nothing.** A section that
    /// legitimately spends over a second in transcript reads leaves the deadline
    /// passed, and `Duration::ZERO` is a `try_lock` that SUCCEEDS on any lock
    /// nobody else holds — so slow-but-fine sections do not manufacture
    /// partials.
    ///
    /// Not quite "nothing", and the difference is worth stating (#1609 review
    /// N5): past the deadline every remaining acquisition is a bare `try_lock`,
    /// so ORDINARY momentary contention — a background thread holding a map for
    /// microseconds, not a wedge — is enough to mark that section partial. The
    /// cost is a section showing its previous value for one pass, which is the
    /// degrade this whole path is built around; but it means a partial is not
    /// by itself evidence of a wedge.
    fn section<T>(partial: &Cell<bool>, fallback: impl FnOnce() -> T, f: impl FnOnce() -> T) -> T {
        match budget::read_budget(budget::POLL_LOCK_BUDGET, f) {
            Ok(v) => v,
            Err(_) => {
                partial.set(true);
                fallback()
            }
        }
    }

    fn compute_group(
        &self,
        reg: &OrchRegistry,
        group: &GroupId,
        at: Instant,
        previous: Option<&GroupView>,
    ) -> GroupView {
        let started = Instant::now();
        let partial = Cell::new(false);

        // The roster summary is not published any more: no group has a roster to
        // summarise, and the frontend reads it as optional.
        let summary = Value::Null;
        let usage = Self::section(
            &partial,
            || previous.map(|p| p.usage.clone()).unwrap_or(Value::Null),
            || reg.group_usage_live_within(group, VIEW_USAGE_MAX_AGE),
        );
        self.strip_tier_computes.fetch_add(1, Ordering::Relaxed);

        let partial = partial.get();
        // A group that kept a section's previous value keeps that value's AGE
        // too (#1609). This is what makes `viewstale.ts`'s existing pair of
        // labels correct without a frontend change: `age_ms` becomes the age of
        // the group's STALEST part, `stale` flips on the same 5 s threshold as
        // everything else, and `partial` is what distinguishes "part of this
        // panel" from "all of it". Stamping a partial group with a fresh `at`
        // would publish a panel that reads current while showing a frozen
        // number — the silent-freeze failure #1604 review N3 is about.
        //
        // A permanently-busy section therefore pins the whole group's age. That
        // is INV-6's "entered on the clock, released only on evidence", and the
        // badge already says the right thing: "Some of this panel could not be
        // refreshed... The rest is current."
        //
        // With no previous entry there is no age to inherit, so a first pass
        // that goes partial is stamped fresh. Its sections are `Null`, which the
        // payload builders already treat as "not published yet".
        let (computed_at, computed_unix_ms) = match (partial, previous) {
            (true, Some(p)) => (p.computed_at, p.computed_unix_ms),
            _ => (at, super::now_ms()),
        };

        GroupView {
            summary,
            usage,
            computed_at,
            computed_unix_ms,
            compute_ms: elapsed_ms(started),
            partial,
        }
    }
}

/// The `meta` block every published payload carries.
fn meta(
    seq: u64,
    computed_at: Instant,
    computed_unix_ms: u64,
    compute_ms: u32,
    partial: bool,
    now: Instant,
) -> Value {
    let age_ms = now.saturating_duration_since(computed_at).as_millis() as u64;
    json!({
        "seq": seq,
        "published_at_ms": computed_unix_ms,
        "age_ms": age_ms,
        "compute_ms": compute_ms,
        // Entered on the clock; released ONLY by the next successful store,
        // which is what moves `computed_at`. See the module doc.
        "stale": age_ms > VIEW_STALE_AFTER_MS,
        "partial": partial,
    })
}

/// `orch_strip_view`'s payload: one entry per group, each carrying the two
/// sections the tab strip renders. Pure: it reads only the snapshot it is given.
///
/// The `meta` reports the **oldest** group's age, so `age_ms`/`stale` mean
/// "nothing in this payload is older than this". An average or the snapshot's
/// own stamp would each report a payload as fresher than its worst member, and
/// the tab strip's whole job is to be right about the tab that is in trouble.
/// An empty map reports the snapshot's own publication stamp — there is no
/// group to be stale about, and reporting age 0 forever would make an app with
/// no groups indistinguishable from a wedged one.
pub fn strip_view_payload(snapshot: &Stamped<ViewSnapshot>, now: Instant) -> Value {
    let oldest = snapshot.value.groups.values().min_by_key(|g| g.computed_at);
    let (computed_at, computed_unix_ms, compute_ms) = match oldest {
        Some(g) => (g.computed_at, g.computed_unix_ms, g.compute_ms),
        None => (snapshot.published_at, snapshot.published_unix_ms, snapshot.compute_ms),
    };

    let mut groups = serde_json::Map::new();
    for (id, g) in &snapshot.value.groups {
        groups.insert(
            id.as_str().to_string(),
            json!({ "summary": g.summary, "usage": g.usage }),
        );
    }

    json!({
        "meta": meta(
            snapshot.seq,
            computed_at,
            computed_unix_ms,
            compute_ms,
            snapshot.value.partial,
            now,
        ),
        "groups": Value::Object(groups),
    })
}

/// Elapsed ms since `started`, saturating at `u32::MAX` (~49 days).
fn elapsed_ms(started: Instant) -> u32 {
    started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32
}

