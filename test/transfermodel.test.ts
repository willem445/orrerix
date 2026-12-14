// The file transfer view's pure half (#3962): the `ls` reply, the two kinds of path, listing
// order, selection, what a copy would replace and what a job shows. Run with `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parseLs, MAX_LS_ENTRIES } from "../src/remoteprobemodel.ts";
import {
  applyClick,
  applyXferEvent,
  asLocalPath,
  asRemotePath,
  conflictQuestion,
  EMPTY_SELECTION,
  formatBytes,
  formatModified,
  fromLocal,
  fromRemote,
  isActive,
  itemsLabel,
  jobStatusText,
  listingStatus,
  localFailureText,
  localJoin,
  localParent,
  localStartPath,
  namesToSend,
  newJob,
  planNote,
  planTransfer,
  progressFraction,
  pruneJobs,
  pruneSelection,
  remoteChild,
  remoteFailureText,
  remoteParentArg,
  remoteStartArg,
  selectAll,
  splitLocalPath,
  typedLocalPath,
  typedRemoteArg,
  visibleRows,
  KEEP_ENDED_JOBS,
  type Job,
  type LocalPath,
  type PanelEntry,
  type RemotePath,
  type XferEventLike,
} from "../src/transfermodel.ts";

const entry = (name: string, kind: PanelEntry["kind"] = "file", extra: Partial<PanelEntry> = {}): PanelEntry => ({
  name,
  kind,
  size: kind === "file" ? 10 : 0,
  modifiedMs: 0,
  hidden: name.startsWith("."),
  ...extra,
});

// ---------------------------------------------------------------------------
// The `ls` reply is foreign text
// ---------------------------------------------------------------------------

test("an ls reply is the folder, then one row per entry with its type, size and time", () => {
  const listing = parseLs([
    "P/srv/app",
    "E\td\t4096\t1797219738.6003926000\tsrc",
    "E\tf\t1234\t1797219738\tREADME.md",
    "E\tl\t9\t1797219700.5\tlatest",
    "E\tp\t0\t1797219700\tpipe",
    "E\tf\t0\t0\twith space [1].txt",
  ]);
  assert.equal(listing.path, "/srv/app");
  assert.equal(listing.capped, false);
  assert.deepEqual(
    listing.rows.map((r) => [r.name, r.kind, r.size]),
    [
      ["src", "dir", 4096],
      ["README.md", "file", 1234],
      ["latest", "link", 9],
      ["pipe", "other", 0],
      ["with space [1].txt", "file", 0],
    ]
  );
  // The time is whole seconds as milliseconds; the fraction is dropped, not rounded.
  assert.equal(listing.rows[0].modifiedMs, 1797219738000);
  assert.equal(listing.rows[2].modifiedMs, 1797219700000);
});

test("a row that cannot be an entry of the folder is dropped, and the good ones around it stay", () => {
  const bad = [
    "E\tf\t1\t1\t",
    "E\tf\t1\t1\t.",
    "E\tf\t1\t1\t..",
    "E\tf\t1\t1\ta/b",
    "E\tf\t1\t1\ta\u0001b",
    "E\tf\t1\t1\ta\u001b[31m",
    "E\tf\tx\t1\tname",
    "E\tf\t-1\t1\tname",
    "E\tf\t1\tsoon\tname",
    "E\tf\t1",
    "E\tf",
    "E",
    "junk",
    "D\tf\t1\t1\tname",
  ];
  const listing = parseLs(["P/srv", ...bad, "E\tf\t3\t3\tgood"]);
  assert.deepEqual(listing.rows.map((r) => r.name), ["good"], "positive control: the good row is read");
  assert.equal(listing.path, "/srv");
  // A name with a tab is not an entry either: the tab would split it into two fields.
  assert.deepEqual(parseLs(["P/srv", "E\tf\t1\t1\ta\tb"]).rows, []);
});

test("the folder row must be an absolute path with no control character, and comes first", () => {
  assert.equal(parseLs([]).path, null);
  assert.equal(parseLs(["Prelative"]).path, null);
  assert.equal(parseLs(["P/a\u0007b"]).path, null);
  assert.equal(parseLs(["P/a b/c"]).path, "/a b/c");
  // A second P row, or one after the entries, is a name's text and not a new folder.
  assert.equal(parseLs(["P/one", "P/two"]).path, "/one");
  assert.equal(parseLs(["E\tf\t1\t1\tx", "P/late"]).path, null);
  // An empty folder answers its own name and no rows, which is told apart from a missing one.
  assert.deepEqual(parseLs(["P/empty"]), { path: "/empty", rows: [], capped: false });
});

test("a listing past the cap keeps the cap and says it was cut; one at the cap does not", () => {
  const rows = (n: number) => Array.from({ length: n }, (_, i) => `E\tf\t1\t1\tf${i}`);
  const exact = parseLs(["P/big", ...rows(MAX_LS_ENTRIES)]);
  assert.equal(exact.rows.length, MAX_LS_ENTRIES);
  assert.equal(exact.capped, false);
  const over = parseLs(["P/big", ...rows(MAX_LS_ENTRIES + 1)]);
  assert.equal(over.rows.length, MAX_LS_ENTRIES);
  assert.equal(over.capped, true);
  assert.equal(over.rows[MAX_LS_ENTRIES - 1].name, `f${MAX_LS_ENTRIES - 1}`);
});

// ---------------------------------------------------------------------------
// Two kinds of path
// ---------------------------------------------------------------------------

test("a remote path is a resolved absolute folder, and a local path is a drive, share or root", () => {
  assert.equal(asRemotePath("/srv/app"), "/srv/app");
  assert.equal(asRemotePath("srv"), null);
  assert.equal(asRemotePath("~/x"), null, "the machine resolves a home folder; the view never holds one");
  assert.equal(asRemotePath("/a\nb"), null);
  assert.equal(asLocalPath("C:\\Users\\me"), "C:\\Users\\me");
  assert.equal(asLocalPath("c:/Users//me/"), "C:\\Users\\me");
  assert.equal(asLocalPath("D:\\"), "D:\\");
  assert.equal(asLocalPath("d:"), null, "a drive with no folder is not a path");
  assert.equal(asLocalPath("\\\\srv\\share\\dir\\"), "\\\\srv\\share\\dir");
  assert.equal(asLocalPath("/home/me/"), "/home/me");
  assert.equal(asLocalPath("relative\\x"), null);
  assert.equal(asLocalPath("/srv/app") === asRemotePath("/srv/app"), true, "the strings are equal; only the types differ");
  assert.equal(asLocalPath(""), null);
  assert.equal(asLocalPath("C:\\a\u0000b"), null);
});

test("a local folder joins one plain name and goes up to its parent until a root", () => {
  const drive = asLocalPath("C:\\Users\\me") as LocalPath;
  assert.equal(localJoin(drive, "Docs"), "C:\\Users\\me\\Docs");
  assert.equal(localJoin(asLocalPath("C:\\") as LocalPath, "Docs"), "C:\\Docs");
  for (const bad of ["", ".", "..", "a\\b", "a/b", "a\nb"]) assert.equal(localJoin(drive, bad), null, bad);
  assert.equal(localParent(drive), "C:\\Users");
  assert.equal(localParent(asLocalPath("C:\\Users") as LocalPath), "C:\\");
  assert.equal(localParent(asLocalPath("C:\\") as LocalPath), null);
  assert.equal(localParent(asLocalPath("\\\\srv\\share\\a\\b") as LocalPath), "\\\\srv\\share\\a");
  assert.equal(localParent(asLocalPath("\\\\srv\\share\\a") as LocalPath), "\\\\srv\\share");
  assert.equal(localParent(asLocalPath("\\\\srv\\share") as LocalPath), null);
  assert.equal(localParent(asLocalPath("/home/me") as LocalPath), "/home");
  assert.equal(localParent(asLocalPath("/home") as LocalPath), "/");
  assert.equal(localParent(asLocalPath("/") as LocalPath), null);
});

test("a path dropped from the system splits into its folder and its name", () => {
  assert.deepEqual(splitLocalPath("C:\\Users\\me\\report.pdf"), { dir: "C:\\Users\\me", name: "report.pdf" });
  assert.deepEqual(splitLocalPath("C:\\Users\\me\\Folder\\"), { dir: "C:\\Users\\me", name: "Folder" });
  assert.equal(splitLocalPath("C:\\"), null, "a drive is not an item");
  assert.equal(splitLocalPath("not a path"), null);
});

test("a remote folder goes up lexically and a typed one is asked for as typed or below the current one", () => {
  assert.equal(remoteParentArg("/srv/app" as RemotePath), "/srv");
  assert.equal(remoteParentArg("/srv" as RemotePath), "/");
  assert.equal(remoteParentArg("/" as RemotePath), null);
  const here = "/srv/app" as RemotePath;
  assert.equal(typedRemoteArg("/etc", here), "/etc");
  assert.equal(typedRemoteArg("~", here), "~");
  assert.equal(typedRemoteArg("~/work/../x", here), "~/x");
  assert.equal(typedRemoteArg("sub/dir", here), "/srv/app/sub/dir");
  assert.equal(typedRemoteArg("..", here), "/srv");
  assert.equal(typedRemoteArg("sub", null), "~/sub");
  assert.equal(typedRemoteArg("   ", here), null);
  assert.equal(typedRemoteArg("a\nb", here), null);
  assert.equal(typedRemoteArg("x".repeat(600), here), null);
});

test("a typed local folder is absolute as typed, or below the current one", () => {
  const here = asLocalPath("C:\\Users\\me") as LocalPath;
  assert.equal(typedLocalPath("D:\\data", here), "D:\\data");
  assert.equal(typedLocalPath("Docs\\x", here), "C:\\Users\\me\\Docs\\x");
  assert.equal(typedLocalPath("..", here), "C:\\Users");
  assert.equal(typedLocalPath("Docs", null), null);
  assert.equal(typedLocalPath("C:foo", here), null, "a drive-relative path is neither");
  assert.equal(typedLocalPath("", here), null);
  assert.equal(typedLocalPath("a\u0000b", here), null);
});

test("the first folders: the pane's own remote folder or home, and the last local folder or the PC's home", () => {
  assert.equal(remoteStartArg("/srv/app"), "/srv/app");
  assert.equal(remoteStartArg("~/work"), "~/work");
  assert.equal(remoteStartArg(null), "~");
  assert.equal(remoteStartArg("  "), "~");
  const last = asLocalPath("D:\\Projects") as LocalPath;
  assert.equal(localStartPath(last, "C:\\Users\\me"), "D:\\Projects", "the last folder of this machine wins over home");
  assert.equal(localStartPath(null, "C:\\Users\\me"), "C:\\Users\\me");
  assert.equal(localStartPath(null, null), null);
  assert.equal(localStartPath(null, "not absolute"), null);
});

test("a remote child path is the folder and a plain name", () => {
  assert.equal(remoteChild("/srv" as RemotePath, "app"), "/srv/app");
  assert.equal(remoteChild("/" as RemotePath, "etc"), "/etc");
  assert.equal(remoteChild("/srv" as RemotePath, "a/b"), null);
  assert.equal(remoteChild("/srv" as RemotePath, ".."), null);
});

// ---------------------------------------------------------------------------
// Listing order
// ---------------------------------------------------------------------------

test("folders come first, names in natural order, hidden entries only when asked", () => {
  const entries = [
    entry("file10.txt"),
    entry("Beta", "dir"),
    entry("file2.txt"),
    entry(".git", "dir"),
    entry("alpha", "dir"),
    entry(".env"),
    entry("link", "link"),
  ];
  const before = entries.map((e) => e.name);
  assert.deepEqual(visibleRows(entries, false).map((e) => e.name), ["alpha", "Beta", "file2.txt", "file10.txt", "link"]);
  assert.deepEqual(visibleRows(entries, true).map((e) => e.name), [".git", "alpha", "Beta", ".env", "file2.txt", "file10.txt", "link"]);
  assert.deepEqual(entries.map((e) => e.name), before, "the listing the panel holds is not reordered in place");
  // Two names that differ only in case stay in one stable order.
  assert.deepEqual(visibleRows([entry("b.txt"), entry("B.txt")], true).map((e) => e.name), ["B.txt", "b.txt"]);
});

test("a local entry and a remote row become the same panel entry, and a link is never a folder", () => {
  const local = fromLocal({ name: "x", is_dir: true, is_symlink: true, size: 0, modified_ms: 5, is_hidden: false });
  assert.equal(local.kind, "link");
  assert.equal(fromLocal({ name: "d", is_dir: true, is_symlink: false, size: 0, modified_ms: 0, is_hidden: false }).kind, "dir");
  assert.equal(fromLocal({ name: "f", is_dir: false, is_symlink: false, size: 7, modified_ms: 0, is_hidden: true }).hidden, true);
  const remote = fromRemote({ name: ".bashrc", kind: "file", size: 220, modifiedMs: 9 });
  assert.deepEqual(remote, { name: ".bashrc", kind: "file", size: 220, modifiedMs: 9, hidden: true });
  assert.equal(fromRemote({ name: "d", kind: "dir", size: 4096, modifiedMs: 0 }).size, 0, "a folder's own size says nothing");
});

// ---------------------------------------------------------------------------
// Selection
// ---------------------------------------------------------------------------

const ORDER = ["a", "b", "c", "d", "e"];
const sel = (s: { selected: ReadonlySet<string> }) => [...s.selected].sort();

test("click selects one row, ctrl toggles, shift takes the run from the anchor", () => {
  let s = applyClick(EMPTY_SELECTION, ORDER, "b", { ctrl: false, shift: false });
  assert.deepEqual(sel(s), ["b"]);
  s = applyClick(s, ORDER, "d", { ctrl: true, shift: false });
  assert.deepEqual(sel(s), ["b", "d"]);
  s = applyClick(s, ORDER, "b", { ctrl: true, shift: false });
  assert.deepEqual(sel(s), ["d"]);
  assert.equal(s.anchor, "b", "ctrl-click moves the anchor to the row it touched");
  s = applyClick(s, ORDER, "a", { ctrl: false, shift: false });
  s = applyClick(s, ORDER, "c", { ctrl: false, shift: true });
  assert.deepEqual(sel(s), ["a", "b", "c"]);
  assert.equal(s.anchor, "a", "shift keeps the anchor");
  s = applyClick(s, ORDER, "e", { ctrl: false, shift: true });
  assert.deepEqual(sel(s), ["a", "b", "c", "d", "e"], "the run moves with the click, from the same anchor");
  s = applyClick(s, ORDER, "b", { ctrl: false, shift: true });
  assert.deepEqual(sel(s), ["a", "b"], "and shrinks again: shift replaces the run");
});

test("ctrl+shift adds a run to what is already selected", () => {
  let s = applyClick(EMPTY_SELECTION, ORDER, "a", { ctrl: false, shift: false });
  s = applyClick(s, ORDER, "d", { ctrl: true, shift: false });
  s = applyClick(s, ORDER, "e", { ctrl: true, shift: true });
  assert.deepEqual(sel(s), ["a", "d", "e"]);
  // Plain shift on the same state would have dropped "a": the two modes differ.
  const plain = applyClick({ selected: new Set(["a", "d"]), anchor: "d" }, ORDER, "e", { ctrl: false, shift: true });
  assert.deepEqual(sel(plain), ["d", "e"]);
});

test("a shift click with no anchor, or with an anchor that left the list, selects that row", () => {
  assert.deepEqual(sel(applyClick(EMPTY_SELECTION, ORDER, "c", { ctrl: false, shift: true })), ["c"]);
  const stale = applyClick({ selected: new Set(["gone"]), anchor: "gone" }, ORDER, "c", { ctrl: false, shift: true });
  assert.deepEqual(sel(stale), ["c"]);
  assert.equal(stale.anchor, "c");
  // A click on a name that is not in the list changes nothing.
  const same = applyClick(EMPTY_SELECTION, ORDER, "zzz", { ctrl: false, shift: false });
  assert.equal(same, EMPTY_SELECTION);
});

test("select all, and a relisting keeps only the names that are still there", () => {
  const all = selectAll(ORDER);
  assert.deepEqual(sel(all), ORDER);
  const pruned = pruneSelection({ selected: new Set(["a", "gone", "c"]), anchor: "gone" }, ["a", "b", "c"]);
  assert.deepEqual(sel(pruned), ["a", "c"]);
  assert.equal(pruned.anchor, null);
  assert.deepEqual(sel(selectAll([])), []);
});

// ---------------------------------------------------------------------------
// What a copy would replace
// ---------------------------------------------------------------------------

test("a name that exists at the destination is a conflict, and the other kind is blocked", () => {
  const source = [entry("a.txt"), entry("docs", "dir"), entry("same", "dir"), entry("clash"), entry("link", "link"), entry("new.txt")];
  const dest = [entry("a.txt"), entry("docs", "dir"), entry("same"), entry("clash", "dir"), entry("other")];
  const plan = planTransfer("upload", new Set(source.map((e) => e.name)), source, dest);
  assert.deepEqual(plan.names, ["a.txt", "docs", "same", "clash", "new.txt"]);
  assert.deepEqual(plan.conflicts, ["a.txt", "docs"]);
  assert.deepEqual(plan.blocked, ["same", "clash"], "a folder over a file, and a file over a folder");
  assert.deepEqual(plan.untransferable, ["link"]);
  assert.deepEqual(namesToSend(plan, "replace"), ["a.txt", "docs", "new.txt"]);
  assert.deepEqual(namesToSend(plan, "skip"), ["new.txt"]);
  assert.match(planNote(plan) ?? "", /1 link or special file/);
  assert.match(planNote(plan) ?? "", /2 name\(s\) exist as the other kind/);
});

test("only the selected names are in a plan, in the order of the listing", () => {
  const source = [entry("c"), entry("a"), entry("b")];
  const plan = planTransfer("download", new Set(["b", "c"]), source, []);
  assert.deepEqual(plan.names, ["c", "b"]);
  assert.deepEqual(plan.conflicts, []);
  assert.equal(conflictQuestion(plan, source), null);
  assert.equal(planNote(plan), null);
});

test("a name that differs only in case conflicts on a download (Windows) and not on an upload (a machine)", () => {
  const source = [entry("Report.TXT")];
  const dest = [entry("report.txt")];
  const down = planTransfer("download", new Set(["Report.TXT"]), source, dest);
  const up = planTransfer("upload", new Set(["Report.TXT"]), source, dest);
  assert.deepEqual(down.conflicts, ["Report.TXT"]);
  assert.deepEqual(up.conflicts, []);
  assert.notDeepEqual(down.conflicts, up.conflicts, "the two readings must diverge, or the test measures nothing");
});

test("the one question names the number and the kind, and says folders are merged", () => {
  const source = [entry("a.txt"), entry("b.txt"), entry("d", "dir")];
  const all = new Set(["a.txt", "b.txt", "d"]);
  const files = planTransfer("upload", new Set(["a.txt", "b.txt"]), source, [entry("a.txt"), entry("b.txt")]);
  assert.deepEqual(conflictQuestion(files, source), { question: "Replace 2 existing files?", hint: null });
  const one = planTransfer("upload", new Set(["a.txt"]), source, [entry("a.txt")]);
  assert.equal(conflictQuestion(one, source)?.question, "Replace 1 existing file?");
  const folder = planTransfer("upload", new Set(["d"]), source, [entry("d", "dir")]);
  const q = conflictQuestion(folder, source);
  assert.equal(q?.question, "Replace 1 existing folder?");
  assert.match(q?.hint ?? "", /merged/);
  const mixed = planTransfer("upload", all, source, [entry("a.txt"), entry("d", "dir")]);
  assert.equal(conflictQuestion(mixed, source)?.question, "Replace 2 existing items?");
});

test("a job label is the one name or the count", () => {
  assert.equal(itemsLabel(["a.txt"]), "a.txt");
  assert.equal(itemsLabel(["a", "b", "c"]), "3 items");
});

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

const ev = (over: Partial<XferEventLike>): XferEventLike => ({
  id: 1,
  file: "",
  bytesDone: 0,
  bytesTotal: 0,
  filesDone: 0,
  filesTotal: 0,
  done: false,
  cancelled: false,
  ...over,
});

test("progress moves a job forward and never back", () => {
  let job = newJob(1, "upload", "a.txt to /srv", "/srv");
  assert.equal(progressFraction(job), null, "a bar that has no total yet waits");
  job = applyXferEvent(job, ev({ file: "a.txt", bytesDone: 10, bytesTotal: 100, filesDone: 0, filesTotal: 3 }));
  assert.equal(progressFraction(job), 0.1);
  job = applyXferEvent(job, ev({ file: "b.txt", bytesDone: 60, bytesTotal: 100, filesDone: 1, filesTotal: 3 }));
  job = applyXferEvent(job, ev({ file: "late", bytesDone: 30, bytesTotal: 100, filesDone: 0, filesTotal: 3 }));
  assert.equal(job.bytesDone, 60, "a late event with older numbers does not pull the bar back");
  assert.equal(job.filesDone, 1);
  assert.equal(job.file, "late");
  assert.match(jobStatusText(job), /late — 60 B of 100 B · 1 of 3 files/);
});

test("a job ends once, in one of three ways, and keeps what it showed on a failure or a cancel", () => {
  const running = applyXferEvent(newJob(1, "download", "x", "C:\\x"), ev({ bytesDone: 40, bytesTotal: 100, filesDone: 1, filesTotal: 2 }));
  const failed = applyXferEvent(running, ev({ done: true, error: "a.txt: Permission denied" }));
  assert.equal(failed.state, "error");
  assert.equal(failed.bytesDone, 40, "the counts on the error event are zero and are not taken");
  assert.equal(jobStatusText(failed), "a.txt: Permission denied");
  assert.equal(isActive(failed), false);
  const cancelled = applyXferEvent(running, ev({ done: true, cancelled: true }));
  assert.equal(cancelled.state, "cancelled");
  assert.equal(jobStatusText(cancelled), "Cancelled.");
  const done = applyXferEvent(running, ev({ done: true, bytesDone: 100, bytesTotal: 100, filesDone: 2, filesTotal: 2, note: "Left out 1 item(s)." }));
  assert.equal(done.state, "done");
  assert.equal(progressFraction(done), 1);
  assert.equal(done.note, "Left out 1 item(s).");
  assert.match(jobStatusText(done), /Done: 2 file\(s\), 100 B/);
  // An ended job ignores every later event, and a job ignores another job's.
  assert.equal(applyXferEvent(done, ev({ bytesDone: 1, file: "x" })), done);
  assert.equal(applyXferEvent(running, ev({ id: 2, done: true, error: "other" })), running);
});

test("a folder job with no files ends as done with no counts", () => {
  const job = applyXferEvent(newJob(5, "mkdir", "new folder", "/srv"), ev({ id: 5, done: true }));
  assert.equal(job.state, "done");
  assert.equal(jobStatusText(job), "Done.");
});

test("the strip keeps every active job and the newest ended ones", () => {
  const ended = (id: number): Job => ({ ...newJob(id, "upload", `j${id}`, "/"), state: "done" });
  const jobs: Job[] = [newJob(0, "upload", "old but running", "/")];
  for (let i = 1; i <= KEEP_ENDED_JOBS + 3; i++) jobs.push(ended(i));
  jobs.push({ ...newJob(99, "upload", "cancelling", "/"), state: "cancelling" });
  const kept = pruneJobs(jobs);
  assert.equal(kept.filter((j) => !isActive(j)).length, KEEP_ENDED_JOBS);
  assert.deepEqual(kept.filter((j) => isActive(j)).map((j) => j.id), [0, 99]);
  assert.equal(kept.some((j) => j.id === 1), false, "the oldest ended job is the one that goes");
  assert.equal(kept.some((j) => j.id === KEEP_ENDED_JOBS + 3), true);
  assert.equal(pruneJobs([]).length, 0);
});

// ---------------------------------------------------------------------------
// What is shown
// ---------------------------------------------------------------------------

test("sizes and times read the way a file manager shows them", () => {
  assert.equal(formatBytes(0), "0 B");
  assert.equal(formatBytes(812), "812 B");
  assert.equal(formatBytes(1024), "1 KB");
  assert.equal(formatBytes(1536), "1.5 KB");
  assert.equal(formatBytes(150 * 1024 * 1024), "150 MB");
  assert.equal(formatBytes(5 * 1024 ** 4), "5 TB");
  assert.equal(formatBytes(-1), "—");
  assert.equal(formatBytes(Number.NaN), "—");
  assert.equal(formatModified(0), "—", "unknown is a dash, never 1970");
  assert.match(formatModified(1797219738000), /^\d{4}-\d\d-\d\d \d\d:\d\d$/);
});

test("a failed remote read says what a human can do, and never asks for a password", () => {
  for (const reason of ["unavailable", "no-host", "timed-out", "not-held", "refused", "failed", "anything else"]) {
    const text = remoteFailureText(reason);
    assert.ok(text.length > 10 && !text.includes("\n"), reason);
    assert.doesNotMatch(text, /enter (your|the) password/i);
  }
  assert.match(remoteFailureText("unavailable"), /password or an unlocked key/);
  // The reasons differ: a mapping that returned one text for all would pass the loop above.
  assert.notEqual(remoteFailureText("unavailable"), remoteFailureText("timed-out"));
});

test("the line under a list says how many, how many are hidden, and when the folder was cut", () => {
  assert.equal(listingStatus(1, 0, false, 1000), "1 item");
  assert.equal(listingStatus(12, 3, false, 1000), "12 items, 3 hidden");
  assert.match(listingStatus(1000, 0, true, 1000), /Only the first 1000 entries are listed: the folder holds more/);
});

test("a local folder that cannot be read says so in words, by the file manager's own code", () => {
  assert.equal(localFailureText("not-found"), "That folder is not available.");
  assert.equal(localFailureText("not-dir"), localFailureText("not-found"));
  assert.match(localFailureText("invalid-path"), /not a folder path/);
  assert.match(localFailureText("io"), /cannot be read/);
  assert.match(localFailureText(""), /cannot be read/);
});

// ---------------------------------------------------------------------------
// The rule of `remotepanes.ts`, enforced where the view is written
// ---------------------------------------------------------------------------

/** The code of a source file: its comments cut, so a sentence that NAMES a forbidden call is not
 *  read as a call. */
function codeOf(file: string): string {
  const text = readFileSync(new URL(`../src/${file}`, import.meta.url), "utf8");
  return text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");
}

test("the transfer view never hands a path to the pane's own local-path code or to Tauri", () => {
  const banned = ["cwdRaw", "refreshDir", "dirInfo", "setGitWatch", "@tauri-apps", "remoteCwd"];
  const files = ["transferview.ts", "transferpanel.ts", "remotexfer.ts", "transfermodel.ts"];
  for (const file of files) {
    const code = codeOf(file);
    assert.ok(code.length > 500, `${file}: the scan read nothing`);
    for (const word of banned) {
      // The view asks its host for the pane's folder; `paneRemoteCwd` is that one door.
      const hits = code.split(word).length - 1;
      assert.equal(hits, 0, `${file} names ${word}`);
    }
  }
  // Positive control: the same scan does find a word the view really uses, so "no hits" above is
  // not "read nothing" (the length check) or "looked for the wrong thing".
  assert.ok(codeOf("transferview.ts").includes("fmList("));
  assert.ok(codeOf("transferview.ts").includes("paneRemoteCwd"));
});

test("only the local panel's source reads a local folder, and only the remote one reads the machine", () => {
  const view = codeOf("transferview.ts");
  const local = view.slice(view.indexOf("private localSource()"), view.indexOf("private remoteSource()"));
  const remote = view.slice(view.indexOf("private remoteSource()"), view.indexOf("private panelHost("));
  assert.ok(local.length > 200 && remote.length > 200);
  assert.ok(local.includes("fmList(") && !local.includes("probeRead("));
  assert.ok(remote.includes("probeRead(") && !remote.includes("fmList("));
});
