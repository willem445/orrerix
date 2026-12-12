// Pure connect-gesture reducer + per-channel color/number assignment for #271's
// cross-workspace channel UI. DOM-free (node:test loadable), mirrors watchline.ts /
// orchbadge.ts. Holds no state itself: there is at most one armed connect gesture live
// at a time, globally, across every tab, and orchestration.ts keeps that single
// module-level `pending` variable — calling `reduceConnect` on every fired
// `PaneMenuAction` to get the next pending state plus whatever backend call (if any)
// needs to happen. Keeping the reducer pure (explicit state in, next state + effect
// out) is what makes the arm/complete/cancel/self-click machine unit-testable without
// simulating a DOM (CLAUDE.md's testing convention).

import type { PaneMenuAction, PendingConnect } from "./panemenu";
import type { PaneChannelBadge } from "./pane";
import { IDENTITY } from "./theme.ts";

export type ConnectEffect =
  | { kind: "none" }
  /** `senderAgent` (#271 W3 addendum, part B2) is the explicit direction choice made
   *  at completion — always `from.agentId` or `to.agentId` (or, on a join, whichever
   *  agent already drives that channel), never inferred from gesture order. */
  | { kind: "connect"; from: PendingConnect; to: PendingConnect; senderAgent: string }
  | { kind: "disconnect"; group: string; agentId: string }
  /** Human-only sender swap (B5): reassign an already-live channel's sender without
   *  reconnecting. */
  | { kind: "set-sender"; channelId: string; newSenderAgent: string };

/** One fired pane-menu action → the next pending-arm state, plus what to actually do.
 *  `connect-arm` and `connect-cancel` only change the pending state (arming is a pure
 *  UI gesture — no backend call until a SECOND pane completes it). `connect-complete`
 *  clears pending and hands back the `connect` effect (with its direction); `disconnect`
 *  hands back the `disconnect` effect and ALSO clears pending if the disconnected pane
 *  happened to be the armed source (there is nothing left to complete against);
 *  `set-sender` doesn't touch the pending-arm state at all — it's a mutation on an
 *  already-live channel, orthogonal to the connect gesture. */
/** The pane-menu actions this reducer is about — every one EXCEPT the watch
 *  toggle (#3319), which is a local mark on one pane with no channel meaning
 *  at all, the quick-run controls (#3679), and the terminal-mode reset
 *  (#3894), which acts on one pane's xterm instance and nothing else, and
 *  "Back to launcher", which replaces one pane in its own tab.
 *
 *  Subtracted from `PaneMenuAction` rather than listed, so a NEW connect action
 *  is covered here the moment it is declared and only a deliberate second
 *  exclusion can ever narrow this. The compiler is what enforces the split: the
 *  switch below is exhaustive with no `default`, so adding `toggle-watch` to
 *  the union without this made `reduceConnect` fail to compile — which is how
 *  the exclusion was found rather than assumed. */
export type ConnectAction = Exclude<
  PaneMenuAction,
  { kind: "toggle-watch" } | { kind: "quick-control" } | { kind: "reset-terminal-modes" } | { kind: "back-to-launcher" }
>;

export function reduceConnect(
  action: ConnectAction,
  pending: PendingConnect | null
): { pending: PendingConnect | null; effect: ConnectEffect } {
  switch (action.kind) {
    case "connect-arm":
      return { pending: action.source, effect: { kind: "none" } };
    case "connect-cancel":
      return { pending: null, effect: { kind: "none" } };
    case "connect-complete":
      return {
        pending: null,
        effect: { kind: "connect", from: action.from, to: action.to, senderAgent: action.senderAgent },
      };
    case "disconnect":
      return {
        pending: pending && pending.agentId === action.pane.agentId ? null : pending,
        effect: { kind: "disconnect", group: action.pane.group, agentId: action.pane.agentId },
      };
    case "set-sender":
      return {
        pending,
        effect: action.pane.channelId
          ? { kind: "set-sender", channelId: action.pane.channelId, newSenderAgent: action.pane.agentId }
          : { kind: "none" },
      };
    case "promote":
      // #407: promotion is not a channel action — it has no effect here — but it
      // does invalidate an arm pointing at THIS pane: the promotion retires the
      // pane's `__solo__` identity (backend-side, `PromoteConfig.solo_agent_id`),
      // so completing that arm afterwards would name a dead agent. Same rule
      // `disconnect` already applies to its own source, and the same direction of
      // error: an arm cleared once too often costs one right-click, while an arm
      // that outlives its identity costs a failure the human can't read. Cleared
      // on the GESTURE rather than on a successful promotion, because the reducer
      // is pure — it sees the action, never the outcome.
      return {
        pending: pending && action.soloAgentId !== null && pending.agentId === action.soloAgentId ? null : pending,
        effect: { kind: "none" },
      };
    case "fork":
    case "fork-delegate":
      // #3318 F1 (F2 for a delegate): a fork is not a channel action AND, unlike `promote` above,
      // it retires nothing — the source pane keeps its process, its session
      // and its `__solo__` identity, which is the gesture's whole contract. So
      // an arm pointing at this pane is still valid afterwards and is left
      // exactly as it was; clearing it here would cost a right-click for no
      // reason. (The CHILD gets its own freshly-minted identity at open and is
      // a free pane, armable in its own right.)
      return { pending, effect: { kind: "none" } };
  }
}

/** Drop the pending arm if its source pane is no longer alive (#286 review
 *  finding 1): the armed pane can close — or its agent can die, kept open only
 *  as an exit banner — mid-gesture, and `pending` is a plain identity value
 *  with no dispose hook of its own to un-arm it. `isAlive` is supplied by the
 *  caller (orchestration.ts, from `Pane.isDisposed`) since a pane's liveness
 *  isn't something a DOM-free module can observe itself; this only decides
 *  what the result SHOULD be once that fact is known. Called lazily on the
 *  next menu-open rather than wired to a close callback — the backend would
 *  reject a completion against a dead agent either way (ids are never
 *  reused), so the only real bug was the stale "pairs with `<dead name>`"
 *  label, and the very next right-click, anywhere, is exactly when that label
 *  would next be shown. */
export function dropIfStale(pending: PendingConnect | null, isAlive: boolean): PendingConnect | null {
  return pending && !isAlive ? null : pending;
}

// ---------- per-channel color/number chip (#271: distinguish concurrent channels) ----------

// Reuses orchbadge.ts's GROUP_COLORS palette values (kept as a separate literal here,
// not an import: orchbadge.ts's palette is keyed by insertion-order group id, this one
// by a channel's OWN numeric suffix — different indexing scheme, same visual set, and
// importing would suggest a coupling that doesn't exist).
const CHANNEL_COLORS = [
  IDENTITY.azure,
  IDENTITY.jade,
  IDENTITY.amber,
  IDENTITY.violet,
  IDENTITY.cyan,
  IDENTITY.rose,
];

/** The chip's number/color are a pure function of the backend-assigned
 *  `displayNumber` (channelmodel.rs's `Channel.display_number`) — NOT the channel id's
 *  `chan-N` suffix. `id` is minted from a monotonic counter that never reuses
 *  a value (so audit history stays unambiguous), which means it keeps
 *  climbing even as channels close — a human live-testing PR #285 saw the
 *  chip read "⇄2" for the ONLY active channel, right after chan-1 (still
 *  "⇄1" a moment earlier) disconnected. `displayNumber` is a SEPARATE
 *  backend-minted field: the lowest positive integer not used by any other
 *  currently-live channel, so it's freed the instant its channel closes and
 *  the chip always reflects what's ACTUALLY connected. Still a pure function
 *  (no cache, no reset-between-tests seam) — just of a different input. */
export function channelColor(displayNumber: number): string {
  return CHANNEL_COLORS[displayNumber % CHANNEL_COLORS.length];
}

/** The pane header chip's text for a channel — short enough to sit before the title
 *  without crowding the role badge, and numbered (not just colored) so the indicator
 *  still disambiguates concurrent channels for a human who can't easily tell two
 *  similar accent colors apart. */
export function channelChipLabel(displayNumber: number): string {
  return `⇄${displayNumber}`;
}

/** One entry in a channel's member list, as the backend's `channel_members_json`
 *  serializes it (registry/channels.rs) — `direction`/`can_send`/`delivery_only` are the #271 W3
 *  addendum's directional fields (part B7/A4). */
export interface ChannelBadgeMember {
  agent_id: string;
  name: string;
  direction?: "sender" | "receiver";
  can_send?: boolean;
  delivery_only?: boolean;
}

/** Build the pane header's channel badge (pane.ts's `setConnected` input) from a
 *  channel id, its backend-assigned display number, and its member list, for
 *  whichever member `selfAgentId` is — used both by the live `orch-channel` event
 *  handler and by the on-open rehydration read (`channelForPane`), so the two paths
 *  can't render the chip differently. `displayNumber` MUST come from the backend
 *  (restart hydration re-shows the same number the channel was minted with — it's
 *  state, not something the frontend recomputes) — never derived from `channelId`
 *  here, since `id` and the display number are deliberately different numbers (see
 *  `channelColor`'s doc).
 *
 *  `direction`/`canSend`/`deliveryOnly` describe THIS pane (`selfAgentId`'s own entry),
 *  not the peers — they drive the chip's arrow (outward for sender, inward for
 *  receiver) and the "receive-only" variant (#271 W3 addendum, part C). Default to a
 *  receiver with no send capability if `selfAgentId` isn't found in `members` (should
 *  not happen for a live channel — a defensive fallback, not a real UI state). */
export function channelBadge(
  channelId: string,
  displayNumber: number,
  members: readonly ChannelBadgeMember[],
  selfAgentId: string
): PaneChannelBadge {
  const me = members.find((m) => m.agent_id === selfAgentId);
  const senderMember = members.find((m) => m.direction === "sender");
  return {
    channelId,
    color: channelColor(displayNumber),
    label: channelChipLabel(displayNumber),
    peers: members.filter((m) => m.agent_id !== selfAgentId).map((m) => m.name),
    direction: me?.direction ?? "receiver",
    canSend: me?.can_send ?? false,
    deliveryOnly: me?.delivery_only ?? true,
    senderId: senderMember?.agent_id ?? null,
    senderName: senderMember?.name ?? null,
  };
}
