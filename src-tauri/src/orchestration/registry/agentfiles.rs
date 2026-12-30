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


    /// The directories the removed group launcher wrote generated custom-agent
    /// files into: the user's `~/.claude/agents` and `~/.copilot/agents`. A
    /// registry that is not the app's live one keeps them under its own root, so
    /// a test never touches the real home directory.
    fn generated_agent_dirs(&self) -> Vec<PathBuf> {
        if !self.is_live_registry() {
            return vec![self.root.join("claude-agents"), self.root.join("copilot-agents")];
        }
        match dirs::home_dir() {
            Some(home) => vec![home.join(".claude").join("agents"), home.join(".copilot").join("agents")],
            None => Vec::new(),
        }
    }

    /// Startup sweep for generated files a crash left behind (#464). Run once
    /// before any pane exists, so no agent of this process holds a file yet:
    ///
    /// - every `loomux-<group>-<block>.md` in the two agent directories is
    ///   a file an earlier version generated for a group agent; no group can be
    ///   live, so all of them are orphans;
    /// - every `<brand>-<agent>.config.toml` in `CODEX_HOME` is a standalone codex
    ///   pane's profile, which only `mark_dead` removes — a crash would
    ///   otherwise leak it for good. A profile of an agent this process already
    ///   holds is left alone.
    ///
    /// Files that do not carry the brand prefix are never touched.
    pub fn sweep_orphaned_agent_files(&self) -> Value {
        let mut reclaimed: Vec<String> = Vec::new();
        let mut errors: Vec<Value> = Vec::new();
        let mut remove = |path: &Path, what: &str| match fs::remove_file(path) {
            Ok(()) => {
                crate::obs::breadcrumb("fixture-sweep", &format!("reclaimed orphaned {what} {}", path.display()));
                reclaimed.push(path.to_string_lossy().into_owned());
            }
            Err(e) => errors.push(json!({ "path": path.to_string_lossy(), "error": e.to_string() })),
        };
        let brand_prefix = format!("{}-", brand::NAME);
        const GENERATED_AGENT_PREFIX: &str = "loomux-";
        for dir in self.generated_agent_dirs() {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|s| s.to_str()) else { continue };
                if !path.is_file() || !name.ends_with(".md") {
                    continue;
                }
                // The one shape ever generated: `loomux-<group>-<block>.md`, with a valid
                // group id after the prefix. Anything else is the user's own file.
                let Some(rest) = name.strip_prefix(GENERATED_AGENT_PREFIX) else { continue };
                let generated = rest.char_indices().any(|(i, c)| {
                    (c == '-' || c == '.') && i > 0 && GroupId::parse(&rest[..i]).is_ok()
                });
                if generated {
                    remove(&path, "generated-agent file");
                }
            }
        }
        let held: HashSet<String> = self.agents.lock_safe().values().map(|a| a.id.clone()).collect();
        if let Some(home) = self.codex_home_dir() {
            if let Ok(entries) = fs::read_dir(&home) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Some(name) = path.file_name().and_then(|s| s.to_str()) else { continue };
                    if !path.is_file() {
                        continue;
                    }
                    let Some(stem) = name.strip_suffix(".config.toml") else { continue };
                    let Some(agent) = stem.strip_prefix(&brand_prefix) else { continue };
                    if !held.contains(agent) {
                        remove(&path, "codex profile");
                    }
                }
            }
        }
        json!({ "reclaimed": reclaimed, "errors": errors })
    }

}
