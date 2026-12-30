// Pure pane-header context-menu model for the cross-workspace connect gesture (#271),
// including the W3 addendum's standalone-pane membership + directional (sender/receiver)
// model. DOM-free — mirrors filemenu.ts: the SHAPE of the menu (what's offered, on which
// pane, in what pending-arm/direction state) is decided and unit-tested here;
// contextmenu.ts renders it and channels.ts executes the fired action against the
// backend.
//
// THE GESTURE (human-only, explicit, opt-in — the issue's hard requirement). Right-click
// a free agent pane → "Connect…" arms it. Right-click a SECOND pane → the completion
// menu, which (W3) is now DIRECTIONAL: a fresh two-party connect offers two explicit-arrow
// items ("Connect: A → sends to → B" / "Connect: B → sends to → A"), each disabled with a
// reason if that side can't hold the sender role (no token — a delivery-only pane).
// Joining a channel that already has a sender offers only "Join as receiver — driven by
// {sender}" (B4: a newcomer can only ever join as a receiver). Right-clicking the ARMED
// pane again offers "Cancel connecting…" instead of a second arm — that's how a self-click
// cancels. Arming is only ever offered on a FREE pane; an already-connected pane is still a
// valid completion TARGET while another pane is armed — that's how a free THIRD pane joins
// an existing channel (multi-party), matching connect_agents' join rules (registry/channels.rs): the
// direction of the GESTURE is always "arm the newcomer, complete on the target"; the
// direction of the CHANNEL (who may send) is a separate, explicit choice made at that
// completion moment.
//
// STANDALONE PANES (W3 part A). A standalone launcher pane now carries a channel identity
// too (`group: "__solo__"`, `agentId: "solo-N"`) once `orch_solo_prepare`/`orch_solo_bind`
// or `orch_solo_adopt` has run — so it stops hitting `NOT_CAPABLE_REASON` and is a normal
// connect target/source, full membership (claude/copilot) or delivery-only (everything
// else) exactly like an adopted pre-feature pane. `identity()` below is unchanged: the
// capability gate is still "does this pane have a group+agentId", it's just that solo panes
// now legitimately can.

import type { MenuItem } from "./contextmenu";
import { watchMenuLabel } from "./watchedpanes.ts";
import { canForkCli } from "./panerestore.ts";
import { isPaneOnlyCli } from "./agents.ts";

/** One pane's channel identity, as a connect action needs it — bound at
 *  arm/complete time (the same identity-vs-index discipline filemenu.ts's header
 *  describes for OpTarget), so a fired action carries a complete instruction rather
 *  than a pane reference that may have closed or rebound by the time it's read. */
export interface PaneIdentity {
  group: string;
  agentId: string;
  name: string;
  /** Whether this pane currently holds a channel-send-capable token (#271 W3
   *  addendum, part B6: "sender requires a token"). False for a delivery-only
   *  member — an adopted pre-feature pane, or a solo pane on a CLI with no MCP
   *  config seam (codex/gemini/opencode/custom). Gates whether this pane is
   *  eligible to be designated sender. */
  canSend: boolean;
  /** This pane's CURRENT channel's sender agent id/name, if it's already
   *  connected — `null` for a free pane. Drives the JOIN compatibility rule
   *  (B4): completing a connect against an already-connected pane can only
   *  ever add the newcomer as a receiver of that pane's EXISTING sender. */
  senderId: string | null;
  senderName: string | null;
  /** This pane's current channel id, or `null` if free — carried on the
   *  identity so a `set-sender` action (bound at menu-build time) has
   *  everything it needs without re-reading pane state later. */
  channelId: string | null;
}

/** The armed source of an in-progress connect gesture. There is at most one of these
 *  live at a time, globally, across every tab (channel.ts's `reduceConnect` is the
 *  state machine that maintains it). */
export type PendingConnect = PaneIdentity;

export type PaneMenuAction =
  | { kind: "connect-arm"; source: PaneIdentity }
  /** `senderAgent` is the explicit direction choice (B2) — always `from.agentId` or
   *  `to.agentId`, chosen at completion, never inferred from gesture order. */
  | { kind: "connect-complete"; from: PaneIdentity; to: PaneIdentity; senderAgent: string }
  | { kind: "connect-cancel" }
  /** Watch, or stop watching, the pane the menu was opened on (#3319). It
   *  carries NO pane reference, deliberately unlike its siblings here: the
   *  other actions are fired at a pane named in the action because the pane
   *  they act on may not be the one you right-clicked (a connect names both
   *  ends). This one always acts on the pane the menu belongs to, which the
   *  dispatcher already holds, and inventing a second way to say so would be a
   *  second thing that can disagree. */
  | { kind: "toggle-watch" }
  /** Turn off the input modes a program left switched on in this pane's
   *  terminal — mouse reporting, focus reporting, bracketed paste (#3894).
   *  Like `toggle-watch` it names no pane: it always acts on the menu's own,
   *  and it acts on the TERMINAL only — written into xterm.js locally, never
   *  to the PTY, and never a resize (see termmodes.ts). */
  | { kind: "reset-terminal-modes" }
  /** End what runs in this pane and show the launcher in its place, so the
   *  human can pick a different CLI (or kind) without closing the pane and
   *  opening a new one. Like `toggle-watch` it names no pane: it always acts
   *  on the menu's own. See `backToLauncherItem` for who is offered it. */
  | { kind: "back-to-launcher" }
  | { kind: "disconnect"; pane: PaneIdentity }
  /** Human-only sender swap (B5) — "Make this pane the sender" on a
   *  token-holding receiver of an already-live channel. */
  | { kind: "set-sender"; pane: PaneIdentity }
  /** Fork this pane's session (#3318 F1): open a NEW pane running the
   *  vendor's own fork of this one's conversation, leaving this pane
   *  untouched. Like the connect actions it carries a complete instruction —
   *  the session id AND the recorded LINE: the fork is built
   *  by rewriting that line, and a pane can be restarted or re-bound between
   *  the menu opening and the click. */
  | {
      kind: "fork";
      /** The session being forked — the PARENT. Full id, never a prefix. */
      sessionId: string;
      cli: string;
      /** The fork opens in the source's own directory: it is the human's own
       *  environment and a side quest on the same work is the gesture's whole
       *  point. */
      workdir: string;
      /** The source pane's recorded launch line, both representations — what
       *  the fork line is rewritten FROM, so the child keeps the model, the
       *  permission posture and every other flag the human launched with. */
      command: string | null;
      argv: string[] | null;
      /** The source pane's name, so the child can be named after it. */
      sourceName: string;
    };

export type PaneMenuItem = MenuItem<PaneMenuAction>;

/** The slice of a pane's state the menu needs — a structural subset of `Pane`'s
 *  channel fields, not an import of the `Pane` class (keeps this module
 *  DOM-free and node:test-loadable; see filemenu.ts's header for why a tested
 *  module can't value-import a DOM-touching sibling). */
export interface PaneConnectState {
  /** null for a pane with no channel identity at all — a shell/content pane, or a
   *  standalone launcher pane that hasn't been prepared/bound/adopted yet. Once a
   *  standalone pane HAS a channel identity (W3), this is its repo's group, or
   *  `"__solo__"` with none. */
  group: string | null;
  agentId: string | null;
  name: string;
  /** The channel this pane currently belongs to, or null if free. */
  channelId: string | null;
  /** Whether this pane currently holds a channel-send-capable token — see
   *  `PaneIdentity.canSend`. Irrelevant (and meaningless) for a pane with no
   *  identity at all. */
  canSend: boolean;
  /** This pane's current channel's sender, if connected — see `PaneIdentity`. */
  senderId: string | null;
  senderName: string | null;
  // The three values the fork gesture needs, read off the pane exactly as
  // `Pane.agentCli` / `Pane.sessionId` / `Pane.workdir` report them. They carry
  // the VALUES rather than booleans for the reason `PaneIdentity` carries a whole
  // identity: the fired action has to be a complete instruction.
  /** The normalized agent CLI this pane runs ("claude" | "copilot" | …), or
   *  null for a plain shell, a content pane, or a command that isn't an agent
   *  CLI at all (`npm run dev`). Non-null is what makes a pane one the fork
   *  gesture is about — see `forkItem`, where it is the only such gate. */
  agentCli: string | null;
  /** The pane's recorded full session id, or null when loomux hasn't minted or
   *  learned one yet (#440) — a pane nobody has prompted has no conversation to
   *  carry over. */
  sessionId: string | null;
  /** The pane's working directory — the fork opens in it. */
  workdir: string | null;
  /** Whether the human is currently watching this pane (#3319) — the only
   *  field here that gates nothing and enables nothing. Every pane can be
   *  watched, so this decides the item's VERB and never its presence. */
  watched: boolean;
  /** Whether this pane shows a terminal (#3894) — false for a content pane
   *  (files, to-do, a structured agent view), whose xterm is never on screen
   *  and has no program in it to have left a mode on. Gates only the
   *  "Reset terminal modes" item. */
  terminal: boolean;
  /** The pane's recorded launch line, both representations, exactly as
   *  `Pane.launchLine` reports them. A fork is that line rewritten, so the
   *  child keeps the model and posture the human launched with — carried on
   *  the state (and then on the action) rather than re-read at click time, the
   *  same reason `PaneIdentity` carries a whole identity. */
  command: string | null;
  argv: string[] | null;
  /** Whether this pane shows the launcher (the welcome form) right now. Such a
   *  pane has nothing to go back FROM, so it gets no "Back to launcher" item.
   *  Optional: absent reads as false. */
  welcome?: boolean;
}

/** #3894 — named here so the docs and the tests quote one spelling. */
export const RESET_TERMINAL_MODES_LABEL = "Reset terminal modes";

/** Named here so the docs and the tests quote one spelling. */
export const BACK_TO_LAUNCHER_LABEL = "Back to launcher";
/** The "Back to launcher" item, or null when the gesture is not about this pane.
 *
 *  - **null** for a pane that already shows the launcher.
 *  - **enabled** for every other pane: a standalone agent pane, a plain shell, a
 *    content pane, and an agent pane with no channel identity. Ending one of
 *    these is what closing it does already; the launcher then takes the same
 *    slot. */
export function backToLauncherItem(p: PaneConnectState): PaneMenuItem | null {
  if (p.welcome) return null;
  return { label: BACK_TO_LAUNCHER_LABEL, action: { kind: "back-to-launcher" } };
}

const NOT_CAPABLE_REASON =
  "This pane has no connectable agent — only standalone agent panes can join a channel.";
const PANE_ONLY_CONNECT_REASON =
  "Antigravity runs in agent panes only, so it cannot join a channel, as sender or receiver.";
const CANT_BE_SENDER_REASON =
  "This pane is receive-only — it has no channel token, so it can't be the sender.";

// ---------- fork this session (#3318 F1) ----------

const FORK_LABEL = "Fork session…";
const FORK_CLI_REASON =
  "This CLI has no fork orrerix can run (#3318). Its row in the capability table says why.";
const FORK_NO_SESSION_REASON =
  "orrerix doesn't know this pane's conversation yet — a fork copies the session it already has, so send this agent a prompt first.";
const FORK_NO_WORKDIR_REASON =
  "This pane has no working directory, and a fork opens in the directory its source is working in.";
const FORK_NO_COMMAND_REASON =
  "orrerix has no launch line recorded for this pane, and a fork is that line rewritten — there is nothing to rewrite.";

/** The fork item for this pane, or `null` when the gesture doesn't apply here
 *  at all.
 *
 *  Decided outside `buildPaneMenu`'s connect short-circuits: fork has nothing to
 *  do with channels, and an agent pane whose adopt-on-connect failed — no
 *  `group`, no `agentId`, so the connect half is `NOT_CAPABLE` — is still a
 *  perfectly forkable session. Ordering that decision after the short-circuit is
 *  exactly how the item would silently go missing on the panes it exists for.
 *
 *  `null` (no item) vs disabled-with-a-reason: no item for a pane the gesture is
 *  not about (a shell, a build watcher, a pane-only CLI), a disabled row WITH a
 *  reason for an agent pane that could plausibly be forked but is not eligible
 *  right now. Here the human is looking for the item, so silence would read as a
 *  missing feature. The fork opens as a standalone pane built here in the
 *  frontend, for every CLI with a fork seam (`canForkCli`). */
function forkItem(p: PaneConnectState): PaneMenuItem | null {
  // A recognized agent CLI is the whole gate: a command that is not an agent CLI
  // (`npm run dev`, `htop`) is not a conversation to fork.
  if (p.agentCli === null) return null;

  const refuse = (reason: string): PaneMenuItem => ({ label: FORK_LABEL, disabled: true, reason });
  if (!canForkCli(p.agentCli)) return refuse(FORK_CLI_REASON);
  if (!p.sessionId) return refuse(FORK_NO_SESSION_REASON);
  if (!p.workdir) return refuse(FORK_NO_WORKDIR_REASON);
  if (!p.command?.trim() && !p.argv?.length) return refuse(FORK_NO_COMMAND_REASON);
  return {
    label: FORK_LABEL,
    action: {
      kind: "fork",
      sessionId: p.sessionId,
      cli: p.agentCli,
      workdir: p.workdir,
      command: p.command,
      argv: p.argv,
      sourceName: p.name,
    },
  };
}

/** Why a fork must NOT proceed at the CLICK, though it was offered when the
 *  menu opened — or null when it may (#3331 item 1).
 *
 *  The menu binds the pane's session at BUILD time, and a pane can be
 *  restarted or re-bound between the right-click and the click: forking the id
 *  the menu captured would then fork the PREVIOUS session and hand the child a
 *  conversation the pane is no longer having. So the click re-reads the pane
 *  and refuses when either fact the fork line is built from has moved — the
 *  session, or the CLI (a different CLI means a different fork grammar
 *  altogether). Refusing rather than silently forking the new session: the
 *  human chose to fork the conversation they were looking at. */
export function forkClickRefusal(
  action: { sessionId: string; cli: string },
  now: { sessionId: string | null; agentCli: string | null }
): string | null {
  if (now.agentCli !== action.cli) {
    return "This pane is running a different CLI than when the menu opened — open the menu again to fork what it runs now.";
  }
  if (now.sessionId !== action.sessionId) {
    return "This pane's session changed after the menu opened (it was restarted or re-bound) — open the menu again to fork the session it is running now.";
  }
  return null;
}

function identity(p: PaneConnectState): PaneIdentity | null {
  return p.group !== null && p.agentId !== null
    ? {
        group: p.group,
        agentId: p.agentId,
        name: p.name,
        canSend: p.canSend,
        senderId: p.senderId,
        senderName: p.senderName,
        channelId: p.channelId,
      }
    : null;
}

/** Build the pane header's context menu.
 *
 *  `pending` is the currently-armed connect source (channel.ts's module-level state,
 *  threaded in by the caller), or null if no gesture is in progress. Every action this
 *  returns carries the full identity it needs — see the module header.
 *
 *  The menu is independent gestures, and saying so is the point: the connect
 *  model below, #3318 F1's fork item, #3319's watch toggle, #3894's terminal
 *  reset and "Back to launcher". Every non-connect item is composed at THIS
 *  level rather than inside the connect branches, so none of them can be lost
 *  to a connect short-circuit — a pane with no channel identity is exactly the
 *  pane they exist for. */
export function buildPaneMenu(pane: PaneConnectState, pending: PendingConnect | null): PaneMenuItem[] {
  const items = connectItems(pane, pending);
  const fork = forkItem(pane);
  if (fork) {
    if (items.length) items.push({ label: "", separator: true });
    items.push(fork);
  }
  // The watch (#3319), composed HERE and outside `connectItems` for the reason
  // the fork item is: those branches short-circuit on a pane with no channel
  // identity, and this gesture is about EVERY pane — a plain shell and a files
  // pane are watchable, and a human who right-clicks one and finds only a
  // greyed "Connect" has been told the menu has nothing for them.
  //
  // LAST in the menu, after its own separator: it is the only item here that
  // changes nothing outside this window and asks nothing of any agent, so it
  // sits below the two that do. It is never `disabled` — there is no pane this
  // question cannot be asked about, which is why `PaneConnectState.watched`
  // gates nothing.
  //
  // #3894's reset sits in its own section ABOVE the watch, composed here for
  // the same reason: a plain shell is exactly the pane a stuck mouse mode
  // ruins, and every connect branch short-circuits on one. It is offered on
  // every TERMINAL pane, with nothing stuck or something stuck alike — the
  // menu cannot see the modes (they live in the xterm instance, not in this
  // state), and resetting a pane with nothing on is harmless.
  // "Back to launcher" in its own section above the reset, composed here for
  // the watch's reason: a plain shell and a files pane are offered it too, and
  // every connect branch short-circuits on them.
  const back = backToLauncherItem(pane);
  if (back) {
    if (items.length) items.push({ label: "", separator: true });
    items.push(back);
  }
  if (pane.terminal) {
    if (items.length) items.push({ label: "", separator: true });
    items.push({ label: RESET_TERMINAL_MODES_LABEL, action: { kind: "reset-terminal-modes" } });
  }
  if (items.length) items.push({ label: "", separator: true });
  items.push({ label: watchMenuLabel(pane.watched), action: { kind: "toggle-watch" } });
  return items;
}

function connectItems(pane: PaneConnectState, pending: PendingConnect | null): PaneMenuItem[] {
  // #3939: a pane-only CLI joins no channel, as sender or receiver, so its
  // Connect row is disabled on either side of a gesture. The check comes first,
  // so the reason is the CLI's and not the generic "no connectable agent" one.
  if (isPaneOnlyCli(pane.agentCli)) {
    return [{ label: "Connect", disabled: true, reason: PANE_ONLY_CONNECT_REASON }];
  }
  const id = identity(pane);
  if (!id) return [{ label: "Connect", disabled: true, reason: NOT_CAPABLE_REASON }];

  const items: PaneMenuItem[] = [];
  const isPendingSource = pending !== null && pending.agentId === id.agentId;

  if (isPendingSource) {
    items.push({ label: "Cancel connecting…", action: { kind: "connect-cancel" } });
  } else if (pending) {
    // A JOIN happens when EITHER side already belongs to a live channel — that
    // channel's sender is fixed, so the only compatible completion is "join as
    // receiver, driven by the existing sender" (B4). Both sides can't already be
    // connected here: `buildPaneMenu` never offers Connect-here as a target's
    // OWN pending-arm source (self-click is handled above), and the caller
    // (channels.ts) only shows this menu against a target that isn't
    // itself the armed pane.
    const existingSenderId = pending.senderId ?? id.senderId;
    const existingSenderName = pending.senderId ? pending.senderName : id.senderName;
    if (existingSenderId) {
      items.push({
        label: `Join as receiver — driven by ${existingSenderName ?? existingSenderId}`,
        action: { kind: "connect-complete", from: pending, to: id, senderAgent: existingSenderId },
      });
    } else {
      const pendingAsSender: PaneMenuItem = {
        label: `Connect: ${pending.name} → sends to → ${id.name}`,
        action: { kind: "connect-complete", from: pending, to: id, senderAgent: pending.agentId },
      };
      if (!pending.canSend) {
        pendingAsSender.disabled = true;
        pendingAsSender.reason = CANT_BE_SENDER_REASON;
      }
      const idAsSender: PaneMenuItem = {
        label: `Connect: ${id.name} → sends to → ${pending.name}`,
        action: { kind: "connect-complete", from: pending, to: id, senderAgent: id.agentId },
      };
      if (!id.canSend) {
        idAsSender.disabled = true;
        idAsSender.reason = CANT_BE_SENDER_REASON;
      }
      items.push(pendingAsSender, idAsSender);
    }
  } else if (!pane.channelId) {
    items.push({ label: "Connect…", action: { kind: "connect-arm", source: id } });
  }

  // Disconnect is independent of the arm/complete state above — a connected pane
  // can be both a valid join TARGET (a pending arm elsewhere) and disconnectable.
  if (pane.channelId && !isPendingSource) {
    items.push({ label: "Disconnect", action: { kind: "disconnect", pane: id } });
    // "Make this pane the sender" (B5): only for a token-holding receiver of an
    // already-live channel — never for the current sender itself, never for a
    // delivery-only pane.
    if (pane.senderId && pane.senderId !== id.agentId && id.canSend) {
      items.push({ label: "Make this pane the sender", action: { kind: "set-sender", pane: id } });
    }
  }

  return items;
}
