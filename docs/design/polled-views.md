# Polled views: the published snapshot the tab strip reads

Status: implemented (#1625). Issues: #1608 (this slice), #1600 (the epic and its
plan §3 Phase 1), #1604 review N3 (the staleness requirement, deferred here so
the app has one staleness mechanism rather than two), #1595 and #1592 (the two
releases whose remedies this replaces).

One frontend loop reads the orchestration registry on a timer: `tabbar.ts`
`pollStatusOnce()`. It runs every 4 s and reads the status of every group-bound
tab.

Reads of that kind used to acquire an `OrchRegistry` mutex, and `lock_safe` was
an infallible acquire — no timeout, no try-lock, no bound. So one long hold
anywhere in the registry parked every poller for as long as it lasted. (#1609
added a bounded form; see `docs/design/lock-liveness.md`. It does not make this
note stale: a bounded poller would still be a poller waiting, and Phase 1
removes the acquisition rather than bounding it.)

The loop now makes **one** call, `orch_strip_view`, and that call takes no
registry lock at all.

## Why "make them async" was not the fix

It was the previous fix, twice, and the second one is the reason this note
exists.

#1592 converted an expensive polled command; #1595 converted five cheap ones,
having established that `cheap` bounds a critical *section* and not an
*acquisition*. Both were correct about the thread they were clearing, and both
moved the same unbounded wait onto a different victim. Post-#1595 a polled
command parks a **blocking-pool** thread instead of the webview thread, and
nothing in the tree configures `max_blocking_threads`, so that pool is tokio's
default 512 — shared with `write_pty`, the app's input path. At the 2.5-5
parked threads per second the polling loops of that time produced, 512 is
reached in minutes, and from then on no pane accepts input while the window
keeps painting. That is the beta6 field report, and #1600 §1.2 derives it from
the code.

#1602/#1604 made the *accumulation* unreachable by single-flighting the poll
site — one outstanding call, never a queue — and that gate stays. What it could
not do is make the surface recover: a call that never settles leaves the panel
rendering its last payload with no disclosure at all (#1604 review N3).

**The polled read never needed the live registry. It needed a view of it.**

## The mechanism

`crates/loomux-engine/src/published.rs` — `Published<T>`, an
`RwLock<Arc<Stamped<T>>>`. `load()` is a read-lock, a pointer clone and a
release; `store()` is a write-lock and a pointer swap. The writer's critical
section holds no IO, no other lock, and nothing that can park, so the longest a
reader can wait is that swap — bounded by construction rather than by what the
producer happens to be doing. That is the property an `ArcSwap` dependency would
have bought, and the reason none is added (CLAUDE.md constraint 2 makes every
new crate in `src-tauri`'s graph a question worth not asking).

Two details in `store` are load-bearing and are pinned by that module's tests:
the **previous** snapshot is dropped *outside* the guard (freeing a deep
`serde_json::Value` is real work, and doing it under the lock would put
unbounded work back into the one section this promises is bounded), and `seq` is
derived *under* the lock rather than from a separate counter, so a sequence
number can never label a different value.

`src-tauri/src/orchestration/views.rs` — `ViewPublisher` owns one thread. Every
`VIEW_PUBLISH_INTERVAL` (1000 ms, equal to `USAGE_POLL_MAX_AGE`, so a payload
served to the poll is never staler than the usage memo it is built from) it takes
the group id list out from under the `groups` mutex, **releases it**, and
computes each group's payload. Nothing holds a cross-group lock across a compute
(INV-5).

The `usage` section is produced by the **same** registry function the rest of
the registry calls — `group_usage_live_within` — so the wire shape is identical
by construction rather than by a second implementation that has to be kept in
step.

## The strip lease

The publisher computes the strip payload (`summary`, `usage`) every tick for
every group in the registry, plus every group holding a **strip lease**.

**The strip's lease is not an optimisation — it is a correctness requirement.**
The registry's group map holds what this session created or resumed. A tab can be
bound to a *restored* group, which lives on disk and never enters that map
(`list_recorded` reads the root directory directly). Publishing only
registry-known groups therefore dropped those tabs' status entirely, losing the
accrued-cost badge #194 P4 LOW-8 put there on purpose — a regression against the
per-tab reads this replaced, which answered for **any** id the caller named.
Found by the E2E soak lane's binding witness on its first run (#1625 review
round 2).

So `orch_strip_view` takes the caller's bound ids and stamps a strip lease per
id (`STRIP_LEASE_MS`, 10 s — two and a half ticks of the 4 s poll), and the
publisher covers `reg.groups` ∪ fresh strip leases. Still one IPC per sweep. A
leased id the registry does not know is computed through the SAME function as any
other, so its entry is wire-identical to what a direct read returns for it, by
construction rather than by a second disk path.

Two things were rejected. Reading `tabs.json` backend-side couples the
publisher to a UI persistence file. Publishing every on-disk group is unbounded
on a long-lived machine — which is what the lease's expiry-by-age exists to
prevent: a strip lease is released by AGE, never by registry membership, since
membership could not release a group that was never a member.

A group that went partial on its first pass has no previous entry to inherit and
no honest age to report, so the pass **withholds** it and the next pass retries.
An entry full of nulls would assert something; absence already means "keep your
previous render, ask again shortly".

## Freshness is per group, never per snapshot

`GroupView::computed_at` stamps each group individually, and every
`age_ms`/`stale` decision reads *that*, not the snapshot's own publication
stamp. A snapshot-wide stamp would be a lie in two ways that both really happen:
a group that kept a section's previous value keeps that value's age, and a group
created between passes is younger than the map it arrives in.

`orch_strip_view`'s `meta` therefore reports the **oldest** group's age, which
means "nothing in this payload is older than this". An average, or the
snapshot's stamp, would report the strip as fresh because one tab happened to
move — and the strip's whole job is to be right about the tab that is in
trouble.

The swap is serialised by `publish_lock` (never the compute, which stays outside
it), and a pass MERGES per group rather than replacing the map: an existing
entry with a later `computed_at` is kept. That is monotone rather than a latch —
the next pass replaces it with genuinely fresher data. **No reader takes
`publish_lock`.** `load()` goes to the `Published` cell directly, so nothing
about the liveness property depends on it.

### The publisher thread is supervised (#1702)

A panic inside one group's `compute_group` used to end the publisher thread
**permanently** and freeze the snapshot. A re-entrant `lock_safe` is now REFUSED
by unwinding rather than parking (`docs/design/lock-order.md` §2.1), so a class
of defect that used to wedge this thread now panics it, and the degraded result
had to be well defined. Each pass runs under `obs::TickSupervisor`: a panic costs
**one pass** and a `tick-panicked tick=view-publisher` breadcrumb, and the next
tick republishes.

The disclosure that remains is narrower, and it is the supervisor's own bound.
A body that panics on `TICK_PANIC_LIMIT` consecutive passes is latched off —
because supervision otherwise turns a deterministic panic into one crash log
every second, and nothing prunes those — and a `tick-disabled
tick=view-publisher` breadcrumb says so. At that point the snapshot freezes, and
the stale flag is the only thing showing it.

Either way it degrades the way the rest of this design does: `age_ms` grows and
the payload says it is stale rather than looking live.

## The wire contract

```
orch_strip_view(bound: [group id]) ->
{ "meta": { "seq": u64, "published_at_ms": u64, "age_ms": u64, "compute_ms": u32,
            "stale": bool, "partial": bool },
  "groups": { "<group id>": { "summary": null, "usage": <usage payload> } } }
```

`published_at_ms` is a wall clock, carried for a human to read and **never**
what a staleness decision is made from: a wall clock moves backwards (NTP, a VM
resume, a manual set) and a rule built on one reports a snapshot from the
future. `age_ms` is measured backend-side from a monotonic `Instant` at the
moment the read is served.

A bound id that fails `command_group` is skipped rather than refused: the whole
call must not fail because one tab carries a stale id.

## Staleness (INV-6)

`meta.stale = age_ms > VIEW_STALE_AFTER_MS` (5000 ms), decided **backend-side**,
so the app has one definition of "stuck" rather than two that drift. It is
entered on the clock and released **only on evidence**: nothing takes the flag
down but the next successful `store`, which is what re-stamps `computed_at`. A
flag cleared by a frontend timer would come down while the registry was still
wedged.

If the registry wedges, **exactly one thread parks** — the publisher's — and
every reader keeps answering with the last snapshot and a growing age. Bounded,
visible, recoverable.

`meta.partial` is true when a section hit a `Busy` timeout and kept its previous
value. A payload where *some* sections are current must not claim the whole
payload is frozen, so the flag is separate from `stale`. A partial section is not
by itself evidence of a wedge: ordinary momentary contention can mark one
partial for a pass.

## What this deliberately does not do

**Push instead of poll.** Removing the poll IPC entirely is the obvious next
step, and it is the next step rather than this one: every hidden-window and
closed-panel visibility rule in the app (INV-3/INV-4, `pollgate.ts`,
`wakegate.ts`) is written for pulls, #1604's single-flight is a pull fix, and a
push per group per second is one webview `eval` per event
(`performance.md` §1 — the cost is per event, not per byte).
`queue_depth_push` (`orch-queue-depth`) is the precedent to copy when it
happens, specifically its compare-before-emit shape.

## Enforcement

`src-tauri/tests/perf_dispatch.rs`'s poll-path guard (E1, test **L6** in the
plan's table) reads the poll site out of `tabbar.ts`, resolves each call through
`boardapi.ts`'s wrapper map, and asserts three things: every command reached is
async (the #1595 half, kept — and by itself it would have passed on beta6, which
§2.2 says in as many words), every command reached is in `SNAPSHOT_SERVED`, and
each of those bodies contains `views.load(`. The set of commands reached must
*equal* `SNAPSHOT_SERVED`, so a poll site that quietly acquires a second call and
a manifest row that stops being reached both fail.

Its stated bound: comments are stripped before brace matching, so a `{` in prose
cannot end a poll body early; string and template literals are not, and the
balance assertion is what turns that into a loud failure rather than a silently
short body.

`src-tauri/tests/views.rs` pins the publisher's constants (lease, staleness
threshold, cadence). `src-tauri/tests/liveness.rs` L1 pins the property this is
all for — that the read returns while **every** tracked registry lock is held,
and that the stale flag flips on the clock and clears on a publish.
