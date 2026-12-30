---
title: Orrerix tools
layout: default
parent: Features
nav_order: 16
---

# Orrerix tools
{: .no_toc }

<details open markdown="block">
  <summary>On this page</summary>
  {: .text-delta }
- TOC
{:toc}
</details>

---

## What it is

**Orrerix tools** is a checkbox on the launcher's Agent kind. Tick it and the
agent in that pane gets four things it does not have in a plain terminal:

- a **task board** it can read and write — the same board you see in the
  pane's **Tasks** panel;
- a **decision inbox** — the agent can put a question to you, or ask you to look
  at something, and carry on without waiting. You answer in the pane's
  **Decisions** panel;
- your **to-do list** — it can add, groom and finish items (see the
  [to-do pane](todo-pane.html));
- the **channel** tools, so the pane can send to other panes it is connected to.

Nothing else changes. The agent is still one agent in one pane. It has no
workers, no orchestrator and no merge queue behind it, and it cannot open other
panes. If you want an agent to delegate, use the agent's own subagents.

The checkbox applies to Claude, Copilot, Codex, pi and omp. Other CLIs cannot be
given these tools. On omp the tools are added beside the MCP servers you already
have, through a folder orrerix writes for that pane and names with `-e`; your
`~/.omp` and the repository's `.omp` are not touched. omp groups a server with
more than 12 tools into one `mcp-<server>` command; its `mcp.namespaceThreshold`
setting changes that. The box is off by default, and it is hidden on an SSH pane,
because the tools reach a server on this PC.

## One board for the repository

The board, the inbox and the to-do workspace belong to the **repository**, not
to the pane:

- Every pane that has Orrerix tools in the same repository shows the same
  board. So does a pane in a **git worktree** of that repository.
- A pane in a different repository has a different board.
- A pane in a folder that is not a repository gets a board for that folder.
- The board is stored on disk. It is still there after you close the pane or
  restart Orrerix.

Every pane can read every question and needs-you item in the repository, but an
agent can take back (withdraw) only the ones it raised itself.

An agent claims a task with `claim: true`, which sets it as the assignee. Two
agents in one repository can see each other's rows and claims. The board does
not start work for anyone: moving a task to *in progress* tells no one to do it.

The board has no buttons that start work or approve a merge, because nothing
acts on them. Status, notes, dependencies, nesting, sprints and delete all work.

When you answer a question in the **Decisions** panel, the answer is typed into
the pane that asked it, if that pane is still open. If it is not, the agent
reads the answer from its inbox the next time it starts.

## Channels

A **channel** joins two or more agent panes that have Orrerix tools, even across
project tabs. Only you can open or close one: right-click a pane's header →
**Connect…**, then right-click the other pane and choose which one sends. A
connected agent can then send a message to the other panes in the channel and
read the channel's status. An agent cannot connect or disconnect panes itself.
A tab with a connected pane shows a **`⇄`** mark, and the pane header shows a
channel chip. **Disconnect** is on the same menu.

## Your own MCP servers stay

The Orrerix server is **added** to the MCP servers you already use. It does not
replace them. A Claude pane started with this box ticked still sees the servers
from your own Claude Code settings and from the project's `.mcp.json`.

A pane started with the box cleared is the plain CLI with no Orrerix server at
all.

## Restoring a pane

The pane remembers whether it had Orrerix tools. When Orrerix restores it after
a restart, it gets a fresh identity for the same repository and shows the same
board. The checkbox in the launcher only sets the choice for panes you launch
next; it does not change panes that are already open.

## Related

- [To-do pane](todo-pane.html) — the list the agent writes to.
- [Design note](https://github.com/willem445/orrerix/blob/main/docs/design/solo-tools.md).
