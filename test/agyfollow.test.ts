// The Antigravity pane's conversation follows its own hook record (#3930): the
// replacement rule, the restore read, the plain-key check on a persisted key,
// and the reconciler's bar for a keyed pane (#3927). The pure rules live in
// src/agyhook.ts; the glue that calls them is checked by hand.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  isPlainHookKey,
  mayTakeSessionId,
  reconcileMayBindPane,
  restoredConversationId,
  type HookRead,
} from "../src/agyhook.ts";
import { decodeTabs, encodeTabs, type PersistedPane, type PersistedTabs } from "../src/tabstore.ts";
import { planPaneRestore } from "../src/panerestore.ts";

const KEY = "3f9a2c10-7b1e-4d2a-9c3b-5e6f7081a2b3";
const found = (conversationId: string): HookRead => ({ state: "found", conversationId });

test("a keyed pane may replace its id with a different one from its own record (#3930)", () => {
  // The bug: the pane kept conversation A after the human moved to B in the pane.
  assert.equal(
    mayTakeSessionId({ hookKey: KEY, current: "conv-a", forkOf: null }, "conv-b", "hook"),
    true,
  );
  // The first id a keyed pane reads is adopted, as before.
  assert.equal(mayTakeSessionId({ hookKey: KEY, current: null, forkOf: null }, "conv-b", "hook"), true);
  // The same id again changes nothing, so it is not a replacement.
  assert.equal(
    mayTakeSessionId({ hookKey: KEY, current: "conv-b", forkOf: null }, "conv-b", "hook"),
    false,
  );
});

test("an unkeyed pane, or any other source, adopts once and never replaces (#3930)", () => {
  // A pane without a hook key keeps the once-only rule.
  assert.equal(mayTakeSessionId({ hookKey: null, current: "conv-a", forkOf: null }, "conv-b", "hook"), false);
  assert.equal(mayTakeSessionId({ hookKey: null, current: null, forkOf: null }, "conv-b", "hook"), true);
  // Even a keyed pane refuses a replacement from any source but its own hook.
  assert.equal(
    mayTakeSessionId({ hookKey: KEY, current: "conv-a", forkOf: null }, "conv-b", "other"),
    false,
  );
  assert.equal(mayTakeSessionId({ hookKey: null, current: null, forkOf: null }, "conv-b", "other"), true);
});

test("a fork's parent id is never taken by the fork pane, whatever it holds now (#3930)", () => {
  const forkOf = "parent-p";
  // Before the child is recorded, the record names the parent and is refused.
  assert.equal(mayTakeSessionId({ hookKey: KEY, current: null, forkOf }, forkOf, "hook"), false);
  // After the child is adopted, a record that names the parent again is refused too.
  assert.equal(mayTakeSessionId({ hookKey: KEY, current: "child-c", forkOf }, forkOf, "hook"), false);
  // The child id is a different conversation, so it is taken.
  assert.equal(mayTakeSessionId({ hookKey: KEY, current: null, forkOf }, "child-c", "hook"), true);
});

test("an id that is not plain is never taken, and a key must be one plain name (#3930)", () => {
  assert.equal(
    mayTakeSessionId({ hookKey: KEY, current: "conv-a", forkOf: null }, "../escape", "hook"),
    false,
  );
  assert.equal(isPlainHookKey(KEY), true);
  // Edges: a path separator, a traversal, empty, and one character too long.
  assert.equal(isPlainHookKey("../x"), false);
  assert.equal(isPlainHookKey("a/b"), false);
  assert.equal(isPlainHookKey(""), false);
  assert.equal(isPlainHookKey("k".repeat(65)), false);
});

test("a restored pane resumes the conversation its record names, unless that is its parent (#3930)", () => {
  // The record moved on since the last save: resume the newer conversation.
  assert.equal(restoredConversationId("conv-a", found("conv-b"), null), "conv-b");
  // No record yet, or one that is not a conversation: keep the saved id.
  assert.equal(restoredConversationId("conv-a", { state: "absent" }, null), "conv-a");
  assert.equal(restoredConversationId("conv-a", { state: "waiting" }, null), "conv-a");
  // A fork whose record still names its parent resumes the id it was saved with.
  assert.equal(restoredConversationId("child-c", found("parent-p"), "parent-p"), "child-c");
});

test("the reconciler binds a keyed pane only when its record was reported missing (#3927)", () => {
  // An unkeyed pane keeps today's folder match.
  assert.equal(reconcileMayBindPane({ hookKey: null, recordMissing: false }), true);
  // A keyed pane whose record exists is never bound to a conversation its hook did not name.
  assert.equal(reconcileMayBindPane({ hookKey: KEY, recordMissing: false }), false);
  // The plugin is not installed, so the record never came: today's fallback stays.
  assert.equal(reconcileMayBindPane({ hookKey: KEY, recordMissing: true }), true);
});

// The persisted key and the restore plan (#3930). The key rides the pane's own
// record, so a restore can read the record the last spawn wrote.

const agyLeaf = (over: Partial<PersistedPane>): PersistedPane => ({
  paneKind: "agent",
  name: "agy",
  cwd: "C:/repo",
  command: "agy",
  argv: null,
  shellKind: null,
  sessionId: "conv-a",
  role: null,
  groupId: null,
  file: null,
  sshProfileId: null,
  lead: false,
  forkOf: null,
  watched: false,
  embeds: [],
  ...over,
});

test("a pane's hook key round-trips with its record, and a key that is not one plain name is dropped (#3930)", () => {
  const roundTrip = (leaf: PersistedPane) => {
    const state: PersistedTabs = {
      tabs: [{ name: "t", color: null, groupId: null, layout: { kind: "leaf", weight: 1, pane: leaf } }],
      activeIndex: 0,
    };
    const back = decodeTabs(encodeTabs(state));
    const decoded = back?.tabs[0].layout;
    assert.ok(decoded?.kind === "leaf");
    return decoded.pane;
  };
  assert.equal(roundTrip(agyLeaf({ agyHookKey: KEY })).agyHookKey, KEY);
  // A hand-edited key with a separator or a traversal reads as absent, never as a path.
  assert.equal(roundTrip(agyLeaf({ agyHookKey: "../escape" })).agyHookKey, undefined);
  assert.equal(roundTrip(agyLeaf({ agyHookKey: "" })).agyHookKey, undefined);
  // A snapshot written before the key existed has none, and reads as none.
  assert.equal(roundTrip(agyLeaf({})).agyHookKey, undefined);
});

test("a restore carries the pane's hook key into its resume action, so the record can be read (#3930)", () => {
  const action = planPaneRestore(agyLeaf({ agyHookKey: KEY }));
  assert.equal(action.type, "resume-agent");
  assert.equal(action.type === "resume-agent" ? action.agyHookKey : undefined, KEY);
});

// The reconciler's plan for a keyed pane (#3927): a folder match may not bind it.
import { planSessionAdoption, type ReconcilePane, type SessionRecord } from "../src/sessionreconcile.ts";

const folderSession = (id: string): SessionRecord => ({
  id,
  cli: "agy",
  cwd: "C:/repo",
  modifiedMs: 2_000,
  title: "",
  resumeCommand: `agy --conversation ${id}`,
});
const folderPane = (key: string, over: Partial<ReconcilePane> = {}): ReconcilePane => ({
  key,
  cli: "agy",
  cwd: "C:/repo",
  eligibleSinceMs: 1_000,
  ...over,
});

test("a keyed pane takes no folder match, and its candidate does not contest an unkeyed pane's (#3927)", () => {
  const sessions = [folderSession("conv-other")];
  // Keyed: its own record names the conversation, so no folder match is planned.
  assert.deepEqual(planSessionAdoption([folderPane("keyed", { hookKeyed: true })], sessions, new Set()), []);
  // An unkeyed pane in the same folder still adopts the one candidate...
  assert.deepEqual(planSessionAdoption([folderPane("plain")], sessions, new Set()), [
    { key: "plain", sessionId: "conv-other" },
  ]);
  // ...and the keyed pane's candidate does not make that match contested.
  assert.deepEqual(
    planSessionAdoption([folderPane("keyed", { hookKeyed: true }), folderPane("plain")], sessions, new Set()),
    [{ key: "plain", sessionId: "conv-other" }],
  );
});
