//! The orchestration **data model** — the closed capability classes, the deny
//! tiers they map to, the per-CLI capability table, and the pure functions that
//! read them (#888 slice A2 batch 4).
//!
//! Everything here is data plus `match`: no I/O, no registry state, no
//! `AppHandle`. It moved ahead of the `workflow` cluster on purpose. `workflow`
//! is the next batch, and it reaches for exactly these symbols — `CLI_CAPS` for
//! its knob remedies, `EFFORT_LEVELS`/`CONTEXT_VARIANTS` for its closed
//! vocabularies, `sanitize_model_opt` for a block's `model:`, and [`Role`] for a
//! block's `kind:`. Had they stayed behind, moving `workflow` would have pointed
//! the arrow back into `src-tauri`, which is the one thing this crate exists to
//! prevent. Batch 3's finding applies again: an edge into `mod.rs` is not an
//! edge into the registry, and a pure callee is cut by moving the callee.
//!
//! # What deliberately did NOT come with `Role`
//!
//! `Role::template()` and `Role::instructions_file()` were inherent methods on
//! this enum. Batch 4 turned both into free functions (`role_template`,
//! `role_instructions_file`) and left both in
//! `src-tauri/src/orchestration/mod.rs`, next to the `include_str!` templates
//! they load (`role_template` and the templates now sit in
//! `orchestration/templates.rs`, #3498 P2).
//!
//! An inherent impl has to live in the crate that defines the type, so keeping
//! them as methods would have dragged `templates/*.md` — and with them the
//! byte-golden fixture root `src-tauri/tests/fixtures/pre222/` that pins those
//! four files — into this crate as a side effect of a data move. Role templates
//! are product content governed by their own design notes and their own
//! re-bless procedure; relocating their fixture root silently, as a consequence
//! of a refactor, is a failure mode nothing catches. Rewriting the call sites
//! is the other option, and it is one the compiler checks exhaustively: every
//! missed site is a build error, on CI, before review. A mechanical failure the
//! compiler finds beats a silent one no test watches. Same question batch 2
//! asked of `GroupId`'s tripwire, answered the other way round: there, the
//! guard had to follow the type; here, the content must not.
//!
//! **Batch 5 split that pair, and the split is the sharper reading of the same
//! rule.** `role_template` stays: it loads the fixture-pinned bytes, so it is
//! the half the argument above is actually about. [`role_instructions_file`]
//! came across, because it loads nothing — it maps a class onto the file name
//! the *group directory* carries, and `workflow::Block::instructions_file`
//! calls it from inside this crate. Batch 4 kept them together on the ground
//! that "the name and the bytes are one mapping"; that pairing turned out to be
//! the weaker half of its own argument. What must not travel silently is
//! content and the procedure that blesses it, and a bare `"worker.md"` is
//! neither. The pin is unmoved either way: see this function's own doc comment
//! for the test that would redden.
//!
//! # Widened on the way in
//!
//! `Role::prefix`, `Role::as_str`, `default_model` and `sanitize_model_opt`
//! were `pub(crate)` in `src-tauri`. Their callers stayed there, so no
//! visibility narrower than `pub` still reaches them — the same conversion
//! batch 3 made for `notify::check_is_pending`/`check_is_failing`, and the same
//! question to ask of it: whether the item is one this crate is content to
//! expose, not merely whether it compiles. All four are total functions over a
//! closed enum or a `&str`, with no state and no invariant a caller could
//! violate by holding them. [`role_instructions_file`] joined them in batch 5
//! on the same terms and for the same reason — `pub` here so both `workflow`
//! and `mod.rs` can reach it.
//!
//! **What a `pub(crate) use` on the other side does and does not buy**, because
//! the convenient phrasing for this is wrong and was written twice before it
//! was caught. `orchestration` re-exports these `pub(crate)`, which governs the
//! FLAT spelling — `orchestration::default_model`,
//! `orchestration::role_instructions_file`, the ones every existing call site
//! uses — and nothing else. It does not narrow the item, because `mod.rs` also
//! re-exports this whole module publicly (`pub use loomux_engine::model::{self,
//! …}`), so every `pub` item here is reachable as `orchestration::model::…`
//! too. `role_instructions_file` was `pub(crate)` before batch 5 and is
//! publicly reachable by that path now. So the accurate claim is **"no existing
//! spelling widened"**, not "the public surface is unchanged".
//!
//! That reachability change is forced and harmless, which is why the answer is
//! to state it rather than to contort the re-export chasing a literal
//! "unchanged". Forced: the function has to be `pub` here for `src-tauri`'s
//! call sites to reach it at all, and `model::` was already a public re-export
//! before this batch. Harmless: `loomux-engine` is `publish = false` — an
//! internal workspace boundary, not a shipped library API — so "public" here
//! means reachable by a sibling crate in this repo, not a compatibility promise
//! to anyone outside it.

use serde::{Deserialize, Serialize};

/// An agent's **capability class** — the closed enum (#222).
///
/// Before the block model this enum *was* an agent's identity: it decided the
/// persona, the template, the model, the CLI and the capabilities all at once.
/// Now identity is a `workflow::BlockId` and this enum carries only the part
/// that must stay closed: **what an agent is structurally allowed to do**.
///
/// That closure is the security spine of #222. Personas are unbounded data
/// authored in a repo file; capabilities are not. A workflow file *selects* a
/// class here — it can never define one, and there is no `read_only: false`
/// escape hatch. So a repo can declare five reviewers with five prompts and five
/// models, and it cannot make one of them anything but a reviewer: the deny-flags
/// (`build_agent_command`), the cwd rule (`spawn_agent_ex`) and the MCP tool
/// scope (`mcp::tool_defs`) all key off this enum, and its values are a closed,
/// hand-written list — five a workflow file may name ([`workflow::kind_from_str`](crate::workflow::kind_from_str))
/// plus [`Role::Solo`] and [`Role::Lead`], which no workflow can reach.
///
/// What each class *is* varies, and the enum should not be read as promising more
/// than it enforces — read [`Role::containment`] for the exact per-class tier. A
/// planner is structurally read-only ([`Role::is_read_only`] — editing tools AND
/// `git commit`/`git push` denied at the CLI). A reviewer (#462) is structurally
/// denied the CLI's *file-editing tools*, but keeps the shell, so its "never
/// pushes" stays instruction-backed; a manager (#1161) rides that same tier for
/// the same reason. The guarantee is over which posture a block gets, not that
/// every posture is a sandbox.
///
/// The name `Role` survives because ~72 call sites and the persisted wire
/// format use it; read it as "capability class".
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Orchestrator,
    Worker,
    Reviewer,
    /// Read-only explorer: investigates the codebase and writes a structured
    /// implementation plan (as a GitHub issue comment), then reports and
    /// exits. A planner NEVER writes code, branches, or PRs. It counts as a
    /// delegate against the live-agent cap, like a worker/reviewer.
    Planner,
    /// **The human's own interface to the group** (#1161) — a pane the human
    /// converses with: project discussion, status, and the requirements
    /// engineering that turns a rough feature request into a groomed brief
    /// before the orchestrator ever sees it.
    ///
    /// A fifth capability class rather than a `role_hint` on a reviewer,
    /// because what distinguishes it is *structural* and a hint cannot express
    /// it: `docs/design/liaison.md` states its own promotion trip-wire — a third
    /// capability tool granted off "faces the human" — and this class fires it.
    ///
    /// Optional and **workflow-only**: a manager exists only when a repo's
    /// `.loomux/workflow.yml` declares `kind: manager`. The built-in roster is
    /// still exactly four blocks (`builtin_roster`), so a group with no workflow
    /// file never constructs one and behaves exactly as it did before this
    /// variant existed. `spawn_agent` refuses it for the same reason it refuses
    /// `orchestrator`: the manager is the human's fixture, not a delegate an
    /// orchestrator opens.
    Manager,
    /// A standalone (non-orchestration) pane given an MCP identity (#271 W3
    /// addendum, part A; #3968). It holds no orchestration power: no delegates,
    /// no merge queue, no `report`. In the shared `__solo__` pseudo-group
    /// (no usable folder, or no token) its surface is exactly `channel_send` +
    /// `channel_status`. A pane started with Orrerix tools lives in a
    /// per-repository group instead and also holds that repository's task
    /// board, decision inbox and to-do tools (`mcp/solotools.rs`). Never counts
    /// against a live-agent cap (there is none for either group) and never
    /// traverses `spawn_agent_ex`/`build_agent_command` — it has no block, no
    /// persona, no role template.
    Solo,
    /// **A human-driven pane that may open helper panes of its own** (#2519) —
    /// the "orrerix subagents" toggle. An ordinary agent pane the human
    /// configured and types into, given the fleet-control slice of the
    /// orchestrator's surface (`spawn_agent`, `send_prompt`, `get_output`,
    /// `kill_agent`, `focus_agent`, `rename_agent`, `list_agents`) so that "go
    /// research X and Y in parallel" becomes two watchable orrerix panes
    /// instead of two invisible harness subagents.
    ///
    /// A sixth capability class rather than an orchestrator with tools
    /// stripped, and the reason is #222's own rule: stripping tools by
    /// `role_hint` would make capability a function of *data*. It is also not a
    /// widened [`Role::Solo`], whose contract is "no orchestration power" (it
    /// may use the repository's board and inbox, never spawn or drive a pane)
    /// and whose token every Orrerix-tools pane already holds. What
    /// distinguishes a lead is structural and no hint can express it: it holds
    /// fleet tools, it is **not** a delegate (no `report`, no
    /// `message_orchestrator` — there is no orchestrator), it is never reaped
    /// and never counted against the delegate cap ([`Role::is_fixture`]), and
    /// it IS a legitimate mid-session delivery target, because a child's report
    /// is what the human turned the toggle on to receive.
    ///
    /// **Never nameable by a workflow file, and that is the no-recursion
    /// enforcement.** [`workflow::kind_from_str`](crate::workflow::kind_from_str)
    /// has no `lead` arm, so `kind: lead` in a `.orrerix/workflow.yml` is an
    /// unknown kind (rejected, never coerced) and `spawn_agent`, which parses
    /// its `kind` through that same function, cannot mint one either. A lead is
    /// minted only by the launcher path that the human themselves toggled.
    ///
    /// The root of its group: a lead group has no orchestrator, and a lead pane
    /// is what a child's `report` is typed into ([`Role::is_root`]).
    Lead,
    /// The **quick root** (#3679): the one agent of a DESCRIBED quick run. It
    /// opens idle and the human gives it its tasks in its pane (#3723); for
    /// each it decides whether the task wants a plan and a review, opens the
    /// worker, reviewer and planner panes it needs, reads what they report,
    /// and ends the task with its own `report`.
    ///
    /// **A class of its own, and neither of the two it resembles.** It is not
    /// a [`Role::Lead`]: a lead is a pane the HUMAN launched and drives, so it
    /// never reports and may open workers only; the quick root is opened by
    /// orrerix for a run the human started, may open the three delegate
    /// classes, and its `report` is the end of a task with limits. It
    /// is not a [`Role::Orchestrator`] with tools stripped by a hint either —
    /// that would make capability a function of data, which #222 forbids, and
    /// an orchestrator holds exactly what a quick run must not: a board, a
    /// merge queue, verdicts, issue comments, the human-question tools. What a
    /// quick root may call is an enumerated surface, listed and re-checked.
    ///
    /// It shares two things with the other two, and both are predicates rather
    /// than arms so they cannot be forgotten at one site: it is the ROOT of its
    /// group ([`Role::is_root`] — a delegate's `report` is typed into it), and
    /// it is a FIXTURE ([`Role::is_fixture`] — never reaped, never counted
    /// against the cap it spends on its own delegates, never LISTED to an
    /// agent as a block it could spawn, and never given a repo-authored
    /// persona). That listing is cosmetic: what REFUSES a spawn of the root's
    /// own block is the quick root's spawn rule in `src-tauri`, which admits
    /// three classes and nothing else.
    ///
    /// **Never nameable by a workflow file, and that is the no-nesting
    /// enforcement**, exactly as for a lead:
    /// [`workflow::kind_from_str`](crate::workflow::kind_from_str) has no
    /// `quick` arm, so `kind: quick` in a `.orrerix/workflow.yml` is an unknown
    /// kind, and `spawn_agent`, which parses its `kind` through the same
    /// function, cannot mint one. A quick root is minted by one path: the quick
    /// drive opening the pane of a run a human started from the launcher.
    Quick,
}

impl Role {
    /// Agent-id prefix (`w-3`). Reached through `workflow::Block::prefix` at
    /// the spawn sites — a block's prefix is derived from its class so ids stay
    /// short and the roster/badge conventions that parse them keep working.
    pub fn prefix(self) -> &'static str {
        match self {
            Role::Orchestrator => "orch",
            Role::Worker => "w",
            Role::Reviewer => "rev",
            Role::Planner => "plan",
            // `mgr`, not `man`/`m`: the badge and roster conventions parse
            // `<prefix>-<seq>`, and a prefix that reads as a word is what makes
            // `mgr-3` legible next to `w-7`/`rev-5` in a task board row.
            Role::Manager => "mgr",
            // Same reasoning, and the word is already short: `lead-1` beside
            // the `w-N` children it opened.
            Role::Lead => "lead",
            // `quick-1`: the word, like `lead`, because the pane is one of a
            // kind in its group and the badge reads the prefix as its tag.
            Role::Quick => "quick",
            // Solo panes mint their id as `solo-N` directly (see
            // `OrchRegistry::solo_prepare`), never through `block.prefix()` —
            // they have no block. Never reached in practice.
            Role::Solo => "solo",
        }
    }
    /// Lowercase wire/label name (matches the `Serialize` rename). Unlike
    /// `role_template` (which stayed in `src-tauri` with the templates it loads)
    /// and [`role_instructions_file`] (which came here in batch 5 — see this
    /// module's doc), this one IS reached for a solo member —
    /// `channel_member_label` formats it into the identity line every channel
    /// message/notice carries.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Orchestrator => "orchestrator",
            Role::Worker => "worker",
            Role::Reviewer => "reviewer",
            Role::Planner => "planner",
            Role::Manager => "manager",
            Role::Solo => "solo",
            Role::Lead => "lead",
            Role::Quick => "quick",
        }
    }
    /// The **deny tier** this class launches its CLI under — the single place
    /// that decides what `build_agent_command`/`build_agent_argv` clamp (#462).
    ///
    /// This is a `match` on the closed enum on purpose: a fifth capability class
    /// cannot be added without deciding, at compile time, what it may do. That is
    /// the same property that makes `Role` the security spine of #222 — a
    /// containment tier is never *defaulted into*, and a workflow file selects a
    /// class, never a tier.
    pub fn containment(self) -> Containment {
        match self {
            // Both exist to change the repo: an orchestrator drives git/gh and a
            // worker writes the code. Denying either anything here would only
            // break the flow the group is for.
            Role::Orchestrator | Role::Worker => Containment::None,
            // #462. A reviewer reads a diff and judges it — it never has a
            // legitimate reason to reach for an editing tool, so that reach is
            // structurally removed rather than merely discouraged. Its shell
            // stays whole: running the tests and `gh pr checkout <n> --detach`
            // ARE the job (see `Containment::NoEdits` for what that costs).
            Role::Reviewer => Containment::NoEdits,
            // #1161. The reviewer's tier, chosen for the reviewer's reason: a
            // manager must READ the codebase to ground its questioning, and
            // must not write it. `ReadOnly` is the wrong rung and not merely a
            // stricter one — it forces unattended mode
            // (`Containment::forces_unattended`), which is hostile to a pane
            // whose entire purpose is a human sitting in front of it. As with a
            // reviewer, "the manager never pushes" therefore stays
            // instruction-backed; what is structural is the denied editing
            // tools (see `Containment::NoEdits` for the exact size of that).
            Role::Manager => Containment::NoEdits,
            Role::Planner => Containment::ReadOnly,
            // Solo panes never traverse `spawn_agent_ex`/`build_agent_command`
            // (see the variant's doc) — an arbitrary human-launched CLI loomux
            // only lends a channel identity to, so there is no spawn of ours to
            // clamp. Unreachable rather than a policy statement.
            Role::Solo => Containment::None,
            // #2519. `None` for the ORCHESTRATOR's reason, not the solo pane's
            // — and the distinction matters, because this arm IS reached. A
            // lead pane is a full working pane the human drives: they type into
            // it, it edits their code and runs their commands, and it opens
            // helpers to do more of the same. Clamping it would deny the human
            // their own CLI in their own pane, which is not something a toggle
            // that ADDS a capability may do. What bounds the fan-out is the
            // group's live-agent cap and the spawn-rate backstop, not a deny
            // tier.
            Role::Lead => Containment::None,
            // #3679. `None`, for the orchestrator's reason. The quick root's job
            // is an orchestrator's in miniature — open delegates, read their
            // reports, decide what is next — and nothing about that is a file
            // edit a deny tier could usefully forbid: it has no worktree of
            // its own and its instructions send the work to a worker. What
            // bounds it is not a tier but the three things a tier cannot
            // express: the enumerated tool surface (no board, no merge queue,
            // no verdict, no issue comment), the delegate classes it may open,
            // and the run's own time bound. It also means every CLI can host
            // it (`cli_can_host` is a question about the tier), which is why a
            // described run is not limited to the CLIs that can be held
            // read-only.
            Role::Quick => Containment::None,
        }
    }
    /// The capability that used to be spelled `role == Role::Planner` inline at
    /// the spawn site. Now it is a *property of the class*, which is what makes
    /// "a workflow file can never grant a capability" checkable: there is no
    /// other way to become read-only, and no way to stop being it.
    ///
    /// Narrower than "gets deny flags" since #462 — a reviewer gets deny flags
    /// too, but is NOT read-only (it keeps the shell, hence `git commit`). The
    /// callers that ask this question — the `allow:` ban in `parse_workflow` /
    /// `persona_inject` — mean the *fully* read-only class specifically, so they
    /// must not silently start matching reviewers; deriving it from
    /// [`Self::containment`] keeps the two definitions from drifting apart.
    pub fn is_read_only(self) -> bool {
        self.containment().is_read_only()
    }

    /// **Whether this class is a pane opened FOR the human rather than a
    /// delegate an orchestrator opened** — the exemption rule the guardrails
    /// share, as one predicate (#2519).
    ///
    /// Before this there were seven hand-written copies of
    /// `matches!(role, Role::Orchestrator | Role::Manager)` across two crates,
    /// each answering the same question for a different guardrail: never
    /// docked/minimized (`spawn_opens_minimized`), never counted against the
    /// delegate cap (`counts_against_max_agents`), never idle-reaped
    /// (`idle_reap_candidates`), never nagged by the watchdog, never released
    /// by the review driver (`release_driven_pane`), never spawnable by
    /// `spawn_agent` (`workflow::is_spawnable_block`) and never repo-personable
    /// (`workflow::persona_allowed`). Seven copies is seven places for the
    /// next class to be forgotten in six of them — and a class forgotten in
    /// `idle_reap_candidates` alone is a human's own pane closed under them
    /// while they were reading it.
    ///
    /// `Role::Lead` (#2519) belongs here on each of those grounds
    /// independently, which is what makes ONE predicate honest rather than a
    /// convenient bundle: it is the human's pane (so never docked, never
    /// reaped, never nagged), it is not a delegate anyone opened (so it does
    /// not spend a cap slot and no driver may release it), and it cannot be
    /// named by a workflow file at all (so the two `workflow` readers can never
    /// see one).
    ///
    /// **It is NOT "has fleet tools" and it is NOT "faces the human".** A
    /// worker faces nobody and a manager holds no fleet tools; what all three
    /// share is that orrerix opened the pane because a HUMAN asked for it, at
    /// launch or by a toggle. `Role::Solo` is deliberately outside it and is
    /// the control: a solo pane is human-launched too, but it is not in an
    /// orchestration group at all, so every guardrail above is evaluated
    /// against a group it is not a member of.
    ///
    /// `Role::Quick` (#3679) is the fourth, and the one fixture orrerix opens
    /// without a human at that pane: it is the root of a run the human started,
    /// so reaping it ends the run from underneath its own delegates, counting
    /// it spends a cap slot the run budgeted for a worker, and a
    /// repo-personable one is a repo-authored root, which the class exists to
    /// rule out. (This predicate also keeps the root's block out of the list
    /// of blocks an agent is shown as spawnable; it is not what refuses a
    /// spawn of it — `spawn_agent`'s class rule is.) It is bounded instead by
    /// its run's bounds, which a fixture's exemptions do not touch: a run that
    /// is held or over tells its root and refuses it new helpers.
    ///
    /// Pinned as a SET (`the_fixture_classes_are_exactly_these_four`) so a
    /// later class is a deliberate addition rather than a default.
    pub fn is_fixture(self) -> bool {
        matches!(self, Role::Orchestrator | Role::Manager | Role::Lead | Role::Quick)
    }

    /// **Whether this class is the ROOT of its group** — the one agent a
    /// delegate's `report` is typed into (#2519).
    ///
    /// A group has exactly one root, and which class it is says what kind of
    /// group it is: `Role::Orchestrator` for an orchestration group,
    /// `Role::Lead` for a group minted by the "orrerix subagents" toggle. It is
    /// what `OrchRegistry::deliver_relayed_to_root` looks a group up by, so the
    /// `report` arm needs no branch on which kind of group it is running in.
    ///
    /// **Narrower than [`Self::is_fixture`], and the difference is
    /// `Role::Manager`.** A manager is the human's pane too, and it is
    /// emphatically NOT a report target: the no-injection guarantee
    /// ([`Delivery::permitted_into_manager_pane`]) refuses every mid-session
    /// delivery into one, which is the whole of `docs/design/manager.md`. A
    /// lead is the opposite pole — a human who turned on a toggle whose
    /// stated effect is that children report into their pane — so the two
    /// predicates must stay separate rather than one being derived from the
    /// other. Nothing here weakens the manager's guarantee: that check keys on
    /// `Role::Manager` and on the `Delivery` kind, and neither moves.
    ///
    /// `Role::Quick` (#3679) is the third root: a described quick run's group
    /// has no orchestrator and no lead, and the delegates its root opens report
    /// to it.
    pub fn is_root(self) -> bool {
        matches!(self, Role::Orchestrator | Role::Lead | Role::Quick)
    }

    /// Every capability class, for the set assertions that pin the predicates
    /// above (#2519).
    ///
    /// Hand-listed and therefore capable of going stale — so the one thing it
    /// must not do is go stale **silently**. [`Role::all_index`] below is a
    /// non-exhaustive-match tripwire that makes a new variant a compile
    /// error until this array grows with it, which is what lets a test read
    /// `ALL` and honestly claim to have covered every class. Exactly the idiom
    /// [`Delivery::ALL`] already uses, and for the same reason: without it,
    /// `is_fixture`'s and `is_root`'s set pins would be lists of the classes
    /// somebody remembered.
    pub const ALL: [Role; 8] = [
        Role::Orchestrator,
        Role::Worker,
        Role::Reviewer,
        Role::Planner,
        Role::Manager,
        Role::Solo,
        Role::Lead,
        Role::Quick,
    ];

    /// This variant's position in [`Role::ALL`] — a compile-time completeness
    /// proof for that array, not a useful accessor.
    ///
    /// The `match` is exhaustive, so **adding a variant without an arm here
    /// does not compile**; adding the arm forces an index, and the only correct
    /// one is past the end of the array as it stands, so `ALL` must grow too.
    /// `the_all_list_holds_every_capability_class_exactly_once` walks `ALL` and
    /// asserts each row reports its own position, which catches the remaining
    /// mistake — an arm given a duplicate or wrong index to make it compile.
    pub const fn all_index(self) -> usize {
        match self {
            Role::Orchestrator => 0,
            Role::Worker => 1,
            Role::Reviewer => 2,
            Role::Planner => 3,
            Role::Manager => 4,
            Role::Solo => 5,
            Role::Lead => 6,
            Role::Quick => 7,
        }
    }
}

/// How hard loomux clamps an agent's CLI at spawn — the **deny tier**, selected
/// per capability class by [`Role::containment`] and consumed by
/// `OrchRegistry::build_agent_command` / `OrchRegistry::build_agent_argv`.
///
/// An ordered ladder, not a bag of independent switches: each tier is the one
/// below it plus more. Spelling it as an enum rather than a pair of bools is
/// what makes "which agents may edit files" answerable by reading one `match`
/// (`Role::containment`) instead of auditing every call site — and what makes a
/// new class a compile error instead of a default.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Containment {
    /// No CLI-level denial at all: the agent holds whatever its permission mode
    /// gives it (orchestrator, worker).
    None,
    /// **The CLI's file-editing tools are denied; the shell is not** (#462,
    /// today: a reviewer). On Claude that is `--disallowedTools Edit Write
    /// NotebookEdit`; on Copilot the `write` category. Deny beats allow on both
    /// CLIs, so no persona `allow:` and no permission mode re-grants them.
    ///
    /// Be exact about the size of this guarantee, because it is smaller than
    /// "cannot write": it removes the *frictionless, default* path to editing a
    /// file — the one an agent takes without deciding to — and leaves the shell
    /// path (`sed -i`, a heredoc, `python -c`) reachable, because denying that
    /// would mean denying `Bash`, and `Bash` is how a reviewer runs the tests.
    /// So this is containment of the accident, not of the adversary; the
    /// no-push half of a reviewer's contract stays instruction-backed and
    /// bounded by its own worktree (#359), exactly as before.
    NoEdits,
    /// `NoEdits` **plus** the git-mutation subcommands (`commit`/`push`), and
    /// always unattended regardless of the group's `auto_ops` (today: a
    /// planner). `gh` deliberately stays reachable — the planner's deliverable
    /// is a `gh issue comment` — so even this tier is not a full sandbox.
    ReadOnly,
}

impl Containment {
    /// Where this tier sits on the ladder — `None` < `NoEdits` < `ReadOnly`.
    ///
    /// The doc above calls this type "an ordered ladder, not a bag of
    /// independent switches"; until #267 nothing could actually *ask* for that
    /// order, so [`cli_can_host`] would have had to re-encode it as a `match`
    /// that a fifth tier could silently fall out of. Spelled once, here.
    pub fn rank(self) -> u8 {
        match self {
            Containment::None => 0,
            Containment::NoEdits => 1,
            Containment::ReadOnly => 2,
        }
    }
    /// Deny the CLI's file-editing tools (`CLAUDE_EDIT_DENY_TOOLS` /
    /// `COPILOT_EDIT_DENY_TOOLS`).
    pub fn denies_edits(self) -> bool {
        !matches!(self, Containment::None)
    }
    /// Deny `git commit` / `git push` through the CLI's shell tool
    /// (`CLAUDE_READONLY_DENY_GIT` / `COPILOT_READONLY_DENY_GIT`).
    pub fn denies_git_mutation(self) -> bool {
        matches!(self, Containment::ReadOnly)
    }
    /// Run unattended (Auto perms + the git/gh pre-approval) even in a group
    /// that is not `auto_ops`. True only for [`Containment::ReadOnly`]: a
    /// planner has no human in its pane and nothing it can mutate, so gating it
    /// only deadlocks it. A reviewer is NOT promoted this way — it follows the
    /// group's `auto_ops` exactly as it did before #462, so extending the deny
    /// flags to reviewers never *widens* what a reviewer may do.
    pub fn forces_unattended(self) -> bool {
        matches!(self, Containment::ReadOnly)
    }
    /// The **fully** read-only tier — the only one
    /// `claude_effective_permission_mode` may be handed `true` for (#465).
    /// That function's own doc states the rule this predicate exists to keep
    /// honest: never for a non-read-only agent, because `dontAsk` auto-denies
    /// every tool call outside `--allowedTools`, and a reviewer's shell is
    /// exactly that. Same question [`Role::is_read_only`] answers, one rung
    /// down, so the two cannot drift.
    ///
    /// Three `ReadOnly`-only predicates is not redundancy: this,
    /// [`Self::denies_git_mutation`] and [`Self::forces_unattended`] name three
    /// *different* facts that happen to coincide at the top rung today. Each
    /// call site asks the one it actually means, so a future tier that split
    /// them apart would land correctly instead of silently.
    pub fn is_read_only(self) -> bool {
        matches!(self, Containment::ReadOnly)
    }
}

/// Which agent CLI a group runs. Each needs an adapter in
/// `build_agent_command` + `write_mcp_config`; anything unknown falls back
/// to Claude (explicitly, in `clamped`, never silently at spawn time).
///
/// Kept as a flat list because ~10 call sites read it as one (`contains`,
/// `join(", ")` in error messages). The *reasons* a CLI is or isn't in it —
/// and what it can do once it is — live in [`CLI_CAPS`], pinned against this
/// list by `supported_clis_match_the_capability_table`.
/// Order is load-bearing, not alphabetical: `supported_clis_match_the_
/// capability_table` asserts this list equals [`CLI_CAPS`]' orchestration rows
/// *in the same order*, and codex's row is last there because it was written as
/// an evaluated-and-rejected row long before #2515 C1 gave it an adapter.
/// Moving it would churn a large row for nothing.
pub const SUPPORTED_CLIS: [&str; 6] = ["claude", "copilot", "gemini", "opencode", "pi", "codex"];

/// A per-CLI **ready marker** (#1591) — a shape the CLI's own output takes
/// once it is genuinely able to accept typed input, for a CLI whose painted
/// UI arrives well before that point.
///
/// This exists because the generic boot gate ([`CliCaps::ready_marker`]'s own
/// doc for the mechanism) is *painted and quiet*, and that pair is a proxy:
/// it asks whether the CLI has stopped writing, not whether it has started
/// reading. A TUI that draws its whole chrome, goes quiet, and only then
/// finishes connecting its MCP servers and its provider auth defeats the
/// proxy without doing anything wrong.
///
/// **Data, not a special case** (CLAUDE.md constraint 8), the same argument
/// [`CliCaps`] itself makes: "this vendor's TUI says it is up by printing X"
/// is a fact about the vendor, written down once in its row and consulted —
/// never an `if cli == "..."` at the gate.
///
/// One variant today, and it is a SHAPE rather than a literal on purpose: the
/// count in opencode's footer is the number of MCP servers that have
/// connected so far, so it moves while the handshake completes and can lag
/// what loomux configured. Matching the shape means the marker fires on the
/// first connected server rather than waiting for a number loomux would have
/// to keep in step with the CLI's own bookkeeping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadyMarker {
    /// An ASCII digit immediately followed by this literal — a COUNT of
    /// something the CLI reports only once that thing is up.
    CountThen(&'static str),
}

impl ReadyMarker {
    /// Does `screen` — the pane's RENDERED rows, see the caller — show this
    /// marker?
    ///
    /// **Rendered, not the raw byte ring.** A status footer is the most
    /// cursor-positioned region of a TUI: a repaint may write the count and its
    /// label with separate absolute cursor moves, so in the byte stream they
    /// need never be adjacent even though the human plainly sees `2 MCP`. Only
    /// a VT replay puts them in neighbouring CELLS. An ANSI-stripped ring read
    /// is the caller's FALLBACK when no trustworthy composition exists, not the
    /// primary reading.
    ///
    /// **A WRAP is a second, different problem, and the replay alone does not
    /// fix it** (#1591 review D2). When the footer is wider than the pane, the
    /// count can end one rendered row and the label begin the next; the composed
    /// screen right-trims rows and joins them with `\n`, so ` MCP` is preceded
    /// by a newline rather than by the digit and a row-wise search misses it —
    /// on every kickoff, at that pane width. Since loomux tiles panes, that
    /// width is a continuum a human drags through, so this is handled rather
    /// than disclosed: each ADJACENT ROW PAIR is also tested, joined. See
    /// [`Self::matches_row_pairs`] for what that costs and what it lets in.
    ///
    /// Two conditions, and each closes one direction of failure:
    ///
    /// - **A digit immediately before the literal.** Without it the bare label
    ///   releases the paste — a menu row, a `/mcp` help line, the word sitting
    ///   in a brief the pane is echoing back.
    /// - **The literal is not followed by a WORD** (#1591 review N3): after any
    ///   run of spaces, the next character must not be an ASCII letter. A count
    ///   is a LABEL — `2 MCP` at a row's end, or `2 MCP /status` — where a boot
    ///   line is a sentence (`1 MCP server connecting...`) and opencode's own
    ///   `/status` dialog is a caption over a DIFFERENT number
    ///   (`{...length} MCP Servers`, the configured count, not the connected
    ///   one). Without this, either satisfies the marker and the gate degrades
    ///   to exactly the pre-#1591 behaviour it exists to fix.
    ///
    /// Both conditions can only ever REFUSE, so a vendor whose footer this
    /// misreads waits out `READY_MAX_WAIT` — the direction the design note
    /// argues is safe — and never releases a paste early. The residual the
    /// label rule does NOT close (a label-shaped decoy elsewhere on the
    /// rendered screen) is stated in `docs/design/opencode.md`.
    ///
    /// Every occurrence of the literal is examined, not just the first: the
    /// footer this was written for carries other text on the same row, and a
    /// row that happens to contain the label twice must not be decided by
    /// whichever copy came first.
    pub fn matches(self, screen: &str) -> bool {
        self.matches_flat(screen) || self.matches_row_pairs(screen)
    }

    /// The marker inside one contiguous run of text — the whole screen, or one
    /// joined row pair. Both conditions from [`Self::matches`]'s doc.
    fn matches_flat(self, text: &str) -> bool {
        let Self::CountThen(lit) = self;
        if lit.is_empty() {
            return false; // an empty literal matches everywhere, which is not a marker
        }
        let bytes = text.as_bytes();
        let mut from = 0usize;
        while let Some(off) = text[from..].find(lit) {
            let at = from + off;
            let counted = at > 0 && bytes[at - 1].is_ascii_digit();
            if counted && !followed_by_a_word(&text[at + lit.len()..]) {
                return true;
            }
            // Resume past this occurrence. `at + lit.len()` is always a char
            // boundary (it is the end of a matched substring), where `at + 1`
            // would not be for a non-ASCII literal.
            from = at + lit.len();
        }
        false
    }

    /// The WRAPPED footer (#1591 review D2): the count ending one rendered row
    /// and the label beginning the next. Every adjacent pair is joined with no
    /// separator and re-tested, which is exactly the string the two rows would
    /// have been had the pane been one column wider.
    ///
    /// **Why pairs rather than a geometry test.** "This row wrapped" is
    /// properly "this row filled every column", and the composed screen has
    /// already right-trimmed its rows, so the width is no longer recoverable
    /// from the text — and a wide glyph makes a character count disagree with a
    /// cell count anyway. Joining pairs needs neither fact.
    ///
    /// **What it lets in, stated because it only ever ADDS matches.** Two rows
    /// that merely happen to sit next to each other — one ending in a digit,
    /// the next beginning ` MCP` — read as a wrap. That shape is narrow, and
    /// the word rule still applies to whatever follows, so the surviving case
    /// is a label-shaped count split across two unrelated rows. It is the same
    /// residual class the design note already carries for `Loaded 3 MCP`, and
    /// it is bounded the same way: a false marker can only ever release a paste
    /// the base painted-and-quiet test had already approved.
    ///
    /// Only pairs, never longer runs: a footer segment that wrapped across
    /// three rows would have to be under about six columns wide to split a
    /// four-character label twice.
    fn matches_row_pairs(self, screen: &str) -> bool {
        let mut rows = screen.lines();
        let Some(mut prev) = rows.next() else { return false };
        for row in rows {
            // Only pairs that could possibly gain an adjacency are built, so an
            // ordinary screen allocates nothing.
            if prev.ends_with(|c: char| c.is_ascii_digit()) {
                let mut joined = String::with_capacity(prev.len() + row.len());
                joined.push_str(prev);
                joined.push_str(row);
                if self.matches_flat(&joined) {
                    return true;
                }
            }
            prev = row;
        }
        false
    }
}

/// Does `rest` — whatever follows a matched marker literal — begin a WORD
/// rather than end a label? (#1591 review N3.)
///
/// Spaces are skipped first, so `2 MCP /status` and `2 MCP` at a row's end
/// both read as labels. A newline is not a letter, so the common case — the
/// count sitting at the end of its own rendered row — needs no special case.
///
/// **Either case**, which is the half that earns its keep. Lowercase alone
/// rejects the boot-line shape (`1 MCP server connecting...`) and accepts
/// opencode's own `/status` dialog, which renders `{...length} MCP Servers`
/// from the CONFIGURED count — a label-shaped string carrying a number that
/// means something else entirely, on a screen a human can summon at any time.
/// Rejecting any following letter covers both.
///
/// Deliberately ASCII-only and deliberately crude: this is a REFUSAL
/// heuristic, and every reading it gets wrong costs the ceiling's wait rather
/// than a released paste.
fn followed_by_a_word(rest: &str) -> bool {
    rest.trim_start_matches(' ').chars().next().is_some_and(|c| c.is_ascii_alphabetic())
}

/// What loomux can actually make one agent CLI do — **the per-CLI capability
/// record** (#267 stage 2).
///
/// This exists because "loomux can spawn this CLI into a group" and "this CLI
/// can host every capability class" turned out to be two different questions,
/// and conflating them was already a latent panic: `solo_prepare` derived
/// `has_seam` straight from [`SUPPORTED_CLIS`] and then matched the per-CLI MCP
/// *flag string* with an `unreachable!()` arm, so the first CLI whose MCP config
/// is not argv-deliverable would have crashed a solo launch on the day it was
/// added. PR #323 named that gap when Ante hit it ("decouple 'is a legitimate
/// group-spawn CLI' from 'has an MCP flag seam'"); gemini is the CLI that makes
/// it real, and this table is that decoupling.
///
/// **Data, not special-cases** (CLAUDE.md constraint 8). A capability difference
/// between vendors is a fact about the vendor, so it is written down once, here,
/// and consulted — never re-derived as an `if cli == "..."` at a call site that
/// then silently disagrees with another.
///
/// Every field is a docs-verified claim about a specific CLI; see each row.
#[derive(Clone, Copy, Debug)]
pub struct CliCaps {
    /// Slash command loomux may paste to request compaction.
    pub compact_command: Option<&'static str>,
    /// Whether the CLI may compact its own context automatically.
    pub self_compacts: bool,
    /// Explanation when a compaction capability is unknown; empty otherwise.
    pub compact_note: &'static str,
    /// Artifact that supplies pane context state in a future slice.
    pub context_reader: ContextReader,
    /// The CLI's program name, as a block's `cli:` spells it.
    pub cli: &'static str,
    /// loomux has a group-spawn adapter for it (`build_agent_command` /
    /// `build_agent_argv` / `write_mcp_config`) — i.e. it is in
    /// [`SUPPORTED_CLIS`].
    pub orchestration: bool,
    /// The CLI runs only as a Solo agent pane (#3939). It may host
    /// [`Role::Solo`] and no other class, it may not join a channel, and no
    /// spawn, fork or promotion may take it as a pane subagent.
    ///
    /// Read through [`cli_pane_only`] and [`cli_can_host`]. Each gate that
    /// reads it reports [`pane_only_refusal`]. A prompt or a fork naming an
    /// agy pane does not read it: `send_prompt` and `fork_session` name only
    /// the caller's own group, and refuse that pane as they refuse any other.
    pub pane_only: bool,
    /// Its per-agent MCP config can be delivered **entirely on argv**
    /// (claude's `--mcp-config`, copilot's `--additional-mcp-config`).
    ///
    /// False does not mean "no MCP": gemini's server is declared in a
    /// generated settings file pointed at by an environment variable
    /// (`GEMINI_CLI_SYSTEM_SETTINGS_PATH`), which a *group* spawn can set on
    /// the pane and a solo launch — which only appends a flag string to a
    /// command line the human owns — cannot. So this is the predicate
    /// `solo_prepare` needs, and it is NOT the same question as
    /// [`Self::orchestration`].
    pub mcp_argv_seam: bool,
    /// loomux hands this CLI the session id it minted, on the launch line,
    /// **before** the pane boots — rather than discovering afterwards which id
    /// the CLI chose for itself.
    ///
    /// True for claude (`--session-id <uuid>` on a fresh spawn, `--resume
    /// <id>` on a rejoin) and for pi (`--session-id <id>`, whose documented
    /// behaviour is "use exact project session ID, creating it if missing" —
    /// one flag for both directions). False for copilot, gemini and opencode,
    /// each of which mints its own id somewhere inside boot.
    ///
    /// **Why this is a row rather than an `if` at the two mint sites.** The
    /// premise had been re-derived as `cli == "claude"` at `spawn_agent_ex`
    /// and at the orchestrator's own spawn, and asked a THIRD time by name
    /// inside `capture_session_baseline` — which is the "re-derived at a call
    /// site that then silently disagrees" failure this whole table exists to
    /// end. The two facts are one fact: a CLI that is handed its id has
    /// nothing to learn from a store, so a preminting CLI takes no session
    /// baseline, and both consult this field instead of naming a CLI.
    pub premints_session_id: bool,
    /// The deepest [`Containment`] tier loomux can actually *enforce* on this
    /// CLI at spawn. A class whose [`Role::containment`] sits above this may
    /// not run on it — see [`cli_can_host`].
    ///
    /// This is the field that keeps the #462 reviewer guarantee honest across
    /// vendors: containment is a property of the CLI's own permission engine,
    /// and a CLI that cannot express "deny the editing tools, keep the shell"
    /// cannot host a reviewer no matter how good its model is.
    pub max_containment: Containment,
    /// Why this CLI is limited to [`Self::max_containment`] — quoted into the
    /// refusal so a rejected workflow says what is actually missing instead of
    /// "unsupported".
    pub containment_note: &'static str,
    /// The thinking-effort levels loomux can actually **set** on this CLI at
    /// spawn — a subset of [`EFFORT_LEVELS`], or empty for a CLI with no
    /// loomux-usable seam (#687).
    ///
    /// Empty is a claim, not an omission, and it is why the note below is not
    /// optional: a knob loomux cannot deliver renders **disabled with a
    /// reason** in the launcher and is a **parse error** in a workflow file —
    /// never silently ignored, which is the failure mode where a human sets a
    /// thinking level and quietly does not get one.
    pub effort_levels: &'static [&'static str],
    /// How this CLI's effort level is (or is not) reachable — the launcher's
    /// hint text and the parse error's reason. Always non-empty; pinned by
    /// `every_cli_row_explains_both_knobs`.
    pub effort_note: &'static str,
    /// The context-window variants loomux can set on this CLI — a subset of
    /// [`CONTEXT_VARIANTS`], or empty. Same "empty is a claim" rule as
    /// [`Self::effort_levels`].
    pub context_variants: &'static [&'static str],
    /// How this CLI's context window is (or is not) reachable. Always
    /// non-empty.
    pub context_note: &'static str,
    /// A shape this CLI's output takes once it can actually accept typed
    /// input, required IN ADDITION to the generic painted-and-quiet boot gate
    /// before loomux pastes a kickoff into a freshly spawned pane (#1591).
    /// `None` — every row but opencode's — leaves that pane's gate exactly
    /// what it was.
    ///
    /// **Why a marker at all.** The generic gate waits for the pane to have
    /// painted (`READY_MIN_OUTPUT`) and then gone quiet (`READY_QUIET`),
    /// which is a proxy for "the CLI has attached its stdin reader". The
    /// proxy holds for a CLI that paints once it is up, and fails for one
    /// that paints its whole UI first and finishes coming up afterwards —
    /// the paste then lands in a startup buffer, and the human sees an idle
    /// agent with an empty box.
    ///
    /// **The bound, and which way it fails.** A marker only ever WITHHOLDS a
    /// paste, and only until `READY_MAX_WAIT`; the ceiling is untouched, so a
    /// CLI that changes its footer costs the ceiling's wait and is then pasted
    /// into exactly as it is today (audited as `TimedOut`, never silently).
    /// It cannot lose a delivery, and it cannot make one wait longer than the
    /// pre-#1591 worst case.
    pub ready_marker: Option<ReadyMarker>,
    /// The structured harness this CLI can be DRIVEN through — the `driver:
    /// structured` block key's gate (#2850), and the structured-track sibling
    /// of [`Self::effort_levels`] and [`Self::context_variants`]: a
    /// capability a block may ask for only if its CLI's row says the CLI has
    /// it, so the question is answered from the table and never re-derived as
    /// an `if cli == ...` at a parse or spawn site.
    ///
    /// `None` does not mean "this CLI has no structured surface ever": it
    /// means loomux cannot drive this CLI over one YET. pi's row carries
    /// [`crate::harness::Harness::Pi`] (#2850 S3a — the RPC adapter, S1b);
    /// claude's decoder exists ([`crate::harness::Harness::Claude`]) but its
    /// spawn-path wiring is #84's R2,
    /// so its row stays `None` until that lands — a structured claude block
    /// refused at parse time is honest, where an accepted one that spawned a
    /// PTY anyway would lie.
    pub structured_driver: Option<crate::harness::Harness>,
    /// How loomux forks a session on this CLI (#3318) — see [`ForkSeam`].
    ///
    /// [`ForkSeam::None`] is a CLAIM, the same way an empty
    /// [`Self::effort_levels`] is: it says loomux will refuse a fork on this
    /// CLI and why, rather than leaving a gesture that quietly does nothing.
    pub fork: ForkSeam,
    /// The row a typed slash command opens in this CLI's command menu, as the
    /// menu's footer paints it, or `None` when the CLI has no such menu. A typed
    /// command's pre-Enter question check releases this one row, and only this
    /// one. See `screen::prompt_wait_match_with_palette` (#3930).
    pub command_palette_footer: Option<&'static str>,
    /// The provider prompt-cache TTL (minutes) loomux assumes for this CLI
    /// when a block does not declare `cache_ttl_minutes:` (#3407) AND nothing
    /// was read off the session's own cache writes (#3831) — the last rung of
    /// [`crate::cacheage::resolve_ttl`], and the input
    /// to the pane's hot/cooling/cold chip and the orchestrator's
    /// idle-compact backstop ([`crate::cacheage`]).
    ///
    /// **The conservative value, deliberately.** A TTL is how long the
    /// provider keeps a prefix after the last request that read or wrote it;
    /// guessing it LONGER than the account really gets makes the chip say
    /// "hot" over a cache that is gone, which is the one wrong answer this
    /// indicator exists to prevent. So a CLI whose provider documents several
    /// lifetimes takes the shortest, and an account on a longer one says so
    /// on its block. `None` is a claim too: a CLI that routes to several
    /// providers has no single TTL, and the chip shows age without a state.
    pub cache_ttl_minutes: Option<u32>,
}

/// How (or whether) loomux can ask this CLI to **fork** an existing session —
/// open a second session that starts as a copy of the first's conversation,
/// leaving the original untouched (#3318).
///
/// Data, not a branch, for CLAUDE.md constraint 8's reason: "does this vendor
/// have a fork, and what is it spelled" is a fact about the vendor, so it is
/// written down once here and consulted, never re-derived as an
/// `if cli == "..."` at a spawn site.
///
/// **Five variants, because the five vendors that can fork spell it four
/// different ways** (#3318 F2, #3898 for the fourth). Each spelling is a fact
/// read off the vendor at the version loomux pins — `docs/design/session-fork.md`
/// carries the citation per row — and each row is exercised by a test that
/// pins the fork line against the same CLI's resume line, token for token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForkSeam {
    /// The resume line plus one flag that takes no value: loomux builds the
    /// CLI's ordinary "continue this session" invocation and adds this token.
    ///
    /// claude's `--fork-session` — "When resuming, create a new session ID
    /// instead of reusing the original"
    /// ([CLI reference](https://code.claude.com/docs/en/cli-reference), per the
    /// `agent-cli-reference` skill) — and opencode's `--fork`, "Fork the
    /// session when continuing (use with `--continue` or `--session`)".
    ///
    /// `premints_child` answers "does the line also NAME the child's id?".
    /// claude's answer is live check L1 (`CLAUDE_FORK_PREMINTS_CHILD_ID`);
    /// opencode's is no, because opencode has no flag that pre-assigns an id at
    /// all — its fork is learned by the same store watcher a fresh opencode
    /// pane's session is.
    Flag { flag: &'static str, premints_child: bool },
    /// The resume SUBCOMMAND's word replaced by this one, in the same slot:
    /// codex's `codex [OPTIONS] fork <SESSION_ID>` beside `codex [OPTIONS]
    /// resume <SESSION_ID>`. Never pre-mints (codex has no flag that names a
    /// thread id up front — see `premints_session_id` on its row), so the
    /// child is learned by the codex store watcher, unchanged.
    Subcommand(&'static str),
    /// A flag that takes the PARENT as its value, composed with the CLI's own
    /// open-or-create id flag naming the CHILD: pi's
    /// `--session-id <child> --fork <parent>`. The child's id is always
    /// pre-minted — that composition is the whole point of this variant, and
    /// it is measured on the installed pi rather than assumed (see pi's row).
    ParentFlag(&'static str),
    /// No argv fork at all — the fork is an INTERACTIVE command, which moves
    /// the pane that types it into the new session (#3898). copilot's
    /// `/fork [NAME]`: "Fork the current session into a new session, optionally
    /// with a name. Usable while the agent is running—the source session keeps
    /// working in the background"
    /// ([command reference](https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference),
    /// checked 2026-11-17).
    ///
    /// So loomux never types it into the SOURCE pane, which would invert the
    /// roster. It opens a NEW pane on the CLI's ordinary resume of the parent
    /// and delivers this command into THAT pane, naming the child with a
    /// one-token marker it then learns the child's id by. Only a Solo pane can
    /// take that route: a delegate fork is refused
    /// ([`fork_delegate_refusal`]), and the line builders never see this
    /// variant as a fork line. Never pre-mints — the vendor names the child.
    Slash(&'static str),
    /// A typed command that takes no name (#3919): agy's `/fork`. The command
    /// is typed bare into the new Solo pane, so no marker is typed, and the
    /// child will be learned by other means: the follow-up PR reads it from the
    /// pane's hook file (decision D5).
    SlashBare(&'static str),
    /// loomux cannot fork this CLI from argv. The note says *why*, and is
    /// quoted into the refusal so a rejected gesture names what is missing
    /// rather than saying "unsupported".
    None(&'static str),
}

impl ForkSeam {
    /// The vendor's fork token, or `None` for a CLI loomux cannot fork. For
    /// [`ForkSeam::Subcommand`] this is the subcommand WORD, not a flag; for
    /// [`ForkSeam::Slash`] it is the interactive command, which is typed into a
    /// pane and never appears on a launch line.
    pub fn token(&self) -> Option<&'static str> {
        match self {
            ForkSeam::Flag { flag, .. } => Some(flag),
            ForkSeam::Subcommand(word) => Some(word),
            ForkSeam::ParentFlag(flag) => Some(flag),
            ForkSeam::Slash(command) => Some(command),
            ForkSeam::SlashBare(command) => Some(command),
            ForkSeam::None(_) => None,
        }
    }

    /// Whether a fork line names the CHILD's session id up front. `false` for
    /// every variant whose child is learned after boot, and for `None`, which
    /// never builds a fork line at all.
    pub fn premints_child(&self) -> bool {
        match self {
            ForkSeam::Flag { premints_child, .. } => *premints_child,
            ForkSeam::ParentFlag(_) => true,
            ForkSeam::Subcommand(_) | ForkSeam::Slash(_) | ForkSeam::SlashBare(_) | ForkSeam::None(_) => false,
        }
    }
}

/// **Does `--session-id <new> --resume <old> --fork-session` mint the claude
/// child as `<new>`?** — live check L1 on #3318, and the one fact about a
/// claude fork the vendor's reference does not settle.
///
/// `--session-id` is documented as pre-assigning an id and `--fork-session` as
/// creating "a new session ID instead of reusing the original"
/// ([CLI reference](https://code.claude.com/docs/en/cli-reference), checked
/// 2026-09-21); whether the two COMPOSE — whether the "new" id is the one
/// loomux named — is documented nowhere, and CLAUDE.md constraint 3 forbids
/// loomux spawning a real claude to find out. So this is a stated assumption,
/// not a measurement, and **the human confirms or flips it**.
///
/// **Every reader selects its arm from this constant**, rather than from what
/// a caller happened to pass — which is what makes the flip below a real
/// one-line edit instead of a documented intention. claude's row carries it as
/// its seam's `premints_child`, which `build_agent_command_ex` and
/// `build_agent_argv_ex` (`src-tauri`) read inside their claude fork arm and
/// which `fork_agent` reads to decide whether to mint the child an id (#3318
/// F2); `src/panerestore.ts`'s `agentForkCommand` reads its mirror.
///
/// `true` (shipped default) selects the PRE-MINT line, which keeps the exact-id
/// property every claude pane already has: the child's id is known before it
/// boots, so nothing has to be learned and the one-shot record is exact.
/// `false` selects the LEARNED line (`--resume <parent> --fork-session`, no
/// `--session-id`), which is correct under either answer and costs the child's
/// identity: claude takes no session baseline, so nothing learns that id. F2
/// did not add one, because the human ran F1 and kept this arm; the learned arm
/// is a fallback that is built and pinned, not the one that ships.
///
/// If L1 turns out FALSE and this is still `true`, the failure is bounded and
/// visible rather than silent-and-wrong: the pane really is a fork of the right
/// parent (that half is documented), and only its RECORDED id is another
/// session's — so a later restart resumes the parent's fork-point rather than
/// the child, and the pane's own work since is not reachable from loomux.
/// Flipping this to `false` degrades those panes to unrecorded instead.
///
/// The frontend mirrors this one bit as `FORK_PREMINTS_CHILD_ID`
/// (`src/panerestore.ts`), because the F1 gesture builds its line there; the
/// two are pinned equal by a source-reading test (`test/panerestore.test.ts`)
/// so the answer cannot be flipped on one side alone.
pub const CLAUDE_FORK_PREMINTS_CHILD_ID: bool = true;

/// Why this CLI's session cannot be forked, or `None` when it can (#3318).
///
/// The one predicate a fork gesture asks. An **unknown** CLI is refused too
/// (with its own wording) rather than falling through to claude's arm: the
/// conservative side here is "do nothing", because a fork that silently did
/// not fork would hand the human a second pane sharing ONE session id with the
/// first — which claude's own docs describe as interleaving two conversations
/// into one transcript, i.e. corruption, not a no-op.
pub fn fork_refusal(cli: &str) -> Option<String> {
    match cli_caps(cli) {
        Some(caps) => match caps.fork {
            ForkSeam::None(note) => Some(format!("loomux cannot fork a {cli} session: {note}")),
            ForkSeam::Flag { .. }
            | ForkSeam::Subcommand(_)
            | ForkSeam::ParentFlag(_)
            | ForkSeam::Slash(_)
            | ForkSeam::SlashBare(_) => None,
        },
        None => Some(format!(
            "loomux cannot fork a {cli} session: loomux has no capability record for {cli} at all, \
             so it has no fork spelling to use"
        )),
    }
}

/// Why a DELEGATE of this CLI cannot be forked, or `None` when it can (#3898).
///
/// [`fork_refusal`] plus one more refusal: a [`ForkSeam::Slash`] fork. That
/// route is a pane that resumes the parent and is then TYPED the fork command,
/// and two of its facts are unsettled for a delegate, whose fork opens in a
/// NEW worktree:
///
/// - copilot's reference names `--resume` among the things that set "the
///   session working directory (the `--resume`, `--worktree`, or `-C`
///   directory)", so a resumed parent may run in the PARENT's checkout — two
///   agents in one checkout is the conflict #338/#359 forbids, and the session
///   watcher's cwd match would no longer find the child;
/// - a delegate's first deliveries are the autopilot consent and the fork
///   turn, and their order around a typed `/fork` is unverified.
///
/// The Solo pane menu and a lead's self-fork ask [`fork_refusal`] instead,
/// because their fork opens in the SOURCE's own directory, where neither
/// question arises. `fork_agent` and the line builders ask this one.
pub fn fork_delegate_refusal(cli: &str) -> Option<String> {
    if let Some(refusal) = fork_refusal(cli) {
        return Some(refusal);
    }
    match cli_caps(cli).map(|c| c.fork) {
        Some(ForkSeam::SlashBare(_)) => Some(format!(
            "loomux does not fork a {cli} delegate: {cli} runs as a Solo pane only (#3939)"
        )),
        Some(ForkSeam::Slash(command)) => Some(format!(
            "loomux cannot fork a {cli} delegate: {cli}'s fork is the interactive {command}, which \
             loomux types into a new pane resuming the parent — and a delegate fork opens in a new \
             worktree, where {cli}'s reference does not say whether a resumed session keeps the \
             launch directory or returns to the parent's (it lists --resume among the things that \
             set the session working directory). Fork the pane from its own menu into a Solo \
             pane, or spawn a fresh agent and brief it (#3898)."
        )),
        _ => None,
    }
}

/// The closed vocabulary of a block's `effort:` (#687) — the thinking level.
///
/// This is loomux's vocabulary, not one CLI's: a value outside it is a parse
/// error whatever the CLI, and a value inside it is still refused on a CLI
/// whose [`CliCaps::effort_levels`] omits it. `ultracode` is deliberately
/// absent — it is a Claude Code orchestration mode, not a model effort level.
pub const EFFORT_LEVELS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// The closed vocabulary of a block's `context:` (#687) — the context-window
/// variant. One entry today; the shape is a value set, not a boolean, so a
/// future tier is a row here rather than a new key.
pub const CONTEXT_VARIANTS: &[&str] = &["1m"];

/// The capability table. Rows exist for CLIs loomux does **not** spawn too:
/// a CLI that was evaluated and rejected is a finding worth keeping, and an
/// absent row is indistinguishable from an oversight.
///
/// Sources (fetched reference docs, per the `agent-cli-reference` skill —
/// verified 2026-08-01):
///
/// - **claude** — [CLI reference](https://code.claude.com/docs/en/cli-reference)
///   (`--mcp-config`, `--strict-mcp-config`, `--disallowedTools`); the deny
///   list is what `CLAUDE_EDIT_DENY_TOOLS` rests on.
/// - **copilot** — [CLI configuration guide](https://docs.github.com/en/copilot/how-tos/copilot-cli/set-up-copilot-cli/configure-copilot-cli)
///   (`--additional-mcp-config`, `--deny-tool`); see
///   `KNOWN_COPILOT_DENY_CATEGORIES`.
/// - **gemini** — MCP servers are a `settings.json` key with no CLI-flag
///   equivalent ([configuration reference](https://github.com/google-gemini/gemini-cli/blob/main/docs/reference/configuration.md)),
///   hence `mcp_argv_seam: false`; containment comes from the
///   [policy engine](https://github.com/google-gemini/gemini-cli/blob/main/docs/reference/policy-engine.md)
///   `deny` decision plus `tools.exclude`, both of which can name
///   `write_file`/`replace` while leaving `run_shell_command` — see
///   `GEMINI_EDIT_DENY_TOOLS`.
/// - **pi** — its load-bearing facts are read off the vendor's own source and
///   docs at the version pin recorded in `docs/design/pi.md` (`pi` 0.84.4, and
///   the community `pi-mcp-adapter` extension separately pinned there),
///   because the published docs do not cover all of them: `--session-id` is
///   in the CLI's argument parser and its help text but not in
///   `docs/sessions.md`, while `--exclude-tools`, `--thinking` and the
///   design principle "It intentionally does not include built-in MCP,
///   sub-agents, permission popups, plan mode…" are documented. The same
///   labelled-observation rule `docs/design/opencode.md` states applies: a
///   source-read fact is an observation against a pin, not a contract.
/// - **codex** — spawnable since #2515 C1, and still **rejected as a reviewer
///   or planner host**. Those are two separate findings and only the first of
///   them changed: #267 stage 2 read the ceiling correctly and then concluded
///   from it that loomux would never spawn codex at all, which does not follow
///   — `Containment::None` is the ceiling every *worker* and *orchestrator*
///   block already runs at.
///
///   The ceiling stands, re-verified at the pin recorded in
///   `docs/design/codex.md`. codex's only containment axis is `sandbox_mode`
///   (`read-only | workspace-write | danger-full-access`,
///   [config reference](https://developers.openai.com/codex/config-reference)),
///   and its `tools` section exposes only `view_image` / `web_search` — there
///   is no way to deny the editing tool by name. `read-only` is not the
///   reviewer's tier either: per the
///   [permissions docs](https://developers.openai.com/codex/permissions), in
///   read-only mode Codex "can read files and answer questions, but requires
///   approval to make edits, **run commands, or access network**" — which
///   removes the tests and the `gh` a reviewer's job is made of. The
///   rules engine (`prefix_rule(… decision="forbidden")`) *is* the missing
///   git-mutation deny, but rules load only from `CODEX_HOME/rules/*.rules`
///   and a project's `.codex/rules/` — neither of which is per-agent, so
///   loomux cannot give one pane a rule set and its neighbour another. That
///   leaves `workspace-write`, i.e. no containment at all, so the ceiling is
///   [`Containment::None`] and a reviewer, planner or MANAGER block is refused
///   by [`cli_can_host`] at parse time. Three classes, not the two #2515 D1
///   named: `Role::Manager` is `NoEdits` too (#1161 — a manager must read the
///   codebase and must not write it), and it is refused by the same one
///   comparison rather than by a rule anyone had to remember.
///
///   Everything loomux configures on codex rides ONE generated profile file
///   selected by `-p/--profile` — trust, approval policy, sandbox mode,
///   network access, the MCP server, the role contract and the effort knob.
///   `docs/design/codex.md` carries every key and why it is there; the two
///   facts this row rests on are that `-p` names a file in `CODEX_HOME`
///   (so the config is argv-*selectable* even though it is not argv-*carried*
///   — that is what [`Self::mcp_argv_seam`] asks) and that codex exposes no
///   public pre-mint session flag (`resume_session_id` is `#[clap(skip)]`,
///   "not exposed as a public flag"), so [`Self::premints_session_id`] is
///   false and codex takes copilot's store-watcher shape.
///
/// The `effort_*` / `context_*` fields (#687) are docs-verified the same way
/// (checked 2026-08-02):
///
/// - **claude** — `--effort <level>` is in the
///   [CLI reference](https://code.claude.com/docs/en/cli-reference); per
///   [model config](https://code.claude.com/docs/en/model-config) §Adjust
///   effort level, a model that does not support a level falls back to the
///   highest one it supports at or below it, so any of the five is safe to
///   emit. §Extended context documents the **`[1m]` model-alias suffix**
///   (`sonnet[1m]`, `claude-opus-4-8[1m]`) — there is no separate flag.
/// - **copilot** — the
///   [CLI programmatic reference](https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-programmatic-reference)
///   documents `effortLevel` in `~/.copilot/settings.json` and **no** flag or
///   environment variable for it, and the
///   [command reference](https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference)
///   puts the context window behind the interactive `/context` control.
/// - **gemini** — thinking level is
///   `modelConfigs.aliases.<alias>.thinkingConfig` in settings
///   ([configuration reference](https://geminicli.com/docs/reference/configuration/));
///   loomux already generates gemini's settings file, so the seam exists, but
///   the schema needs a live verification loomux's own agents may not perform
///   (CLAUDE.md constraint 3), so it stays unwired and the row says so.
/// - **opencode** — its knobs are read from the CLI's own source at the
///   version pin recorded in `docs/design/opencode.md`, because the published
///   docs describe reasoning effort only as per-model provider config. There
///   IS a session-scoped variant flag, but only on `opencode run`
///   (`--variant`, "model variant (provider-specific reasoning effort, e.g.,
///   high, max, minimal)"), and loomux spawns the TUI, whose option table has
///   no `variant`. The reachable seam on the TUI path is per-agent
///   `agent.<name>.variant` in the config document loomux already generates —
///   real, but its per-model vocabulary is provider-specific and unverified
///   against a live run, so the row stays empty and says exactly that rather
///   than claiming a level loomux might not be able to deliver.
pub const CLI_CAPS: &[CliCaps] = &[
    CliCaps {
        cli: "claude",
        compact_command: Some("/compact"),
        self_compacts: true,
        compact_note: "",
        context_reader: ContextReader::ClaudeStatusline,
        orchestration: true,
        pane_only: false,
        mcp_argv_seam: true,
        premints_session_id: true,
        max_containment: Containment::ReadOnly,
        containment_note: "--disallowedTools denies tools by name and beats both the permission mode and the allow list",
        effort_levels: EFFORT_LEVELS,
        effort_note: "--effort <level> is a session-scoped flag; a model that lacks a level falls back to the highest one it supports at or below it",
        context_variants: CONTEXT_VARIANTS,
        context_note: "the [1m] model-alias suffix (sonnet[1m]) — access is plan- and credit-gated, so a tier the account cannot serve fails at the CLI, visibly in the pane",
        // Claude Code's box is live from its first paint; the generic
        // painted-and-quiet gate has never mis-scored it (#1591).
        ready_marker: None,
        // The stream-json decoder exists (harness::claude), but nothing drives
        // a pane through it yet — the spawn-path wiring is #84's R2. Flipping
        // this row is R2's change to make, with its own tests.
        structured_driver: None,
        // Claude Code's native fork (#3318 F1): `--fork-session` — "When
        // resuming, create a new session ID instead of reusing the original"
        // (CLI reference, checked 2026-09-21 per the `agent-cli-reference`
        // skill). It rides the resume line loomux already builds, so a fork is
        // that line plus one token — see `build_agent_command_ex`'s claude
        // arm. Whether the child is ALSO pre-minted is live check L1, and the
        // constant is the one place that answer is written.
        // Anthropic's prompt-caching docs (checked 2026-09-23): "By default, the
        // cache has a 5-minute lifetime", measured "from the start of the request
        // that writes or reads the cache entry", with a paid 1-hour option. Five is
        // the conservative default; a block on the 1-hour TTL declares
        // `cache_ttl_minutes: 60` (#3407), and a session seen writing to the
        // 1-hour cache is read as 60 without it (#3831).
        cache_ttl_minutes: Some(5),
        command_palette_footer: None,
        fork: ForkSeam::Flag {
            flag: "--fork-session",
            premints_child: CLAUDE_FORK_PREMINTS_CHILD_ID,
        },
    },
    CliCaps {
        cli: "copilot",
        compact_command: Some("/compact"),
        self_compacts: true,
        compact_note: "",
        context_reader: ContextReader::None,
        orchestration: true,
        pane_only: false,
        mcp_argv_seam: true,
        premints_session_id: false,
        max_containment: Containment::ReadOnly,
        containment_note: "--deny-tool denies the write category and shell prefixes, and deny beats --allow-all-tools",
        effort_levels: &[],
        effort_note: "copilot reads effortLevel from ~/.copilot/settings.json — its programmatic reference documents no flag and no environment variable, and loomux never writes a user's global settings file",
        context_variants: &[],
        context_note: "copilot's context window is an interactive-only control (/context) with no argv or settings equivalent",
        // Copilot's own delivery quirk is focus-gated KEYS, not a late input
        // loop — closed by the focus-in prefix on the submit bytes (#98), not
        // by waiting longer (#1591).
        ready_marker: None,
        // No structured surface loomux can drive; R4's ACP adapter is where
        // one would come from.
        structured_driver: None,
        // No argv fork exists to call (the option table has none, command
        // reference checked 2026-11-17). copilot's fork is the INTERACTIVE
        // `/fork [NAME]`, which the reference documents as moving the pane
        // that types it into the new session while "the source session keeps
        // working in the background" — so typed into the source pane it would
        // invert the roster. loomux types it into a NEW pane resuming the
        // parent instead (#3898; `ForkSeam::Slash`), Solo only. Live check L4
        // (#3318 F4) is the human's.
        // Copilot routes to several providers, each with its own cache rule,
        // so there is no single TTL to assume (#3407).
        cache_ttl_minutes: None,
        command_palette_footer: None,
        fork: ForkSeam::Slash("/fork"),
    },
    CliCaps {
        cli: "gemini",
        compact_command: None,
        self_compacts: false,
        compact_note: "Gemini compaction command and automatic-compaction behavior are not established by the S0 references.",
        context_reader: ContextReader::None,
        orchestration: true,
        pane_only: false,
        mcp_argv_seam: false,
        premints_session_id: false,
        max_containment: Containment::ReadOnly,
        containment_note: "policy-engine deny rules and tools.exclude both name built-in tools (write_file/replace) and shell command prefixes, and both outrank --approval-mode yolo",
        effort_levels: &[],
        effort_note: "gemini's thinking level is a settings-file key (modelConfigs.aliases.<alias>.thinkingConfig) — the generated-settings seam exists, but the schema is unverified against a live run, so loomux does not write it yet",
        context_variants: &[],
        context_note: "gemini's context window is model-determined; its compression knobs (model.compressionThreshold) are compaction, not window size",
        // No mis-scored delivery observed on gemini, and no marker was
        // adopted speculatively: a row gets one when a pane on it is caught
        // painted-but-not-listening (#1591).
        ready_marker: None,
        // Deliberately absent, not forgotten: gemini has no structured output
        // surface to drive, and stays PTY-only (the Harness enum's own doc
        // names it).
        structured_driver: None,
        // Documented NOT to exist, which is a stronger statement than
        // silence: gemini's command reference lists `/chat save|resume|list|
        // delete|share` and `/resume`, and no fork of any kind (checked
        // 2026-09-21).
        // Gemini's implicit caching documents no fixed lifetime loomux could
        // honestly assume (#3407).
        cache_ttl_minutes: None,
        command_palette_footer: None,
        fork: ForkSeam::None(
            "gemini has no fork: its command reference documents /chat checkpoints and /resume only",
        ),
    },
    CliCaps {
        cli: "opencode",
        compact_command: Some("/compact"),
        self_compacts: true,
        compact_note: "",
        context_reader: ContextReader::OpencodeDb,
        orchestration: true,
        pane_only: false,
        // Its MCP server is a config-document key with no CLI-flag equivalent,
        // and the document is delivered by an environment variable a *group*
        // spawn can set on the pane while a solo launch — which only appends a
        // flag string to a command line the human owns — cannot. Same shape as
        // gemini, so solo opencode panes stay delivery-only (#288).
        mcp_argv_seam: false,
        premints_session_id: false,
        max_containment: Containment::ReadOnly,
        containment_note: "permission rules deny by key: `edit` is the key every file-modifying tool asks under, `bash` narrows by command pattern, and a deny is refused before any prompt — so deny outranks --auto",
        effort_levels: &[],
        effort_note: "opencode's reasoning effort is a model VARIANT: a session flag on `opencode run` (--variant) but absent from the TUI loomux spawns, and settable per-agent in loomux's generated config (agent.<name>.variant, observed values minimal|high|max) — the seam exists, but the per-model vocabulary is provider-specific and unverified against a live run, so loomux does not write it yet",
        context_variants: &[],
        context_note: "opencode's context window is model-determined; no session-scoped variant switch is documented or present in the TUI's options",
        // #1591: opencode's TUI paints its banner and input box (far past
        // `READY_MIN_OUTPUT`) and goes quiet while its MCP status is still
        // being fetched, so the generic gate calls it ready before it is
        // reading — observed on five deliveries in one session.
        //
        // The marker is the home footer's MCP segment, `⊙ 2 MCP /status`.
        // Read off the vendor's source rather than inferred from the
        // observation (`anomalyco/opencode`, tag v1.18.25 =
        // cb7d8b2f5e44876ef98b661dc10590c915af3a9f):
        // `packages/tui/src/feature-plugins/home/footer.tsx` renders
        // `{count()} MCP`, and `packages/tui/src/context/sync.tsx` initialises
        // `mcp: {}` and fills it from `sdk.client.mcp.status()` in the
        // NON-BLOCKING tail of `bootstrap()` — after `store.status` has left
        // `"loading"`, which is the same `ready()` the prompt box renders
        // under. So the segment cannot precede the input box. See
        // `docs/design/opencode.md`'s Readiness section for the premise, its
        // falsifier, and what a third-party footer plugin does to it.
        //
        // Matched as a SHAPE (a digit, then " MCP") rather than against a
        // number loomux could compute from its own config: the digit is the
        // CONNECTED count while the segment is gated on the CONFIGURED list
        // being non-empty, so `0 MCP` is a real and SETTLED rendering (the
        // `McpStatus` union has no "connecting" member) — and it is still
        // proof the handshake finished, which is the only thing this gate
        // needs to know.
        ready_marker: Some(ReadyMarker::CountThen(" MCP")),
        // No structured surface loomux can drive; R3 is where one would come
        // from.
        structured_driver: None,
        // #3318 F2: `--fork` — "Fork the session when continuing (use with
        // --continue or --session)" (opencode.ai/docs/cli) — composed with
        // the `--session <id>` line loomux already builds. Read at the pinned
        // tag (`v1.18.25`, which is also the installed build):
        // `cli/cmd/tui.ts` refuses `--fork` without `--continue`/`--session`,
        // and the TUI calls `session.fork({ sessionID })` once sync
        // completes. `Session.fork` (`session/session.ts`) creates the new
        // row through `createNext` with NO `parentID`, so a fork is a
        // top-level session the store watcher can see and the subagent
        // spend rollup (which follows `parent_id`) never folds into its
        // parent — live check L3 answered from source. Never pre-mints:
        // opencode has no flag that names an id up front.
        // Provider-agnostic: the TTL is whichever provider the session is
        // configured for, which loomux does not resolve (#3407).
        cache_ttl_minutes: None,
        command_palette_footer: None,
        fork: ForkSeam::Flag { flag: "--fork", premints_child: false },
    },
    CliCaps {
        cli: "pi",
        compact_command: Some("/compact"),
        self_compacts: true,
        compact_note: "",
        context_reader: ContextReader::PiSession,
        orchestration: true,
        pane_only: false,
        // pi itself ships no MCP at all ("It intentionally does not include
        // built-in MCP, sub-agents, permission popups, plan mode…"), and the
        // seam is the community `pi-mcp-adapter` extension the human installs:
        // it registers a real `--mcp-config <path>` CLI flag, and pi's own
        // parser files an unknown `--flag value` into `unknownFlags` rather
        // than erroring, so the flag reaches the adapter intact. That flag is
        // the whole seam, and a SOLO pi pane can therefore carry its channel
        // identity, which is what this field decides.
        //
        // **It is NOT claude's `--mcp-config … --strict-mcp-config` pair**, and
        // the difference is a fact about the adapter rather than a gap loomux
        // left. The adapter's exclusive mode DISCARDS this override — it reads
        // one fixed per-user file instead — so a per-agent config and
        // exclusivity cannot be had together, and loomux takes the per-agent
        // config. The consequence is that a pi pane also merges whatever the
        // repo's own `.mcp.json`/`.pi/mcp.json` declare; that residual is
        // measured (`pi_repo_mcp_exposure`) rather than claimed closed, and
        // `docs/design/pi.md` carries the two adapter lines that decide it.
        // Anyone tempted to "restore" `PI_MCP_CONFIG_MODE=exclusive` here
        // would point every pi pane at somebody else's config and silently
        // take its orrerix tools away — see `cli_extra_env`'s pi arm, which
        // states this at the site that would have to change.
        mcp_argv_seam: true,
        // `--session-id <id>` — "Use exact project session ID, creating it if
        // missing": ONE flag for a fresh spawn and for a rejoin, because it
        // opens the session file if it is there and creates it if it is not.
        // So loomux pre-mints a UUID exactly as it does for claude, and no
        // store watcher, baseline or contest refusal exists for pi at all.
        premints_session_id: true,
        // `--exclude-tools edit,write` denies the two editing built-ins by
        // name, and it is applied AFTER every allowlist — that is `NoEdits`,
        // and it is the ceiling: pi has no bash-pattern deny and no permission
        // prompts whatsoever, so there is no seam for `ReadOnly`'s denial of
        // the commit/push git subcommands to land on. A planner block is
        // refused on pi by `cli_can_host` for exactly that reason.
        max_containment: Containment::NoEdits,
        containment_note: "--exclude-tools denies built-in tools by name and is applied after every allowlist, which reaches NoEdits — but pi has no bash-command deny and no permission prompts at all, so a ReadOnly class's git-mutation denial has nowhere to be expressed",
        effort_levels: EFFORT_LEVELS,
        effort_note: "--thinking <level> is a session-scoped flag over off|minimal|low|medium|high|xhigh|max, a superset of loomux's five; a model that does not support a level has it clamped or hidden per that model's own thinking-level map",
        context_variants: &[],
        context_note: "pi's context window is model-determined — its --list-models table REPORTS a context column, and no flag, setting or session control selects a variant",
        // pi's interactive mode focuses the editor and starts the UI BEFORE it
        // initialises extensions ("Start the UI before initializing extensions
        // so session_start handlers can use interactive dialogs"), i.e. the
        // input box is live before the adapter has connected anything — the
        // opposite order from opencode's (#1591), and the reason the generic
        // painted-and-quiet gate is expected to hold. A row gets a marker when
        // a pane on it is caught painted-but-not-listening, never speculatively.
        ready_marker: None,
        // The RPC adapter (harness::pi, #2850 S1b) drives pi over `--mode
        // rpc` — strict JSONL with steer, follow-up queueing, usage and
        // extension-UI dialogs the PTY scrape cannot see. This row is what a
        // block's `driver: structured` is checked against.
        structured_driver: Some(crate::harness::Harness::Pi),
        // #3318 F2: `--fork <path|id>` — "Fork a session file or partial
        // session ID into a new session" (`docs/sessions.md`). Live check L2
        // (does it compose with the `--session-id` pre-mint?) answered from
        // the INSTALLED package, `@earendil-works/pi-coding-agent` 0.85.1,
        // `dist/main.js`: `validateForkFlags` refuses `--fork` beside
        // `--session`/`--continue`/`--resume`/`--no-session` and NOT beside
        // `--session-id`; `createSessionManager` then calls
        // `SessionManager.forkFrom(source, cwd, sessionDir, { id: sessionId })`,
        // which writes the child under exactly that id — and refuses up front
        // ("Session already exists with id …") if one already does. So a pi
        // fork is as exact as a pi resume and needs no watcher.
        // Provider-agnostic, for opencode's reason (#3407).
        cache_ttl_minutes: None,
        command_palette_footer: None,
        fork: ForkSeam::ParentFlag("--fork"),
    },
    CliCaps {
        cli: "codex",
        compact_command: Some("/compact"),
        self_compacts: true,
        compact_note: "",
        context_reader: ContextReader::CodexRollout,
        // #2515 C1. See the doc paragraph above for why this flipped while
        // `max_containment` did not.
        orchestration: true,
        pane_only: false,
        // TRUE by the letter of this field's own question, and the letter is
        // what matters: "can this CLI's MCP config be delivered as a flag
        // string appended to a command line the human owns?" codex's servers
        // are `[mcp_servers.*]` tables in a TOML file, so the config is not
        // argv-CARRIED — but `-p/--profile <name>` SELECTS which file is
        // layered on (`CODEX_HOME/<name>.config.toml`), and loomux writes that
        // file. So the identity does arrive on the command line, one
        // indirection further out, and a solo codex pane is a full channel
        // member rather than delivery-only. That is the same reading
        // `src/panerestore.ts`'s `SoloCli` took in C2.
        //
        // The indirection has a consequence the argv-carried CLIs do not have,
        // and `solo_prepare`'s codex arm is where it is paid: a solo launch
        // sets no pane ENVIRONMENT, so a solo pane's token cannot ride
        // `env_http_headers` the way a group pane's does. See
        // `write_codex_profile`.
        mcp_argv_seam: true,
        // No public pre-mint flag. The TUI `Cli` does carry a
        // `resume_session_id`, but it is `#[clap(skip)]` — "Internal … Set by
        // the top-level `codex resume {SESSION_ID}` wrapper; not exposed as a
        // public flag" — so there is nothing loomux can hand it up front, and
        // the id is learned from the rollout store afterwards
        // (`SessionBaseline::Codex`). copilot's shape, on codex's own facts.
        premints_session_id: false,
        max_containment: Containment::None,
        containment_note: "codex has no tool-level edit deny (its `tools` config covers only view_image/web_search); its sandbox_mode is all-or-nothing, and its read-only rung also blocks running commands and network access, so a contained agent could neither edit nor run the tests it exists to run; its rules engine can forbid a command prefix but loads only from CODEX_HOME/rules and the project's .codex/rules, neither of which is per-agent",
        // Every level loomux can ask for, and #2515's slice plan said the
        // opposite: it read codex's vocabulary as `minimal|low|medium|high|
        // xhigh` and concluded `max` was not deliverable. `ReasoningEffort`
        // at the pin has `"max" => Ok(Self::Max)` in its own `FromStr`, plus
        // `none`, `ultra`, `persistent` and a `Custom(String)` catch-all — so
        // codex's set is a strict SUPERSET of loomux's five, exactly as pi's
        // is. Correction recorded on #2515 with the blob citation.
        //
        // Delivered in the PROFILE (`model_reasoning_effort`), not on argv:
        // codex has no effort flag, and `-c` is refused for the reasons
        // `docs/design/codex.md` gives. Whether a given MODEL serves a level is
        // a separate, per-model fact codex advertises in its own catalog
        // (`supported_reasoning_efforts`) and loomux does not read — the same
        // position claude's row takes, and unverified against a live run.
        effort_levels: EFFORT_LEVELS,
        effort_note: "codex's reasoning effort is the `model_reasoning_effort` key, delivered in the profile file loomux generates and selects with -p; its own vocabulary is a superset of loomux's five, and whether a particular model serves a level is that model's own advertised support",
        context_variants: &[],
        context_note: "codex's context window is model-determined; its config reference documents no context-variant key and no flag, and the compaction knobs it does have are compaction, not window size",
        // No mis-scored delivery observed on codex, and no marker adopted
        // speculatively: a row gets one when a pane on it is caught
        // painted-but-not-listening (#1591). codex's own boot is the case the
        // profile file is designed around — the trust dialog that would have
        // eaten a kickoff is answered by `trust_level` before the pane paints,
        // not by waiting longer.
        ready_marker: None,
        // No structured surface loomux can drive.
        structured_driver: None,
        // #3318 F2: `codex fork [SESSION_ID]` — "Fork a previous interactive
        // session (picker by default; use --last to fork the most recent)",
        // `cli/src/main.rs` at the pin (`rust-v0.153.4`). A SUBCOMMAND in the
        // same positional slot as `resume <id>`, and `-p` is documented to
        // apply to it ("--profile only applies to runtime commands …
        // `codex resume` … `codex fork`"). The TUI resolves a fork's cwd
        // through the SAME `resolve_cwd_for_resume_or_fork` a resume uses, so
        // the `-C` the resume line carries does the same work here. The child
        // is a new thread (a new rollout), learned by the codex store watcher
        // unchanged.
        // OpenAI's prompt-caching guide (checked 2026-09-23): a cached prefix
        // "remains eligible for reuse for 30 minutes" on GPT-5.6 and later, and
        // "typically remain[s] active for around 5 to 10 minutes of inactivity"
        // on earlier models. The model is a block setting, so the default is the
        // shorter rule; a block on a 30-minute model declares it (#3407).
        cache_ttl_minutes: Some(5),
        command_palette_footer: None,
        fork: ForkSeam::Subcommand("fork"),
    },
    // agy (#3919, #3939). An agent pane only: `orchestration` stays false, and
    // `pane_only` refuses every class but Solo. Its vendor facts are cited in
    // `docs/design/antigravity.md`.
    CliCaps {
        cli: "agy",
        // agy compacts older turns itself, and `/compact` continues the same
        // conversation (the compact page of the agy docs).
        compact_command: Some("/compact"),
        self_compacts: true,
        compact_note: "",
        context_reader: ContextReader::None,
        orchestration: false,
        pane_only: true,
        mcp_argv_seam: false,
        premints_session_id: false,
        max_containment: Containment::None,
        containment_note: "agy has no per-process permission or MCP seam. Its rules live in the user settings file, and plan mode is a prompt prefix, not enforcement",
        effort_levels: EFFORT_LEVELS,
        effort_note: "--effort <level> applies to one run. A level the chosen model does not offer is an error in the pane",
        context_variants: &[],
        context_note: "agy has no launch flag for a context window. Its flag table lists --model and --effort only",
        ready_marker: None,
        structured_driver: None,
        // agy publishes no fixed cache lifetime loomux could assume (#3407).
        cache_ttl_minutes: None,
        // The fork is the interactive `/fork`, typed into a new Solo pane that
        // resumes the parent (#3919 S3). A delegate fork is not offered.
        command_palette_footer: Some("↑/↓ navigate · enter select · tab complete"),
        fork: ForkSeam::SlashBare("/fork"),
    },
];

/// The per-CLI artifact that a future context reader will consume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextReader {
    ClaudeStatusline,
    CodexRollout,
    PiSession,
    OpencodeDb,
    None,
}

/// The capability record for a CLI, or `None` for one loomux has never
/// evaluated. Case-sensitive on purpose: block `cli:` values are already
/// trimmed and matched exactly everywhere else.
pub fn cli_caps(cli: &str) -> Option<&'static CliCaps> {
    CLI_CAPS.iter().find(|c| c.cli == cli)
}

/// Is this CLI pane-only (#3939)? An unknown CLI answers `false`.
pub fn cli_pane_only(cli: &str) -> bool {
    cli_caps(cli).is_some_and(|c| c.pane_only)
}

/// The refusal for a pane-only CLI asked for anything but a Solo pane (#3939).
///
/// One sentence, on one line. Each gate that reads [`CliCaps::pane_only`]
/// returns this text, so a human sees the same reason from a workflow file, a
/// spawn, a quick run, a lead, a promotion, a group launch and a connect.
pub fn pane_only_refusal(cli: &str) -> String {
    format!(
        "{cli:?} runs in agent panes only: it cannot take a role, join a channel, be opened as a \
         pane subagent, or be promoted into an orchestrator. Open it as a plain agent pane."
    )
}

/// Is this CLI handed the session id loomux minted, up front? — the one
/// question three spawn-path sites used to ask by naming claude (#2126).
///
/// Named rather than left as `cli_caps(cli).is_some_and(…)` at each site
/// because it is asked in two DIRECTIONS: the two mint sites ask "should I
/// mint one at all", and `capture_session_baseline` asks the negation ("is
/// there anything to learn from a store"). Those are the same fact, and the
/// point of the field is that they cannot come apart.
///
/// An unknown CLI is `false`, which is the conservative side: it takes the
/// discover-after-boot path, which degrades to an unidentified pane rather
/// than to a pane launched with a `--session-id` flag its CLI does not have.
pub fn premints_session_id(cli: &str) -> bool {
    cli_caps(cli).is_some_and(|c| c.premints_session_id)
}

/// **May this CLI host this capability class?** — the containment gate (#267).
///
/// `Ok(())` or a message naming what the CLI is missing. Consulted at BOTH
/// ends: `parse_workflow` (so a repo learns at load time) and `spawn_agent_ex`
/// (so a hand-edited `group.json` can't route around the parser), the same
/// belt-and-braces the CLI check itself already gets.
///
/// A pane-only CLI (#3939) hosts [`Role::Solo`] and no other class. That rule
/// is asked before the containment ladder, so its refusal names the real
/// reason and not "containment".
///
/// The containment check is one comparison — `role.containment()` against the
/// CLI's [`CliCaps::max_containment`] — because [`Containment`] is an ordered
/// ladder (see its doc). A future CLI is admitted by writing its row, not by
/// editing this function.
pub fn cli_can_host(cli: &str, role: Role) -> Result<(), String> {
    let want = role.containment();
    let Some(caps) = cli_caps(cli) else {
        return Ok(()); // unknown CLIs are rejected by the SUPPORTED_CLIS check, not here
    };
    if caps.pane_only && role != Role::Solo {
        return Err(pane_only_refusal(cli));
    }
    if want.rank() <= caps.max_containment.rank() {
        return Ok(());
    }
    Err(format!(
        "cli {cli:?} cannot host a {} block: that class runs under {want:?} containment and \
         {cli} tops out at {:?} — {}",
        role.as_str(),
        caps.max_containment,
        caps.containment_note
    ))
}

/// Default model for a capability class on a given CLI. Copilot picks its own
/// best model ("auto"); on Claude the reasoning-heavy classes (orchestrator,
/// planner, manager) get the strong tier and the executing ones (worker,
/// reviewer) the mid tier.
pub fn default_model(cli: &str, role: Role) -> &'static str {
    if cli == "copilot" {
        return "auto";
    }
    // Gemini: `pro` for every class, deliberately, unlike claude's strong/mid
    // split. Its documented alias set is `pro` ("for complex reasoning tasks")
    // against `flash`/`flash-lite` (speed tiers) — per the
    // [CLI reference](https://github.com/google-gemini/gemini-cli/blob/main/docs/cli/cli-reference.md)'s
    // model-alias table — so there is no mid reasoning tier to map a worker or
    // reviewer onto. Defaulting a cross-model reviewer (#267) onto a speed tier
    // would hand back exactly the weakened second opinion the whole feature
    // exists to avoid. A block pins its own `model:` when it wants otherwise.
    //
    // An ALIAS, not a model id (`gemini-2.5-pro`): the alias is what tracks the
    // vendor's current best, and #329's lesson was that hardcoding a model
    // table ages badly.
    if cli == "gemini" {
        return "pro";
    }
    // OpenCode: EMPTY, deliberately — read by every emit path as "say nothing",
    // so the pane inherits whatever model the human configured (their
    // `opencode.json`, their `/models` pick). Unlike claude's strong/mid pair
    // or gemini's single `pro`, opencode has no vendor-neutral alias at all:
    // its ids are `provider_id/model_id` against a catalog of dozens of
    // providers, so any default loomux picked would be a hardcoded model table
    // — the thing #329 says ages badly — and would also silently override a
    // human who had already chosen. A block that wants a specific model pins
    // its own `model:`, and the launcher offers a curated list.
    if cli == "opencode" {
        return "";
    }
    // pi: EMPTY, for the same argument as opencode's above and none of its
    // own. Its `--model <pattern>` takes `provider/id` (optionally with a
    // `:<thinking>` suffix) against 15+ providers, so it has no
    // vendor-neutral alias to map a class onto — any default loomux picked
    // would be the hardcoded model table #329 says ages badly, and would also
    // silently override a human who had already set `defaultModel` in their
    // own pi settings. A block that wants a specific model pins its own
    // `model:`; the launcher offers whatever `pi --list-models` reports.
    if cli == "pi" {
        return "";
    }
    // codex (#2515 C1): EMPTY, for the same argument as opencode's and pi's,
    // and with one of its own that makes it the clearest case of the three.
    // codex's `model` key in the human's `~/.codex/config.toml` IS the
    // "frontend-inherit" row — it is where they already chose, and the profile
    // loomux layers on top deliberately does not name a model, so an unpinned
    // block inherits it. Emitting `-m` here would override that choice
    // silently, and any id loomux picked would be the hardcoded model table
    // #329 says ages badly. A block that wants a specific model pins its own
    // `model:`, and only then does `-m` appear on the line.
    //
    // Ahead of the `match` for the reason opencode's and pi's are: the role
    // fallthrough below returns claude's aliases (`opus`/`sonnet`), which are
    // not model ids codex could resolve at all. Falling through would put a
    // flag on the line that fails at the CLI rather than a silence that
    // inherits — the mistype shape #2515's per-CLI sweep classifies this site
    // under.
    if cli == "codex" {
        return "";
    }
    match role {
        // #1161: the manager joins the strong tier. Its output IS a
        // conversation with the human — eliciting requirements, spotting the
        // ambiguity nobody stated — so conversational quality is the product
        // here rather than a nicety. A block pins its own `model:` to disagree.
        //
        // #3679: the quick root is in it for the orchestrator's reason — what
        // it produces is decisions about other panes' work, and it is opened by
        // orrerix, so unlike a lead it needs a default here. (A lead's is empty
        // below because the human picked its model in their own launcher.)
        Role::Orchestrator | Role::Planner | Role::Manager | Role::Quick => "opus",
        Role::Worker | Role::Reviewer => "sonnet",
        // A solo pane's model is whatever the human picked in the launcher —
        // loomux never spawns or models it. Never reached.
        Role::Solo => unreachable!("solo panes are never spawned through the model-resolution path"),
        // #2519: EMPTY, on the opencode/pi argument above and NOT the solo
        // pane's `unreachable!`. A lead's model is what the human picked in
        // their own launcher, so loomux has no default to offer — but this arm
        // IS reached, which is what rules the panic out: `Guardrails::clamped`
        // normalizes every block's effective model, so it runs the moment a
        // lead block exists in a roster, before any pane is opened. An
        // `unreachable!` there would be a public normalization path that
        // aborts the process on a class the same crate defines.
        //
        // Empty means "no `--model` flag and no model suffix", i.e. the CLI's
        // own default — which for a pane the human configured is the only
        // answer that is not an override of a choice they already made. (Its
        // CHILDREN are ordinary workers and resolve `Role::Worker` here, as
        // they always did.)
        Role::Lead => "",
    }
}

/// `sanitize_model` with no fallback: an empty/unusable model stays empty, which
/// a block reads as "inherit the class default for my CLI" (`workflow::model_of`).
/// The workflow parser needs this because a block's *effective* CLI isn't known
/// until the group default is in hand.
pub fn sanitize_model_opt(m: &str) -> String {
    m.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/'))
        .collect()
}

/// The file name a capability class's instructions are written under **in the
/// group dir**, and the half of batch 4's `Role::template()` split that came
/// across in batch 5. See this module's header for why the other half did not.
///
/// This one names no template and loads no bytes: it is the group directory's
/// own contract — the name a kickoff prompt tells an agent to read — and
/// `workflow::Block::instructions_file` is a caller of it that now lives in
/// this crate. The `include_str!` templates and the byte-golden fixture root
/// that blesses them stayed in `src-tauri` with `role_template`, which is the
/// thing batch 4's argument was actually protecting.
///
/// Its mapping is not a claim this crate makes on its own recognizance:
/// `the_toggle_off_leaves_every_instruction_file_byte_for_byte_what_it_was`
/// writes a default group's four instruction files and byte-compares them
/// against `src-tauri/tests/fixtures/pre222/`, which pins the name as well as
/// the bytes for each of those four. A mis-mapped name reddens there wherever
/// this function is defined.
///
/// [`Role::Manager`] (#1161) is deliberately outside that pin's reach, and the
/// asymmetry is the feature: no default group has a manager, so no default
/// group writes `manager.md` and there is nothing for a default-group pin to
/// compare. Its name is pinned instead by
/// `a_manager_block_writes_the_managers_own_instructions_file` (declaring one
/// and reading the group dir) and its bytes by the same live-vs-golden pairing
/// the other four get in `a_workflow_placeholder_must_sit_at_the_end_of_a_line_it_shares`.
///
/// [`Role::Lead`] (#2519) is outside that pin for the manager's reason and is
/// unpinned for a second one on top of it: no default group has a lead either,
/// and nothing DELIVERS `lead.md` yet — slice A ships the class, the launch
/// path that pastes a kickoff is slice B — so there is no shipped reading for a
/// golden to protect. `orchestration::LEAD_TPL`'s doc carries the argument and
/// names the slice its name and bytes get pinned in.
pub fn role_instructions_file(role: Role) -> &'static str {
    match role {
        Role::Orchestrator => "orchestrator.md",
        Role::Worker => "worker.md",
        Role::Reviewer => "reviewer.md",
        Role::Planner => "planner.md",
        Role::Manager => "manager.md",
        Role::Solo => unreachable!("solo panes have no instructions file"),
        // #2519. Its bytes are `orchestration::LEAD_TPL`; this is the name they
        // are written under in the group dir, and — like every other arm here —
        // the name a kickoff or re-grounding notice tells the pane to read.
        Role::Lead => "lead.md",
        // #3679. Its bytes are `orchestration::QUICK_TPL`. Reached — a quick
        // root is spawned through the ordinary spawn path, which writes this
        // file and names it in the kickoff — so never an `unreachable!`.
        Role::Quick => "quick.md",
    }
}

// #888 slice A3 batch 8 — four small pure items lifted out of
// `src-tauri/src/orchestration/mod.rs`, joining this module because each is
// data (a wire-form enum, two tunable defaults) rather than registry state.
// `mod.rs` re-exports all four under their original names, so every existing
// call site — in this crate and the integration suite — resolves unchanged.
// See docs/design/engine-extraction.md §6 for the batch record.

/// How a `deliver_prompt` call relates to the pane's lifecycle. Governs the boot
/// readiness wait AND the one-time copilot autopilot-consent confirm (#101).
///
/// **#620: also a PERSISTED fact** (`queue::QueuedDelivery::delivery_kind`).
/// A delivery held through a pause is drained minutes or hours later by
/// `flush_paused_queues`, long after the `deliver_prompt` call that knew what
/// kind it was returned — so the kind rides on the queue entry rather than
/// living only on the calling thread's stack. Serialized kebab-case
/// (`"fresh-kickoff"`) for the reason `QueuedPayload` spells its own tag out:
/// a human reading a group's `queue.json` after a crash should not need
/// serde's conventions to know what an entry is. `MidSession` is the `Default`
/// — see the field's doc for why that is the conservative reading of both an
/// older build's record and a restart.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Delivery {
    /// First prompt to a freshly *booted* pane (a fresh spawn's kickoff): wait
    /// for the CLI to paint, and — for an autopilot copilot agent — answer the
    /// "Enable autopilot mode" consent dialog before pasting.
    FreshKickoff,
    /// First prompt to a *resumed* pane: still wait for the CLI to paint AND
    /// (#364) still answer the autopilot consent dialog. Resume was assumed to
    /// restore allow-all/autopilot from the session event log so the dialog
    /// would never reappear — the human's #364 report is that this assumption
    /// is false (the dialog does reappear, or autopilot isn't restored), so
    /// this delivery confirms exactly like `FreshKickoff` does.
    ResumeKickoff,
    /// A mid-session delivery to an already-running pane (a follow-up / steer):
    /// no readiness wait, no dialog — long past boot, nothing to confirm.
    ///
    /// The `Default`, and deliberately the conservative one (#620): every
    /// treatment this enum can switch ON — a boot wait, a stray Enter into a
    /// consent dialog, arming #517's re-delivery — is an ACTION taken against
    /// a live pane, so a record that cannot say what it was must fall through
    /// to the kind that takes none of them.
    #[default]
    MidSession,
    /// The mandatory post-compact re-grounding notice, and **nothing else**
    /// (#1161 M2).
    ///
    /// Behaviourally this is a `MidSession` delivery in every existing respect
    /// — no readiness wait, no consent dialog, no lost-kickoff recovery — and
    /// `the_regrounding_delivery_answers_every_lifecycle_predicate_like_midsession`
    /// pins that, so the variant cannot quietly acquire a boot treatment by
    /// being added to one of the `matches!` lists above.
    ///
    /// It exists for exactly one reason: it is the **only** mid-session text
    /// loomux may type into a `Role::Manager` pane
    /// ([`Delivery::permitted_into_manager_pane`], decision D2 on #1161). That
    /// pane's transcript is a human's conversation, so the guarantee is that
    /// nothing is injected into it; the sole carve-out is this notice, because
    /// without it the directive-ledger survival mechanism — the one thing that
    /// carries the human's own instructions across a compact nobody saw coming
    /// — is dead for the one pane whose context IS the record of what the
    /// human said.
    ///
    /// **Why a variant and not a private back door.** A guard reads every one
    /// of its inputs by one rule; a carve-out spelled as a `Delivery` variant
    /// for the kickoff and as a bypassing function call for the re-grounding is
    /// two rules, and the second is invisible to any test that enumerates the
    /// first. Here the whole permitted set is a property of this enum, so one
    /// exhaustive set assertion covers it and a fourth carve-out cannot be
    /// added without failing that count.
    ///
    /// **Downgrade note:** this is a persisted kind
    /// (`queue::QueuedDelivery::delivery_kind`), so a `"regrounding"` entry
    /// held through a pause and then read by an older build fails that entry's
    /// parse. Downgrade safety was never on offer for this file — the same
    /// posture `humanq::OptionSpec` states — and the alternative, reusing
    /// `MidSession`, is the asymmetry this variant exists to avoid.
    Regrounding,
}

impl Delivery {
    /// **Whether loomux may type this into a [`Role::Manager`] pane** — the
    /// structural no-injection guarantee, as one pure predicate (#1161 M2).
    ///
    /// `true` for the two kickoffs and for [`Delivery::Regrounding`]; `false`
    /// for [`Delivery::MidSession`], which is what every other producer in the
    /// codebase sends: `channel_send`, `send_prompt`, watchdog and stall
    /// notices, `[loomux] answer to q-N`, lock grants, watch notices, the
    /// compact nudge. All of them funnel through `deliver_prompt`, so all of
    /// them are refused by this one answer rather than by N conventions at N
    /// call sites.
    ///
    /// The kickoff is permitted because it is delivered *before* the pane is a
    /// conversation — it is how every agent learns what it is — and the
    /// re-grounding for the reason its own variant doc gives.
    ///
    /// **This is a counterfactual, so it is pinned as one.** The permitted set
    /// is asserted as a SET over every variant
    /// (`exactly_three_delivery_kinds_may_enter_a_manager_pane`), not as three
    /// separate `assert!`s: a fourth carve-out folded in later fails the count,
    /// which is the failure a per-variant test would not produce.
    pub fn permitted_into_manager_pane(self) -> bool {
        matches!(
            self,
            Delivery::FreshKickoff | Delivery::ResumeKickoff | Delivery::Regrounding
        )
    }

    /// Every variant, for the set assertions that pin the predicates above.
    ///
    /// Hand-listed and therefore capable of going stale — so the one thing it
    /// must not do is go stale **silently**. [`Delivery::all_index`] below is a
    /// non-exhaustive-match tripwire that makes a fifth variant a compile
    /// error until this array grows with it, which is what lets a test read
    /// `ALL` and honestly claim to have covered every kind.
    pub const ALL: [Delivery; 4] = [
        Delivery::FreshKickoff,
        Delivery::ResumeKickoff,
        Delivery::MidSession,
        Delivery::Regrounding,
    ];

    /// This variant's position in [`Delivery::ALL`] — a compile-time
    /// completeness proof for that array, not a useful accessor.
    ///
    /// The `match` is exhaustive, so **adding a variant without an arm here
    /// does not compile**; adding the arm forces an index, and the only correct
    /// one is past the end of a four-element array, so `ALL` must grow too.
    /// `the_all_list_holds_every_delivery_kind_exactly_once` walks `ALL` and
    /// asserts each row reports its own position, which catches the remaining
    /// mistake — an arm given a duplicate or wrong index to make it compile.
    ///
    /// This is the convention CLAUDE.md states for a guard that must not be
    /// steppable: decide on an axis a rename or an addition cannot dodge (here,
    /// the compiler's own exhaustiveness), never on a name.
    pub const fn all_index(self) -> usize {
        match self {
            Delivery::FreshKickoff => 0,
            Delivery::ResumeKickoff => 1,
            Delivery::MidSession => 2,
            Delivery::Regrounding => 3,
        }
    }

    /// Whether to hold the paste until the CLI has painted its UI — true for
    /// either kickoff (the CLI has just been launched), false mid-session.
    ///
    /// `pub` here though it was bare module-private in `src-tauri` — batch 8's
    /// forced widening (same shape as this module's "Widened on the way in"
    /// section above): `mod.rs`'s own callers (`kind.wait_ready()`,
    /// `delivery.wait_ready()`) are on the other side of the crate boundary
    /// now, so nothing narrower than `pub` still reaches them.
    pub fn wait_ready(self) -> bool {
        matches!(self, Delivery::FreshKickoff | Delivery::ResumeKickoff)
    }
    /// Whether this delivery should watch for and answer copilot's "Enable
    /// autopilot mode" consent dialog (#364): true for EITHER kickoff — a
    /// fresh boot or a resume — since both can show the dialog; false
    /// mid-session, which is long past boot and has nothing to confirm.
    pub fn confirms_autopilot_dialog(self) -> bool {
        matches!(self, Delivery::FreshKickoff | Delivery::ResumeKickoff)
    }
    /// Whether a delivery of this kind may be RE-DELIVERED by the late
    /// monitor when it turns out never to have reached the pane (#517).
    ///
    /// `FreshKickoff` only — deliberately narrower than the two predicates
    /// above, which both include a resume. A fresh spawn's brief exists
    /// nowhere else: nothing will re-send it, and the agent has no other way
    /// to learn what it was spawned to do. A `ResumeKickoff` payload is a
    /// re-sync notice re-derived from durable state (see
    /// `resume_kickoff_notice`), and a `MidSession` prompt has a sender who
    /// is still around — both keep the pre-#517 badge-and-stop behavior.
    pub fn recovers_lost_kickoff(self) -> bool {
        matches!(self, Delivery::FreshKickoff)
    }
}

/// Autonomous mode (#83): default output-quiet window before an idle tick fires,
/// when the group's `idle_tick_minutes` guardrail isn't set. Lowered from the
/// original 15 to **5** after a live test: a human who turns autonomous mode on
/// expects action within a few minutes, and a 15-minute default simply never fired
/// in an 8-minute session. Per-group tunable (`set_idle_tick_minutes`) so the human
/// can drop it to 1–2 min to verify quickly. See `idle_tick_should_fire`.
///
/// `pub` here though it was bare module-private in `src-tauri` — batch 8's
/// forced widening, the same shape this module's "Widened on the way in"
/// section (above) argues for `default_model`/`sanitize_model_opt`. State the
/// reachability precisely rather than reach for "unchanged": `mod.rs`'s
/// `pub(crate) use` narrows only the FLAT spelling
/// (`orchestration::DEFAULT_IDLE_TICK_MINUTES`, the one `mod.rs` actually
/// calls) back to "this crate". It does NOT narrow the item overall —
/// `mod.rs` already re-exports the whole `model` module publicly (`pub use
/// loomux_engine::model::{self, …}`), so this const is also reachable as
/// `orchestration::model::DEFAULT_IDLE_TICK_MINUTES`, and since that path
/// crosses no crate-private boundary, as
/// `loomux_lib::orchestration::model::DEFAULT_IDLE_TICK_MINUTES` from outside
/// the crate too. Forced (an item must be `pub` here to cross the crate
/// boundary at all) and harmless (`loomux-engine` is `publish = false`; the
/// module was already a public re-export before this batch, and "public"
/// here means reachable by a sibling crate in this workspace, not a shipped
/// API promise).
pub const DEFAULT_IDLE_TICK_MINUTES: u32 = 5;

/// Idle-tick intake gate (#332/#429): the smart default `intake_poll_minutes`
/// resolves to whenever a group is autonomous and hasn't set an explicit
/// value — matches `DEFAULT_IDLE_TICK_MINUTES` (the idle tick's own
/// quiet-window default) rather than inventing a new cadence: the poller
/// need not run more often than the tick it feeds ever fires anyway.
///
/// Unlike [`DEFAULT_IDLE_TICK_MINUTES`] above, this one has **no flat
/// `orchestration::` re-export left**, and the reason is worth stating rather
/// than leaving as an asymmetry the next reader has to re-derive: batch 8 added
/// one because `intake.rs` was the sole caller and was still in `src-tauri`.
/// Batch 11 moved [`crate::intake`] into this crate, so its call is
/// `crate::model::DEFAULT_INTAKE_POLL_MINUTES` and nothing in `src-tauri`
/// spells the const in code at all. The re-export list in
/// `orchestration/mod.rs` is meant to be readable as the live list, so a line
/// with no consumer left comes off it. The item stays `pub` here — forced, and
/// reachable as `orchestration::model::DEFAULT_INTAKE_POLL_MINUTES` through
/// that file's module re-export, on the same harmless terms.
pub const DEFAULT_INTAKE_POLL_MINUTES: u32 = DEFAULT_IDLE_TICK_MINUTES;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_every_cli_compaction_and_context_row_is_pinned() {
        let expected = [
            (
                "claude",
                Some("/compact"),
                true,
                ContextReader::ClaudeStatusline,
            ),
            ("copilot", Some("/compact"), true, ContextReader::None),
            ("gemini", None, false, ContextReader::None),
            (
                "opencode",
                Some("/compact"),
                true,
                ContextReader::OpencodeDb,
            ),
            ("pi", Some("/compact"), true, ContextReader::PiSession),
            ("agy", Some("/compact"), true, ContextReader::None),
            (
                "codex",
                Some("/compact"),
                true,
                ContextReader::CodexRollout,
            ),
        ];
        assert_eq!(CLI_CAPS.len(), expected.len());
        for (cli, command, self_compacts, reader) in expected {
            let caps = cli_caps(cli).expect("expected CLI capability row");
            assert_eq!(caps.compact_command, command, "{cli}");
            assert_eq!(caps.self_compacts, self_compacts, "{cli}");
            assert_eq!(caps.context_reader, reader, "{cli}");
            assert_eq!(
                caps.compact_note.trim().is_empty(),
                command.is_some(),
                "{cli} note must be present only when its compact command is unknown"
            );
        }
    }

    #[test]
    fn caps_only_documented_clis_have_a_paste_command() {
        let actual: std::collections::BTreeSet<_> = CLI_CAPS
            .iter()
            .filter(|caps| caps.compact_command.is_some())
            .map(|caps| caps.cli)
            .collect();
        let expected: std::collections::BTreeSet<_> =
            ["agy", "claude", "codex", "copilot", "opencode", "pi"]
            .into_iter()
            .collect();
        assert_eq!(actual, expected);
    }

    /// agy's row is pinned field by field (#3919). It is a Solo pane and
    /// nothing else (#3939): no argv seam, no pre-minted id, no containment
    /// above None, and `pane_only`. Its fork is the typed `/fork`. A change to
    /// any of these changes what the CLI can host, so it must show up here.
    #[test]
    fn agy_row_is_solo_only_with_a_typed_fork() {
        let caps = cli_caps("agy").expect("agy has a capability row");
        assert!(!caps.orchestration, "agy is never a group member");
        assert!(caps.pane_only, "agy runs in agent panes only (#3939)");
        assert!(!caps.mcp_argv_seam);
        assert!(!caps.premints_session_id);
        assert_eq!(caps.max_containment, Containment::None);
        assert_eq!(caps.effort_levels, EFFORT_LEVELS);
        assert_eq!(caps.fork, ForkSeam::SlashBare("/fork"));
        assert_eq!(
            caps.command_palette_footer,
            Some("↑/↓ navigate · enter select · tab complete"),
            "agy's command menu footer is the one row a typed /fork may release (#3930)"
        );

        assert!(cli_can_host("agy", Role::Solo).is_ok());
    }

    /// The pane-only rule (#3939), for every capability class.
    ///
    /// Solo is the positive control: agy hosts a Solo pane. Every other class
    /// is refused with the one sentence `pane_only_refusal` gives. Claude is
    /// the negative control: it hosts a worker, so the refusal is about agy's
    /// row and not about every CLI.
    #[test]
    fn a_pane_only_cli_hosts_solo_and_no_other_class() {
        for role in every_role() {
            if role == Role::Solo {
                assert!(cli_can_host("agy", role).is_ok(), "agy hosts a solo pane");
                continue;
            }
            let err = cli_can_host("agy", role)
                .expect_err(&format!("agy must not host a {} block", role.as_str()));
            assert_eq!(err, pane_only_refusal("agy"), "{}", role.as_str());
        }
        assert!(cli_can_host("claude", Role::Worker).is_ok(), "control: claude hosts a worker");
    }

    #[test]
    fn only_agy_is_pane_only_and_its_refusal_is_one_paragraph() {
        let pane_only: Vec<&str> = CLI_CAPS.iter().filter(|c| c.pane_only).map(|c| c.cli).collect();
        assert_eq!(pane_only, ["agy"]);
        assert!(cli_pane_only("agy"));
        assert!(!cli_pane_only("claude"));
        assert!(!cli_pane_only("not-a-cli"));
        let text = pane_only_refusal("agy");
        assert!(!text.contains('\n'), "a refusal is one line: {text:?}");
        assert!(!text.contains("          "), "a run of spaces is a broken line break: {text:?}");
    }

    /// Every capability class, listed once. The match is the check: a new
    /// `Role` variant stops this compiling until it is named here.
    fn every_role() -> [Role; 8] {
        let roles = [
            Role::Orchestrator,
            Role::Worker,
            Role::Reviewer,
            Role::Planner,
            Role::Manager,
            Role::Solo,
            Role::Lead,
            Role::Quick,
        ];
        for role in roles {
            match role {
                Role::Orchestrator
                | Role::Worker
                | Role::Reviewer
                | Role::Planner
                | Role::Manager
                | Role::Solo
                | Role::Lead
                | Role::Quick => {}
            }
        }
        roles
    }

    /// The wire/label name of every capability class, written out once as
    /// literals rather than derived from either producer.
    ///
    /// Deriving the expectation from `as_str()` would pin `Serialize` to
    /// whatever `as_str` happens to say, and vice versa — the table has to be a
    /// third party or neither test means anything. These strings are a
    /// **persisted and cross-process contract**: they are what `agents.json`
    /// carries between app launches, what `list_agents`/`session_roles` hand
    /// the webview, and what the frontend matches on to decide a roster row's
    /// badge. Changing one is a breaking change to a state file, not a rename.
    const WIRE_NAMES: [(Role, &str); 8] = [
        (Role::Orchestrator, "orchestrator"),
        (Role::Worker, "worker"),
        (Role::Reviewer, "reviewer"),
        (Role::Planner, "planner"),
        (Role::Manager, "manager"),
        (Role::Solo, "solo"),
        (Role::Lead, "lead"),
        (Role::Quick, "quick"),
    ];

    /// `Role`'s serde form is `rename_all = "lowercase"`, and this states it
    /// per variant in one place instead of leaving it to whichever behavioural
    /// test happens to round-trip a class.
    ///
    /// Be precise about how much of this the integration suite already had,
    /// because most of it did. `list_agents` assertions pin `worker`,
    /// `reviewer` and `planner`, and `sessions_backfill_from_audit_when_roster_
    /// predates_it` pins `orchestrator` — it deletes `agents.json` and reads the
    /// class back out of the **audit log**, which is written through this same
    /// `Serialize`. A planted `#[serde(rename)]` on `Orchestrator` reddens that
    /// test, and it is not this one's to claim.
    ///
    /// `Solo` is the variant nothing reached, and the one this test is really
    /// for. It is also the variant whose wire name is least likely to be
    /// noticed: a solo pane is a `__solo__` pseudo-group member that never
    /// traverses a spawn, so a rename on it would change what every future
    /// `agents.json` records while every behavioural test stayed green.
    ///
    /// `manager` (#1161) is here for a third reason again: it is also the
    /// string a repo's `.loomux/workflow.yml` writes as `kind:`
    /// (`workflow::kind_from_str`) and the one `src/orchbadge.ts` matches to
    /// label the pane `MGR`. Renaming its serde form would break a repo file
    /// and a badge, not just a state file.
    #[test]
    fn every_role_variant_serializes_to_its_documented_lowercase_wire_name() {
        for (role, want) in WIRE_NAMES {
            let got = serde_json::to_value(role).expect("Role is Serialize");
            assert_eq!(
                got,
                serde_json::Value::String(want.to_string()),
                "{role:?} serializes to {got} — the wire name is persisted in agents.json and \
                 matched by the frontend, so renaming a variant's serde form silently \
                 reinterprets every group already on disk"
            );
        }
    }

    /// `as_str`'s own doc says it "matches the `Serialize` rename". Until this
    /// test that was an unenforced claim in a comment, and the two producers
    /// are genuinely independent — `as_str` is a hand-written `match`, the
    /// serde form is an attribute — so nothing stopped one from drifting.
    ///
    /// They are not interchangeable in practice, which is why both matter:
    /// `session_roles` records a roster row through `as_str`, while
    /// `list_agents` emits the same agent's class through `Serialize`. A drift
    /// between them is a session browser and a roster disagreeing about what
    /// one agent is.
    #[test]
    fn as_str_returns_the_same_wire_name_serialization_does() {
        for (role, want) in WIRE_NAMES {
            assert_eq!(
                role.as_str(),
                want,
                "{role:?}.as_str() drifted from the wire name its doc promises to match"
            );
        }
    }

    /// `ALL` really is every class — the tripwire's own test (#2519), on
    /// `the_all_list_holds_every_delivery_kind_exactly_once`'s model.
    ///
    /// It also makes the two tables above honest. `WIRE_NAMES` is hand-written
    /// on purpose (deriving it from `as_str` would pin `Serialize` to whatever
    /// `as_str` says), and a hand-written table is exactly the thing a new
    /// variant can be forgotten in — so its LENGTH is checked against `ALL`,
    /// whose length the compiler enforces. Before this, a new class could
    /// have been added with no wire-name test at all and nothing would have
    /// said so.
    #[test]
    fn the_all_list_holds_every_capability_class_exactly_once() {
        for (i, r) in Role::ALL.iter().enumerate() {
            assert_eq!(r.all_index(), i, "{r:?} is not where ALL says it is");
        }
        assert_eq!(Role::ALL.len(), 8);
        assert_eq!(
            WIRE_NAMES.len(),
            Role::ALL.len(),
            "a class was added without a row in WIRE_NAMES — the two tests above then say \
             nothing about it, and its serde form is a persisted contract"
        );
        for (role, _) in WIRE_NAMES {
            assert!(Role::ALL.contains(&role), "{role:?} is in WIRE_NAMES but not in ALL");
        }
    }

    /// **The fixture classes are exactly these three** (#2519) — the set
    /// assertion behind [`Role::is_fixture`], which seven guardrails read.
    ///
    /// A SET over `Role::ALL`, not three `assert!`s, and the difference is the
    /// point: the failure this pin exists to catch is a later class quietly
    /// picking up the exemptions — never docked, never counted, never reaped,
    /// never nagged, never released — because "the human opened it" felt true
    /// of it too. Only a count catches that.
    ///
    /// `Role::Solo` is the NEGATIVE CONTROL, and it is not a technicality: a
    /// solo pane is human-launched, so a predicate spelled "did a human ask for
    /// this pane" would sweep it in. It is out because it is in no orchestration
    /// group, so there is no cap, reaper or watchdog whose scope it is in —
    /// `counts_against_max_agents(Solo)` is deliberately `true` and
    /// `manager_lifecycle.rs` pins that separately.
    #[test]
    fn the_fixture_classes_are_exactly_these_four() {
        let fixtures: Vec<Role> = Role::ALL.into_iter().filter(|r| r.is_fixture()).collect();
        assert_eq!(
            fixtures,
            vec![Role::Orchestrator, Role::Manager, Role::Lead, Role::Quick],
            "is_fixture is the shared exemption rule for the dock, the cap, the reaper, the \
             watchdog, the review driver, spawn_agent and persona ownership — see its doc"
        );
        assert!(
            !Role::Solo.is_fixture(),
            "a solo pane is human-launched and still not a fixture: it is in no orchestration \
             group, so none of the guardrails is evaluated against it"
        );
    }

    /// **A group has exactly two possible roots, and a manager is not one**
    /// (#2519) — the set assertion behind [`Role::is_root`].
    ///
    /// The `Role::Manager` line is the one worth having. `is_root` and
    /// `is_fixture` differ by exactly that class, and folding the two together
    /// — or deriving one from the other — would make a manager pane a report
    /// target, which is the no-injection guarantee inverted. That guarantee is
    /// enforced elsewhere (`Delivery::permitted_into_manager_pane`, pinned by
    /// `exactly_three_delivery_kinds_may_enter_a_manager_pane`); this is the
    /// pin that stops the *lookup* from ever handing it a delivery to refuse.
    #[test]
    fn a_group_has_exactly_three_possible_roots_and_a_manager_is_not_one() {
        let roots: Vec<Role> = Role::ALL.into_iter().filter(|r| r.is_root()).collect();
        assert_eq!(
            roots,
            vec![Role::Orchestrator, Role::Lead, Role::Quick],
            "the root is what deliver_relayed_to_root looks a group up by — an orchestration \
             group's orchestrator, a lead group's lead, or a described quick run's root"
        );
        assert!(
            !Role::Manager.is_root(),
            "a manager is the human's pane and takes NO mid-session delivery — see \
             docs/design/manager.md; is_root must never become is_fixture"
        );
        // …and the two predicates really do differ, rather than agreeing today
        // and being kept apart by convention. Without this, a later edit could
        // define one as the other and every assertion above would still pass.
        assert_ne!(
            Role::ALL.into_iter().filter(|r| r.is_root()).collect::<Vec<_>>(),
            Role::ALL.into_iter().filter(|r| r.is_fixture()).collect::<Vec<_>>(),
            "is_root and is_fixture answer different questions and must not be one predicate"
        );
    }

    // No containment-tier table test here, deliberately. One was written and
    // then removed: `src-tauri/tests/orchestration/`'s
    // `every_capability_class_pins_its_deny_tier` already asserts exactly that
    // mapping, and a planted `Role::Reviewer => Containment::None` reddens it
    // plus five spawn-path tests. A second copy in this crate would have been a
    // duplicated mechanism whose only red is one another test already produces
    // — and it can never be the FIRST thing to fail, since cargo runs the
    // `src-tauri` targets before this crate's and stops at the first failing
    // one.
}

#[cfg(test)]
mod delivery_tests {
    use super::*;

    #[test]
    fn the_all_list_holds_every_delivery_kind_exactly_once() {
        // `all_index`'s match is exhaustive, so a FIFTH variant is a compile
        // error until it is given an arm — and the only index left is past the
        // end of this array, so the array must grow with it. That is what makes
        // "every kind" below an honest claim rather than a hopeful one.
        for (i, d) in Delivery::ALL.iter().enumerate() {
            assert_eq!(d.all_index(), i, "{d:?} is not where ALL says it is");
        }
        assert_eq!(Delivery::ALL.len(), 4);
    }

    #[test]
    fn exactly_three_delivery_kinds_may_enter_a_manager_pane() {
        // A SET assertion, deliberately, not three `assert!`s (#1161 M2): the
        // carve-outs in the no-injection guarantee are a counterfactual — a
        // later slice folding a fourth kind in "just for this one notice" is
        // exactly the edit this pin exists to catch, and only a count catches
        // it.
        let permitted: Vec<Delivery> =
            Delivery::ALL.into_iter().filter(|d| d.permitted_into_manager_pane()).collect();
        assert_eq!(
            permitted,
            vec![Delivery::FreshKickoff, Delivery::ResumeKickoff, Delivery::Regrounding],
            "the manager pane's permitted deliveries are the two kickoffs and the post-compact \
             re-grounding notice, and nothing else — see docs/design/manager.md"
        );
        // The negative control, named rather than implied: MidSession is what
        // channel_send, send_prompt, every watchdog/stall notice, the answer
        // notice and the lock/watch notices all send.
        assert!(
            !Delivery::MidSession.permitted_into_manager_pane(),
            "a mid-session delivery is the whole class this guarantee refuses"
        );
    }

    #[test]
    fn the_regrounding_delivery_answers_every_lifecycle_predicate_like_midsession() {
        // The variant exists to be distinguishable AT THE MANAGER GATE and
        // nowhere else. If it ever picks up a boot treatment — a readiness
        // wait, the copilot consent Enter, #517 re-delivery — that is a change
        // to how a compacted pane is re-grounded in EVERY group, which is not
        // what #1161 asked for and would arrive silently by someone adding it
        // to one of the `matches!` lists.
        for probe in [
            (Delivery::wait_ready as fn(Delivery) -> bool, "wait_ready"),
            (Delivery::confirms_autopilot_dialog, "confirms_autopilot_dialog"),
            (Delivery::recovers_lost_kickoff, "recovers_lost_kickoff"),
        ] {
            let (f, name) = probe;
            assert_eq!(
                f(Delivery::Regrounding),
                f(Delivery::MidSession),
                "{name} must treat a re-grounding exactly as it treats a mid-session delivery"
            );
        }
    }

    #[test]
    fn the_regrounding_kind_round_trips_its_persisted_wire_name() {
        // It rides `queue::QueuedDelivery::delivery_kind` into queue.json, so
        // the kebab-case name is a persisted contract from the first write.
        let json = serde_json::to_string(&Delivery::Regrounding).unwrap();
        assert_eq!(json, "\"regrounding\"");
        assert_eq!(
            serde_json::from_str::<Delivery>("\"regrounding\"").unwrap(),
            Delivery::Regrounding
        );
    }
}
