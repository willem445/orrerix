// The file transfer view's pure half (#3962): paths, listing order, selection, what a copy moves
// and what it would replace, and what a job shows. DOM-free and I/O-free, so `node --test` drives
// it. The view that uses it is `transferview.ts`; the backend is `remotexfer.rs`.
//
// TWO KINDS OF PATH, NEVER MIXED. The view shows this PC on one side and a machine on the
// other, and a path of one side must never reach a function of the other: a remote path in a
// local file API reads the wrong disk, and a local path sent to the machine names a folder
// that is not there. The two are different TYPES (`LocalPath`, `RemotePath`), each made by one
// checking function from text, so that mixing them is a compile error and not a review find.
// The existing rule of `remotepanes.ts` stands: a remote path never reaches `cwdRaw`,
// `refreshDir`, `dirInfo`, `setGitWatch` or any local file API.
//
// A `RemotePath` is only ever a path the MACHINE resolved (the `P` row of an `ls` reply). What
// the human types, or what a pane reported, is plain text until the machine has answered for it.

import type { FmEntry } from "./fileexplorermodel";
import { posixCwdKey, type RemoteFileKind, type RemoteFileRow } from "./remoteprobemodel.ts";

/** A control character: refused in every path and name. */
const CONTROL = /[\u0000-\u001f\u007f-\u009f]/;

/** The longest path the view works with. The backend refuses more than 1,024 bytes. */
export const MAX_PATH_CHARS = 512;

// ---------------------------------------------------------------------------
// The two kinds of path
// ---------------------------------------------------------------------------

/** An absolute POSIX folder on the machine, as the machine resolved it. */
export type RemotePath = string & { readonly __brand: "RemotePath" };

/** An absolute folder on this PC. */
export type LocalPath = string & { readonly __brand: "LocalPath" };

/** The resolved folder of an `ls` reply, or null when the text cannot be one. */
export function asRemotePath(text: string): RemotePath | null {
  if (!text.startsWith("/") || text.length > MAX_PATH_CHARS || CONTROL.test(text)) return null;
  return text as RemotePath;
}

const WIN_DRIVE = /^[A-Za-z]:[\\/]/;
const WIN_UNC = /^\\\\[^\\/]+[\\/][^\\/]+/;

/** A folder of this PC: a drive path, a UNC share, or (for the tests on another system) a
 *  rooted POSIX path. A drive path is written with backslashes and no doubled separator. */
export function asLocalPath(text: string): LocalPath | null {
  const t = text.trim();
  if (t === "" || t.length > MAX_PATH_CHARS || CONTROL.test(t)) return null;
  if (WIN_DRIVE.test(t)) {
    const drive = t.slice(0, 2).toUpperCase();
    const rest = t.slice(2).replace(/[\\/]+/g, "\\").replace(/\\+$/, "");
    return `${drive}${rest === "" ? "\\" : rest}` as LocalPath;
  }
  if (WIN_UNC.test(t)) return t.replace(/[\\/]+$/, "") as LocalPath;
  if (t.startsWith("/") && !t.includes("\\")) return (t === "/" ? t : t.replace(/\/+$/, "")) as LocalPath;
  return null;
}

/** The separator a local path uses. */
function sepOf(path: string): string {
  return path.includes("\\") || WIN_DRIVE.test(path) ? "\\" : "/";
}

/** Whether `name` can be one entry of a folder: not empty, not a dot, no separator, no
 *  control character, not too long. */
export function isPlainName(name: string): boolean {
  return (
    name !== "" &&
    name !== "." &&
    name !== ".." &&
    name.length <= 255 &&
    !/[\\/]/.test(name) &&
    !CONTROL.test(name)
  );
}

/** A local folder plus one entry name. Null for a name that is not plain. */
export function localJoin(base: LocalPath, name: string): LocalPath | null {
  if (!isPlainName(name)) return null;
  const sep = sepOf(base);
  return (base.endsWith(sep) ? `${base}${name}` : `${base}${sep}${name}`) as LocalPath;
}

/** The folder above a local folder, or null at a root (a drive, a share, `/`). */
export function localParent(path: LocalPath): LocalPath | null {
  const sep = sepOf(path);
  if (sep === "/") {
    if (path === "/") return null;
    const cut = path.lastIndexOf("/");
    return (cut <= 0 ? "/" : path.slice(0, cut)) as LocalPath;
  }
  if (/^[A-Za-z]:\\$/.test(path)) return null;
  const cut = path.lastIndexOf("\\");
  if (cut < 0) return null;
  if (path.startsWith("\\\\")) {
    // \\server\share is a root; above \\server\share\a is \\server\share.
    const parts = path.slice(2).split("\\");
    if (parts.length <= 2) return null;
    return path.slice(0, cut) as LocalPath;
  }
  const parent = path.slice(0, cut);
  return (/^[A-Za-z]:$/.test(parent) ? `${parent}\\` : parent) as LocalPath;
}

/** The last segment of a path, for a label. */
export function lastSegment(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, "");
  const cut = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return cut < 0 ? trimmed : trimmed.slice(cut + 1);
}

/** The folder part and the name of a dropped path (a file or folder dragged in from the system).
 *  Null when it is not an absolute local path with a plain name. */
export function splitLocalPath(path: string): { dir: LocalPath; name: string } | null {
  const full = asLocalPath(path);
  if (full === null) return null;
  const dir = localParent(full);
  const name = lastSegment(full);
  if (dir === null || !isPlainName(name)) return null;
  return { dir, name };
}

/** A remote folder plus one entry name, for a label. Null for a name that is not plain. */
export function remoteChild(dir: RemotePath, name: string): RemotePath | null {
  if (!isPlainName(name)) return null;
  return (dir === "/" ? `/${name}` : `${dir}/${name}`) as RemotePath;
}

/** The argument of the `ls` that lists the folder above `path`, or null at the root. A lexical
 *  step; the machine resolves it, and its answer is the path the panel then holds. */
export function remoteParentArg(path: RemotePath): string | null {
  if (path === "/") return null;
  const key = posixCwdKey(`${path}/..`);
  return key === "" ? null : key;
}

/** What to ask the machine for a typed remote folder: an absolute or `~` path as typed, a
 *  relative one below the current folder (or the home folder when there is none yet). Null when
 *  the text cannot be asked about. */
export function typedRemoteArg(typed: string, current: RemotePath | null): string | null {
  const t = typed.trim();
  if (t === "" || t.length > MAX_PATH_CHARS || CONTROL.test(t)) return null;
  const rooted = t.startsWith("/") || t === "~" || t.startsWith("~/");
  const joined = rooted ? t : `${current ?? "~"}/${t}`;
  const key = posixCwdKey(joined);
  return key === "" ? null : key;
}

/** What to open for a typed local folder: an absolute path as typed, or a relative one below
 *  the current folder. Null when it is neither. */
export function typedLocalPath(typed: string, current: LocalPath | null): LocalPath | null {
  const t = typed.trim();
  const absolute = asLocalPath(t);
  if (absolute !== null) return absolute;
  if (current === null || t === "" || /^[A-Za-z]:/.test(t) || t.startsWith("/") || t.startsWith("\\")) return null;
  let at: LocalPath | null = current;
  for (const seg of t.split(/[\\/]+/)) {
    if (seg === "" || seg === ".") continue;
    if (seg === "..") {
      at = at === null ? null : (localParent(at) ?? at);
      continue;
    }
    at = at === null ? null : localJoin(at, seg);
  }
  return at;
}

// ---------------------------------------------------------------------------
// The two folders to start in
// ---------------------------------------------------------------------------

/** What the first remote listing asks for: the folder the pane is in, else the home folder. The
 *  machine resolves it. */
export function remoteStartArg(paneRemoteCwd: string | null): string {
  return paneRemoteCwd !== null && paneRemoteCwd.trim() !== "" ? paneRemoteCwd : "~";
}

/** The local folder to start in: the last one used for this machine in this session, else the
 *  home folder of this PC. Null when neither is known. */
export function localStartPath(lastForMachine: LocalPath | null, home: string | null): LocalPath | null {
  if (lastForMachine !== null) return lastForMachine;
  return home === null ? null : asLocalPath(home);
}

// ---------------------------------------------------------------------------
// Entries
// ---------------------------------------------------------------------------

export type EntryKind = RemoteFileKind;

/** One row of either panel. */
export interface PanelEntry {
  name: string;
  kind: EntryKind;
  size: number;
  /** ms since the epoch; 0 when not known. */
  modifiedMs: number;
  hidden: boolean;
}

/** An entry of a local folder, as `fm_list` returns it. A link is never followed. */
export function fromLocal(e: FmEntry): PanelEntry {
  const kind: EntryKind = e.is_symlink ? "link" : e.is_dir ? "dir" : "file";
  return { name: e.name, kind, size: kind === "file" ? e.size : 0, modifiedMs: e.modified_ms, hidden: e.is_hidden };
}

/** An entry of a remote folder. Hidden is the leading dot. */
export function fromRemote(r: RemoteFileRow): PanelEntry {
  return {
    name: r.name,
    kind: r.kind,
    size: r.kind === "file" ? r.size : 0,
    modifiedMs: r.modifiedMs,
    hidden: r.name.startsWith("."),
  };
}

/** Whether a copy moves this entry. A link or a special file is not copied. */
export function isTransferable(e: PanelEntry): boolean {
  return e.kind === "file" || e.kind === "dir";
}

/** The rows to show: hidden entries dropped unless asked for, folders first, then by name in
 *  natural order, then by exact name so the order is total and stable. Never changes `entries`. */
export function visibleRows(entries: readonly PanelEntry[], showHidden: boolean): PanelEntry[] {
  return entries
    .filter((e) => showHidden || !e.hidden)
    .sort((a, b) => {
      const aDir = a.kind === "dir";
      const bDir = b.kind === "dir";
      if (aDir !== bDir) return aDir ? -1 : 1;
      const byName = a.name.localeCompare(b.name, undefined, { sensitivity: "base", numeric: true });
      if (byName !== 0) return byName;
      return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
    });
}

const UNITS = ["B", "KB", "MB", "GB", "TB"];

/** A size for a row or a job: `0 B`, `812 B`, `1.5 KB`, `12 MB`. */
export function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n < 0) return "—";
  let v = n;
  let u = 0;
  while (v >= 1024 && u < UNITS.length - 1) {
    v /= 1024;
    u++;
  }
  const text = u === 0 || v >= 100 ? String(Math.round(v)) : v.toFixed(1).replace(/\.0$/, "");
  return `${text} ${UNITS[u]}`;
}

/** A modification time for a row, in the viewer's own time zone: `2026-12-12 10:05`. A zero
 *  is "not known" and shows as a dash, never as 1970. */
export function formatModified(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "—";
  const d = new Date(ms);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

// ---------------------------------------------------------------------------
// Selection
// ---------------------------------------------------------------------------

export interface SelectionState {
  selected: ReadonlySet<string>;
  /** The row a shift-click extends from. */
  anchor: string | null;
}

export const EMPTY_SELECTION: SelectionState = { selected: new Set<string>(), anchor: null };

export interface ClickMods {
  ctrl: boolean;
  shift: boolean;
}

/** The selection after a click on `name`, with `order` the names as the rows are shown. A plain
 *  click selects that row only. Ctrl toggles it. Shift selects the run from the anchor, and
 *  Ctrl+Shift adds that run to what is selected. A click on a name not in `order` changes nothing. */
export function applyClick(
  state: SelectionState,
  order: readonly string[],
  name: string,
  mods: ClickMods
): SelectionState {
  const at = order.indexOf(name);
  if (at < 0) return state;
  if (mods.shift) {
    const anchorAt = state.anchor === null ? -1 : order.indexOf(state.anchor);
    const from = anchorAt < 0 ? at : anchorAt;
    const run = order.slice(Math.min(from, at), Math.max(from, at) + 1);
    const selected = new Set<string>(mods.ctrl ? state.selected : []);
    for (const n of run) selected.add(n);
    return { selected, anchor: anchorAt < 0 ? name : state.anchor };
  }
  if (mods.ctrl) {
    const selected = new Set<string>(state.selected);
    if (selected.has(name)) selected.delete(name);
    else selected.add(name);
    return { selected, anchor: name };
  }
  return { selected: new Set<string>([name]), anchor: name };
}

/** Every shown row selected. */
export function selectAll(order: readonly string[]): SelectionState {
  return { selected: new Set<string>(order), anchor: order.length > 0 ? order[0] : null };
}

/** The selection after the listing changed: only names that are still there stay selected. */
export function pruneSelection(state: SelectionState, order: readonly string[]): SelectionState {
  const present = new Set(order);
  const selected = new Set<string>();
  for (const n of state.selected) if (present.has(n)) selected.add(n);
  const anchor = state.anchor !== null && present.has(state.anchor) ? state.anchor : null;
  return { selected, anchor };
}

// ---------------------------------------------------------------------------
// What a copy moves, and what it would replace
// ---------------------------------------------------------------------------

export type Direction = "upload" | "download";

export interface TransferPlan {
  direction: Direction;
  /** The selected entries that can be copied, in the order of the listing. */
  names: string[];
  /** Names that exist at the destination as the same kind: replaced, or merged for a folder. */
  conflicts: string[];
  /** Names that exist at the destination as the OTHER kind (a file where a folder is): never
   *  replaced, left out. */
  blocked: string[];
  /** Selected names that are links or special files: not copied. */
  untransferable: string[];
}

/** What copying the selected names of `source` into the folder listed in `dest` would do. A
 *  local folder compares names without regard to case (Windows), a remote one with it. */
export function planTransfer(
  direction: Direction,
  selected: ReadonlySet<string>,
  source: readonly PanelEntry[],
  dest: readonly PanelEntry[]
): TransferPlan {
  const caseBlind = direction === "download";
  const key = (n: string) => (caseBlind ? n.toLowerCase() : n);
  const existing = new Map<string, PanelEntry>();
  for (const e of dest) existing.set(key(e.name), e);
  const plan: TransferPlan = { direction, names: [], conflicts: [], blocked: [], untransferable: [] };
  for (const e of source) {
    if (!selected.has(e.name)) continue;
    if (!isTransferable(e)) {
      plan.untransferable.push(e.name);
      continue;
    }
    plan.names.push(e.name);
    const there = existing.get(key(e.name));
    if (there === undefined) continue;
    if ((there.kind === "dir") === (e.kind === "dir")) plan.conflicts.push(e.name);
    else plan.blocked.push(e.name);
  }
  return plan;
}

export type ConflictChoice = "replace" | "skip";

/** The names to send once the human chose. Blocked names are never sent. */
export function namesToSend(plan: TransferPlan, choice: ConflictChoice): string[] {
  const blocked = new Set(plan.blocked);
  const conflicts = new Set(plan.conflicts);
  return plan.names.filter((n) => !blocked.has(n) && (choice === "replace" || !conflicts.has(n)));
}

/** The question of the one confirmation, or null when nothing would be replaced. */
export function conflictQuestion(plan: TransferPlan, source: readonly PanelEntry[]): { question: string; hint: string | null } | null {
  const n = plan.conflicts.length;
  if (n === 0) return null;
  const kinds = new Map(source.map((e) => [e.name, e.kind] as const));
  const folders = plan.conflicts.filter((c) => kinds.get(c) === "dir").length;
  const noun = folders === n ? "folder" : folders === 0 ? "file" : "item";
  return {
    question: `Replace ${n} existing ${noun}${n === 1 ? "" : "s"}?`,
    hint: folders > 0 ? "A folder of the same name is merged: its files of the same name are replaced." : null,
  };
}

/** One sentence about what a plan leaves out, or null. */
export function planNote(plan: TransferPlan): string | null {
  const parts: string[] = [];
  if (plan.untransferable.length > 0) parts.push(`${plan.untransferable.length} link or special file(s) are not copied`);
  if (plan.blocked.length > 0) parts.push(`${plan.blocked.length} name(s) exist as the other kind and are left out`);
  return parts.length === 0 ? null : `${parts.join("; ")}.`;
}

/** The item count of a plan, for a job label: `report.txt`, or `3 items`. */
export function itemsLabel(names: readonly string[]): string {
  if (names.length === 1) return names[0];
  return `${names.length} items`;
}

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

/** The progress event of the backend (`XferEvent` in `remotexfer.rs`). */
export interface XferEventLike {
  id: number;
  file: string;
  bytesDone: number;
  bytesTotal: number;
  filesDone: number;
  filesTotal: number;
  done: boolean;
  error?: string;
  cancelled: boolean;
  note?: string;
}

export type JobKind = Direction | "mkdir";
export type JobState = "running" | "cancelling" | "done" | "error" | "cancelled";

export interface Job {
  id: number;
  kind: JobKind;
  /** What the human reads: `report.txt to /srv/in`. */
  label: string;
  /** The folder the job changes; its panel is listed again when the job ends. */
  destination: string;
  file: string;
  bytesDone: number;
  bytesTotal: number;
  filesDone: number;
  filesTotal: number;
  state: JobState;
  error?: string;
  note?: string;
}

export function newJob(id: number, kind: JobKind, label: string, destination: string): Job {
  return { id, kind, label, destination, file: "", bytesDone: 0, bytesTotal: 0, filesDone: 0, filesTotal: 0, state: "running" };
}

/** Whether the job is still moving. */
export function isActive(job: Job): boolean {
  return job.state === "running" || job.state === "cancelling";
}

/** The job after an event. An event for another job, or for a job that ended, changes nothing.
 *  Progress never goes back. On an error or a cancel the job keeps the last progress it showed
 *  (the backend's counts on that event are zero). */
export function applyXferEvent(job: Job, ev: XferEventLike): Job {
  if (ev.id !== job.id || !isActive(job)) return job;
  if (!ev.done) {
    return {
      ...job,
      file: ev.file,
      bytesDone: Math.max(job.bytesDone, ev.bytesDone),
      bytesTotal: Math.max(job.bytesTotal, ev.bytesTotal),
      filesDone: Math.max(job.filesDone, ev.filesDone),
      filesTotal: Math.max(job.filesTotal, ev.filesTotal),
    };
  }
  const note = ev.note ?? job.note;
  if (ev.error !== undefined) return { ...job, state: "error", error: ev.error, note };
  if (ev.cancelled) return { ...job, state: "cancelled", note };
  return {
    ...job,
    state: "done",
    file: "",
    bytesDone: ev.bytesTotal,
    bytesTotal: ev.bytesTotal,
    filesDone: ev.filesTotal,
    filesTotal: ev.filesTotal,
    note,
  };
}

/** The bar's fill from 0 to 1, or null when nothing is known yet (a bar that waits). */
export function progressFraction(job: Job): number | null {
  if (job.state === "done") return 1;
  if (job.bytesTotal > 0) return Math.min(1, job.bytesDone / job.bytesTotal);
  if (job.filesTotal > 0) return Math.min(1, job.filesDone / job.filesTotal);
  return null;
}

/** The line under a job's label: where it is, or how it ended. */
export function jobStatusText(job: Job): string {
  switch (job.state) {
    case "error":
      return job.error ?? "Failed.";
    case "cancelled":
      return "Cancelled.";
    case "cancelling":
      return "Cancelling…";
    case "done":
      return job.filesTotal > 0 ? `Done: ${job.filesTotal} file(s), ${formatBytes(job.bytesTotal)}.` : "Done.";
    case "running": {
      const counts =
        job.bytesTotal > 0
          ? `${formatBytes(job.bytesDone)} of ${formatBytes(job.bytesTotal)}${job.filesTotal > 1 ? ` · ${job.filesDone} of ${job.filesTotal} files` : ""}`
          : "";
      const where = job.file !== "" ? job.file : "Starting…";
      return counts === "" ? where : `${where} — ${counts}`;
    }
  }
}

/** How many ended jobs the strip keeps. The oldest go first; a running job never goes. */
export const KEEP_ENDED_JOBS = 12;

/** The jobs to keep: every active one, and the newest `KEEP_ENDED_JOBS` ended ones. Order kept. */
export function pruneJobs(jobs: readonly Job[]): Job[] {
  const ended = jobs.filter((j) => !isActive(j));
  const drop = new Set(ended.slice(0, Math.max(0, ended.length - KEEP_ENDED_JOBS)).map((j) => j.id));
  return jobs.filter((j) => !drop.has(j.id));
}

// ---------------------------------------------------------------------------
// What the panels say
// ---------------------------------------------------------------------------

/** The line a panel shows when a remote read did not answer. The reasons are the hub's
 *  (`ProbeRead`). None of them asks for a password: the view cannot. */
export function remoteFailureText(reason: string): string {
  switch (reason) {
    case "unavailable":
      return "This machine needs a password or an unlocked key, which file transfer cannot ask for. Connect once in a terminal pane, or load the key into your agent.";
    case "no-host":
      return "This machine has no address to use right now. Start it, then try again.";
    case "timed-out":
      return "The machine did not answer in time.";
    case "not-held":
      return "The machine is not connected yet. Try again.";
    case "refused":
      return "That folder name cannot be asked for.";
    default:
      return "The machine could not be read.";
  }
}

/** The line a local panel shows when a folder could not be read. `code` is the file manager's
 *  machine-readable prefix (`fmErrorCode`). */
export function localFailureText(code: string): string {
  switch (code) {
    case "not-found":
    case "not-dir":
      return "That folder is not available.";
    case "invalid-path":
    case "invalid-name":
      return "That is not a folder path on this PC.";
    default:
      return "This folder cannot be read.";
  }
}

/** The line under a panel's list for a listing. */
export function listingStatus(shown: number, hiddenCount: number, capped: boolean, maxEntries: number): string {
  const base = `${shown} item${shown === 1 ? "" : "s"}${hiddenCount > 0 ? `, ${hiddenCount} hidden` : ""}`;
  return capped ? `${base}. Only the first ${maxEntries} entries are listed: the folder holds more.` : base;
}
