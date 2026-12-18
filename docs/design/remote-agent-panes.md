# Remote agent panes (#3949)

Status: steps 1, 2 and 3 of 4 (#3950, #3951, #3952). Step 4 is described below and is not built.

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
| 3 | #3952 | Machine power: start, stop, status and resolve-host commands with presets (EC2, Azure, GCP, Hyper-V), a start on launch and Reconnect, a Stop button, and an optional maximum idle timeout. Wake-on-LAN is left out. |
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

## Step 3: machine power (#3952)

A machine can start, stop and report its state, and a launch starts a stopped one.
Nothing stops a machine on its own except an optional idle limit the human sets.

### The fields

Six optional fields join the profile. Each follows the contract above: optional,
read and written through the one allowlist, and omitted when empty. A build without
this step drops them on its next save, and nothing else changes.

| Field | Type | Meaning |
| --- | --- | --- |
| `powerStart`, `powerStop`, `powerStatus`, `resolveHost` | list of words | One command each: a program, then its arguments. 1 to 32 words, at most 1,024 characters each, no NUL or line break, and the program word not blank. A command with one bad word is dropped whole, because a command with a word missing runs something the human did not write. |
| `powerPreset` | short id | The preset the commands were filled from. It picks the status keyword table and nothing else. |
| `idleStopMinutes` | whole number, 5 to 1440 | Stop the machine this long after its last pane closes. Absent means never. |

The profile stores the final words, never a preset's template. A preset fills
`{instanceId}`, `{region}`, `{resourceGroup}`, `{vmName}` and `{zone}` in the dialog
from values the human types, and the human can edit the result. The dialog refuses to
save a command that still holds a placeholder. The values the human typed for a
preset are not saved.

**No secret is stored.** A command holds a program and arguments. A cloud CLI keeps
its own sign-in. The profile allowlist drops any other key, as before.

### No cloud knowledge in the backend

`run_machine_command` (`machinecmd.rs`) takes a program and words. It never reads the
program's name or its output. Everything cloud-specific is frontend data in
`src/machinepresets.ts`: the four commands per cloud and the words each CLI prints for
each state. A new cloud, or a private script, needs no backend change. This follows
the rule that product code holds no toolchain special case.

The preset words are not tested against a live account. They follow each CLI's
documented syntax. Wake-on-LAN is not built in: it needs a UDP send, which a start
script can do.

### The runner

It is the connection test's runner (`sshtest.rs`) with two readers. The child has no
console window and null stdin, runs in a kill-on-close job object that is dropped on
every path, and is killed at a deadline of 1 to 300 seconds. The reply is the exit
code and the last 4 KB of stdout and of stderr. A command that ran and failed is data
(`Exited` with a code). The other endings are `TimedOut`, `NoProgram` and `Failed`.

The program is found on this PC's `PATH` with the lookup a pane uses for a CLI. A
`.cmd` or `.bat` shim (`az.cmd`, `gcloud.cmd`) runs through `cmd.exe /d /v:off /s /c`.
`cmd.exe` parses the line again, so no quoting makes every word safe. The runner
refuses a command when a word holds `"`, `%`, `^`, `&`, `|`, `<`, `>`, a line break,
or a trailing backslash, and runs nothing. A native program has no such limit: Rust
quotes its words and no shell reads them. The presets for the cloud CLIs avoid those
characters (a test checks it). The Hyper-V preset uses `|` inside a PowerShell
script, and PowerShell is an `.exe`.

### The trust boundary

The program and the words come from the caller. In the app they are the human's own
text in the machine's profile. The webview is trusted, which is the posture of a
profile's `extraArgs`. The command is **disabled on the remote-engine roster**
(`remote-engine-protocol.md` §5.4): a remote peer must never choose a program that
runs on the machine that holds the panes. The command is `async`, delegates its
whole body to the blocking pool, and has no panic path. Its one breadcrumb carries the
outcome's variant name. The words and the output are never logged.

### A launch

`prepareMachine` (`machinepowermodel.ts`) runs before a Run on launch and before a
Reconnect, on a machine that has a status or a resolve-host command. Every step is
injected, so a test drives it with fakes and a fake clock.

1. Read the status. `running` goes to step 3.
2. `stopped`: run the start command, then read the status again and again until it
   says `running`, with waits of 2 s growing by half to 10 s, for at most 5 minutes
   after the start command. With no start command the launch is refused with a
   sentence. `stopping` is waited out first.
3. Poll until ssh answers, for at most 5 minutes. Each round runs the resolve-host
   command first, when there is one, and then one connection test (`ssh_test_connection`)
   against that destination. A login failure or a host-key problem counts as "answers",
   because the pane can ask the human. Refused, unreachable and timed out mean keep
   waiting. A missing ssh client ends the wait at once.
4. Open the pane against the machine that came back.

**The resolve-host command runs before the ssh poll, not after it.** A cloud machine's
address usually changes when it starts, so the saved destination is out of date, and a
poll against it can never succeed. The poll therefore tests the resolved address.

**The resolved host is checked like input.** It must come from a command that exited 0
and printed one non-blank line that is one word of letters, digits and `. : - _`, that
starts with a letter or a digit, and that is not `None`, `null` or similar (what a
cloud CLI prints for "no value yet"). A value that fails is waited out, not passed to
ssh. A good one replaces the host part of the destination and keeps a `user@` prefix.
It is used for this launch and never written to the profile, and the pane still
records the machine's id.

**A status that cannot be read is not a reason to refuse.** A failed command, or output
no table knows, reads as `unknown` and never starts anything. One ssh test decides: if
the machine answers, the launch goes on. If not, the launch is refused with what the
status command said. The status keyword tables are per preset, with generic words behind
them. A line holding "not" reads as `unknown`.

**The plan is checked first.** The launch builds its ssh command before it prepares the
machine, so a refusal that needs no machine never starts one.

**Progress and cancel.** A toast shows each step with a **Cancel** button, and the
launcher's Create button shows the same text. The Reconnect card shows the result. Cancel
is checked after every step, so it ends the wait within a second. A start command that is
already running cannot be taken back.

### Stop, and the status chip

Each machine row in the Remote machines dialog has a status chip and a **Start** or
**Stop** button. The chip is a button that reads the status again. **Stop** asks in the
dialog when panes are open on the machine, and says how many. One power command runs per
machine at a time.

### The idle limit

`IdleTracker` (`machinepowermodel.ts`) holds the rule, with the clock passed in. A
machine is in use while any pane that is connected (not a dormant card, not exited)
has its id, or while a launch or Reconnect to it is in flight. A launch has no pane yet
while it starts the machine and resolves its host, and it must still count. Only a machine with `idleStopMinutes` and a stop command is looked at. It
is looked at only after this run of the app has seen it in use, so starting orrerix
never stops a machine used from elsewhere.

When the last pane closes, the clock starts at the next tick. At the limit the tracker
asks for a warning, and the runtime shows a toast with **Keep running** for 60 seconds.
A pane or a launch that starts in that time, or **Keep running**, cancels the stop. All
machines due in one tick share one toast, and the toast has an owner, so a progress toast
for a launch never hides it. After 60 seconds the runtime checks that the warning is
still on screen. If another toast replaced it, or the human dismissed it, the runtime
warns again and waits one more 60 seconds instead of stopping. Then `runIdleStop`
reads the status when there is a status command, skips a machine that is already
stopped, and checks the machine's use again **after** that read and immediately before
the stop command, because the read can take a minute. The stop command and a launch's
start command share one per-machine exclusivity, so they never overlap. After a stop the
machine must be seen in use again before it can be stopped again.

### The resolved host is remembered, in memory only

A resolve command's result is kept in memory (`resolvedHostOf` in `machinepower.ts`):
the host and when it was read. It is never written to the profile. A stop of the machine
and a failed launch drop it, because a stopped machine's address can be reused by
another. A later step's probes may read it instead of running a cloud CLI again, and
decide for themselves how fresh is fresh. A launch does not read it: each launch
resolves again.

`machinepower.ts` ticks every minute with one `setInterval`, started by one line in
`main.ts`. The limit can therefore run up to one minute late.

### What step 3 leaves out

- No Wake-on-LAN.
- The SSH kind of the form has no power fields of its own: it edits one connection, and
  the stored machine's power fields are kept on save (`withPowerFrom`). A launch from it
  runs the same prepare step as Run on and Reconnect, so a machine with a resolve-host
  command never connects to a saved address that may be out of date. The step runs after
  the passphrase is handled, so a refused passphrase never starts a machine.
- No status polling in the background. The chip reads when the dialog opens and when it
  is clicked.
- No test against a real cloud in CI. The tests use stand-in programs (`cmd.exe /C echo`,
  a batch file the test writes), and the preset words are checked for shape.

## What step 1 leaves out

- No Windows-remote support work. See decision 1.
- No machine start or stop. Step 3 added them.
- No change to how a pane launches. Only the new optional `-J` joins its command.
- No test against a real host in CI. The tests use stand-in programs, and the
  classifier is tested on OpenSSH's own wording.
