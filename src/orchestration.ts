// Orchestrator/worker groups, frontend half.
//
// The Rust backend owns the registry, guardrails, MCP server, persistence,
// and audit log; this module owns what only the frontend can do — open a
// visible pane when the backend asks for one (`orch-spawn-request`), report
// the resulting pty id back (`bind_agent`), badge/color panes by group and
// role, and focus panes on request.

import type { WakeCostReading } from "./cacheage";
import { reportHumanSession } from "./humansession";
import type { PromptCostInputs } from "./promptcost";
import { invoke, listen } from "./transport.ts";
import type { Grid } from "./grid";
import type { Pane, PaneEvents } from "./pane";
import { panesInGroup } from "./group";
import { badgeFor, forgetGroupMeta, type OrchRole } from "./orchbadge";
import { isSpawnRequestExpired, spawnsForGroup } from "./spawnexpiry";
import {
  agentForkCommand,
  forkPaneName,
  forkPremintsChild,
  forkTypedCommand,
  programFromRestore,
  sessionIdFromCommand,
} from "./panerestore";
import { forkMarker, forkMarkerNonce } from "./typedfork";
import { followAgyConversation } from "./agyhooklearn.ts";
import type { AutonomyState } from "./autonomy";
import type { NeedsYouView, OrchQuestion } from "./decisions";
import type { WorkflowEntry, WorkflowListing, WorkflowPreview } from "./roster";
import type { GroupViewMeta, ViewMeta } from "./viewstale";
import { showToast } from "./toast";
import { showContextMenu } from "./contextmenu";
import {
  buildPaneMenu,
  forkActionFor,
  forkClickRefusal,
  type PaneConnectState,
  type PaneMenuAction,
  type PendingConnect,
} from "./panemenu";
import { reduceConnect, channelBadge, dropIfStale } from "./channel";
import type { HeldReason } from "./heldbadge";
import { modal, promptModal } from "./modal";
import { quickMenuEntries, type QuickStatus } from "./quickchip.ts";
import type { QuickStartRequest } from "./quickmodel.ts";
import type { QuickRuns } from "./quickruns.ts";
import { promptForkName } from "./forkprompt";
import { sanitizePaneName } from "./forkname";
import { killPty, onPtyExit } from "./pty";
import { decodeBatch } from "./structuredview.ts";
import type { StructuredPaneView } from "./structuredpane";
import { withDeadline } from "./dirtystate";
import {
  promoteConfirmLines,
  promoteFailureText,
  promoteOffersRoster,
  promotePaneOptions,
  promoteRecoveryNote,
  type PromoteWorkflow,
} from "./promote";
import { readingsByPty, type QueueDepthReading } from "./queuebadge";
import { mailboxPanes, type MailboxChanged } from "./mailboxbadge";
import type { RecordedOrchestration } from "./orchlist";

export type { AutonomyState };
export type { WorkflowEntry, WorkflowListing, WorkflowPreview };

export type { OrchRole };
export type { RecordedOrchestration };
export { badgeFor, metaForGroup } from "./orchbadge";

/** Backend request to open (or spec to open) an agent pane. */
export interface OrchSpawnRequest {
  group_id: string;
  agent_id: string;
  role: OrchRole;
  name: string;
  cwd: string;
  command: string;
  /** Wall-clock Unix-ms after which a still-queued request must be dropped
   *  unserviced (#106): the backend's own bind wait has elapsed, so opening a
   *  pane now would spawn a zombie CLI against a torn-down config. See
   *  `isSpawnRequestExpired`. 0/absent from a legacy backend = never expires. */
  deadline_ms: number;
  /** Structured invocation for direct-CLI spawn (issue #78); the backend spawns
   *  the agent executable directly when it resolves, else falls back to
   *  `command`. Absent on payloads from an older backend. */
  argv?: string[];
  /** Extra per-pane env (#83): the gh-shim PATH + `LOOMUX_GROUP_DIR` that enforce
   *  the merge gate on agent panes. `[key, value]` pairs; absent on an older
   *  backend or for panes with nothing extra to inject. */
  env?: [string, string][];
  /** Open this pane straight into the dock instead of the visible split tree
   *  (#260) — backend-computed from role + the group's `spawn_expanded`
   *  setting (see `spawn_opens_minimized`): true for delegate roles by
   *  default, always false for the orchestrator's own pane. Absent/falsy on
   *  an older backend, which preserves the pre-#260 always-expand behavior. */
  minimized?: boolean;
}

/** Launcher-collected group settings; guardrails are enforced backend-side. */
export interface OrchestratorConfig {
  repo: string;
  /** "claude" | "copilot" — the group's default agent CLI, used as the
   *  fallback for any role whose per-role CLI is left blank. */
  agentCli: string;
  /** Per-role agent CLI (issue #4, mixed agent types). Each is a supported
   *  CLI id; the backend inherits `agentCli` when one is empty. */
  orchestratorCli: string;
  workerCli: string;
  reviewerCli: string;
  plannerCli: string;
  maxAgents: number;
  workerModel: string;
  reviewerModel: string;
  orchestratorModel: string;
  /** Model for the planner role (issue #47). */
  plannerModel: string;
  autoOps: boolean;
  /** Cost guardrail: auto-kill an idle worker/reviewer after this many
   *  minutes without a task (0 = disabled). */
  idleKillMinutes: number;
  /** Cost guardrail: cap on worker/reviewer spawns per rolling hour
   *  (0 = unlimited). */
  maxSpawnsPerHour: number;
  /** Recovery guardrail: nudge the orchestrator when a working agent goes
   *  silent (no output, no report) this many minutes (0 = disabled). */
  watchdogStallMinutes: number;
  /** Cost guardrail (#83): autonomous-era token budget applied at creation
   *  (0 = no cap). The backend `create_orchestration` command has no budget
   *  parameter, so `launchOrchestrator` applies this via `setAutonomyBudget`
   *  right after the group is created. */
  autonomyBudgetTokens: number;
  /** The advanced-orchestrator toggle (#222). OFF (the default) = the group
   *  ignores the repo's workflow file entirely and runs the four roles above
   *  — loomux's behavior before workflows existed, unchanged. ON = the repo's
   *  workflow file is loaded and validated, and ITS blocks are the roster (the
   *  per-role picks above then apply only as the CLI a block inherits when it
   *  names none). A launch choice, persisted with the group. */
  advancedOrchestrator: boolean;
  /** WHICH of the repo's workflows this group runs (#1689) — a name from
   *  {@link workflowList}, or omitted for `default` (`.orrerix/workflow.yml`).
   *
   *  Separate from {@link advancedOrchestrator}, which is the CONSENT: the
   *  toggle decides whether a repo-authored roster runs at all, and this decides
   *  only which file it comes from. A name sent with the toggle off is recorded
   *  and inert, exactly as the roster it names is — so turning the toggle on
   *  later comes back to the file the human chose rather than to `default`.
   *
   *  Optional, and the omission is the message: an absent key is the backend's
   *  `None`, which resolves to `default` — the pre-#1689 call unchanged, for
   *  every repo that declares one workflow and for every caller that has not
   *  learned to ask. */
  workflow?: string;
  /** Per-role thinking level / context window (#687), as ONE optional object —
   *  the backend's `RoleKnobs`, camelCase, every field optional. Empty (or the
   *  whole object omitted) means "no knob on any role", which is today's group
   *  byte for byte: the backend emits no `--effort` and no `[1m]` model suffix.
   *
   *  The launcher has already run each value through `selectorknobs.knobValue`,
   *  so a knob its CLI or model cannot carry arrives as "". The backend clamps
   *  again against each block's RESOLVED cli (`Guardrails::clamped`) — this is
   *  the belt to that braces, never the only check. */
  roleKnobs?: {
    orchestratorEffort: string;
    orchestratorContext: string;
    workerEffort: string;
    workerContext: string;
    reviewerEffort: string;
    reviewerContext: string;
    plannerEffort: string;
    plannerContext: string;
  };
}

/** One pane that needs the human, from the backend attention scan. `reason`
 *  is (most→least urgent) "held-dialog" | "blocked" | "provider-limit" |
 *  "dialog" | "stranded" | "waiting" | "report" | "question" | "gate" —
 *  #946 Q4 / #1091 slice H added "held-dialog" at the top; #1091 slice D added
 *  "question" between "report" and "gate"; #2811 S5a added "provider-limit"
 *  between "blocked" and "stranded"; #2850 S3b added "dialog" between
 *  "provider-limit" and "stranded". */
export interface AttentionItem {
  /** Empty for a plain (non-orchestration) pane, which is keyed only by pty_id. */
  agent_id: string;
  group: string;
  name: string;
  /** null for a plain pane (no orchestration role). */
  role: OrchRole | null;
  pty_id: number | null;
  reason: string;
  detail: string;
}

/** Loomux is currently withholding an outbound prompt delivery to this pane
 *  because it believes the human's own input occupies the CLI's input box
 *  (#246). Distinct from `AttentionItem`: attention flags a pane the human
 *  should look AT; this flags a pane loomux is NOT writing to right now. */
export interface DeliveryHeldEvent {
  agent_id: string;
  group: string;
  pty_id: number;
  reason: HeldReason;
  detail: string;
}

/** The human focused/handled an attention-badged pane: clear its latched
 *  report backend-side so the badge drops. */
export const ackAttention = (agentId: string): Promise<void> =>
  invoke("orch_ack_attention", { agentId });

/** The human explicitly dismissed a pane's "⚠ stuck prompt" chip (#825 M1): the
 *  deliberate gesture that releases a LATCHED stranded badge, valid for every
 *  blocker class — including the ones no reading of the pane can ever release.
 *
 *  Deliberately not `ackAttention`, which the frontend fires on pane focus: that
 *  gesture is ambiguous (the human focuses a pane to type in it), and a chip
 *  that may be the only trace of an unsubmitted prompt must not come down on an
 *  ambiguous signal. Takes the CHIP down and nothing else — no hold is
 *  released, no Enter is pressed. Resolves to whether a badge was actually up. */
export const dismissStranded = (agentId: string): Promise<boolean> =>
  invoke<boolean>("orch_dismiss_stranded", { agentId });

/** The cache-age chip's "Compact now" (#3407): asks the backend to type
 *  `/compact` into this agent's pane at its next idle moment, through the same
 *  path an agent's own `request_compact` takes. Resolves to the backend's
 *  one-line answer ("requested — …" / "queued — …"); rejects with its refusal
 *  (an agent outside this group, a dead one, a CLI with no `/compact`). */
export const requestCompact = (groupId: string, agentId: string): Promise<string> =>
  invoke<string>("orch_request_compact", { groupId, agentId });

/** Whether desktop notifications are enabled for a group. */
export const notifyEnabled = (groupId: string): Promise<boolean> =>
  invoke<boolean>("orch_notify_enabled", { groupId });

/** Enable/disable desktop notifications for a group (durable, per-group). */
export const setNotify = (groupId: string, enabled: boolean): Promise<void> =>
  invoke("orch_set_notify", { groupId, enabled });

/** Whether this group has opted OUT of the #260 minimize-on-spawn default
 *  (delegate panes open expanded, like before #260, instead of docked). */
export const spawnExpanded = (groupId: string): Promise<boolean> =>
  invoke<boolean>("orch_spawn_expanded", { groupId });

/** Opt a group in/out of the #260 minimize-on-spawn default (durable,
 *  per-group). `expanded=true` restores the pre-#260 always-expand behavior. */
export const setSpawnExpanded = (groupId: string, expanded: boolean): Promise<void> =>
  invoke("orch_set_spawn_expanded", { groupId, expanded });

/** Change a group's max live-agent cap on the fly (bounds-checked backend-side,
 *  durable, audited). Resolves to the applied value; rejects with the backend
 *  error string on an out-of-range value or unknown group. Lowering below the
 *  current live count blocks new spawns until attrition — it kills no one. */
export const setMaxAgents = (groupId: string, maxAgents: number): Promise<number> =>
  invoke<number>("orch_set_max_agents", { groupId, maxAgents });

/** Update the live context-escalation threshold; zero disables it. */
export const setCompactContextThreshold = (groupId: string, percent: number): Promise<number> =>
  invoke<number>("orch_set_compact_context_threshold", { groupId, percent });

/** Update the live quiet-lull compaction nudge interval; zero disables it. */
export const setCompactNudgeMinutes = (groupId: string, minutes: number): Promise<number> =>
  invoke<number>("orch_set_compact_nudge_minutes", { groupId, minutes });

/** Update the context floor for quiet-lull compaction nudges; zero opts out. */
export const setCompactNudgeMinContextPercent = (groupId: string, percent: number): Promise<number> =>
  invoke<number>("orch_set_compact_nudge_min_context_percent", { groupId, percent });

// ---------- autonomous mode (#83) ----------

/** Enable/disable autonomous idle-tick mode for a group (durable, audited).
 *  Enabling anchors the budget meter at the group's current spend; disabling is
 *  the explicit consent needed to resume after a budget suspension (re-enabling
 *  re-anchors). */
export const setAutonomous = (groupId: string, enabled: boolean): Promise<void> =>
  invoke("orch_set_autonomous", { groupId, enabled });

/** Enable/disable the auto-merge gate for a group (durable, audited). Default
 *  OFF = the human merges; ON lets the orchestrator merge an adequately-tested
 *  PR itself. The human-facing control frames this as its inverse — a "require
 *  approval" checkbox — so callers pass `enabled = auto_merge`, not the checkbox
 *  value (see `autoMergeFromApproval`). */
export const setAutoMerge = (groupId: string, enabled: boolean): Promise<void> =>
  invoke("orch_set_auto_merge", { groupId, enabled });

/** Enable/disable the auto-release gate for a group (#83), independent of
 *  auto-merge. Default OFF = releases/tags need a per-tag human grant; ON lets the
 *  orchestrator publish releases itself while autonomous. Rejects enable unless
 *  autonomous is on (the follow-on UI locks the checkbox accordingly). */
export const setAutoRelease = (groupId: string, enabled: boolean): Promise<void> =>
  invoke("orch_set_auto_release", { groupId, enabled });

/** Enable/disable full autonomy for a group (#778): the orchestrator self-selects
 *  eligible work on its idle tick instead of waiting for the opt-in label funnel.
 *  A dependent toggle of autonomous like auto-release — enabling is rejected while
 *  autonomous is off, and autonomous-off or a budget suspension force-clears it.
 *
 *  `goal` is opaque: loomux captures, normalizes and echoes it (into the toggle
 *  notice and the orchestrator's kickoff config), never parses or scores it. Pass
 *  "" for no goal. Enabling again with a DIFFERENT goal re-aims the mode rather
 *  than no-opping, so callers send it on every enable — and only when it actually
 *  changed (see `goalCommit`), since each call delivers a notice into the
 *  orchestrator's pane. */
export const setFullAutonomy = (
  groupId: string,
  enabled: boolean,
  goal: string
): Promise<void> => invoke("orch_set_full_autonomy", { groupId, enabled, goal });

/** Enable/disable supervised dangerous mode (#83): the human, present and
 *  supervising, authorizes the orchestrator to merge/release itself WITHOUT
 *  autonomous mode. Mutually exclusive with autonomous — rejects enable while
 *  autonomous is on; enabling autonomous force-clears it. */
export const setDangerousMode = (groupId: string, enabled: boolean): Promise<void> =>
  invoke("orch_set_dangerous_mode", { groupId, enabled });

/** Set a group's autonomous-era token budget (0 = no cap; durable, audited).
 *  Resolves to the applied value. Does not move the enable-time anchor, so
 *  raising the budget after a suspension lets the human resume without losing
 *  already-counted spend. */
export const setAutonomyBudget = (groupId: string, tokens: number): Promise<number> =>
  invoke<number>("orch_set_autonomy_budget", { groupId, tokens });

/** The whole autonomous-mode panel state in one read: toggles, budget, its
 *  enable-time anchor, the spend metered since enable (`null` when off),
 *  `suspended` (budget enforcer turned autonomy off), and the idle-tick
 *  observability (status, countdown, minutes/floor knobs). */
export const autonomyState = (groupId: string): Promise<AutonomyState | null> =>
  invoke<AutonomyState | null>("orch_autonomy", { groupId });

/** Set a group's idle-tick window in minutes (0 → backend default 5; clamped
 *  1..1440; durable, audited). Resolves to the applied value. */
export const setIdleTickMinutes = (groupId: string, minutes: number): Promise<number> =>
  invoke<number>("orch_set_idle_tick_minutes", { groupId, minutes });

/** Set a group's idle-tick activity floor in bytes — output below this per
 *  interval counts as idle, making the quiet clock repaint-tolerant (0 → backend
 *  default 2048; clamped 1..1MiB; durable, audited). Resolves to the applied value. */
export const setIdleActivityFloor = (groupId: string, bytes: number): Promise<number> =>
  invoke<number>("orch_set_idle_activity_floor", { groupId, bytes });

// ---------- human decisions (#946 Q1 engine, #1091 panel) ----------

/** Every row of the group's `questions.json`, in file order — pending and
 *  settled alike, exactly as stored.
 *
 *  Deliberately NOT the MCP `list_questions` projection: the command's return
 *  type is a bare list, with nowhere to put that projection's omitted count,
 *  so the split and the cap happen in `decisions.ts` where the panel can also
 *  SAY how many settled rows it dropped. A read failure — no file, a malformed
 *  one, a group id the backend refuses — arrives as an empty list rather than
 *  a rejection, the same degrade `orch_tasks` takes: the panel shows nothing
 *  instead of throwing. Nothing WRITES through this path, so the loud read
 *  that protects the file from a read-modify-write on unparseable input is
 *  untouched by that. */
export const questionsList = (groupId: string): Promise<OrchQuestion[]> =>
  invoke<OrchQuestion[]>("orch_questions_list", { groupId });

/** Settle a pending question with the human's decision, from the app's own
 *  webview.
 *
 *  **There is no `source` argument, and that absence is the trust boundary.**
 *  Who answered is a property of this entry point — the backend hard-codes
 *  `AnswerSource::Webview` — not something a caller states about itself, which
 *  is why no agent can impersonate a human even if some future path reached
 *  the command. Rejects with the backend's own message when the row is already
 *  settled or the answer fails validation (empty, or over the 2000-character
 *  cap, which it REFUSES rather than truncating — `decisions.ts` mirrors that
 *  bound so the human is stopped before the click, not after it). */
export const answerQuestion = (groupId: string, id: string, answer: string): Promise<void> =>
  invoke("orch_question_answer", { groupId, id, answer });

/** Settle a pending question because the human says it no longer matters
 *  (#2137) — a DISMISSAL, which is not an answer.
 *
 *  **There is no `source` argument**, `answerQuestion`'s trust boundary for its
 *  reason, and the backend hard-codes a `DismissSource::Webview` that is a
 *  *separate* closed enum from the answer one: which surfaces may decide and
 *  which may merely clear are two decisions, not one.
 *
 *  The row settles as `dismissed` and carries no `answer`, ever. The
 *  orchestrator is told in words that nothing was decided, so it releases the
 *  hold rather than reading a decision into it, and re-asks only if it still
 *  needs one.
 *
 *  `reason` is optional and must be `null` rather than `""` when the human
 *  typed nothing — unlike a resolve note, a blank one is not an error here
 *  (the backend takes `None`), but sending `""` would ask the backend to store
 *  an empty string as a reason. `dismissReason` in `decisions.ts` is the one
 *  place that mapping happens. Rejects with the backend's own message when the
 *  row is already settled or the reason is over its cap, which it REFUSES
 *  rather than truncating. */
export const dismissQuestion = (
  groupId: string,
  id: string,
  reason: string | null = null
): Promise<void> => invoke("orch_question_dismiss", { groupId, id, reason });

// ---------- needs-you items (#1151 slice A engine, slice C panel) ----------

/** The group's `needs-you.json` rows AND the clear-completed watermark, in one
 *  round trip.
 *
 *  **One call, not two, and that is the contract rather than a convenience.**
 *  The panel hides settled rows stamped at or before the watermark, so a
 *  separately-fetched stamp would let it render this second's rows against last
 *  second's watermark and flash back a row the human had just cleared.
 *
 *  Uncapped: both retention limits already bound the file (`OPEN_MAX`,
 *  `RESOLVED_RETAINED`), and a cap whose size the caller cannot see is the
 *  silent truncation this feature refuses. A read failure — no file, a
 *  malformed one, a group id the backend refuses — arrives as an empty view
 *  rather than a rejection, the same degrade `orch_tasks` and
 *  `orch_questions_list` take. Nothing WRITES through this path, so the loud
 *  read that protects the file from a read-modify-write on unparseable input is
 *  untouched by that. */
export const needsYouList = (groupId: string): Promise<NeedsYouView> =>
  invoke<NeedsYouView>("orch_needs_you_list", { groupId });

/** The human closes out one item, from the app's own webview.
 *
 *  **There is no `source` argument, and that absence is the trust boundary** —
 *  `answerQuestion`'s shape, for the same reason. Who resolved a row is a
 *  property of this entry point (the backend hard-codes `ResolveSource::Webview`),
 *  not something a caller states about itself, and no MCP tool reaches the
 *  resolve method at all: an agent that wants its own ask gone has
 *  `withdraw_attention`, which settles it *visibly* as a withdrawal.
 *
 *  `note` is optional and must be `null` rather than `""` when the human typed
 *  nothing — the backend REFUSES an empty note (`validate_resolution`), because
 *  a note-less resolve is the quiet tidy and deliberately delivers no pane
 *  notice, while a note is sanitized and delivered to the orchestrator.
 *  `resolveNote` in `decisions.ts` is the one place that mapping happens.
 *
 *  **Resolving does not move the task.** It clears the attention row; the board
 *  keeps whatever status it had. */
export const resolveNeedsYou = (
  groupId: string,
  id: string,
  note: string | null = null
): Promise<void> => invoke("orch_needs_you_resolve", { groupId, id, note });

/** The human clears one item because it no longer matters (#2137).
 *
 *  `resolveNeedsYou`'s shape and trust boundary, with two differences the
 *  caller can see. It settles the row as `dismissed:webview` rather than
 *  `webview`, which is what keeps "I looked" and "this was not worth looking
 *  at" distinguishable for ever in `resolved_by`. And it ALWAYS delivers a
 *  pane notice, reason or no reason, where a note-less resolve deliberately
 *  delivers none — a dismissal is news to the agent that raised the ask, and
 *  the only signal it will ever get.
 *
 *  **Dismissing does not move the task**, exactly as resolving does not. */
export const dismissNeedsYou = (
  groupId: string,
  id: string,
  reason: string | null = null
): Promise<void> => invoke("orch_needs_you_dismiss", { groupId, id, reason });

/** "Clear completed": stamp this group's watermark, and resolve to the new
 *  stamp so the panel can apply it without a second read.
 *
 *  **Deletes nothing and mutates no row.** The backend never opens
 *  `needs-you.json` on this path at all, which is what makes "clears the UI,
 *  persists on disk" structural rather than a promise — and why an OPEN row
 *  cannot be affected by it: there is nothing in the path that could touch one.
 *  The choice survives a restart, because it is a marker file rather than
 *  session state. It emits no change event (no row changed), so the caller
 *  applies the returned stamp itself. */
export const clearNeedsYou = (groupId: string): Promise<number> =>
  invoke<number>("orch_needs_you_clear", { groupId });

// ---------- human merge / release grants (#83) ----------

/** Approve a merge-gate task: flip it done, write a one-time merge grant for its
 *  PR, and deliver the optional `comment` to the orchestrator with the grant
 *  (null = grant only, no note). Resolves to the updated task (callers that only
 *  need success can ignore it). The grant is single-use and expires after ~30
 *  min — see `grantMerge`. `comment` is optional so pre-existing callers that
 *  approved without a note keep working. */
export const approveTask = (
  groupId: string,
  id: string,
  comment: string | null = null
): Promise<unknown> => invoke("orch_approve_task", { groupId, id, comment });

/** One item of a bulk approval: a board task id plus the human's optional note
 *  for that specific task (null = no note). */
export interface ApproveItem {
  id: string;
  comment: string | null;
}

/** Approve several merge-gate tasks in one action (#507): each item is flipped
 *  done and gets its OWN one-time merge grant — the same single-use, ~30-min,
 *  per-PR authority `approveTask` issues, issued once per item, with no bulk
 *  grant object anywhere. What changes is delivery: the orchestrator gets ONE
 *  consolidated notice naming every granted PR and carrying every per-task
 *  note, instead of the N separate prompts N single approves would queue.
 *
 *  All-or-nothing: if any id is missing or no longer at the merge gate the
 *  call rejects having granted nothing, so a board that shifted under the
 *  human's selection can never yield a partly-authorized batch. Resolves to
 *  the updated tasks. */
export const approveTasks = (groupId: string, items: readonly ApproveItem[]): Promise<unknown> =>
  invoke("orch_approve_tasks", { groupId, items });

/** Issue a one-time human merge grant for a PR directly (board-independent path):
 *  authorizes exactly one default-branch merge of that PR, single-use and
 *  expiring after ~30 min. Optional `comment` is delivered to the orchestrator.
 *  Human-only (no MCP tool can write a grant). Resolves to the grant nonce. */
export const grantMerge = (
  groupId: string,
  pr: string,
  comment: string | null = null
): Promise<number> => invoke<number>("orch_grant_merge", { groupId, pr, comment });

/** Issue a human release grant: authorizes the whole release pipeline for `tag`
 *  (GH release + npm) — the tag push, the release create/edit, and the release
 *  notes — for a ~90-min window, not a single command (#438). Bounded by that
 *  tag and that window: no other tag, no other release, nothing after expiry,
 *  and NOT the version-bump PR's merge. Releases are NEVER blanket-allowed by
 *  autonomous mode, so this explicit grant is the only path. Optional `comment`
 *  is delivered to the orchestrator. Human-only. */
export const grantRelease = (
  groupId: string,
  tag: string,
  comment: string | null = null
): Promise<void> => invoke("orch_grant_release", { groupId, tag, comment });

/** Agent ids the backend cancelled via `orch-spawn-cancelled` (its bind wait
 *  timed out) whose pane may still be mid-open (#106), mapped to the group the
 *  cancel named. Consulted in `openAgentPane` right before binding so a
 *  live-but-slow frontend drops a request the bind-timeout already tore down,
 *  instead of leaving a zombie. The value (group id) exists only so
 *  `orch-group-ended` can sweep a group's stranded entries — see
 *  `spawnsForGroup` (#1316): a cancel for a request already dropped as expired
 *  never reaches `openAgentPane`'s `finally`, which is this map's only other
 *  delete, so without the sweep such an id is stranded for the life of the
 *  window. */
const cancelledSpawns = new Map<string, string>();

/** Close a pane we opened for a spawn that turned out to be stale, killing the
 *  CLI it booted against a now-deleted config, and tell the human briefly.
 *  Idempotent: when both the cancel event and the late-bind rejection fire for
 *  the same spawn, the second call finds the pane already gone and does nothing
 *  — no double close, no duplicate "discarded" toast (#106 rev-49). Killing the
 *  pty reaps its CLI descendants via the pane's Job Object (#107), so the stray
 *  agent process tree is fully torn down, not just the visible pane. */
function discardStalePane(grid: Grid, pane: Pane): void {
  if (!grid.allPanes().includes(pane)) return;
  grid.closePane(pane, true);
  showToast("stale spawn request discarded", "info");
}

async function openAgentPane(
  grid: Grid,
  paneEvents: PaneEvents,
  req: OrchSpawnRequest,
  // Orchestrator-driven spawns open in the background so they don't yank focus
  // from the pane the human is typing in (#117). Human-initiated paths (session
  // restore, launching an orchestrator) pass false to focus the new pane.
  background: boolean,
  // #478: when the human split an existing tab and picked "orchestrator" in
  // that split's setup pane, `launchOrchestrator` passes that pane here so
  // its launch converts it IN PLACE (same in-place-conversion pattern
  // `startFromWelcome` already gives the other PTY-backed welcome-form kinds
  // — terminal, agent) instead of opening a brand-new pane elsewhere in the
  // grid. Undefined for every other spawn path (backend-driven delegate
  // spawns, session-browser resume), which keeps opening a fresh pane as
  // before.
  existingPane?: Pane
): Promise<void> {
  const paneOpts = {
    name: req.name,
    cwd: req.cwd,
    command: req.command,
    argv: req.argv,
    env: req.env,
    badge: badgeFor(req),
    orchGroup: req.group_id,
    orchRole: req.role,
    orchAgent: req.agent_id,
    // Record the session id the backend embedded in the command (#194.5) so
    // capture() persists it — a group resume then restores exactly the captured
    // members from their own sessions, not the full historical roster.
    sessionId: sessionIdFromCommand(req.command, req.argv ?? null) ?? undefined,
    background,
  };
  const dir = grid.paneCount >= 2 ? "column" : "row";
  let pane: Pane;
  if (existingPane) {
    // #478: land THIS pane's launch in the setup pane the split gesture
    // already placed, rather than computing a fresh slot from `dir` — the
    // orchestrator's own pane is never minimized (`spawn_opens_minimized`,
    // spawnpolicy.rs), so `req.minimized` can't be true here and there's nothing to
    // branch on. `startFromWelcome` is the same in-place-conversion primitive
    // the terminal and agent welcome-form kinds already use for a PTY-backed
    // pane (main.ts) — files/editor/git/workflow are a different, content-only
    // kind and convert via `startContent` instead.
    await existingPane.startFromWelcome(paneOpts);
    pane = existingPane;
  } else {
    // The backend already decided this pane should open minimized (#260: a
    // delegate role, group hasn't opted out) — `openPaneMinimized` lands it
    // straight in the dock instead of a real tree slot, so it never renders a
    // full-size frame before folding (#387) or resizes its PTY to a layout size
    // the human never sees.
    pane = req.minimized
      ? await grid.openPaneMinimized(paneOpts, paneEvents, dir)
      : await grid.openPane(paneOpts, paneEvents, dir);
  }
  try {
    // A failed spawn (ptyId null) has no pty to bind; it times out backend-side.
    if (pane.ptyId === null) return;
    // A cancel that landed while the pane was opening (#106): the backend bind
    // already timed out and cleaned up, so don't bind — discard the fresh pane.
    if (cancelledSpawns.has(req.agent_id)) {
      discardStalePane(grid, pane);
      return;
    }
    // Report the pty so the backend can unblock the spawner and type the kickoff.
    try {
      await invoke("bind_agent", { agentId: req.agent_id, ptyId: pane.ptyId });
      // Rehydrate a channel chip that predates this pane (#271: a rejoin/respawn
      // while its channel is still live in the registry) — see hydratePaneChannel.
      void hydratePaneChannel(pane, req.group_id, req.agent_id);
    } catch {
      // Late bind (#106): the backend's bind wait timed out and removed the
      // pending bind, so this rejects ("no pending bind for agent …"). Handle it
      // rather than leaking an unhandled-rejection toast — the pane is a zombie
      // (its CLI booted against a deleted config), so close it with a brief
      // notice. Belt-and-braces behind the deadline drop and the cancel event.
      discardStalePane(grid, pane);
    }
  } finally {
    // Whichever path we took, this request is now resolved — clear any cancel
    // note so `cancelledSpawns` can't accumulate stale ids across a run, even
    // on the race where the cancel arrives mid-bind (#106 rev-49).
    cancelledSpawns.delete(req.agent_id);
  }
}

/** Where an orchestration event should act: a grid and the pane-events to open
 *  panes into it. With project tabs (#63) there are N grids (one per tab). */
export interface OrchTarget {
  grid: Grid;
  paneEvents: PaneEvents;
}

/** The tab layer, as the orchestration event router sees it (#63). Its
 *  implementation (main.ts, over TabManager) owns tab creation/switching; this
 *  module owns the backend-event plumbing and calls into it. Keeping the
 *  interface here means orchestration.ts has no dependency on the concrete tabs
 *  module (avoids a cycle) while every event routes to the right tab. */
export interface OrchWiring {
  /** Grid+events a group's spawns open into. Creates and binds a project tab on
   *  first sight of the group (named from the spawn request / repo). */
  targetForGroup(req: OrchSpawnRequest): OrchTarget;
  /** Locate a pane by pty across ALL tabs (rename, cancel sweep). */
  findByPty(ptyId: number): Pane | undefined;
  /** Every grid across every tab (spawn-cancel sweep, group-ended close). */
  allGrids(): Grid[];
  /** Focus the pane for `ptyId`, switching to its tab first (orch-focus). */
  focusPty(ptyId: number): void;
  /** Apply an attention scan across all tabs: badge each pane by its pty AND
   *  badge the tab-bar entry of any tab that owns a needs-attention pty. */
  applyAttention(items: AttentionItem[]): void;
  /** Bind `groupId` to the tab `pane` already lives in (#407): a promoted pane
   *  stays exactly where the human right-clicked it, so its group has to be
   *  routed to THAT tab — otherwise `targetForGroup` sees an unknown group on the
   *  first delegate spawn and opens a second tab for it, away from the
   *  orchestrator that asked for the worker. The launched-group paths do the same
   *  thing at the tab they create (`launchOrchestratorTab`). */
  bindGroupForPane(pane: Pane, groupId: string): void;
  /** Forget `groupId`'s tab route once its group has ended (#1316): the tab
   *  itself commonly stays open (the human keeps it after a group ends), so
   *  without this the routing map would keep the binding for the life of the
   *  window. Only unroutes the group — never closes or touches the tab. */
  forgetGroup(groupId: string): void;
  /** Persist the current tab/layout snapshot (#1563). `persistTabs` lives in
   *  main.ts behind the `tabs.onChange` subscription, and an `orch-session-learned`
   *  adoption changes a pane's captured `sessionId` without changing the tab SET —
   *  so nothing in that subscription fires for it.
   *
   *  The #440 reconciler (`reconcileSessionIds`, main.ts) needs the same write
   *  after its own `adoptSessionId` pass and calls `persistTabs` DIRECTLY — it
   *  lives in that module, so it never needed a hook. This is the same
   *  FUNCTION reached from a module that cannot see it, not the same hook; a
   *  no-op when the encoded snapshot is unchanged. */
  persistLayout(): void;
  /** Force a tab-strip re-render (#271): channel membership is derived live from
   *  each pane's state (tabcounts.ts), not tracked in a maintained per-tab map the
   *  way attention is, so there is no setter that already triggers one. Called
   *  after every `orch-channel` event so the tab-strip dot doesn't wait for the
   *  next 4s status poll. */
  refreshTabBar(): void;
  /** Open a NEW agent pane beside `source`, running `command` (#3318 F1's
   *  fork gesture).
   *
   *  A hook rather than an inline open for the same reason `persistLayout` is
   *  one: the whole of what a solo agent pane needs at open — the grid, its
   *  pane events, and the `stripSoloMcpFlags` + `orch_solo_prepare` re-mint that
   *  gives it a channel identity of its own — lives in main.ts, and a second
   *  copy of it here would be a second answer to one question.
   *
   *  `forkOf` is the parent session id, recorded on the new pane: it is that
   *  pane's provenance AND the gate that discharges the one-shot fork flag out
   *  of every later capture (`PersistedPane.forkOf`). Resolves whether the
 *  pane actually OPENED — a lead's self-fork acks the backend with it. */
  openForkedPane(source: Pane, opts: {
    name: string;
    cwd: string;
    command?: string;
    argv?: string[];
    sessionId?: string;
    forkOf: string;
    /** #3318 F2: the source was a LEAD pane, so its line carries the lead's
     *  identity (and its `--disallowedTools Agent` marker), which the child
     *  sheds before it is re-minted as a plain Solo pane — never a lead. */
    sourceWasLead?: boolean;
    /** #3898: a TYPED fork (copilot) — `/fork <marker>` is typed into the
     *  pane once it opens (`typeForkInto`). */
    typedFork?: { marker: string };
  }): Promise<boolean>;
}

/** The tab layer, kept for the paths that aren't backend events (#407's promote
 *  binds its new group to the tab its pane is already in). Set once by
 *  `initOrchestration`; null only before startup has run. */
let orchWiring: OrchWiring | null = null;

/** Wire backend→frontend orchestration events. Call once at startup,
 *  before any orchestrator can be launched. */
export function initOrchestration(wiring: OrchWiring): void {
  orchWiring = wiring;
  void listen<OrchSpawnRequest>("orch-spawn-request", ({ payload }) => {
    // Drop a request whose backend bind wait already elapsed while this
    // frontend was stalled (#106): servicing it now would open a zombie pane
    // against a torn-down config. Breadcrumb-visible console line, no toast —
    // the human never asked for this pane directly, so a toast would be noise.
    if (isSpawnRequestExpired(payload.deadline_ms ?? 0, Date.now())) {
      console.warn(
        `[orrerix] dropped expired spawn request agent=${payload.agent_id} ` +
          `group=${payload.group_id} deadline_ms=${payload.deadline_ms}`
      );
      return;
    }
    // Route the spawn to the group's own tab (creating one on first sight).
    // Background open so it doesn't steal focus from where the human is typing
    // (#117). Focus/attention/rename later locate this pane by scanning live
    // panes across tabs (findByPty), so there's no per-pty binding to maintain.
    const { grid, paneEvents } = wiring.targetForGroup(payload);
    void openAgentPane(grid, paneEvents, payload, true);
  });
  // The backend's bind wait for a spawn timed out (#106): it cleaned up the
  // minted config and pending bind. Remember the agent so an in-flight
  // openAgentPane drops it before binding, and close any pane already opened
  // for it (in whichever tab) so a live frontend doesn't leave a zombie.
  void listen<{ group_id: string; agent_id: string }>(
    "orch-spawn-cancelled",
    ({ payload }) => {
      cancelledSpawns.set(payload.agent_id, payload.group_id);
      for (const grid of wiring.allGrids()) {
        for (const pane of grid.allPanes()) {
          if (pane.orchAgentId === payload.agent_id) discardStalePane(grid, pane);
        }
      }
    }
  );
  // A session id the BACKEND learned (#1563). copilot and opencode accept no
  // pre-minted id, so theirs is discovered after boot by the backend's session
  // watcher and written to the roster — and until this listener existed, that was
  // the end of it: the PANE never heard, `Pane.capture()` wrote `sessionId: null`
  // into tabs.json, and the group's dormant Resume card next boot said there was
  // no captured orchestrator session for a session that plainly existed.
  //
  // Adopted through `adoptSessionId`, the #440 primitive built for exactly "an id
  // loomux did not mint": null->id only, and a no-op once a pane carries one. So a
  // second event for an already-bound pane changes nothing here even though the
  // backend refuses to send one — two independent reasons, neither relied on alone.
  //
  // Deliberately NOT gated on `hasForkSession`, unlike the reconciler and the D2
  // card. That exclusion exists because those two INFER an id — from a transcript
  // match, or from the command line — and `--fork-session` makes the inferred id
  // wrong. This id was OBSERVED: the backend watched the process create that
  // session in the CLI's own store. Since #3318 F2 that is exactly how a codex
  // or opencode DELEGATE fork's child id arrives — its pane runs a fork line,
  // and the watcher saw the child appear — so this is the one adoption a
  // forking line should get.
  //
  // Swept across every tab by agent id, the same shape `orch-spawn-cancelled`
  // above uses: a group's panes are not confined to one grid.
  // #3318 F2: a LEAD asked (`fork_session` on its own id) to fork its own pane.
  // The child is a Solo pane for the human — never a second lead — and that
  // gesture already exists here, so the backend asks for it rather than
  // opening a pane of its own. Built through `forkActionFor`, i.e. held to
  // exactly the rules a right-click on the same pane is, from the pane's state
  // NOW; a refusal is a toast, since the lead's own tool call has already
  // returned.
  //
  // NEVER silent (review round 1): a request for a pane this window does not
  // have — the lead's tab closed, or the lead is in another window — is a
  // refusal like any other, toasted AND acked, so the backend's
  // `agent-fork-requested` row always gains an outcome beside it.
  void listen<{ group_id: string; agent_id: string; name?: string }>("orch-fork-solo-request", ({ payload }) => {
    let source: Pane | null = null;
    for (const grid of wiring.allGrids()) {
      for (const pane of grid.allPanes()) {
        if (pane.orchAgentId === payload.agent_id) source = pane;
      }
    }
    const built = forkActionFor(source ? paneConnectState(source) : null);
    const ack = (opened: boolean, detail: string): void => {
      void orchForkSoloResult(payload.group_id, payload.agent_id, opened, detail).catch(() => {
        /* best-effort: the toast already told the human */
      });
    };
    if ("refusal" in built || source === null) {
      const why = "refusal" in built ? built.refusal : "the lead's pane is not open in this window";
      showToast(`Can't open the fork your lead asked for: ${why}`, "error");
      ack(false, why);
      return;
    }
    // #3368: the lead's `fork_session(name)` — blank takes the default. No
    // prompt: an agent asked, and there is no human mid-gesture to ask.
    void forkPaneSession(source, built.action, payload.name).then((r) => ack(r.opened, r.why));
  });
  void listen<{ group_id: string; agent_id: string; session_id: string }>(
    "orch-session-learned",
    ({ payload }) => {
      if (!payload.session_id) return;
      let adopted = false;
      for (const grid of wiring.allGrids()) {
        for (const pane of grid.allPanes()) {
          if (pane.orchAgentId !== payload.agent_id) continue;
          if (pane.sessionId !== null) continue;
          pane.adoptSessionId(payload.session_id);
          adopted = true;
        }
      }
      // Only when something actually moved: `persistLayout` dedups on the encoded
      // snapshot anyway, but an event for a pane this window does not own (a
      // delegate in another window, a pane already closed) should not reach it.
      if (adopted) wiring.persistLayout();
    }
  );
  // Focus: switch to the pane's TAB first, then focus the pane (#63).
  void listen<{ agent_id: string; pty_id: number | null }>("orch-focus", ({ payload }) => {
    if (payload.pty_id === null) return;
    wiring.focusPty(payload.pty_id);
  });
  // The orchestrator (or a human rename echoed back) renamed an agent pane
  // (#95r): retitle it in whichever tab it lives. The backend only emits renames
  // it accepted under the precedence ladder, so a human-owned title never
  // arrives back as an orchestrator override — no frontend guard. Idempotent.
  void listen<{ agent_id: string; pty_id: number | null; name: string }>(
    "orch-rename",
    ({ payload }) => {
      if (payload.pty_id === null) return;
      wiring.findByPty(payload.pty_id)?.setName(payload.name);
    }
  );
  // Attention routing: the backend pushes the full current set of panes that
  // need the human every scan. Applied across ALL tabs — a hidden tab's blocked
  // agent must still badge its tab strip entry (#63) — reusing the same
  // attention.ts mapping the pane header and dock chip use. Also covers plain
  // panes keyed only by pty (#40), not just orchestration agents.
  void listen<AttentionItem[]>("orch-attention", ({ payload }) => {
    wiring.applyAttention(payload);
  });
  // Delivery-held badge (#246): the moment loomux starts withholding a prompt
  // because the pane's box looks human-occupied, badge it right there in the
  // header — naming what's held (the reason) and clearing the instant the
  // backend resolves the hold (delivered or aborted), via its own paired
  // event rather than a frontend timer racing the backend's actual cap.
  void listen<DeliveryHeldEvent>("orch-delivery-held", ({ payload }) => {
    wiring.findByPty(payload.pty_id)?.setHeld(payload.reason, payload.detail);
  });
  void listen<{ pty_id: number }>("orch-delivery-held-cleared", ({ payload }) => {
    wiring.findByPty(payload.pty_id)?.setHeld(null);
  });
  // Delivery-queue depth (#814): the backend pushes the FULL set of panes that
  // currently have something queued, so a pane's ABSENCE from the payload is
  // how a drained queue is reported — there is no paired "cleared" event to
  // miss, and a lost push self-corrects on the next one. Applied across all
  // tabs for the same reason attention routing is: a hidden tab's stalled queue
  // is still the thing the human needs to see, and a docked pane mirrors it onto
  // its dock chip.
  //
  // No bound of its own here (see test/perfpolicy.test.ts's row): the backend
  // does not emit an unchanged set, so this O(panes) sweep runs only when
  // something actually moved, and `setQueueDepth` is idempotent on the reading
  // besides.
  void listen<QueueDepthReading[]>("orch-queue-depth", ({ payload }) => {
    const byPty = readingsByPty(payload);
    for (const grid of wiring.allGrids()) {
      for (const pane of grid.allPanes()) {
        const pty = pane.ptyId;
        pane.setQueueDepth(pty === null ? null : byPty.get(pty) ?? null);
      }
    }
  });
  // Unread mail on the manager pane (#1161 M5). The backend emits the WHOLE
  // current count on every mailbox write — a post and a `check_mail` alike — so
  // there is no paired "cleared" event to miss and a dropped push self-corrects
  // on the next one, the same shape `orch-queue-depth` above relies on.
  //
  // Applied across every tab, for the reason attention routing is: the manager
  // pane is the human's own interface to the group, and it is exactly the pane
  // they are NOT looking at while the fleet works. Routed through `mailboxPanes`
  // rather than `panesInGroup`, because the payload names a group and a group
  // holds the orchestrator's pane and every delegate's — see that function for
  // why the role test is the addressing scheme and not tidying.
  void listen<MailboxChanged>("orch-mailbox-changed", ({ payload }) => {
    for (const grid of wiring.allGrids()) {
      for (const pane of mailboxPanes(grid.allPanes(), payload.group_id)) {
        pane.setMailUnread(payload.unread);
      }
    }
  });
  // #3723: a quick run moved on the backend's own account — a task began or
  // finished, the run was held. This is what wakes an IDLE described run's
  // chip: an idle run is not polled (a pane left waiting costs no timer), so
  // without it the chip would read `quick · idle` all through the next task.
  // Only a run this window already shows is re-read; one it has never painted
  // has no chip here to keep honest, and reading it would start polling it.
  void listen<{ group_id: string }>("orch-quick-changed", ({ payload }) => {
    if (quickRuns?.statusOf(payload.group_id)) void quickRuns.refresh(payload.group_id);
  });
  // End-orchestration: the backend has already killed the group's agents, so
  // close their (now-dead) panes across every tab rather than leaving a screen
  // of dead terminals — the pane-by-pane ✕-clicking this action replaces.
  void listen<{ group_id: string }>("orch-group-ended", ({ payload }) => {
    let kept = 0;
    for (const grid of wiring.allGrids()) {
      // allPanes(): a minimized group pane must be closed too, or it would
      // linger in the dock (with a live agent) after its group ends.
      for (const pane of panesInGroup(grid.allPanes(), payload.group_id)) {
        // …unless the human left unsaved edits in that pane's Alt+F editor (#219).
        // Ending a group is a deliberate, confirmed act — but what it is deliberately
        // destroying is AGENTS, not the human's own half-written file, and the two got
        // conflated because both live in the same pane. The agent is already dead, so
        // keeping the pane costs nothing; disposing it costs work nobody agreed to lose.
        // The pane stays with its exit banner (which says the editor is unsaved), and
        // closing it later asks like any human close. Same rule the PTY-exit reaper
        // follows — automatic teardown never destroys a buffer.
        if (pane.hasUnsavedWork()) {
          kept++;
          continue;
        }
        grid.closePane(pane, false);
      }
    }
    if (kept > 0) {
      showToast(
        kept === 1
          ? "Group ended. One pane stayed open — it has unsaved edits in its file editor."
          : `Group ended. ${kept} panes stayed open — they have unsaved edits in their file editors.`,
        "info"
      );
    }
    // Prune the three module-level maps this ended group can no longer add to
    // (#1316): its color assignment, its tab route (the tab itself commonly
    // stays open — only the group is gone), and any spawn cancel stranded by
    // the race spawnsForGroup's doc comment describes. This narrows the #106
    // guard in `openAgentPane` (`cancelledSpawns.has(req.agent_id)`, below two
    // awaits): an entry this sweep removes while that pane-open is still
    // in-flight now falls through to `bind_agent` instead of being dropped
    // there — safe, because the backend's bind wait has already timed out to
    // produce the cancel that got it into this map, so `bind_agent` rejects
    // and the existing `discardStalePane` catch (plus this same handler's own
    // `panesInGroup` close, a few lines up) still tears the pane down; the
    // only observable delta is a silent discard becoming a discard-with-toast.
    forgetGroupMeta(payload.group_id);
    wiring.forgetGroup(payload.group_id);
    for (const agentId of spawnsForGroup(cancelledSpawns, payload.group_id)) {
      cancelledSpawns.delete(agentId);
    }
  });
  // Cross-workspace channel membership (#271): the backend pushes the current
  // membership on every connect/join/disconnect/teardown. Matched across ALL
  // tabs by agent id — the SAME cross-tab match `orch-spawn-cancelled` above
  // uses — since agent ids are globally unique in the registry (orchbadge.ts).
  void listen<OrchChannelEvent>("orch-channel", ({ payload }) => {
    applyChannelEvent(payload, wiring);
  });
  // The structured pane's event stream (#2891 / harness-adapters.md §5.6). One
  // batch per pane per 16 ms, carrying at most 64 events or 64 KiB — the same
  // coalescer that bounds `pty-output`, because it is the same sink.
  //
  // The handler is O(1): the batch is handed to the registered view for that
  // agent, which folds it into its projection and sets a dirty flag. NOTHING is
  // rendered here — one rAF per frame does that, however many batches land in it
  // (P5, `test/perfpolicy.test.ts`'s row for this event).
  //
  // An event for an agent with no structured pane open is DROPPED, not queued: the
  // transcript of record is the per-pane event log on disk (§4.1), and a pane
  // opening later replays from that rather than from a backlog this window held.
  void listen<PaneEventBatch>("orch-pane-event", ({ payload }) => {
    const view = structuredPanes.get(payload.agent_id);
    if (!view) return;
    // DECODE, never cast (#2891 S4). `decodeBatch` refuses a payload spelling
    // this contract does not allow — the class of defect that shipped a
    // `{"Value":…}` settlement nothing could read — and DROPS the offender
    // rather than the batch: the other 63 events are fine and the transcript is
    // what the human is watching. An unrecognised `kind` is not a refusal; it
    // passes through and the projection files it as a notice (§1.2's additive
    // rule), so a newer engine never loses a batch to this.
    const { events, rejected } = decodeBatch(payload.events);
    for (const e of rejected) {
      console.warn(`[orrerix] dropped a malformed pane event for ${payload.agent_id}: ${e.message}`);
    }
    view.apply(events);
  });
}

/** One `orch-pane-event` batch (§5.6). `events` are `HarnessEvent`s as they
 *  serialize, plus orrerix's own `delivery` — the one thing in the stream the
 *  agent did not produce, tagged distinctly so a harness cannot forge one. */
export interface PaneEventBatch {
  group_id: string;
  agent_id: string;
  /** RAW, deliberately. Typing this `ProjectionInput[]` would be the same
   *  unchecked assertion the `as` cast was — the wire is JSON and this build's
   *  belief about its shape is what `decodeBatch` exists to stop taking on
   *  faith. */
  events: unknown[];
}

/** Live structured panes, by agent id.
 *
 *  A REGISTRY rather than a scan over every pane in every tab, which is what the
 *  neighbouring lifecycle listeners do. Those fire a handful of times per pane;
 *  this one fires up to 60 times a second PER PANE, so a scan would be O(panes)
 *  per event and O(panes²) per second across a tiled group — the exact shape
 *  INV-3 exists to keep out of the webview's one thread.
 *
 *  It is not a cache in front of a scan (#1625): there is no other path to a
 *  structured view, so there is nothing it can answer less of. Registration is
 *  the pane's own lifecycle — `startContent` in, `notifyPaneDisposed` out — so an
 *  entry cannot outlive the view it names. */
const structuredPanes = new Map<string, StructuredPaneView>();

/** Bind a structured pane to the agent whose stream fills it. Called by
 *  `Pane.startContent`; replacing an existing entry is legal (a pane respawned in
 *  place) and drops the old view, which is already disposed by then. */
export function registerStructuredPane(agentId: string, view: StructuredPaneView): void {
  structuredPanes.set(agentId, view);
}

/**
 * Settle a pending dialog or permission request (harness-adapters.md §3.5).
 *
 * **Every agent may be asked. No agent may ever answer.** That is not enforced
 * here and cannot be: this is the WEBVIEW, and the caller's identity is a
 * property of the ENTRY POINT rather than an argument — a button in the human's
 * own window is the trusted path, exactly as `questions.json` is. The backend
 * command `answer_pane_ui` is the boundary, and the slice that builds it owes the
 * boundary test that ends in a positive control settling one through this path.
 *
 * Reaches the engine through `transport.ts` like every other capability
 * (constraint 5) — `test/transport.test.ts` fails the build otherwise.
 */
export function answerPaneUi(req: {
  groupId: string;
  agentId: string;
  requestId: string;
  /** `permission` settles a §3.2 policy request, `ui` a §3.5 extension dialog.
   *  They are NOT conflated: a permission is a tool-policy decision and a dialog
   *  is arbitrary extension text, and §3.5 refuses to run one through the other's
   *  ladder. */
  channel: "permission" | "ui";
  answer: string;
}): Promise<void> {
  return invoke<void>("answer_pane_ui", {
    groupId: req.groupId,
    agentId: req.agentId,
    requestId: req.requestId,
    channel: req.channel,
    answer: req.answer,
  });
}

/** Apply one `orch-channel` event across every open pane in every tab.
 *
 *  - `connected`: `members` is the channel's FULL current membership (a fresh
 *    2-party channel, or a third pane joining an existing one) — set/refresh the
 *    chip on every matching pane.
 *  - `disconnected`: `members` is who's left (still active) — refresh their
 *    chips (a departed peer changes the tooltip) and clear the pane named in
 *    `agent`.
 *  - `closed`: membership dropped below 2, so the backend tore the WHOLE channel
 *    down — `members` (0 or 1 stranded leftover) plus `agent` (the disconnector)
 *    are both cleared; there is no "still active" set. */
function applyChannelEvent(payload: OrchChannelEvent, wiring: OrchWiring): void {
  const activeIds = payload.kind === "closed" ? new Set<string>() : new Set(payload.members.map((m) => m.agent_id));
  const clearIds = new Set<string>();
  if (payload.agent) clearIds.add(payload.agent);
  if (payload.kind === "closed") for (const m of payload.members) clearIds.add(m.agent_id);

  for (const grid of wiring.allGrids()) {
    for (const pane of grid.allPanes()) {
      // #271 W3 addendum: a standalone pane's channel agent id lives on the
      // dedicated `channelAgent` carrier, not `orchAgentId` — check both.
      const agentId = pane.orchAgentId ?? pane.channelAgentAgentId;
      if (!agentId) continue;
      if (activeIds.has(agentId)) {
        pane.setConnected(channelBadge(payload.channel_id, payload.display_number, payload.members, agentId));
      } else if (clearIds.has(agentId)) {
        pane.setConnected(null);
      }
    }
  }
  if (payload.kind === "closed" && payload.agent) {
    showToast(`Channel ${payload.channel_id} closed — a peer disconnected.`, "info");
  } else if (payload.kind === "updated") {
    showToast(`Channel ${payload.channel_id}'s sender changed to ${payload.sender ?? "?"}.`, "info");
  }
  wiring.refreshTabBar();
}

// ---------- pane connect-menu wiring (#271, human-only OPT-IN gesture) ----------
//
// There is at most one armed connect source live at a time, globally, across every
// tab — module-level state, mirroring `cancelledSpawns` above (also DOM/backend
// glue state that doesn't belong in a pure module). `reduceConnect` (channel.ts) is
// the pure state-transition function; this is just the DOM/backend shell around it:
// build the menu, dispatch the fired action, make the backend call, toast errors.

let pendingConnect: PendingConnect | null = null;
let pendingPane: Pane | null = null;

// ---------- quick task (#3679) ----------

/** Start a quick run: mints its group and records the run. It opens NO pane —
 *  bind the tab to the returned group, then ask for the first step
 *  (`quickControl(group, "step")`), because a new pane is placed by the group
 *  its tab is bound to. */
export const quickStart = (req: QuickStartRequest): Promise<{ group_id: string; state: string }> =>
  invoke<{ group_id: string; state: string }>("orch_quick_start", { req });

/** Where a group's quick run stands. A pure read backend-side. */
export const quickStatus = (groupId: string): Promise<QuickStatus> =>
  invoke<QuickStatus>("orch_quick_status", { groupId });

/** Every quick run that has not ended, newest first, each with its `repo` —
 *  what the launcher's Quick task form lists so a run can be resumed or
 *  stopped when no pane of it is left. A pure read backend-side. */
export const quickList = (): Promise<QuickStatus[]> => invoke<QuickStatus[]>("orch_quick_list");

/** The words `orch_quick_control` takes. `step` opens whatever pane the run is
 *  owed; the other four are the human's own verbs. */
export type QuickAction = "step" | "stop" | "resume" | "handoff" | "note";

/** Act on a quick run. Answers the run's status afterwards — or, for `note`,
 *  whether the note was typed into a pane (`typed`) and how many are waiting
 *  for the next brief (`pending`). */
export const quickControl = (
  groupId: string,
  action: QuickAction,
  text?: string
): Promise<QuickStatus & { typed?: boolean; pending?: number }> =>
  invoke("orch_quick_control", { groupId, action, text: text ?? null });

/** The window's quick runs, handed over by main.ts once it has built them.
 *  Module state rather than an import because `QuickRuns` is constructed with
 *  the tab layer's own `apply`, which this module does not have. */
let quickRuns: QuickRuns | null = null;
export function setQuickRuns(runs: QuickRuns): void {
  quickRuns = runs;
}

function quickMenuFor(group: string | null): PaneConnectState["quick"] {
  const entries = quickMenuEntries(quickRuns?.statusOf(group) ?? null);
  return group && entries.length ? { group, entries } : null;
}

/** Run one of the pane menu's quick-run items. A note is asked for first; every
 *  other verb answers the run's new status, which is painted at once rather
 *  than waiting for the poll. */
async function runQuickControl(group: string, action: Exclude<QuickAction, "step">): Promise<void> {
  let text: string | undefined;
  if (action === "note") {
    const typed = await promptModal({
      title: "Add note to run",
      body: "The note is typed into the pane that is working now, and carried again in the next step's brief.",
      label: "Note",
      affirm: "Add note",
      validate: (v) => (v.trim() ? null : "A note needs some text."),
    });
    if (typed === null) return;
    text = typed;
  }
  try {
    const out = await quickControl(group, action, text);
    if (action === "note") {
      showToast(
        out.typed ? "Note added — typed into the working pane." : "Note added — it rides the next step's brief.",
        "info"
      );
      await quickRuns?.refresh(group);
    } else {
      quickRuns?.accept(group, out);
    }
  } catch (err) {
    showToast(`Quick run: ${String(err)}`, "error");
  }
}

function paneConnectState(pane: Pane): PaneConnectState {
  // #271 W3 addendum: an orchestration-group pane's identity always wins when
  // present; a standalone pane's channel identity lives on the SEPARATE
  // `channelAgent` carrier (never `orchGroup`/`orchAgent` — that would light
  // up the full orchestration chrome for a plain standalone pane). Every
  // orchestration-group agent (orchestrator/worker/reviewer/planner) is
  // minted with a token at spawn, so it can always be the sender; a
  // standalone pane's `canSend` reflects whatever `orch_solo_prepare`/
  // `orch_solo_adopt` actually gave it.
  const group = pane.orchGroupId ?? pane.channelAgentGroupId;
  const agentId = pane.orchAgentId ?? pane.channelAgentAgentId;
  const role = pane.orchRole ?? pane.channelAgentRole;
  const canSend = pane.orchGroupId !== null ? true : pane.channelAgentCanSend;
  const badge = pane.channelBadge;
  return {
    group,
    agentId,
    name: pane.name,
    role,
    channelId: pane.channelId,
    canSend,
    watched: pane.watched,
    terminal: !pane.isContent, // #3894: a content pane's xterm is never shown, so nothing to reset
    welcome: pane.isWelcome, // a launcher pane has nothing to go back from
    quick: quickMenuFor(pane.orchGroupId),
    senderId: badge?.senderId ?? null,
    senderName: badge?.senderName ?? null,
    // #407: the promote gesture's inputs, read straight off the pane. Not
    // channel state — these decide a DIFFERENT item on the same menu.
    // `pane.isAgentPane` is deliberately NOT among them: a recognized `agentCli`
    // already implies a launched command (both derive from `spawnCommand`), so
    // carrying it would be a weaker copy of the same fact — see `promoteItem`.
    agentCli: pane.agentCli,
    sessionId: pane.sessionId,
    workdir: pane.workdir,
    // #3318 F1: and the LINE the fork is built by rewriting — bound here,
    // at menu-build time, for `PaneMenuAction`'s stated reason.
    command: pane.launchLine.command,
    argv: pane.launchLine.argv,
  };
}

function setPending(next: PendingConnect | null, source: Pane | null): void {
  pendingPane?.setPendingConnect(false);
  pendingConnect = next;
  pendingPane = next ? source : null;
  pendingPane?.setPendingConnect(true);
}

/** Release the armed connect source when its pane is torn down (#1301).
 *
 *  `dropStalePending` below already drops a disposed pane — but only when
 *  something re-reads the pending state, i.e. the next time a human opens a
 *  pane menu. Arm a connect, close that pane, and open no menu again, and the
 *  module holds the disposed `Pane` (terminal buffer and all) indefinitely.
 *  Bounded at one pane, which is still tens of MB of xterm buffer, and the fix
 *  is a call the pane already makes for `voiceController`. Named for that
 *  precedent so the two teardown notifications read as one pattern. */
export function notifyPaneDisposed(pane: Pane): void {
  if (pendingPane === pane) setPending(null, null);
  // #2891: drop the structured-pane registration with the pane, so a batch for a
  // closed pane reaches a disposed view rather than being applied to one. Keyed by
  // the pane's OWN view, never by the agent id alone: a pane respawned in place has
  // already registered its replacement under that id, and an id-aimed delete here
  // would unregister the live one.
  for (const [agentId, view] of structuredPanes) {
    if (view === pane.structuredView) structuredPanes.delete(agentId);
  }
}

/** Drop a stale armed source (review finding #286-1) before it can render a
 *  menu label naming a pane that's gone. `channel.ts`'s `dropIfStale` is the
 *  pure decision (unit-tested: alive → unchanged, dead → null); this is just
 *  the DOM shell supplying the one fact it can't observe itself
 *  (`Pane.isDisposed`) and applying the result. */
function dropStalePending(): void {
  if (pendingPane && dropIfStale(pendingConnect, !pendingPane.isDisposed) === null) {
    setPending(null, null);
  }
}

/** The reserved standalone pseudo-group id — mirrors solopane.rs's `SOLO_GROUP`
 *  constant (#271 W3 addendum, part A1). */
export const SOLO_GROUP = "__solo__";

/** Adopt-on-connect (#271 W3 addendum, part A3): on the FIRST Connect gesture
 *  against an agent pane with no channel identity yet — launched before this
 *  feature, or on a CLI the launcher didn't eagerly mint one for — register it
 *  as a delivery-only member so it stops hitting `NOT_CAPABLE_REASON`. A no-op
 *  for a pane that already has an identity (orchestration OR channelAgent), and
 *  for a shell/content pane (`!pane.isAgentPane`) — those stay not-capable, per
 *  the addendum's Worker-split note. Best-effort: a failed adopt just leaves the
 *  menu showing `NOT_CAPABLE_REASON` this time, retried on the next right-click. */
export async function adoptIfEligible(pane: Pane): Promise<void> {
  if (pane.orchGroupId || pane.channelAgentAgentId) return;
  if (!pane.isAgentPane || pane.ptyId === null) return;
  try {
    // The pane's CLI and session go with the adoption, so the usage row reads the
    // pane's own transcript store rather than the class default (#3837 review N1).
    const { agent_id } = await soloAdopt(pane.ptyId, pane.name, pane.workdir ?? "", pane.agentCli, pane.sessionId);
    // Adopted panes are ALWAYS delivery-only (soloAdopt mints no token) — see
    // `OrchRegistry::solo_adopt`.
    pane.setChannelAgent({ group: SOLO_GROUP, agentId: agent_id, role: "solo", canSend: false });
    reportHumanSession(pane);
  } catch {
    /* best-effort — falls back to NOT_CAPABLE this time */
  }
}

/** Right-click on a pane header (#271): show the Connect/Disconnect menu built
 *  from this pane's current state and the (global, cross-tab) armed connect
 *  source. Wired from `PaneEvents.onPaneContextMenu`. */
export async function showPaneConnectMenu(pane: Pane, x: number, y: number): Promise<void> {
  dropStalePending();
  await adoptIfEligible(pane);
  const items = buildPaneMenu(paneConnectState(pane), pendingConnect);
  showContextMenu(x, y, items, (action) => void handlePaneMenuAction(action, pane));
}

/** The pane's own channel chip was clicked (#271's one-click "easy close").
 *  Wired from `PaneEvents.onDisconnectChannel`. */
export function disconnectPaneChannel(pane: Pane): void {
  const group = pane.orchGroupId ?? pane.channelAgentGroupId;
  const agentId = pane.orchAgentId ?? pane.channelAgentAgentId;
  if (!group || !agentId) return;
  const state = paneConnectState(pane);
  void handlePaneMenuAction(
    { kind: "disconnect", pane: { group, agentId, name: pane.name, canSend: state.canSend, senderId: state.senderId, senderName: state.senderName, channelId: state.channelId } },
    pane
  );
}

/** Esc cancels an in-progress connect gesture from anywhere — a no-op if
 *  nothing is armed. Wired from main.ts's global keydown handler. */
export function cancelPendingConnect(): void {
  if (!pendingConnect) return;
  setPending(null, null);
}

async function handlePaneMenuAction(action: PaneMenuAction, pane: Pane): Promise<void> {
  // #3319, BEFORE `reduceConnect`: a watch is a purely local mark on one pane
  // — no backend call, no channel state, nothing an agent can observe. Leaving
  // here rather than adding a no-op arm there keeps `reduceConnect` a total
  // function over the actions that really are about connecting.
  if (action.kind === "toggle-watch") {
    const now = pane.toggleWatched();
    showToast(now ? `Watching "${pane.name}".` : `No longer watching "${pane.name}".`, "info");
    return;
  }
  // #3894's terminal-mode reset and "Back to launcher" act on this pane alone, so they leave here too.
  if (action.kind === "reset-terminal-modes") return showToast(pane.resetTerminalModes(), "info");
  if (action.kind === "back-to-launcher") return pane.backToLauncher();
  // #3679: a quick run's controls are not connect actions either — they act on
  // a group, not on a channel — so they leave before the reducer for the same
  // reason the watch does.
  if (action.kind === "quick-control") {
    await runQuickControl(action.group, action.action);
    return;
  }
  const { pending, effect } = reduceConnect(action, pendingConnect);
  // #407: promotion is not a connect action — `reduceConnect` only clears an arm
  // pointing at the identity this promotion retires (see its `promote` case), and
  // the gesture itself runs below.
  if (action.kind === "promote") {
    if (pending === null) setPending(null, null);
    await promotePaneToOrchestrator(pane, action);
    return;
  }
  // #3318 F1: like `promote` above, a fork is not a connect action — it
  // neither arms nor completes anything, and `reduceConnect` leaves `pending`
  // exactly as it was, so an in-progress connect gesture elsewhere survives a
  // fork here.
  //
  // #3368: the name first. The prompt is an optional rename pre-filled with the
  // default, so Enter or Esc both fork; only its ✕ (or a click away) does not.
  // Everything `forkPaneSession` re-reads at the click it still re-reads after
  // the prompt, so the time spent naming cannot fork a session that moved.
  if (action.kind === "fork") {
    const asked = await promptForkName(pane.el, forkPaneName(action.sourceName));
    if (!asked.fork) return;
    await forkPaneSession(pane, action, asked.name);
    return;
  }
  // #3318 F2: a delegate's fork is the backend's — the same registry method an
  // orchestrator's `fork_session` reaches, so its refusals (a drive-owned pane,
  // a session not yet recorded) read the same here as they do to an agent. The
  // child pane arrives through the ordinary `orch-spawn-request`.
  if (action.kind === "fork-delegate") {
    // #3368: the same prompt, the same default — `fork_agent`'s own default is
    // `<source> (fork)` too, so a name left alone reads the same either route.
    const asked = await promptForkName(pane.el, forkPaneName(action.sourceName));
    if (!asked.fork) return;
    try {
      const forked = await orchForkAgent(action.group, action.agentId, asked.name);
      showToast(`Forked “${action.sourceName}” into “${forked.name}” — the original is untouched.`, "info");
    } catch (err) {
      showToast(`Fork failed: ${String(err)}`, "error");
    }
    return;
  }
  // Only "connect-arm" legitimately introduces a NEW pending source pane — every
  // other action either leaves `pending` exactly as it was (a disconnect of some
  // UNRELATED pane while a different one is armed elsewhere: `pane` here is the
  // disconnect target, not the armed pane, so it must never become `pendingPane`)
  // or clears it to null (cancel, complete, or a disconnect that WAS the armed
  // source). Passing `pane` in the unchanged case would move the pulsing "armed"
  // outline onto the wrong pane.
  if (action.kind === "connect-arm") setPending(pending, pane);
  else if (pending === null) setPending(null, null);
  switch (effect.kind) {
    case "none":
      if (action.kind === "connect-arm") {
        showToast(`Connecting ${action.source.name}… right-click another pane to complete, Esc to cancel.`, "info");
      } else if (action.kind === "connect-cancel") {
        showToast("Connect cancelled.", "info");
      }
      return;
    case "connect":
      try {
        await channelConnect(effect.from.group, effect.from.agentId, effect.to.group, effect.to.agentId, effect.senderAgent);
      } catch (err) {
        showToast(`Connect failed: ${String(err)}`, "error");
      }
      return;
    case "disconnect":
      try {
        await channelDisconnect(effect.group, effect.agentId);
      } catch (err) {
        showToast(`Disconnect failed: ${String(err)}`, "error");
      }
      return;
    case "set-sender":
      try {
        await channelSetSender(effect.channelId, effect.newSenderAgent);
      } catch (err) {
        showToast(`Making this pane the sender failed: ${String(err)}`, "error");
      }
      return;
  }
}

// ---------- fork a pane's session (#3318 F1) ----------

/** Panes with a fork in flight. Same re-entry guard, and the same reasoning, as
 *  `promotionsInFlight`: the window here is the `openForkedPane` round trip, and
 *  a double-click inside it would open TWO children of one parent, each having
 *  minted its own id. Bounded rather than corrupting — the parent is untouched
 *  either way — but two panes nobody asked for is not a good outcome to leave
 *  reachable. */
const forksInFlight = new Set<Pane>();

/** Fork this pane's session into a new pane (#3318 F1).
 *
 *  Everything that can refuse does so BEFORE anything is opened, and nothing
 *  here touches the SOURCE pane at all: that is the gesture's whole contract
 *  ("the parent continues"), and it is what makes a failed fork a no-op rather
 *  than a half-move. There is no kill, no relaunch and no confirm dialog — a
 *  fork adds a pane and takes nothing away, so unlike a promotion it has
 *  nothing to warn about.
 *
 *  The child's session id is minted HERE, before the pane opens, and handed to
 *  the CLI on the line where its fork can name one (`forkPremintsChild`: pi,
 *  and claude per `FORK_PREMINTS_CHILD_ID`). `crypto.randomUUID` is the
 *  webview's Web Crypto, not a getrandom crate — CLAUDE.md constraint 2
 *  governs `src-tauri` Rust only — and it is the same mint the launcher
 *  already uses for a fresh claude pane's `--session-id`. */
async function forkPaneSession(
  pane: Pane,
  action: Extract<PaneMenuAction, { kind: "fork" }>,
  /** The fork's pane name (#3368) — the prompt's answer, or a lead's
   *  `fork_session(name)`. Blank takes the default, `<source> (fork)`. */
  name?: string
): Promise<{ opened: boolean; why: string }> {
  if (forksInFlight.has(pane)) return { opened: false, why: "a fork of this pane is already in flight" };
  forksInFlight.add(pane);
  try {
    // #3331 item 1: the menu bound the session when it OPENED. Re-read the
    // pane now, and refuse if what the fork line is built from has moved —
    // forking the captured id would fork a conversation the pane is no longer
    // having. The line itself is re-read too, for the same reason.
    const parent = (await followAgyConversation(pane)) ?? action.sessionId; // #3930: the conversation the pane is on
    const moved = forkClickRefusal({ sessionId: parent, cli: action.cli }, { sessionId: pane.sessionId, agentCli: pane.agentCli });
    if (moved) {
      showToast(`Can't fork “${action.sourceName}”: ${moved}`, "error");
      return { opened: false, why: moved };
    }
    const now = pane.launchLine;
    if (!now.command?.trim() && !now.argv?.length) {
      showToast(`Can't fork “${action.sourceName}”: its launch line is no longer recorded.`, "error");
      return { opened: false, why: "its launch line is no longer recorded" };
    }
    const childId = crypto.randomUUID();
    const line = agentForkCommand(now.command, now.argv, parent, childId);
    if (!line) {
      // The menu already refuses a CLI with no fork seam, so reaching here means
      // the pane's CLI changed under an open menu. Say so rather than opening a
      // pane whose line carries a flag its CLI does not know.
      showToast(`Can't fork this pane: loomux has no fork for ${action.cli}.`, "error");
      return { opened: false, why: `no fork for ${action.cli}` };
    }
    // The name goes in as the pane's own name — the one the header's rename
    // edits and `tabs.json`/`sessionlog.json` record — never a second store.
    // Through `sanitizePaneName` whichever way it arrived (the prompt, a
    // lead's `fork_session(name)`, or the derived default off a long source
    // name): one rule for every input, the backend's own.
    const paneName = sanitizePaneName(name ?? "") || sanitizePaneName(forkPaneName(action.sourceName));
    // #3898: a TYPED fork (copilot) names its child, and is learned, by a marker.
    const typed = forkTypedCommand(programFromRestore(now.command, now.argv)) !== null;
    const typedFork = typed ? { marker: forkMarker(paneName, forkMarkerNonce()) } : undefined;
    const opened = (await orchWiring?.openForkedPane(pane, {
      name: paneName,
      cwd: action.workdir,
      command: line.command,
      argv: line.argv,
      // #3318 F2: recorded only where the CLI's fork NAMES the child (pi, and
      // claude per L1). codex's and opencode's child is theirs to mint, and
      // the reconciler learns it — recording the unused mint would give the
      // pane an id it is not running under.
      sessionId: forkPremintsChild(programFromRestore(now.command, now.argv)) ? childId : undefined,
      forkOf: parent,
      sourceWasLead: action.sourceWasLead,
      typedFork,
    })) ?? false;
    return { opened, why: opened ? "" : "the pane could not be opened" };
  } catch (err) {
    showToast(`Fork failed: ${String(err)}`, "error");
    return { opened: false, why: String(err) };
  } finally {
    forksInFlight.delete(pane);
  }
}

// ---------- promote a standalone pane to orchestrator (#407) ----------

/** The promote knobs the modal collects. A deliberate SUBSET of the launcher's
 *  config — `PromoteConfig` backend-side, whose every other field defaults — and
 *  camelCase because that's what its `#[serde(rename_all = "camelCase")]` reads.
 *  Omitting a field means "the default", so this object stays the size of the
 *  dialog rather than the size of the launcher. */
interface PromoteRequest {
  advancedOrchestrator: boolean;
  /** The `__solo__` identity the promotion retires, or "" when the pane never
   *  got one (the backend treats empty as "nothing to retire"). */
  soloAgentId: string;
}

/** Promote a standalone claude pane to the orchestrator of a real group, reusing
 *  its own CLI session (#407). Returns the same `SpawnRequest` every orchestrator
 *  launch returns — the frontend relaunches the pane from it.
 *
 *  Refuses with a `promote-<tag>:`-prefixed message, BEFORE creating, retiring or
 *  killing anything (see the design note): a refusal leaves the running pane
 *  exactly as it was, which is what makes it safe to call this first. */
const promoteToOrchestrator = (
  repo: string,
  sessionId: string,
  cli: string,
  config: PromoteRequest
): Promise<OrchSpawnRequest> =>
  invoke<OrchSpawnRequest>("promote_to_orchestrator", { repo, sessionId, cli, config });

/** How long to wait for the promoted pane's OLD process to actually exit before
 *  spawning the `--resume`. The CLI must have finished flushing its transcript
 *  first — that transcript is the whole point of the gesture.
 *
 *  On expiry the promotion proceeds anyway rather than aborting: the group is
 *  already created and the process already killed, so the only alternative is a
 *  pane left dead holding nothing. A resume that reads a transcript missing its
 *  final turn is recoverable; a pane with no session at all is not. */
const PROMOTE_EXIT_WAIT_MS = 5000;

/** Kill `ptyId` and wait (bounded) for its exit event. The listener is registered
 *  BEFORE the kill — an exit that lands between the two would otherwise never be
 *  seen and the wait would burn its whole deadline. Resolves either way; the
 *  caller proceeds regardless (see `PROMOTE_EXIT_WAIT_MS`). */
async function killAndAwaitExit(ptyId: number): Promise<void> {
  let seen: () => void = () => {};
  const exited = new Promise<void>((resolve) => {
    seen = resolve;
  });
  const unlisten = await onPtyExit((e) => {
    if (e.id === ptyId) seen();
  });
  try {
    // A kill that rejects is not a reason to abandon the promotion: the usual
    // cause is a process that has already gone (the id is stale), which is the
    // state the wait below is trying to reach anyway. Proceeding leaves the
    // recovery paths in relaunchPaneAsOrchestrator to catch a genuinely stuck
    // process; throwing here would strand the pane with no toast at all.
    await killPty(ptyId).catch((err) => {
      console.warn(`[orrerix] promote: killing pty ${ptyId} failed (${String(err)}) — continuing`);
    });
    if ((await withDeadline(exited, PROMOTE_EXIT_WAIT_MS)) === "timeout") {
      console.warn(`[orrerix] promote: pty ${ptyId} did not report an exit within ${PROMOTE_EXIT_WAIT_MS}ms — resuming anyway`);
    }
  } finally {
    unlisten();
  }
}

/** The confirm. One click's worth of consent for a gesture that interrupts a live
 *  conversation: what becomes the repo, what happens to this pane, which group it
 *  may land in, and — only when the repo actually declares one — whether to run
 *  its workflow roster. Resolves to the chosen config, or null if cancelled. */
async function confirmPromote(repo: string, workflow: PromoteWorkflow | null): Promise<{ advanced: boolean } | null> {
  // Default ON when the repo declares a roster that actually validates, mirroring
  // the plan: a repo that declares one almost always means it. A broken file
  // offers no box at all (`promoteOffersRoster`) — the group would run the
  // built-in roles regardless, and a ticked box would promise otherwise. The
  // dormant-reattach case ignores the box either way (that group's own roster
  // stands) — said in the body, not silently.
  const offersRoster = promoteOffersRoster(workflow);
  let advanced = offersRoster;
  const ok = await modal<boolean>((resolve) => ({
    title: "Promote this pane to orchestrator?",
    body:
      "This pane's Claude session becomes the orchestrator of a real orchestration group — " +
      "same conversation, relaunched in place with the orchestrator's tools, task board and audit log.",
    bodyLines: promoteConfirmLines(repo, workflow),
    checkbox: !offersRoster
      ? undefined
      : {
          label: "Run this repo's workflow roster (advanced)",
          checked: advanced,
          title: "Load this repo's workflow file and run the blocks it declares, instead of the built-in four roles.",
          onChange: (v) => {
            advanced = v;
          },
        },
    buttons: [
      { label: "Cancel", value: false },
      { label: "Promote", value: true, kind: "primary" },
    ],
    onKey: (k) => (k === "Escape" ? resolve(false) : undefined),
  }));
  return ok ? { advanced } : null;
}

/** Relaunch `pane` in place from a promote `SpawnRequest` and bind it.
 *
 *  Deliberately NOT a branch of `openAgentPane`: every failure arm is inverted
 *  there. That path discards a pane whose spawn/bind went wrong — correct for a
 *  pane it just opened, and catastrophic here, where the pane holds the human's
 *  conversation and the group is already durable on disk. So a failure keeps the
 *  pane and says how to get back in (`promoteRecoveryNote`); it never silently
 *  starts a fresh session, which would look like success while discarding the one
 *  thing the gesture exists to preserve. */
async function relaunchPaneAsOrchestrator(pane: Pane, req: OrchSpawnRequest, sessionId: string): Promise<void> {
  // The exit of the kill below is loomux's own — mark it so main.ts's reaper
  // doesn't retire the pane mid-promotion. Cleared in `finally` so a throw can't
  // leave a pane permanently immune to its own exit.
  pane.setRelaunching(true);
  try {
    if (pane.ptyId !== null) await killAndAwaitExit(pane.ptyId);
    await pane.respawnFresh(promotePaneOptions(req, sessionId));
    if (pane.ptyId === null) {
      showToast(promoteRecoveryNote(req.group_id, "spawn"), "error");
      return;
    }
    try {
      await invoke("bind_agent", { agentId: req.agent_id, ptyId: pane.ptyId });
    } catch {
      // Late/failed bind (#106's shape): the backend's bind wait has torn the
      // pending bind down, so this pane's CLI is running unbound. It still holds
      // the conversation, so it stays — see this function's doc comment.
      showToast(promoteRecoveryNote(req.group_id, "bind"), "error");
      return;
    }
    // Route the group's own spawns (its delegates) into THIS pane's tab, the way
    // `launchOrchestratorTab` binds a launched group to the tab it created (#63).
    // Without it the promoted orchestrator's first worker opens in a new tab of
    // its own, away from the orchestrator that asked for it.
    orchWiring?.bindGroupForPane(pane, req.group_id);
    showToast(`Promoted — this pane is now the orchestrator of ${req.group_id}.`, "info");
  } finally {
    pane.setRelaunching(false);
  }
}

/** The whole promote gesture, from the fired menu action to a bound orchestrator
 *  pane. Ordered so that everything that can refuse does so BEFORE anything is
 *  killed: preview → confirm → backend (which validates and creates the group) →
 *  disconnect → kill → relaunch → bind. */
async function promotePaneToOrchestrator(
  pane: Pane,
  action: Extract<PaneMenuAction, { kind: "promote" }>
): Promise<void> {
  // A second gesture on a pane already being promoted would fire a second
  // `promote_to_orchestrator` against the same session: bounded (the first
  // promotion records the session's role, so the second is refused
  // `promote-already-managed`) but only as a race, and the window is real —
  // the confirm plus up to PROMOTE_EXIT_WAIT_MS of silence, throughout which the
  // menu item stays live. Refusing re-entry closes it outright.
  if (promotionsInFlight.has(pane)) return;
  promotionsInFlight.add(pane);
  try {
    await runPromotion(pane, action);
  } finally {
    promotionsInFlight.delete(pane);
  }
}

/** Panes with a promotion in flight — see the re-entry guard above. A `Set` of
 *  live panes, cleared in a `finally`, so a pane that is closed mid-promotion
 *  leaves nothing behind but a reference the next promotion drops. */
const promotionsInFlight = new Set<Pane>();

async function runPromotion(pane: Pane, action: Extract<PaneMenuAction, { kind: "promote" }>): Promise<void> {
  // Does the repo declare a workflow, and does it validate? Read at the moment of
  // asking, not cached: this is a consent surface, and a stale answer on one is
  // worse than a slow one (the launcher's roster preview takes the same line). A
  // failed read means the checkbox simply isn't offered — promoting on the
  // built-in roster is the conservative outcome, never a silently-ticked one.
  const preview = await workflowPreview(action.repo, action.cli).catch(() => null);
  const workflow: PromoteWorkflow | null = preview?.present
    ? { name: preview.name, valid: preview.valid }
    : null;

  const choice = await confirmPromote(action.repo, workflow);
  if (!choice) return;

  let req: OrchSpawnRequest;
  try {
    req = await promoteToOrchestrator(action.repo, action.sessionId, action.cli, {
      advancedOrchestrator: choice.advanced,
      soloAgentId: action.soloAgentId ?? "",
    });
  } catch (err) {
    // Refused before anything moved: the pane is untouched, so say why and stop.
    showToast(`Can't promote this pane: ${promoteFailureText(String(err))}`, "error");
    return;
  }

  // The `__solo__` identity this pane held is retired by the promotion, so an
  // open channel on it is already an endpoint nothing can deliver to. Close it
  // explicitly (best-effort) so the peer sees a disconnect rather than a chip
  // that silently stops working.
  if (pane.channelId && action.soloAgentId) {
    await channelDisconnect(SOLO_GROUP, action.soloAgentId).catch(() => {});
  }
  try {
    await relaunchPaneAsOrchestrator(pane, req, action.sessionId);
  } catch (err) {
    // Past this point the old process is gone and the group exists, so there is
    // no failure mode left where saying nothing is acceptable — including one
    // nobody predicted. Every anticipated failure toasts inside the relaunch;
    // this is the backstop for the rest.
    console.error("[orrerix] promote: relaunch failed", err);
    showToast(promoteRecoveryNote(req.group_id, "spawn"), "error");
  }
}

/** Best-effort rehydration of a pane's channel chip right after it (re)opens
 *  (#271): `orch-channel` only fires on live mutations, but the channel itself
 *  can predate this pane's open — a mid-run rejoin/respawn while its channel is
 *  still live in the registry. A failed read is not worth surfacing to the
 *  human; the chip simply stays off until the next mutation event. */
async function hydratePaneChannel(pane: Pane, group: string, agentId: string): Promise<void> {
  try {
    const ch = await channelForPane(group, agentId);
    if (ch) pane.setConnected(channelBadge(ch.id, ch.display_number, ch.members, agentId));
  } catch {
    /* best-effort */
  }
}

/** A recorded session's orchestration identity (backend roster). Fields
 *  below `group_live` are #1's session-browser metadata — absent/empty on a
 *  roster row that predates them, never fabricated (see sessions.ts). */
export interface SessionRoleInfo {
  session_id: string;
  group_id: string;
  role: string;
  agent_name: string;
  group_live: boolean;
  /** The task/brief this agent was spawned or resumed with — doubles as its
   *  "description/goal" (#1). Empty for a legacy row or the orchestrator
   *  (which has no assigned task). */
  task: string;
  /** The git branch this agent's work is associated with, when it has one.
   *  `null` for the orchestrator, a reviewer with no worktree, or a legacy
   *  row loomux can't attribute a branch to safely. */
  branch: string | null;
  /** The group's repo path, resolved from its group.json. `null` only if
   *  that file is unreadable. */
  repo: string | null;
  /** The PR this agent's work is now attached to, per the task board —
   *  resolved live, so it can be set well after this session ended. `null`
   *  when no board task references this session (yet). */
  pr: string | null;
  /** The parent SESSION this one was forked from, off the roster's durable
   *  `forked_from` (#3368) — a delegate fork's pointer, for the session
   *  browser's fork tree. Absent or null for a session that is not a fork. */
  forked_from?: string | null;
}

export const orchSessionRoles = (): Promise<SessionRoleInfo[]> =>
  invoke<SessionRoleInfo[]>("orch_session_roles");

/** The recorded-orchestration list behind the session browser's
 *  "Orchestrations" section (#1563). Reads loomux's OWN record of every
 *  group  `group.json` + the orchestrator row of `agents.json`  never a
 *  CLI's session store, which is why it can surface an opencode orchestrator
 *  whose session lives only in `<group>/opencode/opencode.db` and is
 *  therefore invisible to the sidebar's global-store scan.
 *
 *  See `RecordedOrchestration` in `src/orchlist.ts` for the row shape and
 *  `OrchRegistry::recorded_orchestrations` for what it does and does not
 *  read. Typed wrapper over the transport seam per CLAUDE.md constraint 5. */
export const orchListRecorded = (): Promise<RecordedOrchestration[]> =>
  invoke<RecordedOrchestration[]>("orch_list_recorded");

/** Restore a recorded orchestration session from the session browser.
 *  Orchestrator sessions relaunch the whole group (MCP identity, task
 *  board) and return a pane spec to open; worker/reviewer rejoins arrive
 *  via the normal orch-spawn-request event.
 *
 *  `startFresh` (#412): when a resume can't be resolved (a tagged
 *  `resume-not-found`/`resume-workspace-missing` error — see
 *  `resumeFailureKind` in `resumeerror.ts`), the caller offers a "start
 *  fresh" affordance instead of stranding the human with an opaque error.
 *  Confirming it re-calls this with `startFresh: true`, which reuses the
 *  SAME recorded identity (group, role, block, task brief) but mints a new
 *  session instead of resuming the unresolvable one. */
export async function resumeOrchSession(
  grid: Grid,
  paneEvents: PaneEvents,
  sessionId: string,
  hint?: { group: string; role: string },
  startFresh = false
): Promise<{ groupId: string } | null> {
  const spec = await invoke<OrchSpawnRequest | null>("resume_orch_session", {
    sessionId,
    groupHint: hint?.group ?? null,
    roleHint: hint?.role ?? null,
    startFresh,
  });
  if (!spec) return null;
  // Human clicked a recorded session in the browser — focus the restored pane.
  // Return the group so the caller can bind it to the tab (#63); the pane itself
  // is located later by scanning live panes (findByPty), so it isn't returned.
  await openAgentPane(grid, paneEvents, spec, false);
  return { groupId: spec.group_id };
}

/** Create/resume the group for `config.repo` and open its orchestrator
 *  pane. The backend spawns the initial idle workers (as spawn-request
 *  events) once the orchestrator binds.
 *
 *  `existingPane` (#478): pass the welcome/setup pane a split gesture placed,
 *  to convert IT in place instead of opening a new pane elsewhere in `grid` —
 *  see `openAgentPane`'s doc comment. Omitted (the no-split welcome/pane-setup
 *  path) keeps the pre-#478 behavior of opening a fresh pane. */
export async function launchOrchestrator(
  grid: Grid,
  paneEvents: PaneEvents,
  config: OrchestratorConfig,
  existingPane?: Pane
): Promise<{ groupId: string }> {
  const spec = await invoke<OrchSpawnRequest>("create_orchestration", {
    repo: config.repo,
    agentCli: config.agentCli,
    orchestratorCli: config.orchestratorCli,
    workerCli: config.workerCli,
    reviewerCli: config.reviewerCli,
    plannerCli: config.plannerCli,
    // #1020 item 5: no `initialWorkers` key at all, and the OMISSION is the message. The
    // backend argument is optional and an absent one resolves to 0 (`starter_workers`), so
    // a launched group opens no idle workers and the orchestrator opens what the work
    // actually needs — the rule a promoted group has always followed. Sending an explicit
    // `0` would say the same thing today and would quietly re-pin the launcher to a number
    // if that default ever moved; the honest wire shape is silence.
    maxAgents: config.maxAgents,
    workerModel: config.workerModel,
    reviewerModel: config.reviewerModel,
    orchestratorModel: config.orchestratorModel,
    plannerModel: config.plannerModel,
    autoOps: config.autoOps,
    idleKillMinutes: config.idleKillMinutes,
    maxSpawnsPerHour: config.maxSpawnsPerHour,
    watchdogStallMinutes: config.watchdogStallMinutes,
    advancedOrchestrator: config.advancedOrchestrator,
    // #1689: same omission rule as `roleKnobs` below — an absent key is the
    // backend's `None`, which is `default`. The launcher sends a name only when
    // the human picked one, so a repo with a single workflow launches on the
    // pre-#1689 payload byte for byte.
    ...(config.workflow === undefined ? {} : { workflow: config.workflow }),
    // #687: omitted when the launcher collected nothing, because a MISSING key
    // for the backend's `Option<RoleKnobs>` argument is exactly `None` — the
    // pre-#687 call, unchanged.
    roleKnobs: config.roleKnobs,
  });
  // #83: create_orchestration has no budget parameter (W1's frozen contract), so
  // apply any launcher-collected autonomous budget via the setter now the group
  // exists. Best-effort: a failed budget write must not sink the launch — the
  // group is already up and the human can set it live from the panel. 0 = no cap,
  // which is the backend default anyway, so skip the round-trip.
  if (config.autonomyBudgetTokens > 0) {
    try {
      await setAutonomyBudget(spec.group_id, config.autonomyBudgetTokens);
    } catch (err) {
      showToast(`autonomy budget not applied: ${String(err)}`, "info");
    }
  }
  // Human launched the orchestrator from the UI — focus its pane. Return the
  // group so the caller binds it to the tab (#63); the pane is located later by
  // scanning live panes (findByPty), so it isn't returned.
  await openAgentPane(grid, paneEvents, spec, false, existingPane);
  return { groupId: spec.group_id };
}

// ---------- cost containment: pause/resume + per-group usage ----------

/** Token counts for one agent (exact, from its session transcript). */
export interface UsageTokens {
  input: number;
  output: number;
  cache_creation: number;
  cache_read: number;
  total: number;
}

/** One agent's usage within a group summary. */
export interface AgentUsage {
  id: string;
  name: string;
  role: string;
  /** Whether this agent is currently live (vs a recycled/killed one that still
   *  counts toward the lifetime total). */
  live: boolean;
  /** `transcript` (token-derived), `pi-transcript` (pi's own session file —
   *  exact tokens AND pi's own dollar figure, #2126), `codex-transcript` (a
   *  codex rollout — exact tokens, dollars estimated here because codex
   *  records none, #2515), `session-db` (opencode's own session row, which
   *  carries its dollar figure too), `stream` (a STRUCTURED pane, #2850 — the
   *  figures the harness reported over its own protocol, not a scrape),
   *  `statusline` (last-resort CLI parse), or `none` (nothing available yet). */
  source:
    | "transcript"
    | "pi-transcript"
    | "codex-transcript"
    | "session-db"
    | "stream"
    | "statusline"
    | "none";
  /** The workflow block this agent was spawned from (`worker-std`,
   *  `rev-final`, …) — #2011 slice B, closing the `block` half of t-664.
   *  `role` above is the capability CLASS (four values), so it cannot tell
   *  `worker-std` from `worker-adv`, which is the split every cost question is
   *  actually about. Empty string on a `usage.json` row written before the
   *  field existed: unknown, deliberately never guessed from `role`. */
  block: string;
  /** The CLI that block runs, as the group's guardrails resolved it at the
   *  moment of the snapshot. Never derivable from `source` and never derived
   *  from it — `source` takes `statusline`/`none` values off which no CLI can
   *  be read at all. Empty string on a pre-field row, on the same terms as
   *  `block`. */
  cli: string;
  /** Model the cost was priced against, or null. */
  model: string | null;
  /** Dollar cost, or null when only tokens are known (unknown model / no data). */
  cost_usd: number | null;
  /** true = dollars estimated from the price table; false = reported by the CLI. */
  estimated: boolean;
  tokens: UsageTokens;
  /** #3407, the cache-age chip's inputs. Unix-ms this row's counters last
   *  moved (null = never observed); the TTL in force, RESOLVED by the backend
   *  (block override, else the session's detected lifetime, else the CLI's
   *  `CliCaps` row; null = unknown) with the
   *  idle threshold at which it reads cooling; the last wake's cost; and
   *  whether "Compact now" can act on this CLI. Optional on the type because
   *  a backend that predates them sends none — `cacheage.ts` reads absence as
   *  "nothing known". */
  last_active_ms?: number | null;
  cache_ttl_minutes?: number | null;
  cache_cooling_after_ms?: number | null;
  last_wake?: WakeCostReading | null;
  compact_supported?: boolean;
  /** #3831. Which rung resolved `cache_ttl_minutes`: `block` (the workflow
   *  block's own key), `session` (read off the session's cache writes) or
   *  `cli` (the CLI's default); null with an unknown TTL. */
  cache_ttl_source?: string | null;
  /** #3831, the next-prompt estimate's inputs (`promptcost.ts`), all RESOLVED
   *  by the backend so the frontend keeps no price or tokenizer table. An
   *  object on a LIVE row and null on a historical one, which has no next
   *  prompt; absent from a backend that predates it. See `PromptCostInputs`. */
  prompt_cost?: PromptCostInputs | null;
}

/** Aggregated per-group cost/usage (backend `orch_group_usage`), with a live
 *  vs lifetime split so killed panes still count. */
export interface GroupUsage {
  group: string;
  cli: string;
  /** Cost across currently-live agents, or null if none has a figure. */
  live_cost_usd: number | null;
  /** Cost across all agents ever in this group (survives kills), or null. */
  lifetime_cost_usd: number | null;
  /** How to read the live total: token-`estimated`, CLI-`reported`, or a
   *  `mixed` blend of both; null when there is no figure. */
  live_cost_basis: "estimated" | "reported" | "mixed" | null;
  /** Same, for the lifetime total. */
  lifetime_cost_basis: "estimated" | "reported" | "mixed" | null;
  live_tokens: number;
  lifetime_tokens: number;
  /** One row per **live** agent — NOT one per agent the group has ever had
   *  (#1317). The backend's own value carries the whole lifetime roster, which
   *  grows with session length and is what `mcp::summarize_group_usage` caps
   *  on the MCP side; this command projects it to the live rows, which are
   *  bounded by the group's max-agents setting. (It reaches the UI as the
   *  `usage` section of a published snapshot since #1608, not as a poll.)
   *
   *  Nothing is hidden by the cut: every `lifetime_*` total above still sums
   *  the whole roster, and `agent_count` names its size. The key is
   *  deliberately not `agents` — a reader written against the old
   *  whole-roster array should fail to compile rather than quietly render a
   *  subset. */
  live_agents: AgentUsage[];
  /** How many agents the group has had in total, live and historical — so
   *  `agent_count > live_agents.length` reads as "there are more rows behind
   *  the lifetime totals", never as a silent truncation. */
  agent_count: number;
  note: string;
}

/** Pause a group: loomux stops delivering prompts/kickoffs so its agents
 *  idle out, containing unattended spend. Reversible with `resumeGroup`. */
export const pauseGroup = (groupId: string): Promise<void> =>
  invoke("orch_pause_group", { groupId });

/** Resume a paused group so prompt/kickoff delivery flows again. */
export const resumeGroup = (groupId: string): Promise<void> =>
  invoke("orch_resume_group", { groupId });

/** Whether a group is currently paused (for the pause/resume button state). */
export const groupPaused = (groupId: string): Promise<boolean> =>
  invoke<boolean>("orch_group_paused", { groupId });

/** Aggregate per-pane session cost into one group summary. */
export const groupUsage = (groupId: string): Promise<GroupUsage | null> =>
  invoke<GroupUsage | null>("orch_group_usage", { groupId });

// ---------- the persisted usage time series (#2011 slice B) ----------

/** One row of `<group>/usage-series.jsonl`, as `orch_usage_series` returns it.
 *
 *  A **persisted schema** — `docs/design/token-charts.md` is its contract, and
 *  these declarations are the frontend half of it. The union is discriminated
 *  by `kind`, exactly as the file is. */
export type UsageSeriesRow = UsageSeriesSample | UsageSeriesMark;

/** A usage sample, with **cumulative** counters as of `ts_ms` — not the delta
 *  since the previous row. Differencing is the reader's job, which is what
 *  makes a lost row cost resolution instead of correctness. */
export interface UsageSeriesSample {
  kind: "sample";
  ts_ms: number;
  /** The usage key: the CLI session id, else `agent:<id>`. */
  key: string;
  /** The agent occupying that key **at write time** — `usage.json` keeps the
   *  last occupant only, the series keeps every one. */
  agent: string;
  /** Workflow block; `""` on a row written before the field existed. */
  block: string;
  /** The CLI that block runs; `""` on a pre-field row. Never derived from
   *  `source` — see `AgentUsage.cli`. */
  cli: string;
  role: string;
  in: number;
  out: number;
  cache_w: number;
  cache_r: number;
  cost_usd: number | null;
  estimated: boolean;
  source: AgentUsage["source"];
  model: string | null;
}

/** A tuning mark: the repo's agent-facing configuration changed at `ts_ms`. */
export interface UsageSeriesMark {
  kind: "mark";
  ts_ms: number;
  /** Component names whose hash moved, sorted. */
  changed: string[];
  /** Component name -> sha256 hex, plus a literal `version`. */
  fp: Record<string, string>;
  /** The previous mark's fingerprint; `{}` for a group's first mark. */
  prev: Record<string, string>;
  /** A component could not be read IN FULL when this mark was written, so an
   *  UNCHANGED component is not proof that nothing under it moved. A change it
   *  DID see is still real.
   *
   *  `tuningfp.rs` sets it from four conditions. Two are **stable** — a file
   *  over `MAX_FILE_BYTES`, a tree past `MAX_DEPTH` — and flag every bucket
   *  for as long as they hold; two are read failures that may or may not
   *  clear. The narrow case that is deliberately NOT flagged is a surface that
   *  does not exist, or a path that is not a file: both hash as `absent` with
   *  the flag clear, because that is a real answer rather than a cap.
   *
   *  So neither direction is proof: an unset flag does not mean every surface
   *  was read, and a set flag does not mean the condition is temporary. */
  fp_partial: boolean;
}

/** The `orch_usage_series` payload. */
export interface UsageSeries {
  group: string;
  since_ms: number;
  /** The oldest row in the whole file, before `since_ms` filtering — the
   *  **coverage floor** the panel prints ("series since …"). `null` when the
   *  file is empty or absent: history starts when the build that writes it
   *  first ran against this group, and nothing rebuilds it. */
  first_ts_ms: number | null;
  /** Lines that would not parse. Surfaced, never folded into a shorter
   *  chart — a corrupt file must not read as a quiet period. */
  skipped: number;
  /** Size of the series file on disk, in bytes (`0` if it could not be
   *  stat'd — never an invented figure). */
  bytes: number;
  /** The whole-file read has reached `SERIES_REVISIT_BYTES` (32 MB). A
   *  **report, not a truncation**: every row is still returned. Nothing
   *  rotates or compacts this file, so this is the trigger for the work slice
   *  B deliberately deferred — seek to `since_ms` rather than filter, or
   *  compact. See `docs/design/token-charts.md`. */
  oversize: boolean;
  rows: UsageSeriesRow[];
  /** The agent dimension the projection attributes by, roster-wide (a dead
   *  agent's rows still label). `cli` is `""` where nothing recorded one. */
  agents: {
    id: string;
    block: string;
    cli: string;
    role: string;
    session: string | null;
    task: string;
  }[];
}

/** Read a group's persisted usage series from `sinceMs` forward.
 *
 *  `null` when the group id did not validate or the read was refused; an
 *  absent series file is a normal empty payload, not a null. */
export const usageSeries = (
  groupId: string,
  sinceMs: number,
): Promise<UsageSeries | null> =>
  invoke<UsageSeries | null>("orch_usage_series", { groupId, sinceMs });

/** One board row, as `orch_tasks` returns it — the subset a NON-board reader
 *  needs (the token charts' attribution ladder, `tokencharts.ts`'s
 *  `BoardRowLike`).
 *
 *  **Deliberately not the whole row.** `tasksview.ts`'s `OrchTask` is the
 *  board's own, much wider, view of the same payload, and it stays there: a
 *  field the board adds for its own rendering must not thereby become a wire
 *  contract every consumer has to know about. The two descriptions are
 *  structurally compatible where they overlap, which is what lets a real
 *  `OrchTask[]` be passed to anything typed against this.
 *
 *  `kind`/`parent` and the link fields are optional because the backend omits
 *  the key entirely when absent (`skip_serializing_if`): a pre-#958 board
 *  arrives with no key at all, so a reader must never assume one is there. */
export interface OrchTaskRow {
  id: string;
  title: string;
  status: string;
  kind?: string | null;
  parent?: string | null;
  assignee?: string | null;
  session?: string | null;
  issue?: string | null;
  pr?: string | null;
}

/** Read a group's task board.
 *
 *  The typed wrapper constraint 5 asks for, which `orch_tasks` did not have:
 *  `tasksview.ts` reaches the command through `transport.ts`'s `invoke`
 *  directly, which passes `test/transport.test.ts` (no `@tauri-apps` import
 *  escapes the seam) but leaves the capability with no declared shape. This is
 *  that shape. The board is deliberately NOT migrated onto it in the same
 *  change — it wants the wider `OrchTask` and its own `withNotes` paging, and
 *  rewriting a working reader is not this slice's business (#2011 C).
 *
 *  Rejects rather than degrading, like the raw command: the caller decides
 *  whether an unreadable board is a blank chart or the last good one. */
export const orchTasks = (groupId: string): Promise<OrchTaskRow[]> =>
  invoke<OrchTaskRow[]>("orch_tasks", { groupId });

// ---------- CI watches (#243/#248): the group view's "⏳ waiting on …" indicator ----------

/** One live `notify_when` watch, as surfaced across a whole group's agents —
 *  the same registry state the `notify_when`/`list_notifications` MCP tools
 *  read, not a second store. Unlike `list_notifications` (self-scoped by
 *  design, MCP-callable by an agent), this is read group-wide because it's a
 *  Tauri command reached only from the trusted webview. */
export interface GroupWatch {
  id: string;
  /** The watching agent's id — lets groupview.ts group rows by agent. */
  agent: string;
  /** "pr_checks" | "workflow_run". */
  kind: string;
  /** Human label, e.g. "PR #241 checks" / "run 17812". */
  target: string;
  /** The agent's own note, verbatim (may be empty). */
  note: string;
  /** Absolute Unix-ms deadline. */
  expires_ms: number;
}

/** Every live watch for a group's agents, for the group view's per-agent
 *  indicator. */
export const groupWatches = (groupId: string): Promise<GroupWatch[] | null> =>
  invoke<GroupWatch[] | null>("orch_group_watches", { groupId });

// ---------- lock resources (#858): the group view's lock chrome ----------

/** One agent holding one slot of a declared resource. */
export interface LockHolder {
  agent: string;
  /** The holder's own label for what it's doing (may be empty). */
  note: string;
  acquired_ms: number;
  /** When loomux reclaims it if it isn't released first. */
  expires_ms: number;
}

/** One agent waiting in a resource's FIFO queue. */
export interface LockWaiter {
  agent: string;
  note: string;
  queued_ms: number;
  /** When this agent gives up waiting and leaves the queue. */
  expires_ms: number;
}

/** One resource the repo declares under `resources:` in its workflow file. */
export interface LockResource {
  name: string;
  slots: number;
  max_hold_minutes: number;
  holders: LockHolder[];
  /** In queue order — index 0 is next to be granted. */
  queue: LockWaiter[];
}

export interface LockState {
  now_ms: number;
  resources: LockResource[];
}

/** Live lock state for a group — the SAME payload the `list_locks` MCP tool
 *  returns, so the human's chrome and the agents' reads can never disagree.
 *
 *  Never throws, because this rides the group panel's ten-call `Promise.all`
 *  and one rejection there costs every other field on the panel. But a
 *  rejection is WARNED, not swallowed: an empty list is how "this repo
 *  declares no resources" is spelled, so without the warning a command that
 *  fell out of a permission set — exactly what a rebase drops — would make the
 *  whole feature silently cease to exist, indistinguishable from never having
 *  been configured. (rev-lead, PR #859 finding 9.) */
export const lockState = (groupId: string): Promise<LockState | null> =>
  invoke<LockState | null>("orch_lock_state", { groupId }).catch((err) => {
    console.warn("orch_lock_state failed — lock chrome hidden, which is NOT the same as no resources declared:", err);
    return { now_ms: Date.now(), resources: [] };
  });

// ---------- group lifecycle: summary + end-orchestration (#8) ----------

/** One live agent in a group lifecycle summary. */
export interface AgentSummary {
  id: string;
  name: string;
  role: OrchRole;
  /** The workflow block this agent IS (#222) — equal to `role` for the built-in
   *  roster, a declared block id (`rev-security`) for a workflow group. Absent on
   *  a payload from a backend that predates blocks. */
  block?: string;
  /** Empty for an idle/ready agent. */
  task: string;
  /** Unix-ms this agent last went idle, or null while it has work. */
  idle_since_ms: number | null;
  /** Milliseconds since the agent was spawned. */
  uptime_ms: number;
  /** Compact-nudge state-machine phase (PR #329 round 6) — narrates the
   *  real backend state, not a parallel vocabulary. See `compactionStatusLabel`. */
  compaction: CompactionStatus;
  /** Last-known context-window usage (PR #329 round 6) — cached by the
   *  backend's own compact-nudge tick, not a per-poll transcript read. Both
   *  null until the first reading (no session yet, or a non-Claude agent). */
  context: {
    tokens: number | null;
    percent: number | null;
    window_tokens?: number | null;
    window_source?: string | null;
    model?: string | null;
    effort?: string | null;
    source?: string | null;
    declared?: { model: string; effort: string };
  };
}

/** Compact-nudge (PR #329 round 6): the compaction state-machine phase for
 *  one agent, mirroring the backend's `CompactionStatus` enum verbatim
 *  (`#[serde(tag = "status")]`) — never invent a parallel vocabulary here. */
export type CompactionStatus =
  | { status: "none" }
  // `source` (#417): "hook" when a PreCompact/SessionStart marker armed this —
  // trusted evidence, not an inference — vs `null` for every pre-#417 arm path.
  | { status: "armed"; trusted: boolean; source: string | null }
  | { status: "awaiting_evidence"; trusted: boolean; source: string | null }
  | { status: "reinjecting"; attempt: number; max_attempts: number }
  | { status: "abandoned"; reason: string; since_ms: number }
  // #546: the re-grounding PHASE resolved — named for what happened, not for
  // an acknowledgment nobody made (the tag was "acked", and on the "activity"
  // arm nothing acknowledged anything). `evidence` is which signal closed it:
  // "delivery" (loomux's own submit sampler saw the Enter land — evidence about
  // our paste) or "activity" (the agent called a loomux tool afterwards —
  // evidence about the agent, which proves it is alive, NOT that it read the
  // re-grounding). A closed union, not `string`: these are the backend's two
  // `ReinjectAck` values and a third would be a backend change, not a new
  // label to guess at here.
  | { status: "resolved"; evidence: "delivery" | "activity"; since_ms: number };

/** At-a-glance lifecycle summary for a group (backend `orch_group_summary`). */
export interface GroupSummary {
  group: string;
  live_agents: number;
  /** Current adjustable live-agent cap (guardrail), or null if the group is
   *  unknown to the registry. Drives the GroupView stepper. */
  max_agents: number | null;
  /** Live compaction escalation context percentage (zero disables escalation). */
  compact_context_threshold_percent: number | null;
  /** Live quiet-lull compaction nudge interval in minutes (zero disables it). */
  compact_nudge_minutes: number | null;
  /** Live nudge context floor; the backend smart default is 50 percent. */
  compact_nudge_min_context_percent: number | null;
  /** What counts against `max_agents` — every live pane the cap applies to,
   *  which is workers + reviewers + planners. TWO classes are exempt on both
   *  sides: the orchestrator, and a declared manager (#1161 M3, decision D3 —
   *  the human's interface is not a delegate slot the orchestrator competes
   *  for). The backend derives this in `group_summary` by CALLING
   *  `counts_against_max_agents` — the same predicate enforcement reads, not a
   *  parallel sum that happens to agree — so the panel cannot drift from the
   *  guardrail it describes. Lowering the cap below this blocks new spawns; a live manager still
   *  appears in `roles.manager` below, so the panel shows the pane and shows
   *  that it is not spending a slot. */
  live_delegates: number;
  paused: boolean;
  /** Group uptime (from the earliest live agent), or null if none are live. */
  uptime_ms: number | null;
  /** Per-class live counts. A KEY PER CAPABILITY CLASS — mirroring the backend's
   *  `group_summary`, which emits one per `Role` variant it can see. A class
   *  missing here is a class the panel silently drops from its breakdown: that
   *  is the #47 planner bug (`styles.css`'s `.group-role.role-planner` comment
   *  names it), and `manager` is here from the start rather than after someone
   *  notices the numbers do not add up. */
  roles: {
    orchestrator: number;
    worker: number;
    reviewer: number;
    planner: number;
    manager: number;
    /** #2519. Here for the same reason `manager` was: the backend's `match` on
     *  `Role` is exhaustive, so the key exists the moment the class does, and a
     *  type that omitted it would make this comment's own claim false. A lead
     *  group's root is a lead rather than an orchestrator, so `roles.lead` is
     *  where its 1 lives and `roles.orchestrator` is 0 — a panel reading only
     *  the latter would report an empty group with a pane plainly running. */
    lead: number;
    /** #3679. The root of a described quick run, for the lead's reason: its
     *  group has no orchestrator and no lead, so this is where its 1 lives. */
    quick: number;
  };
  /** Whether the roster this group is RUNNING declares a manager block at all
   *  (#1433). Beside `roles.manager`, which counts LIVE ones, because the
   *  panel's question is the DIFFERENCE between the two: declared and none live
   *  means the human's own interface to this group is not there. Read off the
   *  resolved roster, not the repo's file — a group resumes on the roster it
   *  launched with and never re-reads `.loomux/workflow.yml`. */
  manager_declared: boolean;
  agents: AgentSummary[];
}

/** Result of ending a group (killed agent ids + worktree cleanup outcome). */
export interface EndGroupResult {
  group: string;
  killed: string[];
  worktrees_removed: string[];
  worktree_errors: { path: string; error: string }[];
}

/** Live-agent count, role breakdown, and uptime for the lifecycle panel. */
export const groupSummary = (groupId: string): Promise<GroupSummary | null> =>
  invoke<GroupSummary | null>("orch_group_summary", { groupId });

// ---------- the published view (#1608, plan #1600 §3 Phase 1) ----------
//
// ONE invoke replaces the group view's ten and the tab strip's two-per-tab.
// The backend publishes an immutable snapshot on a 1 s cadence and serves
// these two commands by pointer clone, so neither takes a registry lock and
// neither can park (`docs/design/polled-views.md`). The ten single-payload
// wrappers above STAY: `tasksview.ts` reads summary and workflow status when
// it opens, and a once-per-open read is not what Phase 1 is about.

/** The two sections the tab strip renders for one group. */
export interface StripGroupView {
  summary: GroupSummary | null;
  usage: GroupUsage | null;
}

/** `orch_strip_view()` — every live group's strip pair in one read.
 *
 *  `meta.age_ms` is the OLDEST group's age, so it means "nothing in this
 *  payload is older than this": the strip's job is to be right about the tab
 *  that is in trouble, and a payload-wide average would report the whole strip
 *  as fresh because one tab happened to move. */
export interface StripViewPayload {
  meta: ViewMeta;
  groups: Record<string, StripGroupView>;
}

/** `orch_group_view(groupId)` — the whole group panel in one read.
 *
 *  The eight view-tier sections are present TOGETHER or not at all, and
 *  `meta.view_ready` says which. Absent means the publisher has not picked up
 *  this panel's view lease yet (a first open, or a reopen after the lease
 *  lapsed); the caller keeps its previous render and re-asks on the short
 *  bounded ladder in `viewstale.ts`. They are never defaulted — a fabricated
 *  `paused: false` is a wrong answer rendered as a right one. */
export interface GroupViewPayload {
  meta: GroupViewMeta;
  summary: GroupSummary | null;
  usage: GroupUsage | null;
  paused: boolean | null;
  notify: boolean | null;
  spawn_expanded: boolean | null;
  autonomy: AutonomyState | null;
  watches: GroupWatch[] | null;
  workflow: WorkflowStatus | null;
  merge_queue: MergeQueueStatus | null;
  locks: LockState | null;
}

/** The whole group panel in one read. `null` for a refused group id, and for
 *  a group created since the last publish pass — one case to the caller,
 *  because the response to both is the same: keep the previous render and ask
 *  again. That is the rule `tabbar.ts` already applied per-command. */
export const groupView = (groupId: string): Promise<GroupViewPayload | null> =>
  invoke<GroupViewPayload | null>("orch_group_view", { groupId });

/** Every group-bound tab's strip pair in one read — the 2xN invokes the strip
 *  used to make per tick collapse to 1, regardless of how many tabs are open.
 *
 *  `bound` is the caller's group-bound tab ids. It is NOT a per-tab read: one
 *  IPC still serves the whole strip. It exists because the publisher cannot
 *  otherwise know about a tab bound to a RESTORED orchestration — one that
 *  lives on disk and is not in the backend's in-memory group map — and those
 *  tabs lost their accrued-cost badge without it (#1625 review round 2). Each
 *  call stamps a short lease per id, so a closed tab stops being computed. */
export const stripView = (bound: string[]): Promise<StripViewPayload> =>
  invoke<StripViewPayload>("orch_strip_view", { bound });

/** End a whole orchestration: kill all its agents and (optionally) remove
 *  their worktrees. Destructive and human-initiated — the caller confirms
 *  first. The backend emits `orch-group-ended` so the panes close. */
export const endGroup = (groupId: string, cleanupWorktrees: boolean): Promise<EndGroupResult> =>
  invoke<EndGroupResult>("orch_end_group", { groupId, cleanupWorktrees });

// ---------- the advanced orchestrator (#222) ----------

/** What turning the advanced orchestrator ON for `repo` would run: the resolved
 *  roster from the repo's workflow file, or every validation finding if the
 *  file is broken (in which case the group still launches, on the built-in
 *  roster). Read by the launcher before the human hits Create, so they see the
 *  blocks — and the repo-authored personas — they are enabling.
 *
 *  The backend resolves this through the same load-and-clamp path `create_group`
 *  uses, so the preview cannot drift from the launch. It never rejects: a missing
 *  or broken file is a described outcome, not an error. `agentCli` is the group's
 *  default CLI, which a block with no `cli:` of its own inherits.
 *
 *  **`name`** (#1689) picks which of the repo's workflows to preview. Omitted is
 *  `default` — `.orrerix/workflow.yml`, and the same answer, byte for byte, that
 *  every caller written before named workflows got. A name the repo does not
 *  declare previews as absent; a name that is not a usable one previews as a
 *  validation error, and is never echoed back into `path`. */
export const workflowPreview = (
  repo: string,
  agentCli: string,
  name?: string
): Promise<WorkflowPreview> =>
  // `name` is passed only when there is one: an omitted key is the backend's
  // `None`, which is the pre-#1689 call unchanged. Sending `null` would be a
  // different wire shape for the same meaning.
  invoke<WorkflowPreview>(
    "orch_workflow_preview",
    name === undefined ? { repo, agentCli } : { repo, agentCli, name }
  );

/** Every workflow `repo` declares (#1689) — the launcher's picker reads this.
 *
 *  Read-only and repo-scoped: it creates nothing and persists nothing. A repo
 *  with only `.orrerix/workflow.yml` answers with the single `default` row it has
 *  always effectively had; a repo with neither answers with an empty list, which
 *  is not an error but how you start before you write a file. */
export const workflowList = (repo: string): Promise<WorkflowListing> =>
  invoke<WorkflowListing>("orch_workflow_list", { repo });

// ---------- the manager mailbox, human side (#1161 M5) ----------

/** How many mailbox messages this group's manager has not read.
 *
 *  The SEED for the header chip. `orch-mailbox-changed` is a push, so it says
 *  nothing about state that already existed: a pane opened (or restored) into a
 *  group whose orchestrator posted status an hour ago would wear no chip until
 *  the next post. This read is what makes the chip true from the first frame.
 *
 *  Never rejects — `0` covers a group with no manager, no mailbox file, and an
 *  unreadable one alike, because its caller renders a badge and has no error
 *  channel (see `orch_mailbox_status`). */
export const mailboxStatus = (groupId: string): Promise<number> =>
  invoke<number>("orch_mailbox_status", { groupId });

/** Seed a manager pane's unread-mail chip the moment it takes its orchestration
 *  identity. A no-op for every other role and for a pane with no group, decided
 *  by the same `mailboxPanes` gate the push uses, so the seed and the push can
 *  never disagree about which pane owns a group's mailbox.
 *
 *  Failure is swallowed on purpose and leaves the chip hidden: this is chrome
 *  seeded during pane setup, and a rejected read must not surface as an error
 *  on the human's own conversational pane. The next `orch-mailbox-changed`
 *  corrects it.
 */
export function seedMailUnread(pane: {
  orchGroupId: string | null;
  orchRole: string | null;
  applyMailSeed(unread: number): void;
}): void {
  const groupId = pane.orchGroupId;
  if (!groupId || mailboxPanes([pane], groupId).length === 0) return;
  // `applyMailSeed`, not `setMailUnread`: this read is in flight for a round
  // trip, and a push that lands meanwhile is strictly fresher — including a
  // push of 0, which is how an emptied mailbox is reported. The pane decides,
  // because only it knows whether a push has already arrived.
  void mailboxStatus(groupId).then(
    (unread) => pane.applyMailSeed(unread),
    () => {}
  );
}

// ---------- workflow-mode status (#316): live toggle + armed-gate visibility ----------
//
// Unlike `workflowPreview` above (a launch-time-only "what would this run"
// read), these describe the group's CURRENT, LIVE state: whether
// advanced-orchestrator is on right now, the roster it actually swapped to,
// and the merge gate armed for this session. Slice C's lifecycle chrome and
// toggle button are the only intended callers.

/** One block in the group's LIVE roster, as `orch_workflow_status` reports it.
 *  Mirrors `RosterBlock` (roster.ts) but `persona` is collapsed to a plain
 *  bool here — the live status doesn't distinguish prompt- vs profile-backed
 *  personas the way a launch-time preview does. */
export interface WorkflowStatusBlock {
  id: string;
  kind: OrchRole;
  cli: string;
  model: string;
  persona: boolean;
}

/** The armed merge gate, as `orch_workflow_status` reports it. `satisfiable`/
 *  `missing_blocks` are recomputed against the CURRENT roster on every read
 *  (never cached from whenever the gate was armed), so they can change
 *  between polls without another toggle. `require` is `"all-pass"` or
 *  `"threshold N"`, exactly as the backend's `GateRequire` formats it. */
export interface WorkflowGateStatus {
  require: string;
  reviewers: string[];
  also: string[];
  /** The small-batch clause (#1174), or `null`/absent when the gate declares no
   *  size limit — which is a different statement from a limit of 0, a value the
   *  engine refuses outright. */
  max_diff_lines?: number | null;
  /** Path-based reviewer routing (#1176) — the rules as declared, NOT resolved
   *  against any PR. Which of them fire is a per-PR fact this status has no PR to
   *  ask about; the gate line a reviewer reads (`gate_status_line`) is where a
   *  resolved answer lives. Absent/empty = no routing. */
  routing?: { paths: string[]; reviewers: string[] }[];
  satisfiable: boolean;
  missing_blocks: string[];
}

/** Why a group's pinned roster and its workflow file have diverged (#1689),
 *  or `null` when they have not. The pinned roster is what RUNS — deliberately
 *  (#222 rev-11 F2) — so this is a badge, never a prompt to re-read the file
 *  behind the human's back. Applying the workflow again is what adopts it, and
 *  that is a confirmed action. */
export interface WorkflowDrift {
  /** The backend's own wording, shared word-for-word with the
   *  `workflow-changed-since-launch` audit row so the badge and the trail
   *  cannot say different things about one divergence. */
  note: string;
  /** The block ids the file resolves to NOW. Empty when the file is gone or no
   *  longer validates — the group is running blocks its repo no longer
   *  declares. */
  on_disk_blocks: string[];
}

/** The group's current workflow-mode status — the single shape
 *  `orch_workflow_status`, `orch_set_advanced_orchestrator` and
 *  `orch_apply_workflow` all return, so the lifecycle chrome, the toggle's own
 *  confirm and a switch's confirm can never disagree.
 *  `gate` is `null` whenever `advanced` is off, or on but the repo's workflow
 *  declares no `merge` gate. */
export interface WorkflowStatus {
  advanced: boolean;
  name: string;
  /** Which workflow this group RUNS (#1689) — always present, and `"default"`
   *  for every group launched before named workflows existed. Distinct from
   *  `name` above, which is the file's own cosmetic `name:` field and is empty
   *  whenever the toggle is off. */
  workflow: string;
  /** Every workflow name the repo declares, sorted (#1689) — a names-only
   *  directory walk, so a name here is not a promise that the file parses. The
   *  picker's `workflowList` read is what carries per-file errors. */
  available: string[];
  /** Set when the pinned roster and the active file have diverged (#1689);
   *  `null` when they agree, and `null` whenever the toggle is off, because a
   *  group running the built-in roster has no declared file to drift from. */
  drift: WorkflowDrift | null;
  /** The repo's default branch name (#581) — `"main"`, never `"origin/main"`.
   *  `null` when loomux could not resolve it, which readers must treat as
   *  UNKNOWN and never as "so this base isn't the default branch": the board's
   *  Approve relabel compares a task's `pr_base` against this, and a mismatch
   *  dresses a default-branch merge up as a harmless sub-PR.
   *
   *  `null` is not the only wrong answer, though — the backend resolves this
   *  from local refs without fetching, so after a remote default-branch rename
   *  it reports the OLD name until something fetches (rev-157 NB1/NB2). The
   *  relabel handles the cases it can (null, and an `origin/`-prefixed record)
   *  and the residual is a misleading sentence, not an authorization: display
   *  data throughout — the merge gate resolves the real base ref live. */
  default_branch: string | null;
  blocks: WorkflowStatusBlock[];
  gate: WorkflowGateStatus | null;
  /** The board's declared WIP caps with their live counts (#1175). **Always
   *  present, and empty for the repos — most of them — that declare no
   *  `board.wip` block**, so a reader never has to tell "no caps" apart from
   *  "an older backend that didn't send the key"… except on exactly that older
   *  backend, which is why every consumer reads it as `?? []`. */
  wip: WipCap[];
}

/** One declared WIP cap and how full it is right now (#1175).
 *
 *  `count` is computed in the BACKEND, not tallied here: `wip_occupants` in
 *  `orchestration/board.rs` is the one definition of what a cap counts (leaf rows
 *  only — a container's status is a rollup of its children), and a second tally
 *  in TypeScript would be a second definition that drifts. The board renders
 *  `count/limit`; it does not decide either number. */
export interface WipCap {
  /** A board status, exactly as `TASK_STATUSES` spells it. */
  status: string;
  limit: number;
  count: number;
  /** `true` when the repo declared `board.enforce: true` — an agent's write
   *  into this status past the cap is refused rather than warned about. The
   *  human's own board edits are never refused, under either setting. */
  enforce: boolean;
}

/** The group's live workflow-mode status for the lifecycle UI (Slice C). A
 *  slower, separate read from `groupSummary` (polled hot) — fetch on group
 *  open/refresh and after the toggle notice, like `groupWatches`. */
export const workflowStatus = (groupId: string): Promise<WorkflowStatus | null> =>
  invoke<WorkflowStatus | null>("orch_workflow_status", { groupId });

/** LIVE advanced-orchestrator toggle (#316), reached from the groupview
 *  button (Slice C) — human action, not agent-triggered. Arms/clears the
 *  merge gate and swaps the roster for FUTURE spawns only; agents already
 *  live keep the block they were spawned under. Rejects (with a message
 *  naming why) when turning ON in a repo that declares no workflow file, or
 *  whose file is broken — a live toggle refuses to arm a roster it could not
 *  resolve. Resolves to the same shape a following `workflowStatus` read
 *  would return. */
export const setAdvancedOrchestrator = (groupId: string, on: boolean): Promise<WorkflowStatus> =>
  invoke<WorkflowStatus>("orch_set_advanced_orchestrator", { groupId, on });

// ---------- switching a live group's workflow (#1689 slice B) ----------
//
// Consent-preserving: nothing here applies anything on its own. `workflowSwitchPreview`
// is the read the confirmation modal is built from, and `applyWorkflow` is the
// action a human authorizes from it — the SAME resolution runs behind both, so
// the diff shown and the diff applied are one value.

/** One block row that differs between the running roster and the one a switch
 *  would install. `fields` are the workflow file's own key spellings (`cli`,
 *  `model`, `prompt`, …), sorted, so the modal names what the human would
 *  edit. */
export interface RosterBlockChange {
  id: string;
  fields: string[];
}

/** What a switch would change (#1689). Empty on every axis is a real answer —
 *  see `WorkflowSwitchPreview.empty`. */
export interface RosterDiff {
  added: string[];
  /** Ids the new roster drops. A pane already running under one keeps running;
   *  a bare resume of its session is refused after the apply. */
  removed: string[];
  changed: RosterBlockChange[];
  gate_changed: boolean;
  /** The resolved intake label vocabulary differs (#382) — it drifts
   *  independently of the roster, so a switch can change the human's own hold
   *  label without touching a block. */
  intake_changed: boolean;
  /** The orchestrator block's effective CLI differs, which is the one change a
   *  live switch cannot make — see `WorkflowSwitchPreview.refusal`. */
  orchestrator_cli_changed: boolean;
}

/** What `applyWorkflow(name)` would do, without doing it (#1689) — the payload
 *  the group header's Review & apply modal renders. */
export interface WorkflowSwitchPreview {
  /** The name that would become active. */
  name: string;
  /** The name that is active now. */
  from: string;
  /** The repo-relative file `name` resolves to. */
  path: string;
  /** A digest of the file this preview was resolved from. Hand it straight to
   *  `applyWorkflow` — it is what binds the human's confirmation to the bytes
   *  they read, so a file edited between the two is refused rather than
   *  silently applied. `null` when the digest could not be taken, which the
   *  caller must read as "cannot confirm", never as "unchanged". */
  digest: string | null;
  /** The file's own `name:` field — display prose, never an identifier. */
  display_name: string;
  /** Nothing would change. The modal says so rather than offering an empty
   *  confirmation. */
  empty: boolean;
  /** Set when the switch cannot be applied to a live group however the human
   *  answers — today, only a change to the orchestrator block's CLI, because
   *  that pane is already running a program. The diff is returned beside it, so
   *  the modal explains rather than just refusing. */
  refusal: string | null;
  /** Keys on the orchestrator block that the apply writes to `group.json` but
   *  that the RUNNING pane will not pick up until it is resumed (`model`,
   *  `effort`, `context`). Empty is the common case. */
  next_resume: string[];
  diff: RosterDiff;
  /** The roster the switch would install, resolved exactly as a launch would
   *  resolve it. */
  blocks: WorkflowStatusBlock[];
  /** The gate the new file declares, with `satisfiable`/`missing_blocks`
   *  computed against the roster ABOVE — so the modal can say "this gate names
   *  a reviewer the new roster cannot spawn" before the human clicks. */
  gate: WorkflowGateStatus | null;
}

/** Read-only: what applying `name` to this group would change (#1689 slice B).
 *
 *  Rejects — with a message naming why — when workflow mode is off for the
 *  group, when `name` is not a usable workflow name, and when the file it names
 *  is absent or will not parse. A resolved preview whose `refusal` is set is a
 *  different thing: the switch is understood and cannot be applied live. */
export const workflowSwitchPreview = (groupId: string, name: string): Promise<WorkflowSwitchPreview> =>
  invoke<WorkflowSwitchPreview>("orch_workflow_switch_preview", { groupId, name });

/** Apply a named workflow to a LIVE group (#1689 slice B) — human action,
 *  never agent-triggered, and only ever from a confirmation built on
 *  `workflowSwitchPreview`.
 *
 *  Swaps the roster for FUTURE spawns, rewrites `group.json`, reconciles the
 *  group dir's instruction files and re-arms the merge gate. Agents already
 *  live keep the block they were spawned under; a bare resume of a session
 *  whose block the new roster dropped is refused. Rejects on the same
 *  conditions the preview does, plus the preview's own `refusal` — and it also
 *  rejects when `expectDigest` does not match the file as it stands now, which
 *  is the file having been edited between the preview and the confirmation.
 *  Resolves to the same shape a following `workflowStatus` read would return.
 *
 *  Always pass the `digest` the preview returned. Passing `null` is a caller
 *  saying it has no confirmation to honour, and the audit row records that
 *  rather than pretending the two agreed. */
export const applyWorkflow = (
  groupId: string,
  name: string,
  expectDigest: string | null
): Promise<WorkflowStatus> =>
  invoke<WorkflowStatus>("orch_apply_workflow", { groupId, name, expectDigest });

// ---------- merge queue (#581 slice F): READ-ONLY visibility ----------
//
// The queue itself is host-run (docs/design/merge-queue.md §3) — the frontend
// neither enqueues, cancels, nor lands anything, and there is deliberately no
// wrapper here that could. This is one read of the group's `merge_queue.json`,
// projected backend-side by `mergeqview::project`; the DOM-free model that
// turns it into chrome lines is `mergequeue.ts`.
//
// The wrapper lives here rather than in `pty.ts` — where the design note's
// §11.6 sentence points, echoing CLAUDE.md constraint 5's wording — because
// `pty.ts` is the PTY-lifecycle/session bridge and every one of loomux's
// ~50 `orch_*` wrappers is in this module. Constraint 5's actual requirement
// (no module outside a typed wrapper touches Tauri IPC) is met either way;
// putting an orchestration read in the PTY bridge would only cross a module
// boundary the rest of the frontend keeps.

/** One PR in the queue, as `orch_merge_queue` reports it (§11.3's entry).
 *
 *  `state` is typed as a plain string on purpose: it is one of the eight the
 *  backend core defines, but this is the WIRE, and narrowing it here would
 *  make a ninth word from a future build a silent `never` rather than the loud
 *  failure `mergequeue.ts` turns it into. */
export interface MergeQueueEntry {
  pr: number;
  state: string;
  /** Why a `queued` entry is not batchable right now (§4 — "paused" is a live
   *  predicate, not a ninth state). `null` when it is eligible. */
  blocked_reason: string | null;
  head: string;
  enqueued_ms: number;
  /** The batch this entry is in, while it is in one. */
  batch: string | null;
}

/** The one in-flight batch (§11.3), or `null` when nothing is in flight. */
export interface MergeQueueBatch {
  id: string;
  prs: number[];
  state: string;
  draft_pr: number | null;
  scratch_sha: string;
  started_ms: number;
}

/** The `orch_merge_queue` payload.
 *
 *  `status` is a closed vocabulary and the four cases are genuinely different
 *  — collapsing them would make "no queue here" and "a queue this build cannot
 *  read" the same picture, which is the one confusion this surface must not
 *  create:
 *  - `absent` — no `merge_queue.json`: the feature is off (the product
 *    default) or nothing was ever enqueued.
 *  - `unreadable` — the file is there and did not parse (a torn write, or a
 *    state word this build does not know). `detail` says which.
 *  - `unsupported-version` — a schema this build may misread; refused rather
 *    than rendered.
 *  - `ok` — everything below is live.
 *
 *  `entries_total` is the count in the FILE and `truncated` is reported by the
 *  backend reader that did the cutting (never inferred from `entries.length`,
 *  which cannot tell a cut list from an exactly-full one). */
export interface MergeQueueStatus {
  status: string;
  detail: string | null;
  version: number | null;
  /** The branch the queue lands on — `""` when there is none (a drained queue
   *  releases its target; §4). Never the default branch: constraint 7 and the
   *  note's §7 make that structurally unreachable, host-side. */
  target: string;
  entries: MergeQueueEntry[];
  entries_total: number;
  truncated: boolean;
  batch: MergeQueueBatch | null;
}

/** The group's merge queue, read-only (#581 slice F). Fetched on the same
 *  group open/refresh cadence as `workflowStatus`, not polled hot. */
export const mergeQueue = (groupId: string): Promise<MergeQueueStatus | null> =>
  invoke<MergeQueueStatus | null>("orch_merge_queue", { groupId });

// ---------- cross-workspace channels (#271): human-only connect/disconnect ----------
//
// A channel is a human-connected set of two-or-more agent panes, possibly in
// different orchestration groups/tabs. The connect/disconnect gesture and
// every membership mutation are Tauri commands only — there is deliberately
// no MCP tool an agent can call to open/close/join one (CLAUDE.md constraint
// 5/6). An agent's only surface is the `channel_send`/`channel_status` MCP
// tools, which broadcast/read against the membership graph a human built.
//
// This module exposes the typed command wrappers and the `orch-channel`
// event payload shape; wiring them into pane chrome (the connect menu, the
// header chip, the `orch-channel` listener) is the UI slice's job.

/** One member of a channel, as the backend resolves it — cached name/role so
 *  a rendered chip/roster doesn't need a second agent lookup. `direction`/
 *  `can_send`/`delivery_only` are the #271 W3 addendum's directional fields
 *  (part B7/A4). */
export interface ChannelMember {
  group: string;
  agent_id: string;
  name: string;
  role: OrchRole | "solo";
  direction: "sender" | "receiver";
  can_send: boolean;
  delivery_only: boolean;
}

/** A live cross-workspace channel (backend `Channel`). */
export interface OrchChannel {
  id: string;
  created_ms?: number;
  sender: string;
  /** The pane chip's number (channelmodel.rs's `Channel.display_number`) — the lowest
   *  positive integer not used by any other live channel, NOT `id`'s numeric
   *  suffix (#271 follow-up: the suffix never stops climbing, even across a
   *  disconnect — see channel.ts's `channelColor` doc). */
  display_number: number;
  members: ChannelMember[];
}

/** Connect two agent panes (possibly in different groups) into a channel.
 *  Human-only. Per the backend's join rules: both free mints a new channel;
 *  one free + one already-connected joins the free pane into that channel
 *  (multi-party); both already connected to different channels is rejected.
 *
 *  `senderAgent` (#271 W3 addendum, part B) means something different for a
 *  MINT than a JOIN (review round 2, B1 — this ambiguity was the bug):
 *  - **Fresh mint** (neither pane connected): `senderAgent` DESIGNATES the
 *    new channel's sender — must be `fromAgent` or `toAgent`, and that pane
 *    must hold a channel token (a delivery-only pane can never be the
 *    sender).
 *  - **Join** (either pane already connected): the channel's sender already
 *    exists; `senderAgent` only CONFIRMS who that is, and is very often
 *    neither `fromAgent` nor `toAgent` — the completion gesture can land on
 *    ANY existing member (the sender, or a plain receiver), and the true
 *    sender may be a third pane entirely. Pass the target channel's actual
 *    current sender (`PaneIdentity.senderId`), not either connect-call
 *    argument.
 *
 *  Returns the resulting channel. */
export const channelConnect = (
  fromGroup: string,
  fromAgent: string,
  toGroup: string,
  toAgent: string,
  senderAgent: string,
): Promise<OrchChannel> =>
  invoke<OrchChannel>("orch_channel_connect", { fromGroup, fromAgent, toGroup, toAgent, senderAgent });

/** Result of disconnecting one pane from its channel. */
export interface ChannelDisconnectResult {
  channel_id: string;
  /** True if membership dropped below 2 — OR the disconnected pane was the
   *  channel's sender (#271 W3 addendum, part B: a star topology has exactly
   *  one hub) — and the whole channel was torn down. */
  closed: boolean;
  remaining: number;
}

/** Disconnect one agent pane from its channel. Human-only; tears the channel
 *  down (and strands/notifies any remaining member) if this drops it below
 *  2 members, or if the disconnected pane was the sender. */
export const channelDisconnect = (group: string, agent: string): Promise<ChannelDisconnectResult> =>
  invoke<ChannelDisconnectResult>("orch_channel_disconnect", { group, agent });

/** Every live channel, for cross-tab indicators on tab switch. */
export const channelList = (): Promise<OrchChannel[]> => invoke<OrchChannel[]>("orch_channel_list", {});

/** The channel one pane belongs to, or null — for a single pane's header
 *  chip on tab switch / reconnect. */
export const channelForPane = (group: string, agent: string): Promise<OrchChannel | null> =>
  invoke<OrchChannel | null>("orch_channel_for_pane", { group, agent });

/** Reassign a channel's sender without reconnecting (#271 W3 addendum, part
 *  B5). Human-only; `newSenderAgent` must already be a member and hold a
 *  token. Clears every member's reply credit and notifies both roles. */
export const channelSetSender = (channelId: string, newSenderAgent: string): Promise<OrchChannel> =>
  invoke<OrchChannel>("orch_channel_set_sender", { channelId, newSenderAgent });

/** Payload of the `orch-channel` event, emitted by the backend on every
 *  connect/disconnect/teardown/sender-swap so cross-tab UI (chips, dock
 *  mirror, tab-strip dot) can update without polling. */
export interface OrchChannelEvent {
  kind: "connected" | "disconnected" | "closed" | "updated";
  channel_id: string;
  /** Present on disconnected/closed: the pane that left. */
  agent?: string;
  /** Present on connected/updated: the channel's current sender. */
  sender?: string;
  /** The chip number (channelmodel.rs's `Channel.display_number`) — present on every
   *  kind, including `closed` (captured before teardown), so a `connected`/
   *  `disconnected`/`updated` handler always has it on hand without a second
   *  lookup. */
  display_number: number;
  /** Current membership after the change (empty on `closed`). */
  members: ChannelMember[];
}

// ---------- standalone panes (#271 W3 addendum, part A) ----------
//
// A standalone (launcher) pane has no orchestration group. These mint/bind/
// adopt a channel-scoped MCP identity for it — human-only Tauri commands,
// reached from the launcher's agent-pane spawn path (`solo_prepare`/
// `solo_bind`) or the pane-menu Connect gesture against a pane with none yet
// (`solo_adopt`). See `OrchRegistry::solo_prepare`/`solo_bind`/`solo_adopt`.

/** What `orch_solo_prepare` returns: the minted agent id, the exact per-CLI
 *  flag string to append to the launched command line (empty for a
 *  delivery-only CLI), and whether this pane ended up delivery-only (no
 *  config seam for its CLI — codex/gemini/opencode/custom today). */
export interface SoloPrepared {
  agent_id: string;
  mcp_args: string;
  delivery_only: boolean;
}

/** Mint a channel-scoped identity for a newly-launching standalone pane
 *  BEFORE it boots, so `mcp_args` can be appended to its command line. Call
 *  once per new agent pane, from the launcher's spawn path — never for
 *  terminal/content panes (#271 W3 addendum: "gate eager solo-prepare to
 *  agent panes only"). */
export const soloPrepare = (cli: string, cwd: string, name: string): Promise<SoloPrepared> =>
  invoke<SoloPrepared>("orch_solo_prepare", { cli, cwd, name });

/** Bind a just-spawned solo pane's pty to the `AgentEntry` `soloPrepare`
 *  created. Call right after `spawnPty` resolves, mirroring the
 *  orchestration group's `bind_agent` round trip. */
export const soloBind = (agentId: string, ptyId: number): Promise<void> =>
  invoke("orch_solo_bind", { agentId, ptyId });

/** Adopt an already-running pane (no channel identity yet — launched before
 *  this feature, or on a CLI the human didn't opt into channel tools for) as
 *  a delivery-only member, on its first Connect gesture. Idempotent by pty:
 *  re-adopting an already-adopted pty returns its existing agent id. */
export const soloAdopt = (
  ptyId: number,
  name: string,
  cwd: string,
  cli?: string | null,
  sessionId?: string | null
): Promise<{ agent_id: string }> =>
  invoke<{ agent_id: string }>("orch_solo_adopt", {
    ptyId,
    name,
    cwd,
    cli: cli ?? null,
    sessionId: sessionId ?? null,
  });

/** What `orch_fork_agent` answers: the fork's agent id, pane name, and its
 *  session id when the CLI's fork names the child up front (claude per L1,
 *  pi) — null where the vendor mints it and orrerix learns it later. */
export interface ForkedAgent {
  agent_id: string;
  name: string;
  session_id: string | null;
}

/** Fork a DELEGATE's session into a new agent pane in its group (#3318 F2) —
 *  the human's route to `OrchRegistry::fork_agent`, the same registry method
 *  the `fork_session` MCP tool reaches, so every refusal reads the same. The
 *  new pane arrives through the ordinary `orch-spawn-request`. */
export const orchForkAgent = (groupId: string, agentId: string, name?: string): Promise<ForkedAgent> =>
  invoke<ForkedAgent>("orch_fork_agent", { groupId, agentId, task: null, name: name?.trim() || null });

/** Tell the backend what became of a lead's self-fork request (#3318 F2,
 *  review round 1): `opened`, or the reason it did not. The backend's
 *  `agent-fork-requested` row is written before anything opens; this is what
 *  puts the OUTCOME beside it (`agent-fork` / `agent-fork-failed`). */
export const orchForkSoloResult = (groupId: string, agentId: string, opened: boolean, detail: string): Promise<void> =>
  invoke("orch_fork_solo_result", { groupId, agentId, opened, detail });

/** Start the solo-pane copilot autopilot consent watcher (#364): a copilot
 *  pane launched with `--autopilot` opens a blocking "Enable autopilot mode"
 *  dialog on its first message submit, and for a solo pane that's the human's
 *  own first Enter — nothing else would answer it. Call right after
 *  `spawnPty` resolves, whenever the pane is copilot AND the Autopilot
 *  checkbox was on (`AgentLaunchSpec.watchCopilotAutopilot`), independent of
 *  whether a channel identity (`soloBind`) was also minted for it. */
export const confirmSoloCopilotAutopilot = (ptyId: number, cli: string): Promise<void> =>
  invoke("orch_confirm_solo_copilot_autopilot", { ptyId, cli });

// ---------- lead panes (#2519) ----------
//
// A lead pane is a HUMAN's agent pane that owns a real, lightweight
// orchestration group: the human types into it, and it spawns orrerix panes
// as its helpers instead of the harness's own in-process subagents. The two
// commands mirror `soloPrepare`/`soloBind` in shape — mint before the pane
// boots so the MCP flags can go on its command line, bind once the pty is up —
// and differ in what they mint: a whole group with the lead as its ROOT, not a
// channel-scoped identity in the shared `__solo__` group. See
// `docs/design/lead-pane.md`.

/** What `orch_lead_prepare` returns: the group it just minted, the lead's own
 *  agent id in it, and the exact per-CLI flag string to append to the launched
 *  command line.
 *
 *  `mcp_args` is never empty here, unlike `SoloPrepared`'s: a lead with no
 *  orrerix MCP server holds none of the tools the toggle grants, so the
 *  backend REFUSES the prepare for a CLI whose MCP config cannot ride the
 *  command line (opencode, codex) rather than returning a delivery-only pane.
 *  The launcher hides the toggle for those CLIs too, so the refusal is a
 *  backstop, not the normal path. */
export interface LeadPrepared {
  group_id: string;
  agent_id: string;
  mcp_args: string;
}

/** Mint a lead group and the lead's identity BEFORE its pane boots, so
 *  `mcp_args` can be appended to its command line. Called once per lead
 *  launch, from the launcher's agent-pane spawn path (and again on restore,
 *  which re-mints rather than resuming — a lead group cannot be resumed).
 *
 *  The guardrails are the launcher's own numbers, threaded through unchanged:
 *  they govern the lead's CHILDREN (cap, spawn rate, idle-kill, watchdog),
 *  never the lead pane itself — a human pane is silent when the human is. */
export const leadPrepare = (
  cli: string,
  cwd: string,
  name: string,
  guardrails: {
    maxAgents: number;
    autoOps: boolean;
    idleKillMinutes: number;
    maxSpawnsPerHour: number;
    watchdogStallMinutes: number;
  }
): Promise<LeadPrepared> =>
  invoke<LeadPrepared>("orch_lead_prepare", {
    cli,
    cwd,
    name,
    maxAgents: guardrails.maxAgents,
    autoOps: guardrails.autoOps,
    idleKillMinutes: guardrails.idleKillMinutes,
    maxSpawnsPerHour: guardrails.maxSpawnsPerHour,
    watchdogStallMinutes: guardrails.watchdogStallMinutes,
  });

/** Bind a just-spawned lead pane's pty to the `AgentEntry` `leadPrepare`
 *  created, and let the backend type its kickoff. Call right after `spawnPty`
 *  resolves, mirroring `soloBind` — with the one difference that this DELIVERS:
 *  the kickoff is what tells the pane it is a lead, so a bind that never
 *  happens leaves a pane holding the tools and knowing nothing about them. */
export const leadBind = (agentId: string, ptyId: number): Promise<void> =>
  invoke("orch_lead_bind", { agentId, ptyId });
