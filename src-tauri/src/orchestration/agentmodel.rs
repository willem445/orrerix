//! The registry's data model: the live `AgentEntry` and `GroupInfo`, the
//! persisted `AgentRecord` and its companions (`UsageSnapshot`, `SessionRole`,
//! `RecordedOrchestration`, `Caller`), the enums they carry (`AgentStatus`,
//! `NameSource`, `Launch`, `SessionOrigin`, `KickoffOrigin`), agent-name
//! sanitising, and the group-record scan counter.
//! Design note: `docs/design/orchestration.md`.
//!
//! Moved out of `orchestration/mod.rs` verbatim by #3498 P4
//! (`docs/design/module-layout.md`). Outbound edges (#888):
//! `crate::modelstate`. Sibling files it calls: `compactnudge.rs`, `exits.rs`,
//! `guardrails.rs`, `persona.rs`.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentStatus {
    Starting,
    Running,
    Dead,
}

/// Who last set an agent's display name — the precedence ladder for the pane
/// title / roster name (#95r). A rename applies only when its source ranks at
/// least as high as whoever set the current name: `Human` > `Orchestrator` >
/// `Default`. So the human's manual rename is never clobbered by the
/// orchestrator's `rename_agent` or the id-derived default, while the
/// orchestrator can still relabel an id-default (or its own earlier name).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NameSource {
    /// Minted from the agent id at spawn ("worker 2" for `w-2`).
    Default,
    /// Chosen by the orchestrator (a `spawn_agent` name, or `rename_agent`).
    Orchestrator,
    /// Typed by the human into the pane title (F2 / double-click).
    Human,
}

impl Default for NameSource {
    /// Legacy roster rows (written before the tier was persisted, #95r) carry a
    /// name but no source. Treat them as orchestrator-chosen: their non-empty
    /// name was picked deliberately, so a later `rename_agent` may still relabel
    /// it, and it never sits *below* an id-default. (Pre-95r human renames were
    /// frontend-only and never reached the roster, so none are being demoted.)
    fn default() -> Self {
        NameSource::Orchestrator
    }
}

impl NameSource {
    pub(in crate::orchestration) fn rank(self) -> u8 {
        match self {
            NameSource::Default => 0,
            NameSource::Orchestrator => 1,
            NameSource::Human => 2,
        }
    }
    pub(in crate::orchestration) fn as_str(self) -> &'static str {
        match self {
            NameSource::Default => "default",
            NameSource::Orchestrator => "orchestrator",
            NameSource::Human => "human",
        }
    }
}
/// Which kind of start a `create_group` call is (#222).
///
/// It exists for exactly one decision — **does the repo's `.loomux/workflow.yml`
/// get read?** — and the answer is "on a fresh launch, yes; on a resume, no".
///
/// The reason is consent, not caching. The roster the advanced orchestrator runs
/// is repo-authored, and the moment the human agrees to it is the launcher preview
/// they saw before hitting Create. A resume is not that moment: nobody is being
/// shown anything. So a `git pull` (or checking out a contributor's branch) between
/// launch and resume must not be able to hand a resumed group a reviewer, or a
/// persona, that its human never approved. The roster that comes back is the one in
/// `group.json` — the one they approved. Drift against the file on disk is audited
/// (`workflow-changed-since-launch`), never applied.
///
/// Note this is *not* the same question as "does `group.json` already exist" — a
/// human relaunching a group on a repo they have orchestrated before is a fresh
/// launch, preview and all, and must pick up a workflow file they have just edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launch {
    /// The human is at the launcher and has seen the roster preview.
    Fresh,
    /// A recorded orchestrator session is being reopened (the session browser).
    Resume,
    /// A standalone pane is being promoted to orchestrator (#407).
    ///
    /// A third value rather than either of the two above, because the consent
    /// moment splits by case and only this function knows which case it is
    /// (whether the group dir it resolved already holds a `group.json`):
    ///
    /// - **no group dir yet** — the promote modal IS the preview moment: the
    ///   human is told the repo declares a workflow and ticks the advanced box,
    ///   so the file is read exactly as at the launcher. Fresh semantics.
    /// - **reattaching a dormant group** — that group's roster was approved by
    ///   its own launcher preview, and its board, audit trail and backlog
    ///   outlived the session that consented to them. Re-reading the file here
    ///   would swap the approved roster under all of it on nothing but a
    ///   right-click. Resume semantics: pinned roster, drift audited.
    ///
    /// See the `reads_workflow_file` decision in [`OrchRegistry::create_group_ex`].
    Promote,
}

#[derive(Clone)]
pub struct GroupInfo {
    /// #904: a `GroupId`, not a `String` — this is the field the great majority
    /// of group-scoped paths in the process are ultimately built from, so
    /// making it carry its own proof is what lets `group_dir` demand one.
    pub id: GroupId,
    pub repo: String,
}

#[derive(Clone, Debug)]
pub struct AgentEntry {
    pub id: String,
    /// #904: validated. An agent record is read back off disk (`agents.json`)
    /// and fed straight into path joins, so this is a construction site as much
    /// as a command parameter is.
    pub group: GroupId,
    pub name: String,
    /// Who set `name` — the precedence tier for renames (#95r). See
    /// [`NameSource`] and [`OrchRegistry::rename_agent`].
    pub name_source: NameSource,
    /// The agent's **capability class**, derived from its block's `kind`. Every
    /// structural guarantee (deny-flags, cwd rule, MCP tool scope) keys off
    /// this, and it can only ever be one of four values — see [`Role`].
    pub role: Role,
    pub token: String,
    pub status: AgentStatus,
    pub pty_id: Option<u32>,
    /// The pane id of a STRUCTURED pane (#2850 S3b), or `None`.
    ///
    /// Beside `pty_id` and never instead of it. Both come from one counter
    /// (`PtyManager::reserve_id`) so the queue, the drainer and `deliver_now`
    /// can key on either, but they name different things and a single field
    /// holding both would put a reserved id where every PTY-side lookup
    /// expects a real one. A structured pane keeps `pty_id: None` for its
    /// whole life; that is the guard, not a check.
    pub pane_id: Option<u32>,
    /// What kind of pane was spawned — `None` (absent) means `pty`, so every
    /// roster written before #2850 reads correctly.
    ///
    /// A RECORD of what was spawned, not a control: nothing reads it to decide
    /// how to drive a pane, only to render it and to answer `PaneKind` for a
    /// pane this process did not spawn (`harness-adapters.md` section 2.4).
    ///
    /// Persisted by `persist_agent_record`, which builds its JSON by hand --
    /// this struct derives no serde, so a field reaches `agents.json` only by
    /// being written there.
    pub pane_kind: Option<String>,
    /// The PARENT session this agent's session was forked from (#3318 F2),
    /// or `None` for every agent that was not born by `fork_session`.
    ///
    /// A session id, not an agent id, and deliberately: the parent AGENT may
    /// be long dead by the time anyone reads this, and a session is what the
    /// session browser, the audit row and the vendor's own store all key on.
    /// The parent agent's id is in the `agent-fork` audit row beside it.
    /// Provenance only — nothing reads it to decide anything.
    pub forked_from: Option<String>,
    pub task: String,
    /// The agent CLI's conversation session id. For Claude, loomux assigns
    /// it at spawn (`--session-id`), so a finished worker's session can be
    /// resumed later for follow-ups on its task without a cold start.
    pub session_id: Option<String>,
    /// Working directory the pane runs in; resume must reuse it so the
    /// resumed session's file operations land where the work happened.
    pub cwd: String,
    /// The git branch this agent's work is actually associated with (#1):
    /// `Some` for a dedicated worktree spawn and for a shared-repo Worker
    /// told to create it, `None` for the orchestrator/reviewer(no worktree)/
    /// planner, none of which have a "their own branch" the way a Worker
    /// does. Persisted so the session browser can show it without guessing.
    pub branch: Option<String>,
    /// Unix-ms this agent was registered (spawn time). Drives the per-agent
    /// and group uptime shown in the lifecycle summary; unaffected by idle.
    pub started_ms: u64,
    /// #535: Unix-ms this agent last called ANY loomux MCP tool, stamped once
    /// at the `tools/call` dispatch funnel (`mcp::dispatch`) — so it means
    /// exactly "this agent's own process reached loomux", for every tool and
    /// every role. `0` = never called; monotone, never rewound.
    ///
    /// This is an **acknowledgment** clock, and deliberately not any of the
    /// three clocks that already exist:
    /// - `last_progress_ms` above is the two signals folded together and is
    ///   rewritten to `now` by pty *output growth* in three separate ticks
    ///   (`watchdog_tick`, `idle_tick_tick`, `compact_nudge_tick`). Repaint
    ///   noise above the activity floor advances it, so it cannot answer
    ///   "did the agent act", only "did the pane emit".
    /// - `note_agent_activity` (which writes `last_progress_ms`) is stamped
    ///   from exactly ONE tool, `message_orchestrator`, and is an explicit
    ///   no-op for `Role::Orchestrator` — but an orchestrator compacts and
    ///   gets re-grounded like anything else, so a watchdog-scoped signal
    ///   cannot serve this.
    /// - `DeliveryConfirmation` is loomux observing its own paste, which is
    ///   the unreliable signal #535 exists to stop relying on.
    ///
    /// Read by `reinject_acked`/`reinject_disposition`. In-memory only, seeded
    /// `0` on every construction: a restart spawns fresh agents rather than
    /// reviving old ones (the rev-4 B1 lesson in `compact_nudge_tick`), and a
    /// `0` seed cannot be mistaken for a fresh ack the way a `now_ms()` seed
    /// or a persisted value could. #524 made the *id* durable, not the
    /// agent — nothing here becomes carry-over-able because of it.
    pub last_mcp_activity_ms: u64,
    /// The actual agent CLI a **solo** pane (`role == Role::Solo`) is
    /// running, e.g. `"codex"`/`"gemini"` — the group-guardrails CLI
    /// resolution (`Guardrails::cli_for_block`) that every orchestration-group
    /// agent's delivery/usage code paths use cannot answer this for a solo
    /// pane, since `__solo__` is one shared group across panes running
    /// arbitrary, possibly-different CLIs. `None` for every non-solo agent —
    /// and that is the same statement as the sentence below, now that the
    /// resolver named above is the per-BLOCK one: a non-solo agent's CLI always
    /// comes from its block (#2167 made those two halves agree; this doc used
    /// to name `cli_for`, the per-CLASS resolver, and contradict itself). See
    /// `OrchRegistry::cli_for_agent`, the single read site.
    pub solo_cli: Option<String>,
    /// Rolling output tail captured at exit (#281), stripped of ANSI. The live
    /// pty's own ring is gone the instant it's reaped, which turned "why did a
    /// resumed session die silently" into a bare exit code with no way to ask
    /// for more — `agent_output_tail` falls back to this once the pty itself is
    /// gone. `None` until the agent exits (or for one still running).
    pub last_exit_tail: Option<String>,
    /// #533-B: who INITIATED this agent's termination, recorded at the
    /// moment the kill is issued and before the pty is touched — never
    /// derived afterwards from an exit code, an empty tail, or `expected`.
    /// `None` for a live agent and for every exit loomux did not initiate
    /// (a crash, a watchdog-driven death, an agent quitting on its own),
    /// which is exactly the set whose exit notice still PROMPTS the
    /// orchestrator. See [`ExitInitiator`] and [`exit_notice_route`].
    pub killed_by: Option<ExitInitiator>,
}

/// One pane that needs the human, pushed to the frontend as an `orch-attention`
/// event (the full current set each scan; the frontend badges panes by
/// `pty_id`). `reason`, most- to least-urgent:
/// - `held-dialog` — #946 Q4 / #1091 slice H: a blocking interactive dialog
///   is holding the ORCHESTRATOR's own delivery pipe, stranding every
///   delegate report queued behind it
/// - `blocked` — a worker reported it is blocked
/// - `provider-limit` — #2811 S5a: the account behind this pane's model is out
///   of budget and its CLI is sitting on the provider's refusal. Raised ONCE
///   per (group, provider) however many panes it stopped, and the only URGENT
///   reason here that no gesture inside the terminal can clear — the remedy is
///   billing, or a different `model:`. (`gate` is not terminal-clearable
///   either, but it is an amber decision on the human's own pace rather than a
///   wedged pane, which is the distinction this sentence is drawing.)
/// - `stranded` — a delivered prompt was never submitted (#496 PR-C): either
///   loomux is self-healing it, or it needs the human's Enter
/// - `waiting` — the pane is parked on a prompt (idle-with-prompt)
/// - `report`  — a worker reported done (awaiting the human's review/merge)
/// - `question` — this agent (orchestrator-only today) has a pending
///   `ask_human` row nobody has answered yet (#1091 slice D); DERIVED from
///   the `questions.json` registry each scan, never latched, so it clears
///   the instant the row is settled — answered, withdrawn or dismissed — but
///   it is the live-pane
///   PROJECTION of that registry (the asker's pane must still be running),
///   not the registry itself; a pending row against a stopped pane raises
///   no item here even though the registry still durably holds it
/// - `gate`    — this agent's task sits at a human merge gate on the board
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct AttentionItem {
    /// Empty for a plain (non-orchestration) pane, which is keyed only by
    /// `pty_id` — the human's hand-opened shells have no agent identity (#40).
    pub agent_id: String,
    /// Deliberately a `String` and **not** a [`GroupId`] (#904): the doc above
    /// is the reason — this field is legitimately EMPTY for a plain pane, and
    /// a `GroupId` cannot be empty by construction. That is the type doing its
    /// job: a slot whose empty value is meaningful is a display slot, not a
    /// group id, and it never reaches a path join. Attention items are read by
    /// the badge and the toast, nothing else.
    pub group: String,
    pub name: String,
    /// `None` for a plain pane (no orchestration role).
    pub role: Option<Role>,
    pub pty_id: Option<u32>,
    pub reason: &'static str,
    /// Short human phrase for the badge tooltip and the toast body.
    pub detail: String,
}

/// Durable roster entry (`agents.json` per group): which sessions belonged
/// to which role. This is what lets the session browser mark orchestrator/
/// worker sessions and restore a whole orchestration after loomux restarts.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentRecord {
    pub id: String,
    pub role: String,
    /// The workflow block this agent was spawned from (#222). Persisted so a
    /// session rejoin restores the agent's *identity* (its persona, CLI and
    /// model), not merely its capability class. Additive: a roster row written
    /// before blocks deserializes to empty, and the rejoin falls back to the
    /// class's default block.
    #[serde(default)]
    pub block: String,
    pub name: String,
    /// Precedence tier of `name` (#95r). Persisted so a session rejoin restores
    /// the human's rename AND its "human beats orchestrator" tier, not just the
    /// text. Additive: legacy rows without it deserialize to `Default::default`.
    #[serde(default)]
    pub name_source: NameSource,
    pub session: Option<String>,
    pub cwd: String,
    pub status: String,
    pub updated_ms: u64,
    /// The task/brief text this agent was spawned or resumed with (#1,
    /// session browser metadata — doubles as the session's "description/goal"
    /// the human sees, since loomux does not track those as separate fields
    /// from the assigned work). Additive: a roster row written before this
    /// field existed deserializes to empty, which the browser renders as "no
    /// recorded task" rather than fabricating one.
    #[serde(default)]
    pub task: String,
    /// The git branch this agent's work is associated with, when it has one
    /// (#1). See `AgentEntry::branch` for exactly when this is `Some`.
    /// Additive: absent on a pre-#1 roster row.
    #[serde(default)]
    pub branch: Option<String>,
    /// What KIND of pane was spawned (#2850) — `"structured"`, or absent
    /// for the PTY pane every roster written before this key carried.
    ///
    /// A record, never a control: nothing reads it to decide how to DRIVE a
    /// pane (this process knows that from its own registry), only to render
    /// it and to answer the question for a pane this process did not spawn
    /// — which is exactly the case a persisted roster exists for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_kind: Option<String>,
    /// The parent SESSION a forked agent's session started as a copy of
    /// (#3318 F2) — `AgentEntry::forked_from`'s durable twin. Additive in both
    /// directions: absent on every roster written before F2 and on every row
    /// that is not a fork, so an older loomux reading a newer roster ignores
    /// an unknown key and a newer one reading an older roster reads `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
}

/// Durable per-agent usage snapshot (one row of a group's usage store:
/// `usage.json`, plus `usage-live.json` for rows that have moved since it was
/// last written — `docs/design/usage-store.md`). Keyed by the CLI
/// session id when known (so a resumed session updates one row instead of
/// double-counting), else `agent:<id>`. Snapshots survive `kill_agent`/exit —
/// captured in `mark_dead` — so a group's lifetime cost keeps counting
/// recycled panes (issue #42).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UsageSnapshot {
    /// Stable identity: the CLI session id, or `agent:<id>` when there is none.
    pub key: String,
    pub agent_id: String,
    pub name: String,
    pub role: String,
    /// Where the figures came from: `transcript` (token-derived, exact tokens),
    /// `pi-transcript` (pi's own session file — exact tokens AND the dollar
    /// figure pi computed itself, #2126), `codex-transcript` (a codex rollout
    /// in the human's own store — exact tokens, dollars ESTIMATED here because
    /// codex records none, #2515), `session-db` (opencode's own
    /// `session` row — exact tokens AND its own dollar figure, #722),
    /// `stream` (a STRUCTURED pane, #2850 — the figures the harness REPORTED
    /// over its own protocol, which is why it is distinguishable from every
    /// scrape above rather than folded into one of them),
    /// `statusline` (last-resort parse of the CLI's own dollar figure), or
    /// `none` (nothing available yet).
    ///
    /// **Seven values, on SIX surfaces that must move together**: this doc,
    /// `AgentUsage.source`'s union in `src/orchestration.ts`, the enumeration
    /// in `docs/design/group-cost-tracking.md`, the `source`→`cli` table in
    /// `docs/design/orchestration-evals.md`, and TWO in
    /// `scripts/orch-scorecard.cjs`: `SOURCE_TO_CLI` (whose test pins it) and
    /// the H10 hazard entry, which states the same mapping in prose.
    ///
    /// This paragraph said THREE until #2850 added the seventh value, and the
    /// count was wrong TWICE on the way to six. The first sweep found five —
    /// the scorecard pair was never in the list. The second, re-run after a
    /// rebase and with `--include=*.cjs` actually in the pattern, found H10 as
    /// well. Both misses are the same shape: a surface nobody knows about is a
    /// surface nobody updates, and a sweep is only as wide as the globs it was
    /// run with and only valid for the base it was run on.
    ///
    /// The frontend's is a declared TYPE for a value that crosses the IPC seam
    /// untyped, so `tsc` cannot catch a value outside it and a narrowing
    /// written against a stale union is silently wrong. The scorecard's is a
    /// LOOKUP, and a missing key there degrades to `unknown` rather than
    /// failing — quiet in a different way. Adding an eighth means one entity
    /// grep (`grep -rn session-db --include=*.ts --include=*.rs --include=*.md
    /// --include=*.cjs`), not five guesses.
    ///
    /// **`stream` is deliberately absent from `SOURCE_TO_CLI`.** It names a
    /// transport, not a CLI: it is pi alone today only because pi is the only
    /// CLI with a structured driver, so mapping it would read a per-CLI
    /// identity off the wrong axis and go false when claude gains one.
    pub source: String,
    /// The workflow block this agent was spawned from (#2011 slice B, closing
    /// the `block` half of t-664). `role` above is the capability CLASS — four
    /// values — so it cannot tell `worker-std` from `worker-adv`, which is
    /// exactly the split every cost question here is actually about.
    ///
    /// Additive: a `usage.json` row written before this field existed
    /// deserializes to the empty string, which reads as "unknown block" rather
    /// than being guessed from `role`. Empty is a real answer and is rendered
    /// as one.
    #[serde(default)]
    pub block: String,
    /// The CLI that block runs (`claude`, `opencode`, `pi`, `codex`, …), as
    /// `Guardrails::cli_for_block` resolves it at the moment of the snapshot.
    ///
    /// Deliberately NOT derivable from `source` and never derived from it: the
    /// two answer different questions, and `source` takes `statusline` and
    /// `none` values off which no CLI can be read at all. Additive on the same
    /// terms as `block`.
    #[serde(default)]
    pub cli: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_tokens: u64,
    pub cache_read_tokens: u64,
    /// Dollar cost, or `None` when only tokens are known (unknown model, or a
    /// transcript-less agent whose statusline shows nothing).
    pub cost_usd: Option<f64>,
    /// true = dollars estimated from the price table; false = reported by the
    /// CLI's statusline (which reads $0.00 on subscription/Max accounts).
    pub estimated: bool,
    /// The model the usage panel names as "priced against" — the source's
    /// `SessionUsage::model`, which on claude is the best-priced pick rather
    /// than the latest turn's model.
    pub model: Option<String>,
    /// The model of the latest counted turn (`SessionUsage::current_model`):
    /// what a usage-series sample records, so the token chart's model split
    /// and switch marks follow the pane rather than the pricing pick (#3415).
    /// Additive: a `usage.json` row written before this field deserializes to
    /// `None`, and the sampler falls back to `model` for such a row (see
    /// `series_sample`).
    #[serde(default)]
    pub current_model: Option<String>,
    /// When this row was last refreshed. In memory that is the last tick that
    /// read the agent. ON DISK it is when the row's figures were last written,
    /// which is never earlier than when they last changed: a tick on which
    /// nothing else moved does not write the row just to restamp it (#3677).
    /// Per row it never goes backwards and moves strictly with every change to
    /// what persists, because the usage store orders a row held in both of its
    /// files by this field (`fold_usage_overlay`). Nothing else reads it.
    pub updated_ms: u64,
    /// When this row's counters last moved and what its last wake cost (#3407)
    /// — folded in [`OrchRegistry::merge_usage_entry`] from the reading this
    /// tick already made, never from a second read. Additive: a row written
    /// before the field existed reads as unknown, and the next growth fills it.
    #[serde(default)]
    pub activity: loomux_engine::cacheage::Activity,
    /// The context this session's first counted turn was sent
    /// (`SessionUsage::first_context_tokens`, #3831) — what the next-prompt
    /// estimate prices "the same prompt in a fresh agent" off. `None` where
    /// the source has no per-turn record.
    ///
    /// Additive in both directions, like `forked_from` on the roster: absent
    /// from every row written before the field and from every row with nothing
    /// to say, so an older build reading a newer file meets at most one key it
    /// does not know and ignores it, and a newer build reading an older file
    /// reads `None`. `a_usage_file_from_before_the_prompt_cost_fields_loads_unchanged`
    /// pins both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_context_tokens: Option<u64>,
    /// The prompt-cache lifetime (minutes) the session's own records show its
    /// last cache write was made with (`SessionUsage::detected_cache_ttl_minutes`,
    /// #3831) — the middle rung of `loomux_engine::cacheage::resolve_ttl`.
    /// Persisted with the row so that a tick whose fresh read came back empty
    /// (the merge keeps the stored row then) does not drop a pane back to its
    /// CLI's default TTL for that tick. Additive on `first_context_tokens`'s
    /// terms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_cache_ttl_minutes: Option<u32>,
}

/// What the usage-series sampler remembers about one group between ticks
/// (#2011 slice B).
///
/// In-memory only, and deliberately so. Everything here is a *decision input*
/// — "have I already written this row" — never data. A restart forgets it and
/// the next tick writes one fresh row per key, which is exactly right: the
/// file is the record, this is only what stops the app rewriting it once a
/// second.
#[derive(Default)]
pub(in crate::orchestration) struct SeriesState {
    /// The last sample WRITTEN, per usage key. Written, not computed: the
    /// bucket is measured from the row that actually landed, so a failed
    /// append does not silently start a five-minute hole.
    pub(in crate::orchestration) last: HashMap<String, usageseries::Sample>,
    /// The last fingerprint a mark was written for, or `None` before the first
    /// mark of this process's life for this group.
    pub(in crate::orchestration) fp: Option<usageseries::Fp>,
    /// Unix-ms the fingerprint was last COMPUTED (not last changed). The walk
    /// is bounded but not free, so it runs at most once per bucket — which is
    /// also the resolution a mark is worth to the plot.
    pub(in crate::orchestration) fp_checked_ms: u64,
}

/// Identity resolved from an MCP request's token header.
#[derive(Clone, Debug)]
pub struct Caller {
    pub agent_id: String,
    /// #904: validated. The MCP seam never takes a group as a tool *argument* —
    /// it resolves one from the caller's token — so this was already
    /// registry-provenance; carrying the type makes that structural rather than
    /// a fact you have to trace `resolve_token` to establish.
    pub group: GroupId,
    pub role: Role,
}

/// Normalize a caller-supplied pane name (#95r): trim, drop control characters
/// (so a pasted name can't smuggle newlines/escape codes into the pane title or
/// the roster JSON), and cap the length. Not a security boundary — the title is
/// rendered via `textContent`, never HTML — just hygiene. May return empty (an
/// all-control/whitespace name); callers decide what an empty result means.
pub(in crate::orchestration) fn sanitize_agent_name(name: &str) -> String {
    name.trim().chars().filter(|c| !c.is_control()).take(40).collect()
}

/// The counter value a minted agent id carries: `w-3` → 3, `rev-12` → 12,
/// `solo-7` → 7. `None` for anything that is not `<prefix>-<number>`.
///
/// Splits on the LAST `-` because a block prefix is not guaranteed to be one
/// token — `Role::prefix()` returns `rev` today, but the id format is
/// `{prefix}-{seq}` for whatever the prefix is, and only the tail is the
/// counter. Used to derive the #524 high-water floor from rosters written
/// before the counter file existed; deliberately total and lossless-in-doubt
/// (an unparseable tail contributes nothing rather than a guess).
pub(in crate::orchestration) fn agent_id_suffix(id: &str) -> Option<u32> {
    id.rsplit_once('-').and_then(|(_, tail)| tail.parse().ok())
}

thread_local! {
    /// How many groups have had their records read and parsed on THIS thread
    /// (#514). Bumped once per `merged_records` call — the one funnel through
    /// which a group's roster + full audit log is actually read, and so the
    /// unit of work the #479 group-hint fast path exists to avoid paying for
    /// every OTHER group.
    ///
    /// Monotonic and never reset: a reader takes a snapshot before the call
    /// it's measuring and subtracts, so there is no shared mutable state to
    /// clear and no ordering requirement between readers.
    ///
    /// Thread-local for the same reason as `sessions.rs`'s test seams: the
    /// default test harness runs each `#[test]` on its own OS thread, so a
    /// process-global counter would be polluted by whatever other tests
    /// happen to be scanning groups concurrently — which is exactly the
    /// nondeterminism a structural pin is meant to replace. Every lookup this
    /// measures (`session_roles`, `session_role_in_group`, and
    /// `resume_recorded_session`'s own record re-read) runs synchronously on
    /// its caller's thread.
    pub(in crate::orchestration) static GROUP_RECORD_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

