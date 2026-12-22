//! The per-CLI agent files on disk: the CLI home and agent-directory
//! overrides, the Codex profile and the Copilot folder trust, the generated
//! custom-agent files and their orphan sweep and per-group reclaim, and the
//! persona a block resolves to and the launch flags it compiles into
//! (`resolve_persona`, `persona_inject`), as an `impl OrchRegistry` block
//! (#3498). The designs are `docs/design/orchestration.md` and
//! `docs/design/harness-adapters.md`; personas are `docs/design/workflows.md`.

use super::*;

impl OrchRegistry {
    /// #502 (rev-38 review, B1): the containment PREDICATE, in one place —
    /// is this the registry that owns the user's live orchestration state?
    ///
    /// Every path that would otherwise reach into the user's home asks this
    /// one question: [`user_cli_dir`](Self::user_cli_dir) for the generated
    /// agent dirs, and [`copilot_home_dir`](Self::copilot_home_dir) for
    /// Copilot's hook config and its `trustedFolders` config. Factored out
    /// because rev-38 found a third home-writing path that the first two had
    /// each open-coded the rule for and this one had simply never been given
    /// it — a rule copied per site is a rule the next site forgets.
    fn is_live_registry(&self) -> bool {
        self.root == Self::default_root()
    }

    /// codex's user-level home (`$CODEX_HOME`, else `~/.codex`) — or, for a
    /// registry that is not the user's live one, a contained stand-in inside
    /// its own root (#2515 C1).
    ///
    /// Same three rules as [`Self::copilot_home_dir`], and here for the same
    /// #502 reason: this is the third directory in the user's home loomux
    /// WRITES into, and a throwaway registry that reached the real one would
    /// leave profile files in a human's `~/.codex` that nothing ever sweeps.
    /// The test override is checked first so a test never depends on the
    /// developer's own environment; `CODEX_HOME` is checked only for the live
    /// registry, because that variable names the user's REAL codex home, which
    /// is precisely what a throwaway registry must not touch.
    ///
    /// **`is_empty()`, not `trim()`, and that is a deliberate disagreement with
    /// the neighbour above.** codex's own `find_codex_home` filters on
    /// `!val.is_empty()`, so a `CODEX_HOME` of one space is a real (and
    /// hopeless) path to codex itself. Reading it as unset here would put the
    /// profile in `~/.codex` while the pane's codex looked in `" "` — the two
    /// would disagree about which store this pane is configured from, which is
    /// worse than agreeing on a path that does not exist. `sessions.rs`'s
    /// `codex_sessions_root_from` mirrors the vendor for the same reason.
    fn codex_home_dir(&self) -> Option<PathBuf> {
        if let Some(dir) = self.codex_home_override.lock_safe().clone() {
            return Some(dir);
        }
        if !self.is_live_registry() {
            return Some(self.root.join("codex-home"));
        }
        if let Ok(home) = std::env::var("CODEX_HOME") {
            if !home.is_empty() {
                return Some(PathBuf::from(home));
            }
        }
        dirs::home_dir().map(|h| h.join(".codex"))
    }

    /// Write one codex pane's profile file and return its path plus the pane
    /// environment that pane needs — `write_mcp_config`'s codex branch, split
    /// out because it is the only branch whose file lands OUTSIDE loomux's own
    /// state root.
    ///
    /// That is the one genuinely new cross-layer fact in #2515 and it is why
    /// three things travel with it: the name is loomux-branded so a sweep can
    /// recognise it, the file is removed with the agent that owns it
    /// ([`Self::remove_codex_profile`]), and anything the removal misses is
    /// reclaimed at startup ([`Self::sweep_orphaned_agent_files`], which keys on
    /// the LIVE AGENT MAP — see the comment in its codex arm for why the durable
    /// roster is the wrong oracle and made that claim false once already). A file
    /// in a vendor's user directory that nothing cleans up is #502 by another
    /// route.
    ///
    /// `Err` rather than best-effort, and for the same reason
    /// `write_gemini_policy` is: this file is not a convenience the pane can do
    /// without. Without it the pane has no MCP server (no report channel), no
    /// recorded trust (it boots into the trust dialog and eats its kickoff),
    /// and no contract. A codex pane that cannot have its profile is not a
    /// degraded agent, it is a pane sitting on a dialog.
    pub(in crate::orchestration) fn write_codex_profile(
        &self,
        group: &GroupId,
        agent: &PathSegment,
        auth: CodexMcpAuth<'_>,
        workdir: &Path,
        unattended: bool,
        effort: &str,
        developer_instructions: Option<&str>,
        // #3456: `codex_worktree_git_access`'s answer for a group pane, empty
        // for a solo one — see the solo caller for why.
        git: &CodexGitAccess,
    ) -> Result<(PathBuf, String), String> {
        let home = self
            .codex_home_dir()
            .ok_or_else(|| "cannot resolve codex's home directory (no CODEX_HOME and no user home)".to_string())?;
        let file = codex_profile_file_name(agent)?;
        // codex itself requires `CODEX_HOME` to EXIST — it errors out with
        // "CODEX_HOME points to {val:?}, but that path is not a directory" —
        // so creating it is not loomux overstepping: a pane whose home is
        // missing does not boot at all.
        fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
        let path = home.join(&file);
        let port = self.port();
        let body = codex_profile_toml(
            port,
            auth,
            workdir,
            unattended,
            effort,
            developer_instructions,
            git,
        );
        fs::write(&path, body).map_err(|e| format!("{}: {e}", path.display()))?;
        // Measure-and-warn, once per spawn, and NEVER a refusal — see
        // `codex_user_mcp_exposure`. `None` for the human who declares no MCP
        // servers of their own, which is the ordinary case and writes no row.
        if let Some(exposure) = codex_user_mcp_exposure(&home, MCP_SERVER) {
            let mut row = exposure;
            row["agent"] = json!(agent.as_str());
            self.audit(group, brand::AUDIT_ACTOR, "codex-user-mcp-merged", row);
        }
        Ok((path, codex_profile_name(agent)?))
    }

    /// `GH_TOKEN` for a codex GROUP pane, read from the human's own `gh`
    /// (`gh auth token`) — or nothing, with an audit row saying why (#3405).
    ///
    /// **Why codex needs this and claude/copilot/pi do not.** Those CLIs run
    /// `gh` as the human, so `gh` finds its token wherever `gh auth login` put
    /// it. codex runs shell commands inside its own sandbox, and on Windows the
    /// `elevated` sandbox runs them as a DIFFERENT local account
    /// (`CodexSandboxOnline`, logged on with `LogonUserW` —
    /// windows-sandbox-rs/src/identity.rs at rust-v0.156.1). `gh`'s default
    /// token store is the per-account system keyring (Windows Credential
    /// Manager), which that account cannot see; `hosts.yml` still names the
    /// login, so `gh` sends its request with no token and GitHub answers
    /// `HTTP 401: Requires authentication`. What DOES cross the sandbox is the
    /// environment: codex's `shell_environment_policy` defaults to
    /// `inherit = all` with `ignore_default_excludes = true`
    /// (config/src/shell_environment_policy.rs at the same tag), and `gh`
    /// prefers `GH_TOKEN` over any stored credential.
    ///
    /// **The pane env, never the profile**, per the design note's rule for a
    /// group pane's secrets: the profile lives in the human's `CODEX_HOME` and
    /// outlives a crash until the sweep; the env dies with the pane. And codex
    /// GROUP panes only: a solo pane has no environment loomux sets
    /// (`solo_prepare` only appends flags to the human's own line), and a
    /// non-codex pane already reaches the keyring as the human.
    ///
    /// **Accepted residual: the credential now crosses codex's sandbox
    /// boundary.** Under `sandbox = "elevated"` a codex pane could NOT run
    /// `gh auth token` — that is the bug — so this is a real widening for that
    /// pane, not a no-op: the token is handed across the account boundary codex
    /// drew, and every process the pane runs (a dependency's install script, a
    /// test binary) can read it from its environment. Accepted because it is
    /// the credential a claude/copilot/pi peer in the same group already holds
    /// as the human, and it is the remedy #3405 asked for. It is also read ONCE,
    /// at spawn: a later `gh auth refresh`, logout or revocation is not seen by
    /// a pane already running — it goes back to `401` with no audit row (the
    /// read itself succeeded), and only a respawn picks up the new token.
    ///
    /// **Degrades, never refuses.** A pane without `gh` access is still a pane
    /// that can `report` — failing its spawn would turn one broken tool into
    /// zero working ones. So a failed or empty read writes a
    /// `codex-gh-token-unavailable` audit row (the reason, never a token) and
    /// the pane starts without the variable. Runs through [`Self::gh_capture`],
    /// the one bounded place the backend spawns `gh`; on the orchestrator and
    /// lead paths that is inside the `creation` mutex, which fires once per
    /// group launch (`performance.md` X6), for one local keyring read.
    pub(in crate::orchestration) fn codex_gh_token_env(
        &self,
        group: &GroupId,
        agent_id: &str,
        workdir: &Path,
    ) -> Option<(String, String)> {
        // #502's containment rule, asked through its one predicate: a registry
        // that is not the user's live one never reads the human's credential.
        // Without this every codex spawn in the test suite would run the REAL
        // `gh auth token` on the developer's machine and carry their token in
        // a test `SpawnRequest`. A test that means to exercise this path says
        // so explicitly by installing the `gh_exec_override` fake.
        if !self.is_live_registry() && self.gh_exec_override.lock_safe().is_none() {
            return None;
        }
        let why = match self.gh_capture(&workdir.display().to_string(), &["auth", "token"]) {
            // One token, one line. Anything with interior whitespace is not a
            // token `gh` printed, and exporting it would present garbage as a
            // credential rather than presenting none.
            Ok(out) => {
                let tok = out.trim();
                if !tok.is_empty() && !tok.contains(char::is_whitespace) {
                    return Some(("GH_TOKEN".to_string(), tok.to_string()));
                }
                "gh auth token printed no token".to_string()
            }
            Err(e) => e,
        };
        self.audit(
            group,
            brand::AUDIT_ACTOR,
            "codex-gh-token-unavailable",
            json!({
                "agent": agent_id,
                "why": notify::sanitize_gh_text(&why, notify::NOTICE_FIELD_CAP),
                "effect": "gh inside this codex pane's sandbox will be unauthenticated",
            }),
        );
        None
    }

    /// Remove one agent's codex profile file. Best-effort and idempotent: the
    /// agent may have been on another CLI, the file may already be gone, or
    /// `CODEX_HOME` may have moved since it was written — none of which is
    /// worth failing a kill or a group teardown over, and all of which the
    /// startup sweep catches later.
    #[doc(hidden)] // pub for integration tests
    pub fn remove_codex_profile(&self, agent_id: &str) {
        let Ok(seg) = PathSegment::parse(agent_id) else { return };
        let Ok(file) = codex_profile_file_name(&seg) else { return };
        let Some(home) = self.codex_home_dir() else { return };
        let path = home.join(file);
        if fs::remove_file(&path).is_ok() {
            crate::obs::breadcrumb(
                "codex-profile",
                &format!("removed {} with its agent", path.display()),
            );
        }
    }

}
