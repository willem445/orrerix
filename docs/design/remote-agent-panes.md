# Remote agent panes (#3949)

Status: all four steps (#3950, #3951, #3952, #3953), the file transfer view of step 5 (#3962), image paste of step 6 (#3979), and kept sessions of step 7 (#3980).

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

An SSH pane is still a solo pane.

## The three human decisions

These are settled. Do not reopen them in a step.

1. **Linux remotes first.** The remote shell is POSIX. A Windows remote
   (`cmd.exe`) keeps working as an SSH pane, but no step designs for it.
2. **A machine stops when the human clicks stop.** An optional maximum idle
   timeout may stop it earlier (step 3, #3952). Nothing stops a machine on its own
   without that setting.
3. **No tunnelled MCP server.** A remote agent does not reach an MCP server on the
   desk machine through the SSH connection.

## The steps

| Step | Issue | What it adds |
| --- | --- | --- |
| 1 | #3950 | The Remote machines dialog: add, edit, delete and test machines. Jump host support. |
| 2 | #3951 | A "Run on" selector in the Agent launcher. A remote agent gets the same flags as a local one (CLI, model, permission and autopilot, session id), built as one quoted remote command. Restore and resume work. |
| 3 | #3952 | Machine power: start, stop, status and resolve-host commands with presets (EC2, Azure, GCP, Hyper-V), a start on launch and Reconnect, a Stop button, and an optional maximum idle timeout. Wake-on-LAN is left out. |
| 4 | #3953 | Remote reads over one background SSH session per machine: the folder browser, the branch chip, and session-id discovery for CLIs other than Claude. |
| 5 | #3962 | A file transfer view for an SSH pane: this PC and the machine side by side, copy in both directions over `sftp`. |
| 6 | #3979 | Image paste into a remote agent pane: `Alt+V`, an image-only `Ctrl+V` and a file drop upload to a private folder on the machine and type the remote path. See [`remote-image-paste.md`](remote-image-paste.md). |
| 7 | #3980 | Kept sessions: a remote agent runs inside a tmux session on the machine, so it survives a dropped connection; bounded attach-only reconnect attempts. See [`remote-session-keep.md`](remote-session-keep.md). |

Step 1 changes no pane behavior. It gives the later steps a store they can rely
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

The command spawns a process from caller-chosen arguments, like
`ssh_add_identity`.

**The trust boundary.** The command takes no program name, but the arguments are
not harmless. They reach `ssh`, so `-o ProxyCommand=…`, `-o LocalCommand=…`
with `PermitLocalCommand=yes`, and `-F <file>` run local commands. The webview
is trusted, which is the same posture as a profile's `extraArgs`.

## Step 2: Run on (#3951)

The Agent kind of the launcher gets a **Run on** list: "This PC" or one entry per
machine in the shared store. A machine turns the launch into an SSH launch.

### A remote agent pane is an SSH pane

The pane has `sshProfileId` set. So every exclusion keyed on `isSshPane` holds with
no new code: hidden notes, the usage gap, no folder chip,
branch chip or git view, no count in the tab, no fork and no promote. Step 2 weakens
none of them.

### What runs where

| Part | Where it runs | Why |
| --- | --- | --- |
| The agent CLI and its flags | The remote machine | That is the goal. |
| The ssh client | This PC | It is the pane's process. |
| Model and thinking flags (`soloKnobArgv`) | Sent | They are CLI flags. |
| Autopilot flags (`agent_autopilot_flags` with `argv: true`) | Sent | They are CLI flags. |
| Session id (claude, pi and omp) | Sent | The id is a command-line value, so it survives ssh. |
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
`--resume <id>`, and pi and omp with `--session-id <id>` (both open or create). Step 4 adds copilot and
codex when a discovered id is recorded. Any other CLI starts a new conversation, and so does
copilot or codex with no id. A notice says so on every such reconnect (`newConversation`), and
the Reconnect card text says it before the click. The folder in the record wins
over the machine's default, so a reconnect runs where the first launch ran.

The pane's mark and Agents-tab harness come from the CLI actually launched
(`sshDefaultCli` is set from the record).

### Left out

- **No automatic reconnect on restore** in step 2. A restored remote pane is a dormant card with
  Reconnect, as every SSH pane is. #3980 adds one attach-only attempt for a pane with a kept
  session ([`remote-session-keep.md`](remote-session-keep.md)); nothing else reconnects by itself.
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
profile's `extraArgs`. The command is `async`, delegates its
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
another. The remote reads of step 4 read it instead of running a cloud CLI again, with no
age limit: the stop and the failed launch are what make it wrong, and they drop it. A launch does not
read it: each launch resolves again.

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

## Step 4: remote reads (#3953)

Three things need the remote machine's disk: the folders of the Run on form's Remote folder field,
the git branch of a pane's folder, and the session id of a CLI that stores it in a file. One
background ssh session per machine answers all three. Nothing is installed on the remote machine.

### Transport

`remoteprobe.rs` holds a `ProbeManager` (managed state, like `PtyManager`): one non-PTY `ssh`
child per machine id. The command line is

`ssh -T -o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=30 -o ServerAliveCountMax=3
<host arguments> -- exec sh -c '<loop>'`

The backend adds the options and the far command. The frontend sends the host arguments only
(`sshProbeArgs`: the pane's own builder with no command and no folder). The options come first, so a
machine's own flags cannot switch them off (ssh keeps the first value of an option). The far command is
a constant, built from `LOOP_LINES` in the source. It is one line with no single quote, so any login
shell carries it as one word. It runs under `sh` (a POSIX remote is the target, as in decision 1).

The child has piped stdin and stdout, a bounded stderr tail, and no console window. It runs in a
kill-on-close job object (the helpers of `sshtest.rs`), so a jump host's `ssh` dies with it. `kill_all`
runs where `PtyManager::kill_all` runs, and a session's `Drop` kills the child.

### Protocol

A request is one line: `<id> TAB <op> TAB <arg>`. A reply is framed:

```text
@@B <nonce> <id>
...lines...
@@E <nonce> <id> <exit code>
```

- **The nonce** is 128 bits from std's `RandomState` (constraint 2). It goes to the loop as the first
  stdin line, never as an argument, so another user on the machine cannot read it from `ps`. A file name
  that looks like a marker cannot forge one, because it does not know the nonce. A marker with another
  nonce or id is plain text. Lines before the begin marker are dropped, which is also how a stale reply
  to an earlier request is skipped.
- **The argument is data.** The loop reads the line with `read -r`, chooses the op with a fixed `case`
  and passes the argument to a function as `"$1"`. Nothing is spliced into code and nothing reaches
  `eval`. Each op runs in a command substitution with stdin from `/dev/null`, so a `cd` does not
  leak and a command cannot swallow the next request. The backend refuses, before a byte is written, an
  op outside the list, an argument with a tab, a line break, a NUL or any control character, one over
  1,024 bytes, and a malformed `sessions` argument.
- **Bounds.** A reply keeps at most 256 KiB and a line at most 8 KiB, and says `truncated` when it
  dropped more. Each op also caps its own output on the far side. Every request has a deadline (200 ms to
  60 s, 15 s by default). **At the deadline the whole session ends**: a half-read reply would leave the
  two sides out of step, so the next read opens a new session. The open has its own 25 s deadline.
- **The trust boundary.** The far command is fixed, but the host arguments reach ssh, so
  `-o ProxyCommand=…` runs a local command. That is the posture of `ssh_test_connection` and of a
  profile's `extraArgs`: the webview is trusted. The three commands (`remote_probe_open`,
  `remote_probe_request`, `remote_probe_close`) are `async`, delegate their whole body to the blocking pool,
  have no panic path and take every lock with `lock_safe`. Nothing is logged but a variant name.

### The ops

| Op | Argument | Answer |
| --- | --- | --- |
| `now` | none | The far clock in seconds. The skew is measured from it. |
| `ls-dirs` | a folder | `P<resolved folder>`, then `D<name>` for each visible subfolder (at most 500). `~`, `~/x` and a relative folder are read from the home folder. |
| `git-branch` | a folder | `B<branch>` (`git symbolic-ref --short -q HEAD`) or `H<short hash>` (`git rev-parse --short HEAD`). Nothing when it is no repository or `git` is missing. |
| `sessions` | `<cli> <since>` | `S TAB id TAB mtime TAB start TAB cwd` for each session file whose mtime is at or after `since` (a far-clock second), at most 300. `start` is the session's own start as ISO text (copilot `created_at`, codex first-line `timestamp`) and is empty when the file has none. copilot: `~/.copilot/session-state/*/workspace.yaml` (id from the folder name, `cwd:` field). codex: `~/.codex/sessions/**/rollout-*-<uuid>.jsonl` (uuid from the name, `cwd` from the first line's `session_meta`). |

A missing `git`, store or folder is an **empty answer**, never an error. The app treats "nothing here"
and "cannot tell" alike and shows nothing. The mtime comes from `stat -c %Y` with `stat -f %m` behind it,
and the listing from `find -mmin`; both exist on GNU, BSD and busybox systems.

### Lifetime

`remoteprobehub.ts` holds the rules, with injected I/O and clock.

- **Reference counted per machine.** A holder is an open SSH pane (`remotepanes.ts`) or the folder
  field while it has focus. The first read after a hold opens the session. When the last holder lets
  go, the session lingers 30 s and closes. A new holder in that time keeps it. A read with no holder
  is refused and opens nothing.
- **The host** (`probeHostArgs`). The frontend builds the arguments from the stored machine. A machine
  with a resolve-host command is read **only** at the address its last launch resolved
  (`resolvedHostOf`, no age limit). With none, it gets **no session**: its stored address is out of date
  by design, and a recycled cloud address belongs to a stranger, to whom a session could offer keys.
  A machine without that command uses its stored destination.
- **A machine that cannot be read goes quiet, and a refusal stays quiet.** A login that needs a prompt
  (password only, a locked key) or an unknown host key is **never retried on a timer**: a server that
  bans repeated failed logins (fail2ban's default is five in ten minutes) would otherwise ban the
  human's own reconnects, and a pane that stays open would retry all day. Only a human action resets it:
  a Reconnect, a Start, a launch onto the machine, and editing or testing it in the Remote machines
  dialog (`resetProbe`, `proberesets.ts`). A failure that may pass (a stderr naming a timeout, no route,
  a refused port or an unresolvable name; a missing ssh client; a refusal of the arguments) backs off: one
  minute (five for a missing client or refused arguments), doubling, capped at an hour, and a success starts it over. Reads answer
  at once with no connection and no prompt. Every feature degrades to nothing: no chip, no suggestions, no
  discovery, no message. A request that runs out of time ends the session and waits 15 s.
- **A hold can be tied to an element.** The folder field's hold is released on blur, and also by a sweep
  (every 10 s) when its input is no longer in the document, so a form closed with Enter or "Back to
  launcher" cannot keep a session open until exit. A pane's hold is let go as soon as the pane is disposed,
  not at the next tick (the tick does not run in a hidden window).
- **One open at a time**, shared by the reads that arrive while it opens. A dead session is replaced
  once per read, so a session that keeps dying cannot loop.

### The folder browser

The Remote folder field (`launcherrunon.ts`, `remotefolders.ts`) asks `ls-dirs` for the folder that
holds what is typed, after 250 ms without a keystroke. A listing is reused for 20 s, so typing within
one folder asks once. Only the newest answer repaints. A suggestion ends with `/`, so accepting it asks
for the next level. The list is part of the field's column and not a floating layer, so the dialog
grows and nothing is clipped. Click, **Tab** (the first or the highlighted one), `Enter` on a
highlighted one, arrows and `Escape` work.

### The branch chip

An SSH pane still ignores OSC 7 for everything local. It now keeps the remote path in its own field,
`Pane.remoteCwd` (`remotecwd.ts`): a POSIX path from `posixOscCwd` (never `normalizeOscPath`, which
knows Windows drives), seeded from the launch folder (blank means `~`). **No remote path reaches
`cwdRaw`, `refreshDir`, `dirInfo`, `setGitWatch` or a file API**; a test scans the new modules for those
names and checks that the pane's handler returns before it sets its local folder. The chip shows the
branch as text and is not clickable. The folder chip stays hidden.

`remotepanes.ts` reads `git-branch` when the folder changes (at most once per 2 s per pane) and about
every 15 s while the pane is on screen. It is one `setInterval` through `PollGate`, so a hidden window
stops it, and a tick that is still running makes the next one return at once. A pane that is not on
screen is skipped.

### Session ids

copilot and codex choose their own id and write it to a file on the machine they run on, so the local
scan never sees it. For a remote pane with no id, after its first input, `remotepanes.ts` reads the
machine's clock, resolves the pane's folder to an absolute path, lists the session files whose mtime is
since the pane's process started, and hands them to the **same matcher** the local reconciler uses
(`planSessionAdoption`) with two changes:

- **Folders compare as POSIX** (`posixCwdKey`: case kept, `//` and `.` collapsed). The matcher took
  a `normalize` parameter for this. `/srv/App` and `/srv/app` are two folders there.
- **Times are the machine's, and they are START times.** A file's mtime only says something wrote to it
  lately, so a session another terminal (tmux, another PC) still uses in that folder would pass for
  ours. The row carries the session's own start, and a session is a candidate only if it **started at or
  after the moment this pane's process started** (its launch or its Reconnect, `remoteLaunchedAt`),
  not the first keystroke: copilot makes its session when it starts, and a password or a long prompt can
  come well before codex's first prompt. A row with no start (a file with no `created_at`, a time with
  no zone) is never adopted; if copilot does not write `created_at` on a machine, copilot discovery
  there adopts nothing and Reconnect starts a new conversation. `clockSkewMs` (from `now`, centred on
  the truncated second and the round trip) moves the launch time onto the machine's clock, rounded down to
  a whole second. Tests pin: a machine minutes behind still matches, one minutes ahead does not hand over
  an older stranger's session, and a still-active older session loses to ours.

The refusal on ambiguity stays: two panes in one folder that both match a session adopt nothing, and
panes launched apart adopt in turn (the first takes its own, and the second's candidate is then
uncontested). Two panes launched together with two sessions after both stay refused, since nothing
tells them apart. An id already
on another pane is never taken. The id is recorded with `adoptSessionId` and saved like a local
adoption. A pane stops looking after two hours with no file, and a machine's files are listed at most
every 20 s.

Reconnect resumes it. `sshCanResumeRecordedId(cli, id)` is true for copilot and codex and for an id of the
shape the loop emits (hex and dashes, so a value that came back from a machine cannot carry an option
or a quote into a command line). It is a different question from `sshMintsSessionId` (claude and pi,
ids orrerix mints). The resume words come from `agentResumeCommand`, the local restore function, so
copilot gets `--resume=<id>` and codex gets `resume <id>`. The new-conversation notice now fires only
when no id could be resumed. **Reconnect fresh** is offered beside a recorded id, as before.

### What step 4 leaves out

- **opencode** keeps its sessions in SQLite and **agy** has its own records. A remote pane of either
  still starts a new conversation on Reconnect. A follow-up can add a read op for each.
- **No automatic reconnect** on restore or on a drop in step 4. #3980 adds bounded, attach-only
  attempts for a pane with a kept session ([`remote-session-keep.md`](remote-session-keep.md)).
- No hidden folders in the browser, and no `~user` form.
- No local fallback when a machine cannot be read, by design.
- No test against a real host in CI. The Rust tests run the frame parser, the bounds, the deadline and
  `kill_all` against this test binary acting as the far side (on every platform), and the real far loop
  under a local `sh` on unix.

## Step 5: file transfer (#3962)

An SSH pane gets a **Files** view: two folder lists (this PC, the machine) and copy in both
directions, by buttons, by drag, or by dropping files from Windows Explorer. The user page is
[`ssh-panes.md`](../features/ssh-panes.md#copy-files-to-and-from-the-machine). This section holds the
reasons.

### One more read op, still read-only

The machine's list comes from a new probe op, `ls`. It answers `P<resolved folder>`, then one row per
entry: `E TAB type TAB size TAB mtime TAB name`. The type is `f`, `d`, `l` or `o`. GNU `find -printf`
prints the rows in one process. A `find` without `-printf` (BSD, busybox) takes a loop that asks `stat`
once per entry. The loop text keeps its rules: no single quote, no line break, the path as the
tab-separated argument, never parsed by a shell. A name with a tab or a line break splits into
rows that fail the app's check, so it is dropped, not mangled. The loop prints at most one more row
than `LS_MAX_ENTRIES` (1,000), so the app can tell a full folder from a cut one, and the view says
when it was cut. The probe stays read-only: making a folder is a transfer job, not a probe op.

### sftp in batch mode, not `-r`

`remotexfer.rs` runs `sftp.exe` (beside the resolved `ssh.exe`) with `-b -` and writes the batch to
its stdin. The app builds the batch itself, one command per line: one `put` or `get` per file, an
`lcd` before the uploads of a folder, and `mkdir` for each remote folder. It never sends `put -r` or
`get -r`, and never a `cd`. Three reasons:

- **The app has checked every name before it is a path.** A recursive `get` lets the far side choose
  the names of the local files. With single commands the app has seen each name and can refuse it.
- **A failure names its file.** `sftp` stops at the first command that fails in batch mode, and it
  echoes each command to stdout (`sftp> get /srv/a.txt /home/me/a.txt`) before it runs it when its
  input is not a terminal. The echo count says which command runs now, so the files before it are
  finished and the failure names the one that was running. The error is that command's label and the
  end of stderr, as one paragraph. The count is read to the end of the pipe after `sftp` exits, so
  it is exact even when the echo arrives late.
- **Progress comes from two places.** On the Windows C runtime a pipe gets full buffering, so the
  echo may reach the app only when `sftp` ends. A download therefore does not wait for it: it
  watches the planned local files in order on the disk (`DownloadWatch`), and a file that already
  existed counts only once it differs from what it was when the job started. An upload has only the
  echo for live progress, so on that runtime its bar may stay still until the end. The end, the
  count of files and the name of a failed file are exact either way. Nothing here asks `sftp` for
  finer progress.

An existing folder is not an error for an upload: its `mkdir` has a leading `-`, which tells `sftp`
to go on. The New folder button is a plain `mkdir`, which fails if the name exists.

### The host arguments are mapped by a closed function

The frontend sends the same host arguments as the probe (`sshProbeArgs`). `sftp_host_args` maps them to
`sftp` form and refuses what it does not know: `-p N` becomes `-P N`, `-l user` becomes
`-o User=user`, `-i`, `-J`, `-o`, `-F` pass through with their value, and `-4`, `-6`, `-C` pass
through. Any other option is refused with its letter, never dropped: a dropped `-L` or `-A` would
change what the connection does without a word. `check_host_words` (the probe's check, now shared) refuses
a word after the destination, a bare `--` and a control character first. The fixed options come
before the machine's own (ssh keeps the first value): `-q`, `BatchMode=yes`, `ConnectTimeout=10`, a
keepalive. A destination with `:` or `/` is refused: `sftp` would read it as `host:path`.

### Names: the three checks

1. **A remote name becomes a local path in one function.** `local_destination` checks every segment
   (`check_remote_name`: no `/`, `\`, `:`, `< > " | ? *`, no control character, not `.` or `..`, no
   trailing dot or space, no Windows device name even with an extension) and then asserts that the
   result is the chosen folder plus exactly those segments, each a plain name. A name Windows would
   store as the same file as another (a case difference) is left out as the second.
2. **A path in a command is escaped in one function.** `sftp_arg` writes a path in the unquoted form
   of the word parser of `sftp.c` (`makeargv`): a backslash before a space, `"`, `'`, `#`, `\` and
   `* ? [ { }`, and a refusal of a control character, so no path can start a new command line. This was
   read in the sources of OpenSSH 8.1p1 (the `sftp` of Windows 10) and of the current release: in
   the unquoted state the parser keeps the backslash before `* ? [ \` (and `{ }` in the current
   release) and drops it before any other character, then `get` and `put` glob their first path,
   which reads `\x` as the character `x`, and `undo_glob_escape` strips the backslash from the
   second path, from `lcd` and from `mkdir`. So one form returns the path exactly, for a source, a
   target and a folder. Double quotes read the same way by the source (inside them the parser escapes a
   plain `* ? [` for the glob step), so they would also carry a path; the unquoted backslash form is
   the one in use, and the one `src-tauri/tests/remotexfer.rs` models and runs over awkward paths on
   both versions. Windows paths go to `sftp` with forward slashes.
3. **Every path of `get`, `put` and `mkdir` is absolute, or `./name`.** `get` and `put` read a word
   that starts with `-` as a flag, so a file named `-a.txt` cannot be sent bare. Before OpenSSH 9.0
   `get` joins the working folder, unescaped, to a relative path and globs the result, so a `cd`
   into a folder with `[` in its name made a bare `get "f"` miss. So a download is
   `get <absolute remote> <absolute local>`, an upload is `put ./name <absolute remote>` after an
   `lcd` to its folder, and no `cd` is sent. `lcd` is not globbed, so a local folder with a bracket
   in its name is safe.
4. **One residual: the source of an upload.** The first path of `put` is globbed by the `glob` of
   this PC, and the Windows port of that could not be read here, so the escape of a pattern
   character in it is not relied on. `check_upload_leaf` refuses a file name with `* ? [ ] { }`: the
   file is skipped and counted, never sent to the wrong target. A download has no such limit, and
   there it does rely on the escape of step 2: its first path is globbed too, and a literal bracket
   can be written no other way. That was read in the sources of 8.1p1 and the current release, and
   the Windows port's own glob code was not. If it differs, the likely result is a "not found" that
   stops the batch and names the file; a file of another name is the worse result, and no test or
   source reading here rules it out.

The listing of the machine is trusted for names and for nothing else. A row whose first segment is
not exactly one of the names the human selected is dropped. The local folders of a download are the
folders above each planned file, from the file's own segments (the machine's folder rows add
only empty folders, after the same checks). Every one of them is checked, shallowest first, before
`sftp` runs: a link or a junction on the way, a file where a folder goes, or a link or a folder where a
file goes fails the job. The walk of an upload does not follow a link or a junction, and is bounded
(5,000 entries, 24 levels): a larger selection is refused, not cut. The question before a copy
names top-level names only; a folder of the same name is merged, and its files of the same name are
replaced.

### The listing of a download

A download needs the files inside the chosen folders. A second, short `ssh` child runs a constant
`sh` script (`enum_command`) and reads the folder and the names from its stdin, so no name is parsed by
a shell. It prints `D` and `F` rows (type, size, path below the folder), skips links and names with a
control character, and prints at most 5,001 rows. The app refuses a selection of more than 5,000. The
script has its own tests under a local `sh`, including a name that looks like `$(touch x)`. A far
machine that lies about its own files can only make the download fail or skip: every name still goes
through the three checks.

### Jobs, events, cancel and exit

`remote_xfer_start` returns at once. The job runs on its own thread and streams one event name,
`remote-xfer`, tagged with the id the frontend chose: `{id, file, bytesDone, bytesTotal, filesDone,
filesTotal, done, error?, cancelled, note?}`. The runner emits when the numbers change and at most once
per 150 ms, and exactly one event with `done` set. `remote_xfer_cancel` sets the job's flag, and the
runner kills the child within 50 ms. Both children run in a kill-on-close job object
(`sshtest::enrol`), so cancelling, closing the pane and closing the app never leave `sftp` running, and
a jump host's `ssh` dies with it. The pane's dispose cancels its jobs, and the window's end cancels
all of them. The frontend keeps the jobs: a job goes on while the view is hidden.

The three commands (`remote_xfer_start`, `remote_xfer_cancel`, `remote_xfer_home`) spawn processes
from the caller's arguments and copy files of the machine that runs them, like
`ssh_test_connection`. `remote_xfer_home` gives the local panel a start folder;
no frontend code names a home folder path.

### The view

`transferview.ts` mounts as another embed kind (`transfer`) through the same registry as the git
view and the file editor: a `.git-overlay` over the terminal, never a resize of the PTY, and dockable.
Its header button exists only when the pane is an SSH pane (`PaneViews.syncTransferBtn`). The panels are
one class (`transferpanel.ts`) over a `PanelSource` with the path type as a parameter: the local panel
holds `LocalPath`, the remote panel `RemotePath`, and the bridge (`remotexfer.ts`) takes the right type
for each side, so passing a path of one side as the other is a compile error. A `RemotePath` is only a
path the machine resolved (the `P` row). `test/transfermodel.test.ts` also scans the view's code for
`cwdRaw`, `refreshDir`, `dirInfo` and `setGitWatch`. Drag uses the window's mouse events
(`startDragSession`), not HTML5 drag and drop: Tauri's file-drop handling is on, and it turns HTML5
drag and drop off inside the webview. A drop from Windows Explorer arrives through one new narrow
transport member, `onFileDrop`, and the view hit-tests the point against the machine's panel.

### What step 5 leaves out

- **Rename, delete, permissions and editing a remote file.** Out of scope for this step.
- **A Windows machine on the far end.** The listing is a POSIX `sh` script (decision 1).
- **A shortcut key.** Every free `Alt` letter would need a check against the reference of each agent
  CLI (the `shortcuts.ts` convention), and none was done. The header button opens the view.
- **Resume of a half-copied file, a speed limit and a parallel copy.** One job is one `sftp` child.
- **Upload sources with `* ? [ ] { }` in the file name.** See the fourth check above.
- **No test against a real host in CI.** The Rust tests use this test binary as a stand-in `sftp` and
  `ssh` (progress, a failure at one command, cancel, the batch that arrives on stdin), and run the real
  listing scripts under a local `sh` on unix. The DOM glue is validated by hand.

## Step 6: image paste (#3979)

The agent CLI of a remote agent pane reads the far machine's clipboard, not the human's. Step 6
uploads the image on this PC's clipboard (`Alt+V` in a remote agent pane, or a `Ctrl+V` whose
clipboard has no text) or the files dropped on an SSH pane's terminal to
`~/.cache/orrerix/paste` on the machine, and types the remote path into the prompt. It reuses the
transport rules of steps 4 and 5 (`PROBE_OPTIONS`, `check_host_words`, the kill-on-close job) with
its own short `ssh` child and a constant far script, not `sftp`, because the CLI needs an absolute
path and the folder needs a private mode and an age sweep. The decisions and their reasons are in
[`remote-image-paste.md`](remote-image-paste.md).

## What step 1 leaves out

- No Windows-remote support work. See decision 1.
- No machine start or stop. Step 3 added them.
- No change to how a pane launches. Only the new optional `-J` joins its command.
- No test against a real host in CI. The tests use stand-in programs, and the
  classifier is tested on OpenSSH's own wording.
