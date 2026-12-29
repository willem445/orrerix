# Remote sessions in the Sessions tab (#3987)

Status: shipped. Part of [`remote-agent-panes.md`](remote-agent-panes.md) (#3949). The user
page is [`features/session-browser.md`](../features/session-browser.md), section
"Remote sessions".

## The problem

The Sessions tab listed only the sessions on this PC. A remote agent keeps running in a
[kept tmux session](remote-session-keep.md) after its pane is gone, and the conversations of a
remote machine live on that machine's disk. Neither was visible.

## The decision

One command, `remote_sessions_list`, runs **one short ssh child per machine**, the pattern of
`remote_tmux_end`. The far command is a constant `sh` script, entered through the account's
login shell, so `PATH`, the tmux socket folder and variables such as `CODEX_HOME` are the ones
a launch saw. No value of a request goes into the script or its stdin. Nothing is installed.

| Rule | Reason |
| --- | --- |
| One short child per machine, not the background read session (`remoteprobe.rs`). | The listing is a rare, human-asked read of up to a few megabytes. The read session serves small, frequent reads with a 256 KiB reply cap. |
| Fetch on tab show and on Refresh only. | Each listing is a login to every machine. A timer would log in forever, and a refused login repeated by a timer gets the human's address banned. |
| A refused login is skipped until Refresh. | The same reason, for a tab that is opened many times. |
| A machine is never started, and its listing is not use. | Looking must not cost money. A stopped machine has no kept session. |
| Machines are listed in parallel, and the local list is drawn first. | One machine that does not answer delays nothing else. |
| POSIX machines only. | The script is `sh`, and a `cmd` machine has no tmux. |
| Remote rows are not in `SessionStore`. | That list feeds reconciliation, the fork tree and group restore, which read local files. |

## What the script reports

Tagged TAB lines between `@@ORX-BEGIN` and `@@ORX-END`. A login banner before the first
marker is ignored.

- `N` — the machine's clock. Ages are the distance from this value, so a machine whose clock
  is wrong still shows correct ages.
- `K` — one session on `tmux -L orrerix`: id, created time, attached clients, state, pane
  folder and pane start command. The state is `running` when the launch wrapper has a child
  process, and `ended` when it has none (it waits for Enter after the CLI stopped) or the pane
  is dead. Each value is read with its own `display-message` and loses its control characters,
  so a folder name cannot forge a row.
- `F`, then `L` lines — one session file and the head of its text, newest first. The heads are
  parsed on this PC with the parsers of the local browser.

The CLI of a kept session is not stored by tmux. The frontend reads it from the start
command, after the wrapper's `$0` (`orrerix-run`), and only when it is one of the known
program names. The conversation id is read the same way when the line carries one.

### The store table

The history stores are one table, `STORES` in `src-tauri/src/remotelist.rs`: folder, depth,
file pattern, head size and head parser. A new CLI is one row and a parser.

| CLI | Store on the machine | Head |
| --- | --- | --- |
| claude | `~/.claude/projects/*/*.jsonl`, without `agent-*` | 32 KiB |
| pi | `$PI_CODING_AGENT_SESSION_DIR`, else `${PI_CODING_AGENT_DIR:-~/.pi/agent}/sessions` | 16 KiB |
| codex | `${CODEX_HOME:-~/.codex}/sessions`, `.jsonl` and `.jsonl.zst` | 64 KiB, none for `.zst` |
| copilot | `${COPILOT_HOME:-~/.copilot}/session-state/*/workspace.yaml` | 8 KiB |

## Bounds

At most 50 files per store and 64 kept sessions. The reply is cut at 8 MiB and marked as
cut. The child has 20 seconds and runs in a kill-on-close job. It uses the options of the
remote reads (`BatchMode`, `ConnectTimeout=10`), so it never prompts.

## Trust

The reply is text from another machine, and any user process there can shape it.

- A kept id must be `orx-` plus 16 hex digits. A conversation id must be a hex id of 8 to 64
  characters. Both are checked in Rust and again before a command line is built.
- Titles and folders lose terminal escapes, control characters and direction overrides, and
  are set with `textContent`.
- A folder is passed to the launch as one quoted argument, as any remote folder is.
- **End** can only end a session on Orrerix's own tmux server.

## What a row does

- **Attach** first looks for a pane that holds the keep id. `attach -d` would detach it, so
  that pane is shown instead. Otherwise an attach-only launch opens: it attaches, or the pane
  says the session is gone. It never creates a session.
- **Resume** builds the launch a Reconnect builds, with the row's conversation id, CLI and
  folder. A conversation that a kept session runs offers Attach instead, so two agents never
  write to one conversation. When tmux's start command names no id (a fresh Copilot or Codex
  launch), this cannot be seen.
- **End** is `remote_tmux_end`, after a second press.

## Why not a helper on the machine

A helper that runs on the machine could push changes and read the stores with real parsers.
It is a program to install, version and remove on every machine, and #3986 records it. The
listing needs none of that.

## Not covered

- No live refresh.
- OpenCode and Antigravity history, and Windows machines.
- The model and permission flags of the original launch. A pane opened from this list records
  none, so a later **Reconnect** that starts the agent again starts it without them.
