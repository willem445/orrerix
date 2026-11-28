import { test } from "node:test";
import assert from "node:assert/strict";
import { soloKnobFlags, soloKnobsOffered } from "../src/solomodel.ts";

const LEVELS = ["low", "medium", "high", "xhigh", "max"];

test("the Solo knobs are offered for a CLI that names its own knob flags, and only with effort levels (#3919)", () => {
  assert.equal(soloKnobsOffered("agy", LEVELS), true);
  // Control: a CLI that lists levels but names no knob flags gets no knobs.
  assert.equal(soloKnobsOffered("claude", LEVELS), false);
  // Control: no levels, nothing to show.
  assert.equal(soloKnobsOffered("agy", []), false);
});

test("the Solo knob flags use the CLI's own spelling, and a blank choice adds nothing (#3919)", () => {
  assert.equal(
    soloKnobFlags("agy", "gemini-3.8-flash-medium", "high", LEVELS),
    " --model gemini-3.8-flash-medium --effort high"
  );
  assert.equal(soloKnobFlags("agy", "", "max", LEVELS), " --effort max");
  assert.equal(soloKnobFlags("agy", "", "", LEVELS), "");
  // Control: a CLI with no knob spelling takes no knob flag, so a value is refused.
  assert.equal(soloKnobFlags("claude", "", "", LEVELS), "");
  assert.equal(soloKnobFlags("claude", "m", "", LEVELS), null);
});

test("a value that is not a plain id or a listed level is refused, never put on the line (#3919)", () => {
  assert.equal(soloKnobFlags("agy", "two words", "", LEVELS), null);
  assert.equal(soloKnobFlags("agy", "model;rm", "", LEVELS), null);
  assert.equal(soloKnobFlags("agy", "m", "turbo", LEVELS), null);
});
