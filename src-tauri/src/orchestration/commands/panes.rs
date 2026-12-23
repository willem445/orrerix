//! Pane lifecycle from the human side: standalone (solo) panes (#271 W3),
//! lead panes (#2519), ending a group, binding/renaming agents, recorded
//! sessions and resume, and forks. Moved from `orchestration/mod.rs` by
//! #3498 P2; see `commands/mod.rs`.

use super::*;

// ---------- standalone panes (#271 W3 addendum, part A): human-only, from
// the launcher's agent-pane spawn path or the pane-menu Connect gesture.

/// Mint a channel-scoped identity for a newly-launching standalone pane
/// BEFORE it boots. See `OrchRegistry::solo_prepare`.
/// Off-thread (#762): it writes the pane's MCP config and appends an audit
/// entry BEFORE the CLI is launched, so every millisecond of it is latency the
/// human reads as a slow pane open.
///
/// **Reentrancy.** Every durable thing this creates is keyed by an id minted
/// under `agent_seq_persist`, which is already a lock rather than an atomic
/// (#524 rev-13 N1, so the high-water counter can never wrap and reissue), and
/// an id is never re-minted. Two concurrent prepares therefore write two
/// distinct config files for two distinct agents and cannot collide on a path,
/// a token, or a roster entry. `ensure_solo_group` and `ensure_solo_repo_group`
/// (#3968) are idempotent — each inserts its group only if absent, and two racing
/// inserts write the same value — so racing them produces one group.
#[tauri::command]
pub async fn orch_solo_prepare(
    app: AppHandle,
    cli: String,
    cwd: String,
    name: String,
) -> Result<Value, String> {
    let reg = reg_of(&app);
    run_blocking(move || reg.solo_prepare(&cli, &cwd, &name)).await
}

/// Bind a just-spawned solo pane's pty to the `AgentEntry` `orch_solo_prepare`
/// created. See `OrchRegistry::solo_bind`.
#[tauri::command]
pub fn orch_solo_bind(reg: tauri::State<Arc<OrchRegistry>>, agent_id: String, pty_id: u32) -> Result<(), String> {
    OrchRegistry::mutating_command("orch_solo_bind", || Err(COMMAND_REFUSED.to_string()), || {
        reg.solo_bind(&agent_id, pty_id)
    })
}

/// Start the solo-pane copilot autopilot consent watcher (#364). See
/// `OrchRegistry::confirm_solo_copilot_autopilot`.
#[tauri::command]
pub fn orch_confirm_solo_copilot_autopilot(
    reg: tauri::State<Arc<OrchRegistry>>,
    pty_id: u32,
    cli: String,
) -> Result<(), String> {
    OrchRegistry::mutating_command("orch_confirm_solo_copilot_autopilot", || {
        Err(COMMAND_REFUSED.to_string())
    }, || reg.confirm_solo_copilot_autopilot(pty_id, &cli))
}

/// Adopt an already-running pane (no channel identity yet) as a
/// delivery-only member on its first Connect gesture. See
/// `OrchRegistry::solo_adopt`.
/// Off-thread (#762): the adoption records plus an audit append, on a pane's
/// first Connect gesture.
///
/// **Reentrancy.** This one needed a code change, not just an argument.
/// `solo_adopt` was idempotent by pty through a check-then-insert — read
/// `by_pty`, mint, insert — and the two lock acquisitions with a mint between
/// them were only safe because the webview thread could not be inside the
/// function twice. #762 removes that, so the claim becomes a vacant-entry
/// insert on `by_pty`: exactly one adopt of a pty wins, and the loser rolls its
/// own roster entry back and returns the winner's id. The alternative — a
/// second delivery-only identity for one pane — would have been silent, since
/// both calls return an id that looks fine.
#[tauri::command]
pub async fn orch_solo_adopt(
    app: AppHandle,
    pty_id: u32,
    name: String,
    cwd: String,
    cli: Option<String>,
    session_id: Option<String>,
) -> Result<Value, String> {
    let reg = reg_of(&app);
    run_blocking(move || reg.solo_adopt(pty_id, &name, &cwd, cli.as_deref(), session_id.as_deref())).await
}

/// Record the session id of a solo or lead pane (#3831): the cache-age chip
/// reads that pane's usage through its own transcript, and the id arrives from
/// the CLI after the pane is registered for some CLIs. See
/// `OrchRegistry::human_pane_session`.
///
/// Off-thread, like `todo_apply`: the audit append, and for a lead the roster
/// write, are file I/O, and that write takes `tasks_lock`, which background
/// board writers hold. Inside `run_blocking` it still goes through
/// `mutating_command` (constraint 10), so it gets the same re-entrant-refusal
/// frame a synchronous command gets. The perf guard (`perf_dispatch.rs`, INV-1)
/// is why it is not a synchronous command with a debt row.
#[tauri::command]
pub async fn orch_human_pane_session(
    app: AppHandle,
    agent_id: String,
    session_id: String,
) -> Result<(), String> {
    let reg = reg_of(&app);
    run_blocking(move || {
        OrchRegistry::mutating_command("orch_human_pane_session", || Err(COMMAND_REFUSED.to_string()), || {
            reg.human_pane_session(&agent_id, &session_id)
        })
    })
    .await
}

// ---------- lead panes (#2519): human-only, from the launcher's
// "orrerix subagents" toggle on an agent-pane launch.

/// Type copilot's `/fork <marker>` into a just-opened Solo fork pane (#3898).
/// See [`OrchRegistry::deliver_solo_fork`]. `async` through [`run_blocking`]:
/// the body appends the audit log and persists the delivery queue, and disk
/// I/O stays off the webview thread — the same reason `orch_steer` gives for
/// the same `deliver_prompt` call.
#[tauri::command]
pub async fn orch_solo_fork_deliver(
    app: AppHandle,
    agent_id: String,
    parent_session: String,
    marker: String,
) -> Result<crate::orchestration::TypedForkState, String> {
    let reg = reg_of(&app);
    run_blocking(move || reg.deliver_solo_fork(&agent_id, &parent_session, &marker)).await
}
