//! Copilot CLI's adapter: unattended and autopilot flags, tool permissions
//! and MCP grants, the compact/prompt-submit hooks, the autopilot dialog
//! (detect and confirm), and the permissions file and folder trust.
//! Design note: `docs/design/harness-adapters.md`.
//!
//! Moved out of `orchestration/mod.rs` verbatim by #3498 P4
//! (`docs/design/module-layout.md`). Outbound edges (#888): `PtyManager`,
//! `crate::pty`. IO: fs, threads/sleep. Sibling files it calls: `auditlog.rs`,
//! `clis/mod.rs`, `panetail.rs`, `pathkey.rs`.

use super::*;
/// Poll interval while watching for the consent dialog.
const AUTOPILOT_DIALOG_POLL: Duration = Duration::from_millis(250);
/// Pause after answering so the TUI dismisses the dialog and repaints / starts
/// the turn before the delivery's confirmation window measures the burst.
const AUTOPILOT_DIALOG_SETTLE: Duration = Duration::from_millis(700);
/// Keys that confirm the highlighted menu item in Copilot's consent dialog.
/// Focus-in report (`ESC[I`) + Enter (`\r`) — the SAME transport as
/// [`submit_sequence`]`("copilot")`. The dialog is answered after the kickoff
/// submit, by which point copilot's focus flag is already true (the submit's
/// own `ESC[I` set it); the prefix is kept so this stays consistent with the
/// other pane-write sites and self-sufficient if a stray blur ever intervened
/// (#98). The `\r` selects the default-highlighted "Enable all permissions"
/// (menu `initialIndex` 0, `code==="return"`, verified against the 1.0.69 TUI)
/// — no arrow keys needed.
#[doc(hidden)] // pub for integration tests
pub const COPILOT_AUTOPILOT_CONFIRM_KEYS: &[u8] = b"\x1b[I\r";

// ── Per-CLI unattended ("autopilot / allow all") permission flags ───────────
//
// The single source of truth for what "unattended" means on each agent CLI.
// Both the orchestration spawn path (`build_agent_command`) and the single-pane
// launcher (`single_pane_autopilot_flags`, exposed as the `agent_autopilot_flags`
// Tauri command) build from these atoms, so the two paths can't drift (#101).

/// Copilot's unattended-autopilot flags: [`COPILOT_UNATTENDED_FLAGS`] plus
/// `--autopilot`, which puts an agent into true autopilot mode. Autopilot mode
/// is not just the idle auto-continue loop — it injects an autonomy directive
/// into the model's system prompt ("persist autonomously … continue executing
/// without waiting for user input … the user may not even be present"), which
/// is exactly right for an unattended agent.
///
/// Used by BOTH the group spawn path and, since #364, the single-pane launcher
/// (`single_pane_autopilot_flags`) — a single-pane copilot agent with the
/// Autopilot checkbox on now enters the same true autopilot mode a group
/// worker does, not just allow-all. (An earlier version of this flag kept the
/// single pane on allow-all-only, reasoning a human at the keyboard didn't need
/// true autopilot framing — the human's report on #364 was that the checkbox
/// should mean autopilot on single panes too.)
///
/// `--autopilot` triggers the "Enable autopilot mode" consent dialog at
/// startup (on the human's own first submit for a single pane, since it gets
/// no programmatic kickoff — see `Role::Solo`'s "never receives a kickoff"
/// doc). That dialog is answered deterministically on both paths:
/// [`copilot_autopilot_prompt_detected`] + `deliver_prompt`'s confirm step for
/// group kickoffs, and `OrchRegistry::confirm_solo_copilot_autopilot` (started
/// right after spawn) for single panes — so neither path leaves a human
/// staring at an unanswered blocking dialog.
///
/// Kept as a derived-but-pinned constant (`single_pane_flags_reuse_the_group_path_atoms`
/// asserts it equals `--autopilot ` + [`COPILOT_UNATTENDED_FLAGS`]) so the atoms
/// can't drift apart.
pub const COPILOT_GROUP_AUTOPILOT_FLAGS: &str = "--autopilot --allow-all-tools --allow-all-paths";

/// Does the pane's ANSI-stripped output tail show Copilot's "Enable autopilot
/// mode" consent dialog? (#101). Copilot opens this dialog at startup when
/// launched with `--autopilot` (the group posture); the kickoff path answers it
/// deterministically before pasting the brief so the two can't collide.
///
/// Anchored on BOTH the dialog title and its enable option — the exact strings
/// the 1.0.68 TUI paints (`title:"Enable autopilot mode"`, item label
/// `"Enable all permissions (recommended)"`). Requiring both rules out ordinary
/// prose that merely mentions autopilot or permissions, so a false positive
/// can't make loomux fire a stray Enter into a working pane. Case-insensitive;
/// tolerant of the parenthetical and of line wrapping (each substring is matched
/// independently against the whole tail).
pub fn copilot_autopilot_prompt_detected(tail: &str) -> bool {
    let t = tail.to_lowercase();
    t.contains("enable autopilot mode") && t.contains("enable all permissions")
}

/// Whether a delivery should attempt the copilot autopilot-consent confirm.
/// A *kickoff* (fresh boot OR resume, #364) of an *unattended copilot* agent
/// can show the "Enable autopilot mode" dialog — a mid-session delivery is
/// long past boot and never shows it — so only mid-session skips the
/// (fail-soft, up to `AUTOPILOT_DIALOG_WAIT`) watch. Pure so the gate is
/// unit-testable without a live pty.
pub fn should_confirm_copilot_autopilot(cli: &str, unattended: bool, is_kickoff: bool) -> bool {
    is_kickoff && unattended && cli == "copilot"
}

/// For a copilot pane launched with `--autopilot` (group OR, since #364,
/// single-pane): watch for the "Enable autopilot mode" consent dialog and
/// answer it (Enter selects the default "Enable all permissions"). Copilot
/// 1.0.69 opens this dialog in response to the FIRST message submit, not at
/// boot (#179) — a group kickoff runs this right AFTER loomux's own kickoff
/// Enter, so selecting the default both enables autopilot and lets the
/// just-submitted brief proceed (the pending message is not discarded); a
/// solo pane has no programmatic kickoff, so `confirm_solo_copilot_autopilot`
/// just watches from spawn for whenever the HUMAN's own first submit triggers
/// it. Fail-soft: returns `false` without acting if the dialog does not appear
/// within `max_wait` (e.g. copilot changed the flow, consent was already
/// recorded, or — solo path — the human never got that far), and the caller's
/// own retries/no-op carry on.
///
/// Returns `true` iff it detected and answered the dialog. `max_wait` differs
/// by caller (a short fail-soft window after loomux's own deterministic Enter
/// for the group path vs. `SOLO_AUTOPILOT_DIALOG_WAIT`'s much longer,
/// human-paced window for solo); poll interval and keys come from module
/// constants so the wiring is testable, and the pure recognizer is
/// [`copilot_autopilot_prompt_detected`].
pub(in crate::orchestration) fn confirm_copilot_autopilot_dialog(
    ptys: &crate::pty::PtyManager,
    pty_id: u32,
    root: &Path,
    group: &GroupId,
    agent: &str,
    max_wait: Duration,
) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < max_wait {
        let Some(out) = ptys.output_tail(pty_id) else {
            return false; // terminal closed — let the caller's own checks report
        };
        if copilot_autopilot_prompt_detected(&strip_ansi(&out)) {
            let _ = ptys.write_bytes(pty_id, COPILOT_AUTOPILOT_CONFIRM_KEYS);
            append_audit(root, group, brand::AUDIT_ACTOR, "copilot-autopilot-confirmed", json!({
                "to": agent,
                "waited_ms": start.elapsed().as_millis() as u64,
            }));
            // Let the TUI dismiss the dialog and repaint before the brief pastes.
            std::thread::sleep(AUTOPILOT_DIALOG_SETTLE);
            return true;
        }
        std::thread::sleep(AUTOPILOT_DIALOG_POLL);
    }
    false
}

thread_local! {
    /// Test seam for `pre_trust_copilot_folder`'s home resolution (#475), same
    /// contract and thread-scoping rationale as
    /// `COPILOT_SESSION_STATE_ROOT_OVERRIDE` in `sessions.rs`: a value set here
    /// can never leak into a concurrently-running test the way a process-wide
    /// `std::env::set_var` could. Checked BEFORE `COPILOT_HOME` — that's a
    /// genuine (pre-existing, non-test) production override, so a test using
    /// this hook must still win over a `COPILOT_HOME` the developer happens to
    /// have set locally. `None` (the default) means "use the real
    /// `COPILOT_HOME`/`~/.copilot`", so production behavior is unchanged.
    pub(in crate::orchestration) static COPILOT_TRUST_HOME_OVERRIDE: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

