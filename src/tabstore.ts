// Pure encode/decode + validation for the persisted tab set (#63), split out so
// the round-trip and the corrupt-input fail-safe are unit-testable under
// `node --test` (CLAUDE.md: pure logic here, DOM/IPC wiring validated by hand).
//
// tabstore.ts is the SINGLE SOURCE of the tab schema. The bytes live in durable
// backend storage — an atomic, corrupt-quarantining tabs.json in AppData
// (src-tauri/src/uistate.rs), reached through the typed loadUiTabs/saveUiTabs
// wrappers in pty.ts (main.ts does the load→decode / snapshot→encode→save). The
// backend guarantees "valid JSON text or nothing"; decodeTabs below adds the
// SCHEMA-level guard, returning null for anything malformed so a hand-edited or
// partially-written blob degrades to a fresh tab instead of crashing boot.
//
// What persists: each tab's name, color, order and active index. From #194 the
// schema ALSO carries a per-tab
// pane LAYOUT tree, a top-level restore PREFERENCE, and a schemaVersion — the
// data layer for full session restore (docs/design/session-restore.md). The
// live panes/PTYs are still never captured; a persisted leaf records only what
// is needed to re-spawn or resume a pane (kind, cwd, command/argv, shell kind,
// agent session id). See panerestore.ts for the per-pane restore policy.
//
// MIGRATION CONTRACT: old files (schemaVersion absent, no per-tab layout) decode
// exactly as before — shells-only. Every #194 field is optional and additive, and
// a malformed layout node degrades that tab's whole layout to null (the tab then
// restores as one empty pane on the WELCOME surface — main.ts's empty-tab fill;
// nothing spawns until the human picks a kind) rather than throwing. `encodeTabs`
// accepts a pre-#194 snapshot object (no restorePref/schemaVersion/layout)
// unchanged, so main.ts's `tabs.snapshot()` needs no change to keep writing a
// valid blob.

import type { ShellKind } from "./panesetup";
import { isPlainHookKey } from "./agyhook.ts";
import { decodeSshRemote, type SshRemoteLaunch } from "./remoteagent.ts";
import { decodeKeepId } from "./tmuxkeep.ts";
import { baseName } from "./panename.ts";

/** Bump when the persisted shape changes in a way decode must branch on. v1 was
 *  the pre-#194 {tabs,activeIndex} blob; v2 adds layout + restorePref. */
export const SCHEMA_VERSION = 2;

/** Restore preference: first-run "ask" (show the splash, then remember the
 *  choice), or a remembered "restore" / "fresh". Consumed by restoredecision.ts. */
export type RestorePref = "ask" | "restore" | "fresh";

/** The kind of a persisted pane leaf.
 *
 *  "files" (#214), "editor" and "git" (#217) and "todo" (#3263) are the PTY-less
 *  CONTENT panes. None needs a new persisted field: the kind's root — the folder a
 *  tree/listing is rooted at, the repo a git view is pointed at — rides in the
 *  existing `cwd`, and the editor's open file rides in `file`. Decode is
 *  shape-driven, so old files (which simply never carry these leaves) are
 *  unaffected and SCHEMA_VERSION stays at 2.
 *
 *  "ssh" (#887 S4) is a pane whose process is a local ssh client. It DOES need one
 *  new field — `sshProfileId` — because unlike every kind above it, what the pane
 *  needs on the way back is not a path or a command line but the saved CONNECTION
 *  (see that field's own comment for why the argv is deliberately not what is
 *  replayed). Still additive and still shape-driven, so SCHEMA_VERSION stays at 2.
 *  The DOWNGRADE direction is the one that costs something: an older build's
 *  `decodePane` rejects the unknown kind, and `decodeLayout`'s whole-tree
 *  fail-safe then collapses THAT TAB's entire layout to one empty welcome pane (a
 *  docked ssh pane is the softer case — dropped individually). Recorded in
 *  docs/design/session-restore.md rather than softened: the alternative
 *  (persisting an ssh pane as some kind an old build recognizes) means an old
 *  build spawning the wrong process under the right title.
 *
 *  "orch" and "workflow" are LEGACY kinds: this build never writes them, and
 *  `decodePane` still accepts them. Orchestration panes and the workflow editor
 *  were removed, but a snapshot written by an earlier build can still hold one,
 *  and an unknown kind would collapse the whole tab to one welcome pane (the
 *  fail-safe above). `planPaneRestore` turns each into the welcome surface. */
export type PersistedPaneKind =
  | "terminal"
  | "agent"
  | "orch"
  | "files"
  | "editor"
  | "git"
  | "workflow"
  | "todo"
  | "ssh";

/** The kinds this build WRITES: every `PersistedPaneKind` but the two legacy
 *  ones it only reads. */
export type WrittenPaneKind = Exclude<PersistedPaneKind, "orch" | "workflow">;

/** The PTY-less content kinds, in one place — what `cwd` means for them is a ROOT,
 *  not a shell's directory. */
const CONTENT_KINDS: readonly PersistedPaneKind[] = [
  "files",
  "editor",
  "git",
  // #3263 S4. Additive like its three siblings, and `cwd` carries the workspace
  // ROOT exactly as it carries their root — so SCHEMA_VERSION stays at 2 and a
  // file written before this simply never holds a "todo" leaf.
  //
  // The DOWNGRADE direction costs what the "ssh" note below describes and no
  // more: an older build's `decodePane` does not know this kind, returns null,
  // and `decodeLayout`'s whole-tree fail-safe collapses that tab to one welcome
  // pane. That behaviour is UNCHANGED by this slice — `test/tabstore.test.ts`
  // pins both halves, that a "todo" leaf decodes here and that an unknown kind
  // from a newer build still degrades exactly as it always did.
  "todo",
];

/** One pane at a layout leaf, reduced to what restore needs. Never the live
 *  PTY/buffer — those are deliberately not captured (cost/#78 process-storm and
 *  the no-resize invariant; see the design note). */
export interface PersistedPane {
  paneKind: PersistedPaneKind;
  name: string;
  /** Directory to restore into — the pane's live cwd when captured; null = home.
   *  For a CONTENT kind ("files" #214, "editor"/"git" #217) this is instead the
   *  pane's ROOT (the folder browsed/edited, the repo viewed), and it is the one
   *  thing that pane needs; a null root there is unrestorable (the slot fails soft
   *  to the welcome form) rather than a decode failure. */
  cwd: string | null;
  /** Agent/command spawn line (kind "agent"); null for terminals. */
  command: string | null;
  /** Structured agent argv, if the pane was spawned with one (kind "agent"). */
  argv: string[] | null;
  /** Terminal shell kind (kind "terminal"); null when unknown / not a terminal. */
  shellKind: ShellKind | null;
  /** Recorded resumable session id — enables --resume into the prior context.
   *  Captured for kind "agent" and kind "ssh". Absent for terminals and
   *  best-effort CLIs. */
  sessionId: string | null;
  /** The file an EDITOR pane (#217) had open, root-relative — a PATH, never a buffer.
   *  A pane opened on a file is titled after it, so without this a restore would show a
   *  bare tree under a title naming a file it isn't showing. The content is re-read from
   *  disk; unsaved edits are deliberately NOT persisted (see docs/design/content-panes.md
   *  — the close guard's whole point is that the human was asked). Null for every
   *  other kind, and absent from any snapshot written before #217. */
  file: string | null;
  /** The saved SSH connection (`sshprofile.ts`'s `SshProfile.id`) an "ssh" pane
   *  (#887 S4) was launched from. Null for every other kind, and for any snapshot
   *  written before S4.
   *
   *  This — with `sessionId` — is the WHOLE restore record for an ssh pane, and
   *  the reconnect deliberately re-derives its command line from the profile
   *  rather than replaying a captured `argv`. Two reasons, both concrete:
   *
   *   1. The profile is the user's declaration and it is what they edit. S1 states
   *      the contract in `SshProfile.id`'s own comment — "a persisted pane records
   *      this id, not the profile's contents, so renaming or re-editing a profile
   *      keeps the panes that use it pointed at it". A pane that replayed a
   *      captured argv would silently keep connecting on last week's port.
   *   2. A captured argv could not be replayed as-is anyway. A claude remote
   *      command carries `--session-id <id>`, which CREATES that session; replaying
   *      it against a session the earlier run already created is an error, not a
   *      reconnect — and it cannot simply be rewritten from out here, because the
   *      whole remote command is ONE shell-quoted string inside that argv
   *      (sshcommand.ts), so rewriting it would mean re-parsing a quoting scheme
   *      that module exists to be the only implementation of.
   *
   *  So an "ssh" leaf persists `argv: null` (see `Pane.capture`), and reconnect
   *  runs profile + recorded session id back through the same S2/S3 builders a
   *  fresh launch uses (`sshReconnectArgv`). A profile deleted since is not
   *  guessed at: the dormant card says so and offers nothing. */
  sshProfileId: string | null;
  /** LEGACY: this agent pane was a LEAD (#2519) in the build that wrote the
   *  snapshot — it owned a lightweight orchestration group of its own. Lead panes
   *  no longer exist and this build never writes the flag; it is still READ, because
   *  a lead's command line carries the lead's identity (its MCP flags and its
   *  `--disallowedTools Agent` marker), which restore must shed so the pane comes
   *  back as the plain solo agent it now is (`stripSoloMcpFlags(cmd, lead)`).
   *  Absent or malformed reads as not a lead. */
  lead?: boolean;
  /** The human's WATCH on this pane (#3319) — "one of the panes I need to
   *  actively look at when I come back".
   *
   *  It is here, on the pane's own restore record, because that is the object
   *  whose lifetime the flag has to match: a watch must survive the pane's own
   *  respawn (the record is what a dormant placeholder re-emits) and an app
   *  restart (this record rides `tabs.json`), and it must die with the pane,
   *  because a mark on a pane that no longer exists is not a mark on anything.
   *  A separate keyed store — the `boardprefs.ts` shape — was the alternative
   *  and would have needed a key that outlives a pane, a new Rust command pair,
   *  and its own answer for "the pane this names is gone". None of that buys
   *  anything the human asked for.
   *
   *  Recorded on EVERY kind, unlike the per-kind launch fields around it: those
   *  describe how to bring a pane back and are meaningless on another kind,
   *  while this describes what the human decided about it, and they can decide
   *  it about any pane they can see.
   *
   *  Absent (every pre-#3319 snapshot) or malformed reads `false` — the same
   *  default-OFF polarity, and for the same reason: an unwatched pane is the state a human can always reach from, and
   *  a snapshot that invented a watch would put a violet bar on a pane nobody
   *  marked. No schema bump: the decoder's stated forward-compat rule is that
   *  an absent field reads as its pre-feature default. */
  watched: boolean;
  /** The PARENT session id this agent pane was FORKED from (#3318 F1), or null
   *  for every pane that was not — which is nearly all of them, and every
   *  snapshot written before F1.
   *
   *  Two jobs, and the second is the load-bearing one.
   *
   *  It is PROVENANCE: this pane's conversation began as a copy of that session
   *  at the moment of the fork, which is the one thing about it a later reader
   *  (or F2's roster row) cannot recover from the command line, because the
   *  command line is deliberately scrubbed of the fork.
   *
   *  And it is the GATE on that scrubbing. `--fork-session` is ONE-SHOT: it is
   *  consumed at the fork spawn and must never be replayed, or the pane re-forks
   *  on every restart and loses its own work each boot. `forkRecordCommand`
   *  (`panerestore.ts`) discharges it into the plain `--resume <child id>` line
   *  at capture time — but ONLY for a pane this field marks as loomux's own
   *  fork, so a HUMAN's typed `--fork-session` line is still never rewritten and
   *  `docs/design/session-id-learning.md` B3's exclusion continues to govern it
   *  unchanged. See that note's fork carve-out section and
   *  `docs/design/session-fork.md`.
   *
   *  Recorded on the AGENT kind: a fork is an agent pane whose command line is
   *  its own. */
  forkOf: string | null;
  /** The hook key the pane's last spawn was given (#3930), for an Antigravity pane
   *  only. The key names one record file the hook wrote, so a restore can read the
   *  conversation the pane was on before it resumes. Absent for every other pane
   *  and for every snapshot written before #3930. It is a plain name, and a key
   *  that is not one reads as absent. */
  agyHookKey?: string;
  /** What a Run on launch ran on the remote machine (#3951): the CLI, its flag
   *  words and the folder — enough to rebuild the same launch line on Reconnect,
   *  beside `sshProfileId`. Never a host field, and never the session id (that is
   *  `sessionId`). Absent for every pane that did not start from Run on and for
   *  every snapshot written before #3951; a value that is not a launch reads as
   *  absent (`decodeSshRemote`), and Reconnect then uses the profile's own CLI. */
  sshRemote?: SshRemoteLaunch;
  /** The kept tmux session an "ssh" pane runs in (#3980): `orx-` and 16 hex digits.
   *  Reconnect attaches to it, and closing the pane ends it. Absent for every other kind,
   *  for a launch that was not kept, and for every snapshot written before #3980; a value
   *  that is not an id reads as absent (`decodeKeepId`). */
  sshKeepId?: string;
}

/** A tab's pane layout: the split tree with PersistedPane leaves. Mirrors grid's
 *  `GridLayoutNode` but serializable (live `Pane` objects replaced by records).
 *  `weight` is the flex-grow the node held in its parent split. */
export type PersistedLayoutNode =
  | { kind: "leaf"; weight: number; pane: PersistedPane }
  | { kind: "split"; dir: "row" | "column"; weight: number; children: PersistedLayoutNode[] };

export interface PersistedTab {
  name: string;
  color: string | null;
  /** Pane layout tree (#194). Absent/null = an old file → restore falls back to one empty pane on the welcome surface (no process
   *  until the human picks a kind). */
  layout?: PersistedLayoutNode | null;
  /** Minimized (docked) panes (#194 P4). These live OUTSIDE the layout tree, so
   *  they're captured separately and restored back into the dock — otherwise a
   *  docked agent session would be silently dropped on restore. Absent/empty when
   *  the tab has no docked panes. */
  docked?: PersistedPane[];
}

export interface PersistedTabs {
  tabs: PersistedTab[];
  /** Index of the tab that was active, clamped into range on decode. */
  activeIndex: number;
  /** #194 restore preference; defaults to "ask" (first run, then remembered).
   *  Optional on input so a pre-#194 snapshot object still encodes. */
  restorePref?: RestorePref;
  /** Persisted schema version; encode always stamps SCHEMA_VERSION. Optional on
   *  input; absent on read means a pre-#194 (v1) file. */
  schemaVersion?: number;
}

/** Every kind `decodePane` accepts: the ones this build writes plus the two legacy
 *  kinds it only reads (see `PersistedPaneKind`). */
const PANE_KINDS: readonly PersistedPaneKind[] = [
  "terminal",
  "agent",
  "orch",
  "workflow",
  ...CONTENT_KINDS,
  "ssh",
];
/** Which kind a LIVE pane persists as — `Pane.liveKind`'s whole decision, as a
 *  pure function, so the one rule that decides what a pane comes back AS is
 *  testable without a DOM.
 *
 *  It is a precedence ladder and every rung is load-bearing:
 *
 *  1. **content** (files / editor / git / todo) — no process at all.
 *  2. **ssh** (#887 S4) outranks the rung below it because a FALLTHROUGH gets it
 *     silently wrong: an ssh pane launches an argv rather than a command
 *     string, so it would persist as a plain terminal and come back next boot
 *     as a local shell wearing the remote host's name.
 *  3. **agent** if something was launched, else a plain **terminal**. */
export function persistedKindFor(pane: {
  /** The content kind this pane IS, or null for a process pane. */
  readonly contentKind: WrittenPaneKind | null;
  readonly ssh: boolean;
  /** A command/argv was launched here (an agent), as opposed to a bare shell. */
  readonly launchedCommand: boolean;
}): WrittenPaneKind {
  if (pane.contentKind !== null) return pane.contentKind;
  if (pane.ssh) return "ssh";
  return pane.launchedCommand ? "agent" : "terminal";
}

const SHELL_KINDS: readonly ShellKind[] = ["powershell", "gitbash", "cmd"];
const RESTORE_PREFS: readonly RestorePref[] = ["ask", "restore", "fresh"];

function isShellKind(v: unknown): v is ShellKind {
  return typeof v === "string" && (SHELL_KINDS as readonly string[]).includes(v);
}
function isRestorePref(v: unknown): v is RestorePref {
  return typeof v === "string" && (RESTORE_PREFS as readonly string[]).includes(v);
}

export function encodeTabs(state: PersistedTabs): string {
  // Stamp the current version and default the preference so a pre-#194 snapshot
  // object (no restorePref/schemaVersion) still writes a valid v2 blob — this is
  // what lets main.ts keep calling encodeTabs(tabs.snapshot()) unchanged.
  return JSON.stringify({
    schemaVersion: SCHEMA_VERSION,
    restorePref: state.restorePref ?? "ask",
    activeIndex: state.activeIndex,
    tabs: state.tabs.map((t) => ({
      name: t.name,
      color: t.color,
      // Only serialize a layout when present; an absent one keeps old-file shape.
      ...(t.layout ? { layout: t.layout } : {}),
      // Same for docked panes: omit the key entirely when there are none.
      ...(t.docked && t.docked.length ? { docked: t.docked } : {}),
    })),
  });
}

/** The `sshRemote` key of a leaf, or nothing: only an ssh leaf has one. */
function sshRemoteField(kind: PersistedPaneKind, v: unknown): { sshRemote?: SshRemoteLaunch } {
  const remote = kind === "ssh" ? decodeSshRemote(v) : null;
  return remote ? { sshRemote: remote } : {};
}

/** The `sshKeepId` key of a leaf, or nothing: only an ssh leaf has one. */
function sshKeepIdField(kind: PersistedPaneKind, v: unknown): { sshKeepId?: string } {
  const id = kind === "ssh" ? decodeKeepId(v) : null;
  return id ? { sshKeepId: id } : {};
}

/** Validate one persisted pane leaf, returning null on any malformation so its
 *  whole layout tree degrades (see decodeLayout).
 *
 *  Fields an earlier build wrote and this one no longer has — a leaf's `role`,
 *  `groupId` and `embeds`, and a tab's `groupId`/`groupIds` — are tolerated and
 *  ignored: decode is shape-driven and reads only the keys it knows. */
function decodePane(v: unknown): PersistedPane | null {
  if (!v || typeof v !== "object") return null;
  const r = v as Record<string, unknown>;
  const kind = r.paneKind;
  if (!PANE_KINDS.includes(kind as PersistedPaneKind)) return null;
  if (typeof r.name !== "string" || !r.name.trim()) return null;
  const argvOk = Array.isArray(r.argv) && r.argv.every((a) => typeof a === "string");
  return {
    paneKind: kind as PersistedPaneKind,
    name: baseName(r.name), // an earlier build could save the exited mark in the name
    cwd: typeof r.cwd === "string" ? r.cwd : null,
    command: typeof r.command === "string" ? r.command : null,
    argv: argvOk ? (r.argv as string[]) : null,
    shellKind: isShellKind(r.shellKind) ? r.shellKind : null,
    sessionId: typeof r.sessionId === "string" ? r.sessionId : null,
    file: typeof r.file === "string" ? r.file : null,
    // #887 S4: absent (any pre-S4 snapshot, or any non-ssh leaf) or blank → null.
    // Blank is treated as absent: an id is looked up in a store, and "" matches no profile while reading as one.
    // An ssh leaf that lands here with null is not dropped — the pane comes back
    // as a dormant card that says it has no connection to reconnect to, which is
    // legible; failing the entry would take the whole tab's layout with it.
    sshProfileId: typeof r.sshProfileId === "string" && r.sshProfileId.trim() ? r.sshProfileId : null,
    // LEGACY (#2519): only an exact `true` is a lead, and only so restore can shed
    // the lead's identity from the command line. Nothing writes it any more.
    ...(r.lead === true ? { lead: true } : {}),
    // #3319: only an exact `true` is a watch — a hand-edited or truncated snapshot
    // must not mint marks the human never set, because a mark they did not put
    // there is one they have to find and clear by hand.
    watched: r.watched === true,
    // #3318 F1: absent (every pre-F1 snapshot, and every pane that is not a
    // fork) or blank -> null. Blank is treated as absent for `sshProfileId`'s
    // reason: a session id names something in a store, and "" names nothing
    // while reading as a value -- and here it would also arm the one-shot
    // rewrite on a pane nothing forked.
    forkOf: typeof r.forkOf === "string" && r.forkOf.trim() ? r.forkOf : null,
    // #3930: absent or not one plain name -> no key. The key names a file, so
    // it is checked here as well as on read.
    ...(typeof r.agyHookKey === "string" && isPlainHookKey(r.agyHookKey) ? { agyHookKey: r.agyHookKey } : {}),
    // #3951: only an ssh leaf carries one, and only an allowlisted launch survives.
    ...sshRemoteField(kind as PersistedPaneKind, r.sshRemote),
    // #3980: only an ssh leaf carries one, and only a well-formed id survives.
    ...sshKeepIdField(kind as PersistedPaneKind, r.sshKeepId),
  };
}

/** Validate a layout tree. STRICT whole-tree fail-safe: any malformed node
 *  (bad pane, unknown kind, empty/invalid split) collapses the ENTIRE tab layout
 *  to null, so the tab restores as one empty pane on the WELCOME surface (main.ts's
 *  empty-tab fill — no PTY spawns until the human picks a kind) rather than a
 *  half-built, possibly-misleading tree. Never throws. */
function decodeLayout(v: unknown): PersistedLayoutNode | null {
  if (!v || typeof v !== "object") return null;
  const r = v as Record<string, unknown>;
  const weight = typeof r.weight === "number" && Number.isFinite(r.weight) && r.weight > 0 ? r.weight : 1;
  if (r.kind === "leaf") {
    const pane = decodePane(r.pane);
    return pane ? { kind: "leaf", weight, pane } : null;
  }
  if (r.kind === "split") {
    if (r.dir !== "row" && r.dir !== "column") return null;
    if (!Array.isArray(r.children) || r.children.length === 0) return null;
    const children: PersistedLayoutNode[] = [];
    for (const c of r.children) {
      const node = decodeLayout(c);
      if (!node) return null; // one bad descendant drops the whole tab layout
      children.push(node);
    }
    return { kind: "split", dir: r.dir, weight, children };
  }
  return null;
}

/** Parse persisted tab state, tolerating anything malformed by returning null
 *  (the caller then boots with a single fresh tab). Every field is validated
 *  and coerced so a hand-edited or partially-written blob can't crash boot.
 *  Old (pre-#194) files decode exactly as before — shells-only — with
 *  restorePref defaulted to "ask" and schemaVersion to 1. */
export function decodeTabs(raw: string | null): PersistedTabs | null {
  if (!raw) return null;
  let v: unknown;
  try {
    v = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!v || typeof v !== "object") return null;
  const obj = v as {
    tabs?: unknown;
    activeIndex?: unknown;
    restorePref?: unknown;
    schemaVersion?: unknown;
  };
  if (!Array.isArray(obj.tabs)) return null;

  const tabs: PersistedTab[] = [];
  for (const t of obj.tabs) {
    if (!t || typeof t !== "object") continue;
    const rec = t as {
      name?: unknown;
      color?: unknown;
      layout?: unknown;
      docked?: unknown;
    };
    if (typeof rec.name !== "string" || !rec.name.trim()) continue;
    const tab: PersistedTab = {
      name: rec.name,
      color: typeof rec.color === "string" ? rec.color : null,
    };
    // Only attach `layout` when the source had one: an absent layout stays absent
    // (old-file shape, so the round-trip is exact), while a present-but-malformed
    // layout degrades to null → the tab restores as one empty welcome pane.
    if (rec.layout !== undefined) tab.layout = decodeLayout(rec.layout);
    // Docked panes: drop any malformed entry rather than failing the whole tab
    // (a lost dock chip is a smaller degradation than a lost tab).
    if (Array.isArray(rec.docked)) {
      const docked = rec.docked.map(decodePane).filter((p): p is PersistedPane => p !== null);
      if (docked.length) tab.docked = docked;
    }
    tabs.push(tab);
  }
  if (tabs.length === 0) return null;

  const idx = obj.activeIndex;
  const activeIndex =
    typeof idx === "number" && Number.isInteger(idx) && idx >= 0 && idx < tabs.length ? idx : 0;
  const restorePref = isRestorePref(obj.restorePref) ? obj.restorePref : "ask";
  const schemaVersion =
    typeof obj.schemaVersion === "number" && Number.isInteger(obj.schemaVersion)
      ? obj.schemaVersion
      : 1; // no version → the pre-#194 v1 blob
  return { tabs, activeIndex, restorePref, schemaVersion };
}

/** Every kept remote session a saved layout names (#3980): the machine and the keep id of
 *  each "ssh" leaf that has both, in the layout trees and the docks of every tab. A fresh
 *  start that discards the snapshot for good ends these, so no agent keeps running on a
 *  machine with no pane left to show or close it. */
export function keptSessionsOf(state: PersistedTabs): { machine: string; id: string }[] {
  const out: { machine: string; id: string }[] = [];
  const visit = (p: PersistedPane): void => {
    if (p.paneKind === "ssh" && p.sshProfileId && p.sshKeepId) out.push({ machine: p.sshProfileId, id: p.sshKeepId });
  };
  const walk = (node: PersistedLayoutNode | null | undefined): void => {
    if (!node) return;
    if (node.kind === "leaf") visit(node.pane);
    else for (const child of node.children) walk(child);
  };
  for (const tab of state.tabs) {
    walk(tab.layout);
    for (const p of tab.docked ?? []) visit(p);
  }
  return out;
}
