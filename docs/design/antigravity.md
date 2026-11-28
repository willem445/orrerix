# Antigravity CLI (`agy`)

Antigravity's CLI, `agy`, runs as a Solo agent pane. It is named `agy` in the
capability row, the session source and the launch line, and shown as
"Antigravity" in the UI (decision D1). Workflow blocks do not support it yet.

Vendor facts below are cited by URL. The vendor pages were read on
2026-11-28. Where a page does not state a fact, this note says so.

## Decisions

The human made these decisions for issue #3919.

- **D1, key.** The key is `agy` everywhere. The program name is the key, as for
  every other CLI.
- **D2, roles.** `agy` has no roles in this slice. Its row sets
  `orchestration: false`, and a workflow block that names `agy` is refused as an
  unsupported CLI. Worker blocks come in a later slice.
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
- **D5, session ids.** Orrerix's hook plugin, once shipped, records each Solo pane's
  conversation id. The human installs it once with `agy plugin install <path>`.
  **This slice does not ship the plugin.** Without it, a fork opens but its child
  is not recorded. The reconciler can still adopt an id for a Solo agy pane: it takes
  the conversation that `last_conversations.json` names for the pane's folder, when
  no other pane claims it. That is the folder's last conversation, which is not
  always this pane's (live check L13).
- **D6, read-back.** Orrerix shows the model and effort it launched with. The
  status line is not read. A Solo agy pane has a Model field and a Thinking level
  field. Each adds its flag only when the human picks a value.

## The capability row

| Field | Value | Source |
| --- | --- | --- |
| `orchestration` | `false` | D2 |
| `max_containment` | `None` | No per-process permission file or flag is documented. Plan mode "Prepends the `/plan` instruction prefix", and the docs do not say that it removes tools (https://antigravity.google/docs/cli/modes/) |
| `effort_levels` | all five | `--effort <level>` applies to one run. A level the model does not offer is an error in the pane (https://antigravity.google/docs/cli/commands/effort/) |
| `context_variants` | none | The flag table lists `--model` and `--effort` and no context flag (https://antigravity.google/docs/cli/reference/) |
| `compact_command` | `/compact` | "Antigravity automatically compacts older turns" (https://antigravity.google/docs/commands/compact) |
| `fork` | `SlashBare("/fork")` | Typed `/fork` with no name. See Fork below |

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

The command takes no name, so no marker is typed. The child id is not named on
the line. Without the hook plugin (D5), the child is not recorded.

## Residuals

- **Shared letter.** `ante` and `agy` both badge `A`, so colour is the only
  channel that separates them. Their worst view is 24.1 ΔE (tritan). That clears
  the 15 ΔE floor for a shared letter, but it sits 1.0 below the `claude`/`codex`
  figure. A human call can give one of them another letter. See
  `docs/design/ui-redesign.md`, "Colour-vision deficiency".
- **Pigment.** `agy` takes `#f25cd8`, the ninth CLI pigment. No unused pigment
  cleared the 30 ΔE floor against the other eight. See `src/theme.ts`, §CLI_HUES.
- **Delegate refusal.** `fork_delegate_refusal` for `agy` says that agy is Solo
  only. A delegate fork of `agy` is not reachable, because `agy` cannot host a
  block.
- **Store reads.** The row reads `last_conversations.json` and the names of the
  `brain/` folders. Nothing else in the store is read.

## Not in this slice

- **Hook plugin (follow-up PR).** The follow-up PR carries the plugin source, its
  install hint, the two identity variables on each Solo pane, and child-id recording
  from the hook file. It is not open yet. The text below describes the state until it
  lands. The plugin source, its install hint and the two identity
  variables on each Solo pane are not in this slice. Until they ship, a fork's
  child stays unrecorded.
- **Workflow blocks.** Worker blocks, the worktree plugin and the trust hold come
  in a later slice.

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
- **Probe kit, plugin (after the plugin ships).** Run
  `agy plugin install <path>`. Run `agy plugin validate`. Then check that the hook
  file names the pane's conversation id.

Paste each capture on issue #3919.
