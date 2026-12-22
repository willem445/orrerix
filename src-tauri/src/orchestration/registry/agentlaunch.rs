//! Launching an agent pane: the `gh` shims and the per-pane environment
//! (#83), the MCP config, the Gemini policy and the Claude `--settings` file
//! with its compaction and statusline hooks, and the agent's command line and
//! argv (`build_agent_command`, `build_agent_argv`), as an `impl OrchRegistry`
//! block (#3498). The designs are `docs/design/orchestration.md` and
//! `docs/design/shim-path-integrity.md`.

use super::*;

impl OrchRegistry {
    // ---------- enforced merge gate (#83): gh shim + per-pane env ----------

    /// Write the per-agent MCP config the agent CLI connects with, and return
    /// it together with the pane environment that CLI needs to read it (see
    /// [`AgentCliConfig`]). Claude and Copilot share the same core schema;
    /// Copilot additionally expects a `tools` allowlist inside the server entry.
    ///
    /// `unattended` and `persona` are opencode's (#722): its single document
    /// carries the permission posture (which differs for an attended pane) and
    /// the block's agent entry (which `persona_inject` must have produced
    /// first — hence the call order at both spawn sites). Both are ignored by
    /// every other adapter.
    ///
    /// rev-4 review (N2): this file used to ALSO carry the #417 hook config
    /// (folded into a top-level `hooks` key, passed a second time via
    /// `--settings`) — one generated file, two flags. That only stays safe
    /// while `--mcp-config`'s reader and `--settings`'s reader each happen to
    /// ignore the other's top-level keys, which is a schema assumption
    /// neither this file nor Claude Code's own docs pin down; a future
    /// Claude Code release tightening either reader's validation would be a
    /// silent breakage with no test able to catch it locally. Split instead
    /// (see `write_hook_settings_file`): two small generated files, one per
    /// flag, at the cost of one extra `fs::write` per Claude spawn.
    pub(in crate::orchestration) fn write_mcp_config(
        &self,
        group: &GroupId,
        agent_id: &str,
        token: &str,
        cli: &str,
        // The directory this pane will be launched in — read by the pi branch
        // alone, to MEASURE what the repo declares that pi's MCP adapter will
        // merge into the pane's tool surface (`pi_repo_mcp_exposure`). Passed
        // rather than re-derived so the file that is written and the tree that
        // is scanned are the same spawn's, and so the check cannot drift to a
        // different directory than the one the pane gets.
        workdir: &Path,
        containment: Containment,
        unattended: bool,
        // #2515 C1: read by the codex branch alone. codex has no effort FLAG —
        // `model_reasoning_effort` is a key in the profile file this function
        // writes — so a knob that is argv-borne on claude and pi is
        // config-borne here, and the two builders emit nothing for it. Passed
        // as the whole `ModelKnobs` rather than a bare `&str` so this parameter
        // means the same thing as the builders' does; `context` is unread,
        // because codex has no context-variant key (`CliCaps` says so).
        knobs: workflow::ModelKnobs<'_>,
        persona: &PersonaInject,
    ) -> Result<AgentCliConfig, String> {
        let port = self.port();
        if port == 0 {
            return Err("loomux MCP server is not running".into());
        }
        // #925: the agent id becomes three file names below this point
        // (`{id}.json`, `{id}-gemini-policy.toml`, `{id}-hooks.json`). Parse
        // once, here, and thread the proof — the same parse-at-the-boundary
        // shape `command_group` gives a group id.
        let agent_seg = PathSegment::parse(agent_id)
            .map_err(|e| format!("invalid agent id {agent_id:?}: {e}"))?;
        let dir = self.group_dir(group).join("configs");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(format!("{agent_seg}.json"));
        // Gemini's file is a different schema entirely (its own settings.json,
        // not the claude/copilot MCP-config shape) and carries this agent's
        // containment as well as its MCP server — see `gemini_settings_json`.
        if cli == "gemini" {
            let policy = self.write_gemini_policy(&dir, &agent_seg, containment)?;
            let cfg = gemini_settings_json(port, token, containment, policy.as_deref());
            fs::write(&path, cfg).map_err(|e| e.to_string())?;
            let env = cli_extra_env(cli, &path, token);
            return Ok(AgentCliConfig { path, env });
        }
        // OpenCode (#722): the config document is delivered by environment
        // variable, so the file written here is the AUDIT copy — what the pane
        // was handed, readable after the fact — while the env carries the
        // authoritative bytes. Both come from one call to one generator, so
        // they cannot disagree.
        if cli == "opencode" {
            let agent = persona
                .opencode_agent
                .as_deref()
                .zip(persona.opencode_prompt_file.as_deref());
            let cfg = opencode_config_json(port, token, containment, unattended, agent);
            fs::write(&path, &cfg).map_err(|e| e.to_string())?;
            // SQLite creates the database file but not its parent directory,
            // and a pane whose store cannot be opened does not boot — so this
            // is an error, not a best-effort mkdir.
            let db = self.opencode_db_path(group);
            let db_dir = db.parent().expect("opencode_db_path always has a parent").to_path_buf();
            fs::create_dir_all(&db_dir).map_err(|e| e.to_string())?;
            let env = opencode_pane_env(&cfg, containment, unattended, &db);
            return Ok(AgentCliConfig { path, env });
        }
        // codex (#2515 C1): the only branch whose file lands OUTSIDE loomux's
        // own state root, because codex's `-p` names a profile in `CODEX_HOME`
        // rather than a path anywhere. `path` below is therefore that file, not
        // one under `configs/` — the `path` computed above is unused on this
        // branch, and `AgentCliConfig.path` documents itself as "the generated
        // file", which this is.
        //
        // It carries far more than MCP: trust, approval posture, sandbox mode,
        // network access, the effort knob and the role contract all ride it.
        // That is why the function's name undersells this branch, and why
        // `write_codex_profile` is where the argument for each key lives.
        if cli == "codex" {
            // #3456: the git metadata a commit writes, which a linked worktree
            // keeps OUTSIDE the pane's directory. A layout this does not
            // recognise grants nothing and says why in the audit log — the
            // pane still spawns (it can still edit and `report`), but its first
            // `git commit` would otherwise fail with no visible cause.
            let git_access = match codex_worktree_git_access(workdir) {
                Ok(access) => access,
                Err(why) => {
                    self.audit(
                        group,
                        brand::AUDIT_ACTOR,
                        "codex-worktree-gitdir-unrecognised",
                        // Capped like `codex_gh_token_env`'s reason: the
                        // text can quote `commondir`, which the pane can
                        // write (#3456 review N1).
                        json!({
                            "agent": agent_id,
                            "why": notify::sanitize_gh_text(&why, notify::NOTICE_FIELD_CAP),
                        }),
                    );
                    CodexGitAccess::default()
                }
            };
            let (path, _name) = self.write_codex_profile(
                group,
                &agent_seg,
                // A GROUP pane, so the token rides the pane environment and
                // the file names the variable — plan D2. `solo_prepare` is the
                // caller that cannot do this, and it passes `Literal`; see
                // `CodexMcpAuth`.
                CodexMcpAuth::EnvVar(CODEX_TOKEN_ENV),
                workdir,
                unattended,
                knobs.effort,
                persona.codex_developer_instructions.as_deref(),
                &git_access,
            )?;
            let mut env = cli_extra_env(cli, &path, token);
            // #3405: the human's `gh` credential, which codex's sandbox cannot
            // reach on its own — see `codex_gh_token_env`. Pane environment
            // only, never the profile: the file above names no GitHub token.
            env.extend(self.codex_gh_token_env(group, agent_id, workdir));
            return Ok(AgentCliConfig { path, env });
        }
        // pi (#2126): the file written here IS the file named on
        // `--mcp-config` — audit copy and authoritative bytes are one
        // artifact, as claude's are — and the pane environment carries no part
        // of this agent's identity (see `cli_extra_env`'s pi arm).
        if cli == "pi" {
            let cfg = pi_mcp_config_json(port, token, &pi_server_name(&agent_seg));
            fs::write(&path, cfg).map_err(|e| e.to_string())?;
            // pi WOULD create this directory itself — `SessionManager`'s
            // constructor `mkdirSync`s it when persisting — so this is not
            // load-bearing for the pane's boot, and claiming otherwise would
            // be a claim the vendor's source contradicts.
            //
            // It is an error rather than a best-effort mkdir for a different
            // and smaller reason: an unwritable group dir is a real fault, and
            // finding it HERE fails the spawn visibly, next to the config
            // write that would fail for the same cause, instead of surfacing
            // several turns later as a session pi could not persist. The
            // resume lookup is separately tolerant of the directory being
            // absent (`pi_session_cwd_in_dir` answers "not found"), so nothing
            // downstream depends on this having run.
            fs::create_dir_all(self.pi_sessions_dir(group)).map_err(|e| e.to_string())?;
            // Measure-and-warn, once per spawn, and NEVER a refusal — see
            // `pi_repo_mcp_exposure`. Best-effort by construction: it returns
            // `None` for the repo that declares nothing, which is nearly every
            // repo, so the ordinary spawn writes no row at all.
            if let Some(exposure) = pi_repo_mcp_exposure(
                workdir,
                &pi_server_name(&agent_seg),
                &crate::orchestration::mcp::every_tool_name(),
            ) {
                let mut row = exposure;
                row["agent"] = json!(agent_id);
                self.audit(group, brand::AUDIT_ACTOR, "pi-repo-mcp-merged", row);
            }
            let env = cli_extra_env(cli, &path, token);
            return Ok(AgentCliConfig { path, env });
        }
        let mut server = json!({
            "type": "http",
            "url": format!("http://127.0.0.1:{port}/mcp"),
            "headers": agent_token_headers(token),
        });
        if cli == "copilot" {
            server["tools"] = json!(["*"]);
        }
        let cfg = json!({ "mcpServers": one_server_map(server) });
        fs::write(&path, serde_json::to_string_pretty(&cfg).unwrap()).map_err(|e| e.to_string())?;
        let env = cli_extra_env(cli, &path, token);
        Ok(AgentCliConfig { path, env })
    }

    /// Write this agent's gemini policy-engine file — the admin-tier half of a
    /// contained gemini agent's deny rules (#267) — returning its path, or
    /// `None` for an uncontained class (there is nothing to deny).
    ///
    /// Admin tier is the point: gemini's policy tiers are Default(1) <
    /// Extension(2) < Workspace(3) < User(4) < Admin(5), and a supplemental
    /// admin policy — one named by `adminPolicyPaths` in the settings file this
    /// sits beside — gets the same Admin base as a system-installed one. So the
    /// user's own `~/.gemini/policies/*.toml` cannot re-allow what loomux
    /// denies, and neither can `--approval-mode yolo` (whose allow-all rule is
    /// Default-tier). Same property Claude's `--disallowedTools` has by
    /// documented precedence, reached a different way.
    ///
    /// Failing to write this is an ERROR, not a fail-open: every other
    /// generated-file failure in this module is best-effort because the cost is
    /// a missed hook or a stale breadcrumb, and the cost here is an
    /// uncontained reviewer. `write_mcp_config`'s `?` sends it to the spawn's
    /// own error path.
    fn write_gemini_policy(
        &self,
        dir: &Path,
        agent_id: &PathSegment,
        containment: Containment,
    ) -> Result<Option<PathBuf>, String> {
        if !containment.denies_edits() {
            return Ok(None);
        }
        let path = dir.join(format!("{agent_id}-gemini-policy.toml"));
        fs::write(&path, gemini_policy_toml(containment)).map_err(|e| e.to_string())?;
        Ok(Some(path))
    }

}
