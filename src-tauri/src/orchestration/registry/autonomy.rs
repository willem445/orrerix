//! The group's autonomy guardrails: notification and spawn-expansion
//! preferences, autonomous mode and its suspensions, auto-merge, auto-release,
//! full autonomy and dangerous mode, the budgets and the idle-tick and
//! compact-nudge knobs with their persistence, the autonomy read-back, the
//! agent cap (`set_max_agents`) and the spawn-rate check, as an
//! `impl OrchRegistry` block (#3498). The design is
//! `docs/design/orchestration.md`.

use super::*;

impl OrchRegistry {
    /// Whether desktop notifications are enabled for a group.
    pub fn notify_enabled(&self, group: &GroupId) -> bool {
        self.notify_groups.lock_safe().contains(group)
    }

    /// Whether this group has opted OUT of the #260 minimize-on-spawn default
    /// (i.e. wants delegate panes to keep opening expanded, the pre-#260
    /// behavior). Feeds `spawn_opens_minimized` at each delegate spawn.
    pub fn spawn_expanded(&self, group: &GroupId) -> bool {
        self.spawn_expanded_groups.lock_safe().contains(group)
    }

    // ---------- autonomous mode (#83): idle-tick + auto-merge + budget ----------

    /// Whether autonomous idle-ticking is enabled for a group (drives the toggle
    /// button state and gates the idle-tick loop).
    pub fn is_autonomous(&self, group: &GroupId) -> bool {
        self.autonomous_groups.lock_safe().contains(group)
    }

    /// The usage-token count captured when autonomous mode was last enabled — the
    /// anchor the budget meters spend *from*, stored as the `autonomous` marker's
    /// content so it survives restarts. 0 when off or unstamped (legacy/empty
    /// marker → meters against 0, i.e. all history, which is the safe/conservative
    /// direction: it can only suspend *sooner*).
    pub(in crate::orchestration) fn autonomy_anchor(&self, group: &GroupId) -> u64 {
        fs::read_to_string(self.group_dir(group).join("autonomous"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0)
    }

    /// Whether autonomous mode is OFF *because the budget enforcer suspended it*
    /// (as opposed to a plain user toggle-off or never-on). Backed by a durable
    /// `autonomy_suspended` marker written by `enforce_autonomy_budgets` and
    /// cleared on a genuine re-enable, so it survives restarts. Only meaningful
    /// while off — `autonomy_state` gates it on `!is_autonomous`.
    fn autonomy_suspended(&self, group: &GroupId) -> bool {
        self.group_dir(group).join("autonomy_suspended").is_file()
    }

    /// Whether the orchestrator may merge adequately-tested PRs itself for a group
    /// (auto-merge gate off = the default human merge gate). Drives the toggle
    /// state and is mirrored into the orchestrator's kickoff config.
    pub fn is_auto_merge(&self, group: &GroupId) -> bool {
        self.auto_merge_groups.lock_safe().contains(group)
    }

    /// Whether the orchestrator may publish releases/tags itself for a group
    /// (auto-release gate off = releases need a per-tag human grant). Independent
    /// of auto-merge. Drives the toggle state + mirrored into the kickoff config.
    pub fn is_auto_release(&self, group: &GroupId) -> bool {
        self.auto_release_groups.lock_safe().contains(group)
    }

    /// The guardrails this group is RUNNING — its roster, its pinned workflow
    /// name and its resolved intake profile — or `None` when this registry no
    /// longer holds the group (it ended, or the id names nothing).
    ///
    /// Exists for `gh.rs` (#2663), which has to answer "what is THIS group's
    /// writable label vocabulary" and had no way to ask. The whole struct rather
    /// than the one field, because it is the same `&Guardrails` the #1689 pair
    /// (`load_active_workflow` / `active_workflow_path`) takes, so a caller that
    /// later needs the group's FILE reaches for that pair instead of growing a
    /// second accessor beside this one.
    ///
    /// **`None` is not "the built-in"**, deliberately, and that is the difference
    /// from [`hold_label_of`] one line down: a caller that could not find the
    /// group must be able to tell that apart from a group that resolved to the
    /// built-in, because the two have different right answers (`gh.rs` falls back
    /// to the REPO's file for the first and must not for the second).
    pub fn guardrails_of(&self, group: &GroupId) -> Option<Guardrails> {
        self.groups.lock_safe().get(group).map(|g| g.guardrails.clone())
    }

    /// This group's resolved veto spelling (#778) — `guardrails.intake.hold`,
    /// falling back to the built-in for a group this registry no longer holds.
    ///
    /// One accessor, so every agent-facing surface that names the veto (the
    /// contract's `{{HOLD_LABEL}}`, the kickoff clause, the toggle notice) reads
    /// the same field the intake poller checks against. The whole B1 defect was
    /// three surfaces each answering this question for themselves.
    pub(in crate::orchestration) fn hold_label_of(&self, group: &GroupId) -> String {
        self.groups
            .lock_safe()
            .get(group)
            .map(|g| g.guardrails.intake.hold.clone())
            .filter(|h| !h.trim().is_empty())
            .unwrap_or_else(builtin_hold_label)
    }

    /// Whether full autonomy (#778) is on for a group: the orchestrator self-selects
    /// eligible work on its idle tick instead of waiting for the opt-in label funnel.
    pub fn is_full_autonomy(&self, group: &GroupId) -> bool {
        self.full_autonomy_groups.lock_safe().contains(group)
    }

    /// The goal string qualifying full autonomy for a group — the `full_autonomy`
    /// marker's *content*, the same anchor-in-content shape `set_autonomous` uses for
    /// the budget anchor, so consent and the parameter that qualifies it are written
    /// atomically and come back together across a restart. `None` when the mode is
    /// on with no goal (empty marker), which renders as "no goal set" rather than as
    /// a goal that got lost.
    ///
    /// **Gated on `is_full_autonomy`, and the gate is the point, not a formality.**
    /// The marker's presence is NOT equivalent to the mode being on: the force-clear
    /// paths are money-stops that drop the in-memory flag unconditionally and remove
    /// the marker only best-effort (`force_disable_full_autonomy`'s `let _ =`), so a
    /// disk failure genuinely leaves a marker — goal and all — behind while the mode
    /// is off. In that window `full_autonomy_groups` is the authority, and reporting
    /// the orphaned goal would have `orch_autonomy` claim consent that is not in
    /// force. Gating here rather than at the one JSON call site makes that total: no
    /// future caller can reintroduce it. (The orphaned marker itself is cleared by
    /// the restart reconcile in `create_group`.)
    ///
    /// Re-sanitized on read: the marker is a file a human can hand-edit, and a
    /// newline smuggled in there would reach a CLI paste. The sanitizer is
    /// idempotent, so this costs nothing for the normal path.
    pub fn full_autonomy_goal(&self, group: &GroupId) -> Option<String> {
        if !self.is_full_autonomy(group) {
            return None;
        }
        let goal = fs::read_to_string(self.group_dir(group).join("full_autonomy")).ok()?;
        let goal = sanitize_full_autonomy_goal(&goal);
        (!goal.is_empty()).then_some(goal)
    }

    /// Whether supervised dangerous mode is on for a group (the human is present and
    /// authorized manual merges/releases outside autonomous mode). Mutually
    /// exclusive with autonomous.
    pub fn is_dangerous_mode(&self, group: &GroupId) -> bool {
        self.dangerous_groups.lock_safe().contains(group)
    }

    /// [`Self::autonomy_state`], with the usage memo's freshness window as a
    /// parameter (#743 S4b) — the only figure it affects is
    /// `spend_since_enable_tokens`, which is derived from the group's lifetime
    /// token total. `Duration::ZERO` keeps a live read.
    #[doc(hidden)] // pub for integration tests
    pub fn autonomy_state_within(&self, group: &GroupId, usage_max_age: Duration) -> Value {
        let on = self.is_autonomous(group);
        let rails = self.group(group).map(|g| g.guardrails);
        let budget = rails.as_ref().map(|g| g.autonomy_budget_tokens).unwrap_or(0);
        let idle_tick_minutes = rails
            .as_ref()
            .map(|g| g.idle_tick_minutes)
            .filter(|&m| m > 0)
            .unwrap_or(DEFAULT_IDLE_TICK_MINUTES);
        let anchor = if on { self.autonomy_anchor(group) } else { 0 };
        let spend = on.then(|| {
            self.group_token_total_within(group, usage_max_age)
                .saturating_sub(anchor)
        });
        // `suspended` is meaningful only while OFF: true iff the budget enforcer
        // (not the user) flipped it off, so the UI can distinguish "budget spent —
        // raise it or re-enable" from a plain user toggle-off.
        let suspended = !on && self.autonomy_suspended(group);
        let floor = rails
            .as_ref()
            .map(|g| g.idle_activity_floor_bytes)
            .filter(|&b| b > 0)
            .unwrap_or(DEFAULT_IDLE_ACTIVITY_FLOOR_BYTES);

        // Idle-tick observability (while on). `tick_status` is the honest reason the
        // UI renders; `eligible_in_secs` is a *real* countdown only when one exists
        // — never a lying 0 that hits zero while a non-time gate holds the tick
        // (rev-59). Statuses:
        //   "off"                 — autonomous off / no live orchestrator (null secs)
        //   "starting"            — orchestrator still booting (not Running); the tick
        //                           only considers Running panes, so no timer yet (null)
        //   "paused"              — group paused: delivery suppressed, so NO tick fires
        //                           however long the clock runs; secs = null (not a lie)
        //   "counting_down"       — quiet clock < window; secs = time left in window
        //   "eligible"            — window met, latch clear, under cap; secs = 0
        //                           (fires within one loop pass, ≤ IDLE_TICK_INTERVAL)
        //   "waiting_for_activity"— already ticked this window (latch set); no timer
        //                           gates it — it waits for the orchestrator to emit
        //                           output — so secs = null, NOT 0
        //   "rate_capped"         — the per-hour cap is full; secs = time until the
        //                           oldest tick ages out of the window (a real timer)
        let (quiet_secs, eligible_in_secs, tick_status) = if on {
            self.idle_tick_observability(group, idle_tick_minutes)
        } else {
            (None, None, "off")
        };
        json!({
            "autonomous": on,
            "auto_merge": self.is_auto_merge(group),
            "auto_release": self.is_auto_release(group),
            // Full autonomy (#778) and its goal. The goal is null whenever the mode
            // is off — the marker that holds it only exists while it is on — so the
            // panel never renders a goal that isn't in force.
            "full_autonomy": self.is_full_autonomy(group),
            "full_autonomy_goal": self.full_autonomy_goal(group),
            // The group's resolved veto spelling (#778), so the panel's own
            // full-autonomy help and header chip name the label THIS group's
            // poller honors. Reported unconditionally (not only while the mode
            // is on, unlike the goal): the help text explains what the toggle
            // WOULD do, and it has to be true before the human flips it.
            "hold_label": self.hold_label_of(group),
            "dangerous_mode": self.is_dangerous_mode(group),
            "budget_tokens": budget,
            "budget_anchor_tokens": anchor,
            "spend_since_enable_tokens": spend,
            "suspended": suspended,
            "idle_tick_minutes": idle_tick_minutes,
            "idle_activity_floor_bytes": floor,
            "quiet_secs": quiet_secs,
            "eligible_in_secs": eligible_in_secs,
            "tick_status": tick_status,
        })
    }

    /// Compute the honest idle-tick countdown for `autonomy_state` (#83, rev-59):
    /// `(quiet_secs, eligible_in_secs, tick_status)`, folding the quiet clock, the
    /// one-notice latch, and the per-hour cap so a rendered `eligible_in_secs`
    /// never hits 0 while a non-time gate still holds the tick. See the caller's
    /// status table. `now_ms` is read once here so the arithmetic is self-contained.
    fn idle_tick_observability(
        &self,
        group: &GroupId,
        idle_tick_minutes: u32,
    ) -> (Option<u64>, Option<u64>, &'static str) {
        let now = now_ms();
        // The orchestrator's status + quiet clock + latch (maintained by the loop).
        let orch = self
            .agents
            .lock_safe()
            .values()
            .find(|a| a.group == group && a.role == Role::Orchestrator
                && a.status != AgentStatus::Dead)
            .map(|a| (a.status, a.last_progress_ms, a.idle_tick_notified));
        let Some((status, since, latched)) = orch else {
            return (None, None, "off"); // no live orchestrator → no meter
        };
        // Transient boot: `idle_tick_tick` only ticks a Running orchestrator, so a
        // Starting one has no live countdown yet — report it honestly, not a timer.
        if status != AgentStatus::Running {
            return (None, None, "starting");
        }
        let quiet = now.saturating_sub(since) / 1000;
        let window = idle_tick_minutes as u64 * 60;
        let quiet_remaining = window.saturating_sub(quiet);

        // Paused: `idle_tick_tick` skips paused groups wholesale (delivery is
        // suppressed there), so NO tick fires however long the quiet clock runs.
        // Mirror the latch branch — the quiet clock is still live but there is no
        // countdown — so the panel never shows a ticking timer while paused.
        if self.is_paused(group) {
            return (Some(quiet), None, "paused");
        }
        // Latch: already ticked this window — no timer counts down to the next
        // (it waits for the orchestrator to produce output), so report it as such
        // rather than a false 0.
        if latched {
            return (Some(quiet), None, "waiting_for_activity");
        }
        // Per-hour cap: if the trailing-hour tick count is at the cap, the next
        // tick is gated until the oldest ages out — a real timer, so fold it in.
        let cap_remaining = {
            let times = self.idle_tick_times.lock_safe();
            let recent: Vec<u64> = times
                .get(group)
                .map(|v| v.iter().copied().filter(|&t| now.saturating_sub(t) < SPAWN_RATE_WINDOW_MS).collect())
                .unwrap_or_default();
            if recent.len() as u32 >= MAX_IDLE_TICKS_PER_HOUR {
                let oldest = recent.iter().copied().min().unwrap_or(now);
                Some((oldest + SPAWN_RATE_WINDOW_MS).saturating_sub(now) / 1000)
            } else {
                None
            }
        };
        if let Some(cap_wait) = cap_remaining {
            // Eligible only once BOTH the quiet window and a cap slot are satisfied.
            return (Some(quiet), Some(quiet_remaining.max(cap_wait)), "rate_capped");
        }
        if quiet_remaining > 0 {
            (Some(quiet), Some(quiet_remaining), "counting_down")
        } else {
            (Some(quiet), Some(0), "eligible")
        }
    }

}
