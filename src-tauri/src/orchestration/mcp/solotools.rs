//! The **standalone pane's** MCP surface when it has Orrerix tools (#3968) —
//! what the one agent in a human-driven pane may call, listed and re-checked.
//!
//! Design note: `docs/design/solo-tools.md`. This is a child of `mcp.rs` for
//! `quickroot`'s reason: the list, the refusal sentences and the solo wording of
//! the tool descriptions live in one small file a reader can hold, while
//! `mcp.rs` — at its line budget already — carries only the call sites.
//!
//! # What the pane gets
//!
//! A task board, a decision inbox, the human's to-do list and the channel
//! pair, all scoped to the pane's REPOSITORY: every pane started with the
//! "Orrerix tools" box in one repository — a linked worktree of it included —
//! shares one board and one inbox (`grouppath::solo_group_for_cwd`). Nothing
//! else. There are no workers, no orchestrator and no merge queue behind a
//! solo pane, so no tool that spawns, drives, reports to or gates anything is
//! listed, and none is dispatched.
//!
//! # The surface is built, and gated, from two spellings
//!
//! This is `Role::Quick`'s and `Role::Manager`'s pattern, for their reason:
//! most arms of `call_tool` have no role check of their own, so a class that
//! is merely *not refused* reaches every one of them. [`tool_defs`] is what
//! `tools/list` shows and [`gate`] is what `call_tool` asks before it
//! dispatches anything, spelled twice on purpose.
//! `the_gate_and_the_listing_agree_for_a_solo_pane` asserts the two are one
//! set, in both directions, so they cannot drift — which one shared constant
//! would not buy, since one edit would then move both halves of a double gate
//! at once.
//!
//! The listing is BUILT from the definitions in `boardtools` and the channel
//! pair, never filtered out of another tier's list. A tool added to the
//! orchestrator tier later therefore does not reach a solo pane, and removing
//! the orchestrator tier would not remove this one.
//!
//! # Whose rows a solo pane may withdraw
//!
//! Every pane started with Orrerix tools in one repository shares that
//! repository's board and inbox, so a solo pane has neighbours. Listing is
//! shared. Withdrawing settles a row, and a row is its raiser's: a solo pane
//! may withdraw only the questions it asked and the needs-you items it raised
//! ([`owns_question`], [`owns_item`]). Another pane's row is refused with the
//! owner named, because the owner would otherwise never learn that what it
//! was waiting on had been taken back.
//!
//! # A pane with no board keeps today's two tools
//!
//! A pane with no usable folder — or on a CLI that cannot carry a token — lives
//! in the shared `__solo__` group, which has no repository and so no board
//! ([`scope`]). Its surface stays `channel_send` and `channel_status`. The
//! group, not the role, decides it, because the role alone cannot tell the two
//! apart.

use serde_json::Value;

use super::boardtools::{
    ask_human_tool_for, get_task, list_needs_you, list_questions, list_tasks, remove_task,
    request_attention_tool_for, todo_tool_defs, upsert_task, withdraw_attention, withdraw_question,
    Prose,
};
use super::{channel_tool_defs, Caller, OrchRegistry};

fn name_of(tool: &Value) -> &str {
    tool["name"].as_str().unwrap_or_default()
}

/// What `tools/list` shows a solo pane with a board: the channel pair, the
/// board, the inbox, the needs-you list and the seven to-do tools, in that
/// order, each in solo wording.
///
/// Why each one: the channel pair is what a standalone pane was always given.
/// The board reads and writes are the feature. The question and needs-you tools
/// are how an agent puts something in front of the human without blocking, and
/// `withdraw_*` is how it takes its own back. The to-do tools are the human's
/// own list, which any pane may add to.
///
/// What is left out is everything that needs a second agent or a gate:
/// `list_agents`, `report`, `send_prompt` and the rest of the fleet, the merge
/// queue and the review and plan drivers, `notify_when`, the lock tools,
/// `get_state`/`set_state`, `group_usage`, `post_issue_comment`.
pub(super) fn tool_defs() -> Vec<Value> {
    let p = Prose::Solo;
    let mut tools = channel_tool_defs().to_vec();
    tools.extend([
        list_tasks(p),
        get_task(p),
        upsert_task(p),
        remove_task(p),
        ask_human_tool_for(p),
        list_questions(p),
        withdraw_question(p),
        request_attention_tool_for(p),
        withdraw_attention(p),
        list_needs_you(p),
    ]);
    tools.extend(todo_tool_defs());
    tools
}

/// Narrow a listing for a solo pane that has NO board (the shared `__solo__`
/// group) to the channel pair; any other caller's listing is returned as it
/// came.
pub(super) fn scope(mut listing: Vec<Value>, has_board: bool) -> Vec<Value> {
    if !has_board {
        listing.retain(|t| matches!(name_of(t), "channel_send" | "channel_status"));
    }
    listing
}

/// The dispatch gate: `Ok` for a tool on the surface, the refusal otherwise.
///
/// The same names [`tool_defs`] builds, spelled again rather than derived from
/// it — see the module doc. `has_board` is false for a pane in the shared
/// `__solo__` group, whose whole surface is the channel pair.
pub(super) fn gate(name: &str, has_board: bool) -> Result<(), String> {
    if matches!(name, "channel_send" | "channel_status") {
        return Ok(());
    }
    if has_board
        && matches!(
            name,
            "list_tasks"
                | "get_task"
                | "upsert_task"
                | "remove_task"
                | "ask_human"
                | "list_questions"
                | "withdraw_question"
                | "request_attention"
                | "withdraw_attention"
                | "list_needs_you"
                | "todo_list"
                | "todo_get"
                | "todo_add"
                | "todo_update"
                | "todo_complete"
                | "todo_delete"
                | "todo_restore"
        )
    {
        return Ok(());
    }
    if !has_board {
        return Err("permission denied: a standalone pane's token can only channel_send / \
                    channel_status — it carries no group-scoped power"
            .into());
    }
    Err(format!(
        "permission denied: {name} is not on a standalone pane's surface — this pane has \
         Orrerix tools, not an orchestration group. You have this repository's task board \
         (list_tasks, get_task, upsert_task, remove_task), its decision inbox (ask_human, \
         list_questions, withdraw_question, request_attention, withdraw_attention, \
         list_needs_you), the human's to-do list (todo_*) and the channel pair (channel_send, \
         channel_status). There are no workers, reviewers or orchestrator behind this pane to \
         drive, report to or gate on"
    ))
}

/// Refuse a solo pane withdrawing a question another pane asked. An unknown id
/// is left to the registry, which answers it as it does for every caller.
pub(super) fn owns_question(reg: &OrchRegistry, caller: &Caller, id: &str) -> Result<(), String> {
    match reg.questions(&caller.group)?.iter().find(|q| q.id == id) {
        Some(q) if q.asker != caller.agent_id => Err(format!(
            "permission denied: {id} was asked by {}, not by you — a pane withdraws only the \
             questions it asked. It stays in the inbox for the human to answer or dismiss",
            q.asker
        )),
        _ => Ok(()),
    }
}

/// [`owns_question`] for a needs-you item and the pane that raised it.
pub(super) fn owns_item(reg: &OrchRegistry, caller: &Caller, id: &str) -> Result<(), String> {
    match reg.needs_you(&caller.group)?.iter().find(|i| i.id == id) {
        Some(i) if i.raiser != caller.agent_id => Err(format!(
            "permission denied: {id} was raised by {}, not by you — a pane withdraws only the \
             items it raised. It stays on the needs-you list for the human to resolve",
            i.raiser
        )),
        _ => Ok(()),
    }
}

/// What `ask_human` answers a solo pane with. The orchestrator's reply says to
/// mark a board row blocked and to expect a notice "in this pane" — both true
/// of an orchestrator and neither a promise this pane can keep, so it gets its
/// own.
pub(super) fn ask_reply(id: &str) -> String {
    format!(
        "{id} registered — it is in this repository's decision inbox now. DO NOT WAIT FOR \
         IT: carry on with whatever it does not hold up. If you are still running when the \
         human answers, an [orrerix] notice arrives in this pane; list_questions has the \
         answer either way, across a /compact and across a restart."
    )
}

/// The solo wording of a tool whose orchestrator description would mislead.
/// Only the prose is replaced; the input schema is the shared one, so the
/// arguments cannot drift from what the arm parses.
pub(super) fn describe(name: &str) -> Option<&'static str> {
    Some(match name {
        "list_tasks" => {
            "Read this repository's task board as `{ tasks, omitted_done, wip, current_sprint }`. \
             Rows are compact and in priority order: id, title, status, issue, pr, assignee, \
             updated_ms, note_count, and `deps`, `related`, `sprint`, `links`, `parent`, `kind` \
             where set. A row is `ready` when it is queued and every task it depends on is done. \
             Every pane started with Orrerix tools in this repository, and the human beside \
             you, share this one board. Done rows are capped at the newest 20 \
             (`omitted_done` says how many were left off); pass `include_all: true` for all of \
             them, or `hot_only: true` for none. Each row carries `link_etag`: pass it back as \
             `upsert_task`'s `expect_link_etag` when you replace `deps`, `related` or `links`. \
             Read-only."
        }
        "get_task" => {
            "Read one task in full, with its notes. `list_tasks` rows carry `note_count`; \
             call this when a task has history worth reading."
        }
        "upsert_task" => {
            "Create a task (omit `id`, give `title`) or update one on this repository's board. \
             `status` is one of queued | in-progress | review | pr | prototype | human-testing | \
             done | blocked. A `note` appends to the task's history; a `description` replaces \
             its body. `claim: true` with an `id` takes a queued task whose dependencies are \
             done: it sets you as assignee and the status to in-progress in one write. `parent` \
             and `kind` nest a task under an epic, feature or story. When you replace `deps`, \
             `related` or `links`, pass `expect_link_etag` from your last read, and a change \
             the human made in between refuses your write instead of being overwritten. The \
             human sees this board next to your pane and edits it too. This tool starts no \
             work and notifies no one."
        }
        "remove_task" => {
            "Delete a task from this repository's board. Tasks nested under it move up to its \
             parent; none is deleted with it."
        }
        "ask_human" => {
            "Put a question to the human WITHOUT BLOCKING. It goes in this repository's decision \
             inbox, which they open from this pane's header, and this call returns a question id \
             at once. Use it for a decision that must outlive this turn — the human is away, or \
             the answer should be on record — and `task` to name the board row it holds up. \
             While the human is in this pane, ask in the pane as you normally do. You cannot \
             answer a question yourself. Give `options` when the choice is between named \
             alternatives."
        }
        "list_questions" => {
            "Read this repository's decision inbox: `{ questions, omitted_settled }`. Pending \
             questions come first, oldest first. A row has a `status`: `answered` means the \
             human decided, so act on `answer`; `withdrawn` means it was taken back; `dismissed` \
             means the human said it no longer matters, so nothing was decided. Read it after a \
             /compact or a restart to find what you are waiting on. Read-only."
        }
        "withdraw_question" => {
            "Take back a pending question YOU asked that events have overtaken. It is marked \
             withdrawn, not deleted, so a human part-way through answering can see what \
             happened to it. Another pane's question is refused: it is that pane's to take \
             back."
        }
        "request_attention" => {
            "Put something in front of the human to LOOK at, WITHOUT BLOCKING: a build to run \
             (`kind: demo`, needs `task`) or a direction to react to (`kind: feedback`). It \
             goes on this repository's needs-you list and returns an item id at once. This is \
             not `ask_human`: nothing waits on it. You cannot resolve an item; only the human \
             can."
        }
        "withdraw_attention" => {
            "Take back a needs-you item YOU raised that is no longer needed. It is settled as \
             withdrawn, not resolved, so it is never mistaken for the human having looked. \
             Another pane's item is refused: it is that pane's to take back."
        }
        "list_needs_you" => {
            "Read this repository's needs-you list: `{ items, omitted_resolved }`. Read-only."
        }
        _ => return None,
    })
}
