# Kept remote sessions (#3980)

Status: shipped behind a per-machine switch that is on by default. Part of
[`remote-agent-panes.md`](remote-agent-panes.md) (#3949). The user page is
[`features/ssh-panes.md`](../features/ssh-panes.md), section "Keep an agent running when the
connection drops".

## The problem

A remote agent pane runs its CLI on the tty that `ssh -t` allocates. The remote command is
`exec`ed down to the CLI, so nothing on the machine holds it. When the local `ssh.exe` dies
(a Wi-Fi drop, a laptop lid, an Orrerix restart, or a pane close since #3948 kills the whole
process tree), sshd closes the tty and the CLI gets SIGHUP. A long task stops with the
connection.

## The decision

With the machine's switch on, a remote AGENT launch on a POSIX machine runs the CLI inside a
named tmux session on Orrerix's own tmux server. The agent then outlives the connection, and
the pane can attach to it again.

| Rule | Reason |
| --- | --- |
| One switch per machine, `keepSessions`, absent means `KEEP_SESSIONS_DEFAULT` (`true`). | One constant, so the default is a one-line change. The dialog writes the field only when the box differs from the default, so a machine nobody changed follows a change of default. |
| Only a POSIX machine and only an agent launch. | A `cmd` machine has no tmux. A plain SSH shell is out of scope. |
| tmux 3.0 or later, detected at launch by the script. | One round trip, at the moment of launch, on the address the launch resolved. The background probe session is absent for a machine that needs a prompt and for a cloud machine before its first launch. The floor is a decision, not a measured edge: it covers Ubuntu 20.04+, Debian 11+, RHEL 9 and Amazon Linux 2023. An older tmux gets today's launch and a notice, which is the safe side. |
| A recorded keep id wins over the switch. | Attaching to a session that exists is the only way not to start a second agent beside the first. |
| An explicit close ends the session; app exit does not. | Keeps the promise of #3948 (closing a pane ends its agent) where the machine can be reached, and says so where it cannot. Quitting Orrerix is the case the feature exists for. |
| Automatic attempts only attach, are bounded, and never start a machine. | Answers the two objections recorded against an automatic reconnect in [`ssh-panes.md`](ssh-panes.md): an attach enters the conversation that was running, never a new one, and a server that bans repeated logins sees a bounded number of tries. |

## The session name

`orx-` and 16 lowercase hex digits, minted from the webview's `crypto.randomUUID()` (never a
getrandom crate: CLAUDE.md constraint 2). It is opaque: no CLI name and no host. tmux refuses
`.` and `:` in a session name, and the alphabet has neither. The pane records it
(`Pane.sshKeepId`) and so does the saved layout (`PersistedPane.sshKeepId`), which reads it only
when it matches the pattern (`decodeKeepId`), else as absent. The backend checks it again, and
so does the far-side script.

**Reconnect fresh** on a kept pane ends the recorded session first and then mints a new name.
Without that, "fresh" would attach to the old conversation.

## The remote command

`buildPosixRemoteCommand` with no `keep` is byte-for-byte what it was; the existing tests pin
it unchanged. With `keep`, the core that the login shell runs is:

```text
exec sh -c '<KEEP_SCRIPT>' orrerix-keep '<wrapper>' '<id>' '<folder or empty>' '<create|attach>' '<sweep days>' '<cli>' '<flag>' …
```

wrapped as before in `exec "$SHELL" -l -i -c '<core>'`. The login shell still supplies `PATH`
for `tmux` and the CLI, and `sh` runs the script, so the account's own shell (zsh, fish) parses
only one line of quoted words and never the script.

`KEEP_SCRIPT` (`src/tmuxkeep.ts`) is a constant generated from `KEEP_OPTIONS`. Every value is a
positional parameter quoted by `posixQuote`; nothing is spliced into code. Its text rules are
pinned by tests: one line; no single quote (it sits inside `'…'`); no backslash before a double
quote and none at the end (the `CommandLineToArgvW` hazard `cmdQuote` documents, since the whole
remote command is one argv word to `ssh.exe`); no doubled backslash (fish reads `\\` inside
single quotes as one backslash); under 6,000 characters.

The wrapper (`RUN_WRAPPER`) is what tmux runs: the CLI, and when it fails, one line with the
status and a wait for Enter. tmux closes the window when its program exits, so an error would
otherwise vanish with it. It is a positional parameter so that the script needs no nested
quoting.

What the script does, in order:

1. **Check the arguments.** A wrong id, mode or sweep value exits 64 and starts nothing.
2. **Detect.** `tmux -V`. Missing, or a major version below 3, is plain mode: report, `cd`
   when a folder was given, `exec "$@"`. This is the launch from before #3980. An attach-only
   launch never starts the CLI: with no tmux it reports the plain state and exits 76, so the
   pane learns "no tmux" rather than "the session ended".
3. **Sweep.** End every session on our socket named `orx-…` that is not this one, has no
   client, and was last attached (or created, when never attached) more than
   `KEEP_SWEEP_DAYS` (7) days ago. This catches what an end that could not reach the machine
   missed.
4. **Attach or create.**
   - The session exists: report `tmux-attached`, clear the screen and the scrollback
     (`ESC[H ESC[2J ESC[3J` and a soft reset), print the session's history above the screen
     (`capture-pane -p -e -J -S - -E -1`) and push it into the outer scrollback with one line
     feed per row (`stty size`), then `attach-session -d`. The replay is skipped when
     `#{history_size}` is 0: with no history, `capture-pane` clamps `-E -1` to visible row 0
     and would print that row twice. The clear is here, and not in the app, so an automatic
     attempt that fails leaves the pane's history alone (below).
   - No session and mode `attach`: report `gone`, exit 76. Nothing starts.
   - No session and mode `create`: report `tmux-new`, `cd`, then `new-session -s <id>` with the
     wrapper and the CLI words as separate arguments, so tmux runs them directly without a
     shell. The options go first in the same invocation, and only when our server has no
     session yet, so repeated launches do not grow the append lists.

**tmux does not take its arguments verbatim**, and two of its rules would let a value become a
tmux command. The script closes both:

- **A word that ends in `;`.** tmux splits its WHOLE argument list into commands at every
  argument whose last character is `;`; when that `;` follows a backslash, it removes the
  backslash instead (`cmd_parse_from_arguments` in `cmd-parse.y`, the same rule in 3.0 and
  3.4). So the CLI words `x;`, `run-shell`, `touch p` would run `run-shell` on the machine.
  Before `new-session`, the script puts a backslash before the final `;` of every CLI word that
  ends in one, which tmux then takes back off: `a;` is sent as `a\;`, `b\;` as `b\\;`, `;`
  as `\;`. The backslash comes from `printf "\134"`, so the script text holds no doubled
  backslash. Plain mode `exec`s the words unchanged, since no tmux reads them.
- **A value that tmux expands as a format.** `new-session -c <folder>` passes the folder through
  tmux's format expander, where `#(cmd)` runs a command and `#{…}` and `##` change the text.
  The script passes no `-c`: it has already `cd`ed, and a new session takes the client's folder
  (`server_client_get_cwd` in tmux 3.0). The wrapper, the id and the CLI words reach tmux only
  as command arguments, which tmux does not format-expand.

A real tmux, through `script(1)` on the Linux CI leg, runs a launch whose words are `a;`, `b\;`,
`;`, `run-shell` and `touch pwned` in a folder named `x#(touch pwned)y##z`, and checks that the
CLI gets each word exactly, runs in that folder, and that no `pwned` file exists.
5. **Say how it ended.** The session still exists: exit 75 (detached, alive). Otherwise the
   tmux client's own status (0 when the agent ended).

Every tmux call is `tmux -L orrerix -f /dev/null -u`: our own server on our own socket, and the
human's `~/.tmux.conf` is never read. So every `set -g` changes only our server.

### Exit codes the pane reads

| ssh exit | Meaning | Pane |
| --- | --- | --- |
| 0 | The agent ended, or plain mode ended cleanly. | Closes, as before. |
| 75 | Detached, the session is alive. | Card: still running on the machine; Reconnect attaches. |
| 76 | Attach-only, and the session is gone. | Card: no longer running; Reconnect starts it again and resumes. |
| 255 after a `tmux-new` or `tmux-attached` report | The connection dropped. | Automatic attempts. |
| anything else, or no keep id | As before. | Card. |

75 and 76 are read on the keep id alone, because the report can be lost on the way; they only
choose a card's text. A drop needs the report, because it is what allows automatic attempts.

## The in-band report

One OSC, printed by the script before tmux starts: `ESC ] 7979 ; orrerix-keep ; <state> BEL`,
the state one of `tmux-new`, `tmux-attached`, `plain-missing`, `plain-old` and `gone`. The pane
registers the handler beside OSC 7 and OSC 52, and the number lives in one constant
(`KEEP_REPORT_OSC`). The report is cleared at every spawn, so a report from the process before
can never allow attempts for a process that never reported. The FIRST report of a spawn wins:
`allow-passthrough on` lets a program inside the session print one later, and that one is
ignored.

A `plain-missing` or `plain-old` report means the machine has no usable tmux, so there is no
kept session. The pane drops its keep id at once: it is then neither saved with the layout,
nor counted by the idle warning or the Stop question, nor ended on close.

**The report is untrusted.** Any program on the machine can print it. A forged `tmux-attached`
buys at most the bounded run of attach-only attempts. The decision to END a session never reads
it: that reads `sshKeepId`, which only this app sets.

## Making tmux invisible

Set on our server before the first session exists, in the invocation that creates it:

| Option | Why |
| --- | --- |
| `status off` | Every row belongs to the CLI. |
| `prefix None`, `prefix2 None` | No key is taken: Ctrl+B reaches Claude Code on the first press (its docs tell tmux users to press it twice). |
| `mouse off` | xterm keeps its own selection and wheel. |
| `escape-time 10` | A lone Esc is not held. 10 ms is tmux's own default since 3.5; older versions default to 500 ms. |
| `default-terminal` = `tmux-256color` when `infocmp` knows it, else `screen-256color` | tmux requires a screen or tmux derivative inside. |
| `terminal-overrides` += `,*:smcup@:rmcup@:indn@` | Keep the outer terminal on its main screen and scroll with line feeds, so output enters xterm's scrollback (below). |
| `terminal-overrides` += `,*:Tc` | 24-bit colour passes through. |
| `set-clipboard on` | A CLI's OSC 52 copy reaches the app's OSC 52 handler. |
| `focus-events on`; `extended-keys on` and `terminal-features` += `,xterm*:extkeys` with `-q`; `allow-passthrough on` with `-q` | The lines Claude Code's tmux section asks for. `-q` makes an option an older tmux does not know a no-op. |
| `history-limit 20000` | What a reattach can replay. xterm keeps 10,000 lines. |
| `allow-rename off` | No rename work. |

The two list options are appended with `-a`, never replaced. On tmux 3.0 and 3.1 the default
`terminal-overrides` carries the `Ms` capability OSC 52 needs; on 3.2 and later the default
`terminal-features` carries the `clipboard` feature instead. A replace would drop it. The outer
`TERM` is `xterm-256color` (`apply_pane_env` in `pty.rs`), which those defaults match.

**`window-size` is not set.** The value `latest` arrived in tmux 3.1, above the floor, and a value
3.0 refuses would end the chain before the session exists. One client is attached at a time
(`attach-session -d`), so the defaults of 3.0 (`largest`) and 3.1+ (`latest`) agree.

**Resize.** Nothing new resizes a PTY (CLAUDE.md constraint 1). A reconnect spawns a PTY at the
pane's current size; tmux takes the client's size on attach and repaints once.

## Scrollback

1. **While attached.** With `smcup@:rmcup@` the client stays on xterm's main buffer, and lines
   that leave the top of the screen enter xterm's scrollback like any output. With `indn@`, tmux
   scrolls by line feeds at the bottom of the region, and clears a region by erasing lines
   rather than by scrolling them into the outer scrollback. Without these overrides xterm would
   sit in its alternate buffer: no scrollback, and the wheel would send arrow keys to the CLI.
2. **After a reattach** (in the same pane or after an app restart). A human Reconnect resets
   the terminal before it spawns (`respawnFresh`, #720, unchanged). An AUTOMATIC attempt does
   not: until it knows it can attach, the dead session's output is the pane's only record, and
   an attempt that fails must leave it. On the attach branch only, the script clears the screen
   and the scrollback itself, then replays tmux's history into the empty buffer and attaches. tmux clears the visible screen when its client starts, which is
   why the history is first pushed above the screen. The scrollback after a reattach is the
   session's own history, up to 20,000 lines, colours kept, with no duplicate of what xterm held
   before.
3. **A full-screen program inside** (opencode, an editor). tmux keeps its own alternate screen
   inside the pane; the outer terminal sees main-screen drawing. Scrolling inside such a program
   can leave stray lines in the outer scrollback. Accepted and documented.

If (1) does not hold under ConPTY, the fallback is `mouse on` with tmux's copy mode. That is a
visible change, and the human decides it. It is the first item of the manual gate.

## Reconnect

One path stays: `reconnectSshPane`. It takes `{ keepId, auto }`.

| | Human Reconnect | Automatic attempt |
| --- | --- | --- |
| Mode | create: attach, or create and resume the conversation | attach: attach, or exit 76 |
| Machine power | `prepareMachineForLaunch` may start it | `mayStart: false`: a stopped machine is a refusal with a sentence, and the start command does not run |
| "New conversation" notice | shown; on a kept launch it waits for the report, and is shown unless the report says `tmux-attached` or `gone`, or after 10 s when no report arrives | never (nothing new starts) |
| Terminal reset before the spawn | yes, as before | no: the script clears on the attach branch only |

`sshReconnectArgv` wraps the command in its final, resume form: the session flags are rewritten
first and the keep script wraps the result. An attach-only request with nothing to attach to
throws instead of falling back to a plain launch, which would start a second agent.

**After a drop.** The pane has a keep id, the spawn that dropped reported `tmux-new` or
`tmux-attached`, and ssh exited 255 unexpectedly. The pane waits 1, 3, 8, 20 and 45 seconds
before its five attempts, then stops and leaves the card. An attempt that comes back attached
starts the count again. The card stays on screen the whole time, with the countdown,
**Reconnect now** and **Stop retrying**. A pane with no report (plain mode, or a report that did
not arrive) never retries. An automatic attempt that is refused (a stopped machine, a deleted
connection) ends the run, and the card keeps the reason. The policy is the pure
`src/keepretry.ts`, with the clock injected; the countdown is one one-second timer that lives
only while the card is mounted.

**After an app restart.** A dormant pane with a keep id makes ONE attach-only attempt when it is
first on screen (its tab active, the pane not docked). A failure leaves the card with the
reason.

A keystroke-prompt login (a password or a passphrase) is not retried: the new `ssh` is alive and
waiting for the human, which is not an exit.

Detection of a dead link is ssh's own. With `keepaliveSeconds` blank and the switch on, the
machines dialog shows a hint to set a keepalive. Nothing is added to the command line silently:
a profile field that is unset means "my ssh config decides" (`src/sshcommand.ts`).

## Ending a session

`src-tauri/src/tmuxend.rs` has one command, `remote_tmux_end(host_args, ids)`. It runs one
no-prompt `ssh` child (`PROBE_OPTIONS`, `check_host_words`) whose far command is a constant:
the account's login shell (`-l -i`, as the launch uses, so `PATH` and the tmux socket folder
match) runs `sh` on a constant script. The ids go on stdin, one per line. The backend refuses,
before it starts anything, an id that does not match the pattern, an empty list and a list over
16. The script checks each line again with `case` and runs
`tmux -L orrerix -f /dev/null kill-session -t "=<id>"`, printing `K` (ended) or `G` (already
gone) per id, or one `N` when the machine has no tmux. Deadline 20 s, a kill-on-close job,
`async` over `run_blocking`, no panic path, one breadcrumb with the variant name.

The frontend's `endKeptSession(machine, id)` (`src/tmuxend.ts`) has ONE caller:
`Pane.dispose(killBackend = true)`, the explicit close. That covers a live pane, a pane on a
Reconnect card and a dormant restored pane (its record holds the id). `dispose(false)` is the
"process already ended" path, and app exit never reaches `dispose`. The callers of `dispose` and
`closePane` are:

| Caller | Explicit human close | Ends the session |
| --- | --- | --- |
| `onCloseRequest` → `grid.closePane(pane)` (header close, Ctrl+Shift+W) | yes | yes |
| `Workspace.dispose` → `closePane(pane, true)` (tab close) | yes | yes |
| `Grid.replaceWithWelcome` → `old.dispose(true)` (Back to launcher) | yes | yes |
| `closeOrKeep` → `closePane(pane, false)` (the process ended on its own) | no | no |
| the typed-fork failure path → `closePane(pane)` | an agent pane, never an SSH pane | no session |
| app exit (`kill_all` in `lib.rs`) | no | no |

A failure (unreachable, a login that needs a prompt, no resolved address) shows one notice: the
session is still running there. The id joins an in-memory list per machine, and the next
successful launch or Reconnect to that machine sends the list. The list is not saved; the sweep
ends whatever it misses. A machine with no tmux counts as reached: it cannot be running the
session.

A **committed fresh start** (a remembered "fresh", or a declined restore with "remember") throws
the saved layout away for good, so its kept agents would run on with no pane to show or close
them. It ends every kept session the snapshot names (`keptSessionsOf`), with the same
in-memory retry. A non-committal fresh start (a decline without "remember") keeps the snapshot
for the next boot, and so ends nothing.

## Machine power and the idle limit

A machine is in use while a CONNECTED pane, a launch or a Reconnect in flight has its id
(`IdleTracker`). A detached session is not a connected pane, so it does not hold a machine up,
and a machine with an idle limit can stop under a detached agent. The conversation then comes
back through the CLI's own resume on the next human Reconnect. The idle warning and the **Stop**
question both count the panes with a keep id on that machine, so this is visible instead of
silent. An automatic attempt never starts a machine.

## Security

- **Remote shell injection.** Both scripts are constants with no single quote. The id is
  generated here from a closed alphabet and validated at mint, at decode, in the backend and in
  each script. The folder and the CLI words are positional parameters through `posixQuote`, and
  tmux receives the CLI words as command arguments, with every final `;` escaped and no value
  passed where tmux expands formats (see "tmux does not take its arguments verbatim"). Tests run
  the whole remote command under a
  real `sh` with hostile words and folders and check that nothing is injected.
- **The Windows command line.** The script is one argv word to `ssh.exe`, kept free of the
  backslash-before-quote and trailing-backslash hazards.
- **The report** allows nothing that costs anything (above).
- **Other users on the machine.** tmux puts its socket in a per-user folder with mode 0700. The
  session name is visible in `ps` for the account; it is not a secret.
- **No secrets.** The profile gains one boolean, the pane one opaque id.

## Failure modes

| Failure | Result |
| --- | --- |
| No tmux, or tmux below 3.0 | Plain mode. One notice per machine per app run. The pane drops its keep id. |
| `KillUserProcesses=yes` in logind | The session dies with the login. The next attach reports `gone`; the user page names `loginctl enable-linger`. |
| Machine rebooted or stopped | The automatic attach reports `gone` or cannot connect; the card stays; a human Reconnect resumes. |
| tmux cannot start (socket folder not writable) | The script prints tmux's error and exits with tmux's status; card. No silent fallback: the command may have started. |
| Close while the machine is unreachable | Notice, in-memory retry, then the sweep. |
| Two attaches to one session | `attach-session -d` detaches the older client; its script exits 75. This also clears a client the server has not yet noticed is dead. |
| The report does not arrive (an old ConPTY drops the OSC) | No automatic attempts; the "new conversation" notice shows after 10 s, as it did before; everything else works. |
| A program inside the session prints a report | Ignored: the first report of a spawn wins. |
| OSC 7 from inside tmux | tmux consumes it. The branch chip keeps the launch folder for a kept pane. An agent CLI emits none anyway. |

## Facts about tmux, and where each was checked

Checked against tmux's own sources: `CHANGES` and `tmux.1` at `master`, `tmux.1` at tag `3.0`,
and `tty.c`, `options-table.c` and `cmd-set-option.c` at tags `3.0` and `3.2a`, all in
`github.com/tmux/tmux`; the tmux FAQ as shipped in the repository at tag `1.8`; and the tmux
wiki's Clipboard page.

| Fact | Source |
| --- | --- |
| `new-session`, `new-window`, `split-window` and `respawn-pane` take a command as several arguments and run it directly, without `sh -c`. | CHANGES 1.9a→2.0; `tmux.1` at 3.0 ("executed directly (without `sh -c`)") |
| `capture-pane -S -` is the start of the history; negative line numbers are history lines. | CHANGES 1.9a→2.0; `tmux.1` at 3.0, `capture-pane` |
| With an empty history, `capture-pane -E -1` clamps to visible row 0. `#{history_size}` gives the history length. | `cmd-capture-pane.c` at 3.0; `tmux.1` at 3.0, FORMATS |
| tmux splits its argument list into commands at every argument ending in `;`, and turns a final `\;` into `;`. | `cmd_parse_from_arguments` in `cmd-parse.y` at 3.0 and 3.4; a CI test through `script(1)` |
| `new-session -c` expands its value as a format; without `-c` a new session takes the client's folder. | `cmd-new-session.c` at 3.0 (`format_single`, `server_client_get_cwd`) |
| A target prefixed with `=` matches a session exactly. | CHANGES 2.0→2.1; and a CI test that `=<id>` misses a longer name that `<id>` alone matches |
| `session_last_attached`, `session_attached`, `session_created` formats. | CHANGES 2.0→2.1; `tmux.1` at 3.0, FORMATS |
| `exit-empty` (default on): the server exits when no session is left. | CHANGES 2.6→2.7 |
| `prefix` and `prefix2` accept the special key `None`. | `tmux.1` at 3.0 |
| `set-option -q` suppresses unknown-option errors; `-a` appends; on an array option `-a` does not clear it first. | `tmux.1` at 3.0; `cmd-set-option.c` at 3.0 |
| Default `terminal-overrides` carries `Ms` on 3.0; on 3.2a it is empty and the default `terminal-features` carries `xterm*:clipboard`. | `options-table.c` at 3.0 and 3.2a; Clipboard wiki; CI test |
| `window-size latest` arrived in 3.1. | CHANGES 3.0a→3.1 |
| `extended-keys` and `terminal-features` arrived in 3.2; `allow-passthrough` in 3.3. | CHANGES 3.1c→3.2, 3.2a→3.3 |
| `escape-time` default is 500 ms on 3.0 and 10 ms since 3.5. | `tmux.1` at 3.0; CHANGES 3.4→3.5 |
| `-L` puts the socket in a folder under `TMUX_TMPDIR` or `/tmp`. | `tmux.1` at 3.0 |
| `default-terminal` must be `screen`, `tmux` or a derivative. | `tmux.1` at 3.0 |
| `smcup@:rmcup@` makes tmux use the normal screen, so the terminal's scrollback works, "although there is no guarantee output inside tmux will always (or ever) be added to the scrollback". | tmux FAQ at 1.8 |
| With no `indn`, tmux scrolls by line feeds at the bottom of the region; with `indn` it also clears full-width areas by scrolling them away. | `tty.c` at 3.0, `tty_cmd_scrollup` and `tty_clear_area` |
| tmux sends `smcup` then `clear` when a client starts, and `clear` then `rmcup` when it stops. | `tty.c` at 3.0, `tty_start_tty` and `tty_stop_tty` |
| Claude Code asks tmux users for `allow-passthrough on`, `focus-events on`, `extended-keys on` and `terminal-features 'xterm*:extkeys'`. | `code.claude.com/docs/en/terminal-config`, "Configure tmux" (fetched 2026-12-27) |

**Not settled by any document or test here, and so on the manual checklist:** that ConPTY
forwards OSC 7979 to the app; that the scrollback, the keys (Esc, Alt+Enter, Shift+Enter) and the
look match a plain remote pane under ConPTY; that `/copy` reaches the Windows clipboard through
tmux; that a resize repaints once with nothing left over.

## The room left for a remote helper

The pane holds an opaque keep id, the report of how a launch entered the session, and three
outcomes (ended, detached, gone). A helper on the machine that owns the remote PTY itself can
serve the same id and the same outcomes, replay exact scrollback, and report whether an agent is
busy, which is what the idle limit lacks. Every tmux command line is built in `src/tmuxkeep.ts`
or `src-tauri/src/tmuxend.rs`; the rest of the app holds only the id, the report and the exit.
