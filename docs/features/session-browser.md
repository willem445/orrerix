---
title: Session browser & editor
layout: default
parent: Features
nav_order: 5
---

# Session browser & editor launch
{: .no_toc }

<details open markdown="block">
  <summary>On this page</summary>
  {: .text-delta }
- TOC
{:toc}
</details>

---

## Session browser

Press **`Ctrl+Shift+P`** (or the *sessions* button) to open the session browser.

The panel it opens in has **two tabs**. Sessions is this page; the second is the
[Agents tab](agents-tab.html), which lists the panes already open in this window
and what each one is doing. `Ctrl+Shift+P` and the *sessions* button always open
the Sessions tab; the *agents* button opens the other one. Switching between them
does not resize your panes — only opening and closing the panel does, exactly as
it always has.

The list shows every session orrerix found, including the ones an earlier
Orrerix version's orchestration minted.

The list is in **groups**, each with a header row: one for each
[saved machine](#remote-sessions), marked **⇄**, and then **This PC**. Press a
header to close or open its group; Orrerix remembers the choice. A typed filter
searches every group and opens them all.

### Sessions

The individual agent sessions orrerix found on this machine:

- **Claude Code** — `~/.claude/projects/*/*.jsonl` (titled by the first real
  prompt, resumed with `claude --resume <id>`).
- **Copilot CLI** — `~/.copilot/session-state/*/workspace.yaml` (resumed with
  `copilot --resume=<id>`) (#458).
- **OpenCode** — its own SQLite store, `~/.local/share/opencode/opencode.db`
  (`$XDG_DATA_HOME` and `$OPENCODE_DB` are honoured, exactly as opencode itself
  resolves them), resumed with `opencode --session <id>`.
- **pi** — `~/.pi/agent/sessions/--<your-folder>--/<timestamp>_<id>.jsonl`
  (`$PI_CODING_AGENT_SESSION_DIR` and `$PI_CODING_AGENT_DIR` are honoured, in
  that order, exactly as pi itself resolves them), titled by the first real
  prompt and resumed with `pi --session <id>`. If you point
  `$PI_CODING_AGENT_SESSION_DIR` somewhere, pi writes session files straight
  into it with no per-folder subdirectory — both shapes are read, so a store
  you have used both ways lists everything in it.
- **omp** — `~/.omp/agent/sessions/<your-folder>/<timestamp>_<id>.jsonl`, or the
  named profile's own store (`$OMP_PROFILE`). `$PI_CODING_AGENT_SESSION_DIR` and
  `$PI_CODING_AGENT_DIR` are honoured as omp honours them. A row is titled with
  omp's own session title, else the first prompt, and resumed with
  `omp --resume <id>`. Subagent transcripts are not listed. omp reads the same
  two variables as pi: where both share one folder, a session file that starts
  with omp's title line is listed as omp's, and any other as pi's. A rewind, edit
  or retry in omp starts a new session, listed as its own row; an open or
  restored pane follows it.
- **Codex CLI** — `~/.codex/sessions/<year>/<month>/<day>/rollout-<time>-<id>.jsonl`
  (`$CODEX_HOME` is honoured, and it names Codex's *home*, so the sessions live
  one level inside it — exactly as Codex itself resolves it), titled by the first
  real prompt and resumed with `codex resume <id>`.
- **Antigravity (`agy`)** — `~/.gemini/antigravity-cli/`. Each conversation folder
  under `brain/` is one row, and a workspace folder appears only where
  `cache/last_conversations.json` names one for that conversation. A row with no
  folder says so, and the conversation may not resume from another folder. It
  resumes with `agy --conversation <id>`. The layout inside a conversation folder
  is not documented, so orrerix reads none of it.

If you have moved your pi store using the `sessionDir` key in
`~/.pi/agent/settings.json` rather than either environment variable, orrerix
does not read that file and will list no pi sessions. It will not list *wrong*
ones.

Two things about **Codex**'s store are worth knowing, because you will see both.

Codex compresses its own older transcripts in place, so a session older than
about a week lists **without a title or a folder**. Orrerix still finds it and
can still resume it — the conversation is intact, and Codex reads it back
itself — but orrerix does not unpack it just to read a title, so the row says
*(no prompt)* and shows no working directory. Listing those sessions without
the details is the deliberate choice: the alternative was not listing a
week-old session at all.

Sessions you have **archived** are not listed. `codex archive` moves a session
into a separate store and orrerix reads only the live one — so archiving
something in Codex takes it out of this list too, which is what archiving it
was for. `codex unarchive <id>` brings it back.

Only *your own* opencode, pi and omp sessions are listed — the ones a solo pane or
your own terminal created. A session an earlier version's orchestration minted
is not reopened from here.

Clicking a session opens a new pane in the session's original working directory
and resumes it there. The pane is auto-named from the session.

#### The name you gave the pane, and your notes

If you renamed the pane you ran a session in, that name is shown on the row
under the session's own title. It appears only when it adds something: a
session you never renamed, or one whose pane still carries the name orrerix
minted for it, shows just its title — the title *is* the fallback, never a
placeholder.

Every row also carries a small **notes** button on the right, with a count when
that session has notes. Click it for the same overlay the pane's own
[Notes button](../core-concepts.html#notes-on-an-agent-pane) opens, where you
can read, add and delete notes about that session. It works on a **dead**
session too: a note is your record *about* a session, and whether the session
can still be resumed is the CLI's business, not the note's.

The count is the number of notes orrerix has read for that session. If it
cannot read its notes file the button shows no number rather than a zero, and
says so when you hover it — a zero there would claim a session has no notes
when orrerix simply does not know.

### Remote sessions

Above **This PC**, each saved SSH machine has its own group: the agent sessions that are
still running there, and the session history of the agent CLIs on it. The header shows the
machine's name, the number of rows, and **listing…**, **off**, **no address**, **error** or
**not listed** when there is something to say.

Orrerix asks the machines when you open the Sessions tab and when you press **↻**.
It never asks on a timer. Opening the tab again within a minute shows the last
answer, unless a kept session was started or ended from this window in the meantime;
**↻** asks at once. Each machine fills in when it answers, and none delays the others
or the local list. The filter box also filters these rows.

**Kept sessions** are the tmux sessions that
[Keep agents running](ssh-panes.html#keep-an-agent-running-when-the-connection-drops)
left on the machine. Each row shows the CLI, the folder, how long ago the session was
made, and these words:

- **running** or **agent ended** — the CLI still runs, or it has stopped and the
  session waits for Enter.
- **attached elsewhere** — a tmux client that is not a pane of this Orrerix is attached.
- **open in a pane**, or **not in any open pane**. A session in no open pane is one you
  can attach to or end before the 7-day sweep ends it.

**Attach** opens a pane on the running session. If a pane already holds it, the button
says **Show** and goes to that pane. Attach detaches any other client of that session.
**End** stops the agent and closes its session. Press it twice to confirm. While a pane
holds the session, End is off: close that pane to end it.

**History** lists the newest sessions of Claude Code, pi, Codex CLI and Copilot CLI on
the machine, at most 50 for each, with the first prompt as the title. **Resume** opens
a pane on the machine in the session's folder and resumes that conversation. It runs
in a kept session when the machine's switch is on. A conversation that already runs in
a kept session offers **Attach** instead, so that two agents never write to one
conversation. A machine shows its 10 newest rows until you choose **Show all**.

A Codex or Copilot row can say **may be running in a kept session**: a session of that
CLI runs in the same folder, and Orrerix cannot tell which conversation it holds, so the
row offers Attach. A Claude Code or pi row whose folder is not known has no Resume.

**Resume and Attach send no launch flags.** The agent starts with the CLI's default
model and permissions, not with the model or Autopilot choice of the first launch.

**A running session is not in its machine's group?** Check these:

- The pane was started with the machine's **Keep agents running** switch on, and the
  machine has tmux 3.0 or later. Without both, the agent is not in a kept session, so
  only its history row shows.
- `ssh` can log in without asking. A login that asks for a password or a passphrase in
  the pane cannot be listed, and the group shows the error.
- The tab was opened before the session existed. Press **↻**.

What a machine says when it has no rows:

| It says | Why |
| --- | --- |
| **off** or **starting** | The listing failed and the machine's status command says so. Orrerix never starts a machine to list it. |
| **no address yet** | The machine has a resolve-host command and no pane has been opened on it in this run of Orrerix. Open one first. |
| An error from `ssh` | The machine could not be reached, or refused the login. The listing runs with `BatchMode`, so it never asks for a password or a passphrase. After a refused login or host key, Orrerix waits for **↻** before it tries that machine again. |

Only machines with a **POSIX** remote shell are listed; a `cmd` machine's group says
**not listed**. OpenCode and Antigravity
history is not listed. A compressed Codex session lists without a title or folder, as
on this PC.

Nothing is installed on the machine: each listing is one `ssh` command that runs a
fixed script. How it works is in the
[design note](https://github.com/willem445/orrerix/blob/main/docs/design/remote-sessions-list.md).

## Fork a session

Right-click an agent pane's header and choose **Fork session…** to open a new
pane that starts as a copy of that conversation. The original pane keeps
running, untouched — the fork is where you take the side quest.

**Name it as you fork.** Before anything opens, a small box over the pane asks
what to call the fork, already filled in with `<pane name> (fork)` (and
`(fork 2)`, … for a fork of a fork). Type a name and press **Enter**, or press
**Esc** to fork under the suggested name; only the box's **✕** — or a click
somewhere else — backs out without forking. The name is simply the new pane's
name: the same one a double-click on the title renames, and the one the
session list shows for that session from then on.

The new pane opens beside the one you forked, in the same folder, running the
same CLI with the same model and the same permissions you launched with. It
gets its own session and its own identity for
[connecting panes](../features/orrerix-tools.html) — so anything you do in it is
invisible to the pane you forked.

The fork is the CLI's own: orrerix asks the CLI to fork the session rather
than copying any files around — Claude Code's `--fork-session`, codex's
`codex fork`, pi's and omp's `--fork`, opencode's `--fork`, copilot's `/fork` and Antigravity's bare `/fork`. That
means the fork carries the conversation up to this moment. Expect to re-approve
tools you had allowed "for this session" — the fork is a new process, so those
approvals are not expected to carry.

**Claude Code, codex, pi, omp, opencode, copilot and Antigravity.** Antigravity (`agy`) forks by typing a bare `/fork` into a new pane on the same conversation, and the new pane follows the conversation it is in. After its `/fork`, a restart reopens the fork. If the `/fork` cannot be confirmed within a minute, the new pane stays open and says so, and it is not recorded as the fork. On a standalone agent pane the
item is always there: greyed out with the reason on gemini (it has no fork), and
greyed out until the agent has been prompted at least once (there is no
conversation to fork before that). A codex or opencode fork learns its own
session id a little after its first prompt, the way any fresh pane of those
CLIs does.

**Copilot forks by typing `/fork` into the new pane.** Copilot has no
command-line fork, and its `/fork` command moves the pane that types it into the
new session. So orrerix opens the new pane on the original's session and types
`/fork <name>` into **that** pane once it is ready. You see the new pane start
on the original conversation, then switch to the fork. Nothing is typed into the
pane you forked. The name copilot gives the fork is your pane name in lowercase
with a short code on the end (for example `poc-fork-3f9a2c`). That is how orrerix
recognises the fork's session, usually within a minute, and it also tells forks
apart in copilot's own `/resume` list. If you rename that session inside copilot
before orrerix has recognised it, orrerix does not record it, and on the next
restart the pane opens a fresh session. If the `/fork` was never sent, orrerix closes the new pane and says why. If it may have been sent but cannot be confirmed within a minute, the new pane stays open and says so, and orrerix does not record it as the fork. If you type into the new pane before the `/fork` goes out, the pane stays open and says so too; it may still show the original conversation, and orrerix does not record it as the fork.

If the pane restarted between opening the menu and clicking **Fork session…**,
orrerix refuses and asks you to open the menu again, rather than forking the
conversation the pane was having before.

**There is no rejoin.** Nothing merges two conversations back together — no
agent CLI offers it — so when a side quest is worth keeping, you copy what you
want back into the original pane yourself.

Forked panes are restored like any other: when you reopen orrerix, a forked
pane comes back on **its own** session, not by forking again.

### Finding your way back: fork lineage

Every fork remembers which session it was forked from, and orrerix uses that to
show you the family tree:

- **In the session list**, a fork sits indented under the session it was forked
  from. Its row reads `↳ fork of <parent name> · forked 3h ago`. A session that
  has been forked carries a **▸ 2** button that shows (and **▾** hides) its
  forks — collapsed until you ask, so a session forked five times is still one
  row. Typing in the filter box opens every branch, so a fork you search for is
  never hidden behind its parent. Forks of forks nest the same way.
- **Return to the parent**: the **↰** button on a fork's row takes you to the
  session it was forked from — to its pane if it is open, or, if that pane is
  gone, it resumes the parent from the list exactly as clicking its row would.
- **On the pane itself**, a forked pane's header carries a small
  `↰ <parent name>` crumb. Click it for the same thing: the parent's pane, or
  the parent resumed.

This works for every CLI that can fork — Claude Code, codex, pi, omp and opencode —
and it survives closing the
fork's pane: the closed fork's row still sits under its parent.

A fork whose parent orrerix no longer has any record of (its transcript
deleted, say) still says so — `fork of session 1a2b3c4d — no longer on
record` — and sits at the top of the list rather than pretending to be a
conversation of its own.

## Open in editor

Orrerix is a terminal, not an editor — so when you need to open files in a real
editor, the **`</>`** button in a pane header (or **`Alt+E`**) launches your
editor on that pane's current folder. The first time, you're asked for the editor
command; it's remembered after that.

- Set it to `code` (VS Code), `zed`, `subl`, or any command on your `PATH`, or a
  full path to the editor executable.
- The workspace folder is passed as the editor's sole argument, spawned detached
  — the editor keeps running independently of orrerix.
- Right-click the `</>` button any time to change the editor command.

If nothing is configured, or the editor can't be found/launched, orrerix shows a
short toast explaining what went wrong.
