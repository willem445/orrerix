//! The task board from the human side: list, upsert, delete, reorder,
//! attachments, audit and usage reads. Moved from `orchestration/mod.rs` by
//! #3498 P2; see `commands/mod.rs`.

use super::*;

// ---------- task board (human side) ----------
// The pane overlay edits the same tasks.json the orchestrator manages via
// MCP. Human edits are audited as actor "human" and (except reorders, which
// are too chatty) surface in the orchestrator pane as a typed notice.

/// The group's task board. Off-thread (#743 S4c): a `tasks.json` read and parse
/// per call with no cache, re-fired by every `orch-tasks-changed` event — so an
/// agent's board-write burst multiplied it by the number of open boards.
///
/// **Payload (#1317).** Rows carry `note_count`; only the rows named in
/// `with_notes` carry their note BODIES, which is where a long-lived board's
/// weight actually is (`MAX_TASK_NOTES` × 400-odd mostly-`done` rows, every
/// tick and on every board write). The board names the rows the human has
/// expanded — normally none, at most a handful — so this is O(open rows)
/// rather than O(board × notes). An unknown id in `with_notes` is not an
/// error: it names a row this read did not find, and the answer is the same
/// board minus that row, exactly as if it had never been asked for.
/// See `BoardTask` for why absent notes and empty notes are different answers.
///
/// **Reentrancy.** A pure read that takes no lock. Board writers rewrite
/// `tasks.json` through `atomic_write`, so a concurrent reader sees the whole
/// old file or the whole new one, never a torn one; the main-thread dispatch
/// this replaces was serializing readers against each other for nothing.
#[tauri::command]
pub async fn orch_tasks(
    app: AppHandle,
    group_id: String,
    with_notes: Option<Vec<String>>,
) -> Vec<BoardTask> {
    let reg = reg_of(&app);
    // #904: no error channel; an unvalidated id yields the same empty list
    // a group with no rows does. See `command_group`.
    let Ok(group_id) = command_group(&group_id) else { return Vec::new() };
    // Optional rather than required so a caller that wants no bodies at all
    // (the NEEDS-YOU panel, the board's own stale-etag re-read) can simply not
    // pass it, and so an older webview bundle against a newer binary degrades
    // to "no bodies" instead of failing the whole read.
    let wanted: HashSet<String> = with_notes.unwrap_or_default().into_iter().collect();
    // #1349: each row carries its derived `link_etag`, which the board sends
    // back as `expect_link_etag` on every write that replaces `deps` or `links`.
    // Derived here rather than stored — see `BoardTask`.
    run_blocking(move || {
        OrchRegistry::read_command("orch_tasks", Vec::new, || {
            reg.tasks(&group_id)
                .into_iter()
                .map(|t| {
                    let with_notes = wanted.contains(&t.id);
                    board_task(t, with_notes)
                })
                .collect()
        })
    })
    .await
}

/// The human board's task write. `deps` (#582) is the whole new link array —
/// omitted leaves the task's deps untouched, `[]` clears them — and it is
/// validated exactly like the orchestrator's own edit (live ids, no self-link,
/// no cycle), so a rejection surfaces to the board's existing error path
/// rather than landing a broken graph. The human's edits stay
/// last-writer-wins: `claim` is deliberately not exposed here, since the
/// board's authority is the human's, not a queue discipline.
///
/// Off-thread (#762 — see [`run_blocking`]): a `tasks.json` read plus a full
/// atomic rewrite of the board plus an audit append, inside the
/// [`OrchRegistry::tasks_lock`] guard. The board family's base cost; every
/// command below adds to this one.
///
/// **The board family's reentrancy argument, made once here.** This family is
/// the one place in #762 where the conversion changes nothing at all about who
/// can interleave, and the reason is written on the lock: `tasks_lock` exists
/// because "MCP threads and the human UI mutate the same tasks.json". Every
/// board write below has therefore always run concurrently with an agent's
/// `upsert_task`/`claim_task` from an MCP thread, and every one of them is a
/// read-modify-write held whole under that guard, ending in an `atomic_write`
/// — so a reader sees one complete board or the other, never a merge of two.
/// What the webview thread added was ordering *between two human edits*, and
/// the board's stated discipline for those is already last-writer-wins ("the
/// human's edits stay last-writer-wins", above). Each command states only what
/// is specific to it — and `tasks_lock`'s own architecture (file IO under a
/// process-global lock) is **#747**, untouched here: this slice moves the wait
/// off the thread that paints, it does not shorten it.
///
/// **Reentrancy.** Specific to this one: the board notice is emitted after the
/// guard is released, so two upserts can announce out of order — a cosmetic
/// ordering on a notice whose content names the task and its new status, not a
/// delta, so neither reading is wrong.
#[tauri::command]
pub async fn orch_upsert_task(
    app: AppHandle,
    group_id: String,
    id: Option<String>,
    title: Option<String>,
    status: Option<String>,
    note: Option<String>,
    deps: Option<Vec<String>>,
    // #958: additive, so every existing caller keeps working — an absent field
    // deserializes to `None`, which is "leave it alone" in `TaskPatch`.
    parent: Option<String>,
    kind: Option<String>,
    // #1091 slice B: same additive contract, for the human board's own
    // demo_path edits (the orchestrator sets it through the MCP `upsert_task`
    // tool's own arm — see `mcp.rs`).
    demo_path: Option<String>,
    // #3261: same additive contract, for the human's own in-place description
    // editor on the board row. The cap and the one-line rule are checked in
    // the registry, identically to the MCP path — the rules do not depend on
    // who wrote them.
    description: Option<String>,
    // #1272/#1273: same additive contract again, so the human board can set a
    // row's sprint (including the sprint-advance affordance, which is N of
    // these writes and never a bulk operation) and edit its grounding links.
    // Both are validated in the registry, identically to the MCP path — the
    // rules do not depend on who wrote them.
    sprint: Option<u32>,
    links: Option<Vec<TaskLink>>,
    // #1152: the human's archive stamp. Same additive contract; absent means
    // "leave it alone". Human-only by construction — no MCP tool takes it.
    cleared: Option<bool>,
    // #1349: the `link_etag` the board read this row at. Additive like the
    // rest — but the board sends it on EVERY write that replaces `deps` or
    // `links`, because the board's arrays are composed from a painted row that
    // an agent may already have edited underneath. Validated in the registry,
    // identically to the MCP path: the rule does not depend on who wrote it.
    expect_link_etag: Option<String>,
) -> Result<Task, String> {
    let reg = reg_of(&app);
    let group_id = command_group(&group_id)?;
    run_blocking(move || {
        let task = reg.upsert_task_by_human(
            &group_id,
            "human",
            id.as_deref(),
            TaskPatch {
                title,
                status,
                note,
                deps,
                parent,
                kind,
                demo_path,
                description,
                cleared,
                sprint,
                links,
                expect_link_etag,
                ..Default::default()
            },
        )?;
        reg.notify_board_edit(&group_id, &format!("{} \"{}\" is now {}", task.id, task.title, task.status));
        Ok(task)
    })
    .await
}

/// Delete one task from the board.
///
/// Off-thread (#762): the same read-plus-full-board-rewrite under `tasks_lock`
/// as [`orch_upsert_task`], with an audit append.
///
/// **Reentrancy.** The family argument above. Specific to this one: the whole
/// find-and-remove runs inside `tasks_lock`, so two concurrent deletes cannot
/// interleave into the loss of a row neither named. They are not
/// *indistinguishable*, though, and an earlier revision of this paragraph said
/// they were: the loser of a race for the same id gets an `unknown task` error
/// rather than a silent no-op, because `delete_task` reports a miss. That is
/// the honest outcome to surface — the board did change under the click — and
/// the frontend's `mutate` already toasts it and resyncs.
#[tauri::command]
pub async fn orch_delete_task(app: AppHandle, group_id: String, id: String) -> Result<(), String> {
    let reg = reg_of(&app);
    let group_id = command_group(&group_id)?;
    run_blocking(move || {
        reg.delete_task(&group_id, "human", &id)?;
        reg.notify_board_edit(&group_id, &format!("deleted task {id}"));
        Ok(())
    })
    .await
}

/// Delete all `done` tasks in one action. The single board-change notice is
/// emitted inside `delete_done_tasks` (coalesced for the batch, #120), so —
/// unlike the single-delete command — none is fanned out here. Returns the ids
/// removed so the frontend can confirm what it cleared.
///
/// Off-thread (#762): one full-board rewrite under `tasks_lock` plus audits.
///
/// **Reentrancy.** The family argument on [`orch_upsert_task`]. Specific to
/// this one: the *selection* is computed inside the guard, from the board this
/// call is about to rewrite — not from the caller's snapshot — so a task that
/// an agent moved to `done` a millisecond earlier is either wholly included or
/// wholly not, and the returned id list is what was actually removed rather
/// than what the frontend guessed would be.
#[tauri::command]
pub async fn orch_delete_done_tasks(
    app: AppHandle,
    group_id: String,
) -> Result<Vec<String>, String> {
    let reg = reg_of(&app);
    let group_id = command_group(&group_id)?;
    run_blocking(move || reg.delete_done_tasks(&group_id, "human")).await
}

/// Clear every `done` task out of the human's board view (#1152) — the board's
/// "clear done" action. **Archives, never deletes**: each row keeps its place,
/// notes and links in `tasks.json` and only gains a `cleared_ms` stamp, which
/// `orch_restore_cleared_tasks` below removes again. Returns the ids stamped so
/// the frontend can confirm what moved.
///
/// A HUMAN command with no MCP counterpart, deliberately: this is the human's
/// view of their own board, and an agent tidying rows out of their sight is the
/// one thing the feature must never become.
///
/// Off-thread (#762): one full-board rewrite under `tasks_lock` plus an audit,
/// exactly like its delete-shaped neighbours.
///
/// **Reentrancy.** The family argument on [`orch_upsert_task`]. Specific to
/// this one: the selection is computed inside the guard, from the board this
/// call is about to rewrite — so a row an agent moved to `done` a millisecond
/// earlier is either wholly archived or wholly not, and the returned list is
/// what was actually stamped rather than what the frontend guessed.
#[tauri::command]
pub async fn orch_clear_done_tasks(
    app: AppHandle,
    group_id: String,
) -> Result<Vec<String>, String> {
    let reg = reg_of(&app);
    let group_id = command_group(&group_id)?;
    run_blocking(move || reg.clear_done_tasks(&group_id, "human")).await
}

/// Bring cleared tasks back into the human's board view (#1152) — the board's
/// per-row ↩ and its bulk "restore all", which differ only in how many ids they
/// send. Unknown ids, and ids naming a row that was never cleared, are skipped
/// rather than errored (the board can change under the human's click); the
/// returned list is what actually moved.
///
/// Off-thread (#762) and the same reentrancy argument as
/// [`orch_clear_done_tasks`] above.
#[tauri::command]
pub async fn orch_restore_cleared_tasks(
    app: AppHandle,
    group_id: String,
    ids: Vec<String>,
) -> Result<Vec<String>, String> {
    let reg = reg_of(&app);
    let group_id = command_group(&group_id)?;
    run_blocking(move || reg.restore_cleared_tasks(&group_id, "human", &ids)).await
}

/// Delete a specific set of tasks by id — the board's multi-select "delete
/// selected" action. Mirrors `orch_delete_done_tasks`: the single coalesced
/// board-change notice is emitted inside `delete_tasks` (#120), so — unlike the
/// single-delete command — none is fanned out here. Unknown ids are skipped
/// (the board may have changed under the selection), not errored. Returns the
/// ids actually removed so the frontend can confirm what it cleared.
///
/// Off-thread (#762): the same `tasks_lock` guard around a full-board rewrite,
/// plus per-task audit detail.
///
/// **Reentrancy.** The family argument on [`orch_upsert_task`]. Specific to
/// this one: it is deliberately *not* all-or-nothing — ids that no longer name
/// a row are skipped and audited as skipped, which is exactly the "the board
/// changed under the human's selection" case a lost race produces. So the
/// interleaving this conversion admits is one the command already had to
/// handle, and it reports it rather than silently widening the delete.
#[tauri::command]
pub async fn orch_delete_tasks(
    app: AppHandle,
    group_id: String,
    ids: Vec<String>,
) -> Result<Vec<String>, String> {
    let reg = reg_of(&app);
    let group_id = command_group(&group_id)?;
    run_blocking(move || reg.delete_tasks(&group_id, "human", &ids)).await
}

/// Reorder the board — the priority order the orchestrator follows.
///
/// Off-thread (#762): a full-board atomic rewrite under `tasks_lock` per call,
/// and reorders arrive in bursts, so this is the board row whose rate is set by
/// how fast the human clicks rather than by a discrete considered gesture.
///
/// **Reentrancy.** The family argument on [`orch_upsert_task`], plus the one
/// question a *reordering* has to answer, since `performance.md` §4 X1 keeps
/// `resize_pty` synchronous on exactly this ground: can two of these land out
/// of order and leave stale state with nothing to correct it? No, twice over.
/// The payload is the WHOLE order, never a delta, and each click recomputes it
/// from the same rendered board — so a rapid pair sends the same array twice
/// and is idempotent however it interleaves. And where X1 has no event that
/// re-reports ConPTY's geometry, this has one: any write emits
/// `orch-tasks-changed`, and every open board re-reads `tasks.json` and
/// re-renders from it. A losing write cannot leave the UI asserting an order
/// the file does not have.
#[tauri::command]
pub async fn orch_reorder_tasks(
    app: AppHandle,
    group_id: String,
    ids: Vec<String>,
) -> Result<(), String> {
    let reg = reg_of(&app);
    let group_id = command_group(&group_id)?;
    // No typed notice: reorders come in bursts; board order is read via
    // list_tasks whenever the orchestrator plans.
    run_blocking(move || reg.reorder_tasks(&group_id, "human", &ids)).await
}
