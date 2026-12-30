//! The live agents: token and id lookup, the CLI an agent runs, and death and
//! exit (`mark_dead`, `on_pty_exit`), as an `impl OrchRegistry` block (#3498).

use super::*;

impl OrchRegistry {
    pub fn resolve_token(&self, token: &str) -> Option<Caller> {
        let id = self.by_token.lock_safe().get(token).cloned()?;
        let a = {
            let agents = self.agents.lock_safe();
            let a = agents.get(&id)?;
            if a.status == AgentStatus::Dead {
                return None;
            }
            a.clone()
        };
        // The `agents` lock is dropped before the `Caller` is built, so no
        // other lock is ever taken under it.
        Some(Caller { agent_id: a.id, group: a.group, role: a.role })
    }

    pub fn agent(&self, id: &str) -> Option<AgentEntry> {
        self.agents.lock_safe().get(id).cloned()
    }

    /// Which agent CLI to assume for delivery/usage bookkeeping. A pane carries
    /// its own CLI directly (`AgentEntry.solo_cli`), since a group is shared
    /// across panes that may be running different CLIs — a group-level lookup
    /// can't answer this for them. Falls back to `"claude"` when the entry
    /// carries none (should not happen for a live agent).
    pub(in crate::orchestration) fn cli_for_agent(&self, a: &AgentEntry) -> String {
        if let Some(cli) = &a.solo_cli {
            return cli.clone();
        }
        "claude".to_string()
    }

    #[doc(hidden)] // pub for integration tests
    pub fn mark_dead(&self, agent_id: &str, exit_code: Option<u32>) -> Option<AgentEntry> {
        let snapshot = self.mark_dead_keeping_workspace(agent_id, exit_code)?;
        // Every ending of a pane funnels through here — a kill, a pane close,
        // a crash — so a pane's death is recorded in one place, without a list
        // of call sites to keep in step.
        Some(snapshot)
    }

    /// The body of [`mark_dead`](Self::mark_dead): record the death, drop the
    /// agent's bookkeeping and capture its final usage.
    pub(in crate::orchestration) fn mark_dead_keeping_workspace(&self, agent_id: &str, exit_code: Option<u32>) -> Option<AgentEntry> {
        let mut agents = self.agents.lock_safe();
        let a = agents.get_mut(agent_id)?;
        if a.status == AgentStatus::Dead {
            return None;
        }
        a.status = AgentStatus::Dead;
        let snapshot = a.clone();
        drop(agents);
        self.by_token.lock_safe().remove(&snapshot.token);
        if let Some(p) = snapshot.pty_id {
            self.by_pty.lock_safe().remove(&p);
            self.delivery.lock_safe().remove(&p);
        }
        // Attention bookkeeping is per-live-agent; drop this one's entries.
        self.attn_reports.lock_safe().remove(agent_id);
        self.attn_quiet.lock_safe().remove(agent_id);
        self.attn_waiting_ack.lock_safe().remove(agent_id);
        self.attn_emitted.lock_safe().remove(agent_id);
        // Cross-workspace channels (#271): a dead agent's channel membership
        // is garbage the same way — the pane a peer's `channel_send` would
        // land in is gone. Tears the channel down (and notifies the
        // stranded peer) if this drops it below 2 members.
        self.cleanup_agent_channel(agent_id, &snapshot.group);
        // #925: this is a `remove_file`, so the id reaching the file name is
        // validated like every other member of the family. Fail-closed into the
        // existing best-effort degrade — an id that could not name this file is
        // an id that never wrote one, so there is nothing to reclaim.
        if let Ok(agent_seg) = PathSegment::parse(agent_id) {
            let _ = fs::remove_file(
                self.group_dir(&snapshot.group).join("configs").join(format!("{agent_seg}.json")),
            );
            // #3983: omp's config is a directory of its own, holding the
            // pane's token.
            let configs = self.group_dir(&snapshot.group).join("configs");
            let _ = fs::remove_dir_all(omp_extension_dir(&configs, &agent_seg));
        }
        // #2515 C1: codex's generated file is the one that does NOT live under
        // the group dir — it is a profile in the human's `CODEX_HOME` — so the
        // line above cannot reach it and it needs its own removal.
        //
        // Unconditional rather than gated on this agent's CLI, and that is the
        // safer direction on both sides: the removal is a `remove_file` of a
        // path derived entirely from this agent's own id, so for a non-codex
        // agent it removes a file that was never written and costs one failed
        // syscall — while gating on `cli_for_agent` would leave a real profile
        // behind for any agent whose recorded CLI has drifted from what it was
        // spawned on. A file in a vendor's user directory that nothing cleans
        // up is #502 by another route; the startup sweep is the backstop, not
        // the plan.
        self.remove_codex_profile(agent_id);
        self.audit(&snapshot.group, brand::AUDIT_ACTOR, "agent-exit",
            json!({ "agent": agent_id, "exit_code": exit_code }));
        crate::obs::breadcrumb(
            "agent-dead",
            &format!("agent={agent_id} pty={:?} code={exit_code:?}", snapshot.pty_id),
        );
        self.persist_agent_record(&snapshot, "dead");
        // Durably capture final usage before the pane is fully torn down, so a
        // recycled/killed agent still counts toward the group's lifetime total
        // (issue #42). The transcript remains readable after exit; the
        // statusline does not, but token usage is the source we rely on.
        let cli = self.cli_for_agent(&snapshot);
        let usage = self.compute_usage_snapshot(&snapshot, &cli);
        self.upsert_usage_snapshot(&snapshot.group, usage);
        Some(snapshot)
    }

    /// A pane's process ended: mark its agent dead and keep the last output tail.
    /// `expected` and `total_bytes` are kept in the signature for the pty exit
    /// path; nobody is notified of the exit.
    pub fn on_pty_exit(
        &self,
        pty_id: u32,
        exit_code: Option<u32>,
        tail: &str,
        _total_bytes: u64,
        _expected: bool,
    ) {
        let agent_id = match self.by_pty.lock_safe().get(&pty_id).cloned() {
            Some(id) => id,
            None => return,
        };
        if !tail.is_empty() {
            if let Some(a) = self.agents.lock_safe().get_mut(&agent_id) {
                a.last_exit_tail = Some(tail.to_string());
            }
        }
        let _ = self.mark_dead(&agent_id, exit_code);
    }

}
