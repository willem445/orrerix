import { test } from "node:test";
import assert from "node:assert/strict";
import { soloKnobFlags, soloKnobsOffered } from "../src/solomodel.ts";

const LEVELS = ["low", "medium", "high", "xhigh", "max"];

test("the Solo knobs show only for a CLI outside the workflow roster that names effort levels (#3919)", () => {
  assert.equal(soloKnobsOffered("agy", ["claude", "pi", "codex"], LEVELS), true);
  // Control: a workflow CLI keeps its own knobs in the role form.
  assert.equal(soloKnobsOffered("pi", ["claude", "pi", "codex"], LEVELS), false);
  // Control: a Solo CLI that names no effort levels has nothing to show.
  assert.equal(soloKnobsOffered("agy", ["claude"], []), false);
});

test("a model and an effort become launch flags in that order, and a blank choice adds nothing (#3919)", () => {
  assert.equal(
    soloKnobFlags("gemini-3.8-flash-medium", "high", LEVELS),
    " --model gemini-3.8-flash-medium --effort high"
  );
  assert.equal(soloKnobFlags("", "max", LEVELS), " --effort max");
  assert.equal(soloKnobFlags("", "", LEVELS), "");
});

test("a value that is not a plain slug or a listed level is refused, never put on the line (#3919)", () => {
  assert.equal(soloKnobFlags("two words", "", LEVELS), null);
  assert.equal(soloKnobFlags("model;rm", "", LEVELS), null);
  assert.equal(soloKnobFlags("m", "turbo", LEVELS), null);
});
