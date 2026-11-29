//! Session fork: the fork launch line and the forked agent's kickoff prompt.
//! Design note: `docs/design/session-fork.md`.
//!
//! Moved out of `orchestration/mod.rs` verbatim by #3498 P4
//! (`docs/design/module-layout.md`). Outbound edges (#888): no `tauri`,
//! `PtyManager`, `OrchRegistry` or other `src-tauri` module. Sibling files it
//! calls: `kickoff.rs`.

use super::*;

/// A fork request the line builders may act on (#3318 F2): the PARENT session
/// and the seam that says how this CLI spells a fork of it.
///
/// Only [`fork_line`] makes one, and it makes one only for a CLI whose seam is
/// not [`ForkSeam::None`] — so a builder arm holding a `ForkLine` never has to
/// ask whether its CLI can fork, only how.
#[derive(Clone, Copy, Debug)]
pub(in crate::orchestration) struct ForkLine<'a> {
    pub(in crate::orchestration) parent: &'a str,
    pub(in crate::orchestration) seam: ForkSeam,
}

/// Resolve a builder's `fork_of` against the capability table, REFUSING a CLI
/// that cannot fork (#3331 item 2).
///
/// F1's builders dropped `fork_of` silently for such a CLI — a line builder
/// had no way to refuse, and F1's only caller (the Solo pane menu) asked
/// `fork_refusal` before ever getting here. F2's `fork_session` tool is the
/// first caller that could hand a copilot or gemini source to the builder, and
/// a silent drop there builds a FRESH line (copilot's `--resume=` needs
/// `resume`, which a fork does not pass) and reports it as a fork. So the
/// builder refuses in the row's own words, which is also the sentence
/// `fork_refusal` gives a gesture: one predicate, asked by both.
///
/// **It asks `fork_delegate_refusal`, not `fork_refusal`** (#3898): a builder
/// line is a delegate's, and a [`ForkSeam::Slash`] CLI (copilot) has no fork
/// a LINE can carry — its fork is a command typed into a Solo pane, which
/// never comes through here. Admitting it would build the plain resume of the
/// parent and call it a fork: a second agent in the parent's session.
pub(in crate::orchestration) fn fork_line<'a>(cli: &str, fork_of: Option<&'a str>) -> Result<Option<ForkLine<'a>>, String> {
    let Some(parent) = fork_of else { return Ok(None) };
    if let Some(refusal) = fork_delegate_refusal(cli) {
        return Err(refusal);
    }
    // `fork_delegate_refusal` answered `None`, which it does only for a known
    // row whose seam carries a spelling a line can hold — so the row is there. Reported rather than
    // unwrapped all the same: this runs on a spawn path, and constraint 10
    // makes a panic here a process abort, not an error.
    let seam = cli_caps(cli)
        .map(|c| c.fork)
        .ok_or_else(|| format!("loomux cannot fork a {cli} session: no capability record"))?;
    Ok(Some(ForkLine { parent, seam }))
}

/// The text typed into a Solo fork pane on a [`ForkSeam::Slash`] CLI (#3898):
/// the row's command and the child's NAME, `"/fork <marker>"`.
///
/// The marker is how the child's id is learned — the frontend's reconciler
/// adopts only the session whose recorded name equals it — so it is held to a
/// grammar that keeps it ONE token the CLI cannot read as anything else:
///
/// - `[a-z0-9-]`, 1..=64 characters, not starting with `-`. The reference
///   documents `/fork [NAME]` and is silent on how NAME is parsed, so nothing
///   that could split it (a space) or be quoted differently reaches the pane,
///   and nothing a terminal or the TUI's own input box treats specially (a
///   control byte, `@`, `/`) can ride it in.
/// - never `worktree`: "`/fork worktree` forks the current session … into a
///   new Git worktree" (command reference, checked 2026-11-17), which would be
///   a different gesture entirely.
///
/// Refused rather than sanitized: the frontend mints the marker and matches on
/// the SAME string later, so a rewrite here would make the pane carry a name
/// nothing looks for. A CLI whose seam is not `Slash` is refused too — this is
/// never a way to type an arbitrary command into a pane.
#[doc(hidden)] // pub for integration tests
pub fn slash_fork_text(cli: &str, marker: &str) -> Result<String, String> {
    let (command, takes_name) = match cli_caps(cli).map(|c| c.fork) {
        Some(ForkSeam::Slash(command)) => (command, true),
        Some(ForkSeam::SlashBare(command)) => (command, false),
        _ => {
            return Err(format!(
                "loomux has no typed fork for {cli}: only a CLI whose fork is an interactive command \
                 is forked by typing it into a pane"
            ));
        }
    };
    if !takes_name {
        // agy's `/fork` takes no name, so no marker is typed (#3919). The child
        // will be learned from the pane's hook file in the follow-up PR, not from a title.
        return Ok(command.to_string());
    }
    let well_formed = !marker.is_empty()
        && marker.len() <= 64
        && !marker.starts_with('-')
        && marker.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !well_formed {
        return Err(format!(
            "fork marker {marker:?} is not one token of [a-z0-9-] (1-64 characters, no leading '-')"
        ));
    }
    if marker == "worktree" {
        return Err(format!(
            "fork marker \"worktree\" would be read as `{command} worktree`, a fork into a new git \
             worktree — not the fork that was asked for"
        ));
    }
    Ok(format!("{command} {marker}"))
}

/// The source of a delegate fork, as the spawn path needs it (#3318 F2).
///
/// Built only by [`OrchRegistry::fork_agent`], after every refusal it owns has
/// passed — so holding one means "this parent may be forked", and the spawn
/// path reads it at exactly four places (see `spawn_agent_full`).
#[derive(Clone, Debug)]
#[doc(hidden)] // pub for integration tests (`fork_kickoff_prompt`)
pub struct ForkSpawn {
    pub parent_agent: String,
    pub parent_name: String,
    /// The session being forked — already validated by `sanitize_session`,
    /// because it reaches a launch line.
    pub parent_session: String,
    /// Who asked: the calling agent's id, or `"human"` for the pane menu.
    /// Recorded on the `agent-fork` audit row and read nowhere else.
    pub requested_by: String,
}

/// The workspace note a reviewer's kickoff (or fork turn) carries (#359), naming
/// where its worktree was ACTUALLY cut from.
///
/// It used to say "cut fresh from the default branch" unconditionally, which was
/// true of every reviewer spawn that named no `base` — and false the moment
/// `base` was passed: an orchestrator's `spawn_agent(kind: "reviewer", base:)`,
/// and every reviewer FORK (#3318 F2), which `fork_agent` cuts from its source's
/// branch. A reviewer told the wrong origin reasons about the wrong tree, so the
/// origin is read off the same `base` the worktree was cut from.
#[doc(hidden)] // pub for integration tests
pub fn reviewer_worktree_note(wt: &str, branch_name: &str, base: Option<&str>) -> String {
    let origin = match base {
        Some(b) => format!("branch '{b}'"),
        None => "the default branch".to_string(),
    };
    format!(
        "Your working directory is a dedicated git worktree at {wt}, cut fresh from {origin} — \
         its own branch '{branch_name}' is just scratch space, never the PR's own branch (which \
         may already be checked out in the worker's worktree). You review; you do not create \
         branches or push. To inspect the PR's actual code locally (e.g. to run tests), `gh pr \
         checkout <n> --detach` — never a bare `gh pr checkout <n>`, which grabs the PR branch by \
         NAME and collides with any other worktree (the worker's, or another reviewer's) that \
         already has it checked out."
    )
}

/// The refusal for a fork of a pane on a STRUCTURED driver (#2850). Shared by
/// `fork_agent` (which says it first) and `spawn_agent_full` (the backstop), so
/// the two cannot word the one fact differently.
pub(in crate::orchestration) fn fork_structured_refusal(block: &str) -> String {
    format!(
        "block {block} runs on the structured driver, whose launch spec has no fork yet — a fork \
         there would start a FRESH session and call it a fork, so orrerix refuses it (#3318 F2). \
         Spawn a fresh agent and brief it instead."
    )
}

/// The one turn a forked delegate is handed instead of a kickoff (#3318 F2).
///
/// A fork already holds its role, its instructions and every turn its parent
/// had — re-sending the full kickoff would re-brief a conversation mid-stream.
/// What it does NOT hold is the three things that changed at the fork, and this
/// names exactly those: **who it is now** (a new agent id, which is who every
/// MCP call it makes is attributed to — the parent's id in its own history is
/// not its own any more), **where it works** (the branch note), and **what to
/// do** (the task, or "you have none — say so and wait"). It carries its own
/// delivery id, and that id is NEW: the parent's delivery id sits in the
/// copied history already acted on, so a fork re-reading it must not mistake
/// its own brief for a duplicate of its parent's.
///
/// Pure, and `pub` for the integration tests that pin those properties.
#[doc(hidden)]
pub fn fork_kickoff_prompt(
    group_id: &GroupId,
    agent_id: &str,
    name: &str,
    fork: &ForkSpawn,
    instructions: &Path,
    branch_note: &str,
    task: &str,
) -> String {
    let task = task.trim();
    let todo = if task.is_empty() {
        format!(
            "You have no task yet. Do not continue {parent}'s work on your own initiative — tell \
             your orchestrator (or your lead's human) that you are an idle fork of {parent} and \
             ready for a brief, then wait.",
            parent = fork.parent_agent,
        )
    } else {
        format!("Your task:\n{task}")
    };
    let branch = if branch_note.trim().is_empty() {
        String::new()
    } else {
        format!("\n\n{}", branch_note.trim())
    };
    format!(
        "[orrerix] You are a FORK. Your conversation so far is a copy of {parent_name}'s \
         ({parent}) session {session}, taken just now; {parent} keeps running exactly as it was, \
         and its task, its branch and its PR are still its own — do not act on them unless your \
         task below says to.\n\n\
         You are now agent {agent_id} (\"{name}\") in group {group_id}. Every orrerix tool call \
         you make from here on is attributed to {agent_id}, not to {parent}; anything in your \
         history addressed to {parent} was addressed to your parent. Your role instructions are \
         unchanged: {instructions}{branch}\n\n\
         {delivery}\n\n\
         {todo}",
        parent_name = fork.parent_name,
        parent = fork.parent_agent,
        session = fork.parent_session,
        instructions = instructions.display(),
        delivery = kickoff_delivery_note(group_id, agent_id),
    )
}

/// The sender a typed fork's delivery is recorded under (#3930): the human, through
/// `deliver_solo_fork`. A delivery from any other sender is not this fork's.
pub const TYPED_FORK_SENDER: &str = "human";

/// Whether a typed fork's submit is confirmed (#3930).
///
/// `outcome` is the pane's last delivery as `(from, confirmed, submit_sent_ms)`, and
/// `queued_ms` is when the fork was queued. Confirmed means that delivery came from
/// the typed fork's own sender, its Enter was observed, and the Enter came after the
/// queue. An older delivery to the same pane never confirms this fork.
pub fn typed_fork_confirmed(outcome: Option<(&str, bool, u64)>, queued_ms: u64) -> bool {
    matches!(outcome, Some((from, true, submitted)) if from == TYPED_FORK_SENDER && submitted >= queued_ms)
}

/// What a typed fork's submit came to, as `deliver_solo_fork` reports it (#3930).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TypedForkState {
    /// The fork's own submit was observed.
    Confirmed,
    /// The Enter was never sent, so nothing was typed to fork with.
    NotSubmitted,
    /// The Enter may have been sent, and nothing can confirm it.
    Unconfirmed,
    /// The human typed into the pane since the fork was queued, so nothing can be said
    /// about its submit, and the pane's record is not read as the fork's child.
    HumanTyped,
}

/// The facts `typed_fork_state` decides from (#3930).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedForkSnapshot {
    /// The first Enter of this fork has been sent.
    pub entered: bool,
    /// The pane's last delivery as `(from, confirmed, submit_sent_ms)`.
    pub last: Option<(String, bool, u64)>,
    /// The human typed into the pane at or after the fork was queued.
    pub human_typed_since_queue: bool,
    /// The pane's agent is still live.
    pub pane_alive: bool,
    /// When the fork was queued, in unix milliseconds.
    pub queued_ms: u64,
}

/// The typed fork in flight on one pane (#3930).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedFork {
    pub text: String,
    pub footer: Option<&'static str>,
    pub entered: bool,
    /// Withdrawn before its first Enter (#3930). Its queued text is retired unsent.
    pub withdrawn: bool,
    /// When the fork was queued. A stranded marker queued at or after this
    /// instant came from this fork's own attempt (#3930).
    pub queued_ms: u64,
}

/// The typed forks in flight, by pty id (#3930). Only a fork in flight is kept, so a
/// delivery to any other pane, or with any other text, is never released.
#[derive(Debug, Default)]
pub struct TypedForks {
    by_pty: std::collections::HashMap<u32, TypedFork>,
}

impl TypedForks {
    /// Register a fork in flight on `pty`. `footer` is the command menu's footer row, or
    /// `None` for a CLI whose fork opens no menu.
    pub fn begin(&mut self, pty: u32, text: &str, footer: Option<&'static str>) {
        let text = text.trim().to_string();
        self.by_pty.insert(pty, TypedFork { text, footer, entered: false, withdrawn: false, queued_ms: 0 });
    }

    /// Record when this pane's fork was queued (#3930).
    pub fn stamp_queued(&mut self, pty: u32, queued_ms: u64) {
        if let Some(fork) = self.by_pty.get_mut(&pty) {
            fork.queued_ms = queued_ms;
        }
    }

    /// Record the first Enter of this pane's fork, when `pasted` is its text. Returns whether
    /// it marked the fork.
    pub fn mark_entered(&mut self, pty: u32, pasted: &str) -> bool {
        match self.by_pty.get_mut(&pty) {
            Some(fork) if fork.text == pasted.trim() => {
                fork.entered = true;
                true
            }
            _ => false,
        }
    }

    /// Whether the first Enter of `pasted` may go out, and records it when it may (#3930).
    ///
    /// The check and the record are one step under the caller's lock, so a withdrawal cannot
    /// land between them. A withdrawn fork's Enter never goes out. Other text is not this
    /// fork's, so it passes.
    pub fn enter_typed(&mut self, pty: u32, pasted: &str) -> bool {
        match self.by_pty.get_mut(&pty) {
            Some(fork) if fork.text == pasted.trim() => {
                if fork.withdrawn {
                    return false;
                }
                fork.entered = true;
                true
            }
            _ => true,
        }
    }

    pub fn entered(&self, pty: u32) -> bool {
        self.by_pty.get(&pty).is_some_and(|fork| fork.entered)
    }

    /// Whether `text` is this pane's fork in flight.
    pub fn is_text(&self, pty: u32, text: &str) -> bool {
        self.by_pty.get(&pty).is_some_and(|fork| fork.text == text.trim())
    }

    /// The footer row to release for `pasted` on `pty`: only for this pane's fork in flight,
    /// with its own text, not withdrawn, and only when its CLI names a footer.
    pub fn release(&self, pty: u32, pasted: &str) -> Option<&'static str> {
        self.by_pty
            .get(&pty)
            .filter(|fork| !fork.withdrawn && fork.text == pasted.trim())
            .and_then(|fork| fork.footer)
    }

    /// Withdraw this pane's fork before its first Enter (#3930). After the Enter the fork is no
    /// longer withdrawable, because its submit may already have landed.
    pub fn withdraw(&mut self, pty: u32) {
        if let Some(fork) = self.by_pty.get_mut(&pty) {
            if !fork.entered {
                fork.withdrawn = true;
            }
        }
    }

    /// Whether `text` is this pane's withdrawn fork, whose queued text is retired (#3930).
    pub fn withdrawn_text(&self, pty: u32, text: &str) -> bool {
        self.by_pty
            .get(&pty)
            .is_some_and(|fork| fork.withdrawn && fork.text == text.trim())
    }

    /// Whether a stranded marker queued at `marker_ms` is this pane's withdrawn fork's own (#3930).
    pub fn withdrawn_marker(&self, pty: u32, marker_ms: u64) -> bool {
        self.by_pty
            .get(&pty)
            .is_some_and(|fork| fork.withdrawn && marker_ms >= fork.queued_ms)
    }

    /// Forget a withdrawn fork once its queued text or marker is retired (#3930).
    pub fn retire_withdrawn(&mut self, pty: u32) {
        if self.by_pty.get(&pty).is_some_and(|fork| fork.withdrawn) {
            self.by_pty.remove(&pty);
        }
    }

    /// End the gesture. A withdrawn fork stays until its queued text or marker is retired, so
    /// the withdrawal cannot be forgotten while the queue still holds the text (#3930).
    pub fn end(&mut self, pty: u32) {
        if !self.by_pty.get(&pty).is_some_and(|fork| fork.withdrawn) {
            self.by_pty.remove(&pty);
        }
    }
}

/// How many of a batch's leading entries may be sent together (#3930). The first entry is
/// always taken. Any later entry flagged as a withdrawn fork ends the batch before it, so a
/// withdrawn fork is never coalesced behind other text.
pub fn withdrawn_cut(withdrawn: &[bool]) -> usize {
    withdrawn
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, flagged)| **flagged)
        .map_or(withdrawn.len(), |(index, _)| index)
}

/// The state a typed fork is in, from its snapshot. `None` keeps waiting (#3930).
pub fn typed_fork_state(s: &TypedForkSnapshot, past_deadline: bool) -> Option<TypedForkState> {
    let last = s.last.as_ref().map(|(from, confirmed, at)| (from.as_str(), *confirmed, *at));
    if typed_fork_confirmed(last, s.queued_ms) {
        return Some(TypedForkState::Confirmed);
    }
    // A pane that closed never submits again. Before its Enter nothing was sent; after
    // it, nothing can confirm the Enter.
    if !s.pane_alive {
        return Some(if s.entered { TypedForkState::Unconfirmed } else { TypedForkState::NotSubmitted });
    }
    // What the human typed is never closed on, and it is never read as the fork.
    if s.human_typed_since_queue {
        return Some(TypedForkState::HumanTyped);
    }
    if past_deadline {
        return Some(if s.entered { TypedForkState::Unconfirmed } else { TypedForkState::NotSubmitted });
    }
    None
}

/// How one pass sends its text: how many queued entries it takes, and whether it carries the flush header (#3930).
pub fn typed_fork_send_plan(is_typed: bool, batch_len: usize, header_pending: bool) -> (usize, bool) {
    if is_typed {
        (1, false)
    } else {
        (batch_len, header_pending)
    }
}
