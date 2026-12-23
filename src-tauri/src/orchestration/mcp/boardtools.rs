//! The board, inbox, needs-you and to-do tool definitions, written ONCE (#3968).
//!
//! The solo tier lists these tools (`solotools`). The input schemas live here;
//! each description is the solo wording from `solotools::describe`, so a tool
//! has one definition and one description.
//!
//! The to-do tools are the human's own list, so they are worded without
//! "group" or "orchestrator".

use serde_json::{json, Value};

use super::solotools;
use super::tool;
use loomux_engine::todo;

/// The solo description for `name`. Every tool defined here has a row in
/// `solotools::describe`; `the_listing_describes_every_tool` pins that, so the
/// empty fallback is never served.
fn described(name: &str) -> &'static str {
    solotools::describe(name).unwrap_or_default()
}

/// `list_tasks`'s definition.
pub(super) fn list_tasks() -> Value {
    tool("list_tasks",
            described("list_tasks"),
            json!({
                "include_all": { "type": "boolean", "description": "true = return every row, bypassing the done-row cap (default false)." },
                "hot_only": { "type": "boolean", "description": "true = NO done rows are returned at all — the cap of 20 does not apply and `omitted_done` still reports how many were left off (default false). Refused together with include_all." },
            }),
            &[])
}

/// `get_task`'s definition.
pub(super) fn get_task() -> Value {
    tool("get_task",
            described("get_task"),
            json!({ "id": { "type": "string", "description": "Task id, e.g. t-3" } }),
            &["id"])
}

/// `list_questions`'s definition.
pub(super) fn list_questions() -> Value {
    tool("list_questions",
            described("list_questions"),
            json!({}), &[])
}

/// `list_needs_you`'s definition.
pub(super) fn list_needs_you() -> Value {
    tool("list_needs_you",
            described("list_needs_you"),
            json!({}), &[])
}

/// `upsert_task`'s definition.
pub(super) fn upsert_task() -> Value {
    tool("upsert_task",
                described("upsert_task"),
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

/// `remove_task`'s definition.
pub(super) fn remove_task() -> Value {
    tool("remove_task", described("remove_task"),
                json!({ "id": { "type": "string" } }), &["id"])
}

/// `withdraw_question`'s definition.
pub(super) fn withdraw_question() -> Value {
    tool("withdraw_question",
                described("withdraw_question"),
                json!({
                    "id": { "type": "string", "description": "Question id, e.g. q-3 — from ask_human's reply or list_questions." },
                }),
                &["id"])
}

/// `withdraw_attention`'s definition.
pub(super) fn withdraw_attention() -> Value {
    tool("withdraw_attention",
                described("withdraw_attention"),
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

/// `ask_human`'s definition. The description is the solo wording; the input
/// schema is written once here.
pub(super) fn ask_human_tool() -> Value {
    tool("ask_human",
        described("ask_human"),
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

/// `request_attention`'s definition. The description is the solo wording; the
/// input schema is written once here.
pub(super) fn request_attention_tool() -> Value {
    tool("request_attention",
        described("request_attention"),
        json!({
            "kind": { "type": "string", "enum": ["demo", "feedback"], "description": "`demo` = something built and parked for the human to RUN (requires `task`). `feedback` = you want their opinion on a direction or a shape (`task` optional). An unrecognized value is rejected, never defaulted — filing a demo as feedback silently changes what the human is being asked to do." },
            "text": { "type": "string", "description": "What to look at and what you want back, standing on its own away from this machine. Max 2000 characters — REFUSED rather than truncated if you go over; cite the issue or PR for the detail." },
            "task": { "type": "string", "description": "The board row this is about, e.g. \"t-7\". REQUIRED for `demo` and recommended for `feedback`. It must name a LIVE row on this board, for two different reasons. The panel joins that row live to show the human what to go look at, so a phantom id leaves them a card with a dead link. And for `demo` it also decides whether the item can ever settle WITHOUT them: the board's auto-resolve fires only when a real row leaves the demo statuses, and only for demo items — so a demo pointing at nothing stays on their queue until someone clears it by hand. A `feedback` item is never auto-resolved either way; it ends when the human resolves it or you withdraw it." },
            "urgency": { "type": "string", "enum": ["normal", "high"], "description": "How loudly this should reach the human. Default \"normal\"; the panel pins `high` above the rest. An unrecognized value is rejected, never treated as normal." },
        }),
        &["kind", "text"])
}
