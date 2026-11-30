# Antigravity CLI (`agy`)

Antigravity's CLI, `agy`, runs as a Solo agent pane, and as nothing else (decision
D2). It is named `agy` in the capability row, the session source and the launch line,
and shown as "Antigravity" in the UI (decision D1).

Vendor facts below are cited by URL. The vendor pages were read on
2026-11-28. Where a page does not state a fact, this note says so.

## Decisions

The human made these decisions for issue #3919.

- **D1, key.** The key is `agy` everywhere. The program name is the key, as for
  every other CLI.
- **D2, agent panes only.** `agy` hosts no role: not an orchestrator, worker, reviewer,
  planner, manager, lead or quick root. It joins no channel, as sender or receiver. No
  lead, quick run or orchestrator can spawn, fork or promote one as a pane subagent.
  The human made this decision on #3939, and it drops the worker-block slice that
  #3919 had planned. The rule is one field, `CliCaps::pane_only`. Its row sets it, and
  `cli_pane_only` and `cli_can_host` read it. Each gate that reads the field reports
  the one sentence that `pane_only_refusal` gives. A prompt or a fork to an agy pane
  is refused by group membership, as any pane outside the caller's group is. A
  delegate fork keeps its own sentence (see Residuals).
- **D3, approval.** The Solo autopilot toggle adds `--dangerously-skip-permissions`
  when it is on. When it is off, it adds nothing. The flag is defined once, in
  `src-tauri/src/orchestration/clis/agy.rs`. The permissions page names this flag
  `always-proceed`: it "runs commands, web requests, and MCP tools without asking
  unless an ask or deny rule matches"
  (https://antigravity.google/docs/permissions/).
- **D4, trust.** The human answers agy's trust prompt in the pane. Orrerix types
  nothing into the pane before the prompt is answered, and never trusts a folder.
  A fork opens in a folder the human already trusted. Workspace trust is covered
  by one documented sentence: "Confirm that you trust the repository directory
  before the agent begins file indexing"
  (https://antigravity.google/docs/settings?tab=cli). The dialog text is not
  documented.
- **D5, session ids.** Orrerix's hook plugin records each Solo pane's conversation
  id. It ships in `src-tauri/agy-plugin/`, and Orrerix writes it under its data root.
  The human installs it once with `agy plugin install <path>`, and the app shows that
  line with the resolved path. Orrerix writes nothing under `~/.gemini`. Without the
  plugin, a fork's child is not recorded. The reconciler can still adopt an id for a Solo agy pane: it takes
  the conversation that `last_conversations.json` names for the pane's folder, when
  no other pane claims it. That is the folder's last conversation, which is not
  always this pane's (live check L13). A pane with the plugin learns its id from its
  hook record and does not need that fallback (see "The hook plugin").
- **D6, read-back.** Orrerix shows the model and effort it launched with. The
  status line is not read. A Solo agy pane has a Model field and a Thinking level
  field. Each adds its flag only when the human picks a value.

## The capability row

| Field | Value | Source |
| --- | --- | --- |
| `orchestration` | `false` | D2 |
| `pane_only` | `true` | D2. Every class but `Solo` is refused |
| `max_containment` | `None` | No per-process permission file or flag is documented. Plan mode "Prepends the `/plan` instruction prefix", and the docs do not say that it removes tools (https://antigravity.google/docs/cli/modes/) |
| `effort_levels` | all five | `--effort <level>` applies to one run. A level the model does not offer is an error in the pane (https://antigravity.google/docs/cli/commands/effort/) |
| `context_variants` | none | The flag table lists `--model` and `--effort` and no context flag (https://antigravity.google/docs/cli/reference/) |
| `compact_command` | `/compact` | "Antigravity automatically compacts older turns" (https://antigravity.google/docs/commands/compact) |
| `fork` | `SlashBare("/fork")` | Typed `/fork` with no name. See Fork below |
| `command_palette_footer` | the footer row of agy's `/` command menu | Not documented. Observed on a live pane (#3930): `↑/↓ navigate · enter select · tab complete`. Only a typed `/fork`'s pre-Enter and retry checks release this row, and only with the command's own row above it |

`mcp_argv_seam` and `premints_session_id` are both `false`. The reference lists no
flag for an MCP config or for a conversation id, and agy mints its own id.

## Launch

A Solo agy pane runs the command `agy`. Up to four suffixes can follow it, in this
order:

- `--model <id>`, when the human picks a model.
- `--effort <level>`, when the human picks a thinking level.
- `--dangerously-skip-permissions`, when the autopilot toggle is on (D3).
- `--conversation <id>`, when a pane resumes a recorded conversation.

A value the picker should not have produced is refused, never typed. A model must be
a plain id, and a level must be one the row lists.

A fresh launch carries no conversation flag, because agy cannot choose an id. A
resume replaces any recorded `--conversation` and never doubles it. The resume
page documents the flag: "Resume a previous conversation by ID"
(https://antigravity.google/docs/cli/commands/resume/).

## Sessions browser

The Sessions browser lists agy conversations from the store under
`~/.gemini/antigravity-cli/`. The store is documented in two places:

- `brain/<conversationId>/` holds one folder per conversation
  (https://antigravity.google/docs/cli/conversations/).
- `cache/last_conversations.json` maps each workspace folder to its last
  conversation id (https://antigravity.google/docs/cli/commands/resume/).

Each conversation folder becomes one row. Only the folder names are read, plus
their modification times.

A row gets a workspace folder only when `last_conversations.json` names one for
that conversation. The file names one conversation per folder, so an older
conversation has no folder in the store. Such a row shows an empty folder. It
can still be reopened, but agy may not find the conversation from another
folder (live check L6).

The layout under `brain/` is not documented. No field inside a conversation folder
is read.

## Fork

Fork session on an agy pane does the following:

1. Opens a new Solo pane on `agy --conversation <parent>` in the source folder.
2. Types the bare command `/fork` into that pane after it starts.

The conversations page documents the command: "clones your entire conversation
history up to the current turn into a new, independent session"
(https://antigravity.google/docs/cli/conversations/). The terminal switches to the
new session. The source pane is not written to.

The command takes no name, so no marker is typed. Fork session reads the pane's own
record before it names the parent (see "Following the record"). The child id is not named on
the line. With the hook plugin installed, the child's id comes from the pane's hook
record, and the parent's id is skipped (see "The hook plugin"). Without the plugin,
the child is not recorded.

## The hook plugin

The plugin is `src-tauri/agy-plugin/`. It has three files: `plugin.json`, the hook
group `hooks.json`, and the record script `record-conversation.cjs`. Orrerix embeds
the three files. It writes them to `<data root>/agy-plugin/orrerix` each time it reads
the plugin status.

The vendor facts the plugin depends on:

- Install: `agy plugin install </path/to/local/plugin>` installs a local folder
  (https://antigravity.google/docs/plugins/).
- Manifest: a plugin folder has a `plugin.json`. `agy plugin install` requires `name`
  (https://antigravity.google/docs/build-plugins/).
- Hook group: `hooks.json` maps each group name to its event arrays. `SessionStart` and
  `Stop` take a flat array of handler objects (https://antigravity.google/docs/hooks/).
- Handler: `type` (default `command`), `command` (required) and `timeout` (default 30
  seconds) (https://antigravity.google/docs/hooks/).
- Working directory: a command hook runs with its working directory set to the plugin
  root. The documented form is a relative path, such as `node ./script.mjs`
  (https://antigravity.google/docs/build-plugins/).
- Input and output: a hook gets the event as JSON on stdin, with `conversationId` among
  its fields. It answers with a JSON object on stdout. A non-zero exit is logged and
  ignored (https://antigravity.google/docs/build-plugins/,
  https://antigravity.google/docs/hooks/).
- Staging: `agy plugin install` stages the plugin's assets in the global configuration
  directory (https://antigravity.google/docs/plugins/).

Three facts are not documented, so each is a live check below: the shell that runs a
hook `command`, whether a hook inherits agy's environment, and whether `node` is on the
path a hook runs with.

### What Orrerix passes, and what the hook may write

Each agy spawn gets two variables. `ORRERIX_AGY_HOOK_DIR` is the absolute hook folder,
`<data root>/agy-hooks`. `ORRERIX_AGY_HOOK_KEY` is a UUID made for that spawn. The hook
writes one file, `<dir>/<key>.json`, through a temporary file that it renames over the
target.

The hook can do nothing else, for these reasons:

- The command is fixed: `node ./record-conversation.cjs <Event>`. The script reads stdin
  and writes stdout. It opens no other file and starts no other process.
- It writes only when both variables are set, the folder is absolute, the key is one
  plain name, and the target sits directly in the folder. No variable means no write. A
  key with a separator or `..` means no write.
- It records only the `conversationId`, which is one plain name, and the event name.
- It exits 0 on every path, so a failed record does not stop the agent.

`test/agyhookscript.test.ts` pins each refusal. The reader in
`crates/loomux-engine/src/agyhook.rs` refuses a key that is not one plain name before it
reads.

### Learning the id

A pane polls its key's record once a second, and only while the window is visible. The
first id it reads, other than the id of the fork's parent, is adopted through
`Pane.adoptSessionId`. That fires `onSessionIdentified`, which calls `onGridChanged`, the
layout's save point, so the id survives a crash. The reconciler and the orch-session-learned
listener still save their own adoptions (`session-id-learning.md`). A fork's parent id is skipped, so the child
is recorded against its parent (`session-fork.md`). A pane restored with its id does not
poll.

If the record is still absent after 30 seconds, one notice says the pane has no conversation
yet, and asks the human to install the plugin if it is missing. Its Copy action copies the
install line, with the resolved path. The notice stays up for one minute and wraps at the
window's minimum width, 640 px. If the copy fails, a second notice names the plugin folder. The poll stops after 30 minutes of visible time, when the id is adopted, when the pane
closes or exits, or when the pane's pty changes. A catch-up read runs when the window comes
back, and it counts no time toward the notice or the limit. A pane is never keyed by its folder, because a fork shares its
parent's folder (#3888).

### Following the record (#3930)

A keyed pane follows its own record. The record moves when the human uses `/new`, `/switch`
or `/resume` in the pane, so the id the pane holds can differ from the conversation on screen.
The pane takes the record's id at four points. The poll does not run for this.

- **Fork session.** The parent is the id the record names, so the fork opens on the
  conversation the pane is on.
- **Restore.** The resume line is built from the record's id. The read uses the key the last
  spawn was given, which the pane keeps as `agyHookKey` in `tabs.json`.
- **Exit.** One last read when the process exits, kept open or closed, so a record written while
  the window was hidden is taken.
- **Sessions refresh.** Every keyed live pane is read when the Sessions browser refreshes, and
  when Return to session looks for a pane, so the rows and the fork tree name the current conversation.

`mayTakeSessionId` (`src/agyhook.ts`) is the one rule for a replacement. A keyed pane may take
a different id from its own record. An unkeyed pane, and every other source, adopt once, as
before. A fork never takes its parent's id. The reconciler binds a keyed pane by folder only while the
plugin is not reporting: the poll reported the record missing, and no record was ever seen (#3927).
Once a record is seen, a folder-bound id is replaced by the record's id.

A pane with no id yet is read at its exit (if it closes, it has no conversation left to resume)
and at each Sessions refresh. It has no fork, because the fork menu needs an id, and no restore read,
because it restores dormant.

### Plugin residuals

- A pane on a remote engine learns no id. Its hook writes on the machine that runs
  `agy`. The roster lists the two commands as `disabled`, local-only.
- Orrerix rewrites its source folder on each status read, but agy runs the copy it staged
  at install. After an upgrade that changes the plugin, run `agy plugin install` again.
- A new toast replaces the one on screen, and its Copy action goes with it. A pane whose
  notice was replaced does not show it again. The next pane with no record does. The toast
  has one slot by design (`src/toast.ts`).
- A first prompt more than 30 minutes after launch. The poll has stopped, so a record that
  arrives later is not read until the next Sessions refresh, or at its exit if it is kept open.
  L-first-prompt measures it.
- A nested or subagent session that inherits both variables. It writes its own
  `conversationId` to the same key. The record is the last writer's, and the pane takes it at
  each point of use, so a restart while a nested session holds the record resumes that session
  until the parent's next `Stop`. The first evidence, one pane with two subagents keeping its own
  id, is favourable (#3919).
  L-nested measures it.

## Residuals

- **Shared letter.** `ante` and `agy` both badge `A`, so colour is the only
  channel that separates them. Their worst view is 24.1 ΔE (tritan). That clears
  the 15 ΔE floor for a shared letter, but it sits 1.0 below the `claude`/`codex`
  figure. A human call can give one of them another letter. See
  `docs/design/ui-redesign.md`, "Colour-vision deficiency".
- **Pigment.** `agy` takes `#f25cd8`, the ninth CLI pigment. No unused pigment
  cleared the 30 ΔE floor against the other eight. See `src/theme.ts`, §CLI_HUES.
- **Delegate refusal.** `fork_delegate_refusal` for `agy` says that agy runs as a
  Solo pane only. A delegate fork of `agy` is not reachable, because `agy` is a
  pane-only CLI.
- **Custom command line.** The gates read the CLI from the pane's program name. A
  custom command line whose program Orrerix does not recognise as agy is not covered.
  The pane has no CLI for the gates to read, so it connects as a pane with no known
  CLI does today.
- **Store reads.** The row reads `last_conversations.json` and the names of the
  `brain/` folders. Nothing else in the store is read.

## Channels

An agy pane cannot join a channel. `connect_agents` refuses it on either side, and
the pane menu disables its Connect row and gives the reason. The pane keeps its Solo
identity. The typed `/fork`, the plugin, Sessions and the cache chip still use it.

## Live checks for the human

Each check needs a real `agy` install. Agents do not run `agy`.

- **L1, trust.** In a new empty folder, run `agy`. Record the dialog text and
  its default option.
- **L4, paste.** Paste three lines into a Solo `agy` pane, then press Enter once.
  Check that they arrive as one prompt.
- **L6, resume.** Note a conversation id. Run `agy --conversation <id>` in the
  same folder, then in another folder, then with an unknown id. Record each
  result.
- **L7, fork.** Open a Solo `agy` pane and run `/fork` with the source pane open.
  Check that the source transcript gets no stray entry, and that the new pane
  shows a new conversation.
- **L8, model and effort.** Run `agy models` and paste the table. Run
  `agy --model <slug> --effort high`. Run `--effort max` on a model that lacks
  it, and record the error text.
- **L12, old conversations.** For each old row with an empty folder, find the
  folder the conversation belongs to. The store does not record one, so this
  check finds out whether the row can be reopened from a folder.
- **L13, outside use.** Start `agy` outside Orrerix in a folder where a Solo agy pane
  is open. After a restart, check whether that pane adopts the outside conversation.
- **L14, folder times.** Make an old conversation active again. Check whether its
  `brain/<id>/` folder time moves. If it does not, the Sessions browser sorts that
  conversation as old.
- **L2, install.** Run the install line the app shows. Run `agy plugin validate` on the
  same folder. Paste both outputs on #3919.
- **L3, shell and environment.** Open a Solo `agy` pane. Find the newest `*.json` file in
  the hook folder. If it names the pane's conversation id, the hook received both
  variables and `node` ran. If no file appears, paste any hook error text agy printed.
  Also record which shell agy used for the hook command. Passed on v1.3.2-beta3 (Windows 10,
  agy 1.5.20), read from the human's own hook folder: three panes wrote records, each naming its
  conversation (#3919).
- **L-node, PATH.** Remove `node` from the path that agy sees, and open a Solo `agy`
  pane. Expect no record, and the notice after 30 seconds.
- **L-start, SessionStart.** Note when the first record appears, relative to the first
  turn.
- **L-stop, Stop.** After one turn, the record's `event` field reads `Stop`, and it names
  the same conversation id. Passed on v1.3.2-beta3 (#3919).
- **L-fork, child recorded.** Fork a recorded pane. The fork pane's record names the
  child id, and the pane adopts that id. The parent id is not adopted. Failed on
  v1.3.2-beta3, because the typed `/fork` was not submitted (#3919). Run it again after #3930
  ships.
- **L-palette, typed fork.** In a Solo `agy` pane, type `/fork` and press Enter, with no other
  input. Record the highlighted row of the command menu before Enter, and the conversation the
  pane shows after. The reference says Enter "Submits your prompt or active menu selection"
  (https://antigravity.google/docs/cli/reference/), and the default highlight is not documented.
  The conversations page says "Type `/fork` inside the prompt panel and press Enter"
  (https://antigravity.google/docs/cli/conversations/). Record the result on #3930.
  Repeat it in a narrow pane whose footer row wraps. The release then does not match, Enter is
  held, and the new pane closes at the bound with the fork not submitted. That is the safe result.
- **L-restart, resume.** Restart Orrerix. The restored fork pane resumes the child
  conversation, not the parent.
- **L-first-prompt, late first turn.** Launch a Solo `agy` pane, leave it idle for more than
  30 minutes, then send the first prompt. Check whether the pane learns its id, and when the
  record file appears.
- **L-nested, inherited variables.** From a Solo `agy` pane, start a nested or subagent session.
  Check which conversation id the pane adopts, and whether the record file names the nested
  session.
- **L-reconcile, folder race.** In a folder with a Solo `agy` pane, start `agy` outside Orrerix
  and type one prompt before the pane's first record. Expected: the pane shows its own record's
  conversation once the record is seen. A keyed pane is bound by folder only while the plugin is
  not reporting (#3927).
- **L-upgrade, staged copy.** After an upgrade that changes the plugin, run
  `agy plugin install` again. Check that the next record matches the new plugin.

Paste each capture on issue #3919.
