// Typed wrappers for the per-repo decision inbox, the attention scan and the
// strip snapshot — the backend commands a solo agent pane's Decisions view, its
// pane badges and its cache-age and prompt-cost chips read through.
//
// The Rust backend owns the registry and every file; this module only names the
// commands and their wire shapes, so the views never call `invoke` with a bare
// string (constraint 5: `transport.ts` is the only `@tauri-apps` importer).

import type { WakeCostReading } from "./cacheage";
import type { NeedsYouView, OrchQuestion } from "./decisions";
import type { PromptCostInputs } from "./promptcost";
import { invoke } from "./transport.ts";

/** One pane that needs the human, from the backend attention scan. `reason`
 *  is (most→least urgent) "held-dialog" | "blocked" | "provider-limit" |
 *  "dialog" | "stranded" | "waiting" | "report" | "question" | "gate" —
 *  #946 Q4 / #1091 slice H added "held-dialog" at the top; #1091 slice D added
 *  "question" between "report" and "gate"; #2811 S5a added "provider-limit"
 *  between "blocked" and "stranded"; #2850 S3b added "dialog" between
 *  "provider-limit" and "stranded". */
export interface AttentionItem {
  /** Empty for a plain pane, which is keyed only by pty_id. */
  agent_id: string;
  group: string;
  name: string;
  /** The pane's channel role (`"solo"` for a standalone agent pane), or null. */
  role: string | null;
  pty_id: number | null;
  reason: string;
  detail: string;
}

/** The human explicitly dismissed a pane's "⚠ stuck prompt" chip (#825 M1): the
 *  deliberate gesture that releases a LATCHED stranded badge, valid for every
 *  blocker class — including the ones no reading of the pane can ever release.
 *
 *  Deliberately not tied to pane focus: that gesture is ambiguous (the human
 *  focuses a pane to type in it), and a chip that may be the only trace of an
 *  unsubmitted prompt must not come down on an ambiguous signal. Takes the CHIP down and nothing else — no hold is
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

// ---------- the published strip snapshot (#1608) ----------
//
// ONE invoke answers every pane's usage row. The backend publishes an immutable
// snapshot on a 1 s cadence and serves it by pointer clone, so the call takes no
// registry lock and cannot park (`docs/design/polled-views.md`). The tab strip
// reads it every few seconds and hands it to the pane cache-age chip
// (`cacheage.ts`) and the next-prompt estimate (`promptcost.ts`), whose
// structural types this one satisfies.

/** One agent's usage row, the fields the pane chips read. Optional where a
 *  backend that predates a field sends none — the readers treat absence as
 *  "nothing known". */
export interface StripAgentUsage {
  id: string;
  /** Where the usage figures came from (`transcript`, `statusline`, `none`, …). */
  source?: string;
  last_active_ms?: number | null;
  cache_ttl_minutes?: number | null;
  cache_cooling_after_ms?: number | null;
  last_wake?: WakeCostReading | null;
  compact_supported?: boolean;
  cache_ttl_source?: string | null;
  prompt_cost?: PromptCostInputs | null;
}

/** One group's slice of the strip snapshot. */
export interface StripGroupView {
  summary: { agents: { id: string; compaction?: { status: string } | null }[] } | null;
  usage: { live_agents: StripAgentUsage[] } | null;
}

/** `orch_strip_view()` — every live group's strip pair in one read. `meta.age_ms`
 *  is the OLDEST group's age. */
export interface StripViewPayload {
  meta: { age_ms: number };
  groups: Record<string, StripGroupView>;
}

/** The whole strip snapshot in one read. `bound` is the caller's group-bound tab
 *  ids; each id stamps a short lease so a closed tab stops being computed. */
export const stripView = (bound: string[]): Promise<StripViewPayload> =>
  invoke<StripViewPayload>("orch_strip_view", { bound });
