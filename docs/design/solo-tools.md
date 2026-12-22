# Orrerix tools for one agent pane

Issue #3968, part of #3967. User page: `docs/features/orrerix-tools.md`.

## Goal

A single agent pane can use the task board, the decision inbox, the to-do list
and channels. It needs no orchestrator, no workers and no workflow file. The
launcher checkbox that used to be "Channel tools" is now "Orrerix tools".

## The group is the repository

A pane with tools belongs to a **per-repository group**. The board, the
question file and the needs-you file already live in a group directory, so a
shared group gives a shared board with no new store.

`solo_group_for_cwd` (`orchestration/grouppath.rs`) makes the id:

1. Find the main repository root of the pane's folder. Walk up for `.git`. If
   `.git` is a file, read its `gitdir:` line, then the `commondir` file in that
   directory, and take the parent of the main `.git`. A bare repository
   (`repo.git`) has no `.git` name to strip, so the directory itself is the
   root, and all its worktrees share one board. These are plain file reads. No
   `git` process runs. A submodule has no `commondir`, so it is its own root. A
   folder in no repository is its own root.

   **The pointer is verified.** A `.git` file is text anyone can write into a
   folder. The admin directory it names holds a `gitdir` back-pointer to the
   worktree's `.git` file, and the pointer is trusted only if that back-pointer
   canonicalizes to this folder's own `.git`. The admin directory must also sit
   where git puts one: its parent must be the `worktrees` directory of the
   `commondir` target (`<repo.git>/worktrees` for a bare repository). Without
   that second check a folder could write an admin directory of its own, with a
   matching back-pointer and a `commondir` naming another repository. A forged
   pointer, an admin directory with no back-pointer, or one outside `worktrees/`
   makes the folder its own root.
2. Hash `todo::workspace_key(root)` with FNV-1a 64. `DefaultHasher` is not
   stable across Rust versions, and the digest names a directory.
3. The id is `solo-{slug}-{16 hex}`. The slug is the root's folder name, at most
   16 characters. The digest keeps two folders with one name apart.

The id goes through `GroupId::parse`. No other minter can make this shape:
`group_id_for_repo` ends in `-` and eight hex digits, this one in `-` and
sixteen. A folder that is empty, missing or not a directory has no group. The
pane then stays in the shared `__solo__` group. So does a pane on a CLI that
cannot carry a token.

`solo_prepare` registers the group in memory only (`GroupInfo.repo` is the main
root, so `todo_workspace` works unchanged) and creates its `configs`
directory. It never writes `group.json` or `agents.json`. A directory with
`group.json` is listed as a restorable orchestration, and this is not one.

Panes that adopt (`solo_adopt`) stay in `__solo__`. They have no token and
no tools.

## The tool surface

`Role::Solo` already meant "a human's own pane". With a board it now holds
the list `solotools::tool_defs` builds (`orchestration/mcp/solotools.rs`): the channel pair, the board
(`list_tasks`, `get_task`, `upsert_task`, `remove_task`), the inbox
(`ask_human`, `list_questions`, `withdraw_question`, `request_attention`,
`withdraw_attention`, `list_needs_you`) and the seven `todo_*` tools.

- The listing is BUILT from `mcp/boardtools.rs`, the one place the board,
  inbox, needs-you and to-do definitions live, plus the channel pair. It is not
  filtered out of the orchestrator's tier, so a tool added to that tier does
  not reach a solo pane, and removing that tier removes nothing here. Both
  tiers read the same input schemas; each picks its own prose.
- The dispatch gate spells the same names again. A test asserts both are one
  set, in both directions. This is the pattern of `Role::Manager`, `Role::Lead`
  and `Role::Quick`.
- A pane in the shared `__solo__` group has no board. Its listing and gate stay
  `channel_send` and `channel_status`. The group, not the role, decides this.
- `require_orchestrator` is not widened. It gates about twenty tools. A new
  `require_board_owner`, which does not call it, admits `Role::Solo` on four
  arms only: `upsert_task`, `remove_task`, `withdraw_question` and
  `withdraw_attention`. `ask_human` and `request_attention` carry their own
  checks, widened by one name each.
- The group is shared by every pane started with Orrerix tools in the
  repository, so a solo pane has neighbours. Listing is shared; withdrawing is
  not. A solo pane may withdraw only the questions it asked and the needs-you
  items it raised (`solotools::owns_question`, `owns_item`). Another pane's row
  is refused with its owner named. The reason: withdrawing settles a row, and
  the owner would otherwise never learn that what it waited on was taken back.
  The board itself (`upsert_task`, `remove_task`) stays shared, as it is for
  the human.
- Some descriptions talk to an orchestrator ("your workers", "mark the task
  blocked"). `solotools::describe` replaces the prose of those tools. The input
  schema stays shared, so the arguments cannot drift from the arm that parses
  them.

### Side effects for a solo caller

A board write starts no work. `upsert_task` reads the WIP policy only when the
group turns on the advanced orchestrator, which a solo group never does. The
only notice it can send goes to an orchestrator, and there is none. The answer
to a question is delivered to the pane that asked it (`deliver_question_notice`),
found by the asker id the question recorded. An orchestration group still gets it
at its orchestrator. **If the asking pane has closed, the answer is not re-routed
to another live pane in the repository.** That pane did not ask, and typing the
answer into it would put a decision in front of an agent that is not waiting on
it. The question is settled on disk, and the next pane to ask `list_questions`
reads the answer there. Solo agent ids are re-minted on every restore, so after an
app restart a pane can no longer withdraw its own earlier rows, and the answer
notice for them is dropped; the human can still dismiss them from the inbox.

## Channels

Channels key their members by `(group, agent id)`. Moving a pane from `__solo__`
to a repository group changes the key, so the webview names the group
`orch_solo_prepare` returned wherever it names the pane (`channelAgent.group`).
Two panes of one repository can connect, and a repository pane connects to a
worker or to another repository, as before.

## Additive MCP

`--strict-mcp-config` made Claude Code ignore the human's own MCP servers. The
solo claude line no longer has it. Copilot's `--additional-mcp-config` and pi's
`--mcp-config` already add. A codex profile overlays the base config. Lead and
worker lines keep strict mode, because they need containment.
`stripSoloMcpFlags` takes a line with or without the flag, so a command recorded
before this change still restores.

## Per-pane choice

The recorded launch command carries the MCP flags exactly when the pane had
tools. A restore re-mints an identity for such a pane and leaves a plain pane
plain, whatever the checkbox says now. The checkbox sets the choice for the
next launch only. No second field can disagree with the command.

## Frontend

`src/soloboard.ts` is the pure core: `soloBoardGroup` names the group a pane's
Tasks and Decisions views open on, from the pane's channel identity. The
orchestration build is gone from the frontend, so the Tasks and Decisions views
are solo-only. The controls that told an orchestrator to act — **Start**,
**Approve** (single and bulk), **Proceed**, **Request changes**, the WIP chips
and the merge-gate state — are deleted from the views, not hidden by a flag. The
board's agent-activity state reads only the assignee, because no live-agent
roster exists to ask.

## Residuals

- A folder that moves or is renamed gets a new board. The id derives from the
  path, as the to-do workspace does.
- A pane's views are built for the group it had when first opened. The group
  does not change for the life of a pane.
