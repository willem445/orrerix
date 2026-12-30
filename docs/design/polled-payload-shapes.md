# Design: what a polled read is allowed to carry

Status: implemented (issue #1317).

Scope: the three wire shapes #1317 changed, and the one rule they are three
instances of. The retention question #1317 declined to answer is #1472, and it
is not addressed here.

## The rule

> **A polled read's payload is bounded by how much work is LIVE, never by how
> long the session has been running.**

`performance.md`'s INV-3 and INV-4 bound how *often* the webview pays, and
INV-8 bounds what a handler *retains*. Neither says anything about how big one
tick is, and #1317 is the gap between them: three reads whose per-tick size was
a direct function of session length, on a fixed cadence.

None of them was a retention leak — each is replaced wholesale every tick, so
nothing accumulates. What grows is the **size of one tick**: allocation churn
proportional to how long the human has been running, which is the shape a long
session feels as GC pressure and, at the tail, as an OOM it did not cause on
its own (#1301).

Two corollaries, both of which the three sections below lean on:

- **A payload with no reader is not free.** Each of these shipped rows that the
  consuming view provably never looked at. The fix in every case was to find
  out what the reader actually indexes, not to pick a cap.
- **A fold is not a truncation if the reader can see it.** Every cut below
  keeps the whole-population TOTALS, names the population's size, or both — and
  RENAMES the key it narrowed, so a reader written against the old shape fails
  loudly instead of quietly rendering a subset.

## 1. The usage payload: `agents` → `live_agents` + `agent_count`

The usage payload merges each live agent's fresh snapshot with every snapshot
`mark_dead` ever captured, so its `agents` array is O(agents-EVER). The tab
bar polled that payload every 4 s per group-bound tab.

The GUI never wanted the historical rows. The strip's consumers look up the
live agents by id and read `live_cost_usd`. Live agents are bounded by the
group's `max_agents`; the lifetime roster is bounded by nothing.

**Why live, and not a top-N cap.** Top-N is chosen by lifetime tokens, which on
a long-history group can push every live agent out of the list. For this reader
the live rows are not *most* of what it wants, they are *all* of it, so a cap
would be both looser and capable of dropping the only row the view renders.

**What keeps it honest.** Every `lifetime_*` total still sums the whole roster,
so nothing leaves the figure on screen; `agent_count` names the roster's real
size, so `agent_count != live_agents.len()` is readable.

**One computation, two projections.** The per-group memo cell (#743 S4b) holds
the full value and its live projection together under one `Instant`. Deriving
the projection per caller instead would have moved the O(roster) clone from the
webview to the backend rather than removing it; two memo cells would let the
two drift onto different windows. `OrchRegistry::group_usage_within` with the
full view is unchanged and still gets the whole roster.

## 2. `orch_tasks`: note bodies ride only for the rows asked for

`orch_tasks` returns the whole board, is polled, and is re-fired by every
`orch-tasks-changed` event — so an agent's write burst multiplies it by the
number of open boards. Text *within* a row is capped (`MAX_TASK_NOTES` = 20);
the row count is not, and a long-lived group's board is mostly history (400+
rows, nearly all `done`). 400 rows × up to 20 notes of prose is an order of
magnitude more wire than every other field on the board put together.

The board reads those bodies in exactly one place: the notes list under a row
the human has **expanded**. Everywhere else it reads a count, for the `🗨 N`
badge. So the bodies ride only for the rows named in `with_notes`, and every
row carries `note_count`. That is the split MCP's `list_tasks`/`get_task` pair
already draws for the agent side, arrived at from the other direction.

**`Option`, not an empty vec.** `None` means "you did not ask for this row's
bodies"; `Some([])` means "you did, and it has none". Collapsing them would
render a row whose bodies are still in flight as one whose conversation had
been deleted — so the panel says *loading notes…* for the one tick between an
expand and the read it triggers, and only for a row whose `note_count` says
there is something to load.

**`BoardTask` stopped flattening `Task`.** It is now an explicit projection
with an exhaustive destructure, following `AgentTaskView` and for its argument:
a `#[serde(flatten)]` of the storage type hands every future `Task` field to
this wire the moment somebody adds one. The compiler now asks instead.

**What this does NOT fix.** The row COUNT is untouched and still O(session).
That is not an oversight and it is not liftable by a payload change. `TasksView`
reads the whole board at **56 sites**, feeding it to **32 distinct pure
helpers**, and several of those structurally need the rows the renderer HIDES —
which a server-side row cap would take away rather than merely leave
unrendered.

That count is dated to `src/tasksview.ts` **blob `71c0d0b9`**, not to a
commit, and deliberately so: a hand-derived count is valid only for the file it
was derived from, and dating it to a tree makes any later commit — including a
sibling that never touches this file — silently invalidate it. This figure was
54 when first written and this PR's own next commit made it 56, which is the
drift a blob hash removes: it stays checkable until the only thing that can
move the count actually moves. `git rev-parse HEAD:src/tasksview.ts` is the
whole check.

The code states the requirement itself in two places worth quoting:

- `closedSubtrees`, which both `clearedIds` and `settledIds` are built on,
  decides a row's fate with `pred(t) && (children.get(t.id) ?? []).every(holds)`,
  so whether a VISIBLE row is archived depends on every descendant — hidden
  ones included. `clearedIds`' own doc names the consequence: a cleared
  container holding a live child stays on the board, because it is the only
  thing on screen that says where that child lives.
- `visibleRows` WALKS archived subtrees rather than pruning them, so their rows
  are marked seen and cannot resurface as stray top-level rows.

Bounding the row count is therefore a **retention** decision — what may leave
`tasks.json`, on whose authority, and how a human gets it back — not a payload
one. It is #1472, and it wants a human's answer before it wants code.

## 3. `orch_needs_you_list` carries the rows its open items name

The NEEDS-YOU panel fetched the whole board beside its items, every tick and on
every `orch-tasks-changed`, and used it at one site: `linkTask` looks up the
row an OPEN item names and projects six identity/status fields off it. So the
panel held a second full copy of that mostly-historical board to answer a
handful of point lookups — the other half of #1317's item 2, and the half that
*is* liftable without a retention decision.

The read now carries one row per distinct task an OPEN item names, and no
others. `items` is bounded by `needsyou::OPEN_MAX` and each item names at most
one row, so the join is bounded by the human's own queue.

**Open-only is deliberate.** The settled tail renders from the item's own
record and never joins the board; joining it would put the board's growth back
on this read through the retained-resolved cap.

**It also closes a smaller correctness gap.** The panel's items and watermark
came from one read specifically so it could not render this second's rows
against last second's watermark — but the board arrived from a *separate*
parse of a file an agent can rewrite in between. Now all three come from one
read, and `projectPanel` takes the rows off the view rather than as a
parameter, which makes "these came from one read" structural instead of a
convention every call site has to keep.
