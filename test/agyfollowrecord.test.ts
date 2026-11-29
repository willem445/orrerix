// The Antigravity pane follows its own record (#3930, #3927): each point where a pane
// takes the conversation its record names, and the folder fallback for a keyed pane.
// The reader is injected, so each point runs here without the app.
import { test } from "node:test";
import assert from "node:assert/strict";
import { agyChildSeen, followLivePanes, followPane, restoredAgyId, type AgyFollowable, type HookReader } from "../src/agyfollow.ts";
import { mayTakeSessionId, reconcileMayBindPane, type HookRead } from "../src/agyhook.ts";

const KEY = "3f9a2c10-7b1e-4d2a-9c3b-5e6f7081a2b3";

/** A pane as the follow sees it. Its adopt rule is the one `Pane` uses. */
class FakePane implements AgyFollowable {
  agyHookKey: string | null;
  agentSessionId: string | null;
  forkOf: string | null;
  agyRecordSeen = false;
  constructor(agyHookKey: string | null, agentSessionId: string | null, forkOf: string | null = null) {
    this.agyHookKey = agyHookKey;
    this.agentSessionId = agentSessionId;
    this.forkOf = forkOf;
  }
  adoptHookSessionId(id: string): boolean {
    const may = mayTakeSessionId(
      { hookKey: this.agyHookKey, current: this.agentSessionId, forkOf: this.forkOf },
      id,
      "hook",
    );
    if (!may) return false;
    this.agentSessionId = id;
    return true;
  }
}

/** A reader that answers one fixed read and counts its calls. */
function reader(answer: HookRead | Error): HookReader & { calls: string[] } {
  const calls: string[] = [];
  const fn = (async (key: string) => {
    calls.push(key);
    if (answer instanceof Error) throw answer;
    return answer;
  }) as HookReader & { calls: string[] };
  fn.calls = calls;
  return fn;
}

const found = (conversationId: string): HookRead => ({ state: "found", conversationId });

test("a record that names a conversation moves a keyed pane onto it, and marks the record seen (#3930)", async () => {
  const pane = new FakePane(KEY, "conv-a");
  const moved = await followPane(pane, reader(found("conv-b")));
  assert.equal(moved, "conv-b", "the pane moved to the conversation its record names");
  assert.equal(pane.agentSessionId, "conv-b");
  assert.equal(pane.agyRecordSeen, true, "a record was seen");
});

test("an absent record moves nothing, and a failed read is no evidence of a record (#3930)", async () => {
  const absent = new FakePane(KEY, "conv-a");
  assert.equal(await followPane(absent, reader({ state: "absent" })), null);
  assert.equal(absent.agentSessionId, "conv-a");
  assert.equal(absent.agyRecordSeen, false, "no file is not a seen record");

  const failed = new FakePane(KEY, "conv-a");
  assert.equal(await followPane(failed, reader(new Error("ipc"))), null);
  assert.equal(failed.agyRecordSeen, false, "a rejected read is not a seen record");
});

test("a waiting record is seen, but names no conversation (#3930)", async () => {
  const pane = new FakePane(KEY, null);
  assert.equal(await followPane(pane, reader({ state: "waiting" })), null);
  assert.equal(pane.agyRecordSeen, true, "a file the plugin wrote is a seen record");
  assert.equal(pane.agentSessionId, null);
});

test("a fork pane never moves onto its parent, whichever id it holds (#3930)", async () => {
  const pane = new FakePane(KEY, "child-c", "parent-p");
  assert.equal(await followPane(pane, reader(found("parent-p"))), null);
  assert.equal(pane.agentSessionId, "child-c", "the child id is kept");
});

test("a pane with no hook key reads nothing (#3930)", async () => {
  const read = reader(found("conv-b"));
  const pane = new FakePane(null, "conv-a");
  assert.equal(await followPane(pane, read), null);
  assert.deepEqual(read.calls, [], "the reader is not called");
});

test("a key that changes during the read is not moved onto (#3930)", async () => {
  const pane = new FakePane(KEY, "conv-a");
  const read: HookReader = async () => {
    pane.agyHookKey = "a-respawned-key";
    return found("conv-b");
  };
  assert.equal(await followPane(pane, read), null);
  assert.equal(pane.agentSessionId, "conv-a", "a respawned pane keeps its id");
});

test("the sessions refresh follows every keyed pane, and reads no unkeyed one (#3930)", async () => {
  const read = reader(found("conv-b"));
  const panes = [new FakePane(KEY, "conv-a"), new FakePane(null, "conv-x"), new FakePane("second-key", null)];
  await followLivePanes(panes, read);
  assert.deepEqual([...read.calls].sort(), [KEY, "second-key"].sort(), "each keyed pane is read once");
  assert.equal(panes[0].agentSessionId, "conv-b");
  assert.equal(panes[1].agentSessionId, "conv-x", "an unkeyed pane is not moved");
});

test("a restore resumes the record's conversation under the saved key, and keeps the saved id otherwise (#3930)", async () => {
  const saved = { agyHookKey: KEY, sessionId: "conv-a", forkOf: null };
  assert.equal(await restoredAgyId(saved, reader(found("conv-b"))), "conv-b");
  assert.equal(await restoredAgyId(saved, reader({ state: "absent" })), "conv-a");
  const read = reader(found("conv-b"));
  assert.equal(await restoredAgyId({ sessionId: "conv-a", forkOf: null }, read), "conv-a");
  assert.deepEqual(read.calls, [], "a pane with no key reads nothing");
});

test("a keyed pane is never folder-bound once a record was seen (#3927, #3930)", () => {
  assert.equal(
    reconcileMayBindPane({ hookKey: KEY, recordMissing: true, recordSeen: true }),
    false,
    "a seen record is the pane's conversation, so no folder match",
  );
  assert.equal(
    reconcileMayBindPane({ hookKey: KEY, recordMissing: true, recordSeen: false }),
    true,
    "the plugin is not reporting, so the folder fallback stays",
  );
  assert.equal(
    reconcileMayBindPane({ hookKey: KEY, recordMissing: false, recordSeen: false }),
    false,
    "a keyed pane is not folder-bound before the poll reports the record missing",
  );
  assert.equal(reconcileMayBindPane({ hookKey: null, recordMissing: false, recordSeen: false }), true);
});

test("a child the poll already moved the pane onto still counts as seen (#3930)", async () => {
  // The poll reads first, so the verdict's own read finds the pane holding the child.
  const pane = new FakePane(KEY, null, "parent-p");
  await followLivePanes([pane], reader(found("child-c")));
  assert.equal(pane.agentSessionId, "child-c", "the poll adopted the child");
  assert.equal(await agyChildSeen(pane, reader(found("child-c"))), true);
});

test("a child the verdict's own read moves the pane onto is seen (#3930)", async () => {
  const pane = new FakePane(KEY, null, "parent-p");
  assert.equal(await agyChildSeen(pane, reader(found("child-c"))), true);
  assert.equal(pane.agentSessionId, "child-c");
});

test("a record that names the parent is never the child, even when the pane holds it (#3930)", async () => {
  const pane = new FakePane(KEY, "parent-p", "parent-p");
  assert.equal(await agyChildSeen(pane, reader(found("parent-p"))), false);
});

test("a folder-bound id is not the child: no record names one, so nothing is seen (#3930)", async () => {
  const pane = new FakePane(KEY, "folder-bound-s", "parent-p");
  assert.equal(await agyChildSeen(pane, reader({ state: "absent" })), false);
  assert.equal(pane.agentSessionId, "folder-bound-s", "the folder-bound id is left as it was");
});
