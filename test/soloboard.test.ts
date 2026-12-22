import { test } from "node:test";
import assert from "node:assert/strict";
import { soloBoardGroup } from "../src/soloboard.ts";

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
  const a = soloBoardGroup(solo("solo-app-aaaaaaaaaaaaaaaa"));
  const b = soloBoardGroup(solo("solo-app-aaaaaaaaaaaaaaaa"));
  const c = soloBoardGroup(solo("solo-app-bbbbbbbbbbbbbbbb"));
  assert.equal(a, b);
  assert.notEqual(a, c);
});
