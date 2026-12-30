//! The board, inbox, needs-you and to-do tool definitions, written ONCE (#3968).
//!
//! Two tiers list these tools: the orchestrator's (and the delegates, manager
//! and lead filtered from the same list) and a standalone pane's
//! (`solotools`). Each used to read the other's: the solo listing was a filter
//! over the orchestrator tier, so deleting that tier would have deleted the
//! solo one. Now both read their definitions from here. The input schema is one
//! thing and cannot drift between the tiers; the only thing a tier chooses is
//! the PROSE ([`Prose`]), because the orchestrator's descriptions talk to an
//! orchestrator ("your workers", "mark the task blocked") and a solo pane
//! reads its own wording from `solotools::describe`.
//!
//! The to-do tools are the human's own list and read the same to every role,
//! so they take no prose choice and are worded without "group" or
//! "orchestrator".

use serde_json::{json, Value};

use super::solotools;
use super::tool;
use loomux_engine::todo;

/// Whose wording a tool's description carries.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Prose {
    /// The orchestration tiers' long descriptions, kept verbatim.
    Orchestrator,
    /// A standalone pane's: `solotools::describe`, else the same text.
    Solo,
}

/// The description for `name` in `p`'s wording, given the orchestrator's text.
fn pick(p: Prose, name: &str, orchestrator: &'static str) -> &'static str {
    match p {
        Prose::Orchestrator => orchestrator,
        Prose::Solo => solotools::describe(name).unwrap_or(orchestrator),
    }
}

/// `list_tasks`'s definition in `p`'s wording.
pub(super) fn list_tasks(p: Prose) -> Value {
    tool("list_tasks",
            pick(p, "list_tasks", "Read the group's task board as `{ tasks: [...], omitted_done: N, current_sprint: N|null }` — `tasks` is COMPACT rows (order = priority): id, title, status, issue, pr, pr_base, assignee, session, updated_ms, note_count, plus `sprint` and `links` where the row carries them — NO note text. The human sees and edits the full board (with notes) beside your pane. Use note_count to tell whether a task has history worth pulling, then call get_task(id) for that task's full notes. Rows also carry the task's links and a derived `ready`: `deps` (ids this task is BLOCKED ON — ids only) and `related` (non-blocking see-also), plus `ready: true` when the task is `queued`, every one of its deps is `done`, AND every container above it (`parent`, and its parent, up to the top) has all of ITS deps `done` too — you cannot start a slice whose feature is itself still waiting on something. An ancestor's STATUS is never read, only its deps. `ready` is what makes this call the answer to \"what is startable right now\" — top-of-board first among the ready rows — instead of re-deriving the order from prose after a compact. Both link arrays are omitted from a row that has none. Every row also carries `link_etag` — a fingerprint of its `deps`/`related`/`links` as of THIS read (#1349). Hold on to it and pass it back as `upsert_task`'s `expect_link_etag` when you replace any of those three, and a concurrent edit refuses your write instead of being silently overwritten by it. Nothing here auto-flips a status: a queued task with unmet deps simply reads `ready: false`, and because every row's own status, deps and parent are in the same response, WHICH dep is holding it — its own, or one on a container above it — is directly readable, no second call needed. `done` rows are capped at the newest 20 (by updated_ms) by default so a long-lived board's hot read stays proportional to active work, not its whole history — `omitted_done` is always present and names how many `done` rows were left off (0 when nothing was), so a filtered board is never mistaken for the whole one. `current_sprint` is the board's CURRENT numbered batch (#1272) — DERIVED on every read as the lowest `sprint` on any row that is not `done`, and `null` when no open row carries one. It is not stored anywhere and there is no tool that advances it: a sprint completes exactly when its last open row leaves it, so a `blocked` row HOLDS the sprint open until you resolve it or move it on. Work the current sprint to completion before starting later ones — current-sprint rows outrank everything, then later sprints ascending, then the backlog, with the human's board order breaking ties inside a bucket. The rows are NOT re-sorted by any of that; it is a hint you read, exactly like `ready`. Rolling unfinished work into the next sprint is your own per-row `upsert_task(sprint: N+1)` calls, announced in your pane — never silent, never bulk. A row's `links` are its GROUNDING ARTIFACTS (#1273): read them before starting the work, not after. A dropped `done` row is not deleted: get_task(id) and the audit log still have it. Pass `include_all: true` for the full, uncapped board (e.g. reconciling history or auditing). The reply also carries `wip`: the board WIP limits this repo declares in its workflow file, as `[{status, limit, count, enforce}]` — EMPTY for a repo that declares none, which is most of them. Where a cap exists, `count` is how many LEAF rows sit in that status right now (a container is not counted; the work under it is), so `count >= limit` means that status is full and the discipline is to finish or re-status something there before putting more in. Under `enforce: true` it is not a discipline but a refusal: your upsert into that status is rejected. Read `wip` in the SAME call you read the rows — it is what turns `ready` (what CAN be started) into what SHOULD be started next. Rows also carry `parent`/`kind` (the enforced Agile level — see upsert_task) and `children`/`children_done`. An id's prefix says which level it was CREATED at — `e-` epic, `f-` feature, `us-` story, `t-` task or plain row — but `kind` is the authority: a row re-levelled later keeps the id it was minted with, since everything referencing it points at that string. Pass `hot_only: true` for the per-wake re-sync (#1684): it drops every done row from the response — the cap of 20 does not apply and `omitted_done` still names how many were left off — while the default false is unchanged; `hot_only` together with `include_all` is refused."),
            json!({
                "include_all": { "type": "boolean", "description": "true = return every row, bypassing the done-row cap (default false)." },
                "hot_only": { "type": "boolean", "description": "true = NO done rows are returned at all — the cap of 20 does not apply and `omitted_done` still reports how many were left off (default false). Refused together with include_all." },
            }),
            &[])
}

/// `get_task`'s definition in `p`'s wording.
pub(super) fn get_task(p: Prose) -> Value {
    tool("get_task",
            pick(p, "get_task", "Read ONE task's full record, including its note history (capped: only the newest notes are kept verbatim, older ones collapse into one placeholder — the full text of every note is always in this group's audit log regardless). Use this after list_tasks's compact row shows a note_count worth reading. The record carries `link_etag` too (#1349) — the fingerprint of this row's deps/related/links to pass back as upsert_task's `expect_link_etag` if you are about to replace one of those arrays."),
            json!({ "id": { "type": "string", "description": "Task id, e.g. t-3" } }),
            &["id"])
}

/// `list_questions`'s definition in `p`'s wording.
pub(super) fn list_questions(p: Prose) -> Value {
    tool("list_questions",
            pick(p, "list_questions", "Read the questions this group has put to the human: `{ questions: [...], omitted_settled: N }`. Every PENDING question is always listed, oldest first — that is the order they should be answered in — followed by the newest settled ones, with `omitted_settled` naming how many older settled rows were left off (0 when none were). Each row carries id, asker, text, options, task, urgency, status, created_ms, and — once settled — answer, settled_by, settled_ms and (on a dismissal) reason. READ `status` RATHER THAN JUST \"is it settled\": `answered` means the human DECIDED and you act on the answer; `withdrawn` means YOU took it back; `dismissed` means the HUMAN said it no longer matters (#2137) — nothing was decided, so release the hold, un-block the task that cited it, and re-ask only if you still need the decision. A dismissed row carries NO `answer`, ever, and its optional `reason` is the human's note about why it stopped mattering, never a decision to act on. THIS IS YOUR DURABLE MEMORY OF WHAT YOU ARE WAITING ON: read it on session start and after a /compact instead of trying to recall which questions are outstanding, and re-surface a still-pending one in your status updates rather than stalling on it. Read-only."),
            json!({}), &[])
}

/// `list_needs_you`'s definition in `p`'s wording.
pub(super) fn list_needs_you(p: Prose) -> Value {
    tool("list_needs_you",
            pick(p, "list_needs_you", "Read what this group has put in front of the human to LOOK at: `{ items: [...], omitted_resolved: N }`. These are NEEDS-YOU items — a demo parked for the human to go run, or a request for their feedback — and they are a DIFFERENT registry from `list_questions`: a question wants a DECISION that releases held work, an item wants the human's EYES and releases nothing. The human's panel shows both together, so read both when you work out what is outstanding. Every OPEN item is always listed, oldest-raised first, followed by the newest resolved ones, with `omitted_resolved` naming how many older resolved rows were left off (0 when none were). Each row carries id, kind (`demo` or `feedback`), raiser, text, task, urgency, status, created_ms, and — once resolved — resolved_ms, resolved_by and `had_resolution`. READ `resolved_by` RATHER THAN JUST `status`: `webview` means the human actually looked and cleared it, `dismissed:webview` means the human said the ask no longer matters and did NOT look (#2137), `board:<new-status>` means the linked task moved on and the ask went moot, and `withdrawn:<agent>` means the raiser took it back — four quite different facts about whether the human ever saw the thing, and only the first is an acknowledgement. A dismissal is a signal about the ASK: do not raise the same one again unless something changed. `had_resolution: true` says the human left words with the close — a close-out note on a `webview` resolve, a reason on a `dismissed:webview` one; either way the text itself is delivered into the ORCHESTRATOR's pane rather than carried here, so ask for it rather than inventing one. THIS IS YOUR DURABLE MEMORY OF WHAT YOU HAVE PARKED: it survives a /compact and a restart, so read it on session start instead of trying to recall which demos are still waiting on the human. Read-only — nothing on this surface can resolve an item."),
            json!({}), &[])
}

/// `upsert_task`'s definition in `p`'s wording.
pub(super) fn upsert_task(p: Prose) -> Value {
    tool("upsert_task",
                pick(p, "upsert_task", "Create (omit id, title required) or update a task on the shared board. status: queued | in-progress | review | pr | prototype | human-testing | done | blocked. Use `prototype` for a demo-gated draft the human will decide whether to promote — the board shows them a Proceed button, and clicking it prompts you to run the full production build. Record `demo_path` (the worktree path the demo runs from) in the SAME call whenever you park a task at `prototype` or `human-testing` — it retires the ad-hoc \"prepped a worktree, pinged the pane\" pattern by telling the human exactly where to go run it. Keep the board current — it is the human's window into your queue. Record `pr_base` (the branch the PR targets) in the SAME call you record `pr`: the board reads it to tell a merge into the default branch from a sub-PR into an integration branch, and without it the human is shown the conservative default-branch warning either way. note appends a timestamped note. `deps`/`related` record ORDERING STRUCTURE that would otherwise live only in your context and your set_state prose: set `deps` whenever a plan implies one task must finish before another, and read it back as `ready` on list_tasks instead of re-deriving the queue after a compact. Both arrays REPLACE (they are not appends): omit one to leave it untouched, pass [] to clear it. Every id must name a live task on this board — an unknown id, a self-link, or a dep edge that would close a CYCLE is rejected outright (the error names the cycle path), and deleting a task strips its id from every other task's links in the same write. Only `done` satisfies a dep; `related` never blocks anything. `claim: true` (id required) is how you assign work: it refuses unless the task is still `queued`, is unassigned or already assigned to this same agent, and has every dep `done` — then sets assignee + status:in-progress in ONE guarded write, so a re-read after a compact can never hand the same task to a second worker. Re-claiming a task the same agent already holds is an idempotent no-op, so \"did my claim land before the compact?\" is safe to just ask again. A refused claim is the board telling you the task is taken or blocked; read the error, don't retry it as a plain assignee write. `parent`/`kind` give the board HIERARCHY, which is containment where `deps` is ordering — orthogonal (a dep may cross subtrees; nesting is never itself an edge) but not independent, since readiness reads both, and you will normally want both. THE AGILE LADDER IS ENFORCED, not advisory: an `epic` is top-level only, a `feature` must sit inside an epic, a `story` inside a feature, a `task` inside a story (the task level is optional — a story with no tasks under it is complete work, not a gap). A write that breaks the ladder is REFUSED, in both directions — re-levelling a row is refused if it would invalidate its own container OR anything inside it — and the error names both ways out (nest it under the right level, or clear the level). A row with NO `kind` is exempt from all of that and may sit anywhere: that is the flat board, it keeps working exactly as it always did, and it is the right shape when the work has no hierarchy worth describing. So the pattern is top-down: create the epic first (`kind: \"epic\"`, no parent), then each feature with `kind: \"feature\", parent: \"<the epic>\"`, then each concrete slice as a `story` inside its feature with per-slice `deps` for the order they must land in. That way one list_tasks answers both \"what is this work made of\" and \"what is startable right now\" — `ready` at slice granularity, instead of you re-deriving the queue from prose after a compact. Rows carry `children`/`children_done` counts so you can see a container's progress without walking the board yourself. A NEW row's id carries its level (`e-3` epic, `f-4` feature, `us-5` story, `t-6` task or plain row) — one shared counter, so the number is unique across all four and a wrong prefix names nothing rather than someone else's row. That prefix is fixed at creation: re-levelling a row never rewrites its id (every dep, container, audit line and session note pointing at it would break), so on a row whose level changed later the `kind` field is the truth and the prefix is only where it started. A container is ordinary claimable work. Hierarchy is read as a HINT — a slice under a container with unmet deps reads `ready: false` — and never as a gate: no permission, no merge decision, and not even `claim` reads it (a claim is judged on the row's OWN deps). BOARD WIP LIMITS (#1175): a repo may cap how many items may sit in a status at once (`board.wip` in this repo's workflow file — `list_tasks` reports the caps and the live counts as `wip`). Most repos declare none, and then nothing here changes. Where a cap exists, a write that MOVES a task INTO that status past its cap either warns (the default — the write lands and orrerix tells you the board is over) or, under `enforce: true`, is REFUSED with an error naming the cap, the count and the rows already there. A refusal is not a retry: finish or re-status one of the named rows, or leave this task where it is. A write is judged on the board it PRODUCES: a cap fires when a status ends up over its limit AND this write is what raised it. So editing a task already in a full status lands, every move OUT lands, and `claim: true` raises `in-progress`, which is the point (it is what stops a queue of started work growing while review debt piles up). Because only LEAF rows count, `parent` moves counts too: nesting a row under another in the same write stops that other row being counted, and un-nesting the last child out of a container makes the container countable again — which can put a status over its cap with nothing having changed status at all. `done` can never be capped. SPRINTS (#1272): `sprint` groups rows into numbered batches — Sprint 1, 2, 3 — which are deliberately NOT time-boxed: the number replaces the calendar, so there is no start date, end date or duration anywhere. Pass an integer >= 1 to assign, `0` to clear a row back to the backlog (0 is the numeric counterpart of the empty string on `pr`/`kind`; a negative or fractional value is refused rather than rounded). Numbers need not be contiguous and need not start at 1. `list_tasks` reports the derived `current_sprint` — the LOWEST sprint carried by any row that is not `done` — and that derivation is the whole mechanism: there is no stored marker to advance and no `advance_sprint` tool, so a sprint completes exactly when its last open row leaves it. A `blocked` row HOLDS its sprint current; rolling work forward is your own per-row `upsert_task(sprint: N+1)` calls, one per row, each individually audited, announced in your pane. Never move a row's sprint silently. SPRINT GATES NOTHING — not `ready`, not `claim`, not WIP, not any permission. It is a SELECTION hint: current-sprint rows rank above everything else, later sprints ascending, backlog last, with board order breaking ties WITHIN a bucket. Neither `list_tasks` row order nor the stored array is re-sorted by it; you read the hint, exactly as you read `ready`. GROUNDING LINKS (#1273): `links` records the ARTIFACTS THAT GOVERN a task — the requirement it must satisfy, the spec, the design note constraining the approach, a test case pinning the behaviour, a doc it must keep true. Each entry is `{type, target, label?}` with type one of requirement | spec | design-note | test-case | doc | link, `target` an issue/PR ref, repo path or URL, and `label` an optional one-line gloss. Set them when you create the task, so the grounding is on the row before anyone picks it up — an agent that has to rediscover what governs a task from scratch is how a relevant requirement gets missed. Replaces the whole array; omit = untouched, [] = clear. At most 32 per task, target <= 512 chars, label <= 120. These are EXTERNAL artifacts and are never existence-checked (a target is shape-validated only, so the board stays editable offline) — a target naming a live task on THIS board is refused, because that is `deps` (blocking) or `related` (see-also), not grounding. Links never affect readiness or ordering: they are context, not structure. WHOLE-ARRAY REPLACES AND THE STALE-SNAPSHOT GUARD (#1349): `deps`, `related` and `links` all REPLACE, which means a replace composed from a list you read EARLIER silently discards anything written to those arrays in between — the human clicking ✕ on a link the board painted before you added yours, or your own pre-compact read. Every row you read carries a `link_etag` fingerprinting exactly those three arrays; pass it back as `expect_link_etag` and the write is REFUSED (nothing written, the error names both tokens) if any of the three moved since. Omitting it keeps the old last-writer-wins behaviour, so nothing you already do breaks — but pass it whenever the read and the write are separated by more than a couple of lines. On a refusal: re-read the row and re-apply your intent to the CURRENT array, never resend the array you had."),
                json!({
                    "id": { "type": "string", "description": "Existing task id; omit to create" },
                    "title": { "type": "string" },
                    "status": { "type": "string", "enum": ["queued", "in-progress", "review", "pr", "prototype", "human-testing", "done", "blocked"] },
                    "issue": { "type": "string", "description": "GitHub issue ref, e.g. #12" },
                    "pr": { "type": "string", "description": "PR ref or URL" },
                    "pr_base": { "type": "string", "description": "Branch the PR targets, as gh reports it (`gh pr view --json baseRefName`): `main`, `integration/581`, … Record it whenever you record `pr` — it is what lets the human's board say \"sub-PR into integration/581\" instead of warning about the default-branch merge gate on a PR that isn't one. DISPLAY METADATA ONLY: nothing gates on it, orrerix re-resolves the real base ref live for every merge decision, so a wrong value here misleads a human rather than opening a merge." },
                    "demo_path": { "type": "string", "description": "Worktree path where a demo of this item lives, e.g. \"C:/Projects/loomux-worktrees/<branch>\" — record it whenever you park a task at `prototype` or `human-testing` so the human can go run it directly instead of you pinging a pane. Prefer the worktree you actually built the demo in (often an integration-branch worktree, not any single worker's cwd) — explicit beats inferred. Omit = untouched, EMPTY STRING = clear, same rule as `pr`. DISPLAY METADATA ONLY: nothing gates on it." },
                    "description": { "type": "string", "description": "One or two PLAIN-TEXT sentences saying what this row IS, for the HUMAN reading a board they did not build — the field to use when a title alone does not say what the work is or why it exists. Write it for someone with no context: what the change is, and what it is for. Never markdown, never a status update, never a plan; the board paints it verbatim as one line. Surrounding whitespace is TRIMMED (so a trailing newline off a paste is fine, and is not stored), and a control character INSIDE the text — a newline or a tab between two sentences — is REFUSED rather than flattened, so two lines are never silently welded into one. At most 500 characters, and an over-long value is REFUSED rather than cut, so the last sentence cannot be silently lost — put anything longer in a `note` or a grounding `link`. Omit = untouched, EMPTY STRING = clear, same rule as `pr`. IT IS NOT ON THE COMPACT ROW: `list_tasks` does not carry it, deliberately, because it is written for a human and would otherwise ride every row of every board read; `get_task(id)` is where you read one back. DISPLAY METADATA ONLY: nothing gates on it." },
                    "assignee": { "type": "string", "description": "Agent id working on it" },
                    "session": { "type": "string", "description": "Worker session id for this task (enables follow-up resume)" },
                    "note": { "type": "string", "description": "Note to append" },
                    "deps": { "type": "array", "items": { "type": "string" }, "description": "Task ids this task is BLOCKED ON, e.g. [\"t-3\",\"t-5\"]. Replaces the whole array; omit = untouched, [] = clear. Must name live tasks on this board; cycles are rejected." },
                    "related": { "type": "array", "items": { "type": "string" }, "description": "Non-blocking see-also task ids. Same replace/untouched/clear rule as deps; never affects readiness." },
                    "parent": { "type": "string", "description": "Task id this one sits INSIDE — its epic/feature/container. Omit = untouched, EMPTY STRING = clear (promote to top level), same rule as pr. Must name a live task on this board; a self-parent, a chain that would loop (reparenting under your own descendant), a chain deeper than 4 levels counting whatever this row already carries below it, and a parent that also appears in this row's deps/related are all rejected outright, with the error naming the path. If this row carries a `kind`, the container must be the level directly above it (epic ⊃ feature ⊃ story ⊃ task) or the write is refused; a row with no `kind` may be nested anywhere. Containment is NOT ordering — but readiness climbs it: a row reads `ready: false` while ANY container above it still has unmet `deps` of its own, since you cannot start a slice whose feature is itself waiting. An ancestor's STATUS is never read, so a child of a container merely marked `blocked` IS still startable. Express ordering with `deps`; use `parent` for where the work belongs." },
                    // `""` is in the enum on purpose (rev-611 NB1): it is the
                    // CLEAR, the same rule `pr`/`parent` use, and a client that
                    // enforces the enum could otherwise never reach the
                    // affordance this very description documents. The backend
                    // agrees — its trim-then-check carve-out treats `""` as the
                    // clear rather than as an invalid kind.
                    "kind": { "type": "string", "enum": ["epic", "feature", "story", "task", ""], "description": "Agile level for this row. Omit = untouched, EMPTY STRING = clear the level (which is why \"\" is in the enum). ENFORCED, in both directions: epic = top level only, feature inside an epic, story inside a feature, task inside a story — so setting this is refused unless this row's `parent` already agrees AND every row already inside this one still agrees with the new level. Setting it on a NEW row also picks that row's id prefix (e-/f-/us-/t-); on an existing row it never rewrites the id. Clearing it makes the row exempt from the ladder — legal anywhere, which is what a plain work item on a flat board is. A container is ordinary claimable work like any other row." },
                    // #1272. `integer` rather than `number` so a client that enforces the
                    // schema refuses 1.5 before it reaches the parser; the parser refuses
                    // it again regardless, since a schema is documentation to a model and
                    // never a gate. `minimum: 0` — not 1 — because 0 is the CLEAR, exactly
                    // as `""` sits in the `kind` enum above and for the same reason: a
                    // client enforcing the schema could otherwise never reach the
                    // affordance this very description documents.
                    "sprint": { "type": "integer", "minimum": 0, "description": "Numbered work batch this row belongs to (NOT a timebox — no dates). Integer >= 1 assigns; 0 CLEARS it back to the backlog; omit = untouched. Negatives and fractions are refused. The current sprint is DERIVED (lowest sprint on any non-done row) and reported by list_tasks as `current_sprint` — there is no stored marker and no advance tool, so a sprint completes when its last open row leaves it, and a blocked row holds it open. Rolling over is one upsert_task per row, each audited. Gates NOTHING: it ranks what you should pick up next, above board order, and never re-sorts the rows or blocks a claim." },
                    // #1273. An object array — `ask_human`'s `options` is the one existing
                    // precedent for that shape on this surface.
                    "links": { "type": "array", "maxItems": 32, "items": { "type": "object", "required": ["type", "target"], "properties": { "type": { "type": "string", "enum": ["requirement", "spec", "design-note", "test-case", "doc", "link"] }, "target": { "type": "string", "description": "Issue/PR ref (#123), repo path (docs/design/x.md), or URL" }, "label": { "type": "string", "description": "Optional one-line gloss" } } }, "description": "Grounding artifacts that GOVERN this task — the requirement, spec, design note, test case or doc an agent must read before starting. Replaces the whole array; omit = untouched, [] = clear. Max 32 entries, target <= 512 chars, label <= 120. Targets are EXTERNAL (issue/PR refs, repo paths, URLs) and never existence-checked; a target naming a live task on this board is refused — use deps/related for that. Never affects readiness or ordering: context, not structure." },
                    // #1349. Optional, so every existing caller keeps working —
                    // see the tool description for when passing it is the
                    // difference between a refusal and a silent loss.
                    "expect_link_etag": { "type": "string", "description": "OPTIMISTIC-CONCURRENCY GUARD on this row's three replace-wholesale arrays (deps, related, links). Pass the `link_etag` the row carried in the list_tasks/get_task you composed your new array FROM: if any of the three has changed since, the whole write is REFUSED and nothing is written, instead of your array silently replacing an edit you never saw. Omit it and the write lands unguarded, exactly as it always did. Use it whenever the read and the write are separated by anything — a human's board, another agent, your own compact." },
                    "claim": { "type": "boolean", "description": "Atomically claim this task (needs id): guarded on queued + unassigned-or-mine + all deps done, then sets assignee (defaults to you) and status:in-progress in one write. Don't pass a conflicting status with it." },
                }),
                &[])
}

/// `remove_task`'s definition in `p`'s wording.
pub(super) fn remove_task(p: Prose) -> Value {
    tool("remove_task", pick(p, "remove_task", "Delete a task from the shared board. It never cascades: any task whose `parent` was this one is PROMOTED to the nearest surviving ancestor (top level if the whole chain went) in the same write, so deleting a container removes the grouping and never the work items inside it — with their PR and session refs intact. Its id is likewise stripped from every other task's deps/related in that same write."),
                json!({ "id": { "type": "string" } }), &["id"])
}

/// `withdraw_question`'s definition in `p`'s wording.
pub(super) fn withdraw_question(p: Prose) -> Value {
    tool("withdraw_question",
                pick(p, "withdraw_question", "Take back a pending question that has been overtaken by events — the decision made itself, the work was dropped, or you found the answer elsewhere. The question is marked withdrawn rather than deleted, so a human who was part-way through answering can see what became of it. Refuses a question that is already answered or already withdrawn (you are told which). Withdraw generously: a stale question in the human's inbox costs their attention and teaches them the inbox is noise."),
                json!({
                    "id": { "type": "string", "description": "Question id, e.g. q-3 — from ask_human's reply or list_questions." },
                }),
                &["id"])
}

/// `withdraw_attention`'s definition in `p`'s wording.
pub(super) fn withdraw_attention(p: Prose) -> Value {
    tool("withdraw_attention",
                pick(p, "withdraw_attention", "Take back a needs-you item the human no longer needs to look at — the demo was scrapped, the feedback arrived another way, the ask was overtaken by events. The item is settled as `withdrawn:<your agent id>` rather than deleted, so a human part-way through looking can still see what became of it, and so it is never mistaken for their own acknowledgement. Refuses an item that is already resolved (you are told which), and refuses an id this group does not have. Withdraw generously: a stale row in the human's queue costs their attention and teaches them the queue is noise. This is NOT resolving — nothing on this surface can do that. Withdrawing takes back YOUR OWN group's ask; resolving is the human saying they looked."),
                json!({
                    "id": { "type": "string", "description": "Item id, e.g. n-3 — from request_attention's reply or list_needs_you." },
                }),
                &["id"])
}

/// The seven `todo_*` tools, in the order every tier lists them.
pub(super) fn todo_tool_defs() -> [Value; 7] {
    [
        tool("todo_list",
            "Read the human's To-Do list — the personal list they keep in orrerix's To-Do pane, NOT the repository's task board (that is `list_tasks`, and the two are unrelated: a board task is this repository's work, a to-do is the human's own). Rows come back compact: id, title, status, due_ms, priority, important, tags, steps_done/steps_total, updated_by. Tombstoned items are never returned. USE THIS BEFORE WRITING ANYTHING — an item you were about to add is often already there, and `todo_update` on the existing one beats a second row saying the same thing. `scope` picks WHICH list: `workspace` (the default) is this project's list, keyed on this pane's own repo; `global` is the one list that follows the human everywhere. You cannot name another project's list. Completed items are omitted unless you pass `include_done: true`. `query` filters on the title and notes: whitespace-separated terms, ALL of which must match (substring, case-insensitive).",
            json!({
                "scope": { "type": "string", "enum": ["global", "workspace"], "description": "Which list to read. `workspace` (default) = this project's list, resolved from THIS pane's repo. `global` = the human's everywhere list." },
                "include_done": { "type": "boolean", "description": "true = include completed items (default false)." },
                "query": { "type": "string", "description": "Whitespace-separated terms; every term must appear (case-insensitive substring) in the title or notes." },
            }),
            &[]),
        tool("todo_get",
            "Read ONE to-do in full — notes, steps, tags, due/remind times, and who last touched it — after `todo_list`'s compact row showed you something worth opening. It also carries `rev`, which is the value to pass back as `todo_update`'s `if_rev` so a concurrent edit refuses your write instead of being silently overwritten by it. An id outside {the global list, your own workspace's list} is `unknown todo: <id>`, exactly as an id that never existed is.",
            json!({ "id": { "type": "string", "description": "To-do id, e.g. td-9f3a1c2e7b4d5a60." } }),
            &["id"]),
        tool("todo_add",
            "Add one item to the human's To-Do list. WRITE IT AS THE HUMAN WILL READ IT LATER, with no context from this conversation: a title that says what to do, and notes carrying the issue/PR number, the file, or whatever makes it actionable in a month. `scope` defaults to `workspace` — this project's list, resolved from this pane's repo — which is almost always right for something you noticed in the code; use `global` only for something genuinely not about this project. The item records YOU as its author, so the human can see which agent added it. Caps refuse rather than truncate (title 500 chars, notes 20 KB, 20 tags, 100 steps, 5,000 live items per list) and every refusal is audited: a truncated title is a silent loss, a refusal is something you can act on now. `steps` is a plain list of step TITLES, in order.",
            json!({
                "scope": { "type": "string", "enum": ["global", "workspace"], "description": "Which list to add to. `workspace` (default) = this project's list; `global` = the human's everywhere list." },
                "title": { "type": "string", "description": "What to do, in the human's words. Required, non-blank, at most 500 characters." },
                "notes": { "type": "string", "description": "The detail that makes it actionable later — issue/PR numbers, file paths, what you saw. At most 20 KB." },
                "due_ms": { "type": "integer", "description": "Due date, unix milliseconds." },
                "remind_ms": { "type": "integer", "description": "In-app reminder time, unix milliseconds. Defaults to nothing; the pane derives one from `due_ms` when you omit it." },
                "priority": { "type": "integer", "minimum": 0, "maximum": 3, "description": "0 (none) to 3 (highest). Outside that range is refused, not clamped." },
                "important": { "type": "boolean", "description": "true = starred into the human's Important view." },
                "tags": { "type": "array", "items": { "type": "string" }, "description": "Free-text tags, at most 20." },
                "steps": { "type": "array", "items": { "type": "string" }, "description": "Sub-step titles, in order — at most 100. Each becomes an unchecked step." },
                "my_day": { "type": "integer", "description": "Unix ms at the local midnight of the day to put this in My Day for. Omit unless the human asked for today." },
            }),
            &["title"]),
        tool("todo_update",
            "Edit one to-do — this is how you GROOM the list: re-title something vague, add the notes that make it actionable, set a due date or a priority, split the work into steps. Every field is optional and an omitted one is LEFT ALONE, so a call that sends only `notes` changes only the notes. PASS `if_rev` WHENEVER YOU ARE EDITING AN ITEM YOU DID NOT JUST CREATE: it is the `rev` you read in `todo_get`/`todo_list`, and if the human (or another agent) has touched the item since, your write is refused with `conflict: <id> is at rev N (you sent M)` instead of quietly replacing their edit — re-read the item and re-apply your intent to what is there NOW, never resend what you had. `tags` and `steps` REPLACE the whole array, so read the item first and send the full list you want. A step with an `id` is the existing step (kept, with anything a newer build wrote on it); a step with no `id` is a new one. `order_after` moves the item within its list: an id to put it after, or null for first.",
            json!({
                "id": { "type": "string", "description": "To-do id to edit." },
                "if_rev": { "type": "integer", "description": "The `rev` you read this item at. A mismatch REFUSES the write and names both revs. Pass it whenever the read and the write are separated by anything." },
                "title": { "type": "string", "description": "New title. Non-blank, at most 500 characters." },
                "notes": { "type": "string", "description": "New notes, replacing what is there. At most 20 KB." },
                "due_ms": { "type": ["integer", "null"], "description": "New due date in unix ms, or null to clear it." },
                "remind_ms": { "type": ["integer", "null"], "description": "New reminder time in unix ms, or null to clear it." },
                "my_day": { "type": ["integer", "null"], "description": "Unix ms at local midnight to put this in My Day for, or null to take it out." },
                "priority": { "type": "integer", "minimum": 0, "maximum": 3, "description": "0 to 3." },
                "important": { "type": "boolean", "description": "Star or un-star it." },
                "tags": { "type": "array", "items": { "type": "string" }, "description": "REPLACES the whole tag list. At most 20." },
                "color": { "type": ["string", "null"], "description": format!("The human's colour label for this row — one of {} — or null to clear it. Leave it alone unless the human asked: it is THEIR way of grouping the list, not a status.", todo::COLORS.join(", ")) },
                "steps": { "type": "array", "items": { "type": "object" }, "description": "REPLACES the whole step list, in order: `[{\"id\": \"st-…\", \"title\": \"…\", \"done\": false}]`. Keep an existing step's `id` to keep the step; omit `id` for a new one. At most 100." },
                "order_after": { "type": ["string", "null"], "description": "Move this item directly after the to-do with this id, or null to move it to the top of its list." },
            }),
            &["id"]),
        tool("todo_complete",
            "Tick a to-do off, or un-tick one. Steps are left exactly as they are — this is the item's own status, not a cascade. COMPLETE SOMETHING ONLY WHEN YOU KNOW IT IS ACTUALLY DONE (the PR you added it for merged, the thing it asked for is in the tree): this is the human's list, and an item ticked off on an assumption is one they will never look at again.",
            json!({
                "id": { "type": "string", "description": "To-do id." },
                "done": { "type": "boolean", "description": "true = completed, false = back to open." },
            }),
            &["id", "done"]),
        tool("todo_delete",
            "Soft-delete one to-do: it disappears from every view and the record survives 30 days, so the human can get it back. ONE AT A TIME AND ONLY WHEN ASKED. This is the human's own list, not your workspace — an item that turned out to be unnecessary is `todo_complete`, and an item that is wrong is `todo_update`. Never sweep the list, never clear a scope, and never delete something you did not add unless the human said to. Deleting an already-deleted id is `unknown todo`, the same as an id that never existed.",
            json!({ "id": { "type": "string", "description": "To-do id to delete." } }),
            &["id"]),
        // #3263 S5 — THE SEVENTH TOOL, and the capability argument the design
        // note's "No seventh tool" section asked whoever took it to make.
        //
        // It is NOT a second way to do anything, which is the ground that
        // section rejected a "split" tool on: it is the only way to reach an op
        // nothing else reaches, and without it an agent cannot undo its own
        // todo_delete — which is precisely what a soft tombstone was for.
        // The open question that section raised is answered in the DESCRIPTION
        // rather than in code, deliberately: whether an agent may revive a row
        // a HUMAN deleted is a judgement about intent, not a fact the engine
        // can check (the store records who deleted it, but "the human meant it"
        // is not derivable from that). Enforcing it in Rust would also refuse
        // the legitimate case where the human asks for it back.
        tool("todo_restore",
            "Un-delete a to-do you (or another agent) soft-deleted — the one op `todo_delete` had no way back from. USE IT WHEN YOU DELETED THE WRONG THING, and essentially never otherwise: a row the HUMAN deleted is a decision they made about their own list, so reviving it needs them to have asked. A tombstone survives 30 days and then the next write drops it; after that the id reads back as `unknown todo: <id>`, exactly as an id that never existed does, and there is nothing to restore. Three other refusals, and each says what to do: `unknown todo: <id>` also means an id outside {the global list, your own workspace's list} — it is not yours to touch, not missing; `refused: restore <id> is not deleted` means the item is live already, so you wanted `todo_update`; and the same `items` cap an add hits means the list is full, because a restore puts a live item back exactly as an add does. A restored item comes back with everything it had — notes, steps, tags, due and reminder times, its place in the order — because a delete here is a tombstone rather than an erase.",
            json!({ "id": { "type": "string", "description": "To-do id to restore." } }),
            &["id"]),
    ]
}

/// `ask_human`'s definition, written once because TWO tiers list it: the
/// orchestrator's, and the liaison's second hint-keyed widening (#1091 slice
/// E). Shared for the reason `group_usage_tool` is — two copies of a
/// description this long drift, and the two panes that can pose a question
/// reading different accounts of what makes a good one is exactly the
/// authoring-standard split the single funnel exists to prevent.
///
/// The description is written for the orchestrator and then says, in its own
/// paragraph, which of its sentences a liaison must read differently: a liaison
/// writes no board row, cannot withdraw, and — because `answer_question`
/// delivers through `deliver_to_orchestrator` — is not the pane the answer
/// notice arrives in. Naming those three in the tool text rather than only in
/// `docs/design/liaison.md` is deliberate: the description is what the pane
/// actually reads.
pub(super) fn ask_human_tool_for(p: Prose) -> Value {
    tool("ask_human",
        pick(p, "ask_human", "Put a question to the human WITHOUT BLOCKING, and keep orchestrating. This returns a question id IMMEDIATELY — it does not wait for an answer and never can. USE THIS INSTEAD OF YOUR CLI'S OWN INTERACTIVE QUESTION DIALOG, always: while such a dialog is on your screen this pane cannot take ANY delivery, so every worker report, review verdict and merge request queues behind it — one question asked while the human is away has already stalled a whole fleet overnight, and that incident is why this tool exists. After calling it: mark the affected board task `blocked` citing the returned id, then GO DO OTHER WORK — review, dispatch, merge, everything not gated on this answer. The answer arrives later as an `[orrerix] answer to q-N (via <source>): …` notice typed into this pane, at which point you un-block ONLY the task that was waiting on it. If nothing arrives, the question simply stays pending: read `list_questions` (it survives a /compact and an app restart, so it is your memory of what is outstanding, not your context), re-surface it in your next status update, and keep working. WHAT MAKES A GOOD QUESTION: self-contained — the human may read it away from the machine, with no pane in front of them. State the decision you need and what turns on it; cite the issue or PR by number for the detail rather than pasting diffs, file contents or logs; never include secrets. Give `options` when the decision really is a choice between named alternatives — it is what lets an answering surface offer buttons instead of prose — and give each one a `description` when the label alone does not carry the trade-off. THE HUMAN CAN ALWAYS TYPE THEIR OWN ANSWER INSTEAD: your options are the alternatives you thought of, and the one that matters is often the one you did not list, so leave `allow_free_text` at its default unless the options are genuinely exhaustive. Use `select: \"multi\"` only when the ask really is \"which of these\" rather than \"which one\". Give `task` so the answer can be tied back to the board row it releases. You cannot answer your own question, and neither can any other agent: answers only ever enter through surfaces the human controls. \
         \
         IF YOU ARE THE LIAISON, three of the sentences above are the orchestrator's and not yours, and this is the whole of the difference. (1) You write no board row — say what is outstanding in your own pane instead, and never ask the orchestrator to mark one on your behalf. (2) The answer notice is delivered to the ORCHESTRATOR's pane, not yours, because un-blocking the work is what an answer is for; `list_questions` is how you see what became of a question you asked, and it is durable across your own compact and a restart. (3) You cannot `withdraw_question` — that settles a row, and a row you no longer need is one you tell the orchestrator about. Everything else is yours exactly as written, and this tool is the reason a decision the human should make LATER, away from this pane, does not have to be a line of scrollback they never scroll back to."),
        json!({
            "text": { "type": "string", "description": "The question, self-contained and standing on its own away from this machine. Max 2000 characters — this is a decision to ask, not a briefing to paste; cite issue/PR numbers for the context." },
            "options": {
                "type": "array",
                // A bare string OR {label, description?} — the string
                // form is what Q1 took and is still what gets stored
                // when there is no description, so an old caller's
                // call shape is unchanged (#1091).
                "items": { "anyOf": [
                    { "type": "string" },
                    { "type": "object", "properties": {
                        "label": { "type": "string" },
                        "description": { "type": "string" },
                    }, "required": ["label"] }
                ] },
                "description": "Named alternatives, when the decision is a choice between them (max 8). Each is either a bare string, or {\"label\": \"…\", \"description\": \"…\"} when the label alone does not carry what picking it costs — label max 200 characters, description max 500 (the trade-off in a line, not the case for it; cite the issue or PR for that). Omit for an open question — do not invent options to fill the field.",
            },
            "select": { "type": "string", "enum": ["single", "multi"], "description": "How many of your options the human may pick. Default \"single\" — a question is a decision. \"multi\" when the ask really is \"which of these\" rather than \"which one\". Needs `options` (it describes them); an unrecognized value is rejected, never treated as single." },
            "allow_free_text": { "type": "boolean", "description": "Whether the human may type their own answer instead of picking one of your options. DEFAULT TRUE, and leaving it there is almost always right — the answer worth having is often the alternative you did not think to list. Pass false only when your options are genuinely exhaustive; it needs `options`, because a question offering neither options nor free text leaves the human nothing to answer with." },
            "task": { "type": "string", "description": "The board task id this question is holding up, e.g. \"t-7\". Record it whenever there is one: it is what lets the answer release exactly one task instead of leaving you to work out which. A liaison writes no board row and may still pass one it read from `list_tasks`." },
            "urgency": { "type": "string", "enum": ["normal", "high"], "description": "How loudly this should reach the human. Default \"normal\". An unrecognized value is rejected, never treated as normal." },
        }),
        &["text"])
}

/// [`ask_human_tool_for`] in the orchestration tiers' wording — what every call site outside
/// `solotools` wants.
pub(super) fn ask_human_tool() -> Value {
    ask_human_tool_for(Prose::Orchestrator)
}

/// `request_attention`'s definition, written once because TWO tiers list it:
/// the orchestrator's, and the manager's enumerated surface (#1161 M2).
/// Shared for the reason [`ask_human_tool`] and [`group_usage_tool`] are — two
/// copies of a description this long drift, and the two panes that can raise an
/// item reading different accounts of what makes a good one is exactly the
/// authoring-standard split a single funnel exists to prevent.
///
/// **Why the manager gets this at all.** `docs/design/liaison.md` states the
/// trip-wire that fired here and names its own answer: the human-facing pane's
/// raise belongs to `Role::Manager`'s enumerated surface, not to a third row on
/// the liaison's table. `mcp.rs`'s own `request_attention` arm says the same. So
/// this grant is not a widening this slice chose — it is the promise two shipped
/// surfaces already made, and M2 is the slice that owns the surface they named.
///
/// The manager is the pane that most needs it and least has an alternative: it
/// takes no delivery, so nothing can poke it, and it acts only when its human
/// speaks to it. When that human is away, a durable NEEDS-YOU row is the only
/// surface it has. `withdraw_attention` is NOT granted with it, on
/// `withdraw_question`'s precedent — withdrawing settles ANY open row, not only
/// your own, and a raise the manager no longer needs is one it names to the
/// orchestrator.
pub(super) fn request_attention_tool_for(p: Prose) -> Value {
    tool("request_attention",
        pick(p, "request_attention", "Put something in front of the human to LOOK at, WITHOUT BLOCKING, and keep orchestrating. Returns an item id (`n-N`) immediately and never waits. THIS IS NOT `ask_human`, and the difference decides which one you want: a question wants a DECISION and the answer RELEASES the work that was waiting on it; an item wants the human's EYES and releases nothing. 'Which of these two shapes should this take?' is a question. 'The demo is parked in this worktree, go run it' and 'tell me whether this feels right' are items. Asking the wrong one is not fatal — both reach the same panel — but a question the human answers un-blocks a task, and an item they clear does not. kind `demo`: something is BUILT and parked for them to run. It REQUIRES `task`, because the panel opens that board row to show what to run and from where — and the row is what carries `demo_path`, so record that on the task before you raise. kind `feedback`: you want an opinion — on a direction, a shape, a trade-off. `task` is optional there, since an opinion can be wanted before any row exists; give it whenever there is one. YOU USUALLY DO NOT NEED TO RAISE A DEMO AT ALL. Moving a task INTO `prototype` or `human-testing` raises its demo item for you, and moving it out resolves that item — so park the row and the item follows. Raising `demo` for a task that already has one open therefore returns THE EXISTING ITEM'S id and KEEPS ITS TEXT, discarding yours; the reply says so plainly when that happens. If your ask is genuinely different from 'this is parked, go look', it is `feedback`, not a second demo. WHAT MAKES A GOOD ITEM: self-contained, like a good question — the human may read it away from the machine. Say what to look at and what you want back; cite the issue or PR by number rather than pasting diffs, files or logs; never include secrets. Max 2000 characters, and an over-long body is REFUSED rather than cut, so the point cannot be silently lost. AFTER CALLING IT: go do other work. Nothing is gated on this. `list_needs_you` is your durable memory of what is still parked — it survives a /compact and a restart — and if the ask is overtaken by events, `withdraw_attention` takes it back rather than leaving it in the human's queue. YOU CANNOT RESOLVE AN ITEM, and neither can any other agent: clearing it is the human saying they have looked, and it only ever enters through surfaces they control."),
        json!({
            "kind": { "type": "string", "enum": ["demo", "feedback"], "description": "`demo` = something built and parked for the human to RUN (requires `task`). `feedback` = you want their opinion on a direction or a shape (`task` optional). An unrecognized value is rejected, never defaulted — filing a demo as feedback silently changes what the human is being asked to do." },
            "text": { "type": "string", "description": "What to look at and what you want back, standing on its own away from this machine. Max 2000 characters — REFUSED rather than truncated if you go over; cite the issue or PR for the detail." },
            "task": { "type": "string", "description": "The board row this is about, e.g. \"t-7\". REQUIRED for `demo` and recommended for `feedback`. It must name a LIVE row on this board, for two different reasons. The panel joins that row live to show the human what to go look at, so a phantom id leaves them a card with a dead link. And for `demo` it also decides whether the item can ever settle WITHOUT them: the board's auto-resolve fires only when a real row leaves the demo statuses, and only for demo items — so a demo pointing at nothing stays on their queue until someone clears it by hand. A `feedback` item is never auto-resolved either way; it ends when the human resolves it or you withdraw it." },
            "urgency": { "type": "string", "enum": ["normal", "high"], "description": "How loudly this should reach the human. Default \"normal\"; the panel pins `high` above the rest. An unrecognized value is rejected, never treated as normal." },
        }),
        &["kind", "text"])
}

/// [`request_attention_tool_for`] in the orchestration tiers' wording — what every call site outside
/// `solotools` wants.
pub(super) fn request_attention_tool() -> Value {
    request_attention_tool_for(Prose::Orchestrator)
}
