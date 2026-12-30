# Per-pane model and context state (#993)

This note records the planned sources and capability facts for pane context
state. S0 added capability metadata only. S1 adds the first reader: Claude's
status-line payload (see [S1](#s1-the-claude-status-line-source)). A source
is read from the CLI's artifact rather than inferred from a model name.

## Source matrix

| CLI | Live model | Live effort | Context window | Context used | Compact command loomux may send | Compaction-done signal |
|---|---|---|---|---|---|---|
| **claude** (PTY) | Status-line `model.id` / `model.display_name` (S1); transcript `message.model` already exists | Status-line `effort.level` (S1) | Status-line `context_window.context_window_size` (S1) | Status-line `context_window.total_input_tokens` / `used_percentage` (input-token accounting) (S1) | `/compact` (Claude Code [slash commands](https://code.claude.com/docs/en/commands)) | `PreCompact`, `SessionStart(compact)`, transcript `compact_boundary` already exist; `PostCompact` ([hooks reference](https://code.claude.com/docs/en/hooks)) |
| **codex** (PTY) | Rollout `turn_context.payload.model` already exists | Rollout `turn_context.payload.effort` (S2a; optional `ReasoningEffort`) | Rollout token-count `info.model_context_window` (S2a) | Same event's `info.last_token_usage.input_tokens` (S2a) | `/compact` ("Summarize the visible chat to free tokens"; [CLI command reference](https://learn.chatgpt.com/docs/developer-commands?surface=cli)). `model_auto_compact_token_limit` documents automatic compaction ([config reference](https://learn.chatgpt.com/docs/config-file/config-reference)). | Rollout `compacted` (read, S2a); `PreCompact` / `PostCompact` hooks are documented ([hooks](https://learn.chatgpt.com/docs/hooks)) but not installed — they run only once the human trusts them |
| **pi** (PTY) | Session's latest assistant `provider` / `model`; `model_change` entries | `thinking_level_change`; initial level is the launcher's `--thinking` choice | `--list-models` context column; RPC `get_state.model.contextWindow`; not present in session file (S8) | Latest assistant `usage.input + cacheRead + cacheWrite` | `/compact [prompt]` ([usage guide](https://github.com/earendil-works/pi/tree/v0.84.4/packages/coding-agent/docs/usage.md)) | Session `compaction` entry; RPC `compaction_end` |
| **opencode** (PTY) | Session `model` column, JSON `{id, providerID, variant}` read as `providerID/id` (S2c) | `variant` in that JSON (S2c) | None: not in the store, and no documented source in the [configuration reference](https://opencode.ai/docs/config/) (S2c) | Newest counted assistant `message.data` `tokens.input + cache.read + cache.write` (S2c) | `/compact` (alias `/summarize`; [TUI guide](https://opencode.ai/docs/tui/)) | No documented signal; token-drop inference only |
| **copilot** (PTY) | No machine-readable source documented; use launcher's declared model, labelled `declared` | `~/.copilot/settings.json` `effortLevel` is a read-only global setting, labelled `settings` | No documented source | No documented source; `/context` displays a visualization | `/compact [FOCUS-INSTRUCTIONS]` ([CLI command reference](https://docs.github.com/en/copilot/reference/cli-command-reference)) | `preCompact` hook; no documented post-compact hook ([hooks reference](https://docs.github.com/en/copilot/reference/hooks-reference)) |
| **gemini** (PTY) | No source in this slice | No source in this slice | No source in this slice | No source in this slice | No command established in this slice | No signal established in this slice |

The `compact_note` on `CliCaps` records facts left unknown by the available
references. The Codex CLI command reference lists `/compact` in its TUI commands;
its configuration reference separately documents automatic compaction.
Copilot's context-management guide says the CLI automatically starts compacting
at approximately 80% of its context-window capacity and documents manual
`/compact`. Gemini is supported elsewhere in `CLI_CAPS` but absent from the
plan's five-CLI source summary, so S0 gives it no reader and makes no
undocumented capability claim.

## Compaction tiers

The plan groups Claude, Codex, and pi as token-visible and triggerable (Tier 1).
OpenCode is token-visible but has no documented window, so it cannot supply a
percentage. Copilot is blind to token counts (Tier 2)
but has a documented manual `/compact` command. Copilot, pi, Codex, and OpenCode
may also self-compact (Tier 3). Gemini remains unclassified here.

## Window selection ladder

`modelstate::context_window_ladder` selects, in order: (1) a human override,
(2) a CLI-reported window, (3) the existing conservative Claude model table
while no status-line report is available — for a Claude reading only — and (4) an
empirical clamp that widens a window when observed usage exceeds it, tagged
`clamped`. A reported window is not replaced by a model-name guess. S1 ships the
ladder and the Claude status line as rung 2's first source. The Codex token-count event (S2a) feeds the same rung, and so
does pi's model list (S8's data, read by the S2b pi arm). A window pi printed
rounded is labelled `reported-rounded` rather than `reported`
(`modelstate::label_rounded_report`); it is still rung 2. The opencode reader
(S2c) feeds no rung: its store records no window, so its signal carries none.

The clamp never overrules an override. A human who set 200K on a pane that
reads 250K has a deployment the override exists to describe. The percent
saturates at 100 either way.

## S1: the Claude status-line source

Claude Code runs a `statusLine` command once when a session starts or
resumes, and again on each new assistant message, when `/compact` finishes,
and on a few UI events. Updates are debounced at 300 ms. The command gets a
JSON payload on stdin and the CLI displays whatever it prints
([status line](https://code.claude.com/docs/en/statusline)). That payload
carries the one fact no transcript records: `context_window.context_window_size`,
"200000 by default, or 1000000 for models with extended context". It also
carries `model.id`, `effort.level` and `session_id`.

**What each source owns** (`modelstate::enrich_with_statusline`). The
transcript reading is the base. While the snapshot's `session_id` is the
agent's current one, it supplies model, effort and window. Tokens stay the
transcript's: the docs define `total_input_tokens` with the same input-only
formula as `usage::latest_context_tokens`, and the compaction state
machine's token baselines were measured from the transcript. Snapshot tokens
fill in only when the transcript tail has no reading. A `current_usage` of
`null` (before the first API call, right after `/compact`) is no reading,
never a `0`, since a fabricated `0` looks like a compaction's token drop.
With no transcript there is no signal at all, so a snapshot can never seed
the boundary-count baseline the resolver compares against.

### Departure from the plan (recorded on #993)

**Freshness.** The plan said the snapshot is preferred "when its
session_id matches and it is at least as fresh as the transcript read".
An mtime comparison flaps. The status line re-runs on a new assistant
message, but the transcript also grows on every tool result and user
line, so mid-turn the transcript is routinely the newer file. The window
would alternate between reported and table on successive ticks, and the
percent with it. Model, effort and window are session facts:
they change on `/model` or `/effort`, and the status line re-runs on the
next assistant message, the same event that writes the transcript's next
model. So the session match alone gates them.

## S8: pi's window from `--list-models`

pi's session file carries no context window, so for a pi PTY pane the window
comes from the table `pi --list-models` prints, which the launcher's probe
already runs for the model picker. S8 reads its `context` column:
`cliprobe.rs`'s `parse_context_windows_from_table` walks the same rows as
`parse_models_from_table` and fills two additive `CliProbe` fields.

- `model_context_windows`: model id → window in tokens.
- `model_context_windows_rounded`: the ids whose window is a lower bound
  rather than an exact count (below).

`models` is unchanged. Both new fields are left off the wire when empty, which
they are for every CLI but pi, so no other CLI's `probe_agent_cli` reply
changes. A header with no `context` column, a row whose cell count differs
from the header's, or a cell that does not parse adds no entry: an id with no
entry has no reported window, never a guessed one.

**The spellings.** pi prints the count with `formatTokenCount` (`SOURCE`
`src/cli/list-models.ts:14-24` at the pin in `docs/design/pi.md`; the same
function at `dist/cli/list-models.js:10-20` in the installed 0.87.1 package).
Below 1,000 it prints the raw integer (`512`). Otherwise it prints thousands or
millions with a `K`/`M` suffix: an integer when the count divides exactly
(`200K`, `1M`), and **rounded to one decimal place otherwise** (`262.1K` for
262,144; `1.0M` for 1,048,576). The rounded form is common, not an edge case:
721 of the 1,495 `contextWindow` values in the model catalog shipped with the
installed 0.87.1 package (`pi-ai`'s `dist/providers/data/*.json`) print that way.

**Decision: a rounded spelling is read as the lower edge of its rounding
interval.** The edge is the printed value minus half a printed tenth, clipped
to the suffix's own floor: `262.1K` becomes 262,050, and `1.0M` becomes
1,000,001. pi takes the `M` branch only at 1,000,000 or more and prints exactly
1,000,000 as `1M`, so `1.0M` always means more than a million; `K` is the same
against 1,000. Integer and raw spellings stay exact.

The reason for the lower edge is that the window feeds the compaction
threshold. An understated window compacts a little early, which is safe; an
overstated one lets the CLI's own emergency compaction fire first. Reading the
spelling at face value would overstate by up to that half-tenth (1,050,000
prints `1.1M`), except for `1.0K` and `1.0M`, where face value falls below
every count that prints them. `1.0M` is 225 of the catalog's 721 rounded
windows.

The edge is never above the real count, because `toFixed(1)` picks the tenth
nearest the count and the clip is pi's own branch condition. It is also tight
to within one token: the smallest count printing each rounded spelling is the
edge or the edge plus one. Face value ("nearest") is the alternative, and it
is a one-line change in `parse_token_count`; the human may choose it.

A consumer labels a window from an id in `model_context_windows_rounded`
`reported-rounded` rather than `reported` on the ladder's rung (2).

**The consumer is the S2b pi arm** ([below](#s2b-the-pi-session-reader)): it
looks the pane's current model up in the cached probe and fills
`window_tokens` from it.

## S2b: the pi session reader

A pi PTY pane's context signal comes from its session file, read by
`modelstate::pi_context_signal` over the file's bounded tail
(`usage::read_transcript_tail`, the same 256 KiB tail the Claude and Codex
readers use). The entry shapes are pi's `docs/session-format.md` at `v0.84.4`.
The file is read in append order, so each field holds its newest writer:

| Field | Source entry | Rule |
|---|---|---|
| tokens | the newest assistant `message` with a `usage` | `input + cacheRead + cacheWrite`: what that turn sent. `output` is excluded. A turn whose sum is zero is skipped, because pi writes an all-zero `usage` on an errored turn and a `0` reads as a compaction's token drop. |
| model | an assistant message's `provider`/`model`, or a `model_change`'s `provider`/`modelId` | Whichever is newer, spelled `provider/model`. A `/model` switch after the last turn is the pane's model before any turn has run on it. |
| effort | `thinking_level_change`'s `thinkingLevel` | The newest one. |
| marker count | `compaction` entries | How many there are. A `branch_summary` is not one. |
| window | none | The session file records none (next section). |

**The token figure is deliberately not pi's own gauge.** pi's
`calculateContextTokens` (`SOURCE` `src/core/compaction/compaction.ts:146-148`)
is `totalTokens || input + output + cacheRead + cacheWrite`. It counts the
turn's `output`, and its `getAssistantUsage` (`:154-167`) also skips `aborted`
and `error` turns. This reader uses the input-side formula instead, the same one
claude's `latest_context_tokens` uses, and skips only turns whose sum is zero.
That reads up to one turn's `output` below what pi compacts on. Nothing reads pi
tokens yet, so the choice is recorded here.

**Where the file is.** The arm reads the group's own pi store
(`OrchRegistry::pi_sessions_dir`), which is where the usage meter's pi arm reads
too. Both launch forms pass that directory as `--session-dir` to every group pi
pane. The per-user store (`sessions::pi_sessions_root`) is not consulted, because
a group pane never writes there. The CLI is resolved per pane with
`Guardrails::cli_for_block` (#2167).

**The window.** The arm looks the model up in the cached `pi --list-models`
probe (S8) through `cliprobe::cached_context_window`. That call only reads the
cache and never spawns pi. The startup sweep fills the cache. Until the sweep
has answered, or for a model the listing does not carry, the window is `None`
rather than a guess. An id in `model_context_windows_rounded` sets
`CompactionSignal::window_rounded`, and the ladder then labels the window
`reported-rounded`.

**What reads it.** `OrchRegistry::agent_context_signals_for_group` reads each pi
pane's signal, and the next-prompt estimate takes its tokens against the
`--list-models` window. A pi model the listing does not carry has no window and
so no percent.

**The effort fallback, and a correction to the plan's premise.** The plan
said the file records no initial thinking level, so the initial effort would be
the `--thinking` value loomux passed. At `v0.84.4` that premise is false. For a
new session, pi's `createAgentSession` (`SOURCE` `src/core/sdk.ts:381-386`) appends a
`model_change` and a `thinking_level_change` carrying the effective level,
after pi has clamped it to what the model supports. So the file's own level
wins whenever the tail holds one. The pane's block effort knob is used only when
the tail holds none, for example when a long session's entry has scrolled out of
the tail. That knob is the value the launch line passed as `--thinking`,
already clamped by `Guardrails::clamped`. An empty knob is no level, not a
level.

### S2b residuals

- **A resumed session can name a stale level.** On a resume, pi appends a
  `thinking_level_change` only when the branch has none, so a `--thinking` that
  differs from the session's last recorded level is live but not written.
  The reader then reports the older level.
- **The fallback is the requested level, not the effective one.** Once the
  tail has lost every `thinking_level_change`, the knob is what loomux asked
  for, and pi may have clamped it for the model. It also does not follow a
  later edit of the block's effort.
- **The probe is cached for the app run.** If pi is upgraded mid-run and its
  catalog changes a window, the change is not seen until restart. This is the
  cache policy `probe_agent_cli` documents.
- **Append order, not the active path.** pi's file is a tree. An entry on a
  branch the leaf has navigated away from still counts as newest if it was
  appended last, which is the same file-wide reading `usage::PiFold` takes.
- **A tail with no assistant line.** A tool result larger than the tail can
  leave no assistant message in it. What happens next depends on the rest of
  the tail.
  - If nothing else in the tail is recognised, `pi_context_signal` returns
    `None` (`found.then_some(reading)`), so `pi_compaction_signal_in` yields no
    signal, and the pane has no reading for that tick.
  - If the tail holds another recognised entry (a `compaction` or a
    `thinking_level_change`) and no `model_change`, the signal has neither
    tokens nor a model, and so no window.
- **The marker count is over the tail**, as it is for the Claude and Codex
  readers, so a marker older than the tail is not counted.
- **A solo pi pane has no reading.** A solo pane writes to the human's own
  store, and that store is not read. This is the same residual as the usage
  meter's (`docs/design/pi.md`, Usage and cost).

## S2c: the opencode store reader

An opencode PTY pane's context signal comes from the group's own SQLite store
(`OrchRegistry::opencode_db_path`, where every group opencode pane's
`OPENCODE_DB` points). `modelstate::opencode_compaction_signal_in` reads it on
one read-only connection, through two readers in `opencodedb.rs`. The shapes
they rely on were verified at the `v1.18.11` pin and are recorded as labelled
observations in `docs/design/opencode.md` ("Model, variant and context").

| Field | Source | Rule |
|---|---|---|
| model | the session row's `model` column (`session_model_state`) | JSON `{id, providerID, variant}` is read as `providerID/id`, the `provider/model` spelling `--model` takes. A plain-string column is kept verbatim. An object with no `id` is no model. The column is never shown as JSON text. |
| effort | `variant` in the same JSON | An empty variant, or `"default"` (what opencode writes when a prompt chose none), is no effort level. A plain-string column has no variant. |
| tokens | the newest counted assistant message (`latest_assistant_context`) | `tokens.input + cache.read + cache.write`, which is what the call sent: opencode's `input` already excludes both cache counts. `output` and `reasoning` are excluded. |
| window | none | The store records none (below). |
| marker count | none | Always `0` (residuals). |

**Which message counts.** The reader walks the session's own messages newest
first, in the vendor's index order (`time_created`, then `id`), classifying
each with `opencodedb::message_context`:

- **Skipped:** anything that is not an assistant message, and an assistant
  message whose context sum is zero. opencode inserts each assistant message
  with zero counters and fills them at its first `step-finish`, so an
  in-flight turn reads zero, and a `0` handed to the compaction state machine
  looks like a compaction's token drop. A compaction that is still running is
  skipped the same way, because until its summary finishes the pre-compact turn
  below it is still what the context holds.
- **Stops with no reading:** a finished compaction summary (`summary: true`).
  Its call read the whole pre-compact history, so neither its figure nor any
  older turn's is what the context holds afterwards. There is no reading until
  the first post-compact turn finishes. That matches opencode's own overflow
  check, which takes the newest finished assistant message and, when it is a
  summary, makes no judgement rather than falling back to an older one.
- **Stops with a reading:** any other assistant message, whose
  `input + cache.read + cache.write` is the reading.

A session with no reading still has a signal carrying the model and effort.

**Why the session row, not the message, names the model.** `SessionPrompt`
rewrites the row whenever a prompt's model or variant changes, before the turn
runs. So the row names what the pane is on now, including a `/model` switch
whose turn has not finished. This is the same reading the pi reader takes of a
`model_change` entry.

**No window, so no percent.** The store records no window. opencode's
configuration docs say nothing about `limit.context`, `opencode models` prints
ids only, and `/config/providers` needs an `opencode serve` loomux does not
run. The signal's `window_tokens` is therefore always `None`, and opencode is
tokens-visible without a percent (Tier 1 for tokens only, per the tiers above).
The ladder falls to the model-name table on a `None` window: 200K, or 1M for an
id containing `opus`. That table describes Claude ids, so the table answer would
give an opencode reading a guessed percent. `modelstate::published_window`
refuses it, and `ContextSource::table_rung_applies` is `true` only for Claude's
two readers (transcript and status line).

**What reads it.** `OrchRegistry::agent_context_signals_for_group` reads the
signal. Its token count has no percent unless a human override sets the window.

**One visible change: the usage model label.** `opencodedb::session_usage_on`
now decodes the column the same way, so an opencode pane's usage `model` reads
`opencode/deepseek-v4-flash` rather than the column's JSON text. Readers
show it, such as the per-model token averages. Samples recorded before the upgrade keep the JSON
text, so a session that straddles it gets one extra model mark and a separate
averages bucket under that text.

### S2c residuals

- **The token figure is not opencode's own gauge.** opencode's overflow check
  counts `tokens.total`, or `input + output + cache.read + cache.write` when
  `total` is absent. This reader uses the input-side formula instead, like the
  claude and pi readers, so it reads up to one turn's output below what
  opencode compacts on.
- **No compaction marker is counted.** A compaction's own assistant message
  (`summary: true`, `mode: "compaction"`) is a structural record of one, but
  opencode documents no compaction-done signal, and the plan's table says
  token-drop inference only. The marker count stays `0`.
- **The scan is bounded** at `opencodedb::CONTEXT_SCAN_ROWS` (64) messages.
  A turn is one message, since tool calls are parts, so the newest counted
  message is normally within a few rows. A counted message with 64 or more
  newer messages above it is not found, and the reading is `None` for that
  tick. The bound is pinned by
  `context_the_scan_reaches_back_exactly_the_documented_bound_and_no_further`.
- **A subagent's context is not the pane's.** A subagent is a session of its
  own, so only the pane's own session is read. Usage is different: it rolls
  subagent spend up into the pane.
- **A store that cannot be read yields no signal.** The usage path already
  audits each degrade once per episode (`note_opencode_db_degrade`), so this
  reader does not audit a second time.
- **A solo opencode pane has no reading.** A solo launch sets no environment,
  so it is never pointed at a group store, and the human's own store is not
  read.

## S3 — what a reading may claim

**A launch fallback is not a reading.** When pi's tail names no thinking level,
the signal's effort is the block's `--thinking` knob
(`CompactionSignal::effort_is_launch_fallback`). Every consumer reads the effort
through `CompactionSignal::observed_effort`, which drops the knob. Showing the
knob as `effort` would present configuration as the pane's live level, and the S2b residuals say how the two
can differ (pi clamps the level, and the knob does not follow a later edit).

**A window only the table decided is not published for opencode.** The window
ladder's table rung is Claude's model-name table. For a source that reports no
window and that the table does not describe, a table answer is a guess, and so
is a clamp over it. `ContextSource::table_rung_applies` says which sources may
use the table, and the match is exhaustive so a new reader has to decide.
`modelstate::published_window` then publishes `window_tokens`, `window_source`
and `percent` as null for such a reading. An override still publishes.

## Contract changes

S0 added `compact_command`, `self_compacts`, `compact_note`, and `context_reader`
to `CliCaps`.

## Sources and pins

- Claude Code: [commands](https://code.claude.com/docs/en/commands),
  [hooks](https://code.claude.com/docs/en/hooks), and
  [status line](https://code.claude.com/docs/en/statusline).
- GitHub Copilot CLI: [command reference](https://docs.github.com/en/copilot/reference/cli-command-reference),
  [context management](https://docs.github.com/en/copilot/concepts/agents/copilot-cli/context-management),
  and [hooks](https://docs.github.com/en/copilot/reference/hooks-reference).
- Codex: [CLI commands](https://learn.chatgpt.com/docs/developer-commands?surface=cli),
  [configuration reference](https://learn.chatgpt.com/docs/config-file/config-reference),
  and [hooks](https://learn.chatgpt.com/docs/hooks). The CLI command reference
  lists `/compact` in the TUI command list; the configuration reference documents
  automatic compaction.
- pi: `packages/coding-agent/docs/usage.md` and `compaction.md` at
  [`v0.84.4`](https://github.com/earendil-works/pi/tree/v0.84.4/packages/coding-agent/docs).
- OpenCode: [TUI guide](https://opencode.ai/docs/tui/) and
  [configuration](https://opencode.ai/docs/config/). The message-token shape
  and the session-model JSON are not in these published docs. They are S2c
  observations read from the source at `v1.18.11`, recorded in
  `docs/design/opencode.md`.
