// A learned agy id is saved (#3919, review round 3). `adoptSessionId` fires
// `onSessionIdentified`, and that handler must reach `onGridChanged`, the layout's
// save choke point. Nothing else persists an id the hook adopts: the reconciler and
// the orch-session-learned listener save their own adoptions, not this one.
//
// This is a source check, because `src/main.ts` is DOM wiring with no unit test. It
// pins the one call that makes the save happen, so removing it reddens here.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const MAIN = readFileSync(fileURLToPath(new URL("../src/main.ts", import.meta.url)), "utf8");

test("a learned id is saved: onSessionIdentified reaches onGridChanged, the layout's save choke point (#3919)", () => {
  const start = MAIN.indexOf("onSessionIdentified: (pane) => {");
  assert.ok(start >= 0, "the onSessionIdentified handler exists");
  const end = MAIN.indexOf("\n    },", start);
  assert.ok(end > start, "the handler ends inside the object literal");
  const body = MAIN.slice(start, end);
  assert.match(body, /\bonGridChanged\(\)/, "the handler calls onGridChanged, which persists the layout");
});
