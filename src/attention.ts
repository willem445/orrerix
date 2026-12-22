// Pure presentation mapping for attention-routing (#6): a backend attention
// reason → the label and urgency used to badge a pane. Kept DOM-free so both
// the pane header chip and the minimize-dock chip render it identically, and
// so the mapping is unit-testable.

/** Reasons the backend attention scan emits (see the Rust `AttentionItem`). */
export type AttentionReason =
  | "held-dialog"
  | "blocked"
  | "provider-limit"
  | "dialog"
  | "stranded"
  | "waiting"
  | "report"
  | "question"
  | "gate";

export interface AttentionPresentation {
  /** Short glyph+word label shown in the header chip / dock chip tooltip. */
  label: string;
  /** `held-dialog`, `blocked`, `provider-limit`, `dialog` and `stranded` are the
   *  urgent
   *  ones — callers tint them red rather than amber. */
  urgent: boolean;
}

const LABELS: Record<string, string> = {
  // #946 Q4 / #1091 slice H: a blocking dialog holding the orchestrator's
  // own delivery pipe — the belt for CLIs the AskUserQuestion deny can't
  // reach. Outranks `blocked` (see the Rust `attention_tick` doc) because it
  // strands every OTHER agent's report too, not just this pane's own status.
  "held-dialog": "⛔ held on a dialog",
  blocked: "⚠ blocked",
  // #2811 S5a: the account behind this pane's model is out of budget and its
  // CLI is parked on the provider's own refusal. Urgent, and the only URGENT
  // reason here that no gesture INSIDE the terminal can clear — `gate` is not
  // terminal-clearable either (it is board state, cleared by moving the task),
  // but it is an amber decision rather than a wedged pane, which is the
  // distinction being drawn. The remedy
  // is billing, or a different `model:` in the workflow file, which is why the
  // backend `detail` always names it. Raised once per group per provider
  // however many panes were stopped, so the chip is on one pane and the count
  // is in the detail.
  "provider-limit": "⛔ provider limit",
  // #2850 S3b / #3190: a structured pane parked on an extension-UI dialog.
  // Ranked with `stranded` in `attention_tick` — pi waits on stdin
  // indefinitely, so the pane will not un-wedge itself and every delivery
  // behind it waits too — and one rung under `provider-limit`, the only wedge
  // here nothing done IN the terminal clears at all. Distinct from
  // `held-dialog` (the orchestrator's own delivery pipe being held); this is
  // the pane's own dialog, answered through the pane.
  dialog: "⛔ dialog",
  // #496 PR-C: a delivered prompt that was never submitted. Distinct from
  // `waiting` on purpose — a waiting pane is asking something and will keep
  // asking; a stranded one is wedged and stays wedged until an Enter lands.
  stranded: "⚠ stuck prompt",
  waiting: "⚠ waiting",
  report: "✓ reported",
  // #1091 slice D: a pending `ask_human` row this pane (orchestrator-only
  // today) is waiting on. Amber like `gate`, not urgent — it's a decision on
  // the human's own pace, not a wedged pane.
  question: "❓ question",
  gate: "⚑ your call",
};

/** Every reason this module knows a label for — the population the
 *  classification partition below is checked over. Read off `LABELS` rather
 *  than re-listed, so a reason added there cannot be missing from the guard
 *  that is supposed to notice it (#2122 slice A). */
export const KNOWN_ATTENTION_REASONS: readonly string[] = Object.keys(LABELS);

/** Attention reasons rendered as urgent (red, not amber): the pane is stuck
 *  and will not un-stick itself. Kept as a set so adding a reason is one edit
 *  — `tabroute.ts` mirrors this rule (see its note on why it can't import). */
const URGENT: ReadonlySet<string> = new Set([
  "held-dialog",
  "blocked",
  "provider-limit",
  "dialog",
  "stranded",
]);

/** Attention reasons that are a DECISION waiting on the human's own pace rather
 *  than a wedged pane — amber, not red, and the ones a "needs you" count is
 *  really about (#2122 slice A). Exported because `agentrows.ts` needs exactly
 *  this class for its `question` rung, and a hand-maintained second copy over
 *  there means a reason added HERE renders a chip while silently missing that
 *  rung and undercounting the badge (#2195 review, rev-std finding 2).
 *
 *  Deliberately not derivable as "the complement of `URGENT`": `waiting` is
 *  non-urgent too and is emphatically NOT a decision — it is a finished turn,
 *  which the ladder reads on its own `turn-done` rung. `report` (#2367) is
 *  non-urgent and not a decision either — the agent has called `report(...)`
 *  and is waiting on the ORCHESTRATOR, which is why it has its own class below.
 *  The classes are independent, which is why `every reason in LABELS is
 *  classified exactly once` in `test/attention.test.ts` pins the partition
 *  rather than one set: adding a reason to `LABELS` without deciding which
 *  class it is fails there, loudly, instead of defaulting into the quietest
 *  answer. */
export const DECISION_REASONS: ReadonlySet<string> = new Set(["question", "gate"]);

/** Attention reasons where the agent has CALLED IN and is waiting on its
 *  orchestrator — not on the human (#2367). The header chip has always worded
 *  this "✓ reported"; the Agents tab used to file it under `question` because
 *  the reason sat in `DECISION_REASONS`, which counted it in the needs-you
 *  badge and told the human a decision was owed when the orchestrator is the
 *  one who owes the read. Its own exported class so `agentrows.ts` gets its
 *  own `reported` rung from here and the classification partition pin sees
 *  all four classes. */
export const REPORT_REASONS: ReadonlySet<string> = new Set(["report"]);

/** Whether a fresh `(reason, detail)` reading differs from the one currently
 *  applied to a pane — the identity check `Pane.setAttention` gates its DOM
 *  work on (#1091 slice D review). `detail` participates deliberately:
 *  several reasons carry a live count/status in `detail` while the reason
 *  string itself stays put — `question`'s "N pending question(s)" as N
 *  grows, `gate`'s "task is {status}" as the task moves between gate
 *  statuses without leaving the gate set. A reason-only check would freeze
 *  the tooltip at whatever text first raised the chip; this is why the
 *  earlier version of this check (`reason === this.attentionReason` alone)
 *  was a real defect, not merely an optimization choice. */
export function attentionChanged(
  prevReason: string | null,
  prevDetail: string | null,
  nextReason: string | null,
  nextDetail: string | null,
): boolean {
  return nextReason !== prevReason || nextDetail !== prevDetail;
}

/** Map an attention reason to its label + urgency. Unknown reasons fall back
 *  to a generic non-urgent badge rather than throwing, so a new backend reason
 *  never blanks the UI. */
export function attentionPresentation(reason: string): AttentionPresentation {
  return {
    label: LABELS[reason] ?? "⚠ attention",
    urgent: URGENT.has(reason),
  };
}

/** A pane's current attention state, as exposed by `Pane.attention`. */
export interface PaneAttention {
  label: string;
  urgent: boolean;
  detail: string | null;
}

/** How a minimized pane's dock chip reflects its attention state. */
export interface DockChipAttention {
  /** Whether the chip shows the "needs attention" dot/pulse. */
  needsAttention: boolean;
  /** Red (urgent) vs amber pulse. */
  urgent: boolean;
  /** Chip tooltip. */
  title: string;
}

/** Decide how a minimized pane's dock chip mirrors the pane's attention state
 *  (#6 detection surfaced on the #26/#31 dock chip): the dot mirrors the header
 *  chip so minimizing a pane never hides an ask — e.g. an agent parked on an
 *  interactive question (#40) shows the dot even while docked. Pure so the
 *  dock-dot path is testable without a DOM. */
export function dockChipAttention(
  paneName: string,
  attn: PaneAttention | null,
): DockChipAttention {
  if (!attn) {
    return { needsAttention: false, urgent: false, title: `Restore ${paneName}` };
  }
  return {
    needsAttention: true,
    urgent: attn.urgent,
    title: `${attn.label} — ${attn.detail ?? "needs you"} · restore ${paneName}`,
  };
}
