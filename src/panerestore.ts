// Pure per-pane restore policy for session restore (#194). DOM-free so the
// hybrid decision (below) is unit-tested (test/panerestore.test.ts); the actual
// grid rebuild — feeding these actions to grid.openPane / resumeOrchSession —
// is main.ts wiring (Phase 4).
//
// THE ADOPTED HYBRID (issue #194, plan comment). Resuming a CLI session re-opens
// its context but costs NOTHING until a prompt is sent, so:
//
//   - Terminal  → re-spawn a fresh shell in the recorded cwd + shell kind. No
//                 session to resume; zero cost; layout/cwd back instantly.
//   - Agent     → AUTO-RESUME via the recorded session id (--resume into the idle
//                 TUI): loads context, spends no credits, delivers "near-exact
//                 state". NEVER replays a queued prompt. With no resumable id
//                 (best-effort CLIs) it falls back to a DORMANT pane with a Start
//                 button in the same cwd.
//   - Orch      → NEVER auto-resumed. An orchestration pane (orchestrator /
//                 worker / reviewer) restores DORMANT; the human resumes the
//                 whole group via the existing resumeOrchSession path. This is
//                 the ONE place a resume can actually burn credits — a resumed
//                 autonomous orchestrator (#83) may idle-tick and spawn a worker
//                 storm (#78) — so the credit-safety stance stays exactly here.
//   - SSH       → NEVER auto-reconnected (#887 S4). An ssh pane restores DORMANT
//                 with a Reconnect button, for two reasons that do not overlap:
//                 the far end is an agent CLI on someone else's machine, so an
//                 automatic reconnect spends REMOTE credits with no human present
//                 (the orch-pane argument, one host removed); and a host that is
//                 down, asleep, or behind a VPN that isn't up yet turns boot into
//                 a wait on a TCP connect that may not fail for a minute. Neither
//                 applies to a local shell, which is why "terminal" still comes
//                 straight back. Reconnect rebuilds the command from the SAVED
//                 PROFILE (not a captured argv — see PersistedPane.sshProfileId),
//                 resuming the remote session when one was recorded.
//   - Content   → re-open the pane at its recorded root: the file MANAGER (#214),
//                 the file EDITOR, the GIT view (#217), or the WORKFLOW pane (#222).
//                 No process, no session,
//                 nothing to resume — they're pure content, so they come straight
//                 back. Whether the root still exists (and, for git, is still a
//                 repo) is I/O, which this pure module can't do: each action carries
//                 the recorded root (possibly null) and the caller fails soft to the
//                 welcome form in that slot when the probe says no.
//
// Flip AUTO_RESUME_AGENTS to false to make EVERY agent restore dormant instead —
// the plan's promised one-line switch, kept literally one line here.

import type { PersistedPane, PersistedLayoutNode, PersistedEmbed } from "./tabstore";
// The CLIs loomux can scan sessions for (`SessionInfo["source"]`), imported
// rather than re-spelled — see `sessionCliFromCommand` (#722).
import type { Cli } from "./sessionreconcile";
import { AGY_CONVERSATION_FLAG, agyBareArgv, agyBareCommand, agyConversationId, agyFreshCommand, agyResumeCommand } from "./agysession.ts";

/** The adopted default (#194): auto-resume agent panes into their prior session.
 *  Set to false for the conservative all-dormant behavior (every agent gets a
 *  Start button; groups are dormant regardless). */
export const AUTO_RESUME_AGENTS = true;

/** What to do with one persisted pane on restore. `relaunch` carries the fields
 *  main.ts needs to open (or leave dormant) the pane; none of these actions ever
 *  replays a prompt or auto-resumes a group. */
export type RestoreAction =
  | { type: "spawn-terminal"; name: string; cwd: string | null; shellKind: PersistedPane["shellKind"] }
  | {
      type: "resume-agent";
      name: string;
      cwd: string | null;
      command: string | null;
      argv: string[] | null;
      /** The recorded session id to --resume into (guaranteed present here). */
      sessionId: string;
      /** The hook key the pane's last spawn was given, for an Antigravity pane (#3930).
       *  The restore reads the record under this key before it builds the resume
       *  line, so the pane resumes the conversation it was on, not the one it saved. */
      agyHookKey?: string;
      /** This pane was a LEAD (#2519): re-mint it a FRESH lead group before it
       *  boots, instead of the channel-scoped solo identity an ordinary agent
       *  pane re-mints. See `PersistedPane.lead` for why a lead is re-minted
       *  rather than resumed, and docs/design/lead-pane.md for what does NOT
       *  come back with it (its children are not restored). */
      lead: boolean;
      /** This pane was FORKED from that session (#3318 F1) — carried through
       *  the restore so the pane it reopens is still marked as loomux's own
       *  fork, which is what keeps the one-shot discharge idempotent on every
       *  later capture. Null for every pane that was not. See
       *  `PersistedPane.forkOf`. */
      forkOf: string | null;
    }
  | {
      // An agent whose recorded session id has NO resumable conversation on disk
      // (never prompted → no transcript, or the transcript was deleted). Resuming
      // it would exit 1 ("No conversation found …") and strand a dead pane, so we
      // start a FRESH session in place instead — SAME cwd / CLI / name — reusing the
      // recorded id so the fresh session is itself resumable next boot. (#194 BUG-1)
      type: "fresh-agent";
      name: string;
      cwd: string | null;
      command: string | null;
      argv: string[] | null;
      sessionId: string;
      /** As `resume-agent`'s (#2519). */
      lead: boolean;
      /** This pane was FORKED from that session (#3318 F1) — carried through
       *  the restore so the pane it reopens is still marked as loomux's own
       *  fork, which is what keeps the one-shot discharge idempotent on every
       *  later capture. Null for every pane that was not. See
       *  `PersistedPane.forkOf`. */
      forkOf: string | null;
    }
  | {
      type: "dormant-agent";
      name: string;
      cwd: string | null;
      command: string | null;
      argv: string[] | null;
      /** As `resume-agent`'s (#2519). Nothing is minted while the placeholder
       *  sits there — a dormant pane has no process to hold a group — so this
       *  is what the Start click reads when it finally spawns one. */
      lead: boolean;
      /** This pane was FORKED from that session (#3318 F1) — carried through
       *  the restore so the pane it reopens is still marked as loomux's own
       *  fork, which is what keeps the one-shot discharge idempotent on every
       *  later capture. Null for every pane that was not. See
       *  `PersistedPane.forkOf`. */
      forkOf: string | null;
    }
  | {
      // The orchestration pane's whole group stays dormant; the human resumes it
      // via resumeOrchSession. main.ts does NOT spawn a pane for this action. The
      // recorded session id + role ride along so the dormant placeholder carries
      // the CAPTURED group member — the set a whole-group resume restores (#194.5).
      type: "dormant-group";
      name: string;
      sessionId: string | null;
      role: string | null;
      /** The group this placeholder's own record names (#485) — null for a
       *  pre-#485 snapshot. The Resume click resumes THIS group, and the
       *  member set it plans is the tab's placeholders carrying the same
       *  value, so a second group sharing the tab is neither swept into the
       *  plan nor silently dropped from it. */
      groupId: string | null;
      /** Every orchestration-family view docked to this pane (#361) — up to
       *  three, one per edge — carried the same way role and sessionId are:
       *  main.ts's resumeDormantGroup matches this back to the member it
       *  belongs to (by sessionId) and re-applies it to the freshly resumed
       *  pane via Pane.restoreEmbeds — the ONE place a captured UI
       *  preference is threaded through a whole-group resume today. */
      embeds: PersistedEmbed[];
    }
  | {
      // An SSH pane (#887 S4), back as a dormant Reconnect card. Nothing spawns
      // until the human clicks it (see the policy note at the top of this file).
      //
      // Carries the CONNECTION and the recorded session — never a command line.
      // The caller resolves `profileId` against the live profile store and runs
      // it back through the same builders a fresh launch uses, so a profile the
      // human edited between boots reconnects with the edit, and a profile they
      // DELETED reconnects with nothing: `profileId` may name a connection that
      // no longer exists, and a null one (a pre-S4 or hand-mangled record) names
      // none at all. Both land on the card's error state rather than on a guess.
      //
      // Deliberately NO orchestration fields — not `role`, not `groupId`, not an
      // agent id — even though the persisted leaf they come from has room for
      // all three. An SSH pane can never be an orchestration group member (the
      // #887/#888 boundary, refused at the pane in `sshOrchestrationRefusal`),
      // and restore is the one path that could smuggle one in, since it builds
      // a spawn out of a file on disk that a human can hand-edit. The boundary
      // holds here by construction: there is no field to carry it through.
      type: "dormant-ssh";
      name: string;
      profileId: string | null;
      /** The remote session id recorded at launch (claude and pi — see
       *  `sshMintsSessionId`), so Reconnect can resume it instead of starting a
       *  second conversation on the far host. Null for every other remote CLI
       *  and for a plain login shell. */
      sessionId: string | null;
      /** What a Run on launch ran there (#3951), or null for a pane without one. */
      remote: NonNullable<PersistedPane["sshRemote"]> | null;
    }
  | {
      // A file-explorer pane (#214), back at its recorded root. Nothing to spawn
      // or resume — but `root` may be null (a record written without one) or name
      // a folder that has since been deleted/renamed/unmounted. The caller probes
      // it and, when it isn't a readable directory, opens the WELCOME form in that
      // slot with a message instead — a broken listing pane would be worse than a
      // legible "pick a folder".
      type: "open-files";
      name: string;
      root: string | null;
    }
  | {
      // A file-EDITOR pane (#217), back at its recorded root, with the file it had
      // open re-opened from disk. Same contract as open-files, same probe (is this
      // still a readable directory?), same fail-soft.
      //
      // `file` is a PATH, not a buffer. Unsaved edits are NOT persisted: the layout
      // records where the pane was rooted and what it was showing, never what was
      // typed into it — a snapshot that quietly kept unsaved text would be a second
      // copy of the user's file, and it would undercut the close guard
      // (Pane.confirmClose), whose whole point is that they were ASKED before it could
      // be lost. A file that has since been deleted/renamed just fails to open (a
      // toast); the pane still comes back, rooted.
      type: "open-editor";
      name: string;
      root: string | null;
      file: string | null;
    }
  | {
      // A GIT pane (#217), back over its recorded repo. The probe here is stricter
      // than a directory check — the folder can still exist and no longer be a git
      // work tree (deleted .git, a worktree pruned since) — so the caller resolves
      // it with `gitRepoRoot`. A definitive "not a repo" fails soft to the welcome
      // form; a git that could not be RUN at all does not (see main.ts) — that is a
      // tooling failure, not a fact about the repo, and pruning the pane over it
      // would lose the recorded path for good.
      type: "open-git";
      name: string;
      root: string | null;
    }
  | {
      // A WORKFLOW pane (#222), back over its recorded repo, showing the workflow file it
      // was showing. Same contract as open-editor — a root plus a path, never a buffer —
      // and the same probe (is the root still a readable directory?), because the workflow
      // file itself NOT existing is not a failure: the pane opens on its empty state and
      // offers to create one. A repo that has been deleted or unmounted is a different
      // matter, and fails soft to the welcome form in that slot.
      type: "open-workflow";
      name: string;
      root: string | null;
      file: string | null;
    }
  | {
      // A TO-DO pane (#3263 S4), back over the workspace it was pointed at.
      //
      // IT IS NOT PROBED, and that is the difference from every content action
      // above rather than an omission. Those four open ON a directory, so a
      // vanished one leaves a pane that renders an empty tree and a mystery.
      // This one opens on a LIST the backend holds: a root that has been
      // deleted or unmounted costs the human the WORKSPACE half of the scope
      // switch and nothing else, and the global list — every item not tied to
      // that project — is still right there. Failing soft to the welcome form
      // would throw away a working pane to "recover" from a folder it does not
      // need. A null root restores the same way, on Global.
      type: "open-todo";
      name: string;
      root: string | null;
    };

/** True when a recorded agent session id still has a resumable conversation on
 *  disk. The wiring builds this from `listSessions()` (which lists exactly the
 *  sessions that HAVE a transcript) and passes it in, keeping this module pure —
 *  the alternative would be a Tauri call from here (#194 BUG-1). */
export type SessionResumable = (sessionId: string) => boolean;

/** Map ONE persisted pane to its restore action, per the adopted hybrid.
 *
 *  @param resumable optional predicate: does this session id still have a
 *  resumable conversation? When omitted, an agent with an id is assumed
 *  resumable (the original behavior). When provided and it returns false, the
 *  agent restores FRESH (same identity) instead of a doomed `--resume`. */
export function planPaneRestore(pane: PersistedPane, resumable?: SessionResumable): RestoreAction {
  switch (pane.paneKind) {
    case "terminal":
      return { type: "spawn-terminal", name: pane.name, cwd: pane.cwd, shellKind: pane.shellKind };
    case "orch":
      // Never auto-resume a group — dormant, human-triggered Resume only. Carry
      // the captured session id + role so the placeholder knows which group member
      // it is (a whole-group resume reads these off the tab's placeholders), and
      // the embed preference (#361) for the same reason.
      return {
        type: "dormant-group",
        name: pane.name,
        sessionId: pane.sessionId,
        role: pane.role,
        groupId: pane.groupId,
        embeds: pane.embeds,
      };
    case "ssh":
      // Dormant, human-triggered Reconnect only (#887 S4); the arguments are at
      // the top of this file. `role`, `groupId` and `command`/`argv` are NOT read:
      // the first two are the #887/#888 boundary (a hand-edited ssh leaf with
      // `role: "worker"` restores as a plain dormant card), the last two are the
      // profile-not-argv contract on `PersistedPane.sshProfileId`.
      return {
        type: "dormant-ssh",
        name: pane.name,
        profileId: pane.sshProfileId,
        sessionId: pane.sessionId,
        remote: pane.sshRemote ?? null,
      };
    case "files":
      // Pure content: no process, no credits, no session — it just comes back at
      // the root it was captured with (which lives in `cwd`).
      return { type: "open-files", name: pane.name, root: pane.cwd };
    case "editor":
      // Same deal (#217): the pane comes back rooted where it was, showing the file it
      // was showing — re-read from disk. What was typed and not saved is deliberately
      // not persisted (see the action's comment above).
      return { type: "open-editor", name: pane.name, root: pane.cwd, file: pane.file };
    case "git":
      // Same deal (#217), over a repo instead of a folder. The worktree SELECTION and
      // the read-only unlock (#208) are view state, not layout: a restored git pane
      // opens on the primary worktree, locked, exactly like a freshly opened one — an
      // unlock that survived a restart would be the one piece of this pane's state
      // that could quietly cost you something.
      return { type: "open-git", name: pane.name, root: pane.cwd };
    case "workflow":
      // Same deal (#222): the pane comes back over the repo it was pointed at, on the
      // workflow file it was editing — re-read from disk. The block SELECTION and the
      // open tab are view state, not layout: a restored workflow pane opens on its roster
      // exactly like a freshly opened one.
      return { type: "open-workflow", name: pane.name, root: pane.cwd, file: pane.file };
    case "todo":
      // #3263 S4. The scope the human was on and which rows were expanded are
      // VIEW state, not layout — the scope is a per-viewer preference
      // (`todoview.ts`'s `TodoPrefs`, localStorage) and expansion is a reading
      // position, so a restored todo pane opens exactly like a fresh one.
      return { type: "open-todo", name: pane.name, root: pane.cwd };
    case "agent":
      // Auto-resume when we have a session id AND the hybrid is enabled; else a
      // dormant Start placeholder (no id to resume into, or the flip is off).
      if (AUTO_RESUME_AGENTS && pane.sessionId) {
        // If we can tell the session has no resumable conversation, start fresh in
        // place rather than crash on `--resume` (BUG-1). Unknown (no predicate) →
        // attempt the resume; the runtime backstop (shouldRespawnFresh) catches a
        // resume that fails anyway (deleted transcript, CLI error).
        if (resumable && !resumable(pane.sessionId)) {
          return {
            type: "fresh-agent",
            name: pane.name,
            cwd: pane.cwd,
            command: pane.command,
            argv: pane.argv,
            sessionId: pane.sessionId,
            lead: pane.lead,
            forkOf: pane.forkOf ?? null,
          };
        }
        return {
          type: "resume-agent",
          name: pane.name,
          cwd: pane.cwd,
          command: pane.command,
          argv: pane.argv,
          sessionId: pane.sessionId,
          lead: pane.lead,
          forkOf: pane.forkOf ?? null,
          ...(pane.agyHookKey ? { agyHookKey: pane.agyHookKey } : {}),
        };
      }
      return {
        type: "dormant-agent",
        name: pane.name,
        cwd: pane.cwd,
        command: pane.command,
        argv: pane.argv,
        lead: pane.lead,
        forkOf: pane.forkOf ?? null,
      };
  }
}

/** The value/token grammar shared by every quote-aware scan in this module: a
 *  whole double-quoted run kept as ONE unit (quotes included, so a `.slice`
 *  excise never leaves a stray `"` behind), or a bare whitespace-free run —
 *  the one shape every flag value AND every command token recorded here
 *  uses (a session id, a solo MCP config path, an arbitrary CLI argument, …).
 *  THREE call sites are built from this exact constant via `new RegExp`, not
 *  three independently hand-typed copies of the pattern text:
 *  `CLAUDE_SOLO_MCP_RE`/`COPILOT_SOLO_MCP_RE` further below (#439, one value
 *  each inside a fixed flag group) and `tokenizeWithPositions` just below
 *  (#449, the general per-token scan `stripSessionFlagsFromCommand` walks). A real
 *  binding, checked by construction: change this constant and every call
 *  site moves with it — the #452 worry (two parsers that quietly disagree)
 *  this exists to actually close, not merely gesture at. */
const QUOTED_OR_BARE_VALUE = `"[^"]*"|\\S+`;

/** The two flag names that name a Claude session on a recorded launch line —
 *  the "which flag NAMES this module treats as session identity" answered in
 *  exactly one place, not two independently-typed literals that could drift
 *  (#471 review round 2: "the shared grammar" means the flag-name set too,
 *  not just the value shape). `#458`/#473's `scan_copilot()` is about to
 *  start recording `--resume=<id>` (the `=` form) for copilot panes too —
 *  this set, and every helper below built on it, does not care which CLI
 *  recorded the command, only the flag's literal text. */
const SESSION_FLAG_NAMES = ["--session-id", "--resume"];

/** The same set plus opencode's own, for a line this module has ALREADY
 *  identified as opencode's (#722). opencode names a session with
 *  `--session <id>` and has no `--session-id` at all — nothing pre-assigns an
 *  id there — so `--session` is a third session-identity flag its excision has
 *  to recognize, or a pane re-resumed twice ends up carrying
 *  `opencode --session A --session A`.
 *
 *  Deliberately NOT merged into `SESSION_FLAG_NAMES` above, whose doc is
 *  explicit that it is applied to every recorded line whatever CLI wrote it:
 *  whether `--session` means something else to claude or copilot is an
 *  unverified vendor fact, and the rule for those is to check the official
 *  reference, not to assume. Adding it globally would risk excising a flag
 *  this project never established the meaning of; adding it per-CLI risks
 *  nothing, because the program is already known at both call sites.
 *
 *  Exact-match, so the `--session-id` prefix relationship is a non-issue: a
 *  bare token equals one name or the other, and the `=` form is matched as
 *  `--session=` / `--session-id=`, which cannot alias either. */
const OPENCODE_SESSION_FLAG_NAMES = [...SESSION_FLAG_NAMES, "--session"];

/** The same set plus pi's own `--session` (#2126 P2), for a line this module
 *  has ALREADY identified as pi's.
 *
 *  pi has BOTH spellings and they are not synonyms: `--session-id <id>` opens
 *  the named session or CREATES it, `--session <path|id>` continues an existing
 *  one, and pi itself refuses them together (`validateSessionIdFlags`). loomux
 *  only ever emits the first — see `agentResumeCommand` — but the Sessions tab's
 *  own `resume_command` is `pi --session <id>`, so a pane opened from that tab
 *  is RECORDED with the second. Excising only `--session-id` would leave it in
 *  place, and the very next restore would build
 *  `pi --session A --session-id A` — a line pi rejects outright.
 *
 *  Identical membership to `OPENCODE_SESSION_FLAG_NAMES` today, and deliberately
 *  not aliased to it: the two are equal by coincidence of vendor vocabulary, not
 *  by a shared rule, and one CLI's flag set moving must not silently move the
 *  other's. The doc above each says which vendor's facts it rests on. */
const PI_SESSION_FLAG_NAMES = [...SESSION_FLAG_NAMES, "--session"];

/** codex names a session with NO FLAG AT ALL — `codex resume <id>` is a
 *  SUBCOMMAND (#2515 C2), so it is the one CLI here whose session identity
 *  cannot be excised by flag name and the reason this module grew a second
 *  excision beside `stripSessionFlagsFrom*`.
 *
 *  Its own vocabulary, verbatim from `codex resume --help` at 0.153.4:
 *
 *      Usage: codex resume [OPTIONS] [SESSION_ID] [PROMPT]
 *        [SESSION_ID]  Session id (UUID) or session name. UUIDs take precedence
 *                      if it parses. If omitted, use --last to pick the most
 *                      recent recorded session
 *        --last        Continue the most recent session without showing the picker
 *
 *  So three shapes have to be recognised, and `--last` is why the middle one
 *  cannot be folded into the general "consume the following value unless it
 *  starts with --" rule the flag excision uses: here a following `--last` IS
 *  part of the resume invocation rather than the next flag.
 *
 *   - `resume <id>` — the form loomux and the Sessions tab both emit;
 *   - `resume --last` — a human's, and a picker-free resume of the newest;
 *   - a bare trailing `resume` — the picker, which loomux never emits but a
 *     human may have typed.
 *
 *  **Residual, and it is peculiar to a bare word.** Every other identity token
 *  this module excises begins with `--`, which prose does not; `resume` does
 *  not, so a codex line carrying an UNQUOTED prompt whose words happen to run
 *  "… resume something" would have those two words removed. loomux never
 *  records such a line — it appends no prompt to any agent command, the
 *  no-replay rule `agentResumeCommand` states — so the exposure is a
 *  hand-typed custom command only, and a quoted prompt is immune by the same
 *  `tokenizeWithPositions` property that protects a quoted `--resume`. */
const CODEX_RESUME_SUBCOMMAND = "resume";

/** True when `raw` — the RAW slice of one token — is a token `resume` consumes
 *  as its argument: a session id, or the `--last` switch.
 *
 *  **A FLAG is anything starting with `-`, not with `--`** (#2515 C2 review
 *  round 1, W2). The first version tested `--`, and codex has seven SHORT root
 *  options that a `--` test counts as a session id — `codex --help` at 0.153.4:
 *  `-c/--config`, `-i/--image`, `-m/--model`, `-p/--profile`, `-s/--sandbox`,
 *  `-C/--cd`, `-a/--ask-for-approval`. Restoring a hand-typed
 *  `codex -C /repo resume -c model=o3 old-id` therefore ATE the `-c`, emitting
 *  `codex -C /repo model=o3 old-id resume new-id`.
 *
 *  `--last` is the one `-`-prefixed token that IS consumed, because it is
 *  `resume`'s own no-id switch rather than a flag with a value.
 *
 *  A quoted token's raw slice starts with `"`, so it is neither a flag nor an
 *  id — the same immunity that protects a quoted `--resume`.
 *
 *  **Residual, narrowed but not closed.** On a hand-typed
 *  `codex resume -c model=o3 old-id` the `resume` token is now dropped ALONE,
 *  leaving `old-id` as a stray root positional — clap rejects the line. That is
 *  a LOUD failure and never a wrong-session resume, which is the property that
 *  matters; closing it would mean modelling every codex flag's arity here, and
 *  guessing that wrong is how a flag's VALUE gets eaten instead. No line loomux
 *  emits is affected: it writes `resume <id>` and nothing else after it. */
function isCodexResumeArgument(raw: string): boolean {
  return raw === "--last" || !raw.startsWith("-");
}

/** Excise every `resume [<id>|--last]` occurrence from a codex command STRING,
 *  slicing the ORIGINAL rather than tokenizing and rejoining — the same
 *  whitespace-preserving contract, and the same one-leading-space absorption,
 *  as `stripSessionFlagsFromCommand` above (#449).
 *
 *  Only ever reached for a line `programFromRestore` has already identified as
 *  codex's; see `CODEX_RESUME_SUBCOMMAND` for why that gate is load-bearing
 *  here in a way it is not for a `--`-prefixed flag. */
function stripCodexResumeFromCommand(command: string): string {
  return stripCodexSubcommandFromCommand(command, CODEX_RESUME_SUBCOMMAND);
}

/** `stripCodexResumeFromCommand` for any session SUBCOMMAND word (#3318 F2):
 *  codex's `fork [<id>|--last]` has exactly `resume`'s argument grammar — the
 *  same `[SESSION_ID]` positional and the same `--last` switch
 *  (`ForkCommand` at `rust-v0.153.4`) — so it takes the same excision, with the
 *  same bare-word residual `CODEX_RESUME_SUBCOMMAND` states. */
function stripCodexSubcommandFromCommand(command: string, word: string): string {
  const tokens = tokenizeWithPositions(command);
  const dropRanges: Array<[number, number]> = [];
  for (let i = 0; i < tokens.length; i++) {
    if (command.slice(tokens[i].start, tokens[i].end) !== word) continue;
    let dropStart = tokens[i].start;
    let dropEnd = tokens[i].end;
    if (i + 1 < tokens.length) {
      const nextRaw = command.slice(tokens[i + 1].start, tokens[i + 1].end);
      if (isCodexResumeArgument(nextRaw)) {
        dropEnd = tokens[i + 1].end;
        i++;
      }
    }
    if (dropStart > 0 && /\s/.test(command[dropStart - 1])) dropStart -= 1;
    dropRanges.push([dropStart, dropEnd]);
  }
  if (!dropRanges.length) return command;
  let result = "";
  let cursor = 0;
  for (const [s, e] of dropRanges) {
    result += command.slice(cursor, s);
    cursor = e;
  }
  return result + command.slice(cursor);
}

/** The same excision for the already-discrete `argv` array — no quoting concept
 *  there, same coverage. */
function stripCodexResumeFromArgv(tokens: string[]): string[] {
  return stripCodexSubcommandFromArgv(tokens, CODEX_RESUME_SUBCOMMAND);
}

/** The argv twin of `stripCodexSubcommandFromCommand`. */
function stripCodexSubcommandFromArgv(tokens: string[], word: string): string[] {
  const out: string[] = [];
  for (let i = 0; i < tokens.length; i++) {
    if (tokens[i] === word) {
      const next = tokens[i + 1];
      if (next !== undefined && isCodexResumeArgument(next)) i++;
      continue;
    }
    out.push(tokens[i]);
  }
  return out;
}

/** True when `raw` — the RAW slice of ONE token, quotes included if it was a
 *  quoted token — is a session flag written bare (no value attached: not
 *  even a trailing `=`). A quoted token's raw slice always starts with `"`,
 *  so a flag-looking WORD sitting inside a quoted argument (a system prompt
 *  that happens to discuss `--resume`) can never equal a bare flag name —
 *  this is what keeps `stripSessionFlagsFrom*` from mistaking quoted content
 *  for a flag (#471 review round 2, case 5). */
function isBareSessionFlag(raw: string, names: readonly string[]): boolean {
  return names.includes(raw);
}

/** True when `raw` is a session flag's SELF-CONTAINED `=value` token —
 *  including an EMPTY value (`--resume=`) — so it needs no following value
 *  token consumed. Same quote-immunity as `isBareSessionFlag` above, for the
 *  same reason. */
function isEqSessionFlag(raw: string, names: readonly string[]): boolean {
  return names.some((name) => raw.startsWith(`${name}=`));
}

/** Quote-aware tokenizer WITH POSITIONS into the ORIGINAL string: a fully
 *  double-quoted run (`"..."`) is ONE token whose range includes the quotes
 *  (so its raw slice can never equality-match a bare flag name — see
 *  `isBareSessionFlag`), everything else is a whitespace-delimited token.
 *  Gaps BETWEEN tokens (whitespace, including multi-space runs) are not
 *  tokens at all — a caller reconstructs the string by slicing the ORIGINAL
 *  around whichever token ranges it drops, so every gap it doesn't touch
 *  survives untouched by construction (never a `.join(" ")` reflow — the
 *  #449 bug this whole approach exists to close).
 *
 *  Built from `QUOTED_OR_BARE_VALUE` — the SAME grammar constant
 *  `CLAUDE_SOLO_MCP_RE`/`COPILOT_SOLO_MCP_RE` below are built from, via
 *  `new RegExp`, not a second hand-typed copy of the pattern text. A
 *  genuinely converged binding, not just a co-located one: change the
 *  constant and both call sites move together (the #452 drift concern this
 *  is written to actually satisfy, not merely gesture at). */
function tokenizeWithPositions(command: string): Array<{ start: number; end: number }> {
  const tokens: Array<{ start: number; end: number }> = [];
  const re = new RegExp(QUOTED_OR_BARE_VALUE, "g");
  let m: RegExpExecArray | null;
  while ((m = re.exec(command)) !== null) {
    tokens.push({ start: m.index, end: m.index + m[0].length });
  }
  return tokens;
}

/** Excise every session-identity flag occurrence from the ORIGINAL command
 *  STRING — never a tokenize/`.join(" ")` round trip. The property this owes
 *  (#449, hardened across two #471 review rounds): NO session-identity flag
 *  or its value survives into the rebuilt command, IN ANY FORM, for EITHER
 *  flag name — and nothing else is ever touched, whitespace runs inside
 *  unrelated quoted args (a system prompt, a spaced Windows path) included.
 *  Concretely, every form below is covered and fixture-pinned:
 *   - space form (`--resume abc`) — flag + its value token, both dropped;
 *   - `=` form (`--resume=abc`, or `--resume=` with an EMPTY value) — one
 *     self-contained token, dropped whole (round 2: the `#473`/#458 shape);
 *   - bare/valueless (`--resume` with nothing after it, or immediately
 *     followed by ANOTHER flag rather than a value) — the flag token alone
 *     is dropped; a following token that itself starts with `--` is NEVER
 *     swallowed as if it were this flag's value (round 1's blocker: the
 *     prior split/rejoin dropped a bare flag's "value slot" unconditionally,
 *     which silently doubled the flag on the NEXT restore — a compounding,
 *     credit-spending corruption once the doubled id lands as a bare
 *     positional argument, i.e. a prompt);
 *   - repeated occurrences of either flag — each found and dropped
 *     independently, in one pass, regardless of order;
 *   - a flag-looking WORD sitting inside a quoted argument — never mistaken
 *     for the flag (round 2, case 5): see `tokenizeWithPositions`.
 *  Each drop absorbs exactly ONE leading whitespace character (mirroring
 *  what a single flag[+value] run displaced), so untouched whitespace
 *  elsewhere is never reflowed. */
function stripSessionFlagsFromCommand(
  command: string,
  names: readonly string[] = SESSION_FLAG_NAMES
): string {
  const tokens = tokenizeWithPositions(command);
  const dropRanges: Array<[number, number]> = [];
  for (let i = 0; i < tokens.length; i++) {
    const raw = command.slice(tokens[i].start, tokens[i].end);
    const bare = isBareSessionFlag(raw, names);
    if (!bare && !isEqSessionFlag(raw, names)) continue;
    let dropStart = tokens[i].start;
    let dropEnd = tokens[i].end;
    if (bare && i + 1 < tokens.length) {
      const nextRaw = command.slice(tokens[i + 1].start, tokens[i + 1].end);
      if (!nextRaw.startsWith("--")) {
        dropEnd = tokens[i + 1].end; // consume the value token too
        i++; // skip it — already accounted for
      }
    }
    if (dropStart > 0 && /\s/.test(command[dropStart - 1])) dropStart -= 1;
    dropRanges.push([dropStart, dropEnd]);
  }
  if (!dropRanges.length) return command;
  let result = "";
  let cursor = 0;
  for (const [s, e] of dropRanges) {
    result += command.slice(cursor, s);
    cursor = e;
  }
  return result + command.slice(cursor);
}

/** Same excision, same property, for the already-discrete `argv` array — no
 *  whitespace-collapse or quoted-substring risk there (each element is one
 *  token already, and there's no quoting concept in an array), but the SAME
 *  flag-name/value-form coverage: bare (never swallowing a following
 *  element that is itself another flag), `=` form (incl. empty), and
 *  repeated occurrences. */
function stripSessionFlagsFromArgv(
  tokens: string[],
  names: readonly string[] = SESSION_FLAG_NAMES
): string[] {
  const out: string[] = [];
  for (let i = 0; i < tokens.length; i++) {
    const t = tokens[i];
    if (isBareSessionFlag(t, names)) {
      const next = tokens[i + 1];
      if (next !== undefined && !next.startsWith("--")) i++; // consume the value, when there is one
      continue;
    }
    if (isEqSessionFlag(t, names)) continue;
    out.push(t);
  }
  return out;
}

/** Turn a resumed agent's recorded launch line into the command that re-opens
 *  its prior session — the "resume/reattach command from a recorded sessionId"
 *  the plan calls for. Pure so it's unit-tested; main.ts feeds the result to
 *  grid.openPane.
 *
 *  This function rewrites a `claude …` OR a `copilot …` line: drop any
 *  recorded `--session-id`/`--resume` (every form `stripSessionFlagsFrom*`
 *  covers) so we never carry a stale id or double the flag, KEEP every other
 *  flag (model, the autopilot permission flag) so the resumed pane matches
 *  how it was launched, then append a fresh `--resume`. Resuming into the
 *  idle TUI costs nothing until a prompt is sent — and we never append one
 *  (the no-replay rule).
 *
 *  Four properties this module holds at once (#449; the last two added on
 *  #471 review round 3, per rev-11's trace through #473/#458's copilot
 *  emission fix — stated explicitly here per that review, not left implicit):
 *   1. Excision (`stripSessionFlagsFrom*`) strips a recorded session flag in
 *      ANY form, for EITHER flag name — see those functions' own docs.
 *   2. **copilot's `--resume` is emitted in the `=` form** (`--resume=<id>`):
 *      per the copilot CLI reference, the space form does not reliably bind.
 *      #473/#458 changed `scan_copilot()` to RECORD `--resume=<id>` for
 *      exactly this reason; without this, restoring that pane through THIS
 *      function would silently rewrite it back to the space form on every
 *      restore — the two PRs' fixes undoing each other, oscillating forever
 *      instead of converging.
 *   3. **copilot's `--session-id` stays SPACE form** — `agentFreshCommand`
 *      below, untouched. Deliberately asymmetric: the copilot CLI reference
 *      documents `--session-id ID` in the space form specifically, so
 *      "making the two flags consistent" would be a plausible-looking
 *      cleanup that quietly breaks a function that is currently correct.
 *      Pinned in `test/panerestore.test.ts` precisely so the next person who
 *      notices the asymmetry finds a test explaining it, not a TODO.
 *   4. A command needing no change comes back byte-identical apart from the
 *      appended flag (#442's guarantee, general to this whole module).
 *   5. **opencode resumes with `--session <id>`, not `--resume`** (#722): it
 *      has no `--resume` flag at all, so the default arm would hand its TUI a
 *      flag it does not know — and a pane opened from the Sessions tab is
 *      recorded with `opencode --session <id>` already, so without this the
 *      very next tab restore would rewrite it to
 *      `opencode --session A --resume A`. Space form, matching the resume arm
 *      of the backend's own `build_agent_command`; its excision uses
 *      `OPENCODE_SESSION_FLAG_NAMES` so the recorded `--session` is dropped
 *      rather than doubled.
 *   6. **pi resumes with `--session-id <id>` — the SAME flag a fresh pi launch
 *      uses** (#2126 P2), which is the one place this module deliberately emits
 *      no difference between the two paths. pi's `--session-id` opens the named
 *      session if it exists and creates it with that id if it does not
 *      (`SOURCE` `main.ts`'s `createSessionManager`:
 *      `findLocalSessionByExactId` … else `SessionManager.create(…, { id })`),
 *      so one flag answers both cases and the pane keeps its identity either
 *      way. That matters because a pi session file does not exist until the
 *      first assistant response: a pane killed before it was ever prompted has
 *      a real, pre-minted id and NO file, and `--session` — which requires an
 *      existing one — would fail on exactly the pane a restore is most likely
 *      to hit. Excision uses `PI_SESSION_FLAG_NAMES` so a `--session` recorded
 *      by the Sessions tab is dropped rather than combined with it, which pi
 *      refuses.
 *   7. **codex resumes with a SUBCOMMAND, `resume <id>`, appended last**
 *      (#2515 C2) — the only CLI here that names a session with no flag at
 *      all. Two consequences the other six arms do not have. Its excision is
 *      `stripCodexResumeFromCommand`, not `stripSessionFlagsFrom*`, because
 *      there is no flag name to match on; and the token must land at the END
 *      of the line rather than anywhere among the flags, because codex's usage
 *      is `codex [OPTIONS] <COMMAND> [ARGS]` and its root options are
 *      inherited by the subcommand rather than the other way round. Every
 *      other recorded flag survives, so a pane keeps the `-C`/`-p`/`-m` it was
 *      launched with — which for codex includes the `-C <cwd>` that stops it
 *      prompting about which directory to resume into.
 *
 *  Prefers the string `command`; falls back to structured `argv`, then to a
 *  bare `claude --resume` (the historical default — a bare fallback with no
 *  recorded command/argv at all has no CLI to detect, and every session this
 *  project mints an id for today is claude's). */
export function agentResumeCommand(
  command: string | null,
  argv: string[] | null,
  sessionId: string
): { command?: string; argv?: string[] } {
  // Three shapes, by detected CLI: copilot's `=` form (property 2), opencode's
  // different flag NAME (property 5), and — for claude or no CLI detected at
  // all — the space-form `--resume` this function has always emitted.
  const program = programFromRestore(command, argv);
  if (program === "agy") return agyResumeCommand(command, argv, sessionId);
  const isCopilot = program === "copilot";
  const isOpencode = program === "opencode";
  const isPi = program === "pi";
  const isCodex = program === "codex";
  // codex takes the subcommand route entirely: it has no session FLAG, so
  // running the flag excision over its line could only ever remove something
  // that is not its session identity. Handled and returned before the shared
  // flag path below rather than threaded through it (property 7).
  if (isCodex) {
    if (command && command.trim()) {
      return { command: `${stripCodexResumeFromCommand(command)} resume ${sessionId}` };
    }
    if (argv && argv.length) {
      return { argv: [...stripCodexResumeFromArgv(argv), "resume", sessionId] };
    }
  }
  const names = isOpencode
    ? OPENCODE_SESSION_FLAG_NAMES
    : isPi
      ? PI_SESSION_FLAG_NAMES
      : SESSION_FLAG_NAMES;
  if (command && command.trim()) {
    const resumeFlag = isCopilot
      ? `--resume=${sessionId}`
      : isOpencode
        ? `--session ${sessionId}`
        : isPi
          ? `--session-id ${sessionId}`
          : `--resume ${sessionId}`;
    return { command: `${stripSessionFlagsFromCommand(command, names)} ${resumeFlag}` };
  }
  if (argv && argv.length) {
    const stripped = stripSessionFlagsFromArgv(argv, names);
    if (isCopilot) return { argv: [...stripped, `--resume=${sessionId}`] };
    if (isPi) return { argv: [...stripped, "--session-id", sessionId] };
    return { argv: [...stripped, isOpencode ? "--session" : "--resume", sessionId] };
  }
  return { command: `claude --resume ${sessionId}` };
}

/** Build the command that starts a FRESH agent session in place, for the
 *  fallback when a recorded session has no resumable conversation (#194 BUG-1).
 *  Same shape as agentResumeCommand but pins the recorded id via `--session-id`
 *  (not `--resume`), so the fresh session is created with that id and becomes
 *  resumable itself once a prompt is sent — and, like resume, never carries a
 *  prompt. Drops any stale `--resume`/`--session-id` first so we don't double or
 *  attempt a resume.
 *
 *  Deliberately ALWAYS space form (`--session-id <id>`), for every CLI
 *  including copilot — property 3 on `agentResumeCommand`'s doc comment
 *  above. This is NOT an oversight to "make consistent" with that function's
 *  `=`-form copilot `--resume`: the copilot CLI reference documents
 *  `--session-id ID` specifically in the space form, so the two flags are
 *  correctly asymmetric. `test/panerestore.test.ts` pins this explicitly so
 *  a future cleanup pass finds the reason, not just the inconsistency.
 *
 *  **opencode keeps no identity across this fallback, because it cannot**
 *  (#722): no opencode flag pre-assigns a session id — `--session` continues
 *  an existing one, and there is no `--session-id` — so the recorded id is
 *  dropped along with any stale session flag and the pane starts a genuinely
 *  new conversation, whose id the reconciler learns afterwards exactly as it
 *  does for any other bare opencode pane. Appending `--session-id` to an
 *  opencode line instead (what the shared arm would do) hands its TUI an
 *  unknown flag; appending `--session <id>` would be worse than that — it is
 *  precisely the doomed resume this function exists to avoid, since this arm
 *  is only reached when the caller has established that the session is not
 *  resumable.
 *
 *  **pi DOES keep its identity here** (#2126 P2), and that is not an
 *  inconsistency with the paragraph above — it is the same rule reaching the
 *  opposite answer on a different vendor fact. opencode loses its id because no
 *  opencode flag can pre-assign one; pi's `--session-id` is exactly such a flag,
 *  so the shared arm below is right for it and no pi branch is needed. The
 *  result is that this function and `agentResumeCommand` emit the IDENTICAL line
 *  for pi, which is the honest consequence of one flag meaning
 *  open-or-create — pinned in `test/panerestore.test.ts` so a later reader finds
 *  the reason rather than an apparent duplication. */
/** **codex keeps NO identity here, and for opencode's reason rather than pi's**
 *  (#2515 C2): no codex flag pre-assigns a thread id. Its TUI `Cli` does carry
 *  a `resume_session_id`, but it is `#[clap(skip)]` — "Internal … Set by the
 *  top-level `codex resume {SESSION_ID}` wrapper; not exposed as a public flag"
 *  — so there is nothing to append. The recorded `resume` subcommand is dropped
 *  along with any stale id and the pane starts a genuinely new thread, whose id
 *  the store watcher learns afterwards.
 *
 *  Appending `--session-id` instead (what the shared arm below would do) hands
 *  codex a flag it does not know; re-appending `resume <id>` would be worse
 *  still, since this arm is only reached once the caller has established that
 *  the session is NOT resumable. */
export function agentFreshCommand(
  command: string | null,
  argv: string[] | null,
  sessionId: string
): { command?: string; argv?: string[] } {
  const program = programFromRestore(command, argv);
  if (program === "agy") return agyFreshCommand(command, argv);
  const isOpencode = program === "opencode";
  if (program === "codex") {
    // Drop the resume subcommand, append nothing — see the doc above.
    if (command && command.trim()) return { command: stripCodexResumeFromCommand(command) };
    if (argv && argv.length) return { argv: stripCodexResumeFromArgv(argv) };
  }
  const names = isOpencode
    ? OPENCODE_SESSION_FLAG_NAMES
    : program === "pi"
      ? PI_SESSION_FLAG_NAMES
      : SESSION_FLAG_NAMES;
  if (command && command.trim()) {
    const stripped = stripSessionFlagsFromCommand(command, names);
    return { command: isOpencode ? stripped : `${stripped} --session-id ${sessionId}` };
  }
  if (argv && argv.length) {
    const stripped = stripSessionFlagsFromArgv(argv, names);
    return { argv: isOpencode ? stripped : [...stripped, "--session-id", sessionId] };
  }
  return { command: `claude --session-id ${sessionId}` };
}

/** The CLIs `solo_prepare` (registry/solo.rs) mints a channel identity for — the
 *  only ones whose recorded command can carry the flags `stripSoloMcpFlags`
 *  below recognizes. Three of them since #2126 added pi; the count is
 *  deliberately not spelled out again below, where `SOLO_MCP_CLI_SET` is the
 *  one place it can be read off.
 *
 *  Bound to `CliCaps::mcp_argv_seam`, NOT to the set of CLIs whose sessions
 *  loomux can list: opencode joined `SessionInfo["source"]` in #722 and stays
 *  out of here, because its MCP/containment seam is an env-delivered config
 *  document rather than flags on a command line (`solo_prepare`'s own
 *  `unreachable!` arm covers every seamless CLI). A solo opencode pane is
 *  delivery-only from birth and its recorded command carries no identity flags
 *  at all, so there is nothing for this type to name and nothing for
 *  `stripSoloMcpFlags` to excise — it comes back from that function untouched,
 *  as `cli: null`, which is correct. This widens when opencode gets an argv
 *  seam, not when the Sessions tab learns to list it.
 *
 *  **pi joined with #2126 P2, and it is the seam rule doing the work, not the
 *  listing one.** pi's MCP config is named by a real CLI flag —
 *  `--mcp-config <path>`, registered by the `pi-mcp-adapter` package
 *  (`pi.registerFlag("mcp-config", …)`) and read straight off `process.argv` —
 *  so `CliCaps::mcp_argv_seam` is true for it and `solo_prepare` mints a solo pi
 *  pane a real channel identity. That identity's config file is deleted at agent
 *  exit exactly like claude's, so it has to be excised here for the same reason;
 *  see `PI_SOLO_MCP_RE`.
 *
 *  **codex joined with #2515 C2, and it is the seam rule again.** codex has no
 *  MCP config FLAG — its servers are `[mcp_servers.*]` tables in a TOML config
 *  — but it does have a flag that SELECTS which config file is layered on:
 *  `-p/--profile <name>`, which loads `CODEX_HOME/<name>.config.toml`. So the
 *  identity still arrives on the command line, one indirection further out, and
 *  `CliCaps::mcp_argv_seam` is true for it. What is excised here is that flag
 *  and its value; see `CODEX_SOLO_PROFILE_RE` for why only a loomux-named
 *  profile is touched. */
export type SoloCli = "claude" | "copilot" | "pi" | "codex";

/** Every `SoloCli`, as a **total** record — the shape that makes widening the
 *  union without widening the list a compile error (#2126 P2, review round 2).
 *
 *  `readonly SoloCli[]` was the first attempt and it does not hold: an array
 *  typed by a union accepts any SUBSET of it, so adding a fourth member to
 *  `SoloCli` and forgetting this line compiled cleanly — the very drift the list
 *  exists to prevent, with a doc comment claiming otherwise. A
 *  `Record<SoloCli, true>` is checked in both directions at once: a missing key
 *  is `TS2741`, and a key that is not a `SoloCli` is an excess-property error.
 *
 *  The value is `true` rather than anything meaningful because the KEYS are the
 *  data; nothing reads the value. */
const SOLO_MCP_CLI_SET: Record<SoloCli, true> = {
  claude: true,
  copilot: true,
  pi: true,
  codex: true,
};

/** The CLIs a solo launch may mint a channel identity for — `SoloCli` as a
 *  runtime value, so the launcher's toggle gate, its mint gate and this module's
 *  excision cannot disagree about the set (#2126 P2).
 *
 *  Before this there were two hand-typed copies of the pair in `launcher.ts`
 *  (`applyChannelTools` and the mint loop) and a third answer implicit in
 *  `stripSoloMcpFlags` — three places to widen, one rule, and the failure mode
 *  of missing one is silent: a CLI offered the toggle but never minted for, or
 *  minted for but with the toggle hidden.
 *
 *  Derived from `SOLO_MCP_CLI_SET` above rather than written out again, so the
 *  totality that record enforces is the totality this list has.
 *
 *  Its authority is still the backend's `CliCaps::mcp_argv_seam`, which this
 *  mirrors; `solo_prepare` reads the real table and answers delivery-only for a
 *  CLI whose row says otherwise, so a disagreement costs a pane its eager
 *  identity, never a wrong grant. */
export const SOLO_MCP_CLIS: readonly SoloCli[] = Object.keys(SOLO_MCP_CLI_SET) as SoloCli[];

/** The CLIs a LEAD launch may be offered for (#2519 C2) — **narrower than
 *  `SOLO_MCP_CLIS` above, and the gap is codex.**
 *
 *  The two lists answer different questions. `SOLO_MCP_CLIS` asks whether a
 *  CLI's MCP config can ride its command line at all (`CliCaps::mcp_argv_seam`),
 *  and codex's can — the `-p <profile>` naming a file loomux wrote (#2515 C2).
 *  This one asks whether the LEAD launch path can serve it, and for codex the
 *  backend answers no twice over: `lead_mcp_args` has arms for claude, copilot
 *  and pi only, and `lead_prepare` refuses codex BY NAME before it ever reaches
 *  them — *"its MCP identity rides a profile file the lead path does not
 *  write"* — naming #2833 as the follow-up that lifts it (#2819).
 *
 *  So offering the toggle for codex would offer the human a checkbox whose only
 *  outcome is that refusal. It is hidden instead, and that is the whole of the
 *  difference: nothing else about a codex pane changes.
 *
 *  **Checked, not hand-maintained.** `test/panerestore.test.ts` reads the Rust
 *  and asserts this list is exactly `lead_mcp_args`'s own match arms, that the
 *  named refusal and that arm set agree about codex, and that this gate agrees
 *  with both. So #2833 landing reddens here rather than leaving the toggle
 *  hidden for a CLI that now works. */
export const LEAD_CLIS: readonly SoloCli[] = ["claude", "copilot", "pi"];

/** Whether a lead launch may be offered for `program` — the "orrerix
 *  subagents" toggle's CLI gate, the counterpart to `isSoloMcpCli`. */
export function isLeadCli(program: string | null | undefined): program is SoloCli {
  return (LEAD_CLIS as readonly string[]).includes(program ?? "");
}


/** Whether a solo launch of `program` can be handed a channel identity on its
 *  command line. Pure, so `test/panerestore.test.ts` can pin the set against
 *  `SoloCli` directly rather than through a DOM. */
export function isSoloMcpCli(program: string | null | undefined): program is SoloCli {
  return (SOLO_MCP_CLIS as readonly string[]).includes(program ?? "");
}

// The minted config path is always a real Windows profile path
// (`C:\Users\<username>\AppData\Roaming\loomux\orchestration\__solo__\configs\
// solo-N.json`, mod.rs:10451) and the backend quotes it (mod.rs:10454, 10458)
// precisely because a username CAN contain a space ("Will H", "John Smith") —
// this is not a hypothetical, it's the shape of real field data (CLAUDE.md
// constraint 8: no this-machine assumptions). These match the quoted-path
// group as ONE unit (`QUOTED_OR_BARE_VALUE`, the same value grammar
// `stripSessionFlagsFromCommand` above uses) rather than naively splitting on
// whitespace, and excise the match
// FROM THE ORIGINAL STRING — never a tokenize/rejoin round trip — so nothing
// outside the matched region is touched: a `cli: null` command (no solo
// flags at all) comes back byte-identical, and the surviving remainder of a
// matched command keeps whatever whitespace it already had (#439 review B1 +
// N1).
/** Every MCP identity a RECORDED launch command can carry (#1153 phase 3).
 *  The backend mints exactly one -- today's -- but this module reads command
 *  lines saved by a PAST session, so a tab recorded before the flag day still
 *  names the old server. Failing to recognise it would leave the dead
 *  `--mcp-config` path in the replayed command: the pane then boots against a
 *  file agent exit already deleted, which is exactly what this excision
 *  exists to prevent. Two spellings, listed once and read by BOTH forms --
 *  the string regexes below alternate over these arrays and the argv scan
 *  membership-tests the same ones -- so a third spelling cannot reach one
 *  form and miss the other. */
const MCP_TOOL_PREFIXES = ["mcp__orrerix", "mcp__loomux"] as const;
const MCP_SERVERS = ["orrerix", "loomux"] as const;

const CLAUDE_SOLO_MCP_RE = new RegExp(
  `(^|\\s)--mcp-config\\s+(${QUOTED_OR_BARE_VALUE})\\s+(?:--strict-mcp-config\\s+)?--allowedTools\\s+(?:${MCP_TOOL_PREFIXES.join("|")})(?=\\s|$)`
);
const COPILOT_SOLO_MCP_RE = new RegExp(
  `(^|\\s)--additional-mcp-config\\s+(${QUOTED_OR_BARE_VALUE})\\s+--allow-tool\\s+(?:${MCP_SERVERS.join("|")})(?=\\s|$)`
);
/** pi's solo identity is ONE flag and its value — `--mcp-config <path>` — with
 *  no allow-list token after it, because pi has no permission surface to name
 *  one to: it "intentionally does not include … permission popups" (`DOCS`
 *  `usage.md` §Design Principles), and exclusivity is delivered by
 *  `PI_MCP_CONFIG_MODE=exclusive` in the pane ENVIRONMENT rather than by a
 *  second flag. So there is no trailing token to anchor on, and this pattern is
 *  correspondingly weaker than its two neighbours.
 *
 *  **That weakness is why the pi branch is gated on the PROGRAM and the other
 *  two are not.** `--mcp-config <path>` is also the leading half of claude's
 *  group and a flag a human may reasonably have typed themselves; an ungated
 *  match would classify a hand-written `claude --mcp-config ./my.json` as pi's
 *  and silently delete the human's own flag on every restore. Matching only on
 *  a line this module has already identified as pi's costs nothing and closes
 *  that. (A pi line the human typed with their OWN `--mcp-config` is the
 *  residual: it is stripped and re-minted rather than preserved. Stated in
 *  `docs/design/pi.md`; the same trade claude's group has always made, one flag
 *  narrower.)
 *
 *  **`--mcp-config` is not pi's own flag, and that matters to whoever sets
 *  `CliCaps::mcp_argv_seam`** (review round 1, finding 3). pi core at
 *  `b79e4cc8` does not know it and rejects unregistered flags outright
 *  (`SOURCE` `main.ts`: "Unknown option --<x>"); it is registered by the
 *  third-party `pi-mcp-adapter` package (`ADAPTER` `index.ts`:
 *  `pi.registerFlag("mcp-config", …)`). So on a machine without that extension
 *  installed, a solo pi launch that has been minted a channel identity boots
 *  into an unknown-flag error rather than a pane. Nothing in THIS module can
 *  prevent that — this side only ever removes the flag — so it is named here
 *  and owned by the slice that decides to emit it: the seam row and the
 *  adapter-presence question belong to #2126 P1. */
const PI_SOLO_MCP_RE = new RegExp(`(^|\\s)--mcp-config\\s+(${QUOTED_OR_BARE_VALUE})(?=\\s|$)`);
/** codex's solo identity is `-p <profile>` (long form `--profile`), naming a
 *  `CODEX_HOME/<profile>.config.toml` that loomux wrote and that agent exit
 *  deletes — so it must be excised here for the same reason claude's
 *  `--mcp-config` path is: replaying it boots codex against a profile file that
 *  is no longer there.
 *
 *  **Only a LOOMUX-NAMED profile is matched, and that is the whole safety
 *  story.** `-p` is an ordinary codex flag a human uses for their own profiles
 *  (`codex -p work`), so an unconditional match would silently delete the
 *  human's own flag on every restore. loomux names every profile it mints
 *  `<brand>-…`, and this pattern requires that prefix — so `-p work` survives
 *  untouched and `-p orrerix-solo-3` does not. That is strictly stronger than
 *  pi's neighbouring residual, where a human's own `--mcp-config` IS stripped
 *  and re-minted, because there the flag carries no loomux-owned namespace to
 *  recognise.
 *
 *  The prefixes come from `MCP_SERVERS` — the same current-and-legacy brand
 *  pair the two patterns above alternate over — so a line recorded before the
 *  rename is still recognised, and a third spelling cannot reach one form and
 *  miss another.
 *
 *  Program-gated like pi's, for the same reason and one more: `-p` is a
 *  short flag other CLIs spell differently (`--prompt`, `--print`), and a
 *  brand-prefixed value is not proof of which tool's line it sits on.
 *
 *  A profile NAME cannot contain whitespace — codex restricts it to ASCII
 *  alphanumerics, `_` and `-` — so this needs no quote-aware value grammar the
 *  way a PATH does. It tolerates surrounding quotes anyway rather than assuming
 *  nobody ever writes them.
 *
 *  Space form only, which is what loomux emits; an `=`-attached `--profile=x`
 *  is left alone, and is a line loomux never wrote. */
const CODEX_SOLO_PROFILE_RE = new RegExp(
  `(^|\\s)(?:-p|--profile)\\s+"?(?:${MCP_SERVERS.join("|")})-[^"\\s]*"?(?=\\s|$)`
);

/** The lead marker a claude line will carry beside its MCP block (#2519 C1):
 *  the lead launch path (#2519 slice B, #2677 — not yet on main as this strip
 *  ships) appends `--disallowedTools Agent` to solo's `mcp_args`, which
 *  disables the CLI's OWN Agent/subagent tool so the lead's children are
 *  loomux workers, never claude sub-agents (the no-recursion rule —
 *  `spawn_agent` refuses `kind: lead`, and so does the command line). On
 *  restore it must be excised beside the identity it shipped with, or the C2
 *  restore path's strip → re-prepare round trip would append a fresh copy and
 *  the relaunched lead line would carry the flag twice.
 *
 *  Shape matches the anchored patterns above: the leading whitespace is part
 *  of the match (so the strip leaves no double space) and the trailing
 *  boundary is a lookahead (so the next flag's space is not consumed).
 *  The value grammar is the bare token `Agent` — the exact string that launch
 *  path emits — so a human's `--disallowedTools Edit` survives, and so does a
 *  comma-list like `--disallowedTools Edit,Agent`, whose value token is not
 *  `Agent`.
 *
 *  **Gated on the MCP block having matched**, i.e. excised only from a line
 *  the CLAUDE_SOLO_MCP_RE arm has already identified as loomux-minted. The
 *  marker is only loomux's when it shipped with the minted identity; a plain
 *  `claude --disallowedTools Agent` is a human's own permission decision and
 *  comes back byte-identical (`cli: null`, the no-mutation contract above).
 *
 *  **C1's owned residual (review F2, #2678) is CLOSED here (#2519 C2).** The
 *  gate alone could not tell a minted lead line from a SOLO line a human gave
 *  their own `--disallowedTools Agent` to — byte-shape-identical, so the
 *  excision took the human's flag and the solo re-prepare re-appended none,
 *  silently re-enabling claude's own subagent tool. C1 named what would close
 *  it: "the persisted pane record's role". That record exists now
 *  (`PersistedPane.lead`), and `stripSoloMcpFlags` takes it as its `lead`
 *  argument, so the excision is gated on the block AND on the pane really
 *  having been a lead. A solo pane's own flag now survives the round trip. */
export const LEAD_AGENT_DISALLOW_RE = /(^|\s)--disallowedTools\s+Agent(?=\s|$)/;

/** Excise ONE `--disallowedTools Agent` pair from a claude command the MCP
 *  arm has already matched (#2519 C1). That launch path (#2519 slice B,
 *  #2677) mints exactly one, and the round-trip test pins that; a second
 *  occurrence would be the human's, and the same one-flag rule that keeps
 *  `Edit` safe keeps it safe too. */
function stripLeadAgentFlag(command: string): string {
  const m = LEAD_AGENT_DISALLOW_RE.exec(command);
  if (!m) return command;
  return command.slice(0, m.index) + command.slice(m.index + m[0].length);
}

/** Excise ONE `["--disallowedTools", "Agent"]` pair from an argv array the
 *  claude arm has already matched — the discrete-element form of
 *  `stripLeadAgentFlag` (no whitespace to reason about, so exact element
 *  equality is the whole match). */
function stripLeadAgentFlagArgv(argv: string[]): string[] {
  const i = argv.findIndex((t, k) => t === "--disallowedTools" && argv[k + 1] === "Agent");
  return i < 0 ? argv : [...argv.slice(0, i), ...argv.slice(i + 2)];
}

/** Remove a recorded agent command's solo channel-identity MCP flags (#439):
 *  `--mcp-config <path> [--strict-mcp-config] --allowedTools mcp__<server>`
 *  (claude), `--additional-mcp-config @<path> --allow-tool <server>`
 *  (copilot), `--mcp-config <path>` (pi) or `-p <brand>-<name>` (codex) — the
 *  exact, contiguous flag group `launcher.ts:1343` appends via
 *  `soloPrepare`'s `mcp_args`. That path is guaranteed gone by the time ANY
 *  restore replays it: agent exit deletes the config file and clears the
 *  token (mod.rs:18236), so replaying it hard-errors claude (missing file)
 *  and authenticates nothing on copilot. This never inspects the path's
 *  CONTENT — only the fixed flag tokens each CLI's mint always emits — so a
 *  config file that happens to live under a "solo"-named folder can't be
 *  mistaken for one; it only has to tolerate the path containing whitespace,
 *  which the quoted-path regex above does.
 *
 *  A claude line identified by the block has loomux's lead marker
 *  `--disallowedTools Agent` excised beside it (#2519 C1) when `lead` says the
 *  pane really was one — see `LEAD_AGENT_DISALLOW_RE` for why the excision is
 *  gated on the block AND the role, and why a human's own `--disallowedTools`
 *  value survives either way.
 *
 *  Returns which CLI's flags were found (null when the command carried none
 *  — nothing to re-mint) alongside the command/argv with that group excised.
 *  On `cli: null` the command/argv are returned EXACTLY as given — no
 *  reflow, no whitespace normalization, no trim — because most restores never
 *  had a solo identity at all, and this function must never be the thing that
 *  mutates their command line. The caller (main.ts) re-mints a FRESH identity
 *  via `soloPrepare` for the returned `cli` and appends its `mcp_args` with
 *  `appendSoloMcpArgs`; on a failed re-mint it uses this function's output
 *  as-is, so the pane still boots — delivery-only, never replaying the dead
 *  path (the same best-effort contract `launcher.ts:1337` already states for
 *  a fresh launch). */
export function stripSoloMcpFlags(
  command: string | null | undefined,
  argv: string[] | null | undefined,
  // #2519 C2: was this pane a LEAD? Defaulted `false`, so every pre-existing
  // caller reads unchanged; the restore path passes `PersistedPane.lead`.
  lead = false
): { cli: SoloCli | null; command?: string; argv?: string[] } {
  if (command) {
    const claude = CLAUDE_SOLO_MCP_RE.exec(command);
    if (claude) {
      return {
        cli: "claude",
        command: lead
          ? stripLeadAgentFlag(command.slice(0, claude.index) + command.slice(claude.index + claude[0].length))
          : command.slice(0, claude.index) + command.slice(claude.index + claude[0].length),
      };
    }
    const copilot = COPILOT_SOLO_MCP_RE.exec(command);
    if (copilot) {
      return {
        cli: "copilot",
        command: command.slice(0, copilot.index) + command.slice(copilot.index + copilot[0].length),
      };
    }
    // Program-gated, and ordered LAST so the two anchored patterns above always
    // get first refusal — see `PI_SOLO_MCP_RE`.
    const program = programFromRestore(command, null);
    if (program === "pi") {
      const pi = PI_SOLO_MCP_RE.exec(command);
      if (pi) {
        return {
          cli: "pi",
          command: command.slice(0, pi.index) + command.slice(pi.index + pi[0].length),
        };
      }
    }
    if (program === "codex") {
      const codex = CODEX_SOLO_PROFILE_RE.exec(command);
      if (codex) {
        return {
          cli: "codex",
          command:
            command.slice(0, codex.index) + command.slice(codex.index + codex[0].length),
        };
      }
    }
    return { cli: null, command }; // untouched — see doc comment above
  }
  if (argv && argv.length) {
    // The argv form never needs quote-awareness: each element is already
    // discrete (a spaced path is still exactly one array element), so the
    // fixed-offset scan below can't be fooled by whitespace the way naively
    // re-splitting a STRING can.
    for (let i = 0; i < argv.length; i++) {
      // `--strict-mcp-config` is optional (#3968): a solo line no longer carries it,
      // a lead line and every line recorded before that change still does.
      const strict = argv[i + 2] === "--strict-mcp-config" ? 1 : 0;
      if (
        argv[i] === "--mcp-config" &&
        argv[i + 2 + strict] === "--allowedTools" &&
        (MCP_TOOL_PREFIXES as readonly string[]).includes(argv[i + 3 + strict])
      ) {
        const rest = [...argv.slice(0, i), ...argv.slice(i + 4 + strict)];
        return { cli: "claude", argv: lead ? stripLeadAgentFlagArgv(rest) : rest };
      }
      if (argv[i] === "--additional-mcp-config" && argv[i + 2] === "--allow-tool" && (MCP_SERVERS as readonly string[]).includes(argv[i + 3])) {
        return { cli: "copilot", argv: [...argv.slice(0, i), ...argv.slice(i + 4)] };
      }
      if (
        argv[i] === "--mcp-config" &&
        argv[i + 1] !== undefined &&
        programFromRestore(null, argv) === "pi"
      ) {
        return { cli: "pi", argv: [...argv.slice(0, i), ...argv.slice(i + 2)] };
      }
      // Same brand-prefix requirement as the string form — see
      // `CODEX_SOLO_PROFILE_RE` — so a human's own `-p work` is not excised.
      if (
        (argv[i] === "-p" || argv[i] === "--profile") &&
        argv[i + 1] !== undefined &&
        (MCP_SERVERS as readonly string[]).some((s) => argv[i + 1].startsWith(`${s}-`)) &&
        programFromRestore(null, argv) === "codex"
      ) {
        return { cli: "codex", argv: [...argv.slice(0, i), ...argv.slice(i + 2)] };
      }
    }
    return { cli: null, argv }; // untouched, same guarantee as the command branch
  }
  return { cli: null };
}

/** Quote-aware tokenizer for a flag STRING (`soloPrepare`'s `mcp_args`, always
 *  a string) destined for an argv ARRAY: a whole double-quoted run becomes
 *  ONE element with its quotes stripped — never a literal `"` surviving into
 *  argv — so a spaced path (the same real case as above) can't fracture
 *  across two elements the way a plain `.split(/\s+/)` would (#439 review N2). */
function splitQuotedTokens(s: string): string[] {
  const tokens: string[] = [];
  const re = /"([^"]*)"|(\S+)/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(s)) !== null) tokens.push(m[1] !== undefined ? m[1] : m[2]);
  return tokens;
}

/** Append a freshly-minted solo identity's `mcp_args` (`soloPrepare`'s return
 *  value — always a plain flag string) to a command already cleaned by
 *  `stripSoloMcpFlags`. For the argv form, `mcpArgs` is tokenized
 *  quote-aware (`splitQuotedTokens`) rather than split on whitespace, so a
 *  freshly-minted path with a space in it lands as one argv element with no
 *  literal quotes — solo panes are never argv-spawned today (`launcher.ts`
 *  only ever builds a string command), so this path is latent, but it must
 *  still be CORRECT rather than merely unexercised (#439 review N2). Pure
 *  concatenation, kept here so main.ts's restore call site is just: strip →
 *  await soloPrepare → append → open pane. */
export function appendSoloMcpArgs(
  command: string | undefined,
  argv: string[] | undefined,
  mcpArgs: string
): { command?: string; argv?: string[] } {
  if (argv) return { argv: [...argv, ...splitQuotedTokens(mcpArgs)] };
  return { command: [command, mcpArgs].filter((s) => s && s.trim()).join(" ") };
}

/** Extract the session id a spawn command carries via `--session-id <id>` or
 *  `--resume <id>` — plus, on a line this module has identified as opencode's,
 *  `--session <id>` (#1563 A1; opencode has no other spelling). Both the space
 *  and `=` forms. Used to populate an
 *  orchestration pane's recorded session id from its backend-built command
 *  (which embeds the id rather than passing it as a field), so `capture()` can
 *  persist it for a whole-group resume (#194.5). Null when the command carries no
 *  session flag. Prefers the string command; falls back to structured argv. */
export function sessionIdFromCommand(command: string | null, argv: string[] | null): string | null {
  // WHICH flag names a session is a per-CLI question, answered exactly where
  // `stripSessionFlagsFromCommand` and `agentResumeCommand` already answer it:
  // opencode names one with `--session <id>` and has no `--session-id` at all,
  // while `--session` on a claude or copilot line is a flag this project has
  // never established the meaning of (see OPENCODE_SESSION_FLAG_NAMES). Before
  // #1563 this function did not ask at all, so a RESUMED opencode pane — whose
  // backend-built line is `opencode --session <id>` — captured no id, and its
  // group came back from the next restart with `sessionId: null` and a Resume
  // card that had nothing to resume.
  //
  // One program derivation covers BOTH representations: `programFromRestore`
  // already falls back to argv when there is no string command, which is the
  // same ground the scan below falls through to — the asymmetry `hasForkSession`
  // was fixed for (review NB1), avoided here by never deriving it twice.
  const program = programFromRestore(command, argv);
  if (program === "agy") return agyConversationId(command, argv);
  const names =
    program === "opencode"
      ? OPENCODE_SESSION_FLAG_NAMES
      : program === "pi"
        ? PI_SESSION_FLAG_NAMES
        : SESSION_FLAG_NAMES;
  const scan = (tokens: string[]): string | null => {
    for (let i = 0; i < tokens.length; i++) {
      const t = tokens[i];
      // Exact match for the bare form, `<name>=` for the attached one — the two
      // shapes `isBareSessionFlag`/`isEqSessionFlag` test, and the reason the
      // `--session`/`--session-id` prefix relationship is a non-issue: no token
      // can satisfy both names in either shape.
      if (names.includes(t)) return tokens[i + 1] ?? null;
      for (const name of names) {
        if (t.startsWith(`${name}=`)) return t.slice(name.length + 1) || null;
      }
    }
    return null;
  };
  if (command && command.trim()) {
    const id = scan(command.trim().split(/\s+/));
    if (id) return id;
  }
  if (argv && argv.length) return scan(argv);
  return null;
}

/** True when a command/argv line carries `--fork-session` — checked across
 *  BOTH representations unconditionally, not just whichever one is non-empty
 *  (review NB1: a command-only check misses an argv-only fork flag, since
 *  `sessionIdFromCommand`'s own id-extraction already falls through to argv
 *  when the command yields nothing — the fork check must scan the same
 *  ground the id extraction does, or a line like `argv: ["claude",
 *  "--resume", "x", "--fork-session"]` with a non-empty but flag-free
 *  `command` string would slip the id through while missing the flag).
 *  Shared by `adoptableSessionId` below (refuses to name an id on a forking
 *  line) and by the #440 reconciler/D2 exclusion in main.ts (refuses to
 *  EVER attach a *learned* id to a forking line either — see the design
 *  note's fork-session section for why exclusion, not id-stripping, is the
 *  chosen fix).
 *
 *  **Every CLI's fork token, since #3318 F2** — not only claude's. B3's reason
 *  is that on a forking line the id NAMED is the parent's, not the one the
 *  process runs under, and that is exactly as true of `opencode --session <id>
 *  --fork`, `pi --fork <id>` and `codex fork <id>`. claude's `--fork-session`
 *  stays ungated, as it always was; the other three are gated on the program,
 *  because `--fork` and a bare `fork` are not tokens this module can read as a
 *  fork on a line it has not identified as that CLI's. */
export function hasForkSession(command: string | null, argv: string[] | null): boolean {
  const seam = forkSeamOf(programFromRestore(command, argv));
  const has = (tokens: string[]): boolean =>
    tokens.includes(CLAUDE_FORK_FLAG) || (seam !== null && hasForkToken(seam, tokens));
  if (command && command.trim() && has(command.trim().split(/\s+/))) return true;
  if (argv && argv.length && has(argv)) return true;
  return false;
}

// ---------- forking a session (#3318 F1) ----------

/** claude's fork token — `--fork-session`, "When resuming, create a new session
 *  ID instead of reusing the original" (CLI reference, checked 2026-09-21 per
 *  the `agent-cli-reference` skill).
 *
 *  The one spelling this module knows, and it is the same token
 *  `hasForkSession` above already matches: the flag loomux now EMITS for a fork
 *  gesture is the flag #440 B3 taught this module to recognise on a human's own
 *  line. Kept as a named constant so the two cannot drift into two spellings of
 *  one fact. */
const CLAUDE_FORK_FLAG = "--fork-session";

/** Whether `--session-id <new> --resume <old> --fork-session` mints the child
 *  as `<new>` — live check **L1** on #3318, and this module's mirror of
 *  `model::CLAUDE_FORK_PREMINTS_CHILD_ID` (`crates/loomux-engine/src/model.rs`),
 *  which carries the full argument and is the authority.
 *
 *  It is mirrored rather than imported because the F1 gesture builds its line
 *  HERE (a Solo pane's fork never goes through the backend's
 *  `build_agent_command_ex`), and `test/panerestore.test.ts` reads the Rust
 *  constant off disk and asserts the two agree — so the answer cannot be
 *  flipped on one side alone when the human runs L1.
 *
 *  `true` (the shipped default) is the PRE-MINT arm: loomux names the child's
 *  id up front, so a forked pane has an exact recorded identity from its first
 *  turn, exactly like every other claude pane. `false` is the LEARNED arm,
 *  which is correct under either answer to L1 and leaves the child's id
 *  unrecorded — claude takes no session baseline, so nothing learns it. The
 *  human ran F1 and kept the pre-mint arm, so #3318 F2 added none. */
export const FORK_PREMINTS_CHILD_ID = true;

/** How one CLI spells a fork of a session — the frontend's copy of the
 *  engine's `ForkSeam` rows (`CliCaps.fork`, `crates/loomux-engine/src/model.rs`),
 *  which carry the vendor citation for each (#3318 F2).
 *
 *  Same mirroring contract as `SOLO_MCP_CLIS` above: the backend table is
 *  authoritative and this is the frontend's copy of the rows a Solo fork needs,
 *  because a Solo pane builds its line HERE and never reaches
 *  `build_agent_command_ex`. `test/panerestore.test.ts` reads the Rust table
 *  off disk and asserts every spelling below agrees with it, so neither side
 *  can move alone.
 *
 *  - `flag` — the resume line plus one valueless token (claude `--fork-session`,
 *    opencode `--fork`); `premintsChild` says whether the line ALSO names the
 *    child's id (claude per live check L1; opencode never can).
 *  - `subcommand` — the resume subcommand's slot with this word (codex `fork`).
 *  - `parentFlag` — a flag taking the PARENT, beside the CLI's own
 *    open-or-create id flag naming the child (pi `--session-id <child>
 *    --fork <parent>`); always pre-mints.
 *  - `slash` — NO argv fork: an interactive command typed into the pane, which
 *    moves THAT pane into the new session (copilot `/fork`, #3898). The line is
 *    the CLI's plain resume of the parent, opened as a NEW pane, and the
 *    command is typed into it after it boots (`orch_solo_fork_deliver`), so
 *    the source pane is never written to. Never pre-mints; the child is
 *    learned by its marker name (`forkMarker`). Solo only — a delegate fork of
 *    such a CLI is refused (`canForkDelegateCli`). */
type ForkSpelling =
  | { kind: "flag"; flag: string; premintsChild: boolean }
  | { kind: "subcommand"; word: string }
  | { kind: "parentFlag"; flag: string }
  | { kind: "slash"; command: string };

const FORK_SEAMS: Readonly<Record<string, ForkSpelling>> = {
  claude: { kind: "flag", flag: CLAUDE_FORK_FLAG, premintsChild: FORK_PREMINTS_CHILD_ID },
  opencode: { kind: "flag", flag: "--fork", premintsChild: false },
  codex: { kind: "subcommand", word: "fork" },
  pi: { kind: "parentFlag", flag: "--fork" },
  copilot: { kind: "slash", command: "/fork" },
  agy: { kind: "slash", command: "/fork" },
};

/** The fork spelling for a recorded program, or null for one loomux cannot
 *  fork (gemini, a plain shell). */
function forkSeamOf(program: string | null | undefined): ForkSpelling | null {
  return FORK_SEAMS[normalizeAgentProgram(program ?? "")] ?? null;
}

/** Whether `tokens` carry `seam`'s fork token. A `parentFlag` is matched in
 *  both its space and `=` forms, the two a flag with a value can take. */
function hasForkToken(seam: ForkSpelling, tokens: string[]): boolean {
  switch (seam.kind) {
    case "flag":
      return tokens.includes(seam.flag);
    case "subcommand":
      return tokens.includes(seam.word);
    case "parentFlag":
      return tokens.some((t) => t === seam.flag || t.startsWith(`${seam.flag}=`));
    case "slash":
      // A typed fork leaves nothing on the line: it IS the plain resume of the
      // parent. `forkLineNamesParent` is how such a line is recognised, and it
      // needs the pane's `forkOf`, which a token scan does not have.
      return false;
  }
}

/** Can loomux fork this pane's CLI? — the one question a menu item asks of
 *  `FORK_SEAMS`. claude, codex, pi and opencode since #3318 F2, copilot since
 *  #3898 (a typed `/fork`, Solo only); gemini has no fork at all (its
 *  `CliCaps` row says why). */
export function canForkCli(program: string | null | undefined): boolean {
  return forkSeamOf(program) !== null;
}

/** Can loomux fork a DELEGATE (worker, reviewer, planner) on this CLI? — the
 *  frontend mirror of the engine's `fork_delegate_refusal` (#3898). Every CLI
 *  `canForkCli` admits except a `slash` one: a delegate fork opens in a new
 *  worktree, and copilot's reference does not say whether a resumed session
 *  keeps the launch directory there or returns to the parent's — so the menu
 *  does not offer a row the backend would refuse. */
export function canForkDelegateCli(program: string | null | undefined): boolean {
  const seam = forkSeamOf(program);
  return seam !== null && seam.kind !== "slash";
}

/** The command a fork of this CLI TYPES into its new pane, or null for a CLI
 *  whose fork rides the launch line (#3898). copilot's `/fork`; the backend
 *  builds the text itself from its own row, so this is what the frontend asks
 *  to decide whether the open needs a delivery after it. */
export function forkTypedCommand(program: string | null | undefined): string | null {
  const seam = forkSeamOf(program);
  return seam?.kind === "slash" ? seam.command : null;
}

/** Whether this line still resumes the very session the pane was FORKED from
 *  — the shape a typed fork's line has (#3898): `copilot … --resume=<parent>`,
 *  with the fork itself typed in after boot and so nowhere on the line.
 *
 *  Such a line must be treated exactly like a line carrying a fork token, and
 *  for B3's own reason: the id it NAMES is the parent's, not the one the
 *  process ends up running under. So `adoptableSessionId` must not adopt it
 *  (that would record the PARENT as the fork's session) and `forkRecordCommand`
 *  must discharge it (a recorded resume of the parent would put a second pane
 *  in the parent's session on every restart). Gated on `forkOf`, which only
 *  loomux's own fork gesture sets: a human's `--resume=<id>` line is not a fork
 *  and is untouched. Program-agnostic on purpose — it asks what the line
 *  NAMES, which `sessionIdFromCommand` already answers per CLI. */
export function forkLineNamesParent(
  command: string | null,
  argv: string[] | null,
  forkOf: string | null
): boolean {
  return !!forkOf && sessionIdFromCommand(command, argv) === forkOf;
}

/** Whether a fork of this CLI names its CHILD's session id on the line — so
 *  the pane can record that id from its first turn. pi always; claude per live
 *  check L1 (`FORK_PREMINTS_CHILD_ID`); codex and opencode never, their child's
 *  id being the vendor's to mint and the reconciler's to learn. A line with no
 *  recorded program falls back to claude, as `agentForkCommand` does. */
export function forkPremintsChild(program: string | null | undefined): boolean {
  const seam = program ? forkSeamOf(program) : FORK_SEAMS.claude;
  if (!seam) return false;
  switch (seam.kind) {
    case "flag":
      return seam.premintsChild;
    case "parentFlag":
      return true;
    case "subcommand":
    case "slash":
      return false;
  }
}

/** Excise every occurrence of a VALUELESS fork token (claude `--fork-session`
 *  by default, opencode `--fork`) from a command STRING — the same
 *  whitespace-preserving, one-leading-space-absorbing contract as
 *  `stripSessionFlagsFromCommand`, and simpler for one reason: the flag takes
 *  no value, so nothing following it is ever consumed. */
function stripForkSessionFromCommand(command: string, flag: string = CLAUDE_FORK_FLAG): string {
  const tokens = tokenizeWithPositions(command);
  const dropRanges: Array<[number, number]> = [];
  for (const t of tokens) {
    if (command.slice(t.start, t.end) !== flag) continue;
    let dropStart = t.start;
    if (dropStart > 0 && /\s/.test(command[dropStart - 1])) dropStart -= 1;
    dropRanges.push([dropStart, t.end]);
  }
  if (!dropRanges.length) return command;
  let result = "";
  let cursor = 0;
  for (const [s, e] of dropRanges) {
    result += command.slice(cursor, s);
    cursor = e;
  }
  return result + command.slice(cursor);
}

/** The argv twin — every occurrence dropped, nothing following it consumed. */
function stripForkSessionFromArgv(tokens: string[], flag: string = CLAUDE_FORK_FLAG): string[] {
  return tokens.filter((t) => t !== flag);
}

/** One CLI's session-identity grammar, as the fork builders need it (#3318
 *  F2): how to strip a recorded line down to its non-session flags, what a
 *  FORK of `parent` appends to that, and what a plain RESUME of `id` appends —
 *  the latter being what a discharged fork record becomes.
 *
 *  Keyed by program, not by seam kind, because what gets stripped is each
 *  CLI's own session vocabulary (`OPENCODE_SESSION_FLAG_NAMES`, codex's
 *  subcommands, …), which is a per-CLI fact the seam does not carry. A program
 *  this knows nothing about takes claude's row — the fallback
 *  `agentResumeCommand` has always used, and `agentForkCommand` refuses an
 *  unforkable program before it ever gets here. */
interface ForkGrammar {
  bareCommand(command: string): string;
  bareArgv(argv: string[]): string[];
  forkTail(parent: string, child: string): string[];
  resumeTail(id: string): string[];
}

function forkGrammarOf(program: string | null): ForkGrammar {
  switch (program === null ? "claude" : normalizeAgentProgram(program)) {
    case "opencode":
      return {
        bareCommand: (c) => stripForkSessionFromCommand(stripSessionFlagsFromCommand(c, OPENCODE_SESSION_FLAG_NAMES), "--fork"),
        bareArgv: (a) => stripForkSessionFromArgv(stripSessionFlagsFromArgv(a, OPENCODE_SESSION_FLAG_NAMES), "--fork"),
        forkTail: (parent) => ["--session", parent, "--fork"],
        resumeTail: (id) => ["--session", id],
      };
    case "codex":
      return {
        bareCommand: (c) => stripCodexSubcommandFromCommand(stripCodexResumeFromCommand(c), "fork"),
        bareArgv: (a) => stripCodexSubcommandFromArgv(stripCodexResumeFromArgv(a), "fork"),
        forkTail: (parent) => ["fork", parent],
        resumeTail: (id) => ["resume", id],
      };
    case "copilot":
      // #3898: a typed fork. The LINE is copilot's plain resume of the parent —
      // `=` form, as `agentResumeCommand` emits it (#458) — and the fork is
      // `/fork <marker>` typed into the new pane after it boots, so `forkTail`
      // ignores the child: copilot names it, and the marker is how it is
      // learned. `resumeTail` is the discharged record's resume of the child.
      return {
        bareCommand: (c) => stripSessionFlagsFromCommand(c, SESSION_FLAG_NAMES),
        bareArgv: (a) => stripSessionFlagsFromArgv(a, SESSION_FLAG_NAMES),
        forkTail: (parent) => [`--resume=${parent}`],
        resumeTail: (id) => [`--resume=${id}`],
      };
    case "agy": // #3919: a typed `/fork`, as copilot's is; the line is agy's plain resume of the parent
      return { bareCommand: agyBareCommand, bareArgv: agyBareArgv, forkTail: (p) => [AGY_CONVERSATION_FLAG, p], resumeTail: (id) => [AGY_CONVERSATION_FLAG, id] };
    case "pi": {
      // `--fork` takes a value on pi, so it is excised by the value-consuming
      // flag excision beside the session flags rather than as a bare token.
      const names = [...PI_SESSION_FLAG_NAMES, "--fork"];
      return {
        bareCommand: (c) => stripSessionFlagsFromCommand(c, names),
        bareArgv: (a) => stripSessionFlagsFromArgv(a, names),
        forkTail: (parent, child) => ["--session-id", child, "--fork", parent],
        resumeTail: (id) => ["--session-id", id],
      };
    }
    default:
      return {
        bareCommand: (c) => stripForkSessionFromCommand(stripSessionFlagsFromCommand(c, SESSION_FLAG_NAMES)),
        bareArgv: (a) => stripForkSessionFromArgv(stripSessionFlagsFromArgv(a, SESSION_FLAG_NAMES)),
        forkTail: (parent, child) => [...forkIdFlags(parent, child).argv, CLAUDE_FORK_FLAG],
        resumeTail: (id) => ["--resume", id],
      };
  }
}

/** The id flags a fork line carries — the L1 two-arm choice, as a pure
 *  function of one boolean, so BOTH arms are executable by a test.
 *
 *  `premint` defaults to `FORK_PREMINTS_CHILD_ID`, which is what production
 *  passes; a test overrides it to exercise the arm the shipped constant does
 *  not select. Without this the learned arm was unreachable from any test — a
 *  module constant cannot be flipped at runtime — so the flip the human is
 *  invited to make after live check L1 would have shipped an untested line
 *  builder (review round 1, rev-final N2).
 *
 *  Pre-mint: `--session-id <child> --resume <parent>`, so the child's id is
 *  known before it boots. Learned: `--resume <parent>` alone, and the child's
 *  id is whatever claude mints. Either way the PARENT is what `--resume`
 *  names — that half is documented and neither arm changes it. */
export function forkIdFlags(
  parentSessionId: string,
  childSessionId: string,
  premint: boolean = FORK_PREMINTS_CHILD_ID
): { command: string; argv: string[] } {
  return premint
    ? {
        command: `--session-id ${childSessionId} --resume ${parentSessionId}`,
        argv: ["--session-id", childSessionId, "--resume", parentSessionId],
      }
    : {
        command: `--resume ${parentSessionId}`,
        argv: ["--resume", parentSessionId],
      };
}
/** Build the command that opens a FORK of `parentSessionId` — a new session
 *  starting as a copy of that one's conversation, with the original untouched
 *  (#3318 F1).
 *
 *  `null` for a CLI loomux cannot fork (`canForkCli`), so a caller that reaches
 *  here with the wrong pane gets nothing rather than a line whose flag that CLI
 *  does not know. The menu refuses such a pane before this is ever called; this
 *  is the second half of the same rule, at the site that would have to build
 *  the broken line.
 *
 *  `childSessionId` is the id loomux minted for the child, read only where the
 *  CLI's fork names its child (`forkPremintsChild`): pi always, claude on the
 *  PRE-MINT arm (`FORK_PREMINTS_CHILD_ID`). claude's learned arm, codex and
 *  opencode ignore it and name only the parent. Both claude arms are built and
 *  both are pinned, because which is correct is live check L1 and the human is
 *  the one who can run it.
 *
 *  Every recorded session identity is excised first, exactly as
 *  `agentResumeCommand` does and for the same reason — a pane forked twice
 *  would otherwise carry two `--resume`s — and so is any fork token already on
 *  the line, so forking a pane that is itself a fork emits one rather than two. */
export function agentForkCommand(
  command: string | null,
  argv: string[] | null,
  parentSessionId: string,
  childSessionId: string
): { command?: string; argv?: string[] } | null {
  const program = programFromRestore(command, argv);
  // A line with no recorded program at all falls back to claude, the same
  // assumption `agentResumeCommand`'s final fallback makes and for the same
  // reason: every session this project mints an id for today is claude's.
  if (program !== null && !canForkCli(program)) return null;
  // #3318 F2: each CLI's own grammar — claude and opencode append a token,
  // codex takes the subcommand slot, pi names the child and the parent — on a
  // line stripped of every session identity AND every fork token first, so a
  // fork of a fork forks the pane it was asked to, once.
  const grammar = forkGrammarOf(program);
  const tail = grammar.forkTail(parentSessionId, childSessionId);
  if (command && command.trim()) {
    return { command: `${grammar.bareCommand(command)} ${tail.join(" ")}` };
  }
  if (argv && argv.length) {
    return { argv: [...grammar.bareArgv(argv), ...tail] };
  }
  return { command: `claude ${tail.join(" ")}` };
}

/** Name the pane a fork opens (#3318 F1) — the source's name with a `(fork)`
 *  suffix, and a counter from the second fork of the same source onward.
 *
 *  Forking a fork does NOT nest the suffix (`x (fork) (fork)`): the second
 *  suffix is replaced, so a chain of side quests off one session reads
 *  `x (fork)`, `x (fork 2)`, `x (fork 3)` rather than growing a word per
 *  generation. The number is the SOURCE's, not a global counter — this
 *  function is pure and sees one name — so two forks of the same pane can
 *  collide on a name. That is deliberate: pane names are a human label, not an
 *  identity (the session id is), and every pane in this app is renameable. */
export function forkPaneName(sourceName: string): string {
  const m = /^(.*?)\s*\(fork(?: (\d+))?\)$/.exec(sourceName.trim());
  if (!m) return `${sourceName.trim()} (fork)`;
  const base = m[1];
  const n = m[2] ? Number(m[2]) : 1;
  return `${base} (fork ${n + 1})`;
}

/** Discharge the ONE-SHOT fork flag for the PERSISTED record (#3318 F1) — the
 *  argued carve-out of `docs/design/session-id-learning.md` B3.
 *
 *  A fork flag is consumed at the fork spawn and must never be replayed: a
 *  recorded `--fork-session` line re-forks on every restart, minting a fresh
 *  session each boot and losing whatever the human did in the pane — which is
 *  exactly what B3 forbade a LEARNED id from papering over. B3's chosen fix was
 *  EXCLUSION rather than rewriting the line, because rewriting would override a
 *  human's own explicit `--fork-session` intent. **That argument does not reach
 *  a line loomux built**, and this function is narrowed to exactly that case:
 *
 *   - `forkOf` non-null is the whole gate. It is set only by loomux's own fork
 *     gesture, so a human-typed `--fork-session` pane (`forkOf === null`)
 *     comes back byte-identical and B3's exclusion continues to govern it,
 *     unchanged.
 *   - With a known `sessionId`, the record becomes the plain `--resume <id>`
 *     line for the child — no fork flag, nothing to re-fork.
 *   - With NO id (the learned arm, where nothing has learned one yet), the fork
 *     flag AND the parent's `--resume` are both dropped, leaving a line that
 *     starts a genuinely fresh session. Keeping the `--resume <parent>` would
 *     be worse than dropping it: two panes resumed into one session id is the
 *     interleaved-transcript corruption claude's own docs describe, not a
 *     degraded restore.
 *
 *  Pure, and byte-identical out for every input it does not govern — the same
 *  `#442` property the rest of this module holds. */
export function forkRecordCommand(
  command: string | null,
  argv: string[] | null,
  sessionId: string | null,
  forkOf: string | null
): { command: string | null; argv: string[] | null } {
  if (!forkOf) return { command, argv };
  // #3898: a typed fork's line carries no token — it is the plain resume of
  // the parent, which is just as one-shot: replayed, it would open a second
  // pane in the parent's session on every restart.
  if (!hasForkSession(command, argv) && !forkLineNamesParent(command, argv, forkOf)) {
    return { command, argv };
  }
  // Both representations are rewritten INDEPENDENTLY, not routed through
  // `agentResumeCommand` — that function answers with whichever ONE of the two
  // it preferred, which is right for building a launch and wrong for a capture:
  // a pane records both, and returning one would silently delete the other half
  // of its own restore record.
  //
  // #3318 F2: in the CLI's OWN grammar — a discharged codex fork resumes with
  // the `resume` subcommand, an opencode one with `--session`, a pi one with
  // `--session-id` — so the record is that CLI's plain resume of the child.
  const grammar = forkGrammarOf(programFromRestore(command, argv));
  const bare = (c: string | null): string | null => (c && c.trim() ? grammar.bareCommand(c) : c);
  const bareArgv = (a: string[] | null): string[] | null => (a && a.length ? grammar.bareArgv(a) : a);
  const strippedCommand = bare(command);
  const strippedArgv = bareArgv(argv);
  if (!sessionId) return { command: strippedCommand, argv: strippedArgv };
  const tail = grammar.resumeTail(sessionId);
  return {
    command: strippedCommand?.trim() ? `${strippedCommand} ${tail.join(" ")}` : strippedCommand,
    argv: strippedArgv?.length ? [...strippedArgv, ...tail] : strippedArgv,
  };
}

/** Extract the session id a CUSTOM command line names, for ADOPTING it as the
 *  pane's recorded session id (#440 D1/D1c) — a human-typed `claude --resume
 *  <id>` or `claude --session-id <id>` line already names its own session, so
 *  loomux can learn it without minting anything or rewriting the line.
 *
 *  Unlike `sessionIdFromCommand` above (used UNGUARDED for orchestration
 *  capture, where the command line is backend-built and never carries
 *  `--fork-session`), this refuses to adopt when `--fork-session` is also
 *  present: per the CLI reference (`--fork-session` — "When resuming, create a
 *  new session ID instead of reusing the original"), the id named on the line
 *  is NOT the id the running process ends up with, so adopting it would record
 *  a wrong id — worse than recording none, since a wrong id silently resumes
 *  into the wrong (or someone else's) transcript next boot.
 *
 *  `forkOf` (#3898) closes the same hole for a TYPED fork, whose line carries
 *  no fork token at all — `copilot … --resume=<parent>` — so only the pane's
 *  own `forkOf` can say the id it names is the parent's (`forkLineNamesParent`).
 *  Defaulted, so a caller with no fork in hand reads exactly as before. */
export function adoptableSessionId(
  command: string | null,
  argv: string[] | null,
  forkOf: string | null = null
): string | null {
  if (hasForkSession(command, argv)) return null;
  if (forkLineNamesParent(command, argv, forkOf)) return null;
  return sessionIdFromCommand(command, argv);
}

/** Normalize a launch command's first token into the bare CLI program name
 *  (#457, closing #452's concrete named case): strips a directory prefix
 *  (`C:\tools\copilot.exe` → `copilot.exe`, `/usr/local/bin/claude` →
 *  `claude`) and a trailing executable extension (`.exe`/`.cmd`/`.bat`,
 *  case-insensitive — Windows PATH resolution accepts any of them), then
 *  lowercases. Without this, a path-qualified or `.exe`-suffixed command
 *  silently fails every `=== "claude"`/`=== "copilot"` check downstream —
 *  per-CLI restore behavior (the autopilot watcher, the D2 resume-candidate
 *  card, `Pane.agentCli`) just doesn't apply, with no error, for a pane that
 *  is unambiguously one of those two CLIs.
 *
 *  This is the ONE place that answers "what CLI program does this raw first
 *  token name" — `programFromRestore` below, `main.ts`'s D2 dormant-card
 *  sniff, and `Pane.agentCli` (`pane.ts`) all call it now rather than each
 *  re-deriving the same first-token-lowercased logic independently (#452:
 *  three duplicate, and until now identically-incomplete, derivations). Not
 *  a full #452 convergence — the quoting/tokenizing grammar
 *  (`QUOTED_OR_BARE_VALUE`) is a different axis, already converged per #471,
 *  and the D2 card's OWN `.command`-vs-`.argv` extraction and the launcher's
 *  `plan.command.split(/\s+/)[0]` probe step are untouched — this only
 *  converges what happens to an already-extracted raw token. */
export function normalizeAgentProgram(raw: string): string {
  const base = raw.split(/[\\/]/).pop() ?? raw;
  return base.replace(/\.(exe|cmd|bat)$/i, "").toLowerCase();
}

/** The CLI program a restored `command`/`argv` would invoke. Used (#456) to
 *  tell whether a `resume-agent`/`fresh-agent`/`dormant-agent` restore
 *  action is a copilot pane, so the autopilot-dialog watcher can be wired in
 *  for it the same way a fresh launch gets it. */
export function programFromRestore(command: string | null, argv: string[] | null): string | null {
  const first = command?.trim().split(/\s+/)[0] || argv?.[0];
  return first ? normalizeAgentProgram(first) : null;
}

/** Which session-STORE CLI a launch command names, or null when it names none
 *  — `Pane.agentCli`'s body, moved here (#722) so it is unit-testable and so
 *  this file's single first-token derivation is followed by a single
 *  membership test, rather than that set being spelled a second time in
 *  `pane.ts` (the #452 theme this module already carries for the derivation
 *  itself).
 *
 *  The set is exactly `Cli` — `SessionInfo["source"]`, the CLIs loomux can
 *  scan sessions for — and that identity is the point rather than a
 *  coincidence: this answer is matched against `listSessions()` rows, so a CLI
 *  the scanner lists but this returns `null` for is a pane that can never
 *  adopt the session sitting in the sidebar under its own cwd. Everything else
 *  — gemini, a plain shell, a program loomux does not know — is null, because
 *  there is no store to match it against. (codex was the first example in that
 *  list until #2515 C2 gave it a store to match against; it is now one of the
 *  five, which is exactly the coupling this doc describes rather than an
 *  exception to it.) */
export function sessionCliFromCommand(command: string | null | undefined): Cli | null {
  const first = command?.trim().split(/\s+/)[0];
  if (!first) return null;
  const program = normalizeAgentProgram(first);
  return program === "claude" ||
    program === "copilot" ||
    program === "opencode" ||
    program === "pi" ||
    program === "codex" ||
    program === "agy"
    ? program
    : null;
}

/** Whether a restored copilot pane's command/argv actually carries
 *  `--autopilot`, and so needs the fail-soft dialog watcher a fresh launch
 *  gets (#456 review NB1) — checked across BOTH representations
 *  unconditionally, the same asymmetry guard `hasForkSession` above uses:
 *  `programFromRestore` already falls back to argv when there's no string
 *  command, so the flag check has to scan the same ground or an argv-only
 *  copilot autopilot pane would silently skip the watcher (latent today —
 *  solo copilot panes are always command-string — but not by design).
 *  Single source for the three identical inline checks that used to live in
 *  `main.ts`'s `resume-agent`/`fresh-agent`/`dormant-agent` cases. */
export function shouldWatchCopilotOnRestore(command: string | null, argv: string[] | null): boolean {
  if (programFromRestore(command, argv) !== "copilot") return false;
  const hasAutopilot = (tokens: string[]): boolean => tokens.includes("--autopilot");
  if (command && command.trim() && hasAutopilot(command.trim().split(/\s+/))) return true;
  if (argv && argv.length && hasAutopilot(argv)) return true;
  return false;
}

/** The runtime backstop decision (#194 BUG-1): a resumed agent pane whose PTY
 *  just exited — should we respawn it FRESH in place instead of stranding a dead
 *  pane? Yes for any UNEXPECTED non-zero exit — a `--resume` against a missing/
 *  deleted transcript exits non-zero ("No conversation found …"), and any other
 *  resume-time CLI failure is handled the same honest way. A loomux-initiated kill
 *  (`expected`) or a clean exit (0, the human quit the resumed session) is left
 *  alone. Pure so the caller can unit-test it; the caller makes it one-shot so a
 *  fresh respawn (which is not a resume) never loops. */
export function shouldRespawnFresh(exit: { exit_code: number | null; expected: boolean }): boolean {
  return !exit.expected && exit.exit_code !== null && exit.exit_code !== 0;
}

/** One `grid.openPane` call in a layout rebuild — enough to reconstruct ANY
 *  nested split tree, including telling a 2×2 grid apart from four stacked panes
 *  (which a flat leaf list cannot).
 *
 *  - `relativeTo` — the index (into the returned array) of an EARLIER step whose
 *    pane is the anchor this one splits from; null for the first pane, which
 *    fills the empty grid (`dir`/`relativeTo` are then ignored). This anchor is
 *    what a flat `{dir, weight}[]` dropped, making nested layouts unreconstructible.
 *  - `dir` — the split direction to open in. Only the SECOND+ child of a split
 *    carries its split's direction; the split's first child is an anchor reused
 *    from an earlier step, never re-opened.
 *  - `weights` — the flex-grow chain from the inserted subtree's OUTERMOST slot
 *    down its left spine to this entry leaf (length 1 for a plain leaf child).
 *    `grid.openPane` resets flex to equal shares as it splits, so restore applies
 *    these afterward: the outermost entry is the weight of the (possibly new)
 *    split element this insertion creates, and each deeper entry is the weight one
 *    level in — exactly the values `grid.layoutSnapshot()` would read back. This
 *    is how the saved 25/75 divider drag survives instead of snapping to 50/50.
 *
 *  A serialize → planLayoutRestore → replay round-trip is structure- AND
 *  weight-identical; test/panerestore.test.ts pins that with a pure model of
 *  grid's `insertBeside`. */
export interface RestoreOpenStep {
  action: RestoreAction;
  relativeTo: number | null;
  dir: "row" | "column";
  weights: number[];
  /** The human's watch on this leaf (#3319), carried BESIDE the action rather
   *  than inside it.
   *
   *  `RestoreAction` is a union of nine arms, every one of which describes how
   *  to bring a pane BACK — what to spawn, what to resume, what to leave
   *  dormant. A watch describes none of that: it is true or false of any arm,
   *  it is applied to the pane after it exists, and threading it through all
   *  nine would be nine chances to forget it for one fact that does not vary by
   *  arm. It rides the step, which is already the per-leaf envelope. */
  watched: boolean;
}

/** The pane at a subtree's entry (its leftmost leaf) — the one leaf a split's
 *  first child contributes as the anchor its siblings open relative to. */
function entryLeafPane(node: PersistedLayoutNode): PersistedPane {
  return node.kind === "leaf" ? node.pane : entryLeafPane(node.children[0]);
}

/** The flex-grow chain from a node's own slot down its left spine to the entry
 *  leaf: `[node.weight, firstChild.weight, …, entryLeaf.weight]`. Carries every
 *  split weight the old flat list discarded (only leaf weights survived it). */
function entryWeightChain(node: PersistedLayoutNode): number[] {
  return node.kind === "leaf"
    ? [node.weight]
    : [node.weight, ...entryWeightChain(node.children[0])];
}

/** Flatten a persisted layout tree into the ordered `grid.openPane` plan that
 *  rebuilds it EXACTLY. Pure tree walk (no live panes, no DOM): the first child
 *  of each split stays put as the anchor, and its siblings open beside it in the
 *  split's direction — so a split's direction and its subtree's weights ride on
 *  the sibling steps, never collapsing distinct nestings into one sequence.
 *  main.ts turns each step into `grid.openPane(opts, dir, relativeTo)` and then
 *  applies the `weights`. */
export function planLayoutRestore(
  layout: PersistedLayoutNode,
  resumable?: SessionResumable
): RestoreOpenStep[] {
  const steps: RestoreOpenStep[] = [
    {
      action: planPaneRestore(entryLeafPane(layout), resumable),
      relativeTo: null,
      dir: "row",
      weights: entryWeightChain(layout),
      watched: entryLeafPane(layout).watched,
    },
  ];
  const expand = (node: PersistedLayoutNode, anchorIndex: number): void => {
    if (node.kind === "leaf") return;
    // c0 keeps the anchor slot; c1..cn open beside it in this split's direction.
    // Each sibling anchors to the PREVIOUS one, not to c0: grid.insertBeside
    // splices a same-direction sibling in AFTER its anchor, so anchoring every
    // child to c0 would replay [A,B,C,D] as [A,D,C,B]. Walking the anchor forward
    // keeps insertion order.
    const childAnchors = [anchorIndex];
    for (let i = 1; i < node.children.length; i++) {
      const prevAnchor = childAnchors[i - 1];
      childAnchors.push(steps.length);
      steps.push({
        action: planPaneRestore(entryLeafPane(node.children[i]), resumable),
        relativeTo: prevAnchor,
        dir: node.dir,
        weights: entryWeightChain(node.children[i]),
        watched: entryLeafPane(node.children[i]).watched,
      });
    }
    // Recurse to subdivide every child (a child that is itself a split gets its
    // own siblings opened relative to the anchor we just recorded for it).
    node.children.forEach((child, i) => expand(child, childAnchors[i]));
  };
  expand(layout, 0);
  return steps;
}

// ---------- #361 whole-group resume: locating the resumed pane ----------

/** Just enough of a live pane to decide whether it's the one a just-resumed
 *  session id belongs to — a plain-data projection, not a live `Pane`, so the
 *  decision below can be unit-tested without a DOM or a grid. */
export interface ResumedPaneCandidate {
  isDormant: boolean;
  sessionId: string | null;
}

/** Pick which candidate a just-resumed session id actually belongs to, among
 *  every pane currently in the tab (`main.ts`'s `resumeDormantGroup` maps
 *  `ws.grid.allPanes()` to this shape and calls it, once `resumeOrchSession`
 *  resolves — the pane itself isn't returned, only the group id, so it has to
 *  be located by scanning afterward).
 *
 *  MUST exclude dormant candidates. The tab's own dormant ORCH placeholder
 *  for this same member carries the IDENTICAL captured session id — that's
 *  the whole point of a captured record (`planPaneRestore`'s `dormant-group`
 *  case, above) — and it is still in the tree at the moment this runs (the
 *  placeholder cleanup happens later, after every member has been resumed).
 *  An unfiltered first-match would find that stale placeholder before the
 *  real, freshly-resumed pane; returning `-1` in that case (rather than the
 *  placeholder's index) is the one behavior this function exists to pin —
 *  see `test/panerestore.test.ts`'s dormant-shadow case, which fails on a
 *  version of this predicate that doesn't check `isDormant`. */
export function findResumedPaneIndex(
  candidates: readonly ResumedPaneCandidate[],
  sessionId: string
): number {
  return candidates.findIndex((p) => !p.isDormant && p.sessionId === sessionId);
}
