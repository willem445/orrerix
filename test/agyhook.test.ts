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
  agyPollLive,
  agyPollStep,
  AGY_GIVE_UP_TICKS,
  AGY_MISSING_TICKS,
  AGY_POLL_START,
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

test("a pane is live only while it has neither closed nor exited, and its pty is this spawn's (#3919)", () => {
  assert.equal(agyPollLive({ disposed: false, exited: false, ptyId: 7 }, 7), true, "an open pane with this spawn's pty");
  // A kept-open pane whose process exited still has its ptyId, so the pty id alone would not end the poll.
  assert.equal(agyPollLive({ disposed: false, exited: true, ptyId: 7 }, 7), false, "an exited pane is not live");
  assert.equal(agyPollLive({ disposed: true, exited: false, ptyId: 7 }, 7), false, "a closed pane is not live");
  assert.equal(agyPollLive({ disposed: false, exited: false, ptyId: 8 }, 7), false, "a respawn left another pty");
  assert.equal(agyPollLive({ disposed: false, exited: false, ptyId: null }, 7), false, "no pty");
});

test("the notice comes on the 30th visible tick, once, and a catch-up read counts no tick (#3919)", () => {
  const absent = { state: "absent" } as const;
  let s = AGY_POLL_START;
  let notices = 0;
  for (let i = 0; i < AGY_MISSING_TICKS - 1; i++) {
    const step = agyPollStep(s, absent, null, true);
    s = step.state;
    notices += step.notify ? 1 : 0;
  }
  assert.equal(notices, 0, "no notice before the 30th visible tick");
  // The catch-up read after the window comes back counts no tick.
  const catchUp = agyPollStep(s, absent, null, false);
  assert.equal(catchUp.notify, false, "a catch-up read does not bring the notice forward");
  s = catchUp.state;
  const thirtieth = agyPollStep(s, absent, null, true);
  assert.equal(thirtieth.notify, true, "the 30th visible tick gives the notice");
  s = thirtieth.state;
  assert.equal(agyPollStep(s, absent, null, true).notify, false, "the notice comes once");
});

test("the poll gives up after 1800 visible ticks, and a fork's parent id is skipped while the child is adopted (#3919)", () => {
  const absent = { state: "absent" } as const;
  let s = AGY_POLL_START;
  for (let i = 1; i <= AGY_GIVE_UP_TICKS; i++) {
    const step = agyPollStep(s, absent, null, true);
    s = step.state;
    assert.equal(step.giveUp, i === AGY_GIVE_UP_TICKS, `tick ${i}`);
  }
  const parent = agyPollStep(AGY_POLL_START, { state: "found", conversationId: "conv-parent" }, "conv-parent", true);
  assert.equal(parent.adopt, null, "the fork's own parent id is not adopted");
  const child = agyPollStep(AGY_POLL_START, { state: "found", conversationId: "conv-child" }, "conv-parent", true);
  assert.equal(child.adopt, "conv-child", "the child id is adopted");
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
