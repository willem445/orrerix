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
   directory, and take the parent of the main `.git`. These are plain file
   reads. No `git` process runs. A submodule has no `commondir`, so it is its
   own root. A folder in no repository is its own root.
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
`SOLO_TOOLS` (`orchestration/mcp/solotools.rs`): the channel pair, the board
(`list_tasks`, `get_task`, `upsert_task`, `remove_task`), the inbox
(`ask_human`, `list_questions`, `withdraw_question`, `request_attention`,
`withdraw_attention`, `list_needs_you`) and the seven `todo_*` tools.

- The listing is the orchestrator's tier, cut to that list. A tool added to that
  tier later does not reach a solo pane unless it is named.
- The dispatch gate spells the same names again. A test asserts both are one
  set, in both directions. This is the pattern of `Role::Manager`, `Role::Lead`
  and `Role::Quick`.
- A pane in the shared `__solo__` group has no board. Its listing and gate stay
  `channel_send` and `channel_status`. The group, not the role, decides this.
- `require_orchestrator` is not widened. It gates about twenty tools. A new
  `require_board_owner` admits `Role::Solo` on four arms only: `upsert_task`,
  `remove_task`, `withdraw_question` and `withdraw_attention`. `ask_human` and
  `request_attention` carry their own checks, widened by one name each.
- The solo pane is the only agent in its group, so "withdraw settles a row
  someone else raised" has no other owner to protect.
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
at its orchestrator.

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

`src/soloboard.ts` is the pure core: which group a pane's views open on
(`boardFor`) and which board actions to draw (`boardAffordances`). A solo board
does not draw **Start**, **Approve** (single and bulk) or **Proceed**, because
each one tells an orchestrator to act.

## Residuals

- A folder that moves or is renamed gets a new board. The id derives from the
  path, as the to-do workspace does.
- A pane's views are built for the group it had when first opened. The group
  does not change for the life of a pane.
