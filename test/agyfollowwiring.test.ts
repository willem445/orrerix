// The wiring of the record follow (#3930, #3927). `src/main.ts`, `src/sessions.ts` and
// the pane classes are DOM glue with no unit test, so each call that makes a follow
// happen is pinned here as source text. This is the precedent of
// `test/agyhookpersist.test.ts`. A removed call reddens the matching pin.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

// The sources are CRLF on disk, so every read is normalised to LF before a pin looks at it.
const read = (rel: string): string =>
  readFileSync(fileURLToPath(new URL(`../${rel}`, import.meta.url)), "utf8").replace(/\r\n/g, "\n");
const MAIN = read("src/main.ts");
const SESSIONS = read("src/sessions.ts");
const HOOK_LEARN = read("src/agyhooklearn.ts");
const PANE = read("src/pane.ts");
const FORKOPEN = read("src/forkopen.ts");

/** The text of the function whose header starts at `header`, up to its closing brace. */
function bodyOf(src: string, header: string): string {
  const start = src.indexOf(header);
  assert.ok(start >= 0, `${header.trim()} exists`);
  const indent = header.match(/^ */)?.[0] ?? "";
  const end = src.indexOf(`\n${indent}}\n`, start);
  assert.ok(end > start, `${header.trim()} ends`);
  return src.slice(start, end);
}

test("the exit read runs before the keep-or-close branch, so a clean exit is read too (#3927)", () => {
  const body = bodyOf(MAIN, "function closeOrKeep(");
  const read = body.indexOf("readAgyRecordAtExit(pane)");
  assert.ok(read >= 0, "closeOrKeep reads the record at exit");
  assert.ok(read < body.indexOf("isDoaRevival("), "the read comes before the keep-or-close branch");
});

test("the exit read is not in notifyExited alone, which a clean exit never reaches (#3927)", () => {
  assert.doesNotMatch(bodyOf(PANE, "  notifyExited("), /readAgyRecordAtExit/);
});

test("Return to session follows the live keyed panes before it looks for the pane (#3930)", () => {
  const body = bodyOf(MAIN, "function returnToSession(");
  const follow = body.indexOf("followLiveAgyPanes(");
  assert.ok(follow >= 0, "returnToSession follows the record");
  assert.ok(follow < body.indexOf("tabs.tabs"), "the follow comes before the pane search");
});

test("the Sessions browser's fork host follows the live keyed panes on every refresh (#3930)", () => {
  assert.match(MAIN, /followLive: \(\) => followLiveAgyPanes\(/, "the fork host passes the follow");
  assert.match(SESSIONS, /followLive\?\(\): Promise<void>;/, "the host interface declares the follow");
  const body = bodyOf(SESSIONS, "  async refresh(): Promise<void> {");
  const follow = body.indexOf("followLive");
  assert.ok(follow >= 0, "refresh calls the follow");
  assert.ok(follow < body.indexOf("this.render()"), "the follow finishes before the list renders");
});

test("the poll replaces an id through the hook rule, so a folder-bound id is replaced (#3930, #3927)", () => {
  assert.match(HOOK_LEARN, /this\.pane\.adoptHookSessionId\(step\.adopt\)/);
  assert.doesNotMatch(HOOK_LEARN, /this\.pane\.adoptSessionId\(step\.adopt\)/);
});

test("an unconfirmed typed fork is decided by typedForkFate, and is marked unrecorded (#3930)", () => {
  assert.match(FORKOPEN, /typedForkFate\(/, "the fate comes from the one pure decision");
  assert.match(FORKOPEN, /pane\.forkUnrecorded = true/, "a pane that may not have forked is not recorded as a child");
  assert.doesNotMatch(FORKOPEN, /pane\.forkOf = null/, "its parent stays, so its saved command never resumes the parent");
});
