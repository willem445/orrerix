// A pane's name and its "exited" mark (#3987): the mark is shown, never stored.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { baseName, EXITED_MARK, shownName } from "../src/panename.ts";

test("the mark is added for showing only, so a relaunch under the same name is clean", () => {
  const name = "claude code · agent-1";
  assert.equal(shownName(name, false), name);
  assert.equal(shownName(name, true), `${name}${EXITED_MARK}`);
  // The reconnect hands the pane's name back to the launch: what comes back is the name.
  assert.equal(baseName(shownName(name, true)), name);
});

test("a saved name that carries the mark, even twice, is healed", () => {
  assert.equal(baseName(`box${EXITED_MARK}`), "box");
  assert.equal(baseName(`box${EXITED_MARK}${EXITED_MARK}`), "box");
  assert.equal(baseName("box · exited early"), "box · exited early", "only the trailing mark");
  assert.equal(baseName(EXITED_MARK), EXITED_MARK, "never an empty name");
});

test("no source writes the mark into a pane's name", () => {
  // The mark has one home. A second spelling of it in pane code is a second writer.
  for (const file of ["pane.ts", "panelifecycle.ts", "grid.ts", "main.ts"]) {
    const code = readFileSync(new URL(`../src/${file}`, import.meta.url), "utf8").replace(/\/\/.*$/gm, "");
    assert.doesNotMatch(code, /·\s*exited/, file);
  }
});
