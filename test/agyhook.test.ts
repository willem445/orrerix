// The Antigravity hook plugin's pure rules (#3919): the id a hook may report,
// the environment a Solo pane gets, the key that names its hook file, the one
// learning step, and the poll that waits for the hook file.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  agyHookIdentityFrom,
  hookEnvPairs,
  hookReadFromWire,
  isPlainConversationId,
  learnStep,
  copyFailedText,
  missingPluginText,
  newHookKey,
  pollAgyHook,
  type HookRead,
} from "../src/agyhook.ts";

test("a conversation id is plain: letters, digits, '-' and '_', and not leading '-' (#3919)", () => {
  assert.equal(isPlainConversationId("conv-1_A"), true);
  // Edges: a space, a path separator, a leading dash, an empty id, and one character too long.
  assert.equal(isPlainConversationId("a b"), false);
  assert.equal(isPlainConversationId("../x"), false);
  assert.equal(isPlainConversationId("-x"), false);
  assert.equal(isPlainConversationId(""), false);
  assert.equal(isPlainConversationId("a".repeat(97)), false);
  // The reader's limit is 64 characters (PathSegment::MAX_LEN): the boundary is pinned on both sides.
  assert.equal(isPlainConversationId("a".repeat(64)), true);
  assert.equal(isPlainConversationId("a".repeat(65)), false);
});

test("the hook environment names the directory and the pane's key, for agy only (#3919)", () => {
  assert.deepEqual(hookEnvPairs("agy", "C:/Users/x/orrerix/agy-hooks", "k-1"), [
    ["ORRERIX_AGY_HOOK_DIR", "C:/Users/x/orrerix/agy-hooks"],
    ["ORRERIX_AGY_HOOK_KEY", "k-1"],
  ]);
  // Controls: a CLI with no hook plugin gets no pair, and a relative directory or an unsafe key is refused.
  assert.equal(hookEnvPairs("copilot", "C:/Users/x/orrerix/agy-hooks", "k-1"), null);
  assert.equal(hookEnvPairs("agy", "relative/dir", "k-1"), null);
  assert.equal(hookEnvPairs("agy", "C:/Users/x/orrerix/agy-hooks", "../escape"), null);
});

test("a fresh key is a plain id, and it differs on every call (#3919)", () => {
  const a = newHookKey();
  const b = newHookKey();
  assert.equal(isPlainConversationId(a), true);
  assert.equal(isPlainConversationId(b), true);
  assert.notEqual(a, b);
});

test("one learning step adopts the first plain id that is not the fork's parent, and only once (#3919)", () => {
  // A fresh pane adopts the id its hook reports.
  assert.equal(learnStep({ adopted: false, forkOf: null }, "conv-new"), "conv-new");
  // A fork ignores the parent's id, which its own resume reports first.
  assert.equal(learnStep({ adopted: false, forkOf: "conv-parent" }, "conv-parent"), null);
  // A fork adopts the child id, which differs from the parent.
  assert.equal(learnStep({ adopted: false, forkOf: "conv-parent" }, "conv-child"), "conv-child");
  // Controls: nothing reported, an id that is not plain, and a pane that already has an id.
  assert.equal(learnStep({ adopted: false, forkOf: null }, null), null);
  assert.equal(learnStep({ adopted: false, forkOf: null }, "../x"), null);
  assert.equal(learnStep({ adopted: true, forkOf: null }, "conv-other"), null);
});

test("the poll waits through absent and waiting reads, skips a fork's own parent id, and adopts the child (#3919)", async () => {
  const reads: HookRead[] = [
    { state: "absent" },
    { state: "waiting" },
    { state: "found", conversationId: "conv-parent" }, // a fork's own resume
    { state: "found", conversationId: "conv-child" },
  ];
  const adopted: string[] = [];
  let missing = 0;
  await pollAgyHook({
    key: "k-1",
    forkOf: "conv-parent",
    read: async () => reads.shift() ?? { state: "waiting" },
    onAdopt: (id) => adopted.push(id),
    onMissing: () => {
      missing += 1;
    },
    isLive: () => true,
    intervalMs: 1,
    missingAfterMs: 1_000_000,
    maxMs: 5_000,
  });
  assert.deepEqual(adopted, ["conv-child"]);
  assert.equal(missing, 0);
});

test("a read that throws counts as waiting, and a closed pane stops the poll before any read (#3919)", async () => {
  let calls = 0;
  const adopted: string[] = [];
  await pollAgyHook({
    key: "k-1",
    forkOf: null,
    read: async () => {
      calls += 1;
      if (calls === 1) throw new Error("ipc");
      return { state: "found", conversationId: "conv-ok" };
    },
    onAdopt: (id) => adopted.push(id),
    onMissing: () => {},
    isLive: () => true,
    intervalMs: 1,
    missingAfterMs: 1_000_000,
    maxMs: 5_000,
  });
  assert.deepEqual(adopted, ["conv-ok"]);
  assert.equal(calls, 2);
  // Control: a pane that is already closed reads nothing.
  let reads = 0;
  await pollAgyHook({
    key: "k-2",
    forkOf: null,
    read: async () => {
      reads += 1;
      return { state: "absent" };
    },
    onAdopt: () => {},
    onMissing: () => {},
    isLive: () => false,
    intervalMs: 1,
    missingAfterMs: 1,
    maxMs: 1000,
  });
  assert.equal(reads, 0);
});

test("a hook file that never appears is reported missing once, and the poll then gives up (#3919)", async () => {
  let missing = 0;
  let reads = 0;
  await pollAgyHook({
    key: "k-3",
    forkOf: null,
    read: async () => {
      reads += 1;
      return { state: "absent" };
    },
    onAdopt: () => {
      throw new Error("no id should be adopted");
    },
    onMissing: () => {
      missing += 1;
    },
    isLive: () => true,
    intervalMs: 1,
    missingAfterMs: 5,
    maxMs: 60,
  });
  assert.equal(missing, 1);
  assert.ok(reads > 1, `the poll read ${reads} times`);
});

test("a record from the reader maps to one HookRead, and a shape or id this module refuses reads as waiting (#3919)", () => {
  assert.deepEqual(hookReadFromWire({ state: "found", conversationId: "conv-1" }), { state: "found", conversationId: "conv-1" });
  assert.deepEqual(hookReadFromWire({ state: "absent", conversationId: null }), { state: "absent" });
  assert.deepEqual(hookReadFromWire({ state: "waiting", conversationId: null }), { state: "waiting" });
  // Edges: a found record whose id is not plain, a found record with no id, and an unknown state.
  assert.deepEqual(hookReadFromWire({ state: "found", conversationId: "../x" }), { state: "waiting" });
  assert.deepEqual(hookReadFromWire({ state: "found", conversationId: null }), { state: "waiting" });
  assert.deepEqual(hookReadFromWire({ state: "bogus", conversationId: null }), { state: "waiting" });
});

test("a Solo agy pane gets the hook identity: both variables, the key, and the install line (#3919)", () => {
  const installCommand = 'agy plugin install "C:/o/agy-plugin/orrerix"';
  const id = agyHookIdentityFrom({ hookDir: "C:/o/agy-hooks", installCommand }, "k-1", "agy");
  assert.deepEqual(id, {
    key: "k-1",
    env: [
      ["ORRERIX_AGY_HOOK_DIR", "C:/o/agy-hooks"],
      ["ORRERIX_AGY_HOOK_KEY", "k-1"],
    ],
    installCommand,
  });
});

test("no identity for another CLI, for no status, for a folder that is not absolute, or for a key that is not one plain name (#3919)", () => {
  const status = { hookDir: "C:/o/agy-hooks", installCommand: "agy plugin install x" };
  // Positive control: the same call with an agy pane and a good key gives an identity, so the refusals below cannot pass on a stub that always answers null.
  assert.notEqual(agyHookIdentityFrom(status, "k-1", "agy"), null);
  assert.equal(agyHookIdentityFrom(status, "k-1", "copilot"), null);
  assert.equal(agyHookIdentityFrom(null, "k-1", "agy"), null);
  assert.equal(agyHookIdentityFrom({ hookDir: "relative/dir", installCommand: "x" }, "k-1", "agy"), null);
  assert.equal(agyHookIdentityFrom(status, "../escape", "agy"), null);
});

test("the missing-plugin notice is one short line, so the toast shows it whole, and the install line is left to its Copy action (#3919)", () => {
  const text = missingPluginText();
  assert.doesNotMatch(text, /\n/);
  assert.ok(text.length <= 100, `${text.length} characters`);
  assert.doesNotMatch(text, /agy plugin install/, "the command is copied by the action, not printed");
  // A pane whose plugin works is not told to install it, so the notice is conditional.
  assert.match(text, /If the Orrerix plugin is missing, install it\./);
});

test("the copy-failure notice is one short line that names the plugin folder, since the install line is not on screen (#3919)", () => {
  const text = copyFailedText();
  assert.doesNotMatch(text, /\n/);
  assert.ok(text.length <= 100, `${text.length} characters`);
  assert.match(text, /Copy failed/);
  assert.match(text, /plugin folder/);
});
