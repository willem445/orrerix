# Remote agent panes (#3949)

Status: steps 1 and 2 of 4 (#3950, #3951). Steps 3 and 4 are described below and are not built.

This note holds the plan for putting agent panes on other computers, and the
decisions that shape it. Each step adds to this note when it lands.

## The goal

A human wants to run an agent on a machine that is not the one on the desk: a
build box, a GPU host, a cloud VM. They want to add that machine once, then open
panes on it as easily as they open a local pane.

An SSH pane already runs your own `ssh` client against a remote host
([`ssh-panes.md`](ssh-panes.md)). The epic does not replace that. It adds the
missing pieces around it: a place to manage machines, a way to find out whether
a machine works, a "Run on" choice in the Agent launcher, a way to start and stop
a machine, and reads of the remote machine's folders and branches.

Remote **orchestration** is not part of the epic. An SSH pane is still a solo
pane, and the refusal that keeps it out of an orchestration group does not
change. That work is deferred to the engine extraction (#888).

## The three human decisions

These are settled. Do not reopen them in a step.

1. **Linux remotes first.** The remote shell is POSIX. A Windows remote
   (`cmd.exe`) keeps working as an SSH pane, but no step designs for it.
2. **A machine stops when the human clicks stop.** An optional maximum idle
   timeout may stop it earlier (step 3, #3952). Nothing stops a machine on its own
   without that setting.
3. **No tunnelled MCP server.** A remote agent does not reach an MCP server on the
   desk machine through the SSH connection. That work belongs to the engine
   extraction (#888) and is deferred to it.

## The four steps

| Step | Issue | What it adds |
| --- | --- | --- |
| 1 | #3950 | The Remote machines dialog: add, edit, delete and test machines. Jump host support. |
| 2 | #3951 | A "Run on" selector in the Agent launcher. A remote agent gets the same flags as a local one (CLI, model, permission and autopilot, session id), built as one quoted remote command. Restore and resume work. |
| 3 | #3952 | Machine power: start, stop and status commands with presets (EC2, Azure, GCP, Hyper-V, Wake-on-LAN), auto-start on launch, a Stop button, and an optional maximum idle timeout. |
| 4 | #3953 | Remote reads over one background SSH session per machine: the folder browser, the branch chip, and session-id discovery for CLIs other than Claude. |

None of the four steps changes the SSH orchestration refusal. Step 1 changes no pane behavior. It gives the later steps a store they can rely
on and a dialog they can extend.

## Decision: a machine IS an SSH profile

A remote machine is a saved SSH profile. The epic adds no second store, no new
file and no migration. `sshprofiles.json` stays the one store
([`ssh-panes.md`](ssh-panes.md), "The schema, as a public contract").

The fields map like this:

| The machine | Profile fields |
| --- | --- |
| How to reach it | `destination`, `port`, `identityFile`, `proxyJump`, `keepaliveSeconds`, `extraArgs` |
| How to talk to its shell | `remoteShell` |
| Its defaults for a new pane | `remoteCwd` (the default folder) and `defaultCli` |

### Why

A persisted pane records its profile id, and nothing else about the machine
(`sshProfileId`). The id is what lets a restart reconnect a pane to the machine
it was on. A new store would need new ids, and a migration would need to rewrite
every saved pane. A bug in that rewrite would strand panes, and the data is the
user's own.

Reusing the profile has no such risk:

- Ids stay stable. Every saved pane keeps working.
- No file moves and no data is rewritten. A build without this change reads the
  same file.
- Later steps add fields to the profile. Each new field is optional, is read and
  written through the same allowlist as today, and is omitted when unset. An
  older build drops the field it does not know. That is the contract the file
  already has.
- The no-secrets rule holds without a second argument. The profile allowlist
  already drops any key it does not list.

### One store object per window

The launcher form and the Remote machines dialog both write the file. Each write
publishes the whole list from the store's in-memory copy. Two store objects would
each hold a copy that the other had already made stale, and the next write from
the stale one would erase the other's change.

So `src/sshstore.ts` creates the one `SshProfilesStore` for the window, and both
use it. Every write awaits the read first. A read that failed declines the write
(`declined-unread`). The dialog shows that outcome in words and keeps the typed
text.

A launch from a launcher form also checks the file before it saves back
(`shouldPersistProfile`). The form's picker is a snapshot, and the dialog can
edit or delete the same machine under it. So a launch saves only what the human
typed, never re-creates a machine that was deleted, and never writes an untouched
snapshot over a newer copy.

The store gained `remove(id)` for the dialog. It follows the same rules as
`write`: it joins the same write queue, it awaits the read, and it declines when
the read failed. It takes an id and nothing else, so a caller cannot hand over an
empty list.

## Step 1: what shipped

### The dialog

The dialog is an overlay on the shared dialog kit, so no pane is resized. There
is no Settings page in this app, so it is a focused dialog and not a general
settings screen. It opens from two places:

- the **machines** button in the top bar, and
- **Manage machines…** in the launcher's SSH section.

The app has no command palette. The top-bar button takes the place of a palette
entry, and it has no keyboard chord for the reason the side-dock button has none:
a chord must first pass the agent CLI key check.

The form has these fields: name, destination, port, identity file, jump host,
remote shell, keepalive, extra ssh flags, default CLI and default folder. It reuses
the store's own guards. A value the store would discard is refused by name, not
saved as something the human did not type.

The text the human types is a draft that lives in the view model
(`src/machinesmodel.ts`), not in the form elements. One predicate decides whether
a draft is untouched, and it reads every field. A failed save keeps the draft. A
delete asks inside the dialog.

### The jump host

`proxyJump` is a new optional field. It maps to `ssh -J <value>`. The value is a
comma-separated list of hops. Each hop must pass the same checks as a
destination: no leading `-`, no whitespace, no empty user or host, and no dashed
host after the last `@`. A list with one bad hop is refused whole. Repairing it
would route the connection through a path nobody wrote down.

The field was already possible as `extraArgs: ["-J", …]`. It is first-class
because a machine behind a bastion is the common case and the dialog needs to
show it.

### The connection test

The **Test** button runs the local `ssh` once and reports one sentence.

- The frontend builds the arguments with the same pure builder a pane uses, plus
  `-T`, `-o BatchMode=yes` and `-o ConnectTimeout=10`, and the remote command
  `exit 0`.
- The backend command `ssh_test_connection` takes only the arguments. It
  resolves the ssh client itself, and it puts the non-interactive options first
  again. It does not trust the caller to have asked for them.
- The process has no console window, no stdin and a hard 20-second deadline. It
  runs in a kill-on-close job object. At the deadline the whole process tree dies,
  the jump host's `ssh` included, and the stderr reader ends with it.
- The reply is the exit code and the last 2 KB of stderr. A TypeScript classifier
  turns that into one of: ok, authentication failed, host key unknown, host key
  changed, unreachable, timed out, no ssh client, or another error.
- The test does not answer prompts. An unknown host key or a passphrase-protected
  key on the machine fails with advice (connect once in a terminal, or load the
  key with `ssh-add`). The options on the command line do not reach the `ssh`
  that OpenSSH starts for a jump host. If a bastion's host key is unknown there,
  or it asks for a password, that hop waits on the hidden console until the
  deadline, and the answer is "no answer in time". The timed-out message names
  the jump host as a likely cause.
- Nothing is logged except the outcome's variant name. A profile holds no secret.

The command is on the remote-engine roster as **disabled**. It spawns a process
from caller-chosen arguments, like `ssh_add_identity`.

**The trust boundary.** The command takes no program name, but the arguments are
not harmless. They reach `ssh`, so `-o ProxyCommand=…`, `-o LocalCommand=…`
with `PermitLocalCommand=yes`, and `-F <file>` run local commands. The webview
is trusted, which is the same posture as a profile's `extraArgs`. The roster entry
keeps a remote peer from reaching the command at all.

## Step 2: Run on (#3951)

The Agent kind of the launcher gets a **Run on** list: "This PC" or one entry per
machine in the shared store. A machine turns the launch into an SSH launch.

### A remote agent pane is an SSH pane

The pane has `sshProfileId` set. So every exclusion keyed on `isSshPane` holds with
no new code: the orchestration refusal, hidden notes, the usage gap, no folder chip,
branch chip or git view, no count in the tab, no fork and no promote. Step 2 weakens
none of them.

### What runs where

| Part | Where it runs | Why |
| --- | --- | --- |
| The agent CLI and its flags | The remote machine | That is the goal. |
| The ssh client | This PC | It is the pane's process. |
| Model and thinking flags (`soloKnobArgv`) | Sent | They are CLI flags. |
| Autopilot flags (`agent_autopilot_flags` with `argv: true`) | Sent | They are CLI flags. |
| Session id (claude and pi) | Sent | The id is a command-line value, so it survives ssh. |
| `--mcp-config` (channel tools, subagents) | Never | It names a loopback server on this PC. Decision 3 defers tunnelling it. |
| Worktrees and fan-out | Never | They are local git. |
| The local PATH probe | Never | This PC's `PATH` says nothing about the remote one. |
| The launch posture record | Never | It records a local pane. |
| The copilot autopilot watcher | Never | It answers a dialog in a local pane. The human answers it in the remote pane. |

The form takes the local controls away (`runOnFormState`). The launch does not rely on
that: `planRemoteAgent` has no input for a count, a worktree, a repository or a
channel setting, so a stale control cannot reach the command.

### One quoted command, built from words

The remote command is `[cli, ...flags, ...session flags]`. `sshLaunchParams` takes the
optional launch record and hands the words to the existing per-word quoting. No code
splits a string. For this the backend command `agent_autopilot_flags` takes an
optional `argv` flag and then answers with a JSON array. Without it, the reply is
the string the local launcher reads. The words come from the same atoms as the
string, so the two cannot drift.

A POSIX remote is the target. A `cmd` remote still works through `cmdQuote`. A flag
word with `%` is refused with a message, because cmd.exe expands it inside quotes.

### Read at launch, not from the form

The launch reads the machine from the shared store when the human clicks Create. The
picker is a snapshot, and the Remote machines dialog can edit or delete the machine
under it. A deleted machine refuses. The launch never saves a profile: nothing is
edited here.

### The record, and Reconnect

The pane keeps `sshRemote` (`{ cli, flags, cwd }`) beside `sshProfileId`. It holds no
host field and no session id. The decoder reads three fields, drops the rest, and
refuses a record with a bad word, too many words, or a long value. A refused record
reads as absent, and Reconnect then uses the profile's default CLI, as it did before.

Reconnect (`sshReconnectArgv`) takes the CLI, flags and folder from the record and
everything about the host from the machine as it is now. It resumes claude with
`--resume <id>` and pi with `--session-id <id>` (pi opens or creates). Any other
CLI starts a new conversation. A notice says so on every such reconnect, whether or not an id was recorded
(`newConversation`), and the Reconnect card text says it before the click. The folder in the record wins
over the machine's default, so a reconnect runs where the first launch ran.

The pane's mark and Agents-tab harness come from the CLI actually launched
(`sshDefaultCli` is set from the record).

### Left out

- **No automatic reconnect on restore.** A restored remote pane is a dormant card with
  Reconnect, as every SSH pane is. A follow-up can offer an opt-in reconnect.
- No Key passphrase field on this path.
- A custom command cannot run remotely.
- The model menu in the form still comes from this PC's catalog. It is a suggestion
  list, and the pick is validated as a plain id.

## What step 1 leaves out

- No Windows-remote support work. See decision 1.
- No machine start or stop. See step 3.
- No change to how a pane launches. Only the new optional `-J` joins its command.
- No test against a real host in CI. The tests use stand-in programs, and the
  classifier is tested on OpenSSH's own wording.
