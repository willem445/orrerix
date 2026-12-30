# omp (oh-my-pi) as an agent CLI

How an `omp` pane is launched, resumed, given its Orrerix tools and read, and
why each seam is the one it is (#3983). An omp pane is a Solo pane like every
other. [pi.md](pi.md) is the note for pi, which omp is a fork of; this note
states omp's own facts and does not lean on pi's.

## Evidence

The vendor facts below are read from `can1357/oh-my-pi` at commit
`33ee0cb3c94fe5e0ed623d199b7e2e6ec551b90a` (package version 19.8.15). Paths
are relative to that repository. **No `omp` was installed or run** to establish
any of them (CLAUDE.md constraint 3), so each is an observation of source and
not a contract. [The live checks](#live-checks) are what a human still has to
confirm.

## Install and resolution

The Windows installer puts a native `omp.exe` in `%LOCALAPPDATA%\omp` and adds
that directory to the user PATH (`scripts/install.ps1`). The package
`@oh-my-pi/pi-coding-agent` installs with Bun, whose global bin holds an
`omp.exe` launcher. Both are native executables, so the pane spawns them
directly and `winpath.rs` needs no omp case.

## Launch

- **`--session-id <uuid>`** opens the session with that lowercase UUID, or
  starts one under it (`session/session-listing.ts`, `SESSION_ID_RE`, and
  `main.ts`, `normalizeSessionIdArg`). Orrerix mints a v4 UUID, which passes.
  One flag serves a fresh launch and a restore. omp refuses it beside
  `--resume` or `--continue`, so a restore removes those first.
- A positional word that names a subcommand runs the subcommand
  (`omp models`). Orrerix appends no prompt to a launch line. Any later code
  that does must put `--` before it.
- A launch from the home directory moves to `~/tmp` unless `--allow-home` is
  given (`cli/startup-cwd.ts`). Orrerix does not add it.

## Autopilot

The toggle on adds `--yolo`. The toggle off adds nothing, as for every other
CLI. omp's default approval mode is **already yolo** (`docs/approval-mode.md`),
so an unticked box does not make omp ask. Orrerix does not add
`--approval-mode always-ask`, because that would override the
`tools.approvalMode` the human set. A human who wants omp to ask sets that key.

## Orrerix tools

omp has native MCP and no `--mcp-config` flag. It loads `mcp.json` from any
directory named on `-e`, as an extension package (`discovery/omp-plugins.ts`,
`discovery/omp-extension-roots.ts`). A directory with no script loads no
extension module, and is not an error.

So a pane with Orrerix tools gets `<group>/configs/<agent>-omp/mcp.json` and
the line `-e "<that directory>"`. The file holds one `http` server with the
pane's token header. Nothing is written under `~/.omp` or the repository's
`.omp`. The directory is removed when the pane ends, and a restore removes the
old `-e` argument before it appends a new one. Only a `configs/solo-N-omp`
value is removed; a human's own `-e` stays.

What this does not give:

- **The server is added, not exclusive.** omp still loads the human's and the
  repository's own MCP sources.
- **A same-named server can replace it.** Extension packages rank below `.omp`
  config, and sources merge by server name. The name is `orrerix-<agent id>`,
  so a plain `orrerix` entry does not collide.
- **The human's `disabledServers` and `--only-mcp` still apply.**
- **More than 12 tools become a namespace** (`mcp.namespaceThreshold`). The
  agent then calls them as `mcp-<server>` commands, not as one tool each.
  Orrerix passes no setting to change that, because it would change how the
  human's other servers are shown.

## Sessions

The sessions root is, in this order: `PI_CODING_AGENT_SESSION_DIR`; for a named
profile (`OMP_PROFILE`, else `PI_PROFILE`), the profile's own `agent/sessions`;
`PI_CODING_AGENT_DIR/sessions`; `$XDG_DATA_HOME/omp/sessions` where that
exists (Linux and macOS); else `~/.omp/agent/sessions`, with `PI_CONFIG_DIR`
renaming `.omp` (`packages/utils/src/dirs.ts`). A `--profile` or
`--session-dir` flag a human typed, and the `sessionDir` settings key, are not
read.

Files are `<timestamp>_<id>.jsonl`, one directory per working directory, or
flat under a named directory. The first line is a 256-byte `type: "title"`
record that omp rewrites in place; older files start at the `session` header
(`docs/session.md`). The row's title is that record's, else the first prompt.

A session's subagents write into a directory named for its file without
`.jsonl`. Those files are skipped.

omp reads the same `PI_CODING_AGENT_*` variables as pi. Where the two roots are
one directory, a file with a title line is omp's and any other is pi's, so an
omp file written before the title line lists as pi's.

The Sessions row resumes with `omp --resume <id>`. A restored pane uses
`--session-id <id>`. A fork is `--session-id <child> --fork <parent>`.

### Rewind, edit and retry move the pane

omp does not branch inside the file. A rewind, edit or retry starts a new file
with a new id, and its header names the session it left (`parentSession`,
`forkTrigger`; `session/session-manager.ts`). omp's own `--resume <old id>`
reopens the old branch. pi branches inside one file, so pi needs none of this.

So Orrerix resolves a recorded id before it uses it
(`loomux_engine::sessions::omp_live_session`): from the recorded file, it
follows automatic forks and continuations (`continuationOf`), and takes the
session written last. A deliberate fork is another conversation and is not
followed, nor are its own rewinds. Only the recorded file's directory is read,
and only files named for a later time.

The resolved id is used in three places:

- **Usage and context** read the live session's file.
- **A restore** builds its line from it (`src/ompfollow.ts`).
- **A running pane** takes it, as a pane takes a learned id: every 20 seconds,
  at Fork session, at Return to session, on a Sessions refresh and at exit. The
  backend accepts the changed id only when the store says the session moved
  there.

Not followed: a `/new`, `/resume` or `/fork` typed inside omp, and any move on
an SSH pane, whose store is on the far machine. A reconnect there reopens the
recorded session.

The Sessions tab lists each branch as its own row; omp's picker folds them.

### Finding a session's file

omp keeps a new session in memory until its first reply, so a fresh pane has no
file, and the store is the human's whole history. A lookup reads the pane
folder's own directory first, then a flat store's root, and only then every
directory. It remembers what it found, and believes a miss of the whole store
for 15 seconds.

## Usage and context

omp's entries have pi's shapes, so one reader folds both
(`usage.rs`, `PiFold`), from the human's own store by session id. Three things
differ:

- A `model_usage` entry records a model call outside the conversation, the
  compaction summary among them. It is counted.
- A `task` tool result carries its subagents' spend in `details.usage`. It is
  counted, as omp's own total counts it (`session-manager.ts`, `entryUsage`).
  The subagents' own files are not read.
- A `model_change` entry holds one `model` string and a `role`. A role
  assignment (`smol`, `plan`) is not the pane's model and is skipped.

The dollars are omp's own (`usage.cost.total`), so they are not marked
estimated. The context window comes from `omp models --json`, which states it
per model.

### One row for a session that moved

A rewound file holds a copy of the turns before the rewind point, their usage
included. The store keys a row by session id and the lifetime total sums every
row, so a row kept for the old id would count the copied turns twice. So the
row is keyed by the live session, and the rows of the sessions it left are
folded into it (`retire_usage_rows`): at the usage read that first sees the
move, and when the backend accepts the new id. A session another live pane
holds keeps its row.

**What that drops:** turns written on the abandoned branch after the rewind
point leave the lifetime total, as they leave the pane's figure. A rewind to the
first prompt copies nothing, so everything before it drops out once the new
session has a reply.

## Status (OSC 7501)

omp writes `ESC ]7501;state=…:app=omp ESC \` on each change of its run state,
and `state=clear` when it exits (`utils/run-status.ts`; `terminal.programStatus`
is on by default).

**Measured: the bundled ConPTY carries it.** `src-tauri/tests/osc7501.rs` runs a
child on a real ConPTY with the shipped `conpty.dll` and `OpenConsole.exe`
(1.22.250204002) and finds the records in the pane's output ring. The inbox
conhost, which the app uses only when those files are missing, was not
measured.

The pane's reader parses the record (`loomux_engine::programstatus`). The
attention scan reads it by pty, for a plain pane and for a pane with Orrerix
tools alike:

| Report | Effect on the `waiting` chip |
| --- | --- |
| `blocked` | raised at once, with no quiet window |
| `working` | withheld, even if the screen looks like a prompt |
| `idle`, `done`, `error`, none | the screen decides, as before |

A keystroke in the last few seconds, or an acknowledged chip, withholds it in
every case. Orrerix does not answer omp's `7501;?` probe, so omp keeps the state
mark in its title.

Residuals: the record is program output, so anything that prints it can raise
or withhold the chip. An omp killed without `state=clear` inside a shell that
lives on leaves its last state on the pane.

The idle title is the static `π > label` and the spinner runs only while omp
works (`utils/title-generator.ts`), so quiet detection still works. That the
idle screen does not repaint is not measured.

## Keys

Orrerix takes some chords before the pane sees them. omp's defaults among them
(`config/keybindings/`): Alt+M (model selector), Alt+H (hide the question
dialog), Alt+G (open a link), Alt+I and Alt+S (`/btw`), Alt+E (session
family), Alt+F and Alt+Left/Right (word motion), Alt+Up (dequeue) and
Ctrl+Shift+O (tool visibility). omp's own `keybindings` file can move them.

## Not done

- No structured (RPC) pane: `structured_driver` is `None`.
- No Model or Thinking level field on the launch screen; pi has none either.
- No version probe: nothing in the app decides anything from omp's version.

## Live checks

1. A fresh pane starts with `--session-id` and no error, and the Sessions tab
   lists it under OMP with its title.
2. Close and restart: the pane reopens the same conversation. **Fork session**
   opens a copy and leaves the original.
3. With **Orrerix tools** on, the agent can list the board, and `/mcp` shows no
   error. Check that the servers it already had are still there.
4. Ask for something that needs approval with `tools.approvalMode: always-ask`:
   the pane shows the waiting chip at once, and drops it when answered.
5. Leave an idle pane alone: no chip appears.
6. Usage and the context figure appear for the pane after one reply.
7. The model list fills with omp's models.
8. A launch from `%USERPROFILE%` behaves acceptably without `--allow-home`.
9. Edit an earlier prompt, keep working, then restart Orrerix: the pane reopens
   the conversation **after** the edit. Usage and context keep moving after the
   edit.
