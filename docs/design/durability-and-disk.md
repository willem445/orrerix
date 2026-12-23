# Design: durable writes + disk hygiene

Status: implemented (issues #133, #134, #240); the #134 shared build cache
described below was **removed** by #263 — see that section for why.

## Problem

On 2026-07-07 a live multi-agent session ran the machine's `C:` drive to **0 bytes
free**. Two independent failures fell out of that one condition:

1. **The task board was destroyed.** An `upsert_task` persisted the board with
   `fs::write(tasks.json, …)`, which *truncates then writes*. The write failed
   partway with os error 112 ("not enough space on the disk"), so the previous
   good contents were already gone: `list_tasks` came back `[]` and every
   existing task id read as `unknown task`. All 13 live tasks and their note
   threads were lost. A failed write was **destructive** instead of a no-op.
2. **The disk filled in the first place** because every agent git-worktree that
   runs `cargo check`/`cargo test` grows its own cargo `target/` cache at
   5–7 GB each. A day of agent work left ~10 worktrees ≈ 50 GB of
   duplicate build caches, with nothing bounding or reclaiming them.

This note covers the fix for the first: make durable writes atomic (#133). A
shared build cache once addressed the second, but it corrupted concurrent
builds and special-cased cargo, so it was removed (#263).

## Part 1 — atomic durable writes (#133)

### The pattern

`atomic_write(path, bytes)` in `crates/loomux-engine/src/fsatomic.rs` (re-exported as
`orchestration::atomic_write`, which is what every call site spells) replaces a file durably:

1. Write the new contents to a **same-directory** temp sibling
   (`.<name>.<pid>.<seq>.tmp`).
2. `sync_all()` the temp so its data blocks reach disk before it is linked into
   place — this is the exact guard against the disk-full failure mode, where a
   rename could otherwise expose a metadata-only file whose bytes never landed.
3. `fs::rename` the temp over the destination. On Windows this maps to
   `MoveFileExW` with `REPLACE_EXISTING`, which atomically replaces the target
   on the **same volume** (hence the same-directory temp — a cross-volume move
   is a non-atomic copy). A crash or failure at any point leaves the previous
   good file intact; at worst an orphaned `.tmp` sibling is left behind, never a
   truncated destination.

If the rename fails (the destination is momentarily locked — antivirus, an open
reader), it falls back to a direct write so the update isn't silently lost, and
keeps the temp on failure for manual recovery.

### getrandom constraint

The temp name must be unique per write, but the Windows-10 baseline can't load
the `ProcessPrng` that `tempfile`/`uuid`/`rand` pull in (see the Cargo.toml
note). So the name is deterministic: `pid` + a process-monotonic `AtomicU64`
counter. Uniqueness is what matters (two concurrent writers to one file must not
share a scratch path), not unpredictability — and an atomic counter delivers
that without a getrandom crate.

### Audit of every durable write in the group dir

| File | Writer | Lock while writing | Change |
| --- | --- | --- | --- |
| `tasks.json` | `write_tasks` | `tasks_lock` (all callers) | → `atomic_write` |
| `agents.json` | `persist_agent_record` | `tasks_lock` | → `atomic_write` |
| `usage.json` | `upsert_usage_snapshot` | `tasks_lock` (its own `usage_lock` since #743) | already atomic; refactored onto the shared helper. Written whole, and since #3677 only when a session is first seen or a row settles — see [usage-store.md](usage-store.md) |
| `usage-live.json` (#3677) | `merge_usage_snapshots`, on a tick where a row changed | `usage_lock` | `atomic_write`. The rows that moved since `usage.json` was last written; replaced whole each time, so it is a snapshot, not a journal |
| `queue.json` | `persist_queues` (#468) | `queue_persist`, held across read-then-write | `atomic_write`. **Snapshot, not journal** — see below |
| `queue-orphans-archive.jsonl` (#547) | `archive_staged_overflow` (append), `readmit_archived` (rewrite) | `queue_persist`, held across both | **append-only** for the roll (`append_durable` — one `write_all`, then `sync_all`); `atomic_write` for the rewrite that removes a re-admitted entry. See below |
| `audit.jsonl` | `append_audit` | `AUDIT_LOCK` (#240) | **append-only** — a failed append can't truncate prior lines, so `atomic_write` is the wrong tool. Its own atomicity problem, and its own fix: see Part 1b |
| `configs/<id>.json`, attachments | derived/one-shot | — | not mutable durable state — regenerated or uniquely named, so a failed write is retryable, not destructive; left as plain `fs::write` |
| `agent-seq.json` (#524) | `mint_agent_seq` | `agent_seq_persist`, held across seed-then-mint-then-write | `atomic_write`. **At the orchestration ROOT, not in a group dir** — see below |

`tabs.json` / `uistate.rs` (project tabs) already writes atomically (temp +
rename) and needs nothing.

**One precision about `atomic_write`'s contract, since this document is where
people come to rely on it** (#523 review): the temp + fsync + rename path is
crash-safe as described, but the *fallback* taken when the rename fails (the
destination is briefly locked — antivirus, an open reader) is a plain in-place
`fs::write`, which truncates before it writes. A crash inside that narrow
fallback window can therefore still leave a truncated destination. It is the
rare branch of a rare branch, and every reader of these files degrades
gracefully on an unparseable one (`tasks.json` to an empty value, for
example), but "never a
truncated file" is an overstatement of what the helper guarantees — it is
"never a truncated file on the rename path", which is the path essentially
every write takes.

`queue.json` (#468, added later) is the delivery queue's durable copy, and it is
the one file in this table where the append-vs-replace choice was genuinely
open: it records pending work, and the obvious shape for "what is pending" is a
journal of queue events like `audit.jsonl`'s. It is a **whole-file snapshot**
instead. A journal would need replay logic to reconstruct current state,
compaction to stay bounded, and would leave a half-replayed queue reachable if a
record were lost; a pane's queue is capped at 8 entries, so the whole file is a
few KB and `atomic_write` costs nothing to rewrite per mutation. Its writer lock
is held across *read-then-write* (not just the write) so a stale snapshot can
never land after a fresh one — an ordering hazard a queue cannot tolerate.
Lock order is
`queue_persist` → `queues`, and the write happens with no queue lock held: file
I/O inside that critical section would stall every delivery in the registry.

`queue-orphans-archive.jsonl` (#547) is the one file here that is **both**
shapes, and each half is chosen for the failure it must not have. It holds
staged orphans that have rolled off `queue.json` so the per-admission fsync
stops growing with the age of the install. The roll is an **append** — `append_durable`, one `write_all` then
`sync_all` — because these records are the only remaining copy of payloads
just removed from the snapshot, so the file must be at least as durable as
what it took them out of, and an append cannot truncate the records already
in it. Removing a record (a re-admitted entry) is the one operation an append
cannot express, and it is a whole-file **replace** through `atomic_write` for
`tasks.json`'s reason: a truncating in-place rewrite of this file would be a
disk-full path that eats every other orphan in it. Both halves are taken under
`queue_persist`, the same lock `queue.json` is written under, because the two
files are one store: an entry is being moved between them and the pair must
never be observed with it in neither. The ordering that guarantees that —
append before remove, in both directions — is why the worst crash outcome here
is a duplicate record, which `queue::parse_archive` dedupes on delivery id.

**The replace half carries every line it did not set out to remove, verbatim**
(#547 review B1). It is built from the file's raw lines (`queue::scan_archive`),
not from parsed records: parsing is used only to test whether a line is the
record being removed, so a record written by a build with a newer per-line `v`
— or a line torn by the very disk-full failure this document is about — is
written back byte for byte instead of being dropped for being unreadable. This
is the property that makes the pair safe to describe as one store. A
whole-file replace rebuilt from what the writer could parse is a *lossy*
replace, and a lossy replace of the file holding the only copy of a payload is
the #133 failure with extra steps: it does not truncate the file, it truncates
the set.

`agent-seq.json` (#524) is the one entry in this table that is **not** in a
group dir, and that placement is the design decision rather than an oversight.
The counter it protects is registry-global — one `seq` mints `solo-3` in one group
and `solo-4` in the next — so a per-group copy would need a max-across-every-group
read before the first mint and would still lose the mark whenever a group dir is
swept, while the artifacts keyed by the ids it handed out (a board `assignee`, an
audit row) do not go with it. A plain file at the root is invisible to the
group-directory scans, which skip any entry without a `group.json` and filter on
`is_dir()`.

Its lock is held across seed → mint → write for the same reason `queue_persist`
is held across read-then-write: persisting outside the critical section lets two
concurrent mints write out of order and leave the file *below* an id already
handed out, which is precisely the reuse the file exists to prevent. The write
also lands **before** the id is returned to the caller, so a crash mid-spawn
cannot leave an artifact without its mark.

A failed write is audited (`agent-seq-persist-failed`) and not propagated —
`persist_queues`' rule, for `persist_queues`' reason — so the id is handed out
anyway and the file is left *behind* what has been issued. The seed reads only
this file, so that window is the narrow residual of a disk-full failure. Failing
the launch instead would turn a durability degradation into an outage.

## Part 1b — atomic appends (#240)

The #133 audit above was right that an append can't truncate what came before,
and wrong to stop there. **Replaces and appends fail differently, so they need
different fixes**, and the append path had no fix at all:

- A **replace** is destructive on failure — a partial `fs::write` leaves a
  truncated file. Cure: temp + fsync + rename (`atomic_write`).
- An **append** is destructive on *concurrency* — `O_APPEND` (and Windows'
  `FILE_APPEND_DATA`) atomically positions each write at the current end of
  file, but that guarantee is **per write syscall**, not per logical record. A
  record emitted as many small writes is a record another writer can be
  scheduled into the middle of. Cure: one write syscall per record, plus a lock
  so appends and rotation don't race.

`append_audit` was emitting `writeln!(f, "{line}")` where `line` is a
`serde_json::Value`: `Display` walks the JSON tree and writes it out token by
token. Concurrent auditors — a mass `agent-exit` at group shutdown, background
delivery threads — therefore spliced each other **character by character**. A
real group's log (`sempkg-74fe4043`) held 20 lines like
`{{""actionaction""::""agent-exitagent-exit""`. The corruption was invisible
because `parse_audit_lines` skipped unparseable lines in silence; a torn log
just read as a slightly shorter timeline.

The fix has two parts:

1. **One buffer, one `write_all`.** The record and its `\n` are serialized up
   front and handed to the OS in a single call. This alone is what makes a record
   atomic against *any* appender, in this process or another.

   Stated precisely, because the whole argument rests on it: `write_all` *loops*
   on a short write, and each iteration would be its own append — so this is one
   write syscall **in practice**, not by contract. Regular-file writes of a
   record-sized buffer on our baselines (Windows, Linux) are issued as one write
   and return complete or fail; short writes are pipe/socket/`ENOSPC` behavior.
   Worth restating rather than claiming a guarantee the API doesn't make — audit
   records can be large, since full prompt texts land here.
2. **`AUDIT_LOCK`** — a process-wide `std::sync::Mutex<()>` (no new deps, no
   getrandom) held across `rotate_audit_if_needed` + the append, as one unit. It
   buys two things a single write can't: no thread holds an append handle across
   another thread's rotation rename, and two threads can't both act on a
   past-the-cap size check and *both* rename — the second would move the fresh,
   nearly-empty log over `audit.1.jsonl` and discard the 8 MB generation the
   first just retained. The lock is cheap by construction: an audit record is a
   few hundred bytes written every few seconds, and the lock is held only for
   the open+write, never across other work. `lock_safe` (obs::LockExt)
   keeps a poisoned lock from turning best-effort auditing into a panic cascade.

   The two halves of the fix protect *different* failures, and each is verified
   by a test that goes red without it. This matters: the single `write_all` alone
   makes the corruption tests pass, so without a dedicated reproducer the lock
   would ship on argument only. The check-to-rename window is a few instructions
   wide, so `set_rotate_check_pause_for_test` (a thread-local, zero in production,
   read only when a rollover actually fires) widens it on demand and lets
   `concurrent_rotations_keep_the_retained_generation` force the double-rename.
   With the lock removed but `write_all` kept, that test loses **all 50** seeded
   records, 6 runs out of 6.
**The rotation/append handle race is accepted, not fixed.** A writer in another process can open the
log a moment before a rename and write through that handle afterwards; the
handle keeps pointing at the same file, so the line lands at the tail of
`audit.1.jsonl` instead of the fresh `audit.jsonl`. It is never lost — the
viewer (`audit_log`) reads the rotated generation
first — only its position in the timeline shifts, and only for a record that
raced an 8 MB rollover. Closing that would need cross-process locking for no
real gain.

**Silence was half the bug.** `parse_audit_lines_counted` now reports how many
non-blank lines failed to parse, and `audit_log` breadcrumbs a non-zero count
(`audit-lines-unreadable group=… skipped=…`) — once per *change*, because the
viewer re-polls in follow mode and every log written before this fix keeps its
torn lines forever. Unreadable lines are still skipped
— a torn log must not blank the viewer — but they are no longer skipped
*quietly*. `obs::breadcrumb_in` had the identical multi-write defect (its doc
already claimed "one `O_APPEND` write, atomic per line"); it now builds the line
and writes it once.

## Part 2 — disk hygiene (#134, shared cache removed by #263)

### Shared worktree build cache — removed (#263)

`#134` added a mechanism that pointed `CARGO_TARGET_DIR` at
`<main-repo-root>/.loomux-target` for any pane whose cwd was a **linked git
worktree**, so worktrees would share one build cache instead of each growing
its own 5–7 GB `target/`. The injection lived in `pty.rs::apply_pane_env`, with
worktree-ness detected purely from the filesystem (a linked worktree's `.git`
is a *file* whose `commondir` resolves to the main repo's `.git`) and
`LOOMUX_NO_SHARED_TARGET` as a one-env-var rollback.

**Removed entirely in #263**, for two independent reasons:

1. **Concurrency corruption, not just contention.** The design doc originally
   accepted that concurrent `cargo` invocations against one target dir would
   *serialize* on cargo's target-dir lock. Live use proved a worse failure
   mode: concurrent `cargo check` runs from stacked worktrees **collided on
   shared build-script outputs** in `.loomux-target` (os error 32 file lock on
   `OpenConsole.exe`, exit 101) — the shared dir doesn't just make concurrent
   builds wait, it makes them corrupt each other.
2. **Toolchain-specific product code.** `CARGO_TARGET_DIR` is a name only
   cargo recognizes; the whole mechanism silently no-ops for every non-Rust
   repo. loomux's convention is to stay toolchain-agnostic rather than special-
   case one toolchain in product code — see the paused #263 investigation
   comment on the issue for the fuller alternatives analysis (a generic
   cache-budget engine, measure-and-warn, orphaned-scratch-dir cleanup) that a
   future design review can pick back up if disk pressure returns.

Per-worktree `target/` dirs (the pre-#134, and now current, default) are the
correct behavior going forward. Disk usage is the operator's trade to manage —
via a repo- or machine-level cleanup cron, an operator-set `CARGO_TARGET_DIR`
pointed at a self-managed location (still respected, never overridden by
loomux), or simply accepting the per-worktree cost. The 42–52 GB
`.loomux-target` directory from the #263 incident is orphaned by this removal
and safe to delete by hand; loomux does not delete it automatically.

## Tests

- `worktree_pane_env_never_injects_cargo_target_dir` (#263): a fixture linked-
  worktree tree, spawned through `apply_pane_env`, must carry no
  loomux-computed `CARGO_TARGET_DIR`; an operator-set value passes through
  untouched.
