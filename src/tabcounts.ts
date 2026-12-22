// Pure per-tab agent counting (#194). DOM-free so the tab-bar
// counter — which the demo found unreliable (it sometimes rendered, sometimes
// not, with a stray "+0") — is deterministic and unit-tested (test/tabcounts.test.ts).
// The tab bar (tabbar.ts) feeds this the tab's live pane classification (from
// the grid); it renders what comes back and never counts from a flaky backend
// poll. Counting the panes actually open in the tab is exact and immediate.

/** One pane's contribution to its tab's counts. Derived from the live pane
 *  (kind + whether it has a running PTY); welcome/dormant panes report
 *  `live: false` so they add nothing to the agent count. */
export interface TabPaneInfo {
  /** "files" (#214), "editor" and "git" (#217) and "todo" (#3263) are the
   *  PTY-less CONTENT panes. None is an agent, and none ever will be, so — like a
   *  terminal — they contribute nothing to the count below, no matter what `live`
   *  says. The count keys off the KIND, not off `live`: a viewer that is fully
   *  functional (and so honestly reports live) must not thereby claim to be a
   *  running agent. The TO-DO pane is the sharpest case of that: agents write to its list
   *  through MCP, so a row on screen can be an agent's work — but the pane is a
   *  view of a file, and counting it would put an agent in the strip for a tab
   *  running none.
   *
   *  "ssh" (#887) contributes nothing either, and for a reason worth stating rather
   *  than filing under "not an agent": the CLI on the far end may well BE an agent,
   *  but it is not one this loomux spawned, supervises, or can account for — the
   *  counter reports what this app is running. */
  kind:
    | "terminal"
    | "agent"
    | "files"
    | "editor"
    | "git"
    | "todo"
    | "ssh";
  /** True when the pane has a running PTY — a live terminal/agent. False for a
   *  setup (welcome) pane or a dormant restore placeholder (no process yet). A
   *  content pane has no process at all; it reports `live: true` because it is
   *  fully functional content, and the count ignores its kind regardless. */
  live: boolean;
  /** The cross-workspace channel (#271) this pane currently belongs to, or
   *  null/absent. Only ever set on an agent pane — content and terminal
   *  panes have no MCP identity to join a channel with. */
  connectedChannel?: string | null;
  /** The human's watch on this pane (#3319). Absent reads as false — every
   *  caller that does not care keeps its existing literals. Counted for EVERY
   *  kind, deliberately unlike `agents`: that count is about what loomux is
   *  running, and this one is about what the human said to look at, which they
   *  may say about a terminal or an editor pane as readily as about an agent. */
  watched?: boolean;
}

/** What the tab strip renders for one tab. */
export interface TabCounts {
  /** Live agents open in this tab. Terminals and dormant/welcome panes never
   *  count. */
  agents: number;
  /** Distinct cross-workspace channels (#271) any pane in this tab currently
   *  belongs to — the tab-strip dot's count, so a tab spanning two separate
   *  channels shows "2" rather than collapsing to one indicator. A hidden tab's
   *  connected pane is otherwise invisible until you switch to it (its header
   *  chip is the per-pane indicator; this is the cross-tab one). */
  connectedChannels: number;
  /** Panes in this tab the human is watching (#3319) — the tab strip's answer
   *  to "are any of the ones I care about over there". A COUNT rather than a
   *  boolean because a tab is not a pane: "one of these" and "four of these"
   *  are different amounts of reason to switch, and the strip can show it. */
  watched: number;
}

/** Count a tab's live agents, channels and watched panes.
 *
 *  @param panes every pane in the tab (visible AND docked), classified. */
export function tabCounts(panes: readonly TabPaneInfo[]): TabCounts {
  let agents = 0;
  let watched = 0;
  const channelIds = new Set<string>();
  for (const p of panes) {
    // Before the kind switch, not inside it: a watch is not about what the pane
    // IS (#3319). Counted inline rather than through `watchedpanes.ts`'s
    // `watchedCount`, which would be a second pass over an array this loop is
    // already walking for the agent and channel counts.
    if (p.watched) watched++;
    if (p.kind === "agent" && p.live) agents++;
    if (p.connectedChannel) channelIds.add(p.connectedChannel);
  }
  return { agents, connectedChannels: channelIds.size, watched };
}
