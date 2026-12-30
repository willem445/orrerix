//! Attention routing and the per-group display knobs set from the human side
//! (notify, spawn-expanded, max agents, usage). Moved from
//! `orchestration/mod.rs` by #3498 P2; see `commands/mod.rs`.

use super::*;

// ---------- attention routing (human side) ----------

/// The human turned to a plain (non-agent) pane flagged `waiting` (#40): ack it
/// by pty id, since it has no agent identity to key on.
#[tauri::command]
pub fn orch_ack_attention_pty(reg: tauri::State<Arc<OrchRegistry>>, pty_id: u32) {
    OrchRegistry::mutating_command("orch_ack_attention_pty", || (), || {
        reg.ack_attention_pty(pty_id)
    });
}

