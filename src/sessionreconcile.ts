// Pure post-start session-id reconciliation (#440 D1 option B) + the D2
// dormant-card resume candidate. DOM/IPC-free, like groupresume.ts and
// panerestore.ts: main.ts builds these plain-data projections from live
// Panes and the already-fetched listSessions() result, and applies the
// result via Pane.adoptSessionId — this module never touches a Pane, the
// DOM, or the backend, so the matching/refusal LOGIC is unit-tested without
// any of that.
//
// WHY THIS EXISTS. Option A (panerestore.ts's adoptableSessionId) only
// covers a custom command line that already NAMES its session — via
// `--session-id`/`--resume`, or `--session` on an opencode line (#1563 A1).
// A bare `claude` custom line mints its OWN id
// with nothing on the command line to read — the only way loomux can learn
// THAT id is to watch what listSessions() turns up for the pane's cwd+CLI
// after it's had a chance to produce a transcript, and match it back. That's
// what this module plans; main.ts (#342-safe: never on the boot path, only
// after a lazy re-scan) executes the plan.
//
// THE REFUSAL IS THE POINT. Two same-CLI panes open on the same folder (a
// legitimate setup — two customer claude sessions in one repo) can each
// match more than one session, or one session can match more than one pane.
// Silently picking one — "newest wins" — would cross-wire a pane onto
// SOMEONE ELSE'S conversation history, with no way for the human to notice
// until they read something that isn't theirs. That failure mode is strictly
// worse than today's bug (a pane that stays dormant forever, which the D2
// card below already gives a human-driven fix for), so ANY contested
// candidate — for any pane it touches — is refused outright rather than
// guessed. Worst case after a refusal is exactly today's status quo.

import type { SessionSource } from "./sessionsource.ts";

/** The CLIs a `listSessions()` row can name — the set this module matches panes
 *  against, and **an alias of the one definition rather than a second spelling**
 *  (#2126 P2).
 *
 *  It used to be a hand-written union whose own doc said it was
 *  `SessionInfo["source"]`, which is a claim a reader has to check. Two copies of
 *  one set is one copy too many in the direction that fails silently: a scanner
 *  added on the Rust side widens the wire row's `source`, and a `Cli` that did
 *  not follow left every pane of the new CLI unadoptable while the sidebar
 *  listed the very session it should have adopted. That is exactly what #722
 *  fixed by hand for opencode. There is now nothing to disagree: this and
 *  `SessionInfo["source"]` are the SAME type, so widening the wire row widens
 *  this by construction. What would catch a future re-spelling — someone typing
 *  a union out here again — is `main.ts`'s `toRecords`, which maps
 *  `SessionInfo[]` into `SessionRecord[]` and fails to compile if the two drift
 *  (`TS2322`, measured in the mutation table on the PR).
 *
 *  Taken from the LEAF (`sessionsource.ts`) rather than from `pty.ts`, which
 *  would be a new import cycle — review round 1 finding 2; that module's doc has
 *  the argument. `import type` either way, so nothing at runtime is pulled in:
 *  `pty.ts` reaches `transport.ts` (the one module that may import
 *  `@tauri-apps/*`) and this module is DOM-free and I/O-free by design. */
export type Cli = SessionSource;

/** Just enough of a `listSessions()` row to match against, for both functions
 *  below. main.ts maps the backend's `SessionInfo[]` (source→cli, modified_ms
 *  →modifiedMs) into this shape once per reconcile pass. */
export interface SessionRecord {
  id: string;
  cli: Cli;
  cwd: string;
  modifiedMs: number;
  /** Carried through only for the D2 card's display copy — unused by the
   *  matching logic itself. */
  title: string;
  /** The scanner's own ready-to-run resume command (`SessionInfo.resume_command`
   *  — e.g. `claude --resume <id>`), carried through only for the D2 card's
   *  fallback when the dormant placeholder recorded no command/argv of its
   *  own to rewrite via `agentResumeCommand`. Unused by the matching logic. */
  resumeCommand: string;
}

/** Just enough of a live, null-id agent pane to decide adoption — main.ts
 *  maps its null-`sessionId` agent panes to this shape. `key` is caller-
 *  defined (main.ts uses whatever it can map back to the live Pane) and is
 *  never interpreted here. */
export interface ReconcilePane {
  key: string;
  cli: Cli;
  cwd: string;
  /** `Pane.firstInputAt` — when the HUMAN's first input (keystroke/paste)
   *  reached this pane's current process, NOT when the process was spawned
   *  (review round 2, B2). A session transcript is only created once
   *  prompted (#194 BUG-1's "never prompted → no transcript" fact) — gating
   *  on spawn time instead left a pane adoption-eligible for its ENTIRE
   *  idle-before-first-prompt lifetime (seconds to hours), during which any
   *  unrelated same-CLI/same-cwd session modified after spawn (a sibling
   *  terminal, a pane closed moments earlier) was a sole, UNCONTESTED false
   *  match — refusal-on-contest can't fire when there's nothing to contest
   *  against. Gating on first input instead collapses that window to the
   *  genuinely narrow race where the pane's OWN transcript is also usually
   *  in flight (making a collision CONTESTED, and therefore refused — see
   *  the design note's accepted-residual section). */
  eligibleSinceMs: number;
  /** The exact title this pane's session must carry, or absent for no title
   *  rule (#3898). Set only for a TYPED fork (copilot's `/fork <marker>`),
   *  whose child is named by orrerix and is therefore the one session in its
   *  folder that can carry this name — so the match is by identity rather than
   *  by "the only new session here", and a sibling copilot pane's new session
   *  in the same folder can never be adopted in its place (#3888). A session
   *  that does not carry it is not a candidate at all: when copilot did not
   *  record the name, the pane stays unrecorded rather than guessing. */
  title?: string;
  /** The pane has a hook key and its own record decides its conversation (#3927).
   *  Such a pane is never bound by folder, so it is left out of the plan entirely,
   *  and its candidates cannot contest another pane's. Set for an Antigravity pane
   *  whose record was not reported missing. */
  hookKeyed?: boolean;
}

export interface SessionAdoption {
  key: string;
  sessionId: string;
}

/** Case- and separator-insensitive cwd equality (Windows: `C:\repo`,
 *  `c:/repo/`, and `C:\REPO\` are the same folder). Backslash-vs-forward-
 *  slash and a trailing separator are the two forms `cwd` shows up in across
 *  this codebase — a raw pane cwd vs whatever the CLI's own scan wrote. */
function normalizeCwd(cwd: string): string {
  return cwd.trim().replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
}

/** Plan which null-id panes get which session id adopted (#440 D1 option B).
 *  A pane adopts a session only when it has EXACTLY ONE candidate left after
 *  filtering, AND that candidate isn't ALSO a candidate for some other pane
 *  in this same call — ambiguity in either direction refuses the whole
 *  contested set (see the module comment) rather than guessing. Refusal is
 *  computed up front across every pane so the OUTCOME never depends on the
 *  order `panes` is given in.
 *
 *  A candidate must: match the pane's CLI exactly (never cross claude/
 *  copilot); match the pane's cwd (normalized); have `modifiedMs` no earlier
 *  than `eligibleSinceMs` — STRICT, no tolerance/slack of any kind (review
 *  round 2, B1: `eligibleSinceMs` and a transcript's mtime are both read off
 *  the same OS clock at a point strictly before the CLI could have written
 *  that transcript, so nothing legitimate ever lands before it; any slack
 *  can only ever admit a session that predates — and therefore cannot
 *  belong to — this pane, which is exactly the wrong direction for the
 *  settled refuse-on-ambiguity policy: it WIDENS acceptance, when every
 *  other knob in this module narrows it); and not already be in `claimed` —
 *  session ids already recorded on some OTHER pane, live or persisted, so a
 *  second null-id pane in the same folder can't re-adopt an id that's
 *  already spoken for.
 *
 *  `normalize` is how two folders are compared. The default is the local one
 *  (case-insensitive, either separator). A pane on a POSIX remote machine passes
 *  `posixCwdKey` (`remoteprobemodel.ts`): its folders are case-sensitive, so
 *  `/srv/App` and `/srv/app` are two folders there, and a session of one must not
 *  be adopted by a pane in the other (#3953). The empty-folder refusal below reads
 *  the SAME function, so the two rules cannot disagree about what "unknown" is. */
export function planSessionAdoption(
  panes: readonly ReconcilePane[],
  sessions: readonly SessionRecord[],
  claimed: ReadonlySet<string>,
  normalize: (cwd: string) => string = normalizeCwd
): SessionAdoption[] {
  const candidatesFor = (pane: ReconcilePane): SessionRecord[] =>
    sessions.filter(
      (s) =>
        s.cli === pane.cli &&
        // An UNKNOWN workspace is never a match, on either side (#2515 C2
        // review round 1, premortem 1). `cwd` is the empty string for a
        // session whose transcript records none — a torn header, and, since
        // C2, EVERY codex rollout older than a week, whose `.jsonl.zst` this
        // crate deliberately does not decompress. Without this guard those
        // rows normalize to `""` and match any pane whose own `cwd` is `""`,
        // so a pane would adopt an unrelated session's id — silently, and
        // with the adoption machinery working exactly as designed.
        //
        // Refused rather than made to work: "" means "nobody recorded a
        // directory", so the two sides are not known to be equal — they are
        // both unknown, which is the one case equality must not claim. The
        // pane simply stays unadopted, which is what it already does for a
        // session in another folder.
        normalize(s.cwd) !== "" &&
        normalize(s.cwd) === normalize(pane.cwd) &&
        s.modifiedMs >= pane.eligibleSinceMs &&
        !claimed.has(s.id) &&
        // #3898: a typed fork names its child, and only that name matches.
        (pane.title === undefined || s.title === pane.title)
    );

  const perPane = panes
    .filter((pane) => pane.hookKeyed !== true)
    .map((pane) => ({ pane, candidates: candidatesFor(pane) }));

  // How many DISTINCT panes (in this call) each session id is a candidate
  // for. >1 means it's contested and gets refused everywhere it appears —
  // computed once, up front, so no pane's own position in the array can
  // change another pane's outcome.
  const claimCounts = new Map<string, number>();
  for (const { candidates } of perPane) {
    for (const s of candidates) claimCounts.set(s.id, (claimCounts.get(s.id) ?? 0) + 1);
  }

  const out: SessionAdoption[] = [];
  for (const { pane, candidates } of perPane) {
    const uncontested = candidates.filter((s) => claimCounts.get(s.id) === 1);
    if (uncontested.length !== 1) continue; // none survive, or this pane itself has >1 → refuse
    out.push({ key: pane.key, sessionId: uncontested[0].id });
  }
  return out;
}

/** The newest session record matching a dormant placeholder's CLI + cwd
 *  (#440 D2) — the pane has NO recorded id (a bare custom launch caught
 *  before a prompt, or one the reconciler above hasn't run against yet) but
 *  the folder DOES have resumable history, so the dormant card can offer
 *  "resume the most recent match" alongside plain Start instead of a dead
 *  end. Unlike `planSessionAdoption`, this is advisory — a human clicks it,
 *  or doesn't — rather than an automatic identity change, so it doesn't need
 *  the ambiguity refusal above: "resume the most recent session in this
 *  folder" IS what newest-wins means here, chosen BY the human reading the
 *  card, not silently on their behalf.
 *
 *  Null when the record has no cwd (nothing to match against) or no session
 *  in the folder matches this CLI. */
export function dormantResumeCandidate(
  record: { cli: Cli; cwd: string | null },
  sessions: readonly SessionRecord[]
): SessionRecord | null {
  // An UNKNOWN workspace is never a match — the SAME rule
  // `planSessionAdoption` applies above, read here off the NORMALIZED string
  // rather than the raw one (#2515 C2 review round 2, N2).
  //
  // `!record.cwd` alone tests truthiness of what the pane recorded, and
  // `normalizeCwd` collapses more than the empty string: it trims, folds
  // separators and strips trailing ones, so `"/"`, `"\\"`, `"//"` and a run of
  // spaces all normalize to `""` while being perfectly truthy. A pane whose
  // cwd is `/` therefore passed this guard and then matched, by `"" === ""`,
  // the newest session with no recorded workspace — which since C2 means any
  // codex rollout older than a week, not a rare torn header.
  //
  // Round 1 fixed exactly this comparison sixty lines up and left this one,
  // which is the CLAUDE.md one-rule bullet's own signature: the fix for a
  // one-rule finding ships a second of the same class. Both matchers now read
  // the empty case by one rule.
  const cwd = record.cwd ?? "";
  if (normalizeCwd(cwd) === "") return null;
  const matches = sessions.filter((s) => s.cli === record.cli && normalizeCwd(s.cwd) === normalizeCwd(cwd));
  if (!matches.length) return null;
  return matches.reduce((newest, s) => (s.modifiedMs > newest.modifiedMs ? s : newest));
}
