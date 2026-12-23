//! Attention routing from the human side: acknowledging a pane that waits for
//! the human.

use super::*;

// ---------- attention routing (human side) ----------

/// The human turned to a pane flagged `waiting` (#40): ack it by pty id, since
/// a plain pane has no agent identity to key on.
#[tauri::command]
pub fn orch_ack_attention_pty(reg: tauri::State<Arc<OrchRegistry>>, pty_id: u32) {
    OrchRegistry::mutating_command("orch_ack_attention_pty", || (), || {
        reg.ack_attention_pty(pty_id)
    });
}

