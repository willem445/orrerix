// What happens to a typed fork's pane (#3930). A pane closes only on evidence that its
// command was not submitted. A pane that may have forked stays open, and is not
// recorded as a fork child, unless the child is positively seen.
import { test } from "node:test";
import assert from "node:assert/strict";
import { typedForkFate } from "../src/typedforkfate.ts";

test("a confirmed submit is the fork, whatever the child evidence says (#3930)", () => {
  assert.equal(typedForkFate("confirmed", false), "fork");
});

test("a submit that was never sent closes the pane: that is the evidence of non-submission (#3930)", () => {
  assert.equal(typedForkFate("not-submitted", false), "close");
});

test("an unconfirmed submit keeps the pane open and unrecorded, since it may have forked (#3930)", () => {
  assert.equal(typedForkFate("unconfirmed", false), "keep-unrecorded");
});

test("what the human typed is never read as the fork, whatever the record names (#3930)", () => {
  assert.equal(typedForkFate("human-typed", true), "keep-unrecorded");
});

test("positive evidence that the child exists makes the pane the fork, even when the submit is unconfirmed (#3930)", () => {
  assert.equal(typedForkFate("unconfirmed", true), "fork");
  assert.equal(typedForkFate("not-submitted", true), "fork");
});
