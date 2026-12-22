//! Standalone panes, lead panes and session forks: preparing, binding and
//! adopting a standalone pane (#271), a lead pane's identity and children
//! (#2519), and forking a delegate's session into a new pane (#3318), as an
//! `impl OrchRegistry` block (#3498). The designs are
//! `docs/design/lead-pane.md` and `docs/design/session-fork.md`.

use super::*;

/// How long a typed fork waits, from the moment it is queued, for its `/fork` to be
/// submitted (#3930). It covers the pane's boot wait (`READY_MAX_WAIT`), a quick
/// question hold, and the submit's own confirmation window.
pub const SOLO_FORK_CONFIRM_BOUND: std::time::Duration = std::time::Duration::from_secs(60);
/// How often the wait reads the pane's last delivery (#3930).
const SOLO_FORK_CONFIRM_POLL: std::time::Duration = std::time::Duration::from_millis(250);

impl OrchRegistry {
    // ---------- standalone panes (#271 W3 addendum, part A) ----------
    //
    // A standalone (launcher) pane has no orchestration group and, before
    // this, no MCP identity at all. To make one a first-class channel member
    // it needs exactly what any channel member needs: an `AgentEntry` with a
    // `pty_id` (delivery is hard-keyed to that), and — only if it's meant to
    // `channel_send` — a token + MCP config. Everything below mints that
    // identity directly, bypassing `spawn_agent_ex`/`build_agent_command`
    // entirely (no block, no persona, no kickoff, no guardrail cap): these
    // are human-only Tauri commands (constraint 5), reached from the
    // launcher's pane-spawn path or the pane-menu Connect gesture, never
    // from MCP.

    /// Lazily register the reserved standalone pseudo-group the first time a
    /// solo pane is created. Idempotent. Minimal `GroupInfo` — no workflow,
    /// no merge gate, no per-role roster: solo panes never traverse the
    /// block machinery, so there is nothing else to configure.
    fn ensure_solo_group(&self) {
        if self.groups.lock_safe().contains_key(SOLO_GROUP) {
            return;
        }
        // #904: the reserved constant, validated like any other id rather than
        // exempted for being ours. `None` is unreachable (pinned by the
        // acceptance suite) and simply declines to register the pseudo-group.
        let solo = solo_group_id().clone();
        let _ = fs::create_dir_all(self.group_dir(solo_group_id()).join("configs"));
        let info = GroupInfo {
            id: solo,
            repo: "(standalone)".to_string(),
            guardrails: Guardrails::default().clamped(),
        };
        self.groups.lock_safe().insert(solo_group_id().clone(), info);
    }

    /// Register, lazily and in memory only, the group a standalone pane with
    /// Orrerix tools shares with every other such pane in the same repository
    /// (#3968). Idempotent.
    ///
    /// **Nothing is written to disk but the `configs` directory.** No
    /// `group.json` and no `agents.json`: a directory that carries
    /// `group.json` is listed as a restorable orchestration, and this is not
    /// one. The board, the question file and the needs-you file the group
    /// holds are plain files that appear on first write, and they outlive the
    /// process — which is the point: the board is the repository's, not the
    /// pane's. `repo` is the MAIN repository root, so `todo_workspace` keys
    /// the to-do list from it unchanged.
    fn ensure_solo_repo_group(&self, id: &GroupId, repo: &str) {
        if self.groups.lock_safe().contains_key(id) {
            return;
        }
        let _ = fs::create_dir_all(self.group_dir(id).join("configs"));
        let info = GroupInfo { id: id.clone(), repo: repo.to_string(), guardrails: Guardrails::default().clamped() };
        self.groups.lock_safe().insert(id.clone(), info);
    }

    /// Human-only (the launcher's agent-pane spawn path, constraint 5): mint
    /// a channel-scoped identity for a newly-launching standalone pane
    /// BEFORE it boots, so the MCP flags can be appended to its command line
    /// (you cannot inject an MCP server into an already-running CLI). `cli`
    /// is the CLI the human picked. For a CLI whose [`CliCaps::mcp_argv_seam`]
    /// is true — claude, copilot and pi today — this writes the
    /// same per-agent config `write_mcp_config` gives an orchestration-group
    /// agent and mints a real token: the pane is a FULL member, able to
    /// `channel_send`. For any other CLI (no seam: codex/gemini/opencode/
    /// custom — their own MCP mechanisms are repo/user config files, a
    /// separate per-CLI follow-up, not a spawn-time flag) this mints NO
    /// token — the `AgentEntry` still exists (so the pane CAN be a
    /// `deliver_prompt` target once connected), but it is delivery-only from
    /// birth, exactly like an adopted already-running pane (`solo_adopt`).
    /// Returns `{agent_id, mcp_args, delivery_only, group}` — `mcp_args` is the
    /// exact per-CLI flag string to append to the launched command line
    /// (empty for a delivery-only CLI), and `group` is the pane's group: its
    /// repository's (#3968), or `__solo__` when it has none to share.
    pub fn solo_prepare(&self, cli: &str, cwd: &str, name: &str) -> Result<Value, String> {
        // #3968: every pane minted here was launched with Orrerix tools on, so it
        // joins the group of its repository — one task board, decision inbox and
        // to-do workspace per repo, shared by every such pane in it. A pane with
        // no usable folder, or one on a CLI that cannot carry a token, keeps the
        // shared `__solo__` group, which has no board.
        let has_seam = cli_caps(cli).is_some_and(|c| c.mcp_argv_seam);
        let (group, repo_root) = match solo_group_for_cwd(cwd).filter(|_| has_seam) {
            Some((g, root)) => (g, Some(root)),
            None => (solo_group_id().clone(), None),
        };
        match &repo_root {
            Some(root) => self.ensure_solo_repo_group(&group, root),
            None => self.ensure_solo_group(),
        }
        let seq = self.mint_agent_seq(&group);
        let agent_id = format!("solo-{seq}");
        let display = sanitize_agent_name(name);
        let display = if display.is_empty() { agent_id.clone() } else { display };

        // `has_seam` (above) is #267: derived from the capability table, NOT from
        // `SUPPORTED_CLIS`. The question a solo launch asks is "can this CLI's MCP config be
        // delivered as a flag string appended to a command line the human
        // owns?" — and that stopped being the same question as "is this CLI
        // group-spawnable" the moment gemini arrived, whose config is a file
        // named by an environment variable loomux can only set on a pane it
        // spawns itself. Asking the old question here would have run gemini
        // into the `unreachable!` below. See `CliCaps::mcp_argv_seam`.
        let (token, mcp_args) = if cli == "codex" && has_seam {
            // codex (#2515 C1) is the one seam CLI whose SOLO profile is not
            // the same document as its group profile, so it is written here
            // rather than through `write_mcp_config` below.
            //
            // `&& has_seam` is not belt-and-braces, it is what keeps this arm
            // DATA-driven like the `match` below it. Without it, a `CLI_CAPS`
            // row that set `mcp_argv_seam: false` for codex — the deliberate
            // way to make a CLI delivery-only — would be silently overruled
            // here: the pane would still mint a token and write a profile
            // while the table said it could not. With it, such a row falls to
            // the `else if has_seam` below, misses, and the pane is
            // delivery-only exactly as the table says.
            //
            // The difference is one field and it is forced: a solo launch only
            // ever appends a flag string to a command line the human owns — it
            // sets no pane environment at all (the pi arm below says so) — so
            // a profile naming `env_http_headers` would name a variable
            // nothing sets. The pane would connect with no auth header and
            // still be advertised `delivery_only: false`, which is exactly the
            // disagreement the `other =>` arm below exists to prevent. So a
            // solo profile carries the token itself; see `CodexMcpAuth`.
            //
            // Everything else is a group pane's document with its group-only
            // parts absent: `Role::Solo` is `Containment::None` and has no
            // block, so there is no persona to compile and no effort knob to
            // deliver, and the posture is `attended` because a solo pane HAS a
            // human in it — the same reading `write_mcp_config`'s
            // `unattended: false` gives on every other CLI here.
            let token = new_token();
            let seg = PathSegment::parse(&agent_id)
                .map_err(|e| format!("invalid agent id {agent_id:?}: {e}"))?;
            let (_path, profile) = self.write_codex_profile(
                &group,
                &seg,
                CodexMcpAuth::Literal(&token),
                Path::new(cwd),
                /*unattended*/ false,
                /*effort*/ "",
                /*developer_instructions*/ None,
                // Nothing extra (#3456 is scoped to GROUP panes): a solo pane is
                // the human's own session, `on-request`, with the human in it to
                // approve an escalation — and widening the sandbox of a session
                // loomux does not own is not this line's call.
                /*git*/ &CodexGitAccess::default(),
            )?;
            // The NAME, not the path: `-p` takes a profile name and resolves
            // it against `CODEX_HOME` itself. Unquoted, and safe unquoted,
            // because `codex_profile_name` refuses anything outside codex's
            // own `[A-Za-z0-9_-]` alphabet rather than sanitizing it.
            (token, format!("-p {profile}"))
        } else if has_seam {
            let token = new_token();
            // A solo pane is `Role::Solo` — `Containment::None`, nothing to
            // deny, no block, and therefore no persona to compile. No
            // argv-seam CLI reads `containment` or `persona`; `workdir` IS
            // read on pi, which is why the human's own cwd is passed rather
            // than a placeholder — a solo pi pane is exposed to the repo's own
            // MCP files exactly as a group pane is, and the audit row saying
            // so is worth as much here.
            let cfg = self
                .write_mcp_config(
                    &group,
                    &agent_id,
                    &token,
                    cli,
                    Path::new(cwd),
                    Containment::None,
                    false,
                    // No block, so no knobs — and no argv-seam CLI reached
                    // from here reads them anyway: codex, the one that would,
                    // is handled above.
                    workflow::ModelKnobs::default(),
                    &PersonaInject::default(),
                )?
                .path;
            let args = match cli {
                // Every join site APPENDS this string (`launcher.ts`,
                // `panerestore.ts`, `sessions.rs`), so on an autopilot solo
                // launch the line ends up with TWO `--allowedTools`
                // occurrences: `single_pane_autopilot_flags`' git/gh pair and
                // this one. That is NOT #610's defect — nothing splices into
                // either value list, so each stays contiguous — and it is
                // harmless because such a pane runs `--permission-mode auto`,
                // which approves git/gh without consulting an allow list at
                // all. Whether repeated occurrences accumulate or last-wins is
                // undocumented and deliberately NOT relied on here; if a solo
                // pane ever needs an allow list to be honoured (a read-only
                // solo tier, say), merge the two into one occurrence first.
                // No `--strict-mcp-config` (#3968): it makes claude ignore every
                // MCP server the human set up themselves, and this pane is
                // theirs. The Orrerix server is ADDED to what they have.
                "claude" => format!(
                    "--mcp-config \"{}\" --allowedTools {tools}",
                    cfg.display(), tools = brand::MCP_TOOL_PREFIX
                ),
                "copilot" => format!(
                    "--additional-mcp-config \"@{}\" --allow-tool {server}",
                    cfg.display(), server = MCP_SERVER
                ),
                // pi: the flag alone, and DELIBERATELY without the exclusivity
                // a group pane gets. `PI_MCP_CONFIG_MODE=exclusive` is pane
                // ENVIRONMENT (`cli_extra_env`), and a solo launch only ever
                // appends a flag string to a command line the human owns — it
                // sets no environment at all. So a solo pi pane's adapter
                // merges this config with the human's own MCP sources, which
                // is the right answer for their pane: the loomux server is an
                // ADDITION to what they already had, not a replacement for it.
                // A group pane is the opposite case and gets the env.
                "pi" => format!("--mcp-config \"{}\"", cfg.display()),
                // Not `unreachable!()` any more (constraint 10). `has_seam`
                // comes from `CLI_CAPS`, so this arm is reached by DATA — a
                // row landing with `mcp_argv_seam: true` and no arm here would
                // have aborted the process, and `solo_prepare` is called
                // inline on the webview thread from a synchronous
                // `#[tauri::command]`, where an unwind is an abort rather than
                // a degrade. A row without an arm is a loomux bug, so it is
                // reported as one, at the one cost a solo pane can actually
                // pay: this pane launches delivery-only, exactly as a CLI with
                // no seam does. `every_argv_seam_cli_has_a_solo_mcp_arm` is
                // what keeps the pairing from drifting in the first place.
                other => {
                    self.audit(&group, brand::AUDIT_ACTOR, "error", json!({
                        "what": "solo MCP flag missing for an argv-seam CLI",
                        "cli": other,
                        "detail": "CLI_CAPS says this CLI's MCP config is argv-deliverable, but \
                                   solo_prepare has no flag string for it — the pane launches \
                                   delivery-only. This is a loomux bug: add the arm beside the \
                                   row.",
                    }));
                    String::new()
                }
            };
            // An empty flag string from that arm means the config never
            // reaches the pane, so the token it was minted with can never be
            // presented — and `delivery_only` below is computed from the
            // token. Dropping it here is what keeps the pane's ADVERTISED
            // status ("full member, may channel_send") from disagreeing with
            // what it can actually do; the alternative is a pane the UI
            // offers `channel_send` on that fails at every call.
            if args.is_empty() { (String::new(), args) } else { (token, args) }
        } else {
            (String::new(), String::new())
        };
        let delivery_only = token.is_empty();

        let entry = human_pane_entry(
            &agent_id,
            group.clone(),
            display,
            "solo",
            Role::Solo,
            &token,
            cwd,
            Some(cli.to_string()),
        );
        self.agents.lock_safe().insert(agent_id.clone(), entry);
        if !token.is_empty() {
            self.by_token.lock_safe().insert(token, agent_id.clone());
        }
        self.audit(
            &group,
            "human",
            "solo-prepare",
            json!({ "agent": agent_id, "cli": cli, "delivery_only": delivery_only, "repo": repo_root }),
        );
        Ok(json!({
            "agent_id": agent_id,
            "mcp_args": mcp_args,
            "delivery_only": delivery_only,
            // The group the pane belongs to (#3968): the repository's when it has a
            // board to share, `__solo__` otherwise. The webview opens its Tasks and
            // Decisions views on this id and names it when it joins a channel.
            "group": group.as_str(),
        }))
    }

    /// Human-only: bind the pty a newly-spawned solo pane's launcher just
    /// opened to the `AgentEntry` `solo_prepare` created. Unlike `bind` (the
    /// channel-based rendezvous a `spawn_agent_ex` call blocks on),
    /// `solo_prepare` already returned synchronously with no spawner thread
    /// waiting — this is direct bookkeeping, not a wakeup. Registers
    /// `by_pty[pty_id] = agent_id` so the EXISTING pty-exit path
    /// (`by_pty` → `mark_dead` → `cleanup_agent_channel`) tears the member
    /// down on pane close with no new teardown code.
    pub fn solo_bind(&self, agent_id: &str, pty_id: u32) -> Result<(), String> {
        {
            let mut agents = self.agents.lock_safe();
            let a = agents.get_mut(agent_id).ok_or("unknown agent")?;
            if a.role != Role::Solo {
                return Err("solo_bind is only for standalone panes".into());
            }
            a.pty_id = Some(pty_id);
            a.status = AgentStatus::Running;
        }
        self.by_pty.lock_safe().insert(pty_id, agent_id.to_string());
        Ok(())
    }

    /// Human-only: start a background watch for copilot's "Enable autopilot
    /// mode" consent dialog on a just-spawned SOLO pane (#364). A single-pane
    /// copilot agent now launches with `--autopilot` whenever the launcher's
    /// Autopilot checkbox is on (see `single_pane_autopilot_flags`), so it
    /// WILL show this dialog — but unlike a group agent, a solo pane never
    /// gets a programmatic kickoff to hang the confirm off of (`Role::Solo`
    /// "never receives a kickoff": the human types their own first message,
    /// and THAT submit is what triggers the dialog). This spawns the SAME
    /// fail-soft watcher the group kickoff path uses
    /// ([`confirm_copilot_autopilot_dialog`]), just started at spawn time
    /// instead of after a loomux-sent Enter, and with
    /// [`SOLO_AUTOPILOT_DIALOG_WAIT`]'s much longer, human-paced window.
    ///
    /// `cli` is re-checked here via [`should_confirm_copilot_autopilot`]
    /// (not just trusted from the caller) so a non-copilot pane, or one
    /// launched with the checkbox off, can never start a watcher that writes
    /// unsolicited bytes into a human's terminal. Best-effort: a missing app
    /// handle or an already-gone pane just means nothing watches this pane,
    /// the same failure mode as any other best-effort mint in this file — the
    /// caller (the launcher, right after pty spawn) never blocks on it.
    pub fn confirm_solo_copilot_autopilot(&self, pty_id: u32, cli: &str) -> Result<(), String> {
        if !should_confirm_copilot_autopilot(cli, true, true) {
            return Ok(());
        }
        let app = self.app.lock_safe().clone().ok_or("no app handle")?;
        let root = self.root.clone();
        std::thread::spawn(move || {
            let ptys = app.state::<crate::pty::PtyManager>();
            confirm_copilot_autopilot_dialog(&ptys, pty_id, &root, solo_group_id(), "solo", SOLO_AUTOPILOT_DIALOG_WAIT);
        });
        Ok(())
    }

    /// Human-only, reached from the pane-menu Connect gesture (part A3): on
    /// the first Connect against a pane with no channel identity — launched
    /// before this feature existed, or simply never `solo_prepare`d —
    /// register it as a delivery-only member: an `AgentEntry` with NO token
    /// (it can never `channel_send`), bound to its already-running pty.
    /// loomux already owns the pty, so inbound delivery works today; this
    /// makes that pane a legitimate **receiver** rather than refusing the
    /// connect outright. Idempotent by pty: re-adopting an already-adopted
    /// pty returns its existing agent id instead of minting a second one.
    ///
    /// `cli` and `session_id` are what the launcher already knows about a pane
    /// it spawned (#3831). The cache-age chip reads a pane's usage through its
    /// CLI and its session, and an adopted plain pane has neither unless they
    /// are given here. Both are optional. An unknown CLI, and a session id that
    /// is not one path component (it names a transcript file), are refused
    /// rather than recorded.
    pub fn solo_adopt(
        &self,
        pty_id: u32,
        name: &str,
        cwd: &str,
        cli: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<Value, String> {
        if let Some(existing) = self.by_pty.lock_safe().get(&pty_id).cloned() {
            return Ok(json!({ "agent_id": existing }));
        }
        if let Some(c) = cli {
            if cli_caps(c).is_none() {
                return Err(format!("unknown CLI {c:?}: an adopted pane can only name a CLI loomux knows"));
            }
        }
        if let Some(s) = session_id {
            PathSegment::parse(s).map_err(|e| format!("invalid session id {s:?}: {e}"))?;
            // A PRE-FLIGHT, so the ordinary refusal mints nothing. It is not the
            // decision: this lock is released before the entry below is built,
            // and a second adopt of the same session can pass it in that window.
            // The decision is the same question asked again under the lock the
            // insert happens under — see the critical section below.
            if let Some(holder) = Self::live_session_holder(self.agents.lock_safe().values(), s, None) {
                return Err(Self::session_held_error(s, &holder));
            }
        }
        self.ensure_solo_group();
        let seq = self.mint_agent_seq(solo_group_id());
        let agent_id = format!("solo-{seq}");
        let display = sanitize_agent_name(name);
        let display = if display.is_empty() { agent_id.clone() } else { display };
        let entry = AgentEntry {
            id: agent_id.clone(),
            group: solo_group_id().clone(),
            name: display,
            name_source: NameSource::Default,
            block: "solo".to_string(),
            role: Role::Solo,
            token: String::new(), // delivery-only, by construction: never a channel_send caller
            status: AgentStatus::Running,
            pty_id: Some(pty_id),
            pane_id: None,
            pane_kind: None,
            forked_from: None,
            task: String::new(),
            task_id: None, // a solo pane has no board binding
            session_id: session_id.map(str::to_string),
            cwd: cwd.to_string(),
            branch: None, // solo panes aren't part of the multi-agent worktree/branch model
            idle_since_ms: None,
            started_ms: now_ms(),
            last_progress_ms: now_ms(),
            last_mcp_activity_ms: 0,
            last_output_progress_ms: now_ms(), // solo panes are never idle-ticked (not Role::Orchestrator); inert
            last_output_total: 0,
            watchdog_notified: false,
            watchdog_watch_suppressed: false,
            watchdog_drive_suppressed: false,
            idle_tick_notified: false,
            compact_nudge_notified: false,
            compact_nudge_last_output_total: 0,
            compact_requested: false,
            compact_pending: false,
            compact_seen_busy: false,
            compact_pending_baseline_tokens: None,
            compact_pending_baseline_marker_count: None,
            compact_pending_trusted: false,
            compact_reinject_attempted_ms: None,
            compact_reinject_attempts: 0,
            compact_reinject_busy_deferred: false,
            compact_pending_armed_ms: None,
            compact_last_lost_reason: None,
            compact_last_lost_ms: None,
            compact_last_ack: None,
            compact_last_ack_ms: None,
            last_context_tokens: None,
            last_context_model: None,
            last_context_window: None,
            last_context_window_rounded: false,
            last_context_effort: None,
            last_context_source: None,
            compact_inference_guard_until_ms: 0,
            compact_hook_precompact_seen_ms: None,
            compact_hook_sessionstart_seen_ms: None,
            compact_hook_postcompact_seen_ms: None,
            compact_hook_postcompact_first_seen_ms: None,
            compact_pending_evidence: None,
            compact_hook_native_notice_delivered: false,
            contract_carrier: ContractCarrier::default(), // unused — see solo_prepare's identical field
            last_state_write_ms: 0,
            compact_escalation_notified: false,
            cache_idle_nudge_latched: false,
            idle_tick_skip_rearm_ms: 0,
            solo_cli: cli.map(str::to_string), // as the launcher knows it; `cli_for_agent` reads it first
            last_exit_tail: None,
            killed_by: None,
        };
        // ONE critical section for "does a live pane hold this session?" and the
        // insert that makes this pane its holder (#3831, deferred from #3837's
        // review). `human_pane_session` asks and writes under one guard for the
        // same reason: with the check under one acquisition and the insert under
        // another, two panes adopted on one session at once both pass the check,
        // and two live entries then read one transcript into one usage row. The
        // mint above stays outside the guard because `mint_agent_seq` holds
        // `agent_seq_persist` across a file write. That lock's rule is that no
        // caller holds another registry lock when it calls in
        // (docs/design/lock-order.md), and with the agents lock held around it
        // every reader of the roster would wait on that write. So a refused
        // racer has spent an agent sequence number and nothing else: no entry,
        // no pty claim, no audit line.
        {
            let mut agents = self.agents.lock_safe();
            if let Some(s) = session_id {
                if let Some(holder) = Self::live_session_holder(agents.values(), s, None) {
                    return Err(Self::session_held_error(s, &holder));
                }
            }
            agents.insert(agent_id.clone(), entry);
        }
        // Claim the pty as ONE decision, and let the loser of a race roll its
        // own entry back. The `by_pty` read at the top of this function makes
        // the ordinary re-adopt cheap; it does not make the mint idempotent,
        // because check-then-insert is two lock acquisitions with a mint
        // between them. What used to close that window was the webview thread
        // — a second Connect gesture could not be *inside* the first call —
        // and #762 takes that away, so the vacant-entry insert becomes the
        // whole decision: exactly one adopt of a pty wins, and the loser
        // returns the winner's id instead of leaving a second delivery-only
        // identity for one pane in the roster.
        let winner = match self.by_pty.lock_safe().entry(pty_id) {
            std::collections::hash_map::Entry::Occupied(e) => e.get().clone(),
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(agent_id.clone());
                agent_id.clone()
            }
        };
        if winner != agent_id {
            self.agents.lock_safe().remove(&agent_id);
            return Ok(json!({ "agent_id": winner }));
        }
        self.audit(solo_group_id(), "human", "solo-adopt", json!({ "agent": agent_id, "pty_id": pty_id }));
        Ok(json!({ "agent_id": agent_id }))
    }

    /// The live pane, other than `except`, that holds `session` — the one
    /// question both doors that give a pane a session ask (`solo_adopt` and
    /// `human_pane_session`), spelled once so they cannot come to ask it
    /// differently. A dead entry has given its session up with its pty.
    ///
    /// It takes the entries rather than the registry so that a caller can ask
    /// it INSIDE the guard it then writes under; asked under a guard of its
    /// own it would be a check, not a decision.
    fn live_session_holder<'a>(
        agents: impl Iterator<Item = &'a AgentEntry>,
        session: &str,
        except: Option<&str>,
    ) -> Option<String> {
        agents
            .filter(|o| except != Some(o.id.as_str()))
            .find(|o| o.status != AgentStatus::Dead && o.session_id.as_deref() == Some(session))
            .map(|o| o.id.clone())
    }

    /// The refusal both doors give for a held session.
    fn session_held_error(session: &str, holder: &str) -> String {
        format!("session {session:?} is already held by live pane {holder}; one transcript belongs to one pane")
    }

    /// Human-only (#3831): record the session id of a solo or lead pane whose
    /// CLI named it after the pane was registered — claude and pi name theirs
    /// at launch, so a pane bound after its spawn already has one, and codex,
    /// opencode and copilot learn theirs later.
    ///
    /// Only a `Role::Solo` or `Role::Lead` entry takes one: a delegate learns
    /// its session from its own CLI through the watcher, and this door must not
    /// give it a second source. The same id again is a success that changes
    /// nothing: a restored pane re-reports the session its entry already holds. A
    /// different id on record is refused and never overwritten. An id that is not
    /// one path component is refused, because the usage reader builds a transcript
    /// path from it.
    ///
    /// A solo pane is NOT persisted. `__solo__` has no roster: `agents.json` in
    /// a group directory is read as that group's roster, and a solo pane is the
    /// human's own pane, not a member of anything. A lead's row is already
    /// persisted by `lead_prepare`, so its session is written back to that row.
    pub fn human_pane_session(&self, agent_id: &str, session_id: &str) -> Result<(), String> {
        PathSegment::parse(session_id).map_err(|e| format!("invalid session id {session_id:?}: {e}"))?;
        let entry = {
            let mut agents = self.agents.lock_safe();
            // One transcript belongs to one pane. A second LIVE entry on the same
            // session would merge two panes into one usage row, so the claim is
            // refused. A dead entry has given its session up with its pty.
            if let Some(holder) = Self::live_session_holder(agents.values(), session_id, Some(agent_id)) {
                return Err(Self::session_held_error(session_id, &holder));
            }
            let a = agents.get_mut(agent_id).ok_or("unknown agent")?;
            if !matches!(a.role, Role::Solo | Role::Lead) {
                return Err("human_pane_session is only for solo and lead panes".into());
            }
            if let Some(existing) = a.session_id.as_deref() {
                // The same id again is the session the entry already holds — a restored
                // pane re-reporting it. Nothing changes, so nothing is audited or written.
                if existing == session_id {
                    return Ok(());
                }
                return Err(format!("{agent_id} already has session {existing:?}; a different id is never written over it"));
            }
            a.session_id = Some(session_id.to_string());
            a.clone()
        };
        self.audit(&entry.group, "human", "session-learned", json!({ "agent": agent_id, "session": session_id }));
        if entry.role == Role::Lead {
            self.persist_agent_record(&entry, "running");
        }
        Ok(())
    }

    // ---------- lead panes (#2519) ----------
    //
    // A lead is a human-launched pane like a solo one — orrerix never builds
    // its command line, the launcher does, and `lead_prepare` runs BEFORE the
    // CLI boots so its MCP flags can be appended to that line. What it is not
    // is a solo pane: it is the ROOT of a real, freshly-minted orchestration
    // group whose delegates report into it. So the two halves below are
    // deliberately borrowed from different places — the group mint from
    // `create_orchestration_group`, the identity/flag half from
    // `solo_prepare` — rather than either being copied.
    //
    // See `docs/design/lead-pane.md` for the class, the surface and the
    // consent argument.

    /// **Type a [`ForkSeam::Slash`] fork into a just-opened Solo fork pane**
    /// (#3898) — copilot's `/fork <marker>`, delivered into the NEW pane the
    /// frontend opened on copilot's plain resume of `parent_session`.
    ///
    /// That route is why copilot can fork at all: its `/fork` moves the pane
    /// that types it into the new session while "the source session keeps
    /// working in the background", so typed into the SOURCE it would invert
    /// the roster. Typed here, the source pane is never written to, and this
    /// pane becomes the child.
    ///
    /// Through `deliver_prompt`, never a raw pty write: the delivery pipeline is
    /// what waits for the resumed CLI to paint and go quiet, prefixes copilot's
    /// focus-in (#98), checks the echo and confirms the submit — the same path
    /// copilot's `/compact` already takes. `ResumeKickoff` buys the readiness
    /// wait, and it is NOT re-delivered by the lost-kickoff monitor
    /// (`recovers_lost_kickoff` is `FreshKickoff`-only), so one gesture can
    /// type at most one fork: a second would mint a second child nobody asked
    /// for.
    ///
    /// Refused unless the agent is a bound Solo pane whose CLI's seam is
    /// `Slash`, and unless the marker passes [`slash_fork_text`]'s grammar —
    /// this is a door for exactly one command, never a way to type arbitrary
    /// text into a pane. Audited as `solo-fork-typed` beside the delivery's own
    /// rows, naming the parent and the marker, so the log says which session
    /// this pane was asked to branch off.
    pub fn deliver_solo_fork(&self, agent_id: &str, parent_session: &str, marker: &str) -> Result<TypedForkState, String> {
        let (cli, pty, group) = {
            let agents = self.agents.lock_safe();
            let a = agents.get(agent_id).ok_or("unknown agent")?;
            if a.role != Role::Solo {
                return Err("a typed fork is only for a standalone pane".into());
            }
            (a.solo_cli.clone().unwrap_or_default(), a.pty_id, a.group.clone())
        };
        let Some(pty) = pty else {
            return Err(format!("{agent_id} is not bound to a pane yet, so there is nowhere to type the fork"));
        };
        let parent = sanitize_session(parent_session)
            .ok_or_else(|| format!("{parent_session:?} is not a session id"))?;
        let text = slash_fork_text(&cli, marker)?;
        self.audit(&group, "human", "solo-fork-typed", json!({
            "agent": agent_id,
            "cli": cli,
            "parent_session": parent,
            "marker": marker,
        }));
        let footer = loomux_engine::model::cli_caps(&cli).and_then(|c| c.command_palette_footer);
        let queued_ms = now_ms();
        {
            let mut forks = self.typed_forks.lock_safe();
            forks.begin(pty, &text, footer);
            forks.stamp_queued(pty, queued_ms);
        }
        let result = self
            .deliver_prompt(agent_id, &text, "human", Delivery::ResumeKickoff)
            .map(|()| {
                let state = self.await_typed_fork(agent_id, pty, queued_ms);
                // #3930: a verdict that is not confirmed withdraws the fork before its first
                // Enter, so the text is never sent after the report says it was not forked.
                if state != TypedForkState::Confirmed {
                    self.typed_forks.lock_safe().withdraw(pty);
                }
                state
            });
        self.typed_forks.lock_safe().end(pty);
        result
    }

    /// The command-menu release for this pane's in-flight typed fork, when `pasted` is
    /// that fork's own text (#3930).
    pub(in crate::orchestration) fn typed_fork_release(&self, pty_id: u32, pasted: &str) -> Option<PaletteRelease> {
        let footer = self.typed_forks.lock_safe().release(pty_id, pasted)?;
        Some(PaletteRelease { footer, command: pasted.trim().to_string() })
    }

    /// Whether `text` is this pane's in-flight typed fork's text (#3930).
    pub(in crate::orchestration) fn typed_fork_is_text(&self, pty_id: u32, text: &str) -> bool {
        self.typed_forks.lock_safe().is_text(pty_id, text)
    }

    /// Whether the first Enter of `pasted` may go out, recording it when it may (#3930).
    pub(in crate::orchestration) fn typed_fork_enter(&self, pty_id: u32, pasted: &str) -> bool {
        self.typed_forks.lock_safe().enter_typed(pty_id, pasted)
    }

    /// Whether `text` is this pane's withdrawn typed fork's queued text (#3930).
    pub(in crate::orchestration) fn typed_fork_withdrawn_text(&self, pty_id: u32, text: &str) -> bool {
        self.typed_forks.lock_safe().withdrawn_text(pty_id, text)
    }

    /// Whether a stranded marker queued at `marker_ms` is this pane's withdrawn fork's (#3930).
    pub(in crate::orchestration) fn typed_fork_withdrawn_marker(&self, pty_id: u32, marker_ms: u64) -> bool {
        self.typed_forks.lock_safe().withdrawn_marker(pty_id, marker_ms)
    }

    /// Forget this pane's withdrawn typed fork once it is retired (#3930).
    pub(in crate::orchestration) fn typed_fork_retire_withdrawn(&self, pty_id: u32) {
        self.typed_forks.lock_safe().retire_withdrawn(pty_id);
    }

    /// The pane's facts for the typed fork's decision (#3930).
    fn typed_fork_snapshot(&self, agent_id: &str, pty: u32, queued_ms: u64) -> TypedForkSnapshot {
        let entered = self.typed_forks.lock_safe().entered(pty);
        let last = self
            .last_delivery
            .lock_safe()
            .get(&pty)
            .map(|o| (o.from.clone(), o.confirmed, o.submit_sent_ms));
        let app = self.app.lock_safe().clone();
        let human_typed_since_queue = app.as_ref().is_some_and(|app| {
            use tauri::Manager;
            app.state::<crate::pty::PtyManager>()
                .last_user_input_ms(pty)
                .is_some_and(|ms| ms >= queued_ms)
        });
        let pane_alive = self.agent(agent_id).is_some_and(|a| a.status != AgentStatus::Dead);
        TypedForkSnapshot { entered, last, human_typed_since_queue, pane_alive, queued_ms }
    }

    /// Wait for the typed fork's state, or read the state at the bound (#3930).
    fn await_typed_fork(&self, agent_id: &str, pty: u32, queued_ms: u64) -> TypedForkState {
        let deadline = std::time::Instant::now() + SOLO_FORK_CONFIRM_BOUND;
        loop {
            let past_deadline = std::time::Instant::now() >= deadline;
            let snapshot = self.typed_fork_snapshot(agent_id, pty, queued_ms);
            if let Some(state) = typed_fork_state(&snapshot, past_deadline) {
                return state;
            }
            if past_deadline {
                return TypedForkState::Unconfirmed;
            }
            std::thread::sleep(SOLO_FORK_CONFIRM_POLL);
        }
    }
}
