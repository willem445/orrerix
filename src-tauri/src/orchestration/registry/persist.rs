//! Durable registry state: the registry's wiring and path accessors
//! (`group_dir`, `next_group_id`, `ledger_path`, `attachments_dir`), the
//! group's `state.json`, the session digest, the durable agent-id high-water
//! mark, the durable roster and session-id learning (`persist_agent_record`,
//! `group_records`, `associate_session`, `session_*`), loading
//! `group.json` (`load_group_file`) and the on-disk group registry
//! (`existing_group_ids`), as an `impl OrchRegistry` block (#3498). The
//! designs are `docs/design/orchestration.md`,
//! `docs/design/session-id-learning.md` and
//! `docs/design/groupid-and-path-roots.md`.

use super::*;

impl OrchRegistry {
    /// Record the `Arc` the registry is stored behind so `&self` methods can
    /// spawn background work that outlives the current call. Call once, right
    /// after wrapping the registry in an `Arc`.
    pub fn set_self_arc(self: &Arc<Self>) {
        *self.self_arc.lock_safe() = Arc::downgrade(self);
    }

    /// Upgrade the stored weak self-handle. `None` in unit tests that build a
    /// bare registry without calling `set_self_arc` — background helpers then
    /// simply don't run.
    pub(in crate::orchestration) fn arc(&self) -> Option<Arc<Self>> {
        self.self_arc.lock_safe().upgrade()
    }

    /// Default persistent root: `<data root>/orchestration` (see `obs::data_root`).
    pub fn default_root() -> PathBuf {
        crate::obs::data_root().join("orchestration")
    }

    pub fn set_app(&self, app: AppHandle) {
        *self.app.lock_safe() = Some(app);
    }

    /// The process's declared-root registry (#1042). `lib.rs` `manage`s this
    /// `Arc` so commands reach the same instance this registry populates; the
    /// integration tests call it to assert what a group create declared.
    pub fn roots(&self) -> Arc<RootRegistry> {
        Arc::clone(&self.roots)
    }

    pub fn set_port(&self, port: u16) {
        self.port.store(port, Ordering::SeqCst);
    }

    pub fn port(&self) -> u16 {
        self.port.load(Ordering::SeqCst)
    }

    /// **The one place a group-scoped path is assembled** (#904). Every
    /// group-scoped path in the process descends from this join.
    ///
    /// It takes a [`GroupId`], not a `&str`, and that is the whole point:
    /// CLAUDE.md hard constraint 6 used to say this join *trusts* its caller,
    /// which was never a claim about the id but about the transport — only our
    /// own in-process webview can invoke a `#[tauri::command]`. That is a fact
    /// #888's remote engine dissolves. The proof now travels with the value, so
    /// the join cannot be reached with anything unvalidated, from any caller,
    /// over any transport.
    ///
    /// `GroupId` deliberately does not implement `AsRef<Path>`, so this is not
    /// merely the conventional place to build a group path — it is the only
    /// expressible one.
    pub(in crate::orchestration) fn group_dir(&self, group: &GroupId) -> PathBuf {
        group_dir_at(&self.root, group)
    }

    /// This group's OpenCode session store — the file `OPENCODE_DB` points
    /// every opencode pane in the group at (#722).
    ///
    /// One function rather than two `join`s at the two call sites, because the
    /// spawn that CREATES this path and the usage read that CONSUMES it
    /// disagreeing would not fail loudly: the reader would simply find no
    /// database and report an agent as having spent nothing.
    #[doc(hidden)] // pub for integration tests
    pub fn opencode_db_path(&self, group: &GroupId) -> PathBuf {
        self.group_dir(group).join(OPENCODE_DB_SUBDIR).join(OPENCODE_DB_FILE)
    }

    /// This group's pi session store — the directory `--session-dir` points
    /// every pi pane in the group at (#2126).
    ///
    /// One function rather than a `join` at each call site, for the reason
    /// [`Self::opencode_db_path`]'s doc gives: the spawn that CREATES this
    /// path and the reads that CONSUME it disagreeing would not fail loudly —
    /// the reader would simply find no session and report the pane as
    /// unresumable.
    ///
    /// **A directory, not a file, and its layout is pi's rather than
    /// loomux's.** With `--session-dir <dir>` pi writes the session file
    /// DIRECTLY under `<dir>` — `SessionManager.create` uses the given
    /// directory with no per-cwd subdirectory, unlike the default store, whose
    /// `--<cwd with every separator and colon replaced by ->--` segment is
    /// what makes the default layout cwd-keyed. So one flat directory per
    /// group holds `<timestamp>_<uuid>.jsonl` for every pane in it, and a
    /// lookup by id is an exact `_<id>.jsonl` filename-suffix match.
    /// Delegates to [`pi_sessions_in`] rather than joining, because the launch
    /// line is built from a `group_dir: &Path` that has no [`GroupId`] in
    /// scope — so the two would otherwise be two independent spellings of one
    /// directory, which is precisely what this function exists to prevent.
    #[doc(hidden)] // pub for integration tests
    pub fn pi_sessions_dir(&self, group: &GroupId) -> PathBuf {
        pi_sessions_in(&self.group_dir(group))
    }

    // ---------- durable state ----------

    // ---------- session digest (#250/#324 slice B) ----------

    // ---------- durable agent-id high-water mark (#524) ----------

    /// Path of the durable agent-id high-water mark (#524).
    ///
    /// At the orchestration ROOT, beside the group dirs rather than inside
    /// one, because [`seq`](Self::seq) is registry-global: the same counter
    /// mints `w-3` in one group and `rev-4` in the next. A per-group file (the
    /// issue's literal option (a)) would need a max-across-every-group read
    /// before the first mint, and would still LOSE the mark whenever a group
    /// dir is swept — while the artifacts keyed by the ids it handed out do
    /// not go with it. A stale `agent/rev-8` branch in the human's repo,
    /// colliding with a freshly re-minted `rev-8`, is the collision #227
    /// actually hit.
    ///
    /// A plain file here is invisible to both root scans: `session_roles`
    /// skips any entry without a `group.json`, and `existing_group_ids`
    /// filters on `is_dir()`.
    fn agent_seq_path(&self) -> PathBuf {
        self.root.join("agent-seq.json")
    }

    /// Seed [`seq`](Self::seq) from durable state, exactly once. **Caller must
    /// hold `agent_seq_persist`.**
    ///
    /// Two sources, in order of authority:
    ///
    /// 1. `agent-seq.json` — written by every mint since #524, so it is by
    ///    construction at least as high as any id this install handed out.
    /// 2. Failing that (a fresh install has no file; so does the first launch
    ///    after upgrading to a build that has this), the **durable roster** —
    ///    `agents.json` in every group dir. That file already exists and
    ///    already records every id, so an install that predates the counter
    ///    file does not have to re-mint its way through a collision before
    ///    the protection starts working. This is the "derive it from state you
    ///    already keep" alternative the issue asks to weigh, used where it is
    ///    genuinely better (migration) rather than as the mechanism, because
    ///    as the mechanism it fails in two directions the file does not: it
    ///    misses an agent whose spawn crashed between the mint and the roster
    ///    write, and it forgets everything when a group dir is swept.
    fn seed_agent_seq_locked(&self) {
        if self.agent_seq_seeded.swap(true, Ordering::SeqCst) {
            return;
        }
        let from_file = fs::read_to_string(self.agent_seq_path())
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v["high_water"].as_u64())
            .map(|n| n.min(u32::MAX as u64) as u32);
        // **Both sources, always the higher** — not the file with the roster
        // as a fallback (rev-13's blocking finding on #604). Consulting the
        // roster only when the file is missing trusts a file that is known to
        // be able to LIE: `mint_agent_seq` audits a failed write and does not
        // propagate it, so the id it just returned goes on to be worktreed,
        // rostered and audited while the mark that reserved it never reached
        // disk. The file then parses to a value BELOW the roster, the old
        // `match` took it at face value, and the next restart reissued a live
        // id — #524's own bug, back through #524's own degraded path.
        //
        // The floor's two weaknesses (it misses a spawn that died before its
        // roster write; it forgets a swept group dir) are arguments against
        // the roster as the ONLY source, which is what they were written for.
        // A max inherits each source's strength and neither's weakness, and
        // costs one directory scan per process — which the migration path
        // already paid for.
        let mark = from_file.unwrap_or(0).max(self.agent_seq_floor_from_rosters());
        // `fetch_max`, not `store`: a seed may never move the counter
        // BACKWARDS, which is the one direction that reintroduces the bug.
        self.seq.fetch_max(mark, Ordering::SeqCst);
    }

    /// Highest agent-id suffix recorded in any group's durable roster — one of
    /// the two sources `seed_agent_seq_locked` takes the max of, never a
    /// fallback consulted only when the other is missing (see its comment).
    /// Best-effort by construction: an unreadable root, group dir, or
    /// `agents.json` contributes nothing rather than failing a spawn.
    fn agent_seq_floor_from_rosters(&self) -> u32 {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return 0;
        };
        let mut high = 0u32;
        for e in entries.flatten().filter(|e| e.path().is_dir()) {
            let Ok(text) = fs::read_to_string(e.path().join("agents.json")) else {
                continue;
            };
            let Ok(list) = serde_json::from_str::<Vec<AgentRecord>>(&text) else {
                continue;
            };
            for r in list {
                if let Some(n) = agent_id_suffix(&r.id) {
                    high = high.max(n);
                }
            }
        }
        high
    }

    /// Take the next agent-id suffix, durably (#524) — the ONLY way a value
    /// leaves [`seq`](Self::seq).
    ///
    /// Seed, `fetch_add` and persist all happen under one lock, so the file
    /// can never end up below an id already handed out (see
    /// `agent_seq_persist`'s doc). The write lands BEFORE the id is returned,
    /// which is what makes the guarantee survive a crash mid-spawn: the
    /// caller has not yet cut a worktree, written a roster row, or emitted an
    /// audit line, so there is no window where an artifact outlives the mark
    /// that reserved its id.
    ///
    /// A failed write is audited to `group` and not propagated — the same
    /// rule `persist_queues` follows, for the same reason: failing the spawn
    /// would turn a durability degradation into an outage of the thing being
    /// made durable.
    ///
    /// A spawn that mints and then fails (a guardrail refusal, a worktree that
    /// won't cut) leaves its id spent, which is unchanged from before this and
    /// deliberately not "fixed": returning an id to the pool is exactly the
    /// reuse this closes. The sequence has gaps; that is what a gap means.
    pub(in crate::orchestration) fn mint_agent_seq(&self, group: &GroupId) -> u32 {
        let _writer = self.agent_seq_persist.lock_safe();
        self.seed_agent_seq_locked();
        // `saturating_add` under the lock, not `fetch_add` (rev-13 N1). A
        // stored `high_water` at `u32::MAX` — implausible, but the one input
        // where the parse-side clamp does NOT fail safe — made the atomic wrap
        // to 0 and the `+ 1` overflow, and `[profile.release]` sets no
        // `overflow-checks`, so the shipped binary would wrap silently where
        // `cargo test` panics. Wrapping is the worst possible failure here: it
        // reissues from `w-1` and collides with EVERY live id at once.
        // Saturating instead pins the counter at the ceiling — still broken,
        // but broken in the direction that hands out no id twice until the
        // next mint, and it says so out loud rather than looking healthy.
        // Load/store is safe because every mint holds this lock and nothing
        // else touches `seq`.
        let prev = self.seq.load(Ordering::SeqCst);
        let seq = prev.saturating_add(1);
        self.seq.store(seq, Ordering::SeqCst);
        if seq == prev {
            self.audit(group, brand::AUDIT_ACTOR, "agent-seq-exhausted", json!({
                "seq": seq,
                "detail": "agent-id counter is at u32::MAX — ids are no longer unique",
            }));
        }
        let body = serde_json::to_string_pretty(&json!({
            "high_water": seq,
            "updated_ms": now_ms(),
        }))
        .unwrap();
        if let Err(e) = atomic_write(&self.agent_seq_path(), body.as_bytes()) {
            self.audit(group, brand::AUDIT_ACTOR, "agent-seq-persist-failed", json!({
                "seq": seq, "error": e.to_string(),
            }));
        }
        seq
    }

    // ---------- durable roster (session ↔ role mapping, resume) ----------

    /// Upsert an agent into the group's `agents.json`. Best-effort like the
    /// audit log; shares the file lock with the task board.
    pub(in crate::orchestration) fn persist_agent_record(&self, entry: &AgentEntry, status: &str) {
        let _guard = self.tasks_lock.lock_safe();
        let path = self.group_dir(&entry.group).join("agents.json");
        let mut list: Vec<AgentRecord> = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let record = AgentRecord {
            id: entry.id.clone(),
            role: entry.role.as_str().into(),
            block: entry.block.clone(),
            name: entry.name.clone(),
            name_source: entry.name_source,
            session: entry.session_id.clone(),
            cwd: entry.cwd.clone(),
            status: status.to_string(),
            updated_ms: now_ms(),
            task: entry.task.clone(),
            branch: entry.branch.clone(),
            pane_kind: entry.pane_kind.clone(),
            forked_from: entry.forked_from.clone(),
        };
        // Match by (id, session). Since #524 an id is never re-minted, so a
        // bare-id match can no longer overwrite a DIFFERENT run's record —
        // but the pair stays, and not merely out of caution: rosters written
        // before #524 are still on disk and do contain repeated ids, and the
        // session half is what keeps a copilot placeholder (session `None`)
        // upgradable in place. A session-bearing record also supersedes
        // this run's placeholder for the same id — copilot writes an entry
        // with no session at spawn, then upgrades it once its session id is
        // discovered (only placeholders have session == None).
        match list.iter_mut().find(|r| {
            r.id == record.id && (r.session == record.session || r.session.is_none())
        }) {
            Some(r) => *r = record,
            None => list.push(record),
        }
        let _ = fs::create_dir_all(self.group_dir(&entry.group));
        // Atomic replace so a failed write can't wipe the agent roster (#133).
        // Holds `tasks_lock` (taken above), so writes are serialized.
        let body = serde_json::to_string_pretty(&list).unwrap();
        let _ = atomic_write(&path, body.as_bytes());
        // #2985: the same roster, projected into the flat form the `gh` shim
        // can read from POSIX `sh` — written from THIS list, under THIS lock,
        // in the same atomic-replace style, so the close gate can never be
        // deciding from a roster that disagrees with `agents.json`. A failed
        // write leaves the previous file intact and the gate then refuses a
        // close it cannot attribute, which is the safe direction.
        let rows: Vec<(String, String, Option<String>)> = list
            .iter()
            .filter(|r| r.status != "dead")
            .map(|r| (r.id.clone(), r.role.clone(), r.branch.clone()))
            .collect();
        let _ = atomic_write(
            &self.group_dir(&entry.group).join(OWNER_ROSTER_FILE),
            render_owner_roster(&rows).as_bytes(),
        );
    }

    /// Load a group's persisted identity (repo + guardrails) from group.json.
    ///
    /// See [`read_blocks`] for how a pre-#222 group.json (flat per-role fields,
    /// no `blocks` array) is migrated to the block roster on read.
    #[doc(hidden)] // pub for integration tests (the #222 migration is asserted on this)
    pub fn load_group_file(&self, group: &GroupId) -> Option<(String, Guardrails)> {
        let v: Value =
            serde_json::from_str(&fs::read_to_string(self.group_dir(group).join("group.json")).ok()?).ok()?;
        let repo = v["repo"].as_str()?.to_string();
        let g = &v["guardrails"];
        let s = |k: &str, fb: &str| g[k].as_str().unwrap_or(fb).to_string();
        Some((
            repo,
            Guardrails {
                max_agents: g["max_agents"].as_u64().unwrap_or(4) as u32,
                agent_cli: s("agent_cli", "claude"),
                // The roster (#222). A group.json written by an older loomux has
                // no `blocks` array — only the eight flat per-role fields — so
                // rebuild the equivalent 4-block roster from those. That is the
                // whole migration: a pre-#222 group rejoins with exactly the CLIs
                // and models it was launched with.
                blocks: read_blocks(g),
                // The advanced-orchestrator toggle (#222). Absent → false: a
                // group launched before the toggle existed ran the built-in
                // roster, so that is what it rejoins as. This is also what makes
                // the toggle durable — a resumed orchestration (session browser)
                // rebuilds its guardrails from here, not from a launcher form.
                advanced_orchestrator: g["advanced_orchestrator"].as_bool().unwrap_or(false),
                // #1689: which workflow file this group runs. Absent (every
                // group.json written before named workflows) or empty → the
                // `default` name, which resolves to `.orrerix/workflow.yml` —
                // exactly the file that group has always been running.
                //
                // A value that is not a usable name falls back to `default`
                // rather than failing the load. That is the same posture
                // `agent_cli` takes two lines up and `clamped()` takes for a
                // hand-edited roster: a group.json somebody edited by hand must
                // still rejoin. The refusal that matters is the one at
                // `WorkflowName::parse`, which is what stops the string from
                // reaching a path join; nothing here is reachable without it.
                workflow: g["workflow"]
                    .as_str()
                    .and_then(|s| workflow::WorkflowName::parse(s).ok())
                    .unwrap_or_default(),
                auto_ops: g["auto_ops"].as_bool().unwrap_or(true),
                idle_kill_minutes: g["idle_kill_minutes"].as_u64().unwrap_or(0) as u32,
                max_spawns_per_hour: g["max_spawns_per_hour"].as_u64().unwrap_or(0) as u32,
                watchdog_stall_minutes: g["watchdog_stall_minutes"].as_u64().unwrap_or(0) as u32,
                // Autonomous token budget (#83) is a durable human choice, like
                // max_agents: absent in older group.json → 0 (no cap).
                autonomy_budget_tokens: g["autonomy_budget_tokens"].as_u64().unwrap_or(0),
                // Idle-tick window (#83): absent → 0 → clamped() maps to the default.
                idle_tick_minutes: g["idle_tick_minutes"].as_u64().unwrap_or(0) as u32,
                // Idle-tick activity floor (#83): absent → 0 → clamped() → default.
                idle_activity_floor_bytes: g["idle_activity_floor_bytes"].as_u64().unwrap_or(0),
                // #496 input-defer bound: absent → 0 → clamped() → default (15m).
                idle_tick_input_defer_max_minutes:
                    g["idle_tick_input_defer_max_minutes"].as_u64().unwrap_or(0) as u32,
                // Compact-nudge (#287): absent → 0 → off, exactly the conservative
                // default a group.json written before this field existed means.
                compact_nudge_minutes: g["compact_nudge_minutes"].as_u64().unwrap_or(0) as u32,
                compact_nudge_roles: g["compact_nudge_roles"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                    .unwrap_or_default(),
                // Min-context floor (benchtest finding): absent → 0 → off.
                // Tri-state: absent/null → None (unset — the smart default
                // resolves at gate-evaluation time, not here).
                compact_nudge_min_context_percent:
                    g["compact_nudge_min_context_percent"].as_u64().map(|v| v as u32),
                // Context escalation: absent on a legacy group means the new 45% default;
                // a stored 0 remains the human's explicit off choice.
                compact_context_threshold_percent: g["compact_context_threshold_percent"]
                    .as_u64()
                    .unwrap_or(DEFAULT_COMPACT_CONTEXT_THRESHOLD_PERCENT as u64) as u32,
                // Context-window override (PR #329 round 7): absent → None →
                // defer entirely to the model-based guess, the conservative
                // default for a group.json written before this field existed.
                context_window_tokens_override: g["context_window_tokens_override"].as_u64(),
                // The resolved intake profile (#382 P1). Absent → the
                // built-in default, same migration guarantee as `blocks`.
                intake: read_intake(g),
                // Idle-tick intake gate (#332/#429): absent/null → None — the
                // smart default resolves at gate-evaluation time (not here),
                // matching `compact_nudge_min_context_percent`'s tri-state load
                // just above.
                intake_poll_minutes: g["intake_poll_minutes"].as_u64().map(|v| v as u32),
                // The fallback backstop: absent → 0 → clamped() maps to the default.
                idle_tick_fallback_minutes: g["idle_tick_fallback_minutes"].as_u64().unwrap_or(0) as u32,
                // #864: the backoff ceiling; absent → 0 → clamped() maps to the
                // default, so a pre-#864 group.json gets the backoff rather
                // than a 0 that would pin it to the base forever.
                idle_tick_fallback_max_minutes: g["idle_tick_fallback_max_minutes"].as_u64().unwrap_or(0) as u32,
            },
        ))
    }

    // ---------- groups & agents ----------

}
