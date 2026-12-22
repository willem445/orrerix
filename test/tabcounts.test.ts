// Deterministic per-tab counting (#194 P4) — tabcounts.ts. Pins the fix for the
// demo bug (unreliable agent counter) and the channel/watch markers.
import { test } from "node:test";
import assert from "node:assert/strict";
import { tabCounts, type TabPaneInfo } from "../src/tabcounts.ts";

const p = (
  kind: TabPaneInfo["kind"],
  live = true,
  connectedChannel: string | null = null,
  watched = false
): TabPaneInfo => ({ kind, live, connectedChannel, watched });

test("counts only LIVE agent panes — terminals and welcome/dormant panes add nothing", () => {
  const c = tabCounts([p("agent"), p("agent"), p("terminal"), p("agent", false)]);
  assert.equal(c.agents, 2);
});

test("file-explorer panes are NOT agents — they never touch the count (#214)", () => {
  // A files pane is a viewer with no process. It is reported `live: true` (it IS
  // functional), which is exactly why this has to be pinned: if the counter ever
  // keyed off `live` instead of `kind`, a tab of file explorers would claim to be
  // running agents that don't exist.
  const c = tabCounts([p("files"), p("files"), p("agent")]);
  assert.equal(c.agents, 1);
});

test("a tab of nothing but file explorers reports no agents", () => {
  assert.deepEqual(tabCounts([p("files"), p("files")]), { agents: 0, connectedChannels: 0, watched: 0 });
});

test("editor and git panes are NOT agents either — same rule, same reason (#217)", () => {
  // The exclusion is keyed on KIND, so it extends to every content pane by construction
  // rather than by remembering. All three report `live: true` (they ARE functional), which
  // is precisely why: a counter that keyed off `live` would show a tab of viewers as a tab
  // of running agents — the exact class of bug tabcounts.ts was written to end.
  const c = tabCounts([p("editor"), p("git"), p("files"), p("agent")]);
  assert.equal(c.agents, 1);
  assert.deepEqual(tabCounts([p("editor"), p("git")]), { agents: 0, connectedChannels: 0, watched: 0 });
});

test("an empty tab (only a welcome pane) counts zero", () => {
  assert.deepEqual(tabCounts([p("terminal", false)]), { agents: 0, connectedChannels: 0, watched: 0 });
});

// ---------- cross-workspace channels (#271): the tab-strip dot ----------

test("a tab with no connected panes reports zero connected channels", () => {
  assert.equal(tabCounts([p("agent"), p("agent")]).connectedChannels, 0);
});

test("one connected pane counts as one channel", () => {
  assert.equal(tabCounts([p("agent", true, "chan-1"), p("terminal")]).connectedChannels, 1);
});

test("two panes in the SAME channel still count as one — distinct channels, not connected panes", () => {
  assert.equal(tabCounts([p("agent", true, "chan-1"), p("agent", true, "chan-1")]).connectedChannels, 1);
});

test("panes in two DIFFERENT channels count as two — the multi-channel case the dot exists for", () => {
  assert.equal(tabCounts([p("agent", true, "chan-1"), p("agent", true, "chan-2")]).connectedChannels, 2);
});

test("a content/terminal pane's connectedChannel (always null) never inflates the count", () => {
  assert.equal(tabCounts([p("files"), p("editor"), p("git"), p("terminal")]).connectedChannels, 0);
});

test("SSH panes are NOT agents — live or dormant (#887 S4)", () => {
  // The CLI at the far end may well be an agent, but it is not one this app spawned or
  // supervises. Both liveness states are here on purpose (PR #926 review NB1): a LIVE ssh
  // pane reports "ssh", and so does a DORMANT Reconnect card — a counter that treated the
  // second as an agent would count Reconnect cards as running agents.
  const c = tabCounts([p("ssh"), p("ssh", false), p("agent")]);
  assert.equal(c.agents, 1, "only the real local agent counts");
});

test("watched panes are counted, and independently of kind and liveness (#3319)", () => {
  const c = tabCounts([p("agent", true, null, true), p("terminal", false, null, true), p("files")]);
  assert.equal(c.watched, 2);
  assert.equal(c.agents, 1);
});
