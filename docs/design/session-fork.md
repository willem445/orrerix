# Forking a session (issue #3318)

From a live agent pane, open a **new** pane whose session starts as the vendor's
own fork of the source's conversation at this moment, in the source's own
directory, without disturbing the source. Slice **F1** shipped that gesture for
**Claude Code alone**, on a standalone (Solo) pane. Slice **F2** adds codex, pi and
opencode, and the F1 residuals #3331 names. The rejoin
slice (F3) is dropped at the human's direction. Slice **F5** (#3368) names a fork
as it is made and derives its lineage for the session browser and the pane
header. **#3898** (the F4 copilot slice) forks copilot by TYPING its interactive
`/fork` into a new Solo pane — see [copilot: a typed fork](#copilot-a-typed-fork-3898);
live check L4 is the human's.

This note carries the survey citations both slices rest on, the argued carve-out
of [session-id-learning.md](session-id-learning.md) B3, the live checks (L1 still
the human's; L2 and L3 answered from the vendors' own code in F2), and every
public contract the feature changed.

## Why the vendor's fork and not a file copy

The issue's first candidate was copying Claude Code's
`~/.claude/projects/<slug>/<session>.jsonl`. The vendor's own reference rules it
out, on three counts, and the survey on #3318 records each:

1. "The entry format is internal to Claude Code and changes between versions, so
   scripts that parse these files directly can break on any release."
2. The cross-project id search "resolves the ID only when exactly one other
   project holds a transcript with messages for it, so a hand-copied duplicate
   makes Claude Code report not-found rather than resume an arbitrary copy" — a
   copy under the same id is actively *refused*.
3. A copy under a new filename would still carry the old id in every entry, and
   the format being internal makes that unverifiable.

`--fork-session` exists so nobody has to do any of this. **Decision: the native
fork only, for every CLI, ever.**

What a fork loses relative to the in-session `/branch` command is per-session
permission grants — "Allow for this session" approvals are not carried when the
fork runs as a new process, so it re-asks — and the launch flags, which orrerix
already re-passes on every resume anyway. That first half is the survey's
reading of Claude Code's own reference (recorded on
[#3318's findings comment](https://github.com/willem445/orrerix/issues/3318#issuecomment-5768238045),
checked 2026-09-21), **not something loomux has observed**: constraint 3 rules
out running a real claude to confirm it. It costs nothing if wrong — a fork that
*did* carry the grants would simply prompt less — so it is stated for the
reader's expectations rather than relied on by any code, and the human's L1 run
is the cheapest place to confirm it in passing.

## The per-CLI table

`CliCaps.fork: ForkSeam` (`crates/loomux-engine/src/model.rs`) is the one place
that answers "does this vendor have a fork, and what is it spelled". Data, not a
branch (CLAUDE.md constraint 8), and `canForkCli` (`src/panerestore.ts`) is the
single predicate a gesture asks.

| CLI | row | the fork line | child id | why |
| --- | --- | --- | --- | --- |
| **claude** | `Flag { flag: "--fork-session", premints_child: L1 }` | the resume line + `--fork-session` | pre-minted (L1 arm) | documented: "When resuming, create a new session ID instead of reusing the original" (CLI reference, checked 2026-09-21) |
| **opencode** | `Flag { flag: "--fork", premints_child: false }` | `--session <parent> --fork` | learned by the store watcher | documented: "Fork the session when continuing (use with `--continue` or `--session`)"; read at the pinned tag `v1.18.25` (also the installed build): `cli/cmd/tui.ts` refuses `--fork` without `--session`/`--continue`, and the TUI calls `session.fork` once sync completes |
| **codex** | `Subcommand("fork")` | `fork <parent>` in `resume <id>`'s slot, last on the line | learned by the store watcher | `codex fork [SESSION_ID]` — `cli/src/main.rs` at the pin `rust-v0.153.4` (`Subcommand::Fork`, `ForkCommand`); the TUI resolves a fork's cwd through the same `resolve_cwd_for_resume_or_fork` a resume uses, so the resume line's `-C` does the same work |
| **pi** | `ParentFlag("--fork")` | `--session-id <child> --fork <parent>` | pre-minted, always | `--fork <path\|id>` ("Fork a session file or partial session ID into a new session"), and L2 answered below from the installed package |
| **omp** (#3983) | `ParentFlag("--fork")` | `--session-id <child> --fork <parent>` | pre-minted, always | read from omp's source: `--fork` takes the `--session-id` child id and refuses a used one. See [omp.md](omp.md). Live check is the human's |
| **copilot** | `Slash("/fork")` | the plain resume of the parent (`--resume=<parent>`) in a NEW Solo pane, then `/fork <marker>` TYPED into that pane | learned by the reconciler, by the marker as the session's name | no argv fork exists (command reference, checked 2026-11-17: the option table has none). `/fork [NAME]` is documented as "Fork the current session into a new session, optionally with a name. Usable while the agent is running—the source session keeps working in the background" — so the pane that types it becomes the child, and it is typed into a new pane, never the source. See [copilot: a typed fork](#copilot-a-typed-fork-3898); live check L4 is the human's |
| **gemini** | `None` | — | — | documented *not* to exist: the command reference lists `/chat save\|resume\|list\|delete\|share` and `/resume`, and no fork |

**Five variants, because the five vendors spell a fork four ways.** A flag with
no value on the resume line (claude, opencode); a subcommand in the resume
subcommand's slot (codex); a flag carrying the PARENT beside the CLI's own
open-or-create id flag naming the CHILD (pi); and no line spelling at all — a
command typed into the pane after it boots (copilot, #3898). Each line row is pinned by a test that
builds the fork line and the same CLI's resume (or, for pi, fresh) line and
asserts they differ in exactly the documented token(s) — the codex, opencode and
pi tests beside F1's claude test in `test/panerestore.test.ts` — and the argv
form is pinned to fork the same way as the command-line form.
copilot's row has no line to pin against its resume; its line IS the resume,
and what is pinned instead is that the typed command stays off it.

The frontend holds a mirror of the four rows (`FORK_SEAMS`, `src/panerestore.ts`),
because a Solo fork builds its line there.
`the frontend's fork table agrees with the engine's CliCaps rows, row by row`
(`test/panerestore.test.ts`) reads the Rust table off disk, with a population
control that every row was parsed, and requires each forkable row's token to be
on the line the frontend emits — or, for a `Slash` row, to be the command the
frontend types and to be absent from the line — so a row cannot move on one
side alone.

### L2 and L3, answered from the vendors' own code

**L2 — does `pi --fork <old> --session-id <new> --session-dir <d>` compose?**
Yes, read from the INSTALLED package (`@earendil-works/pi-coding-agent` 0.85.1,
`dist/main.js`, per the `agent-cli-reference` skill's installed-build rule):
`validateForkFlags` refuses `--fork` beside `--session`, `--continue`, `--resume`
and `--no-session`, and NOT beside `--session-id`; `createSessionManager` then
calls `SessionManager.forkFrom(source, cwd, sessionDir, { id: sessionId })`,
which writes the child's header under exactly that id and refuses up front
("Session already exists with id …") if one already exists. So the **exact-id
arm ships** for pi and the flat-dir baseline watcher the plan designed as a
fallback is not built: pi's fork is as exact as its resume, and needs no
watcher. The parent must have a session file (pi writes one on the first
assistant response), or pi exits with "No session found" — a loud failure, not
a silent fresh session.

**L3 — does `opencode --session <id> --fork` set `parent_id` on the new row?**
No, read from `session/session.ts` at `v1.18.25`: `Session.fork` creates the
new row through `createNext` with no `parentID`, then copies the messages. So a
fork is a TOP-LEVEL session: the store watcher sees it as a new session in its
directory, and the subagent spend rollup (which follows `parent_id`) never folds
the fork's spend into its parent's.

Both are source readings, not runs — constraint 3 forbids loomux spawning a real
CLI — and both are labelled against the version read.

## The child's id, and live check L1

A fork needs two session ids: the **parent** (what is being forked) and the
**child** (what the fork becomes). claude's reference settles the first and is
silent on the second.

`--session-id` pre-assigns an id; `--fork-session` "create[s] a new session ID
instead of reusing the original". Whether
`--session-id <new> --resume <old> --fork-session` **composes** — whether the
"new" id is the one loomux named — is documented nowhere, and CLAUDE.md
constraint 3 forbids loomux spawning a real claude to find out.

So both arms are built, and one bit chooses between them:

- **Pre-mint arm** (`CLAUDE_FORK_PREMINTS_CHILD_ID = true`, what F1 ships):
  `claude --session-id <child> --resume <parent> … --fork-session`. The child's
  id is known before it boots, so a forked pane has an exact recorded identity
  from its first turn, exactly like every other claude pane.
- **Learned arm** (`false`): `claude --resume <parent> … --fork-session`, and the
  child's id is whatever claude mints. Correct under *either* answer to L1, and
  it costs the child's identity: claude takes no session baseline
  (`premints_session_id` is true for it), so nothing learns that id. The human
  ran F1 and kept the pre-mint arm, so F2 did not add a claude baseline.

**L1 is the human's to run**, and this is the one thing about the claude arm
that needs confirming rather than reviewing:

> Does `claude --session-id <new> --resume <old> --fork-session` produce a
> session whose id is `<new>`?

If **yes**, nothing changes. If **no**, flip `CLAUDE_FORK_PREMINTS_CHILD_ID` to
`false` (and its frontend mirror `FORK_PREMINTS_CHILD_ID`, which a
source-reading test keeps equal to it).

**That flip is a real one-line edit on both sides, and it is pinned as such.**
Every reader selects its arm by reading the constant, never by inferring one
from what a caller passed. The constant is carried on claude's ROW as
its seam's `premints_child`. `agentForkCommand` reads the frontend mirror
through `forkIdFlags`. The tests that keep it honest read the same constant and
require the emitted line to agree with it, so a builder that ignored the
constant reddens **once the constant is flipped** — at the shipped `true` the
two shapes coincide byte for byte, so a revert to caller-selection stays
invisible until the flip, which is exactly when it would do harm (the residual
#3331 item 3 records). `forkIdFlags` takes the bit as a parameter so **both** arms are
executed by a test rather than only the one the shipped value selects.

**The failure is bounded and stated rather than silent.** With L1 false and the
flag left true, the pane really *is* a fork of the right parent — that half is
documented — and only its *recorded* id is another session's. A later restart
then resumes the parent's fork-point rather than the child, and the pane's own
work since is not reachable from loomux. It is not a wrong-transcript write and
not a loss of the parent; it is a restore that lands one branch over.

## The one-shot rule — an argued carve-out of B3

[session-id-learning.md](session-id-learning.md) **B3** says a `--fork-session`
line must never acquire a *learned* id, and chose **exclusion** over stripping
the flag, because "overriding the human's explicit `--fork-session` intent by
silently dropping the flag felt like a second instance of the exact objection
that already bars rewriting a command line the human owns".

That argument is about a line **the human owns**. An orrerix-built fork line is
different in exactly the way that matters, and the carve-out covers only that
case:

- **The fork token is one-shot.** It is consumed at the fork spawn. A recorded
  fork line re-forks on *every* restart, minting a fresh session each boot and
  losing whatever the human did in that pane — which is the same harm B3 refused
  to paper over with a learned id, arriving by the other road.
- **`PersistedPane.forkOf` is the gate, and it is not the token's presence.**
  Only loomux's own fork gesture sets it. `forkRecordCommand`
  (`src/panerestore.ts`) rewrites the record **only** for a pane that field marks,
  so a human-typed fork line still comes back byte-identical and B3's exclusion
  continues to govern it, unchanged. That is pinned from both poles:
  `a_fork_line_never_persists_its_fork_flag` and the B3 control beside it.
- **What gets written — in each CLI's own grammar (F2).** With the child's id
  known, the record is that CLI's plain resume of the CHILD: `--resume <child>`
  on claude, `--session <child>` on opencode, `--session-id <child>` on pi,
  `resume <child>` on codex — no fork token (pi's with its value), nothing to
  re-fork. With no id yet (claude's learned arm; a codex or opencode fork the
  reconciler has not matched), the fork token *and* the parent's session are both
  dropped, leaving a fresh-session line: keeping the parent's would be two panes
  resumed into one session id, which is the interleaved transcript claude's docs
  describe, not a degraded restore.
- **It is idempotent**, which is what makes it safe on *every* capture rather
  than on a special one: a record already discharged comes back unchanged.
- **A typed fork's line carries no token at all (#3898)**: copilot's fork pane
  runs `copilot … --resume=<parent>`, the plain resume, and the fork is typed
  in afterwards. So the token scan cannot see it, and `forkLineNamesParent` —
  `forkOf` set AND the line naming exactly `forkOf` — is the second trigger for
  the discharge, and the reason `adoptableSessionId` (which now takes `forkOf`)
  refuses to record the parent's id on that pane. A human's own
  `--resume=<id>` line has no `forkOf` and stays byte-identical.

**F2's one exception to B3's reconciler exclusion.** A codex or opencode fork
cannot be handed its child's id at open, so the frontend reconciler is the only
thing that can learn it for a Solo pane — and B3's objection does not reach it:
that pass matches the CLI's own session store and never reads an id off the
line, and `claimedSessionIds` holds every fork's PARENT out of the match (even
once the parent's pane is gone). So a pane `forkOf` marks may be a reconcile
candidate while its line still forks; a human's own fork line may not. The
argument is recorded beside B3 in [session-id-learning.md](session-id-learning.md).

`forkOf` also survives the discharge as the pane's **provenance** — after the
command line is scrubbed, it is the only thing that still says this conversation
began as a copy of that one.

## copilot: a typed fork (#3898)

### What the reference says

From copilot's [command reference](https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference),
fetched 2026-11-17 through the docs article-body API:

1. **`/fork [NAME]`, `/branch [NAME]`** — "Fork the current session into a new
   session, optionally with a name. Usable while the agent is running—the
   source session keeps working in the background. `/fork worktree` forks the
   current session … into a new Git worktree branched off `HEAD`." The pane that
   types it moves to the NEW session, and the source keeps running in the
   background of the same process.
2. **No argv fork.** The option table has `--resume[=VALUE]`, `--session-id ID`,
   `--continue`, `-n/--name` and `--connect`, and nothing that forks.
3. **The child's id is not reported anywhere.** What the reference does say is
   that a name can be given: `/fork NAME`, and `--name` is "Used by `--resume`
   and `/resume` to find sessions by name".

### Which pane types it

Typing `/fork` into the SOURCE would make the source the child, which is the
inversion of parent and child that #3318 F4 held the row for. So orrerix opens a **new** Solo pane
on the source's line with its session and solo identity stripped, a fresh solo
identity minted, and `--resume=<parent>` appended. It then types `/fork <marker>`
into **that** pane. The source pane is never written to.

The typing goes through the backend's delivery pipeline
(`OrchRegistry::deliver_solo_fork`, the `orch_solo_fork_deliver` command), never
a raw pty write. That pipeline waits for the resumed CLI to paint and go quiet,
adds copilot's focus-in prefix (#98), checks the echo and confirms the submit.
It is the path copilot's `/compact` already takes. The delivery is
`ResumeKickoff`-class. The lost-kickoff monitor re-delivers only `FreshKickoff`,
so one gesture types at most one `/fork`, and a second child is never minted by
a retry. The door admits exactly one text, the row's command plus a marker in
`slash_fork_text`'s grammar, and only into a bound Solo pane on a `Slash` CLI.
It is not a way to type arbitrary text into a pane. Each typed fork writes a
`solo-fork-typed` audit row naming the parent and the marker.

If the new pane cannot be typed into, it is closed and the human is told. That
covers a failed solo mint (which is best-effort for every other fork, but here
the identity is the only thing that can type), a failed bind, or a refused
delivery. Left open, the pane would be a second pane in the parent's session
with nothing to make it fork. A submit that cannot be confirmed is settled by its state
("The submit, and the command menu"): the pane closes only when the Enter was never sent.

### How the child's id is learned (#3888)

The marker is `<slug of the pane name, ≤40>-<6 hex>`, one token of `[a-z0-9-]`
(`forkMarker`, `src/typedfork.ts`). It names the child, and the reconciler adopts
a session for this pane only when that session's **title is the marker**
(`ReconcilePane.title`). The other conditions are the usual ones: copilot, the
pane's cwd, newer than the delivery (`noteTypedFork` stamps the eligibility clock
before the delivery is queued), and unclaimed. The parent is claimed through
`forkOf`, as for every fork. So the match is by identity, not "the one new
copilot session in this folder". A sibling copilot pane's new session in the
same folder cannot be recorded as the child, which is the crossing #3888
describes for copilot panes in general.

Why one token: the reference documents `/fork [NAME]` and is silent on how NAME
is parsed, so nothing that could split or be quoted differently reaches the pane.
The nonce makes two forks of one pane differ, and it means the marker is never
the bare word `worktree`, which would start a different gesture.

Two facts here are **orrerix's own observation, not the reference's**: that
copilot stores a session's name as `name:` in `workspace.yaml`
(`read_copilot_session` already reads it as the title), and that `/fork NAME`
writes it there. If either is wrong, nothing is adopted. The fork pane stays
unrecorded, and its record is discharged to a fresh line on the next restart
(the one-shot rule above). That failure is safe: no crossing, and the parent is
not lost. The marker is held in memory only (`Pane.forkMarker`): it is needed
only until the child is adopted, and a restart before then discharges the line
anyway.

### Two processes on one session, briefly

The fork pane resumes the parent while the source pane still has it open. That
cannot be avoided: the only alternative is to type into the human's live pane.
It is bounded:

- the fork pane never sends a turn to the parent: the first and only thing typed
  into it is `/fork`;
- after `/fork`, the parent stays an **idle** background session in the fork
  pane's process (reference item 1), and no turn ever runs in it;
- copilot's own picker expects one session to be open in two places ("Sessions
  already open in another window float to the top").

The reference does not say what concurrent opens of one session do to its
on-disk state. That is what **live check L4** settles. One residual stays for
the human: a person who uses the fork pane's sidebar to bring the parent back to
the foreground and types there has made two writers. Resuming any open session by
hand does the same today, and orrerix never does it.

### Live check L4 (the human's)

1. Fork a copilot Solo pane. The original keeps its conversation, and the new
   pane switches to a session named `<marker>`.
2. Within about a minute, the new pane's recorded session is the child: the
   pane header's crumb and the Sessions tree.
3. Restart orrerix. The fork pane resumes the **child**.
4. With both panes open, the parent's transcript gets no stray entries from the
   fork pane.

## The pane menu's route

| pane | route | built where |
| --- | --- | --- |
| Solo (or no identity yet) | a Solo fork beside it | frontend (`agentForkCommand`) — every CLI with a seam since F2 |

The menu decides nothing beyond the CLI's seam, so it can never contradict the
rule `canForkCli` states.

## #3331: the F1 residuals F2 took

- **Item 3** stays as F1 recorded it: the constant-selection test only bites
  once the constant is flipped, and L1 is still the human's.

## Where the pieces live

| piece | where | what |
| --- | --- | --- |
| the table | `crates/loomux-engine/src/model.rs` | `ForkSeam` (`Flag`/`Subcommand`/`ParentFlag`/`Slash`/`SlashBare`/`None`), `CliCaps.fork`, `CLAUDE_FORK_PREMINTS_CHILD_ID` |
| the frontend line | `src/panerestore.ts` | `FORK_SEAMS`, `forkGrammarOf`, `agentForkCommand`, `canForkCli`, `forkTypedCommand`, `forkLineNamesParent`, `forkPremintsChild`, `forkPaneName` |
| the typed fork (#3898) | `crates/loomux-engine/src/model.rs` + `src-tauri/src/orchestration/fork.rs` + `src-tauri/src/orchestration/registry/solo.rs` + `src/typedfork.ts` + `src/forkopen.ts` + `src/sessionreconcile.ts` | `ForkSeam::Slash`; `slash_fork_text`; `deliver_solo_fork`; `forkMarker`; `typeForkInto`, `orchSoloForkDeliver`; `ReconcilePane.title` |
| the one-shot rule | `src/panerestore.ts` + `src/panecapture.ts` | `forkRecordCommand`, applied in `capturePane`; `hasForkSession` per CLI |
| the reconciler exception | `src/main.ts` + `src/pane.ts` | `reconcileCandidates`, `claimedSessionIds`, `Pane.forkedFrom` |
| the record | `src/tabstore.ts` | `PersistedPane.forkOf` (additive, blank coerces to null) |
| the gesture | `src/panemenu.ts` | `forkItem`, `forkActionFor`, `forkClickRefusal` |
| the execution | `src/channels.ts` + `src/forkopen.ts` + `src/main.ts` | `forkPaneSession` → `openForkedPane` |
| the name prompt (F5) | `src/forkname.ts` + `src/forkprompt.ts` | `forkNameDecision` (tested), `promptForkName` (DOM) |
| the lineage (F5) | `src/forklineage.ts` | `gatherForkPointers`, `buildForkIndex`, `lineageOf`, `parentLink`, `forkTreeRows`, `sessionDisplayName` |
| the durable Solo pointer (F5) | `src/sessionlog.ts` | `SessionRecord.fork_of`, set once in `record` |
| the tree and the crumb (F5) | `src/sessions.ts` + `src/pane.ts` + `src/main.ts` | `SessionForkHost`, `forkIndex`; `Pane.setForkCrumb`; `refreshForkCrumbs`, `returnToSession` |

## Public-contract changes

- **`PersistedPane.forkOf`** (`tabs.json`, F1) — additive. Absent, blank or
  malformed decodes as `null`, i.e. "not a fork", so every pre-F1 snapshot
  restores exactly as it did.
- **`CliCaps.fork`** — an internal table. F2 changes its
  TYPE (four variants; `ForkSeam::flag()` is replaced by `token()` and
  `premints_child()`), which reaches no file and no wire.
- **`ForkSeam::Slash`** (#3898) — a fifth variant of the internal table type;
  reaches no file and no wire.
- **The `orch_solo_fork_deliver` Tauri command** (#3898) — `{ agentId,
  parentSession, marker }`, in the `orch-control` ACL set, `async` through
  `run_blocking` (it appends the audit log and persists the delivery queue).
- **The `solo-fork-typed` audit action** (#3898) — `agent`, `cli`,
  `parent_session`, `marker`, written in the `__solo__` group before the
  delivery is admitted; the delivery's own rows follow it.
- **`adoptableSessionId(command, argv, forkOf?)`** and **`ReconcilePane.title?`**
  (#3898) — frontend-internal; both new parameters are optional and default to
  the old behaviour.

No new dependencies. No PTY resize (a fork is one more pane through the ordinary
open path). No getrandom (a Solo child's id is `crypto.randomUUID`, the webview's
Web Crypto). No new
path join: the parent session id is validated by `sanitize_session`
(`pathseg::check_segment`) before it reaches a line.

## F5: the fork's name, and its lineage (#3368)

The human's feedback on beta2, verbatim: "id like to support renaming the session
so I can easily identify it. Also if there was some way to visualize or trace the
lineage of forked sessions so a user could easily identify which fork to return
to."

### The name is the pane's name

Fork session… first asks for a name, in a popover pinned over the source pane
(`position: fixed` on `document.body`, so no layout moves and no PTY resize can
follow — constraint 1), pre-filled with `forkPaneName(<source name>)`. Enter
forks under what is typed (blank → the default), Esc forks under the default,
and only the popover's ✕ or a click away backs out — `forkNameDecision`, which
is the tested half. The asymmetry is the issue's rule: the prompt is an optional
rename, not a confirmation, so no KEY a human presses to get past it can lose
them the fork.

There is no fork-name store. The answer goes in as `PaneOptions.name` on a Solo
fork, which is the
field the header's rename edits, `tabs.json` persists and `sessionlog.json`
records against the session — so the
browser row shows it through the path that already shows a renamed pane.

### The lineage is derived, never stored

orrerix records ONE fact per fork — the parent SESSION — and has two homes for
it, one per lifetime:

| copy | where | lives as long as |
| --- | --- | --- |
| `PersistedPane.forkOf` | `tabs.json` | the pane (the live copy) |
| `SessionRecord.fork_of` | `sessionlog.json` | the session's record (the durable copy) |

The second is F5's one new field, and it is argued, because #3368 says to add
nothing that duplicates the first two. **What that rule forbids is a stored
CHAIN, not a durable home for the one-level pointer.** Without it a fork's
parent lives only in `tabs.json`, which forgets it the moment the fork's pane is
closed — and a closed fork falling out of the tree is exactly the "which fork to
return to" case the human asked about. The live pane has one copy, the durable record another.
It is written ONCE — `SessionLogStore.record` takes `fork_of` only onto a record
that has none, and never clears or moves it, since a later record of the same
session (a resume from the browser opens a pane with no `forkOf`) must not undo
its birth. A record that is not a fork is written without the key, byte for byte
what a pre-F5 build writes, and an older build keeps the key through its
`unknown` passthrough.

**The chain is walked every time it is asked for** (`src/forklineage.ts`):
`gatherForkPointers` reads the two records, `buildForkIndex` joins them, and
`lineageOf` walks parent pointers root-ward. A stored chain would be a second
copy of those pointers that could disagree with them, and one that had to be
rewritten whenever an ancestor's record changed or aged out; a walk cannot
disagree with what it walks. Where two copies of one pointer DO disagree (only a
hand-edit can do that — both are written from one value), the live pane
wins over the log, and the loser is kept on `conflicts` rather
than silently dropped.

**The dangling-parent rule.** A parent is KNOWN when anything has a record of
it: a browser row (the CLI store scan), an open or dormant pane,
a sessions-log record. A pointer to a parent nothing knows — its transcript
deleted, its log record evicted at the 500-record cap — ends the walk at the
last known node with `dangling` and the id it could not follow. The row still
says `fork of session <id> — no longer on record` and sits at the top level,
rather than passing for a conversation of its own. **A cycle is refused**: a
child id is always freshly minted, so a loop is impossible by construction, and
the walk stops at the first repeat instead of looping; the tree puts every
member of a loop at the top level, since none of them is reachable from a root.

**orrerix's record is the source of truth for every forkable CLI.** pi's
`parentId` and opencode's `parent_id` are NOT read: opencode does not set
`parent_id` on a fork at all (L3 above), claude and codex have no such field
to read, and a lineage that read vendor fields would mean something different
per CLI. orrerix's pointer is written by orrerix's gesture, identically for
every CLI — copilot's typed fork included, whose `forkOf` is set at the open
like any other.

### Where it shows

- **The session browser's tree** (`forkTreeRows`). A fork nests under its
  DIRECT parent when that parent is in the list, and otherwise sits at the top
  level in its own display position — never under a grandparent, because its
  row says "fork of <parent>" and the indentation must not contradict it. A
  parent's forks are collapsed behind a "▸ n" expander (a session forked five
  times is one row until asked) and a typed filter expands everything. Every
  fork row carries "↳ fork of <parent> · forked <when>" — the when is the
  sessions log's `created_ms` for the child, i.e. when its session first became
  known — and a "↰" return button: the parent's pane if one is open (live or
  dormant), otherwise the same resume a click on the parent's row does.
- **The pane header's crumb**, `↰ <parent name>`, the same gesture. A header
  chip like the others — `chip-yields`, so a long parent name ellipsises before
  the pane's own name gives up room, and walked by `measureHeaderFixed` like any
  chip, so the fold ladder prices it unasked.
- **No overlay tree.** The browser tree answers "which fork do I return to" in
  the place the human already goes to find sessions, and the crumb answers "what
  is this pane a fork of" where they are looking. A git-view-style overlay would
  be a third surface carrying the same derivation, with nothing it can show
  that those two cannot at this depth.

**Stated residual.** A pointer is lost with the record that
held it: an unnoted sessions-log record can age out at the cap, after which that
closed Solo fork shows as a root — the dangling rule covers its CHILDREN, not
the fork itself. It is not silent: it is the eviction rule the log already documents.

## What F2 did not change, and why

- **No rejoin.** Nothing merges two session files, in any harness surveyed: the
  single vendor mechanism that folds one path into another is pi's `/tree` branch
  summary, and it is intra-file. claude's docs describe cross-terminal sharing of
  one id as *interleaving*, i.e. the failure mode. The rejoin slice (F3) was
  dropped by the human; a true transcript merge would mean writing a vendor's
  internal format, and orrerix will not.
- **copilot has no argv fork.** #3898 forks it by a typed `/fork` (see
  [copilot: a typed fork](#copilot-a-typed-fork-3898)); live check L4 is the human's.
- **The Agents tab does not show "fork of …".** The session browser's tree and
  the pane header's crumb carry the lineage.

## A typed fork that takes no name (#3919)

`ForkSeam::Slash` names a typed command that takes a child name, as copilot's
`/fork [NAME]` does. agy's `/fork` takes no name. Its conversations page says
the command "clones your entire conversation history up to the current turn
into a new, independent session" (https://antigravity.google/docs/cli/conversations/).

So the row for agy uses `ForkSeam::SlashBare("/fork")`. The frontend mirror
keeps the `slash` kind, because a Solo fork handles both shapes the same way.
`slash_fork_text` types the command bare for `SlashBare`, and it types no marker.
The child is then not named by any text loomux types. With the hook plugin installed,
the pane's hook record names the child, the parent's id is skipped, and the child is
recorded against its parent (`antigravity.md`, The hook plugin). Without the plugin,
the child stays unrecorded.

### The submit, and the command menu (#3930)

A typed `/fork` is not reported as done when it is queued. `deliver_solo_fork` waits for the
pane's own delivery to show its submit, for up to 60 seconds from the queue. It then answers
with one of four states (`TypedForkState`):

- `confirmed`: the fork's own submit was observed, from the human's sender, after the queue.
- `not-submitted`: the first Enter was never sent, or the pane closed before any Enter. Nothing
  can fork from the text. The frontend closes the new pane, and the original is untouched.
- `unconfirmed`: the Enter may have been sent, and nothing confirms it. Pending and a box veto
  land here. The pane stays open, and orrerix does not record it as the fork unless its child is
  positively seen.
- `human-typed`: the human typed into the pane since the fork was queued. Nothing can be said
  about the submit, and the pane is never closed on it. It stays open and unrecorded, and its record never makes it the fork, whatever it names. It can stay open on the parent, with a message. This amends the #3930 rule that
  a fork which cannot be submitted never stays on the parent: a pane a person typed into is kept,
  not closed.

A refusal before anything is queued is an error, so nothing was typed, and the pane closes.

The frontend then settles the pane (`typedForkFate`). A confirmed submit is the fork. For an
`unconfirmed` submit, positive evidence that the child exists also makes it the fork: for agy, the
pane's own record names a conversation other than the parent, and the pane holds it. A folder-bound
id does not count. For copilot, a session carries the marker
as its title. A `human-typed` pane is never the fork. A `not-submitted` pane closes. The pane that stays open keeps its parent for its saved command, and loses its fork lineage, so the sessions log does not record it as a child. A fork whose Enter was never sent is withdrawn at its verdict. The withdrawn fork sends no Enter of
its own: its queued text is retired unsent, and a stranded marker it queued never presses Enter.
Text it already pasted stays in the box of a pane that stays open. Residual: a later delivery's
stranded-text flush (`registry/delivery.rs`) can still press Enter on that pasted text. No code covers
that path yet.

**The command menu.** Typing `/` opens agy's command menu, and its footer row reads as a
question to the pre-Enter gate. The CLI row names that one row as `command_palette_footer`.
`prompt_wait_match_with_palette` releases it only when all of these hold: the delivery is this
pane's fork, with its own text; the checkpoint is the pre-Enter or the retry check; the command's
own row sits above the footer within the window; and the footer is among the last painted lines.
Once released, the pointer tier reads the whole window, so a pointer option anywhere in it still
holds. Every other signal still holds, as before.

**Queued text.** A typed fork is sent alone and bare on every pass. A retry never adds the
flush header or a coalesced batch, because either would break the command. `typed_fork_send_plan`
is the rule, and the drainer applies it to the entries it takes.

**The residual.** The release assumes agy's menu paints no pointer on the command's own row. If
it does, the pointer holds Enter, and the fork fails at the bound, unconfirmed. That failure is
safe. Live check L-palette decides it (`antigravity.md`).
