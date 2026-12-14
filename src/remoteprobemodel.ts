// Remote reads (#3953, step 4 of #3949): the pure half. DOM-free and I/O-free, so
// `node --test` drives it. The runtime that calls the backend is `remoteprobe.ts`.
//
// A remote agent pane runs on another computer, so the app cannot read that machine's
// folders, branch or session files from its own disk. The backend keeps one background
// ssh session per machine and answers four reads (`remoteprobe.rs`). This module holds
// what the frontend decides: how a reply is parsed, how a remote path is written, which
// folders to suggest, and when a branch read is due.
//
// EVERYTHING HERE IS A REMOTE PATH. A path from this module is a POSIX path on another
// machine. It must never reach local-path code (`cwdRaw`, `dirInfo`, `setGitWatch`, the
// file APIs). That is why the pane keeps it in its own field (`Pane.remoteCwd`) and why
// the normaliser below is not `normalizeOscPath`, which knows Windows drives.

/** What `remote_probe_open` answers. Mirrors the Rust enum (`ProbeOpenResult`). */
export type ProbeOpenResult =
  | { kind: "ready"; reused: boolean }
  | { kind: "unavailable"; stderrTail: string }
  | { kind: "timedOut" }
  | { kind: "noSsh" }
  | { kind: "refused"; detail: string }
  | { kind: "failed"; detail: string };

/** What `remote_probe_request` answers. Mirrors the Rust enum (`ProbeReply`). */
export type ProbeReply =
  | { kind: "ok"; code: number; lines: string[]; truncated: boolean }
  | { kind: "notOpen" }
  | { kind: "dead" }
  | { kind: "timedOut" }
  | { kind: "refused"; detail: string };

/** Whether an ssh failure may pass by itself: a network that is down, a host that does not
 *  resolve or refuses the port. Anything else (an authentication or host-key refusal, an
 *  unknown reason) is treated as one only a human can change, and is never retried on a
 *  timer: repeated failed logins can get the human's own address banned. */
export function openFailureIsTransient(stderrTail: string): boolean {
  return /timed out|no route to host|connection refused|network is unreachable|could not resolve|name or service not known|temporary failure in name resolution/i.test(
    stderrTail
  );
}

/** The ops the backend allows. */
export type ProbeOp = "now" | "ls-dirs" | "git-branch" | "sessions" | "ls";

/** A control character: refused in a name or a path that came back from a machine. */
const CONTROL = /[\u0000-\u001f\u007f]/;

// ---------------------------------------------------------------------------
// Parsing a reply. A reply is foreign text: every field is checked.
// ---------------------------------------------------------------------------

/** The far clock in whole seconds from a `now` reply, or null. */
export function parseNow(lines: readonly string[]): number | null {
  const first = lines.find((l) => l.trim() !== "");
  if (first === undefined || !/^\d{9,12}$/.test(first.trim())) return null;
  return Number(first.trim());
}

/** The most subfolders the browser keeps (the far loop already stops at 500). */
export const MAX_DIRS = 500;

export interface DirListing {
  /** The folder the machine resolved the request to (its own `pwd -P`), or null. */
  path: string | null;
  /** Visible subfolder names, in the order the machine gave them. */
  dirs: string[];
}

/** `P<folder>` then `D<name>` per subfolder. A name with a control character, a `/`,
 *  or nothing in it is dropped: it cannot be a folder name, and it would put a break
 *  or a second path into the field it is suggested for. */
export function parseLsDirs(lines: readonly string[]): DirListing {
  let path: string | null = null;
  const dirs: string[] = [];
  for (const line of lines) {
    if (line.startsWith("P") && path === null) {
      const p = line.slice(1);
      if (p.startsWith("/") && !CONTROL.test(p)) path = p;
    } else if (line.startsWith("D") && dirs.length < MAX_DIRS) {
      const name = line.slice(1);
      if (name !== "" && !name.includes("/") && !CONTROL.test(name)) dirs.push(name);
    }
  }
  return { path, dirs };
}

/** The most entries one `ls` reply carries (`LS_MAX_ENTRIES` in `remoteprobe.rs`). The far loop
 *  prints one more, so a folder of exactly this many is not read as cut. */
export const MAX_LS_ENTRIES = 1000;

/** What a machine says an entry is. `other` is a socket, a device, a pipe. */
export type RemoteFileKind = "file" | "dir" | "link" | "other";

/** One entry of a remote folder. */
export interface RemoteFileRow {
  name: string;
  kind: RemoteFileKind;
  /** Bytes; 0 for a folder's own size (it says nothing). */
  size: number;
  /** Modification time in ms (the machine's clock); 0 when not given. */
  modifiedMs: number;
}

export interface RemoteListing {
  /** The folder the machine resolved the request to (its own `pwd -P`), or null: the folder
   *  does not exist, is not a folder, or cannot be entered. */
  path: string | null;
  rows: RemoteFileRow[];
  /** More than `MAX_LS_ENTRIES` entries exist; only the first are in `rows`. */
  capped: boolean;
}

const LS_KIND: Record<string, RemoteFileKind> = { f: "file", d: "dir", l: "link" };

/** `P<folder>` then `E TAB type TAB size TAB mtime TAB name` per entry. A reply is foreign text,
 *  so a row with a bad size or time, an empty name, a name with a `/` or a control character
 *  (a tab in a name splits the row), or the names `.` and `..` is dropped: it cannot be an
 *  entry of the folder, and it would put a second path into whatever the name is used for. */
export function parseLs(lines: readonly string[]): RemoteListing {
  let path: string | null = null;
  const rows: RemoteFileRow[] = [];
  let capped = false;
  for (const line of lines) {
    if (line.startsWith("P") && path === null && rows.length === 0) {
      const p = line.slice(1);
      if (p.startsWith("/") && p.length <= MAX_QUERY_CHARS * 2 && !CONTROL.test(p)) path = p;
      continue;
    }
    if (!line.startsWith("E\t")) continue;
    const [, type, size, mtime, ...rest] = line.split("\t");
    const name = rest.join("\t");
    if (type === undefined || size === undefined || mtime === undefined) continue;
    if (!/^\d{1,15}$/.test(size) || !/^\d{1,13}(\.\d+)?$/.test(mtime)) continue;
    if (name === "" || name === "." || name === ".." || name.includes("/") || CONTROL.test(name)) continue;
    if (rows.length >= MAX_LS_ENTRIES) {
      capped = true;
      continue;
    }
    rows.push({
      name,
      kind: LS_KIND[type] ?? "other",
      size: Number(size),
      modifiedMs: Math.floor(Number(mtime)) * 1000,
    });
  }
  return { path, rows, capped };
}

export type BranchRead = { kind: "branch"; name: string } | { kind: "detached"; hash: string };

/** `B<branch>` or `H<short hash>`; null for an empty reply (no repository, or no git). */
export function parseBranch(lines: readonly string[]): BranchRead | null {
  for (const line of lines) {
    if (line.startsWith("B")) {
      const name = line.slice(1).trim();
      if (name !== "" && name.length <= 255 && !CONTROL.test(name)) return { kind: "branch", name };
    } else if (line.startsWith("H")) {
      const hash = line.slice(1).trim();
      if (/^[0-9a-f]{4,64}$/i.test(hash)) return { kind: "detached", hash };
    }
  }
  return null;
}

/** The chip's text and tooltip for a branch read. */
export function branchChip(read: BranchRead | null): { label: string | null; tip: string | null } {
  if (read === null) return { label: null, tip: null };
  if (read.kind === "branch") return { label: read.name, tip: `${read.name} (on the remote machine)` };
  return { label: `(${read.hash})`, tip: `Detached at ${read.hash} (on the remote machine)` };
}

/** One session file a machine reports. */
export interface RemoteSessionRow {
  id: string;
  /** The file's modification time on the MACHINE'S clock, in ms (whole seconds). Any session
   *  still being written has a fresh one, so it says nothing about when the session began. */
  modifiedMs: number;
  /** When the session STARTED, on the machine's clock, in ms. Null when the file says none or
   *  not in a form with a time zone. A row with no start is never adopted. */
  startMs: number | null;
  /** The folder the session ran in, as the CLI recorded it. Empty when unknown. */
  cwd: string;
}

/** A session id as the machine's loop emits it: hex digits and dashes. The same check
 *  guards an id on its way back INTO a command line (`remotesessions.ts`). */
export const REMOTE_ID_RE = /^[0-9a-fA-F][0-9a-fA-F-]{7,63}$/;

/** An ISO time with an explicit zone. One without would be read in THIS PC's zone. */
const ISO_WITH_ZONE = /^\d{4}-\d\d-\d\dT\d\d:\d\d(:\d\d(\.\d+)?)?(Z|[+-]\d\d:?\d\d)$/;

/** The start time of a row as ms, or null. */
export function parseStart(text: string): number | null {
  const t = text.trim();
  if (!ISO_WITH_ZONE.test(t)) return null;
  const ms = Date.parse(t);
  return Number.isFinite(ms) ? ms : null;
}

/** `S<TAB>id<TAB>mtime<TAB>start<TAB>cwd` rows. A row with a bad id, a bad time or a control
 *  character in its folder is dropped. */
export function parseSessions(lines: readonly string[]): RemoteSessionRow[] {
  const rows: RemoteSessionRow[] = [];
  for (const line of lines) {
    if (!line.startsWith("S\t")) continue;
    const [, id, mtime, start, ...rest] = line.split("\t");
    const cwd = rest.join("\t");
    if (id === undefined || !REMOTE_ID_RE.test(id)) continue;
    if (mtime === undefined || !/^\d{9,12}$/.test(mtime)) continue;
    if (CONTROL.test(cwd.replace(/\t/g, " "))) continue;
    rows.push({ id, modifiedMs: Number(mtime) * 1000, startMs: parseStart(start ?? ""), cwd });
  }
  return rows;
}

// ---------------------------------------------------------------------------
// A remote (POSIX) path
// ---------------------------------------------------------------------------

/** A POSIX folder as a comparison key: `//` collapsed, `.` and `..` resolved, no
 *  trailing slash, CASE KEPT. Empty for what is not a folder name. A `~` form is
 *  returned as it is (only the machine knows its home), and a relative path is not
 *  turned into an absolute one. Used to compare two folders on the SAME machine, and
 *  handed to `planSessionAdoption` as its `normalize`. */
export function posixCwdKey(path: string): string {
  const p = path.trim();
  if (p === "" || CONTROL.test(p)) return "";
  const home = p === "~" || p.startsWith("~/");
  const absolute = p.startsWith("/");
  const out: string[] = [];
  for (const seg of (home ? p.slice(1) : p).split("/")) {
    if (seg === "" || seg === ".") continue;
    if (seg === "..") {
      if (out.length > 0 && out[out.length - 1] !== "..") out.pop();
      else if (!absolute && !home) out.push("..");
      continue;
    }
    out.push(seg);
  }
  const body = out.join("/");
  if (home) return body === "" ? "~" : `~/${body}`;
  if (absolute) return `/${body}`;
  return body;
}

/** The folder an OSC 7 report names, for a pane on a POSIX remote. The payload is a raw
 *  path or a `file://host/path` URL. Null when it is not an absolute POSIX path. A
 *  Windows drive path is refused on purpose: this is not `normalizeOscPath`. */
export function posixOscCwd(payload: string): string | null {
  let raw = payload.trim();
  if (/^file:\/\//i.test(raw)) {
    const rest = raw.slice(7);
    const slash = rest.indexOf("/");
    if (slash < 0) return null;
    raw = rest.slice(slash);
    try {
      raw = decodeURIComponent(raw);
    } catch {
      return null;
    }
  }
  if (!raw.startsWith("/")) return null;
  const key = posixCwdKey(raw);
  return key === "" ? null : key;
}

/** The folder a launch started in, as the pane's remote folder. No folder, or a blank
 *  one, is where ssh lands, which is the home folder (`~`). A relative folder is read from
 *  there. */
export function remoteCwdSeed(folder: string | null | undefined): string | null {
  const t = (folder ?? "").trim();
  if (t === "") return "~";
  const key = posixCwdKey(t.startsWith("/") || t.startsWith("~") ? t : `~/${t}`);
  return key === "" ? null : key;
}

// ---------------------------------------------------------------------------
// The folder browser
// ---------------------------------------------------------------------------

export interface FolderQuery {
  /** What to send as the `ls-dirs` argument: the folder whose children to list. */
  parentArg: string;
  /** What goes before a name to make a suggestion. */
  prefix: string;
  /** What the human has typed of the name. Suggestions start with it. */
  fragment: string;
}

/** The longest path the browser asks about. The backend refuses more than 1,024 bytes. */
export const MAX_QUERY_CHARS = 512;

/** What to ask for a typed folder. A blank field and a bare `~` list the home folder.
 *  A relative text is read from home. Null when the text cannot be asked about (a
 *  control character, too long). */
export function planFolderQuery(typed: string): FolderQuery | null {
  if (typed.length > MAX_QUERY_CHARS || CONTROL.test(typed)) return null;
  const t = typed.replace(/^\s+/, "");
  if (t === "" || t === "~") return { parentArg: "~", prefix: "~/", fragment: "" };
  const rooted = t.startsWith("/") || t.startsWith("~/") ? t : `~/${t}`;
  const cut = rooted.lastIndexOf("/");
  const prefix = rooted.slice(0, cut + 1);
  return { parentArg: prefix, prefix, fragment: rooted.slice(cut + 1) };
}

/** How many suggestions the list shows. */
export const MAX_SUGGESTIONS = 12;

/** The suggestions for a listing: the names that start with what was typed, each as a
 *  folder path with a trailing slash so the next Tab or click goes one level deeper. */
export function folderSuggestions(query: FolderQuery, dirs: readonly string[]): string[] {
  const out: string[] = [];
  for (const name of dirs) {
    if (!name.startsWith(query.fragment)) continue;
    // A typed fragment that is a dot-name wants hidden folders; the loop lists none.
    out.push(`${query.prefix}${name}/`);
    if (out.length >= MAX_SUGGESTIONS) break;
  }
  return out;
}

/** The newest answer wins: a slow reply to an old keystroke must not repaint over a
 *  newer one. `begin` returns this request's number. */
export class LatestOnly {
  private latest = 0;
  begin(): number {
    return ++this.latest;
  }
  isCurrent(n: number): boolean {
    return n === this.latest;
  }
  /** Make every request in flight stale (the list was closed). */
  cancel(): void {
    this.latest++;
  }
}

/** A short-lived copy of recent listings, so typing within one parent folder asks the
 *  machine once and filters here. Keyed by machine and parent. */
export class ListingCache {
  private readonly entries = new Map<string, { at: number; dirs: string[] }>();
  // Explicit fields, not constructor parameter properties: `node --test` strips types and
  // does not compile that syntax.
  private readonly ttlMs: number;
  private readonly maxEntries: number;
  constructor(ttlMs: number, maxEntries = 32) {
    this.ttlMs = ttlMs;
    this.maxEntries = maxEntries;
  }

  get(machine: string, parent: string, now: number): string[] | null {
    const key = `${machine}\u0000${parent}`;
    const e = this.entries.get(key);
    if (!e) return null;
    if (now - e.at > this.ttlMs) {
      this.entries.delete(key);
      return null;
    }
    return e.dirs;
  }

  set(machine: string, parent: string, now: number, dirs: string[]): void {
    this.entries.set(`${machine}\u0000${parent}`, { at: now, dirs });
    while (this.entries.size > this.maxEntries) {
      const oldest = this.entries.keys().next().value;
      if (oldest === undefined) break;
      this.entries.delete(oldest);
    }
  }

  clear(): void {
    this.entries.clear();
  }
}

/** A debounce with its timers injected. `schedule` replaces any call still waiting. */
export class Debounce {
  private handle: unknown = null;
  private readonly set: (fn: () => void, ms: number) => unknown;
  private readonly clear: (h: unknown) => void;
  private readonly ms: number;
  constructor(set: (fn: () => void, ms: number) => unknown, clear: (h: unknown) => void, ms: number) {
    this.set = set;
    this.clear = clear;
    this.ms = ms;
  }
  schedule(fn: () => void): void {
    this.cancel();
    this.handle = this.set(() => {
      this.handle = null;
      fn();
    }, this.ms);
  }
  cancel(): void {
    if (this.handle !== null) this.clear(this.handle);
    this.handle = null;
  }
  get pending(): boolean {
    return this.handle !== null;
  }
}

// ---------------------------------------------------------------------------
// The branch updater
// ---------------------------------------------------------------------------

/** What the last branch read of one pane was. */
export interface BranchMemo {
  at: number;
  cwd: string;
}

/** The throttle: a folder change is read at once (at most once per `minGapMs`), and the
 *  same folder is read again after `intervalMs`, which is how a `git checkout` shows. */
export function branchProbeDue(
  memo: BranchMemo | undefined,
  cwd: string,
  now: number,
  intervalMs: number,
  minGapMs: number
): boolean {
  if (memo === undefined) return true;
  const age = now - memo.at;
  if (age < minGapMs) return false;
  return memo.cwd !== cwd || age >= intervalMs;
}
