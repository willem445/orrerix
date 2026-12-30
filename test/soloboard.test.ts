import { test } from "node:test";
import assert from "node:assert/strict";
import { boardAffordances, boardFor, soloBoardGroup } from "../src/soloboard.ts";

const solo = (group: string) => ({ group, role: "solo" });

test("a standalone pane with a repo group has a board on that group", () => {
  assert.equal(soloBoardGroup(solo("solo-loomux-0123456789abcdef")), "solo-loomux-0123456789abcdef");
});

test("a pane in the shared __solo__ group has no board", () => {
  assert.equal(soloBoardGroup(solo("__solo__")), null);
  assert.equal(soloBoardGroup(solo("")), null);
});

test("only a solo identity gets a board from the channel carrier", () => {
  assert.equal(soloBoardGroup({ group: "repo-12345678", role: "worker" }), null);
  assert.equal(soloBoardGroup(null), null);
  assert.equal(soloBoardGroup(undefined), null);
});

test("two panes of one repo name one board; two repos name two", () => {
  const a = boardFor(null, solo("solo-app-aaaaaaaaaaaaaaaa"));
  const b = boardFor(null, solo("solo-app-aaaaaaaaaaaaaaaa"));
  const c = boardFor(null, solo("solo-app-bbbbbbbbbbbbbbbb"));
  assert.deepEqual(a, b);
  assert.notEqual(a?.group, c?.group);
});

test("an orchestration identity wins over a channel carrier", () => {
  assert.deepEqual(boardFor("repo-12345678", solo("solo-app-aaaaaaaaaaaaaaaa")), {
    group: "repo-12345678",
    mode: "orchestration",
  });
  assert.deepEqual(boardFor(null, solo("solo-app-aaaaaaaaaaaaaaaa")), {
    group: "solo-app-aaaaaaaaaaaaaaaa",
    mode: "solo",
  });
  assert.equal(boardFor(null, null), null);
});

test("a solo board hides every action that hands work to an orchestrator", () => {
  const aff = boardAffordances("solo");
  assert.deepEqual(aff, { start: false, approve: false, proceed: false });
  // The control: an orchestrated board keeps them all, so the assertion above
  // is about the mode and not about the function returning false everywhere.
  assert.deepEqual(boardAffordances("orchestration"), { start: true, approve: true, proceed: true });
});
