// Backend -> frontend events a solo agent pane still needs.
//
// The Rust backend owns the registry, the MCP server and every file; this module
// registers the few `orch-*` listeners that turn a backend push into pane chrome:
// the attention scan (header and tab-strip badges), the channel membership
// changes (the connect chip), and a session id the backend learned for a pane.
//
// The tab layer (`ChannelWiring` plus the hooks below) is implemented in main.ts
// over `TabManager`. Keeping the interface here means this module has no
// dependency on the concrete tabs module (avoids a cycle) while every event
// routes across all tabs.

import type { AttentionItem } from "./boardapi";
import { applyChannelEvent, setChannelWiring, type ChannelWiring, type OrchChannelEvent } from "./channels";
import { listen } from "./transport.ts";

/** The tab layer, as the event router sees it (#63). */
export interface BackendWiring extends ChannelWiring {
  /** Apply an attention scan across all tabs: badge each pane by its pty AND
   *  badge the tab-bar entry of any tab that owns a needs-attention pty. */
  applyAttention(items: AttentionItem[]): void;
  /** Persist the current tab/layout snapshot (#1563). `persistTabs` lives in
   *  main.ts behind the `tabs.onChange` subscription, and an `orch-session-learned`
   *  adoption changes a pane's captured `sessionId` without changing the tab SET —
   *  so nothing in that subscription fires for it. A no-op when the encoded
   *  snapshot is unchanged. */
  persistLayout(): void;
}

/** Wire backend->frontend events. Call once at startup, before any pane opens. */
export function initBackendEvents(wiring: BackendWiring): void {
  setChannelWiring(wiring);
  // Attention routing: the backend pushes the full current set of panes that
  // need the human every scan. Applied across ALL tabs — a hidden tab's blocked
  // agent must still badge its tab strip entry (#63) — reusing the same
  // attention.ts mapping the pane header and dock chip use. Also covers plain
  // panes keyed only by pty (#40).
  void listen<AttentionItem[]>("orch-attention", ({ payload }) => {
    wiring.applyAttention(payload);
  });
  // A session id the BACKEND learned (#1563). copilot and opencode accept no
  // pre-minted id, so theirs is discovered after boot by the backend's session
  // watcher — and until this listener existed, the PANE never heard, so
  // `Pane.capture()` wrote `sessionId: null` into tabs.json.
  //
  // Adopted through `adoptSessionId`, the #440 primitive built for exactly "an id
  // loomux did not mint": null->id only, and a no-op once a pane carries one.
  //
  // Deliberately NOT gated on `hasForkSession`, unlike the reconciler. That
  // exclusion exists because the reconciler INFERS an id from a transcript match
  // or the command line, and `--fork-session` makes the inferred id wrong. This
  // id was OBSERVED: the backend watched the process create that session in the
  // CLI's own store.
  //
  // Swept across every tab by agent id: a pane is not confined to one grid.
  void listen<{ group_id: string; agent_id: string; session_id: string }>(
    "orch-session-learned",
    ({ payload }) => {
      if (!payload.session_id) return;
      let adopted = false;
      for (const grid of wiring.allGrids()) {
        for (const pane of grid.allPanes()) {
          if (pane.channelAgentAgentId !== payload.agent_id) continue;
          if (pane.sessionId !== null) continue;
          pane.adoptSessionId(payload.session_id);
          adopted = true;
        }
      }
      // Only when something actually moved: `persistLayout` dedups on the encoded
      // snapshot anyway, but an event for a pane this window does not own should
      // not reach it.
      if (adopted) wiring.persistLayout();
    }
  );
  // Cross-workspace channel membership (#271): the backend pushes the current
  // membership on every connect/join/disconnect/teardown. Matched across ALL
  // tabs by agent id, since agent ids are globally unique in the registry.
  void listen<OrchChannelEvent>("orch-channel", ({ payload }) => {
    applyChannelEvent(payload, wiring);
  });
}
