---
title: SSH panes
layout: default
parent: Features
nav_order: 8
---

# SSH panes
{: .no_toc }

<details open markdown="block">
  <summary>On this page</summary>
  {: .text-delta }
- TOC
{:toc}
</details>

---

An **SSH pane** is a pane whose process is *your own* `ssh` client, connected to
a remote host — optionally starting an agent CLI on the far end. It behaves like
any other terminal pane: it splits, docks, drags, maximizes, takes a name, and
scrolls back.

Two things it is *not*, and both are load-bearing:

- **Nothing orrerix-side runs on the remote host.** There is no daemon, no
  service, no protocol, no remote state orrerix owns. The pane's child process is
  a local `ssh.exe`; everything past that is between OpenSSH and the host you
  configured.
- **An SSH pane is a solo pane.** It can display and drive a remote agent, but it
  never gets the Orrerix tools (task board, decision inbox, channels). See
  [What doesn't work over SSH](#what-doesnt-work-over-ssh-and-why) — that
  boundary is enforced in code, not just documented.

You could always type `ssh host` into a Terminal pane, and that still works. What
this pane kind adds is saved connections, a first-class launch of a remote agent
CLI (with a resumable session for Claude Code, pi, omp, Copilot and Codex), a folder
browser and a branch chip read from the remote machine, restore across app restarts, and
honest degradation of every orrerix feature that needs a *local* filesystem.

## What you need

The Windows **OpenSSH client** (`ssh.exe`). orrerix looks for it on `PATH` first —
so a newer OpenSSH, or a wrapper you put ahead of the inbox client, wins, exactly
as it does for every other program on your machine — and then in the inbox
install directory (`%SystemRoot%\System32\OpenSSH`), which covers a stripped
`PATH`.

orrerix skips the `ssh.exe` that ships with Git for Windows, MSYS2 or Cygwin
when a Windows OpenSSH client is also installed. Those builds cannot use the
Windows ssh-agent, so a key in the agent or in a password manager such as
KeePassXC would not work. If Git's `ssh.exe` is the only client, orrerix uses it.

If neither turns up anything, **Create is refused** with:

> No ssh client found — orrerix looked on PATH and in the Windows OpenSSH install
> (System32\OpenSSH). Install the OpenSSH Client optional feature, or put ssh.exe
> on PATH.

That is deliberate: a pane that opened and died on its first line would tell you
much less.

## Knowing a pane is remote

A pane on another machine carries a **⇄ machine name** mark in its header, beside the
pane name. Hover it for the machine's address. A narrow pane shows the **⇄** alone, and
the narrowest pane keeps it, so a remote pane never looks like a local one.

A row of the [Agents tab](agents-tab.html#a-row) carries the same mark.

The [Sessions tab](session-browser.html#remote-sessions) also lists the sessions on your
machines: the ones still running there, and the conversations you can resume.

## Creating one

On a pane's welcome screen, pick **SSH — a remote shell or agent CLI over your own
ssh client**, then fill in the section that appears:

| Field | What it is |
| --- | --- |
| **Connection** | The saved connection to launch, or **New connection…**. Picking one fills every field below from it; the fields *are* the connection's editor, so what you launch is what gets saved. |
| **Name** | The label the picker shows. Free text, and not an identity — renaming a connection keeps the panes that use it pointed at it. |
| **Destination** | `user@host`, a bare `host`, or a `Host` alias from your own `ssh_config`. Required. One field rather than separate user/host boxes, because an alias has neither — and an alias is how your `ProxyJump`, `IdentityFile` and `User` come along for free. |
| **Port** | `-p`. Blank means orrerix passes nothing and your ssh config decides. |
| **Identity file** | `-i`. A **path** to a private key — never the key itself (see [below](#credentials-orrerix-holds-none)). Blank means your ssh config decides. |
| **Jump host** | `-J`. One or more hosts to go through, separated by commas (`bastion`, `ops@bastion:2222`, `first,second`). Each one follows the rules of a destination: no spaces, and it may not start with a dash. Blank means a direct connection. |
| **Key passphrase** | Shown once you have named an **Identity file**. If that key is passphrase-protected, type it here and orrerix runs `ssh-add` **once** before the pane opens, so your own ssh-agent holds the key and nothing asks again. Never saved (see [below](#credentials-orrerix-holds-none)); leave it blank and ssh asks you inside the pane instead. |
| **Remote shell** | **POSIX (sh/bash/zsh)** or **cmd.exe** — which shell's quoting rules the remote command is built for. A declaration, not a guess; see [Remote shell](#remote-shell-a-declaration-not-a-detection). |
| **Keepalive (s)** | `ServerAliveInterval`. Blank emits *nothing at all*, so your own ssh config's keepalive settings win untouched. |
| **Extra ssh flags** | Space-separated argv words passed to `ssh` verbatim and in order (`-o StrictHostKeyChecking=ask`). The escape hatch for anything the fields above don't model. |
| **Remote CLI** | The agent CLI to start on the far host, or **None — a plain login shell**. |
| **Remote folder** | A directory on the **remote** host to `cd` into before the remote CLI starts. |

Then **Create**. The pane converts in place, the ssh client starts, and whatever
your ssh setup wants to ask — host-key confirmation, a password, a 2FA code —
renders in the pane, because the pane is a terminal.

The connection is saved on Create, whether it was new or edited — best-effort: if
the file can't be written, the pane still connects and you are not blocked on the
record of it.

### Nothing you type is silently dropped

A value the saved connection would refuse is **refused at Create**, with the
reason, instead of being quietly discarded on the way to `ssh`:

- a **Port** or **Keepalive** outside its range (1–65535 and 1–86400) — you are
  told, rather than connecting on port 22 and wondering;
- a **Jump host** with a bad hop (a space inside it, or a leading dash) — refused
  whole, because a list with one hop removed would send the connection a different
  way than you wrote;
- an **Identity file** that is actually key material — refused: that field takes a
  path, and orrerix will not write a key into the connections file (see below).

A **Remote folder** with **Remote CLI = None** is the one case that is neither
refused nor honoured: there is no remote command for the `cd` to prefix, so the
launch warns inline —

> ⚠ Remote folder applies only when a remote CLI is set — a plain login shell
> starts wherever the remote host puts it. The folder stays saved on this
> connection.

— and keeps the value, because it becomes correct the moment you pick a CLI.
Synthesizing one (`cd … && exec "$SHELL" -l -i`) would quietly change what the
pane *is*: with no remote command ssh asks sshd for an interactive session and
sshd starts your login shell itself, while any remote command — even one whose
only job is a `cd` — makes it a *command* session with a forced pty. A different
session shape, to save one `cd` you can type in the pane.

## Credentials: orrerix holds none

Authentication is entirely your ssh setup's business — `ssh_config`, `ssh-agent`,
and interactive prompts in the pane. orrerix passes no `BatchMode`, so a prompt is
free to appear and you answer it in the pane. This mirrors how orrerix treats
GitHub: it stores no token and shells out to your authenticated `gh`.

### The one thing you can type that is a secret — and where it goes

**Key passphrase** is the exception that proves the rule, and it is worth being
precise about. When you fill it in, orrerix uses it **once**, immediately, to run
your own `ssh-add` on the identity file you named. The passphrase is not saved, not
written to any file, and not handed to the pane; the thing that ends up holding
your decrypted key is **your own ssh-agent**, exactly as if you had run `ssh-add`
in a terminal yourself. Leave the field blank and nothing happens at all — ssh
asks you inside the pane, which is what it always did.

Three things about this are worth knowing before you use it.

**On Windows the agent has to be running, and turning it on is a one-time
administrator step.** Windows ships the OpenSSH Authentication Agent service
**disabled**. If it is off, orrerix tells you so and opens no pane. In an
Administrator PowerShell:

```powershell
Set-Service ssh-agent -StartupType Automatic
Start-Service ssh-agent
```

**On Windows the agent keeps your key until you tell it to forget.** It is not a
session cache: keys survive a reboot (they live encrypted under
`HKCU\OpenSSH\Agent\Keys`), and the `-t` lifetime option is ignored by the Windows
agent, so orrerix cannot ask for a shorter one. Forget one key with
`ssh-add -d <path-to-key>`, or all of them with `ssh-add -D`. That is a real
trade: you are asked once instead of once per pane, and in exchange the agent
holds the key until you clear it.

**If it doesn't work you are never stuck.** A wrong passphrase, a missing agent
or a timeout ends the launch with the reason and **opens no pane** — so a bad
passphrase can never leave a pane hanging, because it never reaches one. Every one
of those messages also names the way through: blank the **Key passphrase** field
and let ssh ask you inside the pane.

### Remote machines: manage and test your connections

Every saved connection is also a **remote machine**. The **Remote machines**
dialog lists them and lets you add, edit and delete them without launching a
pane. Open it from the **⇄ machines** button in the top bar, or from **Manage
machines…** beside **Connection** in the launcher's SSH section. When it closes,
the launcher's picker shows what you changed.

It edits the same `sshprofiles.json`, so there is no second list to keep in step:
a machine you add here is a saved connection in the launcher, and the other way
round. The form has the fields in the table above, with **Default CLI** and
**Default folder** for **Remote CLI** and **Remote folder** — what a new pane on
that machine starts. Delete asks first, in the dialog. What you type stays in the
dialog if a save fails, and if you press **Escape** or **← Machines** in the
middle of an edit.

**Test** (on each machine, and **Test connection** in the form, which tests what
you typed before you save it) connects once with your own `ssh`, runs
`exit 0` and reports what happened. It uses `BatchMode`, so it cannot
answer a prompt. The answer is one of:

| Answer | What it means and what to do |
| --- | --- |
| **Connected** | ssh logged in and ran a command without a prompt. |
| **No login method accepted** | The machine answered but refused you. Check the user name and the identity file. If the key has a passphrase, load it with `ssh-add` first: the test cannot type one. |
| **Host key unknown** | ssh has not met this host. Connect once in a terminal, check the fingerprint and accept it. |
| **Host key changed** | The machine's key is not the one you saved. Stop unless you know why — it can mean someone is intercepting the connection. |
| **Cannot reach it** | The name does not resolve, or the connection was refused or timed out. Check the address, the port and the jump host. |
| **No answer in time** | Nothing came back in 20 seconds and ssh was stopped. With a **Jump host**, a likely cause is that the jump host is unreachable or ssh does not know it yet (it may be waiting at a prompt the test cannot answer): connect to it once in a terminal. |

The test does not start an agent and does not open a pane. It needs the Windows
OpenSSH client like a pane does (see [What you need](#what-you-need)).

### Start and stop a machine

A cloud machine is often switched off when you want it. Give the machine **power
commands** and orrerix switches it on for you when you launch on it, and can switch
it off again. Open **Edit** on a machine and expand **Power — start, stop and idle
timeout**. The commands run on **this PC**, with your own cloud CLI, which keeps
its own sign-in. Orrerix stores no cloud password, key or token.

A machine can carry these:

| Field | What it is for |
| --- | --- |
| **Start command** | Switches the machine on. Runs on a launch or **Reconnect** when the machine is stopped, and when you click **Start**. |
| **Stop command** | Switches it off. Runs when you click **Stop**, and on the idle timeout. |
| **Status command** | Prints the state. Its last line must say running, stopped, starting or stopping, in the CLI's own words. |
| **Resolve-host command** | Prints the machine's current address, for a machine that gets a new one each time it starts. |
| **Stop after idle (minutes)** | Stops the machine this long after its last pane closes. Blank means only when you click **Stop**. From 5 to 1440. |

A command is a program and its words, as one line of text. Put a word that holds
spaces in single or double quotes (`'my vm'`). Inside double quotes, `\"` is a quote and
`\\` is a backslash. Nothing else is expanded: no variable, no pipe, no `&&`.

**Presets** fill the four commands for you. Pick one, type the values it asks for
and click **Fill the commands**. You can edit the result before you save. Orrerix
keeps the final commands and not the preset's values.

| Preset | You need | Start | Stop | Host |
| --- | --- | --- | --- | --- |
| **AWS EC2** | AWS CLI, signed in. Instance id and region. | `aws ec2 start-instances` | `aws ec2 stop-instances` | The instance's public DNS name |
| **Azure VM** | Azure CLI, signed in. Resource group and VM name. | `az vm start` | `az vm deallocate`, so billing stops | The VM's public IP |
| **Google Cloud VM** | gcloud CLI, signed in, with a default project. VM name and zone. | `gcloud compute instances start` | `gcloud compute instances stop` | The external IP |
| **Hyper-V** | Hyper-V rights on this PC. VM name. | `Start-VM` in PowerShell | `Stop-VM` in PowerShell, a graceful shutdown | The guest's IPv4 address |
| **Custom** | Any program. | You type it | You type it | You type it |

The presets follow each CLI's documented commands and are not tested against your
account. Click **Test connection**, then **Start** and **Stop** once, before you
rely on them. Wake-on-LAN is not built in. Point **Start** at a script that sends
the packet instead.

**The Remote machines list** shows a status chip on a machine that has a power
command, and a **Start** or **Stop** button. Click the chip to read the status
again. **Stop** asks first, in the dialog, when panes are open on the machine, and
says how many.

**A launch (Run on, or the SSH kind with a saved machine) or Reconnect on a machine with power commands:**

1. orrerix reads the status. If the machine is running, it goes on to step 3.
2. If it is stopped, orrerix runs the start command and checks the status again and
   again, waiting longer each time, for up to five minutes. A machine that is still
   stopping is waited out first.
3. orrerix tries to connect with ssh until the machine answers, for up to five
   minutes. If there is a resolve-host command, it runs it on each try and connects
   to the address it prints, because the saved address is out of date after a
   start. A login problem or an unknown host key counts as "answers": the pane then
   asks you, as it always does.
4. The pane opens. The address from the resolve-host command is used for this one
   launch. It is never saved.

A toast shows the step, with **Cancel**. Cancel before the start command runs and
nothing is started. A start command that is already running cannot be taken back.
If the status command fails, orrerix does not guess: it tries ssh once, opens the pane if
the machine answers, and otherwise tells you what the status command said. A machine
with no power commands launches exactly as before.

**Stop after idle.** A machine is in use while any pane, in any tab, is connected to
it, or while a launch or Reconnect to it is under way. When the last pane closes, the
clock starts. At the limit, a toast says the machine will stop in 60 seconds, with
**Keep running**. Open a pane on it, start a launch, or click **Keep running**, and
nothing stops. If another notice covers the warning, or you dismiss it, orrerix warns
again and waits one more minute instead of stopping. Two rules keep it safe: only a machine with a
limit is ever stopped, and only after this run of orrerix has seen it in use. Opening
orrerix never stops a machine you are using from somewhere else.

> **The trust boundary.** The power commands are programs on this PC, and anyone who
> can write `sshprofiles.json` can make orrerix run them. That is the same trust as
> **Extra ssh flags**: it is your own AppData. The commands, and the text they print,
> are never written to a log.

### The connections file

Saved connections live in **`%APPDATA%\orrerix\sshprofiles.json`** (or
`%APPDATA%\loomux\sshprofiles.json` on an install that began before the rename
and has not been moved yet), a plain, hand-editable JSON file next to `tabs.json`
and `settings.json`. It holds
hostnames, ports, the *path* of an identity file, jump hosts, a remote folder, a
CLI name and your extra flags, the [power commands](#start-and-stop-a-machine) you typed for a machine, and `keepSessions` when you changed the [keep switch](#keep-an-agent-running-when-the-connection-drops) from its default (absent means the default, on). **orrerix never writes a password or a passphrase into it** —
including the one you type into **Key passphrase**, which is used and dropped
without the file being touched. Two structural guards keep that true rather than
merely stated:

1. **Read and write are both allowlists.** Only the declared fields are read in,
   and only those fields are written out — so a `password` or `passphrase` key
   hand-added to the file cannot survive one load/save cycle.
2. **The identity file is checked to be a path.** Paste a PEM blob into that field
   and it is refused, rather than written into the JSON.

Guard 2 has one honest gap, stated here rather than left to be inferred: it is a
**line-break test** (plus an armour-header test as a belt), because every real
key wraps its base64 body across lines — so a key body pasted as a *single line
with no header* looks exactly like a path and gets through. Nothing orrerix does
produces that shape, and the value is then handed to `ssh -i` as a filename that
does not exist, which fails loudly rather than storing anything. The guard fails
closed on everything a key actually looks like; it is not a content classifier.

Editing the file by hand is fine. A malformed *entry* is dropped on load rather
than taking the whole list with it; a file that won't parse as JSON at all is
renamed aside to `sshprofiles.corrupt.json` and orrerix starts from an empty
list — the same treatment `tabs.json` gets.

Launching a connection rewrites that whole file, so orrerix will not write it
until it has read it back. If your saved list has not loaded yet, the save waits
for it; if orrerix could not read the file at all — not corrupt, just unreadable
— the connection you just launched is **not saved**, rather than becoming the
only line in the file. The pane still opens either way. Re-picking **SSH** in the
launcher retries the read.

> **The trust boundary, stated plainly.** Anyone who can write
> `sshprofiles.json` can make your `ssh` do anything your `ssh` can do — the
> **Extra ssh flags** field reaches `ssh` as raw argv, exactly like a line in your
> own `~/.ssh/config`. That is accepted, not overlooked: it is your own AppData,
> and an attacker who can write there can already do worse. It is the reason the
> fields are *not* filtered against a list of "dangerous" options — that would be
> theatre over a file you control, while breaking legitimate flags.
> `docs/design/ssh-panes.md` argues it in full.

## Running an agent on the far end

**Remote CLI** offers the same catalog the Agent pane kind offers (minus *custom*,
whose command line is a *local* one you own), plus **None — a plain login shell**.
The name you pick is run on the remote host as written; orrerix's catalog decides
what *flags* it can add, not what the remote machine is allowed to have installed.
A name orrerix doesn't recognize warns and still runs:

> ⚠ "beam" isn't a CLI orrerix knows — it will be run on the remote host exactly as
> written, with no session id and no autopilot flags.

What actually reaches the far host, with **Remote CLI = Claude Code** and a
**Remote folder** of `/srv/app` on a POSIX remote, is **one** remote-command
string — every token individually quoted, so nothing in it can be re-read as
another argument, and the whole of it handed to your own login shell:

```
exec "$SHELL" -l -i -c 'cd '\''/srv/app'\'' && exec '\''claude'\'' '\''--session-id'\'' '\''<uuid>'\'''
```

### Run an agent on a remote machine

You do not have to open the **SSH** kind to start an agent on a machine you saved.
The normal **Agent** kind has a **Run on** list: **This PC** (the default) and one
entry for each machine in [Remote machines](#remote-machines-manage-and-test-your-connections).
**Manage machines…** beside it opens the same dialog.

Pick a machine and the form changes:

| What | With a machine picked |
| --- | --- |
| **Agent** | Any listed agent except *Custom*. A custom command line is a local one you own. |
| **Remote folder** | Replaces **Repository**. It starts as the machine's default folder. Blank means wherever ssh lands. It suggests folders from the remote machine as you type: click one, or press **Tab** to take it. See [Remote reads](#remote-reads-folders-branch-and-session-ids). |
| **Autopilot, Model, Thinking level** | Stay. The flags go on the remote command line, the same ones a local pane would get. |
| **Panes** | Fixed at 1. |
| **Worktree, Orrerix tools** | Hidden. They need this PC: worktrees are local git, and the Orrerix tools reach a server on this PC. |

The pane is an SSH pane. Everything under
[What doesn't work over SSH](#what-doesnt-work-over-ssh-and-why) applies to it,
including the [Orrerix tools boundary](#the-orrerix-tools-boundary).

A machine with [power commands](#start-and-stop-a-machine) is started first when it is
stopped.

Four things to know:

- orrerix reads the machine from the saved list **when you click Create**. If you
  edited or deleted it in the dialog after the form opened, the launch uses the
  machine as it is now, and a deleted machine refuses with a message.
- Nothing is checked on this PC's `PATH`. The agent must be installed on the
  remote machine.
- If the key has a passphrase and no ssh-agent holds it, ssh asks inside the pane.
  The **Key passphrase** field belongs to the **SSH** kind.
- **Copilot with Autopilot** shows its consent dialog in the remote pane. You answer
  it there. On this PC orrerix answers it for you; it cannot do that over ssh.

Claude Code, pi and omp get a session id from orrerix, so Reconnect can resume them. Copilot and
Codex choose their own id, which orrerix [reads from the remote machine](#remote-reads-folders-branch-and-session-ids)
after your first input, so Reconnect resumes them once it has found it. Every other agent
starts a new conversation on Reconnect, and so does a Copilot or Codex pane whose id was not found.
The Reconnect card says so, and a notice appears each time it happens.

### Which shell that runs in, and why it matters

`ssh host -- '<command>'` does **not** get you the shell you get when you log in.
sshd runs a remote command through your account's shell with `-c`, which makes it
neither a **login** shell nor an **interactive** one — so none of the files that
normally build your `PATH` are read, and a CLI you installed yourself is simply
not there:

```
bash: exec: copilot: not found
```

…on a host where `copilot` runs fine the moment you log in by hand. That is why
the remote command re-enters your shell as `"$SHELL" -l -i -c`. Both flags are
needed and neither is enough alone:

- **`-l` (login)** is what reads `/etc/profile` and `~/.profile` (or
  `~/.zprofile`, `~/.zlogin`), where `~/.local/bin` and `~/.npm-global/bin`
  usually get added.
- **`-i` (interactive)** is what gets you past the top of `~/.bashrc` — Ubuntu's
  stock one returns immediately in a non-interactive shell, and **nvm**'s
  `PATH` export sits below that line. `~/.zshrc` is interactive-only in the same
  way.

`"$SHELL"` and not a literal `bash`: your account's shell may be zsh or fish, and
`bash -lic` would read the wrong files entirely. It is read from the environment
sshd sets up from your account, not guessed here.

**The visible cost: MOTD and rc chatter can appear before the TUI.** A login
shell prints what a login shell prints — the message of the day, a shell banner,
anything your rc files `echo`. The pane already forces a pty (`-t`) because a
remote TUI needs one, so this lands in the scrollback above the CLI and is
harmless; if it bothers you, the usual `~/.hushlogin` and quieting your own rc
files work exactly as they do on a normal login.

**One rc pattern is not just noise, though.** If your `~/.bashrc` or `~/.zshrc`
ends in a line that *replaces* the shell for interactive sessions — the common
`exec tmux new-session -A …`, `exec screen -RR`, or `exec fish` — then that line
now runs, and it never returns. The pane lands in tmux (or screen, or fish) and
your remote CLI never starts. Nothing is lost and nothing is corrupted, but the
pane is not the pane you asked for. Two ways out: guard that line on `$SSH_TTY`
or on tmux not already running, the way such lines are usually written; or run
this connection as **Remote CLI = None** and start the CLI yourself inside the
session you land in.

**Startup cost is paid on every connect, including reconnects.** A login shell
runs your profile every time, and a heavy one — `nvm.sh`, or an
`/etc/profile.d` script that does a network lookup — adds that delay before the
CLI appears. Reconnect rebuilds the same command, so a flapping link pays it per
attempt.

This applies to the **POSIX** scheme only. **cmd.exe** has no login/non-login
distinction and no per-user rc file that sshd's invocation skips, so its remote
command is unchanged.

**Claude Code, pi and omp are the only remote CLIs that get a session id from orrerix**, and for a
structural reason rather than a preference: their session identity is a value
orrerix puts *on the command line*, which travels through ssh untouched. Every
other CLI's session id is *discovered* by reading a store on the machine the CLI
runs on. The local scan reaches your machine, not the far host, so it never sees a remote
session. orrerix reads the far host's stores itself for **Copilot** and **Codex** (see
[Remote reads](#remote-reads-folders-branch-and-session-ids)). A remote OpenCode or
Antigravity pane runs fine and records **no** session id, which is what makes its
reconnect honest instead of a resume of an id nobody can look up.

**No autopilot flags and no MCP/channel tools are applied to a remote CLI.** The
Autopilot and Orrerix-tools toggles belong to the Agent kind and are hidden here:
orrerix's MCP server listens on loopback only and its per-agent config reaches only
children orrerix spawns itself, so neither could be delivered to a process on
another machine.

### Remote shell: a declaration, not a detection

The remote's default shell is genuinely unknowable from here — probing it costs a
round trip and can still be wrong (a forced command, a `chsh`'d account) — so you
declare it, and the remote command is quoted for what you declared.

- **POSIX (sh/bash/zsh)** — single-quoted, the provably-safe scheme.
- **cmd.exe** — double-quote doubling, which is cmd.exe's own convention. Two
  inputs it cannot express are refused with a message rather than mangled: a
  token containing a newline (cmd.exe reads only the first line of a `/C` command
  and silently drops the rest) and one ending in `\`.

A remote whose sshd `DefaultShell` is **PowerShell is not supported in v1** — its
quoting rules are neither of the above. Reach such a host as a plain login shell
(**Remote CLI = None**), which needs no quoting at all.

## Restarting, disconnecting, reconnecting

**An SSH pane does not start anything by itself.** Only a pane with a
[kept session](#keep-an-agent-running-when-the-connection-drops) attaches again by
itself, and an attach starts no new agent and no machine.

### After an app restart

A restored SSH pane comes back as a **dormant card with a Reconnect button**.
Two independent reasons, neither of which applies to a local shell: the CLI on the
far end is an agent on *someone else's machine*, so an automatic reconnect that
started it again would spend **remote** credits with nobody watching; and a host
that is down, asleep, or behind a VPN that isn't up yet would put a TCP connect on
the boot path, where it may not fail for a minute.

A pane with a kept session is the exception: when it is first on screen, it makes
**one** attempt to attach to that session by itself. It can only attach. If the
session no longer runs, the card says so, and nothing else starts.

### After the connection drops

A dropped link makes `ssh` exit non-zero. The pane **stays open** — the bytes it is
holding ("Connection to host closed", a timeout, a refused key) are the explanation
— and a **Reconnect** card floats *over* that terminal rather than replacing it.
**Dismiss** drops the offer and leaves the pane exactly as it is.

A pane with a kept session also shows a countdown and attaches again by itself (see
[below](#keep-an-agent-running-when-the-connection-drops)).

A clean exit closes the pane as usual: typing `exit` on the far end, or a remote
CLI finishing, is not a disconnection.

### What Reconnect does

It re-derives everything from the **saved connection**, never from a captured
command line:

- your local ssh client is **re-probed**, so a machine that has gained (or lost)
  one since is read correctly;
- the connection is **re-read from `sshprofiles.json`**, so an edit you made
  between boots (a new port, a different remote folder) applies to the reconnect;
- a recorded Claude session is **resumed** (`claude --resume <id>`) when the
  connection still names Claude Code; otherwise it is a plain fresh connect. A recorded
  Copilot or Codex id is resumed in that CLI's own form (`--resume=<id>`, `resume <id>`);
- a pane started from **Run on** also records the agent, its flags and its folder,
  and Reconnect runs **that** line again. Claude resumes with `--resume <id>`, and pi
  and omp with `--session-id <id>`. The host, port, key and jump host are still read from
  the machine as it is now.
- a machine with [power commands](#start-and-stop-a-machine) is started first when it
  is stopped, and its address is resolved again.
- a pane with a [kept session](#keep-an-agent-running-when-the-connection-drops)
  attaches to that session when it still runs, so the agent you left is the one you
  see. When the session is gone, Reconnect starts the agent again in a new session
  with the same name, resuming the conversation as above.

If a recorded session could not be resumed — because you switched that connection
to a CLI whose session id orrerix cannot find — the pane says so rather than
letting you discover it by asking an agent about work it has no memory of.

**Reconnect fresh** is offered beside it when there *is* a recorded session: it
starts a new remote session instead of resuming, which is what you want when the
remote conversation is gone (deleted on the far host) and every resume fails. On a
pane with a kept session, Reconnect fresh first ends that session, so the fresh
start does not attach to the old conversation.

If the saved connection has been **deleted**, the card looks exactly as it always
does — Reconnect is live, and **Reconnect fresh** is still offered if a session was
recorded — and the refusal arrives when you **click**:

> This pane's saved SSH connection no longer exists — it was removed, or the
> connections file was reset. Open a new SSH pane to connect again.

There is nothing left to reconnect *with*, because the pane records the
*connection* and not a command line, and inventing one from a stale command line
would connect you somewhere you removed on purpose. The one case that says so at
mount, without a click, is a pane whose record carries no connection at all — an
`ssh` entry hand-written into `tabs.json` without an `sshProfileId`.

Two things Reconnect does not preserve on a pane **without** a kept session: the
**scrollback** of the dead session (the terminal is reset before the new client
starts, so the old session's tail cannot paint over the new one's first bytes), and
anything the remote process was doing that did not survive the disconnection. Such
a process gets the hang-up when the connection goes — which is precisely why a
resumable Claude session, and a kept session, are worth having.

## Keep an agent running when the connection drops

Each machine has a switch in **Remote machines**: **Keep agents running when the
connection drops**. It is on unless you turn it off.

With the switch on, an agent you start on that machine runs inside a **tmux**
session on the machine. When the connection drops (Wi-Fi, a laptop lid, a restart of
Orrerix), the agent keeps working, and the pane attaches to it again.

- **It needs tmux 3.0 or later on the machine.** Ubuntu 20.04 and later, Debian 11
  and later, RHEL 9 and Amazon Linux 2023 have it in their packages. Without tmux,
  or with an older one, the agent starts exactly as before, and a notice says so
  once per machine each time Orrerix runs.
- **POSIX machines and agent panes only.** A plain SSH shell (no remote CLI) and a
  Windows (`cmd`) machine are unchanged.
- **Orrerix uses its own tmux server.** The sessions are on a private socket
  (`tmux -L orrerix`), with no status line and no prefix key, and your
  `~/.tmux.conf` is not read. Your own tmux sessions are not touched: `tmux ls`
  does not show Orrerix's sessions. To see them, run `tmux -L orrerix ls`.

**Closing a pane ends the agent.** Closing the pane, closing its tab, or **Back to
launcher** ends the tmux session on the machine. When the machine cannot be reached
at that moment, a notice says the session is still running there; Orrerix ends it
at the next connection to that machine. **Closing Orrerix ends nothing**: the agents
keep running, and the panes attach to them when Orrerix starts again. If you start fresh instead and
choose to remember that, the saved panes are discarded, and so Orrerix ends their kept
sessions too.

**Automatic attempts.** After a drop, the card shows a countdown and attaches again
by itself: up to five attempts, after 1, 3, 8, 20 and 45 seconds. An attempt that
gets back in starts the count again. Use **Reconnect now** to try at once, or
**Stop retrying** to stop. An attempt only attaches: it never starts a new agent and
never starts a stopped machine. A login that asks for a password or a passphrase
waits for you in the pane, as before.

**What scrollback looks like after an attach.** The pane is cleared, then tmux's
history of the session (up to 20,000 lines, with colours) is printed above the
screen, then the live screen is drawn. So the scrollback is the session's own
history, not a copy of what the pane showed before. An automatic attempt that cannot get in leaves the
pane as it was, with the old output still readable.

**What differs inside tmux:**

- **Ctrl+B is not taken.** It reaches the agent on the first press.
- A full-screen program (for example opencode, or an editor) can leave stray lines in
  the scrollback when it scrolls.
- The pane's branch chip keeps the launch folder.

**The machine's idle limit.** A detached session is not an open pane, so a machine
with an [idle limit](#start-and-stop-a-machine) can stop while an agent runs on it.
The idle warning and the **Stop** question say how many agent sessions may still be
running there. After such a stop, Reconnect starts the agent again and resumes the
conversation when it can.

**A machine that ends your processes when you log out.** Some Linux machines end
every process of a user when their last login closes (`KillUserProcesses=yes` in
systemd-logind). There a kept session ends with the connection, and the pane's next
attach says it is no longer running. Run `loginctl enable-linger` once on the
machine to keep your processes.

**Keepalive.** A dropped connection is noticed by ssh's keepalive. With the switch on
and the **Keepalive** field blank, the dialog suggests a value; blank still leaves it
to your ssh config.

The reasons behind each choice are in the
[design note](https://github.com/willem445/orrerix/blob/main/docs/design/remote-session-keep.md).

## Remote reads: folders, branch and session ids

Three things need a look at the **remote** machine's disk: the folders of the **Remote folder**
field, the git branch of a pane's folder, and the session id of Copilot and Codex. orrerix reads
them through **one background ssh session per machine**. Nothing is installed on the remote
machine.

| Read | What you see |
| --- | --- |
| Folders | Suggestions under the **Remote folder** field. They appear when you focus the field and as you type, and a click or **Tab** takes one and goes one level deeper. Hidden folders are not listed. |
| Branch | The branch (or `(abc1234)` for a detached head) of the pane's remote folder, in the pane header. It updates when the shell reports a new folder, and about every 15 seconds while the pane is on screen, so a `git checkout` shows. A folder that is not a repository, or a machine without `git`, shows no chip. |
| Session id | After your first input in a Copilot or Codex pane, orrerix looks for the session that CLI **started** in the pane's folder on the machine after the pane did, and records its id. A session another terminal started earlier is never taken, and if two panes in one folder cannot be told apart, neither is. Reconnect then resumes it. The machine's clock is read, so a clock that is minutes off does not hide the session. |

How it works, and what it will not do:

- **One session per machine.** It opens when the first pane on a machine needs a read, and
  closes 30 seconds after the last one goes. It runs `ssh` with `BatchMode`, so it
  **never prompts**. Close the app and it ends.
- **It answers four fixed questions.** The remote command is a fixed text. A machine's extra ssh
  flags cannot add a command to it: orrerix refuses the session if a word follows the destination.
  A folder, a branch name or a file name on the remote machine is
  data: it is never run, even if it looks like a command.
- **A machine that cannot be read stays quiet.** A machine that needs a password, a locked
  key or an unknown host key cannot open the session. The folder list, the chip and the
  discovery then show nothing, with no message. orrerix **does not try again by itself**: a
  server that bans repeated failed logins would ban you too. It tries again when you act on
  the machine: **Reconnect**, **Start**, a launch onto it, or editing or testing it in the
  dialog. A network failure (a timeout, no route) is retried after a minute, then two, and so on
  up to an hour. Your pane's own ssh connection is not affected: it can still ask you in the pane.
- **Copilot and Codex only.** OpenCode and Antigravity keep their sessions somewhere
  this does not read, so their panes still start a new conversation on Reconnect.
- **A remote path never touches this PC's files.** The branch chip is text from the machine.
  The git view, the folder chip and the file tools stay off for an SSH pane.

Where a machine's address changes each time it starts (a cloud machine with a
[resolve-host command](#start-and-stop-a-machine)), the reads use only the address from the last
launch. With none (the machine was stopped, or never launched from here), there are no reads: a
saved address of such a machine may belong to somebody else by now.

## Copy files to and from the machine

An SSH pane has a **Files** view: two folder lists side by side, this PC on the left and the
machine on the right. Use it to copy files and folders in both directions. Click the **⇄** button in
the pane header to open it. The button shows on SSH panes only. The view floats over the terminal, as
the git view does, so the terminal keeps its size. Like the other views, it can be docked beside the
terminal from its **⬒** button.

| You want to | Do this |
| --- | --- |
| Go to a folder | Double-click a folder, press **Enter** on a selected one, or type a path in the bar and press **Enter**. **↑** or **Backspace** goes up. **↻** or **F5** reads the folder again. |
| Select | Click a row. **Ctrl**+click adds or removes one. **Shift**+click selects a run. **Ctrl+A** selects all. |
| Copy to the machine | Select items on the left, then click **Upload →**. Or drag the rows onto the right list. |
| Copy to this PC | Select items on the right, then click **← Download**. Or drag the rows onto the left list. |
| Upload from Windows Explorer | Drop files or folders on the machine's list. They go into the folder you see. Drop items from one folder at a time. |
| Make a folder | Click **＋** above a list, type a name and press **Enter**. |
| Show hidden items | Click **.\*** above a list. |
| Stop a copy | Click **Cancel** on its row. |

The machine's list starts in the pane's own folder, or in the home folder when the pane has not
reported one. This PC's list starts where you last were for this machine in this session, or in your
home folder.

**It asks before it replaces.** If a name in the target folder exists already, one question shows
under the lists: *Replace 3 existing files?* with **Replace**, **Skip those** and **Cancel**. A folder of
the same name is merged. A file cannot replace a folder of the same name, or the other way round: that
item is left out. If a folder holds more than 1,000 items, the list shows the first 1,000 and says so.
It cannot check names it does not list, so it asks before it copies into such a folder.

**Each copy is one row** at the bottom: what it copies, the file now moving, bytes done and total, a
bar, and **Cancel**. A copy goes on while the view is closed. When it ends, the row says
*Done* or why it failed, and the folder it changed is read again. A failure names the file where it
stopped. The files that were copied before it stay.

How it works, and what it will not do:

- **It uses the `sftp` client of the same OpenSSH as `ssh`.** The file `sftp.exe` must sit beside
  `ssh.exe`. The OpenSSH Client feature of Windows has both. Nothing is installed on the remote
  machine. The machine must run an SFTP server, which OpenSSH servers do by default.
- **It never prompts.** The copy runs with `BatchMode`, like the remote reads: a machine that needs a
  password or an unlocked key fails at once, with a message. Load the key into your agent, or connect
  once in a terminal pane, then try again.
- **It reads the options of the machine.** The port, the identity file, the jump host, the login name,
  `-o`, `-F`, `-4`, `-6` and `-C` carry over. A machine with any other ssh option (for example a
  port forward) cannot use the view, and the message names the option. Remove it from the machine in
  the **Remote machines** dialog, or use a second machine entry without it.
- **Links, special files and some names are left out, and the row says how many.** A link or a
  junction is not followed and not copied. A remote name that Windows cannot store (a `:`, a
  trailing dot, `CON`, `NUL`, and so on) is not downloaded, because it could point outside the
  folder you chose. A download takes only what you selected: anything else the machine lists is
  dropped. A link or a junction in the way of a download on this PC stops it. A file you **upload**
  with `*`, `?`, `[`, `]`, `{` or `}` in its name is not copied: `sftp` could read the name as a
  pattern and pick another file. A folder with those characters in its name is fine. A file of that
  name on the machine is downloaded; that case has not been run against a real Windows client, so
  if a download of such a name stops with *not found*, report it.
- **A bar can lag on Windows.** The Windows runtime may hold back what `sftp` prints until it ends.
  A download shows its progress from the files it writes, so it moves. An upload may show a still bar
  and the count at the end; the result and the name of a failed file are exact.
- **One copy is at most 5,000 files and folders, and 24 levels deep.** Select less, or copy in parts.
- **A copy does not resume.** A cancelled or failed copy leaves what it already copied. Start it again
  and answer the question about names that exist.
- **A remote path never touches this PC's files.** The two lists hold different kinds of path, and
  the view never gives a path of one to the other.

Left out on purpose: rename, delete, permissions, editing a remote file in place, and a Windows
machine on the far end. The design note has the reasons.

## Paste an image into a remote agent

An agent CLI on a remote machine cannot see your clipboard: its own image paste reads the clipboard
of the machine it runs on. So Orrerix does it for you. It copies the image to the machine over the
pane's own SSH settings, then types the file's path into the prompt, followed by one space. It does
not press **Enter**: add your question and send it.

| You do | In | What happens |
| --- | --- | --- |
| **Alt+V** | A remote agent pane (an SSH pane started with an agent) | The image on your clipboard is uploaded and its path is typed. With no image on the clipboard, a message says so. |
| **Ctrl+V** or **Ctrl+Shift+V** | Any SSH pane | Text pastes as before. Only when the clipboard has an image and no text is the image uploaded and its path typed. |
| Drop files from Windows Explorer on the terminal | Any SSH pane | Each file is uploaded and the paths are typed, in the order you dropped them. To copy folders, use the [Files view](#copy-files-to-and-from-the-machine). |

In a plain SSH shell (no agent), **Alt+V** still goes to the shell. A local pane does not change:
the CLI there reads your clipboard itself.

- **Where the files go.** `~/.cache/orrerix/paste` on the machine (or `$XDG_CACHE_HOME/orrerix/paste`).
  The folder is private (`drwx------`) and so is each file (`-rw-------`). Each upload removes the
  files there that are 7 days old or older. Closing a pane removes nothing, because the agent can
  still look at an image from an earlier turn.
- **Limits.** A clipboard image is at most 20 MiB and must be PNG, JPEG, GIF or WebP. A drop is at
  most 10 files of at most 50 MiB each. A folder or a link is refused.
- **It never prompts.** The upload runs with `BatchMode`, like the Files view: a machine that needs a
  typed password cannot take one. Load your key with `ssh-add`, then try again. A machine with a
  resolve-host command needs one connected pane first, so Orrerix knows its address.
- **A long upload shows a message with a Cancel button.** It stays until the upload ends. Press the
  same key again to bring it back. If the pane closes or reconnects during an upload, the upload
  stops and nothing is typed.
- **POSIX machines only.** On a machine whose remote shell is `cmd`, the keys work as before and a
  drop says why nothing happened.
- **The setting.** Set `"remoteImagePaste": false` in `settings.json` (see
  [Core concepts](../core-concepts.html)) and restart, to give **Alt+V** back to the CLI and stop the
  image paths above.

How each CLI takes the typed path:

| CLI | What Orrerix types | State |
| --- | --- | --- |
| Claude Code | The path | Documented by Anthropic: give Claude an image path. |
| GitHub Copilot CLI | `@` and the path | Documented by GitHub: `@` followed by the path attaches an image. |
| Codex, opencode, pi, agy | The path | Not documented. The agent can still open the file with its own tools; whether it shows as an attached image is not known yet. |

The design, with the reasons for each choice:
[remote-image-paste.md](https://github.com/willem445/orrerix/blob/main/docs/design/remote-image-paste.md).

## What doesn't work over SSH, and why

Everything below is a *local-filesystem* assumption, wired off deliberately
rather than left to produce a wrong answer:

| Feature | On an SSH pane |
| --- | --- |
| **Folder chip / folder picker** | Hidden. The pane's local working directory is home, and the directory the remote shell reports names a filesystem this machine cannot see. A picker would choose a *local* path and `cd` a shell on another machine into it. |
| **Branch chip** | Shows the branch of the **remote** folder, as text, when the machine can be read. It is not clickable: it is not a local repository. When the machine cannot be read, it is hidden. See [Remote reads](#remote-reads-folders-branch-and-session-ids). |
| **Git view** (`Alt+G`) | Opens, and never shows a repository. It has no local folder to read, so it sits on its placeholder — *"Waiting for the shell to report its folder…"* — which on an SSH pane is a wait that never ends, since the folder the remote shell reports is deliberately ignored. Misleading wording, but the alternative (pointing it at whatever local path happened to match a remote one) would be worse than showing nothing. |
| **External git watching** | Never registered. A watch here would either resolve to nothing or report an unrelated *local* repo's changes as though they were the remote one's. |
| **Session browser, usage meter, transcripts** | A remote session never appears. All three read stores on the machine the CLI ran on, and that machine isn't this one. Only Reconnect reads the far host's session files, for the one id it needs. |
| **The tab's agent counter** | An SSH pane counts for nothing. The CLI on the far end may well be an agent — but not one this orrerix spawned, supervises, or can account for. |
| **Orrerix tools** | Refused outright. See below. |

Typing *into* the pane works normally, including paste: it is a transparent byte
stream. An image or a dropped file is uploaded to the machine first, and its path is
typed: see [Paste an image into a remote agent](#paste-an-image-into-a-remote-agent).

### The Orrerix tools boundary

**An SSH pane never gets the Orrerix tools, and the launcher never offers the
box for one.** This is a refusal, not a degradation, because none of the
machinery degrades gracefully:

- **Worktrees** are local directories made by local `git`;
- **the MCP server** is loopback-only, and its per-agent config reaches only
  children orrerix spawns itself — so a remote agent could not use the task
  board, the decision inbox or channels at all.

The refusal is enforced in code at the pane, before any process starts, and
restore has no field that could smuggle that identity back in: an `ssh` entry
hand-edited into `tabs.json` still restores as an ordinary dormant SSH card.

**So an SSH pane is display-only** — a remote solo pane you drive yourself.
Making the Orrerix tools work on a remote machine (remote sessions in the browser,
remote usage, a tunnelled MCP server) would need an orrerix process on the far end.
This feature does not provide one.
