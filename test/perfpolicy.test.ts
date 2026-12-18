// The frontend half of #743's enforcement — **E2** in `docs/design/performance.md`.
//
// THE INVARIANTS. Two of the six in that note are properties of frontend code
// that no unit test of any single module can see:
//
//   INV-3 (§3) — every backend event stream the webview subscribes to is
//   bounded *before* the webview pays for it, because a Tauri emit is a
//   per-event JS compilation on the one thread that also services input and
//   paint (§1). A stream whose rate is set by an external producer is bounded
//   backend-side by P2 (coalesce per frame) or handler-side by P5 (rAF
//   dirty-flag) — §2.
//
//   INV-4 (§3) — every fixed-cadence timer declares itself: its real cadence,
//   and what it does when nobody is looking at the window.
//
// Both are properties of the SET of listeners and timers, not of any one of
// them, so the only honest way to pin them is to enumerate: scan `src/*.ts`
// for the two call shapes and require every hit to appear in a manifest that
// states its rate class and its bound. `src-tauri/tests/perf_dispatch.rs`
// (E1) is the same idea on the command surface — scan plus a test-side
// manifest — and the two are meant to read as one mechanism.
//
// WHY A MANIFEST AND NOT A LINT. The property is not "no unbounded streams
// exist" — several do today, enumerated in #743's census (plan parts 2b) and
// owned by later slices. The property is that **an unbounded one cannot be
// added silently**: a new `listen()` or `setInterval()` fails this test until
// somebody writes down what bounds it, and that sentence is a review-visible
// diff. The debt rows are the census made executable; deleting one is the
// roadmap, adding one has to argue itself.
//
// HOW TODAY'S GAPS ARE RECORDED. §3's vocabulary is
// `gated | component-scoped | argued(reason)` for timers and
// `backend-coalesced | rAF-gated | throttled | argued-none(reason)` for
// streams — there is no "unbounded" value, deliberately. A row that has no
// gate today says so in its `reason` and names the slice that owns closing it
// in `debt`, exactly as E1's `debt` class does for sync commands. So `argued`
// here means "argued in the reason field", which for a debt row is the
// argument that it is known, bounded in blast radius, and owned — not that it
// is fine. The test enforces the difference: a producer-rate stream may not
// declare `argued-none` without an owning issue (below).
//
// WHAT THIS IS NOT. A source scan cannot prove a declared bound actually
// bounds anything at runtime — it checks that the claim exists, is one of the
// legal shapes, and still points at real code (an `rAF-gated` row's cite must
// contain a `requestAnimationFrame`). The residue is carried by review, the
// same stated bound E1 accepts for call chains (§3). It reads every `.ts`
// under `src/` at any depth, but a listener registered from Rust-side
// generated code, or with an event name that is not a literal, is not
// something it can name — so it refuses to pass over one instead, by counting
// call sites and requiring the count to match what it extracted.
//
// The one shape it cannot see at all is a **self-rescheduling `setTimeout`** —
// a `tick()` that ends by scheduling itself is a fixed-cadence poll wearing a
// different call, and nothing here would ask it to declare a cadence. This
// test does not go looking for them (deciding which of `src/`'s ~30
// `setTimeout` uses are one-shots is a reading job, not a regex), so INV-4
// names `setInterval` on purpose and the reviewer rule is the residue: a new
// recurring poll is written as `setInterval` and declared here, or its shape
// is argued in the PR that introduces it.
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { AUDIT_READ_MAX_AGE_MS } from "../src/auditstore.ts";

// ---------- the manifests ----------

/** What sets the event's rate — the thing INV-3 actually cares about. */
type RateClass =
  /** Rate set by an external producer: child output, a filesystem walk, agent
   *  activity. The class INV-3 exists for. */
  | "producer"
  /** A fixed backend tick. The rate is a constant somebody chose. */
  | "cadenced"
  /** At most a few per pane/request lifetime. */
  | "lifecycle"
  /** One per human gesture. */
  | "gesture";

/** How the stream is bounded before the webview pays — `performance.md` §3
 *  INV-3's vocabulary, no additions. */
type Bound = "backend-coalesced" | "rAF-gated" | "throttled" | "argued-none";

interface StreamRow {
  event: string;
  rate: RateClass;
  bound: Bound;
  /** Repo-relative file that implements or argues the bound. Must exist; for
   *  `rAF-gated` it must actually contain the rAF gate. */
  cite: string;
  /** The argument, in a sentence. For a debt row: what the cost is today. */
  reason: string;
  /** Owning issue/slice when this row is a declared gap, else `null`. */
  debt: string | null;
}

/** Every `listen()` in `src/*.ts`, keyed by event name. Seeded from the #743
 *  census (plan part 2b, comment 5162018391) and kept at today's truth, never
 *  at the target state. Its four debt rows were the census's four unbounded
 *  streams; S5 bounded them, so each now names the mechanism that does it and
 *  a `debt` here means a gap that is still open. */
const STREAMS: StreamRow[] = [
  {
    event: "pty-output",
    rate: "producer",
    bound: "backend-coalesced",
    cite: "src-tauri/src/ptyout.rs",
    reason:
      "The app's only per-chunk producer flood, and now its best-covered stream: P2 bounds it " +
      "backend-side to <=1 event per pane per 16 ms with a 64 KiB batch cap and a leading edge " +
      "(#714), and unfocused panes are throttled again handler-side by panethrottle.ts (#720/#733). " +
      "That handler-side throttle is OFF while the document is hidden (#813): its saving is " +
      "render passes, and a hidden page schedules none (RenderDebouncer is rAF-driven), while " +
      "the deferral's own setTimeout is clamped by the hidden page and sits in front of xterm's " +
      "query auto-replies — the one path out of the terminal that is not display.",
    debt: null,
  },
  {
    event: "pty-exit",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src/main.ts",
    reason:
      "At most one per pane lifetime, emitted by the waiter thread. The handler's O(panes) scan " +
      "and teardown run once per exit, so there is no rate to bound.",
    debt: null,
  },
  {
    event: "git-changed",
    rate: "cadenced",
    bound: "throttled",
    cite: "src/refreshthrottle.ts",
    reason:
      "The emit itself is a first bound: gitwatch polls at 1 s and emits only when the signature " +
      "changed, so <=1/s per watched pane. Both halves of the pane's reaction — the git view's " +
      "refresh and the header's dir_info read, which used to ride every event ungated (#743 S5) " +
      "— then run the same leading-edge REPO_SIGNAL_WINDOW_MS (500 ms) policy, each in its own " +
      "window (the view's advances only while it is visible), so each is <=1 pass per window. " +
      "dir_info's own sync dispatch is E1's row to close, not this one's.",
    debt: null,
  },
  {
    event: "system-metrics",
    rate: "cadenced",
    bound: "argued-none",
    cite: "src/statusbar.ts",
    reason:
      "A fixed 2 s backend sampler (metrics.rs) with a constant per-event cost of four DOM " +
      "writes and no fan-out over panes or tabs. Bounding a 0.5 Hz stream buys nothing.",
    debt: null,
  },
  {
    event: "models-detected",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src-tauri/src/modelwire.rs",
    reason:
      "The startup model sweep (#1020), which runs ONCE per app run and emits at most one event " +
      "per CLI that has a PROTOCOLS row — one today (claude), four if every SUPPORTED_CLIS entry " +
      "ever gained one. There is no rate to bound: the producer is a single sequential pass that " +
      "then exits. The per-event cost is bounded on the other side too — `acceptReport` drops a " +
      "report that changed nothing before any listener is called, so an empty sweep result " +
      "repaints nothing at all.",
    debt: null,
  },
  {
    event: "ft-files",
    rate: "producer",
    bound: "rAF-gated",
    cite: "src/fileexplorer.ts",
    reason:
      "P5, and the frontend precedent the other batch streams are meant to copy: the batch sets " +
      "a dirty flag and schedules one requestAnimationFrame render, so a walk emitting hundreds " +
      "of batches costs one render per frame.",
    debt: null,
  },
  {
    event: "ft-search",
    rate: "producer",
    bound: "rAF-gated",
    cite: "src/fileedit.ts",
    reason:
      "P5 via scheduleRender(): the fold-and-tree-update per batch is deferred to one rAF render " +
      "regardless of how fast the search walk streams.",
    debt: null,
  },
  {
    event: "orch-pane-event",
    rate: "producer",
    bound: "rAF-gated",
    cite: "src/structuredpane.ts",
    reason:
      "The structured pane's event stream (#2891, harness-adapters.md §5.6). Bounded TWICE, " +
      "and the second bound is the one that matters here: the backend coalescer coalesces the " +
      "same 16 ms / 64 KiB way it does for pty-output — it is the same sink, and it does not " +
      "know what it is coalescing — while the handler does no DOM work at all. It hands the " +
      "batch to that agent's view in O(1) through a registry (never a scan over every pane in " +
      "every tab, which at up to 60 batches/s per pane would be O(panes²) per second), the " +
      "view folds it into its pure projection and sets a dirty flag, and ONE " +
      "requestAnimationFrame renders whatever arrived in that frame. That is P5, the same " +
      "gate ft-files established. The frame itself does every write before every read, so a " +
      "burst costs one forced layout rather than one per row — the O(n²) follow-the-live-end " +
      "defect the S0 mock's storm fixture found (its DESIGN.md §7, PR #2945 — the mock " +
      "tree was removed by #3315).",
    debt: null,
  },
  {
    event: "fm-hash",
    rate: "producer",
    bound: "rAF-gated",
    cite: "src/framegate.ts",
    reason:
      "P5, the same gate ft-files uses, as a module: the backend emits one batch per 8 files " +
      "hashed and each paint is a querySelectorAll over every visible row, so the batches set a " +
      "dirty flag and one requestAnimationFrame repaints the column at most once per frame " +
      "(#743 S5). The run's final batch paints straight through — nothing left to coalesce.",
    debt: null,
  },
  {
    event: "remote-xfer",
    rate: "cadenced",
    bound: "backend-coalesced",
    cite: "src-tauri/src/remotexfer.rs",
    reason:
      "The progress of a file transfer job (#3962). The runner emits one event when it starts, " +
      "one per change of the numbers and at most one per EMIT_GAP (150 ms) per job, and one at " +
      "the end, so a job costs a few events a second however fast sftp echoes. The handler is " +
      "O(jobs on screen), at most a dozen ended rows plus the running ones, and updates the text " +
      "and the width of one row. A human starts a job with one gesture.",
    debt: null,
  },
  {
    event: "fm-delete",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src/filemgr.ts",
    reason:
      "At most one delete operation is in flight at a time and each event updates one row; the " +
      "rate is a human's delete gesture, not a producer.",
    debt: null,
  },
  {
    event: "orch-spawn-request",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src/orchestration.ts",
    reason:
      "One per spawn request an orchestrator issues — a lifecycle event, not a stream. The " +
      "handler's pane-opening work is proportional to one agent.",
    debt: null,
  },
  {
    event: "orch-spawn-cancelled",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src/orchestration.ts",
    reason:
      "One per cancelled spawn. The handler's O(panes) sweep for a zombie pane is acceptable at " +
      "that rate; it cannot be driven faster than spawns are requested.",
    debt: null,
  },
  {
    event: "orch-focus",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src/orchestration.ts",
    reason:
      "One per focus request (an orchestrator or human action). Tab switch plus pane focus, once.",
    debt: null,
  },
  {
    event: "orch-fork-solo-request",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src-tauri/src/orchestration/registry/solo.rs",
    reason:
      "One per lead `fork_session` on its own pane (#3318 F2), and each one is admitted through " +
      "the group's spawn-rate backstop (`request_solo_fork` → `check_and_record_spawn`) before it " +
      "is emitted, so a runaway lead is bounded by `max_spawns_per_hour` like any spawn. The " +
      "handler is one O(panes) sweep to find the lead's pane, then the ordinary fork gesture.",
    debt: null,
  },
  {
    event: "orch-session-learned",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src/orchestration.ts",
    reason:
      "At most ONE per pane, ever (#1563): `associate_session` binds an id only while the " +
      "roster record has none, so the second and every later discovery for a pane is refused " +
      "backend-side and emits nothing. The handler is an O(panes) sweep across tabs plus one " +
      "`persistLayout()`, which itself dedups on the encoded snapshot — the same shape and the " +
      "same cost as orch-spawn-cancelled's sweep, and it can run at most once per agent.",
    debt: null,
  },
  {
    event: "orch-rename",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src/orchestration.ts",
    reason:
      "One per rename, which is idempotent and touches a single pane's title. Renames are " +
      "gesture- and lifecycle-driven, never producer-driven.",
    debt: null,
  },
  {
    event: "orch-attention",
    rate: "cadenced",
    bound: "argued-none",
    cite: "src/attentiongate.ts",
    reason:
      "A 3 s backend tick, so the rate is a constant; what needed bounding was the per-tick work, " +
      "an O(panes x tabs) re-badge paid whether or not anything moved. The handler now compares " +
      "the payload AND the pane population against the last applied pass and returns before " +
      "touching a pane when neither changed (#743 S5). Not one of INV-3's three named mechanisms " +
      "— a diff is not a coalescer — so it is argued here rather than mislabelled as one.",
    debt: null,
  },
  {
    event: "orch-delivery-held",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src/orchestration.ts",
    reason:
      "One per hold event, touching the one pane that is held. Holds are driven by delivery " +
      "attempts, not by a producer's output rate.",
    debt: null,
  },
  {
    event: "orch-delivery-held-cleared",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src/orchestration.ts",
    reason:
      "The release half of orch-delivery-held: at most one per hold, and it clears one pane's " +
      "badge.",
    debt: null,
  },
  {
    event: "orch-queue-depth",
    rate: "cadenced",
    bound: "argued-none",
    cite: "src-tauri/src/orchestration/registry/idle.rs",
    reason:
      "The delivery-queue depth badge (#814), pushed from the same 3 s attention tick as " +
      "orch-attention because the age it shows must keep growing and the frontend has no clock " +
      "(adding one would be a TIMERS row, not a free lunch). Bounded backend-side by a skip, not " +
      "by a coalescer: queue_depth_push emits nothing when the set is identical to the last one " +
      "pushed, and the wait it carries is coarsened to what the badge can render differently " +
      "(coarsen_waiting_ms — 1 s under a minute, 1 min above), so an app with nothing queued emits " +
      "zero events and a pane stuck for an hour costs ~1/min rather than 1/tick. The skip is itself " +
      "bounded (INV-6): a non-empty set is re-pushed every QUEUE_DEPTH_REPUSH_MS (30 s) because the " +
      "suppression's signal is a memory of an emit, not an acknowledgement — a reloaded webview, a " +
      "lost emit, or a pane restored/spawned after the last push would otherwise wear no badge on " +
      "exactly the stalled pane whose reading never changes, so that window is also this stream's " +
      "worst-case latency for a newly-appeared pane. Not " +
      "one of INV-3's three named mechanisms — a skip is not a coalescer — so it is argued here, " +
      "the same way orch-attention's diff is.",
    debt: null,
  },
  {
    event: "orch-mailbox-changed",
    rate: "producer",
    bound: "argued-none",
    cite: "src-tauri/src/orchestration/registry/managermail.rs",
    reason:
      "The manager pane's unread-mail chip (#1161 M5). Emitted from write_mailbox — the single " +
      "mutation point — so its rate is set by an agent, not by a clock: the orchestrator's " +
      "message_manager posts and the manager's own check_mail read.\n\n" +
      "WHAT ACTUALLY BOUNDS IT, since it is not one of the four names above: a REFUSAL CAP, " +
      "enforced by the WRITER's own entry point. `OrchRegistry::post_to_manager` reads the " +
      "mailbox under its lock and returns an Err — audited `mail-reject`, reason `unread-cap` — " +
      "once mailbox::UNREAD_MAX (32) rows are unread, and it never evicts a row to make space. So " +
      "an orchestrator cannot drive this stream past 32 emits without the manager CONSUMING, and " +
      "the manager consumes only when its human speaks to it. The budget is ~32 emits per human " +
      "turn, per group, and it is zero for the overwhelming majority of groups, which declare no " +
      "manager and so never write the file at all.\n\n" +
      "WHY `argued-none` RATHER THAN ONE OF THE OTHER THREE — this is the nearest existing term, " +
      "not the right one, and each alternative is rejected for a reason rather than by " +
      "elimination. `backend-coalesced` would be a FALSE claim: there is no coalescer, and every " +
      "write genuinely changes the count, so a skip-if-unchanged would never fire. `throttled` is " +
      "false the same way and this test would catch it (the cite carries no throttle). " +
      "`rAF-gated` is not the shape at all — the handler is a chip update, not a render loop. " +
      "That leaves `argued-none`, whose own doc reads as \"no gate today, owned as debt\", which " +
      "undersells a hard cap. The row is therefore an ARGUED POSITION, not a shrug: the honest " +
      "label would be a fifth term, and inventing one HERE would widen a closed vocabulary " +
      "mid-PR, which this test's own BOUNDS refusal says is a design-note change first. The gap " +
      "is filed as #1511 to be decided on its own.\n\n" +
      "COST OF ONE EMIT: a filter over live panes plus one idempotent text write on at most one " +
      "of them (MANAGER_MAX is 1) — the shared render path returns early on an unchanged count, " +
      "so a re-push costs the scan and nothing else. No view refresh and no refetch hangs off " +
      "this stream, so INV-4's visibility question does not arise for it: a chip on a pane nobody " +
      "is looking at is a DOM write already paid for.",
    debt: "#1511 owns the VOCABULARY gap (INV-3 has no term for a refusal cap). #1161 owns the " +
      "BOUND: if the mailbox ever gains a writer that is not turn-bound, the cap stops being the " +
      "bound and this row needs a real mechanism rather than a better word.",
  },
  {
    event: "orch-group-ended",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src/orchestration.ts",
    reason:
      "Once per group teardown. A group ends far less often than it is polled, and the handler " +
      "runs one sweep.",
    debt: null,
  },
  {
    event: "orch-quick-changed",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src/orchestration.ts",
    reason:
      "One per arc of a quick run that the backend takes on its own account (#3723): a described " +
      "run's task beginning or finishing, a hold. A run takes a handful of arcs per task and each " +
      "is caused by an agent's tool call or a human's verb, so there is no producer rate to " +
      "bound. The handler drops the event for a run this window does not show, and otherwise " +
      "makes one status read — the read the poll would have made, which this event exists to " +
      "replace for an idle run that is deliberately not polled.",
    debt: null,
  },
  {
    event: "orch-channel",
    rate: "gesture",
    bound: "argued-none",
    cite: "src/orchestration.ts",
    reason:
      "Emitted per channel mutation, which is human-gesture-bound (connect/disconnect), so the " +
      "handler's O(panes x tabs) scan plus tab-bar refresh is paid at gesture rate. No defensive " +
      "batching: if channels ever become agent-driven this row's rate class changes and so must " +
      "its bound.",
    debt: null,
  },
  {
    event: "orch-questions-changed",
    rate: "producer",
    bound: "throttled",
    cite: "src/refreshgate.ts",
    reason:
      "Emitted on every questions.json write — an ask, an answer, a withdraw, a prune — so " +
      "its rate is set by the orchestrator, not by a clock. Both the NEEDS-YOU panel and the " +
      "task board (#1091 slice G's board-marker chip) refresh through their OWN " +
      "CoalescingRefresh (#743 S5): single-flight with a trailing-edge merge, so a burst costs " +
      "each open view the refetch already in flight plus exactly one more, and the trailing " +
      "run reads the final registry. Each view already shares that same gate with its own " +
      "orch-tasks-changed listener (below), so a simultaneous burst on both streams still " +
      "coalesces to one refresh per view, not two. Both views are ALSO panel-gated as of " +
      "#1318 (src/wakegate.ts): a board or panel whose PANEL IS CLOSED drops the wake outright " +
      "rather than coalescing it, and show() refreshes unconditionally so nothing is lost by " +
      "dropping it. One left OPEN behind a background tab or a minimized pane still pays — #1465.",
    debt: null,
  },
  {
    event: "todo-changed",
    rate: "producer",
    bound: "throttled",
    cite: "src/refreshgate.ts",
    reason:
      "Emitted on every successful write to todo.json, from EITHER writer — the pane's own " +
      "todo_apply and an agent's through the #3263 S2 MCP tools — so its rate is set by a human " +
      "typing and by agents, not by a clock. #3263 S4 shipped the consumer this row was waiting " +
      "for: TodoPaneView is the only listener and it refreshes through a CoalescingRefresh " +
      "(#743 S5) exactly as the board does with orch-tasks-changed — single-flight with a " +
      "trailing-edge merge, so an agent's burst costs the refetch already in flight plus " +
      "exactly one more, and the trailing run reads the final store. It is ALSO visibility-" +
      "gated the way #1318 gates the board: a HIDDEN pane drops the wake outright rather than " +
      "coalescing it, and show() re-reads unconditionally so nothing is lost by dropping it. " +
      "A pane left open behind a background tab still pays, which is #1465's open case here too. " +
      "TWO BOUNDS THIS ROW DOES NOT CLAIM, stated so it is not read as more than it is " +
      "(#3293 review round 2, finding 3 and premortem 2). (a) The bound is on FREQUENCY, not " +
      "on SIZE: every refresh reads the WHOLE store over IPC and decodes it, and ROW_BUDGET " +
      "(src/todoview.ts) bounds what is BUILT, not what is read — at the engine's own caps " +
      "(ITEMS_MAX 5000 x NOTES_MAX 20000 chars, crates/loomux-engine/src/todo.rs) a maximal " +
      "store is a large parse on the webview thread per burst per open pane. Real stores are " +
      "nowhere near it and nothing here measures the per-refresh cost; a delta-read is a later " +
      "slice's argument to make with figures. (b) The event's scope field is DISCARDED: a " +
      "write to the global list wakes a workspace-scoped pane and vice versa. Filtering on it " +
      "is not a one-liner — the payload names a workspace KEY and the frontend may never name " +
      "one (docs/design/todo-pane.md), so it would have to go through TodoSnapshot.workspaces, " +
      "which is the key-to-root map that exists for it.",
    debt: null,
  },
  {
    event: "orch-needs-you-changed",
    rate: "producer",
    bound: "throttled",
    cite: "src/refreshgate.ts",
    reason:
      "Emitted on every needs-you.json write — a raise, a resolve, a withdraw, the board hook, " +
      "the one-shot migration (#1151) — so its rate is set by agents and the board, not by a " +
      "clock. The NEEDS-YOU panel is the only listener and it refreshes through the SAME " +
      "CoalescingRefresh (#743 S5) its orch-questions-changed and orch-tasks-changed listeners " +
      "already share: single-flight with a trailing-edge merge, so a burst costs the refetch " +
      "already in flight plus exactly one more and the trailing run reads the final registry. " +
      "Sharing the gate is what bounds the worst case here, which is one BOARD write: the " +
      "demo-gate hook lives inside upsert_task, so a status transition emits this AND " +
      "orch-tasks-changed, and an ungated third listener would have doubled a board burst's " +
      "cost for this panel rather than added to it. Clear-completed is deliberately not on this " +
      "stream at all — it writes only the watermark marker, emits nothing, and the panel applies " +
      "the stamp the command returns. As of #1318 the panel is panel-gated too " +
      "(src/wakegate.ts): all three of its streams drop their wake outright while the panel is " +
      "CLOSED, and show() refreshes unconditionally so nothing is lost by dropping them. A panel " +
      "left OPEN behind a background tab or a minimized pane still pays in full — #1465.",
    debt: null,
  },
  {
    event: "orch-tasks-changed",
    rate: "producer",
    bound: "throttled",
    cite: "src/refreshgate.ts",
    reason:
      "Emitted on EVERY write_tasks, which agents drive in bursts. Each open board refreshes " +
      "through CoalescingRefresh: single-flight with a trailing-edge merge, so a burst of N " +
      "writes costs the refetch already in flight plus exactly one more, per view, and the " +
      "trailing one reads the final board so nothing is lost (#743 S5). Self-clocking — its " +
      "window is the duration of a refresh, so a slower backend coalesces harder. " +
      "WHICH boards pay that at all is the second bound (#1318, src/wakegate.ts): 'open' meant " +
      "'ever opened' until the board and the NEEDS-YOU panel got the hide hook every woken view " +
      "owes, so a board whose PANEL IS CLOSED now costs one boolean instead of a refetch plus a " +
      "rebuild that is super-linear in the board. show() refreshes unconditionally, so nothing " +
      "is lost — except that the coalescer's trailing run re-enters itself rather than the view's " +
      "gated refresh(), so a run in flight at the moment of a close lands one more refetch after " +
      "it: one per close, not one per event. CLOSED is the exact word: the gate's probe reads the " +
      "view host's own hidden attribute, so a board left OPEN in a background tab (display:none " +
      "on an ancestor) or in a minimized pane (element detached) still pays in full. That " +
      "residual is #1465's, not this row's.",
    debt: null,
  },
];

/** What the timer does when the window is not being looked at —
 *  `performance.md` §3 INV-4's vocabulary, no additions. */
type VisibilityPolicy =
  /** Explicitly visibility-aware (document.hidden / visibilitychange). */
  | "gated"
  /** Alive only while its component/affordance is open, and cleared on close. */
  | "component-scoped"
  /** Argued in `reason` — including "no gate today, here is the cost and who
   *  owns closing it", in which case `debt` names the owner. */
  | "argued";

interface TimerRow {
  /** `src/<file>.ts@<delay expression as written>` — the cadence is part of
   *  the identity on purpose, so changing 4000 to 1000 is a manifest diff a
   *  reviewer sees rather than a silent 4x. */
  key: string;
  /** The resolved cadence, asserted against the source. */
  cadenceMs: number;
  policy: VisibilityPolicy;
  reason: string;
  debt: string | null;
  /** The field holding this timer's overlap-safety gate (#1602, INV-4's
   *  single-flight sentence) — `null` when this row's overlap safety comes
   *  from a different, out-of-scope mechanism (`AuditStore`'s own in-flight
   *  join for the audit/timeline follows, `main.ts`'s `reconcileInFlight`)
   *  or from carrying no IPC at all (`tabbar.ts`'s synchronous hover
   *  repaint). `null` here is not a claim that a timer is unsafe — only that
   *  this particular check does not cover it; only the two rows #1602
   *  introduced declare one. Two shapes are legal: `SingleFlight`
   *  (src/singleflight.ts — skip, no rerun) for a poll body with no other
   *  caller, and `RefreshGate` (refreshgate.ts — skip + exactly one
   *  trailing rerun, the repo's established mechanism) where the SAME body
   *  is also reachable from a human gesture that must not be silently
   *  dropped (PR #1604 review N4 — `groupview.ts`'s `load()` is also the
   *  refresh button and ~16 post-action reloads). */
  overlapGate: { field: string; className: "SingleFlight" | "RefreshGate" } | null;
}

/** Every `setInterval()` in `src/*.ts`. Seeded from the #743 census (plan part
 *  2b), which found that NOTHING in `src/` had ever read `document.hidden` —
 *  every poll here was component-scoped at best and none of them knew whether
 *  the window was on screen. S6 wired the five that drive IPC or rendering
 *  through `src/pollgate.ts`, so `gated` rows are now the majority and the
 *  gate's own recheck ticker is a row like any other. Kept at today's truth,
 *  never at the target state. */
const TIMERS: TimerRow[] = [
  {
    key: "src/tabbar.ts@4000",
    cadenceMs: 4000,
    policy: "gated",
    reason:
      "App-lifetime tick: armed in the tab strip's constructor and never cleared. Each tick is now " +
      "ONE invoke for the WHOLE strip (orch_strip_view, #1608): it used to loop EVERY group-bound " +
      "tab invoking groupSummary plus groupUsage, so the largest standing IPC cost in the app " +
      "grew with the human's tab count, and every one of those calls took a registry lock. " +
      "The backend now publishes one snapshot on a 1 s cadence and serves this read by pointer " +
      "clone, so the cost is O(1) in tabs and the call cannot park. The PollGate still stops the " +
      "interval outright while the window is hidden (not an early return inside the tick) and " +
      "runs one catch-up poll on the way back (#743 S6). Cadence tiers by tab position were " +
      "considered and rejected in-slice: a background tab's badge is what the strip is FOR.",
    debt: null,
    overlapGate: { field: "statusFlight", className: "SingleFlight" },
  },
  {
    key: "src/tabbar.ts@PREVIEW_REFRESH_MS",
    cadenceMs: 700,
    policy: "gated",
    reason:
      "Alive only while a hover preview is open, and now gated on top of that. Component scope " +
      "looked sufficient — a hover is a pointer on the strip — but nothing synthesizes a " +
      "mouseleave when a window is minimized, so a preview open at that moment kept " +
      "re-serializing up to eight panes every 700 ms. No IPC per tick; the cost is webview-thread " +
      "render work, which is exactly what INV-4 asks a hidden window not to pay.",
    debt: null,
    overlapGate: null,
  },
  {
    key: "src/quickruns.ts@QUICK_POLL_MS",
    cadenceMs: 4000,
    policy: "gated",
    reason:
      "The quick run's status chip (#3679). Wanted only while some run this window shows is in a " +
      "WORKING state: a parked run moves when the human resumes or stops it (which refreshes it " +
      "directly) and a finished one never moves, so QuickRuns.retime() disables the gate the " +
      "moment none is working — a finished task leaves no timer behind. Inside that scope it is " +
      "gated on window visibility through pollgate.ts like every other poll, with one catch-up " +
      "read on the way back. Each tick is ONE orch_quick_status invoke per working run — a read " +
      "of one small file backend-side, no registry map held across it — and a run's hops are " +
      "announced by the panes that open for them, so 4 s only has to keep the chip's words " +
      "honest. One timer serves every run in the window.",
    debt: null,
    overlapGate: { field: "tickFlight", className: "SingleFlight" },
  },
  {
    key: "src/groupview.ts@POLL_MS",
    cadenceMs: 2000,
    policy: "gated",
    reason:
      "Armed by show() and cleared by hide() on every close/eviction path, and gated on window " +
      "visibility inside that scope (#743 S6) — the two are different questions, and a panel left " +
      "open behind a minimized window used to keep paying a ten-invoke Promise.all plus a full " +
      "render every 2 s. The batch is now ONE invoke (orch_group_view, #1608), served from a " +
      "published snapshot by pointer clone rather than by ten commands each taking a registry " +
      "lock; the render is unchanged. The gate's arm keeps the defensive clear-before-arm " +
      "show() used to do.",
    debt: null,
    overlapGate: { field: "loadGate", className: "RefreshGate" },
  },
  {
    key: "src/agyhooklearn.ts@AGY_POLL_MS",
    cadenceMs: 1000,
    policy: "gated",
    reason:
      "Learns one Solo agy pane's conversation id from its hook record (#3919). Armed by a " +
      "PollGate, so it reads only while the window is visible; a hidden window makes no reads, " +
      "and the catch-up read when it comes back is an immediate refresh. Single-flight through " +
      "SingleFlight, so a slow read is not overlapped. It stops when the id is adopted, when the " +
      "pane closes or exits, or after 1800 visible ticks. Only visible ticks count toward its " +
      "30 s notice.",
    debt: null,
    overlapGate: { field: "flight", className: "SingleFlight" },
  },
  {
    key: "src/auditview.ts@FOLLOW_MS",
    cadenceMs: 1500,
    policy: "gated",
    reason:
      "Opt-in: armed only by the follow toggle, cleared by the toggle, by a close/eviction " +
      "(AuditView.hide, #1318) and by dispose(), so it outlives neither the view nor the panel " +
      "being on screen — and gated within that, so an armed follow behind a hidden window " +
      "refetches nothing and re-renders nothing until the window is back, then catches up once " +
      "(#743 S6). Until #1318 the close was the missing one: PollGate pauses this behind a hidden " +
      "WINDOW, and nothing stopped it behind a closed PANEL.",
    debt: null,
    overlapGate: null,
  },
  {
    key: "src/timelineview.ts@FOLLOW_MS",
    cadenceMs: 1500,
    policy: "gated",
    reason:
      "The timeline's follow toggle, same shape and same gate as auditview's: armed on toggle, " +
      "cleared on toggle, on close (hide()) and on dispose, suppressed while the window is " +
      "hidden (#743 S6) — the view that had the close half right first. Its gh " +
      "half is separately self-gated to GH_REFRESH_MS (60 s) in timelinechrome.ts, so a tick is " +
      "at most one orch_audit refetch, not two shell-outs — and since #1317 a tick that lands " +
      "inside AUDIT_READ_MAX_AGE_MS of the audit viewer's is served that read instead of firing " +
      "its own, because both views read one AuditStore per pane rather than one each.",
    debt: null,
    overlapGate: null,
  },
  {
    key: "src/tokenchartsview.ts@FOLLOW_MS",
    cadenceMs: 30000,
    policy: "gated",
    reason:
      "The token charts' follow toggle, same shape and same gate as auditview's and " +
      "timelineview's: armed on toggle, cleared on toggle, on close (hide()) and on " +
      "dispose, suppressed while the window is hidden (#743 S6). TWENTY TIMES the two " +
      "follow cadences above it, and deliberately so: the series it reads advances once " +
      "per SERIES_BUCKET_MS (5 min) by construction, so a faster tick could only redraw " +
      "the same picture, and orch_usage_series reads a whole append-only file that grows " +
      "without bound. This does not widen the publisher's 1 s tiers (polled-views.md). " +
      "The AuditStore read a tick also takes is the pane's shared one (#1317), never a " +
      "second orch_audit.",
    debt: null,
    overlapGate: null,
  },
  {
    key: "src/agentsview.ts@AGENTS_TICK_MS",
    cadenceMs: 1000,
    policy: "gated",
    reason:
      "The Agents tab's re-derive (#2122). Component-scoped to a tab INSIDE a panel — armed by " +
      "LeftPanel's onShow for the agents tab and cleared by its onHide, so it is off whenever the " +
      "panel is closed OR the Sessions tab is the one selected — and gated on window visibility " +
      "within that, which is the second question component scope does not answer. It carries NO " +
      "IPC: a tick is one Pane.facts() per open pane (a projection of state the pane already " +
      "holds, no geometry, no invoke) plus a keyed diff that touches only the rows that changed. " +
      "The cadence exists because two inputs move with no event behind them — the output burst " +
      "PaneActivity accumulates, and the roster's idle reading, which lands on tabbar's own 4 s " +
      "strip poll — so a pane that stops painting has to be NOTICED to stop reading as working.",
    debt: null,
    // No IPC per tick, so there is no in-flight read for a second tick to
    // overlap; the body is synchronous and idempotent. Same shape, and the
    // same null, as tabbar's hover-preview repaint.
    overlapGate: null,
  },
  {
    key: "src/todopane.ts@REMINDER_TICK_MS",
    cadenceMs: 60000,
    policy: "component-scoped",
    reason:
      "The To-Do pane's reminder tick (#3263 S5). Armed by show() and cleared by hide() AND " +
      "dispose(), so it is off for every pane that is not the visible content of its cell — the " +
      "close half auditview.ts got wrong and #1318 had to fix. NO IPC AND NO WRITE: a tick is " +
      "scanReminders() (a filter over the items array this view is already holding) plus one " +
      "render(); reminders are per-viewer by design and todoreminders.ts's header states why " +
      "that is structural rather than a shortcut. The cadence is not about the scan at all — it " +
      "is the coarsest tick at which the pane's CLOCK-DEPENDENT rendering stays true: the " +
      "overdue dye, the relative \"12m\" byline, and My Day emptying itself at local midnight " +
      "(inView reads nowMs since S5). A pane left open overnight would otherwise show " +
      "yesterday's My Day until something else re-rendered it.",
    debt: null,
    // The body is synchronous and holds no in-flight read: the snapshot refetch
    // is the CoalescingRefresh on todo-changed, not this. Same null, and the
    // same reason, as agentsview.ts's re-derive above.
    overlapGate: null,
  },
  {
    key: "src/main.ts@20_000",
    cadenceMs: 20000,
    policy: "argued",
    reason:
      "App-lifetime and deliberately ungated, because the tick itself is an in-memory filter: " +
      "the real listSessions scan is gated to RECONCILE_MIN_INTERVAL_MS (>=60 s) inside " +
      "reconcileSessionIds, and the 20 s cadence exists so a pane that starts qualifying " +
      "mid-window is picked up promptly. A hidden window pays a predicate, not IPC.",
    debt: null,
    overlapGate: null,
  },
  {
    key: "src/liveness.ts@LIVENESS_STAMP_MS",
    cadenceMs: 1000,
    policy: "argued",
    reason:
      "The webview half of #1601's liveness heartbeat, and the one timer here that must NOT be " +
      "visibility-gated: a hidden window is one of the states the app can be frozen IN " +
      "(minimized while an agent works is how this app is normally used), so gating it would " +
      "blind the instrument exactly where a freeze is least likely to be noticed early. The tick " +
      "is a rounding subtraction plus one invoke of a SYNC command whose whole body is six " +
      "relaxed atomic stores — no lock, no IO, no allocation at either end — against a tab strip " +
      "and a group view that each poll ONE invoke per tick since #1608 (two per group-bound tab " +
      "every 4 s, and ten every 2 s, when this row was written). The platform still throttles a " +
      "hidden window's timers, which is why every " +
      "stamp carries `hidden` and `selfwatch::liveness` answers 'no evidence' rather than " +
      "'stuck' for a stale stamp from one (Liveness::GuiHidden).",
    debt: null,
    // No gate, and the reason is structural rather than an exemption. INV-4's
    // single-flight sentence (#1602) exists to stop a tick firing while its own
    // previous call is outstanding from accumulating parked `spawn_blocking`
    // threads one per tick — the beta6 mechanism. `liveness_stamp` is a SYNC
    // command (performance.md §4 X7, and it must be: the pool is one of the two
    // things it measures), so it never reaches that pool at all and the
    // accumulation is unreachable from here, not merely unlikely. Two stamps
    // that do overlap leave the later one's values, which is the correct answer
    // for a claim about *now*.
    overlapGate: null,
  },
  {
    key: "src/pollgate.ts@HIDDEN_RECHECK_MS",
    cadenceMs: 5000,
    policy: "gated",
    reason:
      "The gate's own release path, and the only timer here that runs ONLY while the window is " +
      "hidden: a suppressed poll re-reads document.visibilityState every 5 s instead of trusting " +
      "the visibilitychange event it was suppressed by, so a lost or never-delivered event cannot " +
      "wedge a panel permanently (performance.md §2 P4; the standing rule that a suppression on a " +
      "fallible signal owes an independent release). One boolean read per wake, no IPC, no paint " +
      "— a hidden window still makes zero data polls, which is the point of the slice.",
    debt: null,
    overlapGate: null,
  },
  {
    key: "src/machinepower.ts@IDLE_TICK_MS",
    cadenceMs: 60_000,
    policy: "argued",
    reason:
      "The idle-stop watch (#3952), one timer for the life of the window. It is deliberately NOT " +
      "visibility-gated: a minimized or hidden window is the common case of a machine going idle, " +
      "and a gate would stop the one tick whose job is to stop it. The cost while hidden is one " +
      "read of the in-memory profile list and one pass over the open panes per minute, with no IPC " +
      "and no paint; a process runs only when a limit lapses, which is the work asked for. A tick " +
      "that is still running when the next one fires returns at once (a boolean in the file), so " +
      "two never overlap.",
    debt: null,
    overlapGate: null,
  },
  {
    key: "src/remotepanes.ts@REMOTE_TICK_MS",
    cadenceMs: 15_000,
    policy: "gated",
    reason:
      "The remote reads of open SSH panes (#3953): the branch chip and session-id discovery. One " +
      "timer for the window, armed through pollgate.ts so a hidden window stops it outright and " +
      "reads once on the way back. Each tick skips a pane that is not on screen, and a tick still " +
      "running when the next one fires returns at once (a boolean in the file). A read is one " +
      "request on a machine's background ssh session, answered by a fixed loop on the far side " +
      "with a bounded reply; a machine that cannot be read goes quiet for minutes (remoteprobehub.ts) " +
      "and costs one in-memory check per tick. No local disk, no paint beyond one chip's text.",
    debt: null,
    overlapGate: null,
  },
];

// ---------- the scanner ----------

interface Source {
  path: string;
  text: string;
}

interface StreamHit {
  path: string;
  line: number;
  event: string;
}

interface TimerHit {
  path: string;
  line: number;
  /** The delay argument exactly as written (`4000`, `POLL_MS`, `20_000`). */
  delayExpr: string;
  /** Resolved through same-file `const NAME = <literal>`, or `null` if the
   *  scanner could not resolve it — which is a failure, not a skip. */
  cadenceMs: number | null;
}

/** `listen(`, `listen<T>(` — including the multi-line form where the event
 *  name is on the next line (`orchestration.ts`'s longer generics). The
 *  `\b` refuses `unlisten(`. */
const LISTEN_CALL_SRC = "\\blisten\\s*(?:<[\\s\\S]*?>)?\\s*\\(";
/** …with the event name as a literal: capture 1 is the quote, capture 2 the name. */
const LISTEN_NAME_SRC = LISTEN_CALL_SRC + "\\s*([\"'`])([^\"'`]*)\\1";
const INTERVAL_CALL_SRC = "\\bsetInterval\\s*\\(";

function lineOf(text: string, index: number): number {
  let line = 1;
  for (let i = 0; i < index && i < text.length; i++) if (text[i] === "\n") line++;
  return line;
}

function countCalls(text: string, source: string): number {
  const re = new RegExp(source, "g");
  let n = 0;
  while (re.exec(text) !== null) n++;
  return n;
}

/** Every `listen()` with a literal event name. */
export function listenHits(src: Source): StreamHit[] {
  const re = new RegExp(LISTEN_NAME_SRC, "g");
  const hits: StreamHit[] = [];
  let m: RegExpExecArray | null;
  while ((m = re.exec(src.text)) !== null) {
    hits.push({ path: src.path, line: lineOf(src.text, m.index), event: m[2] });
  }
  return hits;
}

/** Top-level argument slices of the call whose `(` is at `open`. `null` when
 *  the scanner loses the thread (an unterminated call, or a `)` inside a
 *  template-literal `${}` — the known blind spot); a `null` fails the timer
 *  test at that site rather than dropping it. */
export function callArgs(text: string, open: number): string[] | null {
  const args: string[] = [];
  let depth = 0;
  let start = open + 1;
  let quote: string | null = null;
  for (let i = open; i < text.length; i++) {
    const c = text[i];
    if (quote !== null) {
      if (c === "\\") i++;
      else if (c === quote) quote = null;
      continue;
    }
    if (c === '"' || c === "'" || c === "`") quote = c;
    else if (c === "(" || c === "[" || c === "{") depth++;
    else if (c === ")" || c === "]" || c === "}") {
      depth--;
      if (depth === 0) {
        args.push(text.slice(start, i));
        return args;
      }
    } else if (c === "," && depth === 1) {
      args.push(text.slice(start, i));
      start = i + 1;
    }
  }
  return null;
}

/** A numeric literal (`700`, `20_000`) or a same-file `const NAME = <literal>`.
 *  Anything else is unresolvable on purpose: a cadence this test cannot read
 *  is a cadence it cannot pin, and it says so instead of guessing. */
export function resolveMs(expr: string, fileText: string): number | null {
  const trimmed = expr.trim();
  if (/^\d[\d_]*$/.test(trimmed)) return Number(trimmed.replace(/_/g, ""));
  if (!/^[A-Za-z_$][\w$]*$/.test(trimmed)) return null;
  const decl = new RegExp(
    String.raw`\bconst\s+` + trimmed + String.raw`\s*(?::\s*number\s*)?=\s*(\d[\d_]*)\b`
  ).exec(fileText);
  return decl === null ? null : Number(decl[1].replace(/_/g, ""));
}

/** Every `setInterval()` site, with its cadence resolved against the file. */
export function intervalHits(src: Source): TimerHit[] {
  const re = new RegExp(INTERVAL_CALL_SRC, "g");
  const hits: TimerHit[] = [];
  let m: RegExpExecArray | null;
  while ((m = re.exec(src.text)) !== null) {
    const open = m.index + m[0].length - 1;
    const args = callArgs(src.text, open);
    const delayExpr = args !== null && args.length >= 2 ? args[1].trim() : "";
    hits.push({
      path: src.path,
      line: lineOf(src.text, m.index),
      delayExpr,
      cadenceMs: delayExpr === "" ? null : resolveMs(delayExpr, src.text),
    });
  }
  return hits;
}

function timerKey(hit: TimerHit): string {
  return `${hit.path}@${hit.delayExpr}`;
}

// ---------- the scanner, pinned on synthetic sources ----------
//
// The manifest tests below are only as good as these two extractors, and an
// extractor that has drifted reports green about code it no longer reads.
// These pin the shapes that exist in `src/` today plus the ones that would
// silently break them.

test("listenHits reads every call shape src/ actually uses", () => {
  const src: Source = {
    path: "src/fake.ts",
    text: [
      `listen("plain", cb);`,
      `listen<Payload>("generic", cb);`,
      `void listen<{ a: string; b: number }>(`,
      `  "multiline-with-semicolons-in-the-generic",`,
      `  ({ payload }) => use(payload)`,
      `);`,
      `unlisten("not-a-listener");`,
    ].join("\n"),
  };
  assert.deepEqual(
    listenHits(src).map((h) => `${h.line}:${h.event}`),
    ["1:plain", "2:generic", "3:multiline-with-semicolons-in-the-generic"]
  );
});

test("a listen() whose event name is not a literal is counted but not captured", () => {
  // The case the vacuity guard exists for: extraction silently returning
  // fewer hits than there are call sites is exactly how a manifest goes
  // stale without anyone noticing.
  const text = `listen(EVENT_NAME, cb);\nlisten("literal", cb);`;
  assert.equal(countCalls(text, LISTEN_CALL_SRC), 2);
  assert.equal(listenHits({ path: "src/fake.ts", text }).length, 1);
});

test("intervalHits resolves both literal and named cadences, and refuses the rest", () => {
  const src: Source = {
    path: "src/fake.ts",
    text: [
      `const POLL_MS = 2000;`,
      `setInterval(() => void this.load(), POLL_MS);`,
      `setInterval(() => { f(","); g(")"); }, 20_000);`,
      `window.setInterval(paint, computeDelay(x));`,
    ].join("\n"),
  };
  assert.deepEqual(
    intervalHits(src).map((h) => `${h.line}:${h.delayExpr}=${String(h.cadenceMs)}`),
    ["2:POLL_MS=2000", "3:20_000=20000", "4:computeDelay(x)=null"],
    "commas and parens inside the callback must not be read as the delay argument"
  );
});

// ---------- the real tree ----------

const SRC_DIR = new URL("../src/", import.meta.url);
const REPO = new URL("../", import.meta.url);

/** Every file under `dir` with `ext`, **recursively**, as paths relative to
 *  `dir` with `/` separators.
 *
 *  The normalization is not cosmetic: `readdirSync(..., {recursive: true})`
 *  yields `perfhole\probe.ts` on Windows and `perfhole/probe.ts` elsewhere, so
 *  without it a nested file's `path` — the thing failure messages print and
 *  `cite` values are compared against — would be platform-dependent. The
 *  normalized form also resolves back to a readable URL on both. */
function walk(dir: URL, ext: string): string[] {
  return readdirSync(dir, { recursive: true })
    .map((entry) => String(entry).replace(/\\/g, "/"))
    .filter((f) => f.endsWith(ext))
    .sort();
}

/** The scan's input: every `.ts` under `src/`, at any depth.
 *
 *  Depth matters more than it looks. A flat read of `src/` is how this test
 *  fails SILENTLY — a listener in a `src/<subdir>/` nobody added yet is not a
 *  hit the manifest is missing, it is a file the scan never opens, and the
 *  suite stays green with an undeclared stream in the tree (found in review on
 *  this PR, reproduced with a planted probe). That is the one failure mode the
 *  header's whole argument is against, so the walk descends. */
function realSources(): Source[] {
  return walk(SRC_DIR, ".ts").map((f) => ({
    path: `src/${f}`,
    text: readFileSync(new URL(f, SRC_DIR), "utf8"),
  }));
}

test("the walk descends into subdirectories, on this platform", () => {
  // The specimen for the recursion itself. `src/` is flat today, so nothing in
  // the manifest tests would notice if the walk quietly stopped descending —
  // which is exactly the state this file shipped in. Pinning it needs a tree
  // that HAS subdirectories, and the repo already has one: `src-tauri/src/`.
  // Walking it for `.rs` proves descent and separator normalization together,
  // without planting a file in `src/` or writing to a temp directory.
  const rust = walk(new URL("src-tauri/src/", REPO), ".rs");
  const nested = rust.filter((f) => f.includes("/"));
  assert.ok(
    nested.includes("orchestration/mod.rs"),
    `the walk did not descend: it found ${rust.length} .rs files but ${nested.length} below the ` +
      `top level, and not orchestration/mod.rs. A non-recursive walk makes a listener in a new ` +
      `src/ subdirectory invisible rather than undeclared — silence, not a failure`
  );
  assert.ok(
    nested.every((f) => !f.includes("\\")),
    `the walk leaked a platform separator into a path: ${nested.find((f) => f.includes("\\"))} — ` +
      `paths are normalized to "/" so failure messages and cites read the same everywhere`
  );
});

test("every backend event stream src/ listens to is declared in the stream manifest", () => {
  const hits = realSources().flatMap(listenHits);
  const declared = new Set(STREAMS.map((r) => r.event));
  const found = new Set(hits.map((h) => h.event));

  const undeclared = hits.filter((h) => !declared.has(h.event));
  assert.deepEqual(
    undeclared.map((h) => `${h.path}:${h.line} listens for "${h.event}"`),
    [],
    "a new backend event stream reached the webview without declaring what bounds it " +
      "(performance.md §3 INV-3) — add a row to STREAMS with its rate class and bound"
  );

  // The other direction: a row nothing listens for is a claim about code that
  // is gone. Leaving it is how a manifest stops describing the app.
  assert.deepEqual(
    [...declared].filter((e) => !found.has(e)).sort(),
    [],
    "a STREAMS row names an event no src/ file listens for — delete the row (or fix the " +
      "event name); a stale row makes the manifest fiction"
  );
});

test("the shared audit read's window stays under the cadences that share it", () => {
  // `AUDIT_READ_MAX_AGE_MS`'s own doc requires it be strictly under the follow
  // cadence: at or above it, a view's own tick would be served its own previous
  // read and the log would advance at half the rate this manifest advertises
  // (#1317 review N8). Both operands are already here — the two FOLLOW_MS rows
  // in TIMERS are asserted against source by the tests around this one — so the
  // coupling costs three lines and no production change. Without it, a reviewer
  // lowering a cadence gets a green suite and a silently broken window.
  const cadences = TIMERS.filter((t) => t.key.endsWith("@FOLLOW_MS")).map((t) => t.cadenceMs);
  // Positive control: this asserts a MINIMUM over a filtered list, and an empty
  // list would make `Math.min()` Infinity and the assertion vacuously true.
  assert.ok(cadences.length >= 2, `expected both follow timers in TIMERS, found ${cadences.length}`);
  assert.ok(
    AUDIT_READ_MAX_AGE_MS < Math.min(...cadences),
    `AUDIT_READ_MAX_AGE_MS (${AUDIT_READ_MAX_AGE_MS}) must be strictly under the smallest ` +
      `cadence that shares the read (${Math.min(...cadences)}) — see its doc in src/auditstore.ts`
  );
});

test("every setInterval in src/ is declared in the timer manifest, at its real cadence", () => {
  const hits = realSources().flatMap(intervalHits);
  const byKey = new Map(TIMERS.map((r) => [r.key, r]));

  const unresolved = hits.filter((h) => h.cadenceMs === null);
  assert.deepEqual(
    unresolved.map((h) => `${h.path}:${h.line} delay=${h.delayExpr || "(none)"}`),
    [],
    "a timer's cadence is not a literal or a same-file `const NAME = <literal>`, so this test " +
      "cannot pin it — make the cadence a named constant (INV-4 is 'declare the cadence')"
  );

  const undeclared = hits.filter((h) => !byKey.has(timerKey(h)));
  assert.deepEqual(
    undeclared.map((h) => `${h.path}:${h.line} setInterval(..., ${h.delayExpr})`),
    [],
    "a new fixed-cadence timer appeared without declaring its cadence and visibility policy " +
      "(performance.md §3 INV-4) — add a row to TIMERS"
  );

  const keys = hits.map(timerKey);
  assert.equal(
    new Set(keys).size,
    keys.length,
    `two timers in one file share a delay expression, so the manifest cannot tell them apart: ` +
      `${keys.join(", ")} — give one of them its own named cadence constant`
  );

  assert.deepEqual(
    TIMERS.map((r) => r.key).filter((k) => !keys.includes(k)).sort(),
    [],
    "a TIMERS row names a setInterval that no longer exists at that cadence — delete the row, " +
      "or update it if the cadence changed (the cadence is part of the key on purpose)"
  );

  // The cadence claim itself, checked against the source rather than trusted.
  for (const hit of hits) {
    const row = byKey.get(timerKey(hit));
    assert.ok(row);
    assert.equal(
      hit.cadenceMs,
      row.cadenceMs,
      `${hit.path}:${hit.line} runs every ${String(hit.cadenceMs)} ms but its manifest row ` +
        `claims ${row.cadenceMs} ms`
    );
  }
});

/** The `listen(` shapes in `src/transport.ts` that are DECLARATIONS of the
 *  primitive rather than subscriptions (#905): the interface member, the local
 *  implementation's property, and the exported forwarder. Each takes an
 *  `event: string` parameter, so none can produce a literal, and none registers
 *  anything by existing.
 *
 *  Pinned as a COUNT rather than skipping the file, so a fourth `listen(` in the
 *  seam fails here and has to be argued rather than inherited. The seam does not
 *  blind the scan: every real subscription still reads `listen("event-name", cb)`
 *  in its own module, with its own literal, and is extracted exactly as before —
 *  #905 moved which module imports Tauri, not what this scanner can see. */
const SEAM_LISTEN_DECLARATIONS: Record<string, number> = { "src/transport.ts": 3 };

test("the scan still sees the code it is supposed to read", () => {
  // Anti-vacuity, both scanners, and the only thing standing between this file
  // and a test that passes because its regexes stopped matching anything. A
  // renamed helper, a timer moved behind a utility, or a wrapper that HID the
  // event name (unlike the #905 seam, which passes it straight through at every
  // call site) would each make the scan quietly read an empty tree while the
  // manifests still look authoritative.
  const sources = realSources();
  assert.ok(sources.length > 0, "the src/ scan found no TypeScript files at all");

  const events = new Set(sources.flatMap(listenHits).map((h) => h.event));
  assert.ok(
    events.has("pty-output"),
    "the scan cannot see the pty-output listener — that is the app's only per-chunk producer " +
      "stream (performance.md §2 P2), so a scan that misses it is reading nothing worth reading"
  );

  const timerKeys = sources.flatMap(intervalHits).map(timerKey);
  assert.ok(
    timerKeys.some((k) => k.startsWith("src/tabbar.ts@")),
    "the scan cannot see the tab strip's poll interval — the app-lifetime timer INV-4 was " +
      "written for; its absence means the setInterval scanner has drifted, not that it was removed"
  );

  // And the counting half: every call site must have produced a hit. This is
  // what catches an event name that is not a literal, or a call shape the
  // extractor's regex does not cover — cases where the scan would otherwise
  // under-report and the manifest would pass over a real listener.
  for (const src of sources) {
    assert.equal(
      listenHits(src).length + (SEAM_LISTEN_DECLARATIONS[src.path] ?? 0),
      countCalls(src.text, LISTEN_CALL_SRC),
      `${src.path}: a listen() call site produced no event name. If the name is not a string ` +
        `literal it needs a manifest decision (INV-3), and if this is prose in a comment, reword it`
    );
    assert.equal(
      intervalHits(src).length,
      countCalls(src.text, INTERVAL_CALL_SRC),
      `${src.path}: a setInterval() call site was not extracted — same rule as above (INV-4)`
    );
  }
});

const RATES: RateClass[] = ["producer", "cadenced", "lifecycle", "gesture"];
const BOUNDS: Bound[] = ["backend-coalesced", "rAF-gated", "throttled", "argued-none"];
const POLICIES: VisibilityPolicy[] = ["gated", "component-scoped", "argued"];
const ISSUE = /#\d+/;

/** Reads a repo-relative file, or `null` if it does not exist. Injected so the
 *  row rules can be exercised against synthetic rows — see the unit tests
 *  below, which is how the `throttled` branch stays live code while no shipped
 *  stream is bound that way. */
type ReadText = (path: string) => string | null;

const readRepoText: ReadText = (path) => {
  const url = new URL(path, REPO);
  return existsSync(url) ? readFileSync(url, "utf8") : null;
};

/** Everything wrong with one stream row, as sentences. Empty = the row's
 *  argument exists, is a legal shape, and still points at real code. */
function streamRowProblems(row: StreamRow, readText: ReadText): string[] {
  const at = `STREAMS["${row.event}"]`;
  const problems: string[] = [];
  if (!RATES.includes(row.rate)) problems.push(`${at}: unknown rate class "${row.rate}"`);
  if (!BOUNDS.includes(row.bound)) {
    problems.push(
      `${at}: "${row.bound}" is not one of performance.md §3 INV-3's bounds — a new kind of ` +
        `bound is a design-note change first`
    );
  }
  const cited = readText(row.cite);
  if (cited === null) {
    problems.push(
      `${at}: cite "${row.cite}" does not exist — an argument that points at a deleted file is ` +
        `not an argument`
    );
  }
  if (row.reason.length < 60) {
    problems.push(
      `${at}: the reason has to say what bounds the stream (or what it costs unbounded), in a sentence`
    );
  }
  // A bound that names a mechanism must still find that mechanism where it
  // says it lives — a claim whose cite no longer implements it is the failure
  // mode a manifest has that a lint does not.
  if (cited !== null && row.bound === "rAF-gated" && !/requestAnimationFrame\s*\(/.test(cited)) {
    problems.push(
      `${at}: claims the P5 rAF gate but ${row.cite} contains no requestAnimationFrame — the ` +
        `gate was removed or moved, and the claim went stale with it`
    );
  }
  if (cited !== null && row.bound === "throttled" && !/throttle/i.test(cited)) {
    problems.push(`${at}: claims a throttle but ${row.cite} has no throttle in it`);
  }
  // INV-3's teeth: producer-rate is the class the invariant exists for, so
  // one may be left unbounded only as declared, owned debt. Everything else
  // may argue its rate away in prose.
  if (row.rate === "producer" && row.bound === "argued-none" && !ISSUE.test(row.debt ?? "")) {
    problems.push(
      `${at}: a producer-rate stream with no bound must name the issue that owns bounding it ` +
        `(performance.md §3 INV-3) — "argued-none" is not a place to park one quietly`
    );
  }
  if (row.debt !== null && !ISSUE.test(row.debt)) {
    problems.push(`${at}: a debt row must name its owning issue`);
  }
  return problems;
}

/** Everything wrong with one timer row. */
function timerRowProblems(row: TimerRow): string[] {
  const at = `TIMERS["${row.key}"]`;
  const problems: string[] = [];
  if (!POLICIES.includes(row.policy)) {
    problems.push(`${at}: "${row.policy}" is not one of performance.md §3 INV-4's visibility policies`);
  }
  if (row.reason.length < 60) {
    problems.push(
      `${at}: a timer that is not visibility-gated owes a sentence saying what it costs while hidden`
    );
  }
  if (row.debt !== null && !ISSUE.test(row.debt)) {
    problems.push(`${at}: a debt row must name its owning issue`);
  }
  return problems;
}

test("every declared bound and policy carries an argument that still points at real code", () => {
  assert.deepEqual(
    STREAMS.flatMap((r) => streamRowProblems(r, readRepoText)),
    []
  );
  assert.deepEqual(
    TIMERS.flatMap(timerRowProblems),
    []
  );
});

test("neither manifest can hold two rows for the same subject", () => {
  // The manifest side of a guard the scan side already has. A duplicate would
  // not fail either set comparison — `new Map(TIMERS.map(...))` silently keeps
  // the last row, and STREAMS is compared as a Set — so two contradictory
  // rows for one event could both sit here, and whichever the code happened to
  // read would be "the" declared bound.
  const events = STREAMS.map((r) => r.event);
  assert.deepEqual(
    events.filter((e, i) => events.indexOf(e) !== i),
    [],
    "STREAMS declares the same event twice — delete one; two rows for one stream means the " +
      "manifest asserts two different bounds and the reader picks"
  );
  const keys = TIMERS.map((r) => r.key);
  assert.deepEqual(
    keys.filter((k, i) => keys.indexOf(k) !== i),
    [],
    "TIMERS declares the same timer twice — the Map lookup keeps only the last, so the other " +
      "row's cadence and policy are never checked against anything"
  );
});

test("the row rules fire on every shape they are written for, including `throttled`", () => {
  // Synthetic rows, so every branch of the row rules stays live whatever the
  // shipped manifest happens to contain — a branch no row exercises is untested
  // code in a test file, and the day a row first needs it is the wrong day to
  // find it broken.
  const files: Record<string, string> = {
    "src/with-raf.ts": "requestAnimationFrame(() => paint());",
    "src/with-throttle.ts": "// leading-edge throttle window\nconst throttleMs = 100;",
    "src/plain.ts": "export const nothing = 1;",
  };
  const read: ReadText = (p) => files[p] ?? null;
  const ok: StreamRow = {
    event: "fake",
    rate: "lifecycle",
    bound: "argued-none",
    cite: "src/plain.ts",
    reason: "x".repeat(60),
    debt: null,
  };
  const only = (row: StreamRow): string => {
    const problems = streamRowProblems(row, read);
    assert.equal(problems.length, 1, `expected exactly one problem, got: ${problems.join(" | ")}`);
    return problems[0];
  };

  assert.deepEqual(streamRowProblems(ok, read), [], "a well-formed row has no problems");
  assert.deepEqual(
    streamRowProblems({ ...ok, bound: "throttled", cite: "src/with-throttle.ts" }, read),
    [],
    "a throttled row citing a file that HAS a throttle passes"
  );
  assert.match(
    only({ ...ok, bound: "throttled", cite: "src/plain.ts" }),
    /claims a throttle but src\/plain\.ts has no throttle in it/
  );
  assert.deepEqual(
    streamRowProblems({ ...ok, bound: "rAF-gated", cite: "src/with-raf.ts" }, read),
    [],
    "an rAF-gated row citing a file that HAS the gate passes"
  );
  assert.match(only({ ...ok, bound: "rAF-gated", cite: "src/plain.ts" }), /no requestAnimationFrame/);
  assert.match(only({ ...ok, cite: "src/gone.ts" }), /does not exist/);
  assert.match(only({ ...ok, reason: "too short" }), /in a sentence/);
  assert.match(only({ ...ok, rate: "producer" }), /must name the issue that owns bounding it/);
  assert.match(only({ ...ok, debt: "S6, no issue number" }), /must name its owning issue/);
  // ...and the same for the timer rules.
  const timer: TimerRow = {
    key: "src/fake.ts@1000",
    cadenceMs: 1000,
    policy: "argued",
    reason: "x".repeat(60),
    debt: null,
    overlapGate: null,
  };
  assert.deepEqual(timerRowProblems(timer), []);
  assert.match(timerRowProblems({ ...timer, reason: "short" })[0], /what it costs while hidden/);
  assert.match(timerRowProblems({ ...timer, debt: "S6" })[0], /must name its owning issue/);
});

test("a timer's `gated` claim and the file's actual gate agree, in both directions", () => {
  // The one row-level claim that is cheap to verify end to end, checked as an
  // equivalence so it does work in BOTH states of the world. Both directions
  // now run: S6 wired five timers through `pollgate.ts`, so those rows must
  // claim `gated` and their files must show it, while `src/main.ts`'s ungated
  // 20 s tick is held to the other direction — it may not quietly acquire a
  // gate while still declaring itself `argued`.
  //
  // The check is per FILE, not per timer, which is deliberate and has teeth: a
  // file that adopts the gate for one of its timers cannot leave a second one
  // outside it and say nothing. That is what pulled the tab strip's 700 ms
  // hover-preview timer into S6 — the row had to become true or the wiring had
  // to. There is deliberately NO prose escape: a `reason` saying why one timer
  // sits outside its file's gate is not read here and must not be written as if
  // it were, because a check a sentence can satisfy is not an equivalence. If a
  // file ever genuinely needs one gated and one ungated timer, that is an
  // enforcement change — extend this assertion under #767 (E2 hardening), with
  // the argument written down, rather than arguing past it in a row.
  const GATE = /document\.hidden|visibilitychange|pollgate/;
  for (const row of TIMERS) {
    const file = row.key.split("@")[0];
    const gated = GATE.test(readFileSync(new URL(file, REPO), "utf8"));
    if (row.policy === "gated") {
      assert.ok(
        gated,
        `${row.key}: declares a visibility gate, but ${file} never consults document.hidden, ` +
          `listens for visibilitychange, or goes through the poll gate`
      );
    } else {
      assert.ok(
        !gated,
        `${file} now has a visibility gate but ${row.key} is still declared "${row.policy}" — ` +
          `upgrade the row to "gated", or take the timer out of the gate. This is a per-file ` +
          `equivalence and nothing in the row's prose relaxes it: one timer inside its file's ` +
          `gate and another outside it is an enforcement change, so it goes to #767, not into a ` +
          `reason field`
      );
    }
  }
});

test("a row naming an overlap gate is really wired to one (#1602)", () => {
  // N2 on PR #1604: "every poll body is single-flighted" (INV-4's new
  // sentence, docs/design/performance.md) had no guard — un-wiring either
  // #1602 poll site left `npm test` at 2383/2383. This pins the two rows
  // that declare an `overlapGate`: the field must exist as an instance of
  // the declared class AND actually be driven (`.run(` for `SingleFlight`,
  // `.begin(` + `.end(` for `RefreshGate`), so removing — or merely
  // no-longer-calling — either passes silently no longer. Rows with
  // `overlapGate: null` are untouched here: their overlap safety is a
  // different, out-of-scope mechanism (this test's own interface doc on
  // `overlapGate` names each one), not an unchecked claim.
  //
  // Two shapes, because review N4 on #1604 found `SingleFlight`'s bare skip
  // wrong for `groupview.ts`: `load()` is also the refresh button and ~16
  // post-action reloads, and dropping those silently is worse than dropping
  // a timer tick, so that site composes with the repo's existing
  // `RefreshGate` (skip + exactly one trailing rerun) instead of a second
  // skip-only mechanism.
  for (const row of TIMERS) {
    if (row.overlapGate === null) continue;
    const { field, className } = row.overlapGate;
    const file = row.key.split("@")[0];
    const text = readFileSync(new URL(file, REPO), "utf8");
    assert.match(
      text,
      new RegExp(`\\bprivate ${field}\\s*=\\s*new ${className}\\s*\\(`),
      `${row.key}: declares overlapGate "${field}" (${className}), but ${file} has no ` +
        `\`private ${field} = new ${className}()\` — un-wiring the gate must redden this, not go silent ` +
        `(the #1595 lesson: a doubled/undone poll site is invisible unless something declares it)`
    );
    const driven =
      className === "SingleFlight"
        ? new RegExp(`\\bthis\\.${field}\\.run\\s*\\(`)
        : new RegExp(`\\bthis\\.${field}\\.begin\\s*\\(`);
    assert.match(
      text,
      driven,
      `${row.key}: "${field}" (${className}) is declared but its poll body no longer drives it — the ` +
        `gate exists but nothing routes through it`
    );
    if (className === "RefreshGate") {
      assert.match(
        text,
        new RegExp(`\\bthis\\.${field}\\.end\\s*\\(`),
        `${row.key}: "${field}" calls \`.begin(\` but never \`.end(\` — the gate would wedge \`running\` ` +
          `forever after the first call`
      );
    }
  }
});
