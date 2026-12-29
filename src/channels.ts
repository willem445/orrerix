// Cross-workspace channels and the pane connect menu (#271), frontend half.
//
// A channel is a human-connected set of two-or-more agent panes, possibly in
// different tabs. The connect/disconnect gesture and every membership mutation
// are Tauri commands only — there is deliberately no MCP tool an agent can call
// to open/close/join one (CLAUDE.md constraint 5/6). An agent's only surface is
// the `channel_send`/`channel_status` MCP tools, which broadcast/read against
// the membership graph a human built.
//
// This module holds the typed command wrappers, the `orch-channel` event
// applier, and the DOM/backend shell around the pure connect state machine in
// `channel.ts` and the pure menu model in `panemenu.ts`. It also runs the pane
// menu's "Fork session" gesture. There is at most one armed connect source live
// at a time, globally, across every tab — module-level state.

import type { Grid } from "./grid";
import type { Pane } from "./pane";
import { followAgyConversation } from "./agyhooklearn.ts";
import { followOmp } from "./panefollow.ts";
import { reduceConnect, channelBadge, dropIfStale } from "./channel";
import { showContextMenu } from "./contextmenu";
import { sanitizePaneName } from "./forkname";
import { promptForkName } from "./forkprompt";
import {
  buildPaneMenu,
  forkClickRefusal,
  type PaneConnectState,
  type PaneMenuAction,
  type PendingConnect,
} from "./panemenu";
import {
  agentForkCommand,
  forkPaneName,
  forkPremintsChild,
  forkTypedCommand,
  programFromRestore,
} from "./panerestore";
import { adoptIfEligible } from "./solo";
import { showToast } from "./toast";
import { invoke } from "./transport.ts";
import { forkMarker, forkMarkerNonce } from "./typedfork";

/** What this module needs from the tab layer (#63): the grids to sweep, a tab
 *  strip refresh, and the one hook that opens a forked pane. The implementation
 *  lives in main.ts, over TabManager; keeping the interface here means this
 *  module has no dependency on the concrete tabs module (avoids a cycle). */
export interface ChannelWiring {
  /** Every grid across every tab. */
  allGrids(): Grid[];
  /** Force a tab-strip re-render (#271): channel membership is derived live from
   *  each pane's state (tabcounts.ts), not tracked in a maintained per-tab map the
   *  way attention is, so there is no setter that already triggers one. Called
   *  after every `orch-channel` event so the tab-strip dot doesn't wait for the
   *  next 4s status poll. */
  refreshTabBar(): void;
  /** Open a NEW agent pane beside `source`, running `command` (#3318 F1's
   *  fork gesture).
   *
   *  A hook rather than an inline open: the whole of what a solo agent pane
   *  needs at open — the grid, its pane events, and the `stripSoloMcpFlags` +
   *  `orch_solo_prepare` re-mint that gives it a channel identity of its own —
   *  lives in main.ts, and a second copy of it here would be a second answer to
   *  one question.
   *
   *  `forkOf` is the parent session id, recorded on the new pane: it is that
   *  pane's provenance AND the gate that discharges the one-shot fork flag out
   *  of every later capture (`PersistedPane.forkOf`). Resolves whether the
   *  pane actually OPENED. */
  openForkedPane(source: Pane, opts: {
    name: string;
    cwd: string;
    command?: string;
    argv?: string[];
    sessionId?: string;
    forkOf: string;
    /** #3898: a TYPED fork (copilot) — `/fork <marker>` is typed into the
     *  pane once it opens (`typeForkInto`). */
    typedFork?: { marker: string };
  }): Promise<boolean>;
}

let channelWiring: ChannelWiring | null = null;

/** Hand this module the tab layer. Called once at startup by
 *  `initBackendEvents`, before any pane menu can open. */
export function setChannelWiring(wiring: ChannelWiring): void {
  channelWiring = wiring;
}

// ---------- cross-workspace channels (#271): human-only connect/disconnect ----------

/** One member of a channel, as the backend resolves it — cached name/role so
 *  a rendered chip/roster doesn't need a second agent lookup. `direction`/
 *  `can_send`/`delivery_only` are the #271 W3 addendum's directional fields
 *  (part B7/A4). */
export interface ChannelMember {
  group: string;
  agent_id: string;
  name: string;
  /** `"solo"` for a standalone agent pane. */
  role: string;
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
export function applyChannelEvent(payload: OrchChannelEvent, wiring: ChannelWiring): void {
  const activeIds = payload.kind === "closed" ? new Set<string>() : new Set(payload.members.map((m) => m.agent_id));
  const clearIds = new Set<string>();
  if (payload.agent) clearIds.add(payload.agent);
  if (payload.kind === "closed") for (const m of payload.members) clearIds.add(m.agent_id);

  for (const grid of wiring.allGrids()) {
    for (const pane of grid.allPanes()) {
      const agentId = pane.channelAgentAgentId;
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
// tab — module-level state. `reduceConnect` (channel.ts) is the pure state-transition
// function; this is just the DOM/backend shell around it: build the menu, dispatch
// the fired action, make the backend call, toast errors.

let pendingConnect: PendingConnect | null = null;
let pendingPane: Pane | null = null;

function paneConnectState(pane: Pane): PaneConnectState {
  // A standalone pane's channel identity lives on the `channelAgent` carrier;
  // its `canSend` reflects whatever `orch_solo_prepare`/`orch_solo_adopt` actually
  // gave it.
  const group = pane.channelAgentGroupId;
  const agentId = pane.channelAgentAgentId;
  const canSend = pane.channelAgentCanSend;
  const badge = pane.channelBadge;
  return {
    group,
    agentId,
    name: pane.name,
    channelId: pane.channelId,
    canSend,
    watched: pane.watched,
    terminal: !pane.isContent, // #3894: a content pane's xterm is never shown, so nothing to reset
    welcome: pane.isWelcome, // a launcher pane has nothing to go back from
    senderId: badge?.senderId ?? null,
    senderName: badge?.senderName ?? null,
    // The fork gesture's inputs, read straight off the pane. Not channel state —
    // these decide a DIFFERENT item on the same menu. `pane.isAgentPane` is
    // deliberately NOT among them: a recognized `agentCli` already implies a
    // launched command (both derive from `spawnCommand`).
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
  const group = pane.channelAgentGroupId;
  const agentId = pane.channelAgentAgentId;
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
  const { pending, effect } = reduceConnect(action, pendingConnect);
  // #3318 F1: a fork is not a connect action — it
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

/** Panes with a fork in flight. The window here is the `openForkedPane` round trip, and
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
 *  fork adds a pane and takes nothing away, so it has nothing to warn about.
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
  /** The fork's pane name (#3368) — the prompt's answer. Blank takes the
   *  default, `<source> (fork)`. */
  name?: string
): Promise<{ opened: boolean; why: string }> {
  if (forksInFlight.has(pane)) return { opened: false, why: "a fork of this pane is already in flight" };
  forksInFlight.add(pane);
  try {
    // #3331 item 1: the menu bound the session when it OPENED. Re-read the
    // pane now, and refuse if what the fork line is built from has moved —
    // forking the captured id would fork a conversation the pane is no longer
    // having. The line itself is re-read too, for the same reason.
    // #3930, #3983: the conversation the pane is on.
    const parent = (await followAgyConversation(pane)) ?? (await followOmp(pane)) ?? action.sessionId;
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
    // Through `sanitizePaneName` whichever way it arrived (the prompt, or the
    // derived default off a long source name): one rule for every input, the
    // backend's own.
    const paneName = sanitizePaneName(name ?? "") || sanitizePaneName(forkPaneName(action.sourceName));
    // #3898: a TYPED fork (copilot) names its child, and is learned, by a marker.
    const typed = forkTypedCommand(programFromRestore(now.command, now.argv)) !== null;
    const typedFork = typed ? { marker: forkMarker(paneName, forkMarkerNonce()) } : undefined;
    const opened = (await channelWiring?.openForkedPane(pane, {
      name: paneName,
      cwd: action.workdir,
      command: line.command,
      argv: line.argv,
      // Recorded only where the CLI's fork NAMES the child (pi, and
      // claude per L1). codex's and opencode's child is theirs to mint, and
      // the reconciler learns it — recording the unused mint would give the
      // pane an id it is not running under.
      sessionId: forkPremintsChild(programFromRestore(now.command, now.argv)) ? childId : undefined,
      forkOf: parent,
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
