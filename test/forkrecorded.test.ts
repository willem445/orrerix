// The lineage a pane records (#3930). An unrecorded typed fork keeps its parent on the pane,
// so its saved command never resumes the parent, but no lineage names it a child. A pane
// binds a session only through its marker, and a pane with no marker binds nothing.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { recordedForkOf, unrecordedMayBind } from "../src/forklineage.ts";
import { forkRecordCommand } from "../src/panerestore.ts";
import { planSessionAdoption, type ReconcilePane, type SessionRecord } from "../src/sessionreconcile.ts";

const read = (rel: string): string =>
  readFileSync(fileURLToPath(new URL(`../${rel}`, import.meta.url)), "utf8").replace(/\r\n/g, "\n");

const session = (id: string, title: string): SessionRecord => ({
  id,
  cli: "copilot",
  cwd: "C:/repo",
  modifiedMs: 2_000,
  title,
  resumeCommand: `copilot --resume=${id}`,
});

test("an unrecorded fork names no parent for the lineage, and a recorded one names its parent (#3930)", () => {
  assert.equal(recordedForkOf("parent-p", true), null);
  assert.equal(recordedForkOf("parent-p", false), "parent-p");
  assert.equal(recordedForkOf(null, false), null);
});

test("an unrecorded pane binds only the session its marker names, never an unrelated one (#3930)", () => {
  const sessions = [session("unrelated", "a-session-the-human-named"), session("marker-child", "poc-fork-3f9a2c")];
  const titled: ReconcilePane = { key: "p", cli: "copilot", cwd: "C:/repo", eligibleSinceMs: 1_000, title: "poc-fork-3f9a2c" };
  assert.deepEqual(
    planSessionAdoption([titled], sessions, new Set()),
    [{ key: "p", sessionId: "marker-child" }],
    "the marker binds only the child it names",
  );
  const titledNoChild: ReconcilePane = { ...titled };
  assert.deepEqual(
    planSessionAdoption([titledNoChild], [session("unrelated", "a-session-the-human-named")], new Set()),
    [],
    "with no child yet, the marker binds nothing",
  );
});

test("a pane with no marker binds nothing while unrecorded, and binds as before once recorded (#3930)", () => {
  assert.equal(unrecordedMayBind(true, null), false, "a human-typed pane is never bound");
  assert.equal(unrecordedMayBind(true, "poc-fork-3f9a2c"), true, "an unconfirmed fork binds its marker's child");
  assert.equal(unrecordedMayBind(false, null), true, "an ordinary pane is unchanged");
  // The hazard the predicate prevents: with no marker a folder match binds an unrelated session.
  const unmarked: ReconcilePane = { key: "p", cli: "copilot", cwd: "C:/repo", eligibleSinceMs: 1_000 };
  assert.deepEqual(
    planSessionAdoption([unmarked], [session("unrelated", "a-session-the-human-named")], new Set()),
    [{ key: "p", sessionId: "unrelated" }],
  );
});

test("an unrecorded fork's saved command never resumes its parent (#3930)", () => {
  const discharged = forkRecordCommand("copilot --resume=parent-p", null, null, "parent-p").command;
  assert.doesNotMatch(discharged ?? "", /parent-p/, "the parent is kept on the pane, so the command is discharged");
  const kept = forkRecordCommand("copilot --resume=parent-p", null, null, null).command;
  assert.match(kept ?? "", /parent-p/, "with no parent kept, the resume would name the parent: the hazard");
});

test("the pane keeps its parent and marker, and the lineage, the capture and the reconciler read the mark (#3930)", () => {
  const forkopen = read("src/forkopen.ts");
  assert.match(forkopen, /pane\.forkUnrecorded = true/, "the pane is marked unrecorded");
  assert.doesNotMatch(forkopen, /pane\.forkOf = null/, "the parent stays, so the saved command never resumes it");
  assert.match(
    forkopen,
    /if \(state === "human-typed"\) pane\.forkMarker = null;/,
    "a human-typed pane drops its marker, so nothing names it the child",
  );
  assert.match(read("src/pane.ts"), /return recordedForkOf\(this\.forkOf, this\.forkUnrecorded\);/, "the lineage reads the mark");
  assert.match(read("src/panecapture.ts"), /forkOf: kind === "agent" \? pane\.forkedFrom : null,/, "the record stores no parent for an unrecorded pane");
  const main = read("src/main.ts");
  assert.match(main, /unrecordedMayBind\(p\.forkUnrecorded, p\.forkMarker\)/, "the reconciler checks the mark");
  assert.match(main, /p\.isDormant \? p\.restoreRecord\?\.forkOf : p\.forkOf;/, "a parent stays claimed even while unrecorded");
});

test("Return to session is gated, so a second click cannot restore the session twice (#3930)", () => {
  const main = read("src/main.ts");
  assert.match(main, /returnGate\.run\(\(\) => returnToSession\(parent\)\)/, "the browser's Return to parent goes through the gate");
  assert.match(main, /returnGate\.run\(\(\) => returnToSession\(id\)\)/, "the fork host's return goes through the gate");
  assert.match(main, /await restoreSession\(row\);/, "the gate covers the restore, not only the pane search");
});
