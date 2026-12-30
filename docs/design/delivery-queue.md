# The delivery queue and its holds

Every text that loomux types into a pane goes through one per-pane queue and one drainer
thread. This note carries the design rationale for that queue: how it admits and orders
deliveries, how it survives a restart, what it does when a pane cannot take a paste, and
how a human learns about a pane that is held or about a queue that fills.

Its sibling, [`delivery-confirmation-and-paste-guards.md`](delivery-confirmation-and-paste-guards.md),
covers what happens at the pane itself: the paste guards, notice masking, and how a
delivery is confirmed. The lock order is in [`lock-order.md`](lock-order.md). The input
path below the queue is in [`pty-input-path.md`](pty-input-path.md).

## Delivery queue (#445)

### Problem

`deliver_prompt` has three hold-cap seams:

1. Pre-paste, box occupied (#111, `HUMAN_INPUT_HOLD_MAX` = 60 s).
2. Pre-paste, interactive question on screen (#420, `QUESTION_HOLD_MAX` = 120 s).
3. Pre-Enter, the same question guard run again after the paste.

Each seam used to DESTROY the payload when its bounded wait ended. The call still
returned `Ok`, and the notice that followed said "re-send when clear", which was the
opposite of what had happened. The audit evidence (#445): a pane with an
`AskUserQuestion` on screen held two prompts for about 120 s each, then both were gone.
The log held only `delivery-aborted-question`.

A destroy-on-abort design is wrong for this product, not just unlucky. The human is
often away. An agent asks a question and the human answers minutes or hours later. A
hold that ends when "a human answers" cannot have a timeout of seconds. The caps
themselves are still right: they bound one OS thread blocked per pending delivery. So
the caps stay and only the outcome at the cap changes: **enqueue, never destroy.**

### Approach: a per-pane FIFO and one drainer thread

`OrchRegistry` holds `queues` (pty id to `VecDeque<QueuedDelivery>`) and a monotonic
`queue_seq` for delivery ids. Both are plain `std` types, with no getrandom crate
(CLAUDE.md constraint 2). The code splits like `notify.rs`:

| Half | Where | Holds |
|---|---|---|
| Pure | `crates/loomux-engine/src/queue.rs` | `QueuedDelivery`, `EnqueueReason`, `DropReason`, `admit`, `plan_flush`, every notice string, the snapshot and archive codecs |
| Impure | `drainer.rs`, `registry/deliveryqueue.rs`, `registry/delivery.rs` | `enqueue_text`, `run_queue_drainer`, `deliver_now`, persistence |

- **`deliver_now` is one pipeline.** The paste, echo, retry and submit-confirmation
  pipeline is one free function, `deliver_now(...) -> DeliverOutcome`. Only
  `run_queue_drainer` calls it, for the fast case and for every replay. No parallel
  copy can drift.
- **`deliver_now` never touches the queue.** On a hold-cap abort it returns
  `AbortedPrePaste(reason)` (nothing pasted) or `AbortedPreEnter(reason)` (text pasted,
  Enter withheld). The entry is always already in the queue, because admission comes
  first. So an abort needs no enqueue step. The drainer's match on the outcome leaves
  the entry at the front for the next tick, or converts it to a `StrandedSubmit` marker.
- **Everything after Enter belongs to the confirmation lifecycle** (#451: Confirmed,
  Pending, Failed, late-confirmation monitors). The queue owns everything before the
  paste, plus the stranded-Enter marker. A drained delivery is a fresh `deliver_now`
  call and enters the confirmation lifecycle like any direct one.

### Admission is unified (#470)

`deliver_prompt` admits EVERY delivery into the pane's queue on arrival
(`enqueue_text`, reason `Arrival`). The same lock acquisition decides whether the queue
was empty (`AdmitOutcome::was_first`). Two racing pushes can never both see "empty".

- Only the admission that sees an empty queue spawns the drainer (`ensure_drainer`).
- Every other admission lands behind what is already there and nudges `ensure_drainer`
  on a best-effort basis.
- Only `run_queue_drainer` pops the FRONT. Every admission only pushes to the BACK.
- The drainer peeks the front, attempts it, and pops only after the attempt resolves.
  So the queue stays non-empty for the whole drain. Nothing can see a transiently empty
  queue and slip in ahead of an entry that is still being replayed.

**First pass.** A new drainer's first pass skips the poll sleep and the deliverability
pre-check. It calls `deliver_now` at once, because the waits inside `deliver_now` are
the real gate. The uncontended case therefore pastes with the latency of a direct send.
Later passes poll deliverability (no input pending, no question active) every
`QUEUE_DRAIN_POLL` (2 s) with no cap.

Two narrow, benign costs of this choice:

- If a second entry lands within microseconds of the first, the first entry's flush
  header can say "queued while this pane was blocked" for a pane that never blocked. The
  header trigger is queue depth at attempt time, not "was this entry ever held".
- An entry that arrives during the drainer's short post-pop sleep waits for the next
  tick, so it is up to `QUEUE_DRAIN_POLL` later than a direct paste.

Neither cost reorders or drops anything.

### Ordering (#445/#470)

**What was wrong.** Before #470, a delivery to an empty queue raced a raw per-pty
`std::sync::Mutex` for the right to paste directly. A delivery to a non-empty queue
appended to the queue and never touched the mutex. Arrival order across the whole pane
held for two contending deliveries. An exhaustive-interleaving model proved it did NOT
hold for three or more: `std::sync::Mutex` serves waiters in an unspecified order.

**A fair lock is not enough.** On review, the same model run under a simulated FAIR lock
showed a second mechanism. The paste-point recheck deferred an in-flight delivery to the
queue's TAIL. A LATER arrival that used the "queue already non-empty, append directly"
path never touched the mutex at all, so it could land ahead of the deferred delivery.
A fair mutex would have shipped, ordering would have been declared solved, and the claim
would have been false.

**What closes it: one admission path.**

- Every delivery is pushed onto the same `VecDeque`, atomically with the emptiness
  check (`was_first`).
- Only the push that saw an empty queue starts the drainer. Every other push is already
  correctly placed behind whatever arrived first.
- There is no "defer to tail" step, so there is no position to lose. A delivery's place
  is fixed when it is admitted and never moves until it is delivered.
- The per-pty `Mutex<()>` that `deliver_now` still locks is now defence in depth. It is
  not the ordering mechanism: `queue_draining` already allows one thread per pty.

**Proof.** `queue.rs`'s `unified_admission_property` module checks the order exhaustively
at three, four and five simultaneous contenders. There is no ceiling, because
FIFO-by-construction does not get harder at higher N. It is mutation-verified: a one-line
"pop from the back" change produces violations the checker catches. The old algorithm
stays in `b1_ordering_property` as a historical record, with its three-contender
residual test left unmodified. `unified_admission_closes_ordering_at_three_contenders`
shows the same property, at the same contender count, closed under the new mechanism.

**Liveness, not only order.** Unified admission closed ordering and exposed a different
defect, described next.

### Drainer lifecycle is atomic with its own exit (#470)

**Round 1: the lost wakeup.** A drainer decided "nothing left", then deregistered from
`queue_draining` in a separate step. A fresh admission (`was_first: true`, sender
already told `Ok`) that landed in that gap called `ensure_drainer`, found the pty still
registered, and did nothing. The drainer was already leaving. The delivery sat in the
queue for good: never destroyed, never claimed. That is exactly the "queued means safe"
guarantee, broken. `commit_exit` fixes it. The "is the queue empty" check and the
`queue_draining` deregistration happen in ONE critical section on `queues`. Whichever of
"a push" or "this exit" runs first is fully visible to the other.

**Round 2: the stale guard.** `commit_exit` is atomic only over its own two steps. The
RAII `DrainerGuard::drop` still ran afterward and removed the registration a second time.
If a fresh admission had spawned a SUCCESSOR drainer between the commit and the guard
drop, the stale removal erased the successor's registration. A third arrival would then
spawn a third drainer next to the second. Two drainers on one queue can pop and paste the
same front entry: the text is typed TWICE into the pane. Round 1 failed toward a strand.
Round 2 failed toward a duplicate.

The fix: `queue_draining` is a generation map (pty id to u64). `ensure_drainer` mints a
fresh generation for each spawn. `commit_exit` and `DrainerGuard::drop` remove the pty id
ONLY if the stored generation is still their own. Whoever acts first does the removal.
The other call is a no-op. This is structural. No call site has to remember anything.

**Proof.** The nested `unified_admission_property::drainer_lifecycle` module models
several concurrent drainer instances. It covers registration, processing, a pending
commit, and the guard's later UNCONDITIONAL drop event. It asserts three properties:

1. No admitted delivery is ever left unclaimed.
2. No admitted delivery is delivered more than once.
3. At most one drainer instance processes a given pty at a time.

It is mutation-verified in both directions:
`non_atomic_commit_still_reproduces_the_round_1_lost_wakeup` and
`unconditional_guard_removal_reproduces_the_round_2_double_drain`.

**Exit rules.** A drainer exits when the queue is empty (`commit_exit(force: false)`,
which refuses to commit while the queue is non-empty and so loops again), or when the pty
closes or the agent dies (`commit_exit(force: true)`, which takes and audits whatever is
queued as `delivery-dropped`, reason `agent-died`). A panic anywhere in a drain attempt
still releases the registration, because the guard is RAII.

### Compile-time invariants (#562/#497)

Two rules used to depend on someone re-reading a table of mutation sites. A hand-kept
table failed three times in one day: new `queues` mutators shipped without the write they
owed, and a re-derivation dropped a row its own grep had returned. A rule kept by memory
is not kept. Now the compiler keeps both rules, in `crates/loomux-engine/src/queuestate.rs`.

| Rule | Mechanism |
|---|---|
| Every `queues` mutation persists (#468) | `QueueMap` has a private inner map. `QueueMap::read()` returns a `QueueRead` that derefs only immutably. The only `&mut` door is `QueueMap::mutate(group, writer, f)`. It runs `f` under the lock, releases the lock, then calls `writer.write_queue_snapshot(group)`. |
| Every `queue_draining` removal is generation-checked (#470) | `DrainerRegistry` has `is_registered`, `claim` and `release(pty_id, generation)`. It has no unconditional removal. |

Why the module boundary is the mechanism: Rust privacy is per module. A field private to
the large `registry/mod.rs` is still reachable from every line in it. A module of its own
makes "the only way in is the sanctioned way" a rustc check.

- **The write follows the unlock.** The order is load-bearing. `persist_queues` does file
  I/O and takes `queue_persist`, which ranks BEFORE `queues`. Doing the I/O under `queues`
  would also stall every delivery and lengthen the critical section that the ordering
  argument needs to stay short.
- **`f` returns a `QueueDirty` verdict.** A mutation that changed nothing says so with
  `QueueDirty::nothing_persisted()`. There is no `discard` or `forget` method, on
  purpose: an escape hatch grows one user at a time.
- **The residual.** A type rejects only the constructions it can name.
  `nothing_persisted()` is a claim the mutation makes about itself, and a wrong claim is
  still wrong. What changed is that a wrong claim is now an explicit line in the diff
  rather than a silent missing call. Several mutators legitimately use it: a conditional
  pop whose id did not match, a removal that took nothing, or an `entry().or_default()`
  that interned an empty deque the snapshot does not read.
- **No `#[must_use]`-only enforcement.** `QueueDirty` is `#[must_use]`, but the guarantee
  is structural, not a lint. CI does not run with `-D warnings`, and a warning is a
  diagnostic nobody reads.

**Map of the sites that mutate delivery state.** This list documents the shape. It does
not hold the invariant. Forgetting to extend it is no longer a durability bug.

| Site | Mutates | Notes |
|---|---|---|
| `enqueue_text` | `queues` (push back, or bump a survivor's `coalesced`) | The front door. `was_first` decides who registers a drainer. |
| `ensure_drainer` | `queue_draining` (insert, fresh generation) | The only registration. |
| `commit_exit` | `queue_draining`, `queues` (remove), `queue_still_notified`, hold-episode and capacity records | Atomic exit. The only site in both the registration and the queue group. |
| `DrainerGuard::drop` | `queue_draining` (generation-checked release) | Every return, including a panic. |
| `pop_front_dequeued`, `pop_batch_dequeued` | `queues` (pop front, one or N) | Mid-loop, sole owner. Persists before it audits. |
| `drop_superseded` | `queues` (remove by id, move a count to the survivor) | Drain-time duplicate drop. |
| `enqueue_stranded_front`, `admit_stranded_selfheal` | `queues` (push front) | Both reach `push_stranded_front_locked`, which runs inside a `mutate` closure and does no I/O. |
| `withdraw_unprocessable` | `queues` (pop front, conditional on id) | Rollback when no drainer can start. |
| `run_queue_drainer` `Done` arm and the still-queued flag | `queue_still_notified` | One-shot notice flag. Not queue state. |

**The notice flag owes no snapshot, and the reason is checkable.** `persist_queues` builds
the file in `group_queue_entries`. That function reads exactly three sources: `queues`,
`recovered_queue` and `recovered_markers`. No notice flag is among them. So a notice flag
can never appear in `queue.json`, and mutating one cannot make the file stale. This is a
structural argument about what the writer reads, not an inference from what the flag is
for. A future flag of this kind should cite the same function when it is classified.

### Seam 3: stranded pre-Enter text

When the pre-Enter gate declines, the text is already in the pane's box. The queue
converts the delivery to a `QueuedPayload::StrandedSubmit` marker and pushes it to the
FRONT (`enqueue_stranded_front`). It finishes an already half-done paste, so it is not a
new ask and goes ahead of everything else. Draining it (`drain_stranded_submit`) presses
Enter through the existing `flush_stranded_text`. That is the same guard a normal
delivery's pre-paste step uses, so a line the human typed into the box in the meantime is
never blind-submitted. The pane's `last_delivery` record is written once, by whichever
runs first: the marker's flush or the next delivery's flush.

### Bounds, coalescing and expiry

- **Cap.** `QUEUE_MAX_PER_PANE` = 8. On overflow the NEWEST entry is rejected, never the
  oldest, because the head may be the kickoff the rest depends on.
- **Common overflow.** A second-or-later delivery to an already non-empty queue is caught
  at the front door. It returns a synchronous, truthful `Err` (`queue::queue_full_error`)
  to the original caller. The sender is told plainly instead of believing it queued.
- **Rare overflow.** The queue can fill DURING one delivery's own 60 to 120 s hold. No
  synchronous caller is left to tell. The loss is audited as `delivery-dropped`, reason
  `queue-full-at-call`.
- **Coalescing** covers only byte-identical `Text` payloads (`queue::admit`), never a
  `StrandedSubmit` marker. The queue cannot judge semantic staleness. Three different
  briefs must all deliver. Only a literal repeat is provably redundant.
- **No age expiry.** A queue behind an unanswered question is the designed case, not a
  leak. The only age-based behaviour is a one-shot, non-destructive threshold at
  `QUEUE_STILL_QUEUED_NOTICE_AFTER` (30 min). It removes nothing.
- **Reasons are a persisted vocabulary.** `EnqueueReason` is a field of the on-disk entry
  (#560). A new build reads every old snapshot, because variants are only added. An old
  build reading a new snapshot skips exactly the entry with the unknown variant and counts
  it. It never maps the variant to an existing reason, because that would mislabel the
  entry silently. `as_str` and the serde `kebab-case` name must agree.

| Reason | Meaning |
|---|---|
| `arrival` | Admitted on arrival (every front-door delivery). |
| `behind-queue` | Landed behind existing entries. |
| `box-occupied`, `question` | A hold cap ended (#111, #420). `box-occupied` also covers the pre-Enter occupancy gate. |
| `kickoff-recovery` | A kickoff brief the pane never received, re-admitted (#517). |
| `recovered` | Read back from `queue.json` after a restart. |
| `stranded-self-heal` | A marker pushed by the self-heal (#496), not by a question gate (#560). |
| `pane-send-failed` | A structured pane's `send` failed (#2850). |
| `group-paused`, `pause-loss-notice`, `refusal-roster` | Names kept so old snapshots parse (see the variant docs in `queue.rs`). Only `pause-loss-notice` has cap headroom (1). |

### Notices and audit traces

- A delivery that is queued is never "held, re-send when clear". The queued notice says
  it delivers by itself. Only a `DROPPED` notice means a payload is gone. The text and
  the audit line say so.
- Every suppression leaves a trace. A notice that is not sent writes a
  `notice-suppressed` audit line (`kind`, `to`, `reason`). A silent suppression has the
  same shape as the defect that started #445.
- A drained pane gets a flush header (`queue::flush_header_text`) that says how many
  deliveries were queued and how many were coalesced. The header is PREPENDED to the first
  `Text` paste, not sent as its own delivery. That costs one fewer `deliver_now` per
  drain. The known gap: a queue whose FIRST entry is a `StrandedSubmit` marker drains with
  no header. Injecting one would corrupt the stranded text's Enter timing. Every entry
  still gets its own `delivery-dequeued` line.

## Durability across a restart (#468/#467)

### The queue is a snapshot, written on every mutation

Each group's `queue.json` sits beside the other group files. It holds exactly what is
pending now. It is written through `atomic_write` (same-directory temp file, `sync_all`,
rename; the #133 precedent). A crash or a full disk leaves the previous good snapshot,
never a truncated file.

**A snapshot, not a journal.** An append-only log is right for `audit.jsonl`, which is an
event history. It is wrong here. A journal needs replay to rebuild state, compaction to
stay bounded, and can leave a half-replayed queue if a record is lost. That buys three
failure modes for nothing, because a pane's queue holds at most 8 entries. The audit log
stays the history. `queue.json` is only what is pending.

**Write order.** `OrchRegistry::queue_persist` is held across "read the live queues, then
write the file". A stale snapshot therefore cannot land after a fresh one. Lock order is
`queue_persist` BEFORE `queues`, never the reverse, and `persist_queues` is called with no
other lock held. Persisting runs before the audit line for the same mutation, so a crash
between the two leaves a snapshot without its `delivery-queued` line, not the reverse.
That loses the forensic record, not the payload. The write is best-effort: a failed write
is audited (`queue-persist-failed`) and not propagated, because failing the delivery would
turn a durability degradation into an outage of the thing being made durable.

### What identity survives a restart

Neither obvious key works.

- **`agent_id` is not durable across a restore.** Ids come from an in-memory counter that
  restarts with the process, so after a restart the first agent spawned is `w-1` whether or
  not it is the same agent. (Later work, #524, made an id never name a *different* agent,
  but a restore still spawns a new agent with a new id.) Matching on it would hand one
  agent's backlog to an unrelated pane that inherited the number.
- **`pty_id` is re-minted** by the terminal layer.

One identity survives, and it is stamped onto every entry at admission
(`DurableTarget`): **`session_id`**, the agent CLI's conversation id. A resumed agent is
the same agent for the purpose of a pending delivery. The pure rule `queue::rebinds_to`
matches only when the entry and the pane carry the SAME non-empty session id. Two empty
ids are two absences, not a match. An entry with no recorded id matches nothing. Tests
pin this so a later "simplification" back to an id comparison fails.

Other stamped fields:

- `group`: the live queue map is keyed by pty id and pty ids are registry-global. Without
  the stamp, a per-group snapshot would re-derive each pane's group from the agents map,
  and an entry whose agent was already reaped would drop out of every group's file.
- `delivery_kind` (#620): persisted like every field, but not a restart field. `serde`
  defaults it for an entry written before it existed.
- A snapshot written by an older build may carry a key the struct no longer has (for
  example `to_orchestrator`). `serde` ignores it and the entry still reads back.

### Recovery

`recover_persisted_queue` reads a group's snapshot back exactly once per process. It runs
lazily on first touch (an admission, or `persist_queues`), because the registry has no
single "a group was restored" callback. `recovered_groups` makes a second run impossible.

- Recovered entries land in a staging area (`recovered_queue`), separate from the live
  `queues`. Every one was queued for a pty that no longer exists.
- `StrandedSubmit` markers go to `recovered_markers`. They are never replayed (see Limits).
- Staged entries are kept, written back on every snapshot, and archived when old (see
  the next section). Nothing re-pastes them. Their payloads stay readable in `queue.json`
  or the archive, and the audit names each one (`queue-recovered`,
  `queue-stranded-unreplayable`).
- An unreadable single entry costs only that entry. The skip is audited
  (`queue-recover-skipped`) so the count is never silently short.
- An unknown snapshot `version` recovers nothing. Guessing a shape risks pasting the wrong
  bytes into someone's terminal.

The audit-derived view still exists as pure code. `queue::orphaned_queue_entries` lists
`delivery-queued` ids with no later `delivery-dequeued`, `delivery-dropped` or
`delivery-recovered` line, and `queue::merge_orphans` merges that list with the snapshot
view (snapshot wins on a shared id) and drops ids that are live in memory. The audit view
needs no snapshot, so it covers entries queued by a build that wrote none. The live-id
filter matters: "queued, never resolved" is true of every entry currently waiting, so
without the filter the report would call in-flight work lost.

### Four ordering hazards the lazy read creates

Each one is "something observed the group between the restart and the end of recovery".
Laziness means the first thing to touch a group decides what happens, and it is not
always a bind.

1. **Never overwrite a snapshot nobody has read.** An admission rewrites `queue.json`.
   Run before the read, it would destroy the previous process's whole backlog. So
   `persist_queues` runs recovery first: the read hangs off the WRITE, and the order holds
   by construction. It runs BEFORE `queue_persist` is taken, because recovery can emit an
   audit line, and `std::sync::Mutex` is not reentrant.
2. **Never re-mint an id the snapshot still holds.** `queue_seq` restarts at zero. A fresh
   admission would get id 1, the id a recovered entry already carries. Both users of an
   id break silently on that collision: the live-id filter hides a real orphan behind an
   unrelated delivery, and the audit scan reads the new id's `delivery-dequeued` as closing
   the old id's `delivery-queued`. Recovery seeds `queue_seq` past the high-water mark of
   the snapshot AND the archive. Every id-minting path (`enqueue_text`,
   `enqueue_stranded_front`, `admit_stranded_selfheal`) runs recovery first. Ids are unique
   only within a group, which is enough, because every consumer of an id is group-scoped.
3. **The snapshot carries staged entries, and an id is closed in the audit only when its
   disposition is durable elsewhere.** The two halves are complementary, not each
   sufficient. Isolated mutation runs showed that reverting only the snapshot half removes
   the payloads while the audit still names the ids. Reverting only the audit half closes
   the audit view while the snapshot still carries the payloads. Only together is the
   entry gone from both. (An earlier version of this rule said "either alone loses work".
   The runs disproved it. Knowing that the halves are complementary is what stops someone
   removing the "wrong" one.) If live queues alone were written, the first admission after
   a restart would rewrite the file without the backlog it had just staged, and a process
   that died before anyone read the backlog would lose it from both views, with no trace.
   That is worse than not persisting at all. So staged entries and markers are written on
   every snapshot, and the recovery audit lines are NOT terminal for the orphan scan. A
   marker audits as the non-terminal `queue-stranded-unreplayable`, because it never leaves
   staging and must never stop being reported.
4. **The once-only guard is held across the whole critical phase, not just the check.**
   If `recovered_groups` were released before the file read, the seed and the staging
   insert, a second thread would see "already recovered", return, and mint an id the
   snapshot still held. MCP dispatch is thread-per-request, and the moment after a restart
   is when every pane calls in at once. So a concurrent first touch WAITS for the seed.
   The constraint this creates: **nothing inside the guarded phase may deliver, enqueue or
   re-enter recovery.** The mutex is not reentrant, so a same-thread re-entry deadlocks.
   Auditing is safe (file I/O, no callback). A delivery is not, because a delivery
   enqueues and an enqueue persists.

### Limits, stated rather than argued away

- **A `StrandedSubmit` marker is never replayed.** It means "the text is already in this
  pane's box, press Enter". A restart destroys the box. Replaying it would press Enter on
  whatever the new session holds, most likely a human's half-typed line. Markers are
  audited one by one as `queue-stranded-unreplayable`, with the single reason string
  `queue::STRANDED_ORPHAN_REASON` (`stranded-submit-not-replayable`), so a human who greps
  the audit for what a report showed finds it. Their text is NOT recoverable: the bytes
  went into a terminal that no longer exists. Only the `prompt` audit line remains.
- **One double-delivery window remains.** A crash between the drainer's pop and the
  snapshot rewrite leaves an entry in the snapshot that already landed. `pop_front_dequeued`
  persists before it audits, which narrows the window. It does not close it. Recovery
  stages that entry like any other, so a reader can see a delivery as unreceived that was
  received. Admission-time coalescing (exact byte equality) bounds the cost of a human
  re-send, because an identical live entry absorbs it.
- **Staged orphans are never cleared.** An entry stays in staging, then in the archive,
  for the life of the install. There is no "acknowledge" step. Nothing in the registry can
  tell whether a human re-sent the work or only read it, so an acknowledgement would be a
  claim the code cannot back. Forgetting lost work is the failure this feature exists to
  prevent.
- **No age cutoff.** A staleness cutoff would expire a recovered entry. The same answer as
  the live queue applies: a queue behind an unanswered question is the designed case. The
  staleness JUDGEMENT stays with the reader, who has `enqueued_ms` per entry.
- **Coalesced flush and persistence meet at three points, and each holds.**
  (i) Admission-time coalescing is untouched by the flush, so the double-delivery bound
  above still holds. (ii) Supersession is a drain-time decision over the live queue and
  never reads or writes the staging maps. (iii) `drop_superseded` moves a coalesce count
  onto its survivor, and `pop_batch_dequeued`'s multi-entry branch pops without
  delegating to `pop_front_dequeued`. Both must persist, and both go through `mutate`.

## Bounding the snapshot write: the staged-orphan archive (#547)

### The cost

`queue.json` is rewritten and fsynced on every admission, and it carries the staged set.
Staging is never cleared, and panes do not survive a restart. Each restart adds its
unbindable backlog for good, so the per-delivery write grows with the age of the install
instead of with what is pending. Staged payloads are also uncapped on disk. The
"8 entries, a few KB" argument for whole-file rewriting stopped covering the file once
staging was in it.

### The fix is a change of FILE, not of disposition

Staged entries that no longer belong on the hot path move to an append-only
`queue-orphans-archive.jsonl` beside `queue.json`. A cap and an audited eviction were both
rejected (#547): the staged set exists to report work nobody received, so dropping from
it brings back one level down the silent loss it exists to remove. Nothing is dropped.
Every rolled entry is still on disk, still counted in the seed of `queue_seq`, and named
per entry in the audit (`queue-orphan-archived`: id, target, reason, staged age, payload
size).

`queue::plan_archive` decides, pure, over an id/age/bytes projection (no payload clone on
the hot path). Three rules, in this order:

| Order | Rule | Constant | Value |
|---|---|---|---|
| 1 | Age | `STAGED_ARCHIVE_AFTER_MS` | 24 h (a rebind happens in the restore after the restart, in minutes) |
| 2 | Entry backstop, oldest id first | `STAGED_HOT_MAX_ENTRIES` | 64 (eight full panes) |
| 3 | Byte backstop, oldest id first | `STAGED_HOT_MAX_BYTES` | 64 KiB of payload |

The two backstops ignore age on purpose. A crash loop stages a fresh backlog every few
seconds, and every entry in it is younger than the window. A bound with an "unless it is
recent" exception is not a bound. Rule 3 exists because rule 2 does not bound the WRITE: a
payload is a whole task brief. A single entry larger than `max_bytes` rolls the hot set to
empty and is bounded. This is not the age cutoff that #468 refused. It expires nothing.

### Ordering: append, then remove

- `archive_staged_overflow` appends with `append_durable` (fsynced) and edits staging only
  after the append returns `Ok`. A crash or failed append leaves the entry in BOTH stores
  or in staging alone, never in neither. `parse_archive` dedupes on delivery id (first
  occurrence wins). A failed append audits `queue-archive-failed` and the snapshot stays
  fat, which is a cost and not a loss.
- It runs inside `persist_queues` under `queue_persist`, so no other writer races the
  archive file. Its lock order is `recovered_queue` then `recovered_markers`, the order
  `group_queue_entries` uses.
- Its audit lines are NOT terminal for the orphan scan, like the recovery lines. An
  archived entry's disposition has not changed.

### The archive is read over RAW lines

`parse_archive` is deliberately lossy. It skips a line whose per-line version `v` this
build does not know, because interpreting one means guessing a shape. That is right for
every path that ACTS on records. It is wrong for any path that REWRITES or SEEDS from the
file. Rebuilding the file from parsed output deletes exactly the lines the per-line
version exists to protect: a newer build writes `v: 2`, a rollback follows, and the next
rewrite erases them silently. So `queue::scan_archive` reads the file as lines. Each line
is carried byte for byte, and parsing answers one question only: "is this the record I am
deliberately removing?". A line that is not JSON is carried too, because unreadable is not
the same as unwanted.

- **The `queue_seq` seed reads the archive the same raw way, and it reads it at all.**
  Archiving takes ids OUT of the snapshot, so a group whose whole staged set rolled off
  presents an empty file. Seeding from it alone would restart the counter at zero and
  re-mint an id an archived orphan still carries (hazard 2). One extra file read per group
  per process, inside the recovery guard.
- A line whose id cannot be read even as raw JSON is the one thing the seed cannot count.
  It is audited (`queue-archive-id-unreadable`) because the result of a re-minted id is
  silent.

### Compatibility, both directions

Each archive line has its own `v`, `#[serde(default)]`ed. The version is per line, not
per file, because an append-only file outlives the build that wrote its older records.
Forward: a line written before `v` existed still parses, and `parse_archive` skips and
counts a line whose `v` it does not know. Backward: a build that never opens the archive
loses SIGHT of archived entries and destroys nothing. `queue.json` is still a valid, smaller
snapshot of the same schema. A build that does open the file preserves every record it
cannot read, because of the raw-line rule. Skipping a record and preserving it are
different duties, and both are honoured.

### Not done

`OrphanedQueueEntry`/`OrphanSource` (`snapshot`, `audit`, `archive`) keep three values on
the source field, added additively so a reader of the older two-value shape sees no change.
The orphan LIST itself is not capped. It was unbounded before #547, and a cap on a list
meant for a reader's context budget is its own argument.

## Front-door refusals (#579/#633)

### What is a refusal, and why it needs its own record

Every mechanism above is keyed on a delivery id, and every one is about a payload that WAS
queued. A delivery refused at the cap never was. `enqueue_text`'s `RejectFull` arm returns
before `queue_seq.fetch_add`, so no id exists. The payload cannot join the orphan open/close
map, the merge or the live-id filter. The id-keyed derivations are structurally blind to
it. The audit line is the only record, and `audit.jsonl` rotates.

So the refusal line names what dropped. `delivery-dropped`, reason `queue-full-at-call`,
carries `to`, `from`, `enqueue_reason`, `depth`, `bytes` and a bounded `preview`
(`queue::dropped_payload_preview`: whitespace-collapsed, `DROPPED_PREVIEW_MAX` = 160
chars). A sender can re-send what it can identify. It cannot re-send an anonymous drop. A
refused `StrandedSubmit` marker writes the same reason with `payload: "stranded-submit"`
and a `consequence` string. The text was already pasted, so the pane sits with an
unsubmitted prompt in its box, and "re-send it" is the wrong instruction there.

### Design decisions that still hold

- **A refusal is not an orphan, and must stay out of that list.** An orphan is a payload
  loomux still HOLDS (staged, ids and bytes intact). A refusal was DECLINED, and the sender
  was told synchronously. If a refusal shared the orphan list or got a synthetic id, a
  hold-and-replay path could silently re-admit an hour-old declined delivery and reorder it
  against everything the pane accepted since. A synthetic id is also a join key that joins
  nothing, which is a claim without a deliverable. Widening the id to `Option<u64>` makes
  every row nullable for rows that can never have one. A refusal is a different kind of
  thing, and the shape should say so.
- **`null` means "not measured", never `0`.** A refusal that never reached admission has no
  queue depth. Reporting 0 would be a measurement nobody took, stated as "the pane was
  empty".
- **Recovering a refused payload is verified, not assumed.** `deliver_prompt` audits a
  `prompt` line with the FULL text just before it admits. A refusal can be paired with the
  most recent `prompt` line from the same sender to the same target, but only if BOTH
  fingerprints match what the refusal recorded: `text.len() == bytes`, and the recomputed
  `dropped_payload_preview(text) == preview`. Two checks, not adjacency, because audit
  writes from concurrent delivery threads interleave. On any mismatch the answer is "no
  text", which is the safe direction: guessing hands the reader wrong bytes to paste into a
  terminal. **The residual:** a second `prompt` line for the same sender and target,
  written by another thread inside that window, with the same byte length and the same
  collapsed first 160 chars, is the same payload or a near twin. It is not closed.
- **Audit-derived lists state the window they read.** `audit_log_windowed` keeps only the
  newest `AUDIT_VIEW_LIMIT` (5000) entries and reports whether it cut. A scan over a cut
  log cannot say "nothing was ever refused", because it never saw the older evidence. The
  reader that makes the cut is the only place that knows it happened, so truncation is a
  required output of that reader and is not inferred downstream from
  `entries.len() == AUDIT_VIEW_LIMIT`. A log holding exactly the cap was not truncated.
- **A notice about a refusal is not a refusal.** A queue notice that cannot be typed into
  a pane is suppressed and audited (`notice-suppressed`). That is a different event from
  "refused at the cap", with a different action and reason, and a notice describing a
  delivery must not be listed in the same place as the delivery.

### Every refusal leaves a record, or says why it cannot (#633)

`deliver_prompt_as` can fail before admission. The refusals and what the code does for each:

| Failure | Returned to the sender | Audit record |
|---|---|---|
| Queue full at the front door | `Err` from `queue_full_error` | `delivery-dropped`, `queue-full-at-call`, with `from`, `bytes`, `preview` |
| No app handle, or registry not shared (no drainer can ever start) | `Err("no app handle")` or `Err("registry not shared")` | `delivery-dropped`, reason `unprocessable`, with `from`, `bytes`, `preview`, written when the admission is withdrawn |
| Withdrawal found the entry no longer at the front | the same `Err` | `delivery-withdraw-missed` |
| Target agent is dead | `Err("agent <id> is dead")` | none |
| Target has no terminal yet | `Err("agent has no terminal yet")` | none |
| Unknown agent id | `Err("unknown agent")` | none, structurally: the log is per group and an id that does not exist has no group |

Points that carry the reasoning:

- **`unprocessable` is for loomux's own failure.** `withdraw_unprocessable` undoes an
  admission that nothing can drain. In a running app `set_app` and `set_self_arc` run
  before any agent can call `deliver_prompt`, so it should never fire. It is audited
  anyway: "unreachable in production" is a claim about startup order that nothing
  enforces, and a broken assumption should arrive as a row, not as silence.
- **`delivery-withdraw-missed` is a different ACTION on purpose.** The orphan derivation
  closes an id on `delivery-dropped`. Reusing that action for a still-queued entry would
  tell the orphan scan the entry was resolved, which turns a silent gap into a false
  all-clear. The new action closes nothing, and the entry stays an orphan by id.
- **The `prompt` audit line stays where it is.** `prompt` means "this payload was offered
  to a pane". Moving it above the dead-agent and no-terminal refusals would make every
  such refusal look like an attempted delivery in the audit viewer and the test suite.
  Where a refusal needs its text, the refusal line carries the text itself.
- **A refusal and a held payload never share a list.** A payload can be refused (no id) or
  held (an id), never both. A refused notice ABOUT a held payload is a separate event and
  both being visible is correct.

### Drain-time roster (#658)

The roster reported refusals back to the pane that refused them when its queue depth came
back below the cap. The enqueue reason `refusal-roster` is still a variant of
`EnqueueReason`, kept for snapshots that carry it. It has no cap headroom: the roster fired
on the edge where depth had just fallen, so there was room by construction, and an
exemption would have weakened "the cap is 8". It was never marked as maskable notice text
(#661): its previews were payload text written by a sender, so a producer promise that every
span was composed by loomux would have been false. A false promise would let a sender place
chosen text into another pane's masked record, which is the injection surface that the
default-closed mask rule keeps shut.

## Coalesced flush: one drain pass, one prompt (#533-A)

### Problem

The queue made "hold means queued, never doomed" true and then charged for it per entry. A
pane blocked for an hour woke up to N separate prompts. Each was a full paste/echo/confirm
cycle and, more costly, a full agent turn to read.

### Approach

The plan is made over the WHOLE queue, once per pass. `queue::plan_flush` (pure) takes the
queue oldest-first and returns a batch of ids, the ids that drop out first, whether the
batch is a lone marker, and how many entries remain. `queue::coalesced_flush_text` renders
the batch as ONE prompt: a flush header, then each constituent behind a banner with its
position, origin (`from`) and queue age, and any byte-identical repeats folded in at
admission. The banner has no queue id and no raw timestamp (#3040: the reader never acted
on them). The audit's `delivery-dequeued` row is the joinable record. `run_queue_drainer`
pastes that once.

Four rules shape it. Each is a rule in the planner, not a convention.

- **Order is the queue's order.** Nothing is rearranged, so the header can promise it. This
  is the property "Ordering" proves for admission, and coalescing keeps it by never
  reordering a batch it took in order.
- **Nothing is held back to be batched.** The batch is only what is ALREADY queued at that
  instant. There is no batching timer and no path that waits for a second entry. A lone
  delivery plans a one-entry batch and pastes with the pre-#533 wording. A delivery that
  lands during a flush flushes on the next pass.
- **Size-capped, and the cap is a ceiling, not a floor.** `QUEUE_FLUSH_MAX_BYTES` (24 KiB)
  splits a big backlog into consecutive flushes, and the header says how many follow. A paste
  is echoed and re-read, so an unbounded combined payload would trade the turn cost this
  saves for a worse context cost. Each constituent is charged a fixed per-item banner
  overhead (`FLUSH_ITEM_OVERHEAD`, about 120 bytes) so the budget arithmetic needs no
  rendering pass. A single constituent bigger than the whole budget still delivers alone,
  because a cap that can stall a queue is a destruction path in disguise. **This cap has a
  second consumer:** Tier 1's box-scan ceiling (`TIER1_SCAN_MAX_BYTES`) is derived from it,
  so the window loomux reads to verify its own paste can always contain what one flush may
  produce. Changing this number moves that read too. That coupling is deliberate: two
  independent numbers is what let an oversized flush go unverifiable and silent.
- **The three-state confirmation of #451 transfers to every constituent.** One paste is one
  submit, one `submit_sent_ms` and one `last_delivery` outcome, so it is the outcome of
  every constituent it carried. `pop_batch_dequeued` closes the whole batch on `Done` and
  audits each id with `combined_ids`, so the audit shows one paste versus three. The
  pre-Enter abort is the same argument in reverse: the box holds the whole batch, so the
  whole batch closes out and ONE stranded marker stands for it. Popping only the front
  would re-paste text already on screen when the marker's Enter lands.

### What drops out before coalescing

#454's supersession is per-PANE ledger state (`last_delivery`'s `submit_sent_ms`). An entry
that was never pasted cannot carry it. There is no per-entry supersession field, and
inventing one would make a rule that can never fire, which is worse than no rule because it
reads as coverage. So exactly three things drop out before anything merges:

1. **A `StrandedSubmit` marker** never merges and ends the batch (`plan_flush`). Its text
   is already in the box, so it submits alone and the rest flushes on the next cycle.
2. **A dead target or closed pty** drops the whole queue through `commit_exit(force: true)`
   before any plan is made.
3. **A drain-time byte-identical re-check** (`superseded_entries`). It applies the rule
   `admit` uses at admission once more, over the batch. A duplicate that raced a pop was
   visibly redundant as its own prompt. Merged into one paste it reads as two distinct
   asks. The LATER duplicate drops and the earlier entry keeps its place.

Two details of rule 3 matter:

- **The drop MOVES the duplicate's coalesce count onto the survivor.** `Superseded { id, by }`
  pairs each drop with the entry that absorbs it. A drop that only deleted the entry would
  under-report "+N identical repeats" in the very case this re-check exists to catch. The
  transfer runs under the same lock as the removal. The drainer re-reads the queue after, so
  every number it renders is post-drop. `superseded_by` and `folded_coalesced` on the audit
  line keep the transfer reconstructible.
- **The drop is audited but sends no notice.** `announce_dropped` and a queue-full case
  lose a payload and announce it. This drop loses nothing, because the identical text still
  delivers through the survivor in its original position. Announcing it would spend the
  agent turn that this feature exists to save.

### Residual

`run_queue_drainer` is not drivable in the test suite: it needs a live pty and an
`AppHandle`, and constraint 3 forbids spawning a real CLI. The planner and every notice
string are pure and tested directly. The registry seams the drainer calls
(`pop_batch_dequeued`, `drop_superseded`) are driven against a real registry. The literal
call between them is covered by a `debug_assert` that ties `plan_flush`'s `stranded` flag to
the planned front entry's payload, not by a test.

## Testing the queue: what is covered and what is hand-validated

`run_queue_drainer` and the whole `deliver_now` pipeline need a live Tauri `AppHandle` and a
real pty. `tauri::test`'s `MockRuntime` is not the concrete `Wry` runtime this code needs,
and CLAUDE.md constraint 3 forbids a real agent CLI to get one. So the suite does not run
them. What it covers:

- `queue.rs` unit tests: the pure policy (admit, cap, coalesce, notice text, snapshot and
  archive codecs, `plan_flush`) and the two exhaustive-interleaving models
  (`b1_ordering_property` for the old algorithm, `unified_admission_property` and its
  `drainer_lifecycle` submodule for ordering, liveness, uniqueness and mutual exclusion).
- Integration tests against a real `OrchRegistry` and a real `audit.jsonl`
  (`src-tauri/tests/orchestration/solo_delivery.rs`): arrival order behind a queued entry,
  the byte-identical coalesce, a full queue refusing the next delivery without losing the
  held ones, and `a_queued_delivery_is_written_to_disk_and_found_again_after_a_restart`
  (a relaunched registry over the same state directory finds the entry left for the old
  pane). A delivery with no drainer to take it is withdrawn and leaves nothing queued.

Hand-validation items, since the drainer's live wiring is not in the suite:

1. Block a pane with an `AskUserQuestion` and send three prompts, one a byte-identical
   duplicate. Expect `delivery-queued` twice and `delivery-coalesced` once. After several
   minutes, answer. Expect one flush header, both deliver in order, `delivery-dequeued`
   twice and no duplicate paste.
2. Repeat with a human line sitting in the input box (the #111 path).
3. Send a ninth prompt to a pane blocked with eight queued. Expect a synchronous, loud
   rejection (`queue_full_error`) and never a silent drop.
4. Close a pane that holds a non-empty queue. Expect one `delivery-dropped` per entry.
5. Restart with a non-empty queue. Expect `queue.json` to hold the entries, and after the
   restart `queue-recovered` lines for them.
6. **Ordering, live (#470).** Send three prompts from three senders to one blocked pane
   within a few hundred milliseconds, in a known order. Expect `delivery-queued` ids in send
   order and `delivery-dequeued` in the same order after the block clears.
7. **Hold-time ordering.** Block a pane. Send D1, which holds. About 30 s later, before D1's
   hold ends, send D2. Expect D2 to hold too, not to paste at once. Answer only after D1's
   hold has ended. Expect D1 to deliver before D2.
8. **Lost wakeup, live (#470).** Send one prompt to an idle pane and let the drainer exit.
   Within the same poll tick, send a second prompt to the same pane. Expect
   `delivery-queued` then `delivery-dequeued` for the same id within seconds, never a queued
   line with no terminal event while the pane sits idle.

## Two safety signals fired backwards (#532)

A pane showed **held: question pending** over an **empty** prompt box. When the human
began to type, the queue released the held prompt and **submitted it over their
typing**. A false positive on one guard was followed by a missed true positive on the
other. Both came from one event.

### Cause

- `prompt_wait_detected` reads `PtyManager::output_tail_bounded`. That is an
  **append-only byte ring, not a screen**: the last `QUESTION_SCAN_TAIL_BYTES` (4 KB) of
  all pty output. On a quiet pane an *answered* question stays in that window, and the
  structured signals the detector honours across 12 lines (`(y/n)`,
  `do you want to proceed`, `1. yes`) keep matching.
- The detector's doc says it cannot tell a live prompt from the same words scrolled
  past, and tells callers to pair it with an output-quiet check. The attention scan
  (#6/#40) and the late monitor do. **The #420 delivery hold, the one that blocks
  writes, paired it with nothing.**
- Only fresh bytes clear a stale reading. When the human types, the echo pushes the
  question out of the window. **The keystroke that releases the question gate is the
  keystroke that fills the box.**
- `deliver_now` checked box occupancy (#111) first and the question (#420) second. The
  second check waits up to `QUESTION_HOLD_MAX` (120 s). Nothing re-read occupancy, so
  the delivery pasted on a green light two minutes old. The pre-Enter quiet wait then
  submitted the merged line when the human paused. This is the ordinary interleaving.

### Fix 1: re-verify the gates together, at the write

`write_admission(box_pending, question_active)` is the one derivation of "may this
delivery write now". `box_pending` is checked first: holding too long costs a badge,
and submitting over a person's line costs everything (#510).

- `deliver_now`'s pre-paste checkpoints are one bounded re-verify loop
  (`PREPASTE_RECHECK_ROUNDS` = 3). It exits only when both gates read clear at one
  instant. Each round keeps its own capped holds, so the rounds bound *re-arming*, not
  waiting. Giving up loses nothing: the entry stays at the queue front and the drainer
  retries with no cap.
- **Pre-Enter occupancy check** (`preenter_admission`). `wait_for_user_quiet` asks
  whether the human *stopped* typing. The question hold asks who owns the Enter key.
  Neither asked whether human content is in the box *now*.
- **Flush-press occupancy check.** `should_flush_before_paste_now` used the timestamp
  `human_typed_since`, which cannot see a line typed *before* our submit. It now reads
  `input_pending`. That counter moves only on human writes (`note_user_input`), never
  on our own `write_bytes`, so our own stranded paste does not suppress the flush it
  exists for.
- A declined pre-Enter returns `AbortedPreEnter`, the route the question checkpoint
  already uses. A `StrandedSubmit` marker goes to the queue front, retried with no cap.
  The delivery waits for the box to empty, then flushes.

**What the pre-Enter gate does not save.** The merge happens at the **paste**, not the
Enter. If the human starts to type after pre-paste admission, our text is already in
their box, and nothing un-merges it. The gate stops the *drainer* from submitting the
combined line. The human's own Enter submits both. The marker then presses Enter on an
empty box, a harmless no-op that `flush_stranded_text`'s doc allows
(`the_drain_press_fires_once_the_box_is_empty_again`). The guarantee is "never
*submits* over a person's line", not "never merges".

### Fix 2: bound the hold; the bound badges and never releases

`QUESTION_HOLD_MAX` never bounded anything. Hitting it aborts one attempt, and
`run_queue_drainer` re-arms the hold every `QUEUE_DRAIN_POLL`. This is the unbounded
latch #518 found in the human-input block.

- `QUESTION_HOLD_STALE_AFTER` (10 min) bounds the aggregate per-pane hold.
  `hold_bound_elapsed` is the predicate. `bound_ms == 0` disables the bound instead of
  firing at once, so a wrong constant degrades to silence, not a badge on every pane.
- The bound is sampled only between attempts, so a pane that keeps entering
  `deliver_now` can take up to about 19 minutes to badge. The drainer thread that checks
  the bound is the thread that blocks in `deliver_now`, so it cannot fire mid-delivery.
  Size the constant against how long a human accepts silence.

**No signal may veto the escalation.** The first cut let `box_pending` suppress the bound.
That repeated the bug. `input_pending` is a counter only *human* writes move, zeroed only
by `\r`/`\n`, Ctrl-U and Ctrl-C. A bare `ESC`, a TUI that clears the line, or the CLI
consuming the line leave it stuck above zero over an empty box. With the veto, such a
pane held forever and told no one. An escalation that one of its own inputs can silence
is not a bound. `hold_bound_elapsed` takes the clock and nothing else. The blocked gate
picks only the wording (`QuestionStale` or `HumanInput`), never whether to speak. The
box-occupied hold gets its first escalation this way.

The `HumanInput` wording can name text that is not there when the counter is stuck. Reuse
is right because the action is safe on both branches: Enter submits a line the human owns
and zeroes the counter. The one-shot freezes the wording, which is a chosen cost.

**Two bounds, opposite precedence, on purpose.** #518's `human_input_block` says
`box_pending` outranks the bound. That is right there, because #518's bound **releases a
write** and must never fire over human content. This bound only **raises a badge**.
There is nothing to clobber, and the only failure is silence. Stuck-true is the safe
direction for a gate that withholds an Enter and the unsafe direction for a gate that
withholds a report.

### It raises a badge and never releases a write

From an append-only byte ring, a live dialog and an answered one that has not scrolled
away are byte-identical. No reading here could justify a release.

- Narrowing detection to the last-painted lines would discriminate, but it weakens real
  detection. A statusline under a live dialog pushes its y/n line out of a 3-line window.
  That is why the detector honours structured signals across 12 lines. #427/#420 forbid
  weakening the guard.
- A prompt held too long is recoverable by a human who is *told*. An Enter that
  auto-answers a live consent dialog cannot be undone.
- The badge wording names **both** branches and gives an action safe under either:
  answer the question if one is on screen; if the pane looks clear, the reading is
  stale, so type a character and delete it. Asserting staleness would be an unbacked
  claim.

**Trap for anyone who reads rendered rows.** The structural answer to "is the question
still *displayed*" is the composed screen (`termgrid`, #530; the question gate uses it
since #534 — see `human-questions.md`). `termgrid::render_screen` returns scrolled-off
history rows followed by on-screen rows, in one string. Pointing the detector at that
unchanged reproduces this bug: an answered question that scrolled off is still in the
history half. Detection needs **only the on-screen rows**.

## The escalation clock is the pane's hold episode (#560)

### The two limits of the #532 clock

The #532 clock was `front.enqueued_ms`. Its one-shot was a set keyed on `pty_id`. They do
not describe the same thing.

- **The one-shot reset on any writable poll.** Badge at 10 minutes, one clear poll, a
  `Clear`, then the next held poll finds the bound elapsed and badges again. A human
  typing with a delivery queued behind them toggles occupancy on every Enter.
- **A stranded marker restarted the clock.** After `AbortedPreEnter`,
  `enqueue_stranded_front` pushes a `StrandedSubmit` marker at the **front** with a fresh
  `now_ms()`. The badge then measured how long the front entry had waited, not how long
  the pane had been stuck.

**What cannot move the clock.** Batching and duplicate coalescing (#533) cannot advance
`front.enqueued_ms`. `superseded_entries` records the **first** occurrence of a payload
and emits only *later* duplicates, so `entries[0]` is never superseded. `plan_flush`
takes its batch head from `live.first()`, so `batch[0] == live[0] == entries[0]`. A chatty
queue cannot starve the escalation.

### One record, not two flags

#560 makes the episode a value: `HoldEpisode { started_ms, announced, badged, .. }`, one
per pty, in `OrchRegistry::hold_episodes`.

- The clock and the one-shot lived in two places with two lifetimes, and every symptom
  was them disagreeing. In one value, the one-shot cannot be cleared without ending the
  episode.
- `announced` (the once-per-episode `delivery-held-in-queue` line) joins them. It used to
  key on the drainer's pane-header chip, which drops on every writable poll, so that line
  churned like the badge.
- `hold_escalation_step` holds everything that needs no `AppHandle`. The drainer keeps
  only the pane-header chip. `run_queue_drainer` needs a real `AppHandle`, which no
  headless test can build, so the defect had lived in untestable inline lines while
  `held_escalation` stayed green.

### Lifecycle

`ends_hold_episode` and `opens_hold_episode` match every `HoldObservation`
exhaustively, so a new observation needs a written decision about the clock.

| Observation | Opens | Ends | Why |
| --- | --- | --- | --- |
| `HeldPoll` | yes | no | The drainer's poll found the pane not writable. |
| `Aborted` | yes | no | An attempt ran and did not deliver. |
| `WritablePoll` | no | no | **Provisional.** A reading, not a delivery. |
| `Delivered` | no | yes | The pane accepted a write. That is the evidence. |
| `Retired` (#813) | no | yes | The drainer gave up a `StrandedSubmit` repair it could not do safely. It does not claim the pane accepted a write. |

The queue going away also ends an episode, not through `note_hold`: `commit_exit` drops
the record atomically with the emptiness check and the drainer's deregistration.

`Aborted` opens an episode because a hold can live entirely inside `deliver_now`: every
poll reads writable, then every attempt aborts on a gate that trips during the paste.

### Why a writable poll is not a release

The drainer goes from a writable poll straight to `deliver_now`, which re-reads both
gates at the paste and the Enter and can decline at either. "Writable" is what a
flickering pane reads *between two aborted attempts*. Ending the episode there fails
twice.

- It drops and raises the badge on every flicker (`stranded-attention` /
  `stranded-cleared`), the audit churn the one-shot prevents.
- If it also restarted the clock, a pane whose occupancy toggles faster than 10 minutes
  would **never badge**. That is #532's bug again: an escalation silenced by the
  signals it reports on. The repo's lesson is "releasing on evidence beats releasing on
  elapsed time".

This composes with #534's auto-release. #534 decides *whether the pane is held*, on
evidence: `QUESTION_RELEASE_CONSECUTIVE_CLEAR_POLLS` (2) consecutive clear reads of the
composed screen. #560 decides *when the held pane's clock started*. A #534 release makes
the next poll writable, the delivery lands, `Delivered` ends the episode and drops the
badge.

**Deliberate cost.** The badge now stays up from firing until the delivery lands or the
queue goes away. It used to drop on the next writable poll and return seconds later. The
one changed case is a pane that recovers and then fails to deliver for another reason:
the badge stays. That is still true, because nothing has landed.

### Consumers of the old entry-scoped clock

An entry timestamp answers *how long has THIS PAYLOAD waited*. The episode answers *how
long has THIS PANE been stuck*. Anything that escalates to a human uses the episode.

| Site | Reads `enqueued_ms` for | Disposition |
| --- | --- | --- |
| `held_escalation`'s `held_since_ms` | The 10-minute escalation | **Migrated** to the episode |
| `delivery-held-in-queue`'s `held_ms` | How long the pane is held | **Migrated**, or the number contradicts the decision beside it |
| `should_fire_still_queued_notice` | The 30-minute notice | **Migrated**, via `undelivered_since` |
| `coalesced_flush_text` per-constituent age | "4m00s ago" in the flush banner | Kept: a fact about that payload |
| `pop_front_dequeued` / `pop_batch_dequeued` `queued_ms` | Per-entry latency | Kept |
| `queue_orphans`, `queue-recovered`, `delivery-recovered`, the recovery notice | Age of a recovered entry or backlog | Kept. The notice is already a `min` over all payloads. |

**The still-queued notice needs both terms.** Its input was documented as the front
entry's stamp, "the one waiting longest". That is false once `enqueue_stranded_front`
runs, since the marker is the *youngest* entry. A minimum over the queue fixes that, but
not a marker that is the only entry left (its batch was already popped). The episode
fixes that case, but alone it loses a backlog that outlives single successes, because a
delivery ends the episode while entries the flush could not fit (`plan.remaining`) stay
queued. So `queue::undelivered_since` takes the earlier of the two.

With the badge one-shot surviving a flicker, `HeldEscalation::None` is reachable on a
held poll whose chip an earlier `Clear` lowered. The caller raises the chip on that arm
too. `raise_chip` is idempotent per reason, so a steady hold emits one event.

### Restart and residuals

- `hold_episodes` is in-memory and owes no `persist_queues` call (#468). A restart
  forgets the episode. `queue.json` recovery re-admits the payloads (#467), and the new
  drainer opens a fresh episode, so the 10-minute clock restarts. Persisting it would
  badge on boot for a hold the human may have fixed while the app was down. The restart
  already announces itself through the recovery notice and `queue_orphans`.
- **`badged` means "we raised it", not "it is still up".** Another mechanism's
  `clear_stranded` (the late monitor's `Resolved` arm, `attention_tick` pruning a dead
  agent) can lower the badge while the flag stays set. The escalation does not raise it
  again until the episode ends. This is deliberate: a re-raise loop would fight whatever
  cleared it, and the realistic clearer (`Resolved`) means the delivery resolved, which
  ends the episode.

## The reason a marker is queued under (#560 residual)

`push_stranded_front_locked` serves two marker pushes, and only one is a question.

| Call site | Why a marker exists | Reason |
| --- | --- | --- |
| `enqueue_stranded_front` (from `AbortedPreEnter`) | A **dialog** owned the Enter key | `EnqueueReason::Question` |
| `enqueue_stranded_front`, same arm | #532's pre-Enter **occupancy** gate declined: a human's line is in the box | `EnqueueReason::BoxOccupied` |
| `admit_stranded_selfheal` (#496) | The pane went **quiet** with our text in its box, and the app decided alone to press Enter | `EnqueueReason::StrandedSelfHeal` |

The code recorded `question` for all three. The self-heal push **hardcoded** a reason it
did not have. The drainer's push **dropped** one it had, because `enqueue_stranded_front`
took no `reason` parameter. Both records said the opposite of the truth: "a dialog is on
screen" when nothing was, and `BoxOccupied` in `queued_notice` against `question` in the
audit line for the same delivery.

**Fix.** A shared helper cannot know its cause, so it no longer guesses. `reason` is a
parameter of `push_stranded_front_locked` and `enqueue_stranded_front`, and
`audit_stranded_push` echoes it. A second hardcode at the point of *recording* would put
the lie back. `BoxOccupied` needed no new variant. Its doc now covers a pre-Enter abort.

- **`EnqueueReason` is persisted** in `QueuedDelivery`. Old file, new build: variants
  are only added, so nothing stops parsing. New file, old build: `parse_snapshot`'s
  per-entry tolerance skips and counts the entry, and the caller audits it. There is no
  `#[serde(other)]` default. An unknown variant has no safe value, and folding it onto
  another reason would make a downgrade silently mislabel the entry. A visible skip
  costs nothing real, since the reason rides only a `StrandedSubmit` marker, which no
  build replays across a restart (`split_recovered`).
- Audit-only: nothing branches on the value.

**Still hardcoded.** The marker DRAIN, where `drain_stranded_submit` declines to press
Enter, returns `AbortedPrePaste(Question)`. It is not an enqueue reason, because nothing
is queued. The decline means "a human typed since our submit, or the ledger already
closed". That needs its own vocabulary, not a reason borrowed from admission.

## The hold nobody could see, and the queue that filled in silence (#563)

An agent pane's deliveries were held against a pane with an **empty** box and **no
warning** in the UI, until the delivery queue **filled** and work was dropped. #246's held
chip, #532's bounded hold and #445/#523's persistence each covered a piece. The
combination still failed.

### Cause 1: the chip covered the wrong holds

`orch-delivery-held` was emitted only from `deliver_now`'s `emit_held` closure, around one
attempt's capped waits, and cleared when the attempt ended. The hold a human sits in
front of lives in `run_queue_drainer`'s poll loop. That loop re-reads `write_admission`
every `QUEUE_DRAIN_POLL` (2 s) and `continue`d on a block with no UI event. The sustained
hold showed nothing until #532's badge, at 10 minutes and up to about 19.

**Fix.** `HeldEscalation::Chip` is returned for every blocked poll inside the bound,
where `None` was. Two tests had to change, and as written they **pinned the invisible
window**: "a hold inside the bound reports nothing" and "a writable pane has nothing to
clear". The badge still fires only at the bound. "No spurious audit on a healthy poll"
moved to the caller's guarded clear, since `Clear` now fires on every writable poll. A
`ChipGuard` (RAII) drops the chip on every drainer exit, including a closed pty and a
dead agent. A stale "held" chip trains a human to ignore the real one.

### Cause 2: an in-band notice is not a channel

The queue's notices (`queued`, `still-queued`, `dropped`, `recovered`) are in-band text.
A notice about a pane's own blocked queue can queue behind the block it reports, or reach
no reader. A queue could fill to `QUEUE_MAX_PER_PANE` and reject payloads while the human
heard nothing. The only other signal was a synchronous `Err` to the calling agent.

**Rule.** A hold classification whose only channel is the in-band notice is invisible
where it matters most. Every classification needs a channel that nothing suppresses: a
chip or a badge, both UI events keyed on `pty_id`. The enumeration of hold classes was an
exhaustive match plus a test that each class reaches a human, because a table in a note
rots. Three foldings of the investigation's 17 hold sites were argued, not assumed.

- **Pre-paste aborts have no class.** An abort is a handoff. The entry stays at the queue
  front and the drainer's poll reports whatever still holds it, which chips from about 2 s.
- **The 30-minute still-queued notice has no class.** A pane still queued at 30 minutes is
  blocked at the drainer, so the poll chip and the 10-minute badge fired long before.
- **Three queue-full sites are one class** (front door, marker push, recovery
  re-admission). All reach `note_queue_capacity`, so all badge. The last also stages into
  `queue_orphans` (#523).

### Capacity: a state between "fine" and "work was lost"

`queue::CapacityState` adds `Approaching` at `QUEUE_NEAR_FULL_AT` (6 of
`QUEUE_MAX_PER_PANE` = 8). The two slots of headroom are sized against what the warning
is *for*. At a 2 s poll, a held pane admits arrivals as fast as senders produce them. A
one-slot threshold would be crossed and exhausted in one tick, and the warning would
arrive with the loss.

`note_queue_capacity` is the one reporter. Every path that changes depth calls it:
admission, rejection, marker push, dequeue, batch dequeue, supersession, whole-queue
drop.

- **Edge-triggered.** A pane parked at 7/8 for an hour gives one audit line and one
  badge.
- **Releases on evidence.** Only a depth that fell releases it, never elapsed time. A
  queue still full after 10 minutes is more urgent, not less.
- **The remembered record carries the agent id.** The release is seen on a pop that may
  have emptied the queue, leaving no entry to say whose badge to lower.

**The capacity badges say only what depth establishes.** `note_queue_capacity` decides on
length alone and never reads `write_admission`. So its badges are
`StrandedBlocker::QueueNearFull` and `QueueAtCapacity`, not `QueueFull`.
`actuate_stranded` owns `QueueFull`, whose wording says the app *could not even queue a
re-send* and says to *press Enter in the pane*. That is true there and unbacked here.

The first wording said the pane **is held**. But a pane with a healthy drainer whose
senders outrun it reaches these thresholds with no hold. The human then hunts for a
dialog that does not exist, and discounts the next badge. The wording now asserts the
backlog and offers the hold as a **condition to check**: "if the pane is held, releasing
it drains the backlog".

- Both badges release on a fallen depth, and only these two variants do. `QueueFull`
  from `actuate_stranded` is about a refused re-send, which a falling depth does not
  resolve.
- Neither badge replaces a badge already up. They upgrade only their own, so
  `Approaching` to `Full` re-words.

### A forced drop names what dropped

The old line recorded `{to, reason, depth}`. A rejected entry has no id, and
`audit.jsonl` rotates, so that line is the only record that will exist. It now carries
`from`, `bytes` and a bounded, single-line, truncated `preview`. A sender can re-send a
delivery it can identify and cannot re-send an anonymous one. The marker-push rejection
states its consequence: `text is pasted in the pane with nothing queued to submit it`.

### Persistence (the #468 mutation-site rule)

`enqueue_text` has three arms. Two mutate `queues`.

| Arm | Changes what the file carries | Persists |
| --- | --- | --- |
| `Admit` | The push | Yes |
| `Coalesce` | The survivor's `coalesced` counter. If it under-reports, a recovery loses the flush header's de-duplication count. | Yes |
| `RejectFull` | Nothing. It reads `q.len()`. | No |

Since #562 the write is the `QueueDirty::snapshot()` that the `QueueMap::mutate` closure
returns, so it cannot be skipped. `RejectFull` returns `QueueDirty::nothing_persisted()`.
All three arms run `queues.entry(pty_id).or_default()` first, which inserts an empty
deque on a pane with no queue. That is sound: `group_queue_entries` iterates each pane's
*deliveries*, so an empty deque adds no entry and cannot change a byte of `queue.json`.
Keep the arm-by-arm statement. "Only `Admit` mutates" would license skipping a persist on
a coalesce-shaped path.

`queue_pressure` is in-memory one-shot state and owes no snapshot. `commit_exit` clears
it under the same generation guard. Otherwise a successor drainer's first reading would
look like a fall from `Full` and emit a release for a pane that never recovered.

### What #563 does not fix

- The drainer's question gate called `question_active_now(.., None)` without
  `mask_own_paste`, because the entry had pasted nothing, although the *previous*
  delivery's text was still in the ring. Text the app delivered could therefore latch the
  gate. #563 makes such a latch **visible within two seconds**, not correct. The correct
  reading needs rendered rows (`termgrid`, #530; #534).
- `run_queue_drainer` is not drivable in the suite (no live pty or `AppHandle`).
  `held_escalation` and every registry seam it calls (`note_queue_capacity`,
  `pop_front_dequeued`, `mark_stranded`) are driven directly. The emit calls between
  them are not.

## The queue's depth on screen (#814)

After #563 a human learned of queue pressure at three edges: a badge at
`QUEUE_NEAR_FULL_AT`, another at the cap, and a notice after 30 minutes. All are about a
queue in trouble. Nothing said how deep the queue was *now*, or how long the oldest
prompt had waited, at a depth of 2. "Are deliveries flowing, or is this pane wedged?" had
no surface. In the stuck-prompt incident the queue was not near its cap, nothing warned,
and the only readable state was in `audit.jsonl`.

### Decisions

- **A badge, not another notice.** The existing channels fire on a transition and say
  "something is wrong". A depth reading is a continuous, ordinary fact, valuable because
  it is *there* when nothing is wrong. A third pulsing amber chip beside the attention
  and held chips would make those alarms harder to read. The queue badge stays quiet
  until the queue is stalled, then borrows the amber pulse.
- **Discoverable without a hover** (#813). Depth, cap and age belong in the label. The
  tooltip carries only what a sentence adds: which clearable cause to check, and (at the
  cap) that arrivals are dropped. `QueueDepthItem` carries `depth`, `cap` and
  `waiting_ms`. It carries the cap so "3/8" cannot drift from the backend's cap.
- **The clock is `undelivered_since`, not the queue front.** This is #560's defect one
  consumer over. On the pane whose prompt has sat unsubmitted longest, the front is the
  *youngest* entry (a fresh-stamped marker). A badge keyed on it would reset its own age
  as the pane got stuck. The reading takes the minimum over the queue
  (`queue::oldest_enqueued_ms`) *and* the open hold episode. That is the 30-minute
  notice's clock, so the two never give different numbers for one wait.
- **`QUEUE_STALLED_AFTER` (60 s) is sized by its neighbours.** It is far above
  `QUEUE_DRAIN_POLL` (2 s), so a burst clearing over a few polls never trips it. A badge
  that cries "stalled" on healthy panes is the "trains a human to ignore the real one"
  harm `ChipGuard` prevents. It is far below `QUEUE_STILL_QUEUED_NOTICE_AFTER` (30 min),
  so a human at the window is not the last to know. Both bounds are asserted against the
  constants, not today's numbers.
- **No new command, no new cadence.** `run_attention`, the 3 s tick that emits
  `orch-attention`, pushes `orch-queue-depth`. The age must keep *growing* on screen and
  the frontend owns no clock (a ticker would be a TIMERS row in
  `test/perfpolicy.test.ts` plus a visibility gate). One `now` serves both pushes, so
  they cannot disagree.

### The emit rate is bounded, twice

**A skip, made real by coarsening** (INV-3; `performance.md` section 1 on why an emit is
not free). `queue_depth_push` compares the new set with the last one pushed and returns
`None` when they are equal. An app with nothing queued emits nothing. A raw millisecond
age is never equal twice, so `coarsen_waiting_ms` cuts the wait to what the badge can
render differently: 1 s steps under a minute, 1 min steps above. A pane stuck for an
hour costs about one emit a minute, not one per 3 s. It floors and never rounds, so a
badge may understate a wait and never overstate it. The set is sorted by pty, because
`HashMap` order would make an unchanged reading compare unequal.

**The skip is bounded, because its signal is fallible** (INV-6, `performance.md`
section 2 P4). The skip consults the app's *memory of having emitted*, not an
acknowledgement from the webview. A reloaded webview, an emit that never landed, or a
pane not present for the last push (restored or spawned after it) leaves the registry
believing a badge is on screen when none is. In each case the badge is late, not absent.
On a changing queue that corrects itself within a second. On a queue stalled for an hour
it never would, because the coarsened reading is stable by design, and the pane the badge
exists for would be the one pane without it. So a non-empty set is re-pushed every
`QUEUE_DEPTH_REPUSH_MS` (30 s, every tenth tick): at most two emits a minute while
anything is queued. An empty set is *not* re-pushed. It paints no badge, so a webview
that missed it has nothing wrong to show, and an idle app stays at zero events.

### Absence clears a badge

The push carries the FULL set of panes with something queued. A missing pane has an empty
queue. There is no paired "cleared" event to lose, and a dropped push corrects on the next
one. `orch-attention` has the same shape. `orch-delivery-held` is the opposite and works
only because a hold is one identifiable episode.

### Residual

The frontend applies the set across every pane in every tab, and that sweep is not gated.
That is safe only while the backend refuses to emit an unchanged set. A future emitter
that pushes unconditionally would silently make the handler O(panes) per tick. A frontend
setter that is idempotent on the whole reading is the second line of defence, not the
first.

## Exit initiator: recorded, not inferred (#533-B)

### Problem

An exit notice is only worth a prompt when the reader could not have known about the exit. A kill the reader asked for, or an idle reap, tells the reader nothing new. The roster already carries liveness, so such a notice would re-state durable state through the most expensive channel.

### Why `expected` is not the signal

`on_pty_exit` receives an `expected` flag. It is a property of the PTY: `PtyManager::kill` inserts the id into `expected_exits`. It says "Orrerix closed the pane". It never says who decided to. A human closing a pane, a group teardown and an agent's own kill request all arrive as `expected: true`. Routing on it would demote exits that nobody asked for.

The related gate in `exit_cause` has the same root. `PtyManager::kill` removes the pty handle before the waiter thread snapshots its output. So an expected exit always arrives with an empty tail and zero bytes, whatever the agent did. The cause clause therefore says "stopped by Orrerix" for an expected exit. It does not feed `exit_diagnostic` an empty tail, which would blame a corrupt session file.

### Decision

The initiator is a recorded fact (`ExitInitiator`, stored in `AgentEntry::killed_by`), not a guess made at the exit site. `exit_notice_route` is pure. It reads only that field:

| Recorded initiator | Route |
| --- | --- |
| any `ExitInitiator` variant | `AuditOnly`: the notice goes to the audit log only |
| `None` (crash, watchdog death, an agent that quit, a human closing the pane) | `Prompt` |

The variants and the case for each live on `ExitInitiator`. A list in prose goes stale; the enum is the source. Variant names serialize as kebab-case and stay stable as compatibility names.

### Rules for any code that records an initiator

- **Record before the kill.** The waiter thread can enter `on_pty_exit` before the kill call returns. A record written afterwards can lose that race and send the notice to a prompt.
- **First writer wins.** The code that really caused the exit got there first.
- **A kill that kills nothing records nothing.** An agent between registry insert and bind has no pty. If the code stamps `killed_by` and then kills nothing, the stamp stays. Every later exit of that pane, a real crash included, then routes `AuditOnly`. Check for a pty first and return an `Err`, not a silent `Ok(())`.
- **No persistence needed.** The routing decision runs on the waiter thread milliseconds after the kill, in the same process. A restart in that window leaves nothing to route. The point of "recorded" is provenance, not longevity.
- **A reaper mode that kills agents with work in flight must prompt.** `IdleTimeout` is demoted only because the reaper takes idle agents: no task, nothing lost. Give a stalled-agent kill its own variant routed to `Prompt`. Do not reuse `IdleTimeout`. This rule is stated in `exit_notice_route`'s doc, where the next variant author will read it.
- **Audit the demoted notice in full**, with the initiator and the complete text. Then "the reader looks it up on demand" is a real path.

### What this does not close

`exit_notice_route` has no caller in product code today. `on_pty_exit` marks the agent dead, keeps the output tail and notifies nobody. Solo panes set `killed_by: None`. Nothing stamps the field. The enum, the field and the pure router are the contract a future notice must go through.

## Agent ids that are minted once and never again (#524)

### Problem

The agent-id counter (`OrchRegistry::seq`) started at 0 on every launch. The first agent of every launch was therefore `solo-1`, whether or not an earlier `solo-1` still had artifacts. Many persisted things are keyed by an agent id: a board `assignee`, audit attribution, channel identity and the default branch or worktree name `agent/<id>`.

Two collisions were observed. A spawn collided with a stale `agent/rev-8` branch after a restart reset the counter (#227). Queue-orphan recovery had to re-key onto the session id because an `agent_id` could point at the wrong live agent after a restart (#523). That recovery stays keyed on the session (`rebinds_to` in `queue.rs`).

### Decision

`mint_agent_seq` is the only way a value leaves the counter. The two mint sites are `solo_prepare` and `solo_adopt`. Under one lock (`agent_seq_persist`) it does three things:

1. Seed the counter once per process from `agent-seq.json`. The seed uses `fetch_max`, so a seed can never move the counter backwards.
2. Increment the counter.
3. Write the new high-water mark with `atomic_write`.

Mints happen at spawn, a few per session, so the lock costs nothing measurable. For the lock rationale, the write-before-return rule, the root placement of the file and the failed-write audit (`agent-seq-persist-failed`), see [durability-and-disk.md](durability-and-disk.md). Lock rank: [lock-order.md](lock-order.md).

Decisions that file does not carry:

- **The counter saturates, it does not wrap.** A stored `high_water` at `u32::MAX` is the one input where the parse-side clamp does not fail safe. A wrap to 0 would reissue from 1 and collide with every live id at once. The release profile has no `overflow-checks`, so the shipped binary would do it silently. The mint uses `saturating_add` under its lock. If the value did not move, it audits `agent-seq-exhausted`. The state is still broken, but it reuses nothing and says so.
- **A launch that mints and then fails keeps its id spent.** The sequence has gaps. Returning an id to the pool is the reuse this closes.
- **`new()` stays free of I/O.** The seed is lazy, at the first mint, so the many registries a test suite builds and never uses do no disk work.

### Residuals

The seed reads only `agent-seq.json`. Three cases can still reuse an id:

- **A failed write and then a restart.** The id was returned and its artifacts exist, but the mark never reached disk. Disk-full is the likely cause (three recorded disk-exhaustion incidents: #134, #320, #488). So this pairing is close to the common failure, not an exotic one. A second source for the seed would cover it: the highest suffix in each group's `agents.json`, taking the maximum of the two. The seed does not do that today.
- **A deleted orchestration root.** Ids restart while `agent/<id>` branches in the human's repository survive. The mark file is the only record of spent ids.
- **A git branch left in the human's repository** is never consulted.

The fully honest model is to treat `agent_id` as ephemeral and key every persisted layer on the session id. The counter narrows the collision; it does not remove the cause.

### Pin the tests so the collision stays visible

A test that pinned "ids repeat after a restart" would hide the regression it was written to catch. With colliding ids, an id-keyed rebind matches by coincidence and still passes. Assert that ids differ across a restart. Then an id-keyed rebind returns nothing and the recovery assertion fails at once. `id_suffix` in `src-tauri/tests/orchestration/registry.rs` re-derives the numeric tail without importing mint code, so an expectation does not move with the code it checks.
