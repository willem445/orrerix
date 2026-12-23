# OpenCode as a loomux agent CLI

How loomux spawns and configures `opencode` panes, and why each
seam is the one it is. Companion to `docs/design/solo-tools.md` (the
Orrerix tools toggle this plugs into) and `docs/design/harness-adapters.md`.

## Version pins and evidence labels

OpenCode's published docs do not cover several surfaces loomux depends on, so
the load-bearing facts below are read from the CLI's own source. Everything
marked `SOURCE` is read at **`anomalyco/opencode@f67e80c2756ac0d9d05a31da59483b0a7a6cd0c3`**,
the commit tagged **v1.18.11**; everything marked `DOCS` is from
https://opencode.ai/docs/ (indexed in the `agent-cli-reference` skill).
Constraint 3 holds throughout: **no `opencode` process was run by an agent**
to establish any of it. The full verification pass, with per-file line
citations and the local-observation half, is #722's slice-V memo
([1](https://github.com/willem445/orrerix/issues/722#issuecomment-5161943081),
[2](https://github.com/willem445/orrerix/issues/722#issuecomment-5161943414),
[3](https://github.com/willem445/orrerix/issues/722#issuecomment-5161943777));
this note carries the conclusions loomux's code rests on, and its citations,
rather than reproducing the memo — a design note is an argument, and the memo
is the evidence behind it.

A source-read fact is a **labeled observation against a pinned version**, not a
contract. The refresh procedure is the same as every other CLI snapshot in this
repo: re-read the named files at the current tag and update this note and the
pin.

## Shape: gemini-shaped delivery, copilot-shaped sessions, claude-grade denial

- **Config delivery** is gemini-shaped: one generated document, delivered by an
  environment variable on a pane loomux spawns, named on no command line. That
  is why `CliCaps::mcp_argv_seam` is `false` for opencode and a *solo* opencode
  pane stays delivery-only (a solo launch appends flags to a command line the
  human owns; it cannot set environment).
- **Session identity** is copilot-shaped: `--session <id>` continues an
  existing session and nothing pre-assigns one (`DOCS`, CLI page), so loomux
  cannot mint an id up front the way it does for claude.
- **Permissions** are one rule set, delivered in the document and again by
  environment — see *Permission rules* below.

## The launch line

```
opencode [--session <id>] [--model <provider/model>] [--auto]
```

That is the whole of it, and the shortness is the design rather than an
omission: the MCP server and the permission posture are keys in a
document loomux delivers by environment.

**The TUI, not `opencode run`, and that is load-bearing.** `run` handles a
permission it cannot ask a human about by **rejecting** it outright and
continuing (`SOURCE`, `cli/cmd/run.ts`: without `--auto` it prints
`permission requested: … ; auto-rejecting` and replies `reject`). So an
attended posture built on `edit: "ask"` would silently refuse every edit
instead of prompting. Under the TUI the same ask renders as an interactive
footer. Anything that later "optimises" an opencode pane onto `run` inherits
the silent rejection.

**`--auto`, not `--yolo` / `--dangerously-skip-permissions`.** All three exist
and mean the same thing (`SOURCE`, `cli/cmd/tui.ts`), but the latter two are
marked hidden in the CLI's own option table; loomux emits the documented
spelling. `--auto` is not a policy setting — it replies "allow once" to a
permission that was already going to be *asked*, and a `deny` never raises an
ask at all, which is exactly why it cannot reach a `deny` rule.

**`--model` is omitted when empty**, and `default_model("opencode", …)` is
empty on purpose. Unlike claude's strong/mid pair or gemini's single `pro`,
opencode has no vendor-neutral alias: ids are `provider_id/model_id` against a
catalog of dozens of providers, so any default loomux picked would be a
hardcoded model table (#329) *and* would silently override a human who had
already chosen. The launcher pins an explicit model; an unpinned pane
inherits the human's own configuration.

**Model ids carry a `/`, and `sanitize_model` had to be widened to admit it.**
Before #722 the sanitizer dropped every `/`, so `opencode/deepseek-v4-flash-free`
became `opencodedeepseek-v4-flash-free` — a model that does not exist, handed
over with no error. `/` is inert in both emitted forms (not a glob
metacharacter to a POSIX shell, not an operator in PowerShell), so the widening
costs nothing the "can't smuggle an argument" property depends on. The same
deliberate-widening decision as #709's, which went the other way on `[`/`]`
because those *are* glob syntax.

## The generated document

`write_mcp_config`'s opencode branch produces one JSON document
(`opencode_config_json`) and delivers it two ways: written to
`<group>/configs/<agent>.json` as the **audit copy**, and set on the pane as
`OPENCODE_CONFIG_CONTENT` as the **authoritative bytes**. One generator, two
deliveries, so the two cannot disagree.

```jsonc
{
  "mcp": { "loomux": { "type": "remote", "url": "http://127.0.0.1:<port>/mcp",
                       "enabled": true, "headers": { "X-Orrerix-Agent": "<token>" },
                       "oauth": false, "timeout": 30000 } },
  "share": "disabled",
  "permission": { /* the global posture — see below */ }
}
```

- **`oauth: false`** — OAuth auto-detection is on by default (`SOURCE`,
  `v1/config/mcp.ts`) and the loomux server authenticates by header, so a 401
  during discovery must not start a flow this server does not speak.
- **`timeout: 30000`**, above the documented 5000ms default: loomux's tools do
  real work behind a call (`report` writes state and audits, `notify_when`
  registers a watch), and a timeout reads to an agent as the tool being broken.
- **`share: "disabled"`** — a pane's session is never published. The
  vocabulary is `manual` (default) / `auto` / `disabled` (`DOCS`).
- **Autoupdate is suppressed by environment, not by the config key** — see
  below.

### Why `OPENCODE_CONFIG_CONTENT` and not `OPENCODE_CONFIG`

`SOURCE`, `config/config.ts` (`loadInstanceState`) — sources are merged in load
order with `mergeDeep`, later winning per leaf key:

| # | source |
|---|---|
| 1 | well-known remote configs |
| 2 | global `~/.config/opencode/opencode.json` |
| 3 | **`OPENCODE_CONFIG`** (custom file path) |
| 4 | project `opencode.json`, walked cwd→worktree |
| 5 | each `.opencode` dir: `opencode.json`, then `agents/*.md`, then `modes/*.md` |
| 6 | **`OPENCODE_CONFIG_CONTENT`** |
| 7 | account/org console config (signed in with an active org) |
| 8 | managed config dir |
| 9 | macOS MDM managed preferences |
| 10 | `config.mode.*` folded into `config.agent.*` |
| 11 | **`OPENCODE_PERMISSION`** → `mergeDeep(result.permission, …)` |

The custom-file variable loads at rank 3 — **before** the project's own config
— so a repo could re-allow what loomux denies. The inline variable loads at
rank 6, after every repo-owned source. This is also why loomux does not
substitute `OPENCODE_CONFIG_DIR`: full isolation, but it silently discards the
user's own global config and TUI settings, where the merge posture is the
claude-like one loomux already prefers elsewhere.

One consequence worth writing down because it is counter-intuitive: among
`.opencode` **directories** the *outermost* wins, and `~/.opencode` wins over
every project one — `ConfigPaths.directories` does not reverse its list the way
`ConfigPaths.files` does (`SOURCE`, `config/paths.ts`). Immaterial to loomux
(rank 6 beats them all); recorded so nobody re-derives it wrong.

## Permission rules

`edit`, `write` and `apply_patch` all request the one permission key `"edit"`
(`SOURCE`: each tool's own `permission: "edit"`, and `permission/index.ts`'s
`disabled()`, whose `edits = ["edit", "write", "apply_patch"]` maps all three to
that one key). So the posture below sets one key where the claude, copilot and
gemini constants are lists, and a file-modifying tool opencode ships tomorrow
asks the same key.

### Rule order matters

`evaluate` takes the **last** matching rule, matching by wildcard on the
permission KEY as well as the pattern, and `fromConfig` emits rules in the
document's key order (`SOURCE`, `permission/index.ts`). Two traps follow, both
pinned by tests:

- **Never emit a `"*"` permission key.** It matches every permission, so one
  sitting after the specific rules silently re-allows them.
- **Allows before denies within a key.** `git *: allow` after
  `git commit*: deny` re-opens the commit.

The no-match fallback is `ask`, not allow — the docs' "opencode allows all
operations by default" is true only because the built-in defaults ruleset opens
with `"*": "allow"`.

`git commit*` carries no space before the `*`: the matcher is zero-or-more
against the whole command, so `git commit*` covers a bare `git commit` where
`git commit *` would not.

### Two deliveries of the posture

The global posture rides the document's `permission` key and, again,
`OPENCODE_PERMISSION` (rank 11), which applies after **every** config rank,
including the org, managed and MDM ranks loomux does not control. A `deny`
short-circuits before any prompt, so no ask is raised for it and `--auto` —
which only answers asks — cannot reach it.

## Postures

| | attended | unattended |
|---|---|---|
| `edit` | `ask` | `allow` |
| `bash` `*` | `ask` | `allow` |
| `bash` `git *`, `gh *` | `allow` | — |
| `external_directory` | `allow` | `allow` |
| `question` | `allow` | `deny` |
| argv | — | `--auto` |

The attended column runs the opposite direction from every other CLI loomux
spawns: opencode's own default is `"*": "allow"`, *more* permissive than any
loomux attended pane, so the generated posture **narrows** it rather than
widening a restrictive default.

`external_directory` is `allow` on every posture because the files loomux
generates for the pane live under the group's state dir, outside the worktree,
and that key defaults to `ask` — without it an unattended pane would stall on
reading them.

It is the **blanket** form rather than the narrow `{"*": "ask", "<group
dir>/*": "allow"}` that the stated requirement would suggest, and the narrow
one would be a regression, not a tightening. Rules are concatenated
defaults-then-user with last-match-wins, so a user `"*": "ask"` lands *after*
opencode's own default whitelist for this key — its temp dir, its skill dirs,
its reference dirs — and demotes every one of them to `ask`, turning the CLI's
own internal machinery into prompts. Re-listing those paths here would mean
hardcoding another vendor's internals, which ages exactly as badly as a model
table (#329). What the breadth costs is one prompt on an *attended* pane before
the agent reads outside its worktree; `read` is not a tier loomux denies on
any CLI (`Containment` is a set of denials of named tools, never a
filesystem sandbox), so no guarantee rests on it.

`question` is keyed on **attended**, and it exists because
the built-in defaults ruleset denies `question`, and only the default `build`
agent re-allows it (`SOURCE`, `agent/agent.ts`). Without restoring it an
attended pane's "should I do X?" would come back as a permission error rather than a
question. The unattended half is equally deliberate — a pane with nobody to
answer that stalls on a question is a deadlock.

## Environment

| variable | value | when |
|---|---|---|
| `OPENCODE_CONFIG_CONTENT` | the generated document | always |
| `OPENCODE_PERMISSION` | the global posture, again | always |
| `OPENCODE_DISABLE_AUTOUPDATE` | `1` | always |
| `OPENCODE_DB` | `<group dir>/opencode/opencode.db` | always |

**Autoupdate by environment, not the config key.** A mid-boot self-update
restarts the CLI and flushes anything typed into the first instance — exactly
the hazard copilot's `--no-auto-update` closes. An environment variable cannot
be overridden by a config rank loomux does not control, and the key can.

**Per-group database.** The session/message store is a single SQLite database
under the user's data root (`SOURCE`, `database/database.ts`), not the
per-project JSON tree the troubleshooting page still describes — that layout
survives only as migration code. `OPENCODE_DB` honors an absolute path as-is,
so each group gets its own file. Two structural reasons: the human's own
sessions stay out of a group's store and vice versa, and "the newest session in
this database" becomes an unambiguous question — which is what session
identification needs on a CLI that cannot be handed a session id up front. The
project id is derived from the git **origin remote**
(`sha1("git-remote:" + host/path)`, `SOURCE`, `project.ts`), so every loomux
worktree of one repo resolves to the same project — a per-project scan could
never tell two agents apart, and this is the seam that replaces it. SQLite
creates the database file but not its parent directory, so loomux creates it
and treats a failure as a spawn error rather than a best-effort mkdir.

The reader lands on this seam — see *Usage and cost readback*, below.

## Readiness (#1591)

opencode is the first CLI loomux spawns whose **painted UI arrives before its
input loop does**, and that is a contract, not a bug in either program.

The generic kickoff gate is *painted and quiet*: after `READY_MIN_WAIT`, the
pane must have written `READY_MIN_OUTPUT` bytes and then held silent for
`READY_QUIET`, with `READY_MAX_WAIT` as the ceiling. Those two conditions are a
**proxy** for the thing loomux actually needs to know — has the CLI attached the
reader that will consume a paste? The proxy holds for a CLI that paints once it
is up. opencode paints its banner and input box (far past the 512-byte floor)
and goes quiet **while its MCP status is still being fetched**, so the proxy
says ready and the paste lands in a startup buffer. Measured in the field on
five deliveries in one session: each drew a `delivery … unconfirmed` notice,
because the pre-Enter box read could not find text the CLI had not yet drawn.

### The marker is a per-CLI contract

opencode's row in `CLI_CAPS` carries a `ready_marker`, and the gate consults the
table rather than branching on the CLI name — the same rule the rest of that
table follows, and the same shape as `cli == "claude"` gating *behaviour claude
genuinely has*. The marker is the home footer's MCP segment:

    ⊙ 2 MCP /status    1.18.25

...matched as **a digit immediately followed by ` MCP`, not followed by a
word**, on the pane's **rendered rows**.

#### The vendor premise, and what falsifies it

The fix rests on one claim about somebody else's program: *the `N MCP` segment
cannot appear before opencode is able to accept typed input.* That is stated
here as a **premise**, because it is a fact about a program loomux does not
control and cannot run (constraint 3). It is read off the vendor's source at a
pinned commit rather than inferred from the field observation —
`anomalyco/opencode`, tag `v1.18.25` =
`cb7d8b2f5e44876ef98b661dc10590c915af3a9f`:

- `packages/tui/src/feature-plugins/home/footer.tsx` renders the segment as
  `{count()} MCP` inside `<Show when={has()}>`, where `has()` is "the
  configured list is non-empty" and `count()` is the **connected** subset.
- `packages/tui/src/context/sync.tsx` initialises `mcp: {}` and fills it from
  `sdk.client.mcp.status()` in the **non-blocking tail** of `bootstrap()` —
  i.e. after `store.status` has left `"loading"`.
- That same `store.status` is what `sync.ready` tests, and the prompt box and
  the footer both render only under `ready()`. So the segment appears in the
  same frame as the input box at the earliest, and in practice strictly later.
- Server side, `packages/opencode/src/mcp/index.ts` awaits **every** `create()`
  before `MCP.status` returns, so the map goes `{}` → fully-resolved in one
  write. The TUI never sees a partially-populated count.

**What would falsify it**, stated so the next reader can check rather than
trust: a stock opencode pane whose footer shows a count *before* the prompt box
is usable. Three known routes to that, none of them closed here:

1. **A third-party TUI plugin.** The footer is a plugin slot rendered
   `mode="single_winner"`; a plugin with a different `order` can put arbitrary
   text where `N MCP` sits. The premise holds for a stock install only.
2. **"The prompt is painted" is not proven to equal "a submit works".** No
   readiness gate was found inside the prompt component; the only wait found is
   for `--prompt` auto-submit. Falsifier: type into a fresh pane the instant it
   paints and see whether the submit lands.
3. **The premise was read, not run.** Nobody has traced this live. The human's
   own opencode run is what arbitrates it, and it is the first thing to spend
   one on.

If the premise turns out false, the gate degrades to the base painted-and-quiet
test — i.e. to the pre-#1591 behaviour — rather than to something worse. That
is the bound, and it is why shipping on a stated premise is acceptable here.

#### Why the marker is well-founded at all

The segment only exists when opencode has MCP servers configured, and a pane
launched from `opencode_config_json` has one: that function writes its `"mcp"`
key unconditionally through `one_server_map`.

That is a load-bearing dependency in the other direction: **if an MCP opt-out
is ever added, an opencode pane without servers renders no segment, the
marker can never match, and every kickoff on it silently pays the ceiling.**
Whoever adds that opt-out owes this section an edit — either clear
`ready_marker` for the un-configured case, or accept the ceiling knowingly.

#### The four choices, each load-bearing

- **A shape, not a count.** loomux knows how many servers it configured, so
  comparing against that number is available and is still wrong: the digit is
  the **connected** count while the segment is gated on the **configured** list
  being non-empty, so the two are different numbers and the connected one can
  legitimately settle below the configured one when a server fails.
- **Any count, `0` included.** `⊙ 0 MCP` is a real and *settled* rendering:
  the `McpStatus` union has no `connecting` member, so a printed count is the
  handshake having finished, not a claim that any server came up. That is
  exactly what this gate needs to know, and the one server loomux configures is
  entitled to fail (port taken, token rejected, timeout) on a pane that is
  nonetheless reading. Pinned by a matcher row so the intent is a decision
  rather than an accident of the digit test.
- **Rendered, not the raw byte ring.** A status footer is the most
  cursor-positioned region of a TUI: a repaint may write the count and its label
  with separate absolute cursor moves, so in the byte stream they need never be
  adjacent even though the human plainly sees `2 MCP`. Only a VT replay puts
  them in neighbouring cells, so the gate composes the screen with the same
  replay and the same trustworthiness gate the question guard's
  `question_sample` uses (#534). The composition lives in `ready_screen`, which
  is pure and tested on rendered-screen fixtures — the reading production
  actually performs, not a reconstruction of it.
- **A wrap is a second problem, and the replay alone does not fix it.** When
  the footer is wider than the pane the count can end one rendered row and the
  label begin the next; the composed screen right-trims rows and joins them with
  a newline, so a row-wise search sees ` MCP` preceded by `\n` and misses a
  footer the human plainly reads — at that pane width, on *every* kickoff. Since
  loomux tiles panes, that width is a continuum a human drags through, so the
  matcher also tests each **adjacent row pair, joined**, which is exactly the
  string those rows would have been one column wider. Pairs, not longer runs: a
  four-character label splits twice only under about six columns. The cost is
  that it only ever ADDS matches — two unrelated rows, one ending in a digit and
  the next opening ` MCP`, read as a wrap — which is the same residual class as
  `Loaded 3 MCP` below and is bounded the same way.
- **ANDed with the base test, never substituted for it.** A marker says the CLI
  has finished coming up; it says nothing about whether it is mid-repaint right
  now. So a seen marker never excuses a pane that is still painting, and the
  only thing a marker can do is **delay** a paste.

The ANSI-stripped ring survives as a **fallback**, on either of two triggers —
both named, because saying only the first understates when it runs: the pane
reports **no geometry**, *or* the replay composed too few non-empty rows for
`trustworthy_composition` to believe it.

**That substitution is a deliberate divergence from `question_sample`, not a
copy of it.** That guard refuses to substitute at all — "no size, no grid
evidence" — because its grid evidence *releases* a hold, so a guessed reading
could drop a delivery onto a live dialog. This reading only un-blocks a paste
the base painted-and-quiet test has already approved, and refusing to substitute
would price every geometry-less pane at the ceiling on every kickoff. The trade
is honest and worth naming: the ring carries scrolled-off history the screen does
not, so the fallback has a **wider decoy surface** than the grid. It is narrowed
to `QUESTION_SCAN_TAIL_BYTES` for exactly that reason — the fallback never reads
more history than the pre-#1591 reading it replaces.

**The resource envelope**, stated because the replay budget was reused from a
guard that argued its size at a different poll rate. A screen is composed only
on a tick where the base test already holds, so the first possible composition
is at `READY_MIN_WAIT` + `READY_QUIET` and the last at `READY_MAX_WAIT`: at a
250 ms `READY_POLL` that is at most ~89 compositions, each one tail copy of up
to 64 KiB plus one linear replay and one `size()` read — under 6 MB of copying
spread over 25 s, per pane. It is bounded rather than open-ended, it is a linear
scan retaining no history, and it only reaches the worst case on a pane whose
marker never arrives, i.e. where something is already wrong. It multiplies by
the number of agents spawning at once, and if `READY_MAX_WAIT` or `READY_POLL`
move, this is the paragraph to re-derive.

**Nothing is latched.** The marker is re-read on every tick that reaches it. An
earlier draft carried a positive forward on the reasoning that "this session's
servers have connected" is a one-way fact — true of the *servers*, false of the
*evidence*, and the difference is the whole of the finding below: a decoy that
matched once would have released every later paste on a screen that no longer
showed anything.

Cost is confined to the window this exists to cover: the screen is composed only
on a tick where the base test *already* holds. A CLI with no marker in its row —
every other row today — never composes one at all, and its boot is byte-for-byte
what it was.

### If opencode changes its footer

There are **two** directions, and they are not symmetric.

**Late or absent — it fails toward the ceiling.** `READY_MAX_WAIT` is untouched
and is still the only thing that ends the wait when readiness cannot be
established. A renamed indicator, a footer whose count never renders, a pane
with no MCP configured, or a build that drops the segment costs the pane the
ceiling's wait and is then pasted into blind — precisely the pre-#1591 behaviour
for a boot loomux cannot read, and recorded as `ReadyWait::TimedOut` rather than
`Ready`, which is the audited state that says "we pasted into a CLI we never saw
become ready". The cost is real and is per-kickoff, not once.

**Early — it fails back to the bug.** Any text on the rendered screen matching
the marker's shape before the input loop is live satisfies the gate, which then
collapses to the base test and pastes into exactly the gap this section exists
to close. Two narrowings stand against it, and one residual survives them:

- The count must be **immediately preceded by a digit**, so a bare mention of
  MCP — a menu row, a `/mcp` help line, the word sitting in a brief the pane is
  echoing back — does not qualify.
- The label must **not be followed by a word**, so a boot line
  (`1 MCP server connecting...`) and opencode's own `/status` dialog
  (`{...length} MCP Servers`, the *configured* count under a label-shaped
  caption) are both refused. Either case of letter, deliberately: lowercase
  alone would accept the dialog.
- **The residual, pinned rather than merely disclosed.** The word rule separates
  a label from a sentence; it cannot separate the *home footer's* label from any
  other label-shaped count on the screen. A string like `Loaded 3 MCP` still
  satisfies the marker, and so does one split across two adjacent rows by the
  wrap handling above. `the_ready_marker_matches_a_count_not_a_label` asserts
  that it does, so this paragraph cannot go stale silently: a later narrowing
  that closes the gap reddens that row and this text is corrected in the same
  commit. A sweep of the vendor monorepo at the pinned commit found no
  boot-path string of that shape — the only three producers are the home
  footer, the session footer and the `/status` dialog — but it cannot see text
  from third-party plugins or from an MCP server's own stdout.

**So the asymmetry is bounded, not absolute.** A late or absent marker is never
a delivery that does not happen — it is a slower one, visible in the audit, on
the same ceiling every unrecognised boot already has. An *early* one is a
delivery that can be lost, at exactly the pre-#1591 rate and no worse: the AND
with the base test means a false marker never releases a paste the old gate
would have refused. That bound — **never worse than before this change** — is
the property to preserve if this section is ever extended. A future marker may
lengthen a wait; it may never shorten one, and may never become the sole reason
a paste is released.

Not done here, deliberately: a general readiness signal for *any* slow CLI, and
the bounded confirm-and-retry handshake #1591 also asks for. Those stay open on
that issue.

## Knobs (#687)

Both rows ship empty, with notes that say why. The launcher offers a knob
only for a CLI that has knob flags (`SOLO_KNOB_FLAGS`, `src/solomodel.ts`), and
opencode has none:

- **effort.** There *is* a session-scoped reasoning-effort flag — `--variant`,
  "model variant (provider-specific reasoning effort, e.g., high, max,
  minimal)" — but only on `opencode run`; the TUI loomux spawns has no
  `variant` option. The seam that does exist on the TUI path is per-agent
  `agent.<name>.variant` in the generated document. It stays unwired because the
  per-model vocabulary is provider-specific (the flag's own help says "e.g."),
  and a knob loomux cannot reliably deliver is not offered.
- **context.** Model-determined; no session-scoped variant switch is documented
  or present in the TUI's options.

## The launcher (#722 slice D)

The frontend adds no vendor fact of its own. It asks the backend
(`agent_cli_knobs` → `CLI_CAPS`) and renders the answer: both opencode knobs
come back with an empty value set and a note. No opencode special case exists
in the launcher's knob code, and adding one would be how the launcher comes to
advertise a `--variant` loomux does not write.

**The model picker offers "no model at all" as a real row, and lands on it.**
Every other CLI has a vendor-neutral alias to default to — claude's
strong/mid pair, copilot's `auto`, gemini's `pro`. opencode has none, which is
why `default_model("opencode", _)` is empty. If the launcher defaulted
to a curated id anyway, the two would disagree: the backend would be inheriting
the human's own `opencode.json` model while the form quietly pinned one over
it. So `curatedmodels.ts`' opencode row pins nothing, and its curated
list starts with the empty id (`INHERIT_MODEL`) — which the picker labels rather than rendering as
a blank line, because a menu row a human cannot read is not an option.

The curated ids are a shortcut, not a catalog:
`opencode/deepseek-v4-flash-free` (the free Zen model #722 exists for), its paid
sibling `opencode/deepseek-v4-flash`, and `opencode/gpt-5.1-codex` (the models
reference's own example). The Zen free tier is broader and deliberately not
enumerated — each row is another line of hardcoded model table to go stale
(#329), against a `custom…` entry that already accepts any id and a merge with
whatever the probe reports (`opencode models`, below).

**The `/` survives every hop the frontend owns.** A curated id is the option's
`value` verbatim; only the *label* is prettified, and the prettifier now names a
`provider_id/model_id` id by its model half (`opencode/deepseek-v4-flash-free —
DeepSeek V4 Flash Free`) while the id in front keeps every character. It splits
narrowly — one `/`, a lower-case identifier in front, a model half it can
actually improve — so a Bedrock ARN goes on passing through untouched, and an id
whose model half only re-cases (`opencode/auto`) gets no name at all rather than
a name with the provider stripped off it.

**PATH detection is unchanged, and deliberately not presence-gating.** opencode
is listed like every other CLI; the launcher probes the program, warns inline as
you pick, and refuses the whole launch on submit if it is missing. Hiding a CLI
until a probe resolved would read as loomux having forgotten it. Every curated
CLI id IS the program name probed, which `test/curatedmodels.test.ts` pins
against the launchable agent catalog.

## Model enumeration: `opencode models` (#935)

opencode is the one CLI that can be *asked* what models it has:
`opencode models` "[l]ist[s] all available models from configured providers" and
"displays all models available across your configured providers in the form of
`provider/model`" (`DOCS`, https://opencode.ai/docs/cli/). `cliprobe.rs` runs it
as a second probe command and takes its output over the `--help` parse.

**Why it wins over the help parse, categorically.** The help text is what the
vendor wrote; the list command is what *this machine* is configured for. For
opencode the gap is not a nicety: a valid id is `provider_id/model_id`, and the
help parser's token filter admits no `/` at all — so the `--help` route can
never produce an id an opencode pane could actually launch on: the most it can
yield is a provider-less fragment, which is not a model opencode accepts. So
until now the curated three carried opencode's picker on their own.

**It lives in `ENUMERATORS`, a table, not in an `if`.** Same reason
`CLI_CAPS` is a table (constraint 8): the next CLI that grows a list command is
a row — program, argument, parser — and the probe keeps one code path. The
argument string is pinned by test to exactly `models`: **never `--refresh`**,
which "[r]efresh[es] the models cache from models.dev" (`DOCS`, same page) —
a probe that fires while a human is filling in a launcher form must not re-pull
a remote catalog on their behalf, and the cached list is the one their own
opencode would use anyway.

**Availability is decided by `--help` alone, and the list command can only
add.** The launcher refuses an entire launch on `available: false`, so an
enumerator that failed, timed out, or printed a layout the parser doesn't
recognise must leave that verdict untouched — and it does, structurally: the
`models` run happens after availability is settled, and only a *non-empty*
parse replaces the help-parsed list. The failure path is therefore exactly the
behaviour that shipped before, not a degraded one.

**The parser drops what it doesn't recognise, and never manufactures.** The
docs state the id format but not the surrounding layout, so
`parse_models_from_list` models no layout: each line is reduced to printable
text, its first token taken, and that token kept only if it *is* an id (every
`/`-segment non-empty and made of id characters — which is also what rejects a
bare URL), deduping while preserving the CLI's own order.

The guarantee that makes this safe to ship against an unobserved layout is
narrower than "it recognises nothing unfamiliar", and stating it that loosely
was wrong (#939 review): **every id it emits is a verbatim whitespace-delimited
token of the CLI's own output.** It cannot splice two fields together, invent
characters, or repair a broken token. That property is what removals have to
respect, and the review found it broken: the probe's escape-stripper *deleted*
control bytes, and a tab is both a control byte and a column separator — so a
tab-columned row collapsed `id<TAB>Claude Sonnet 4.5` into `…-4-5Claude`,
id-SHAPED but not an id, non-empty, and therefore promoted over the help-parsed
fallback and to the head of the picker. `plain_line` substitutes a SPACE for
every escape sequence and control byte instead of deleting it, so a removal
always separates: the id extracts from its column, or the line yields nothing.
(It is deliberately *not* named `strip_ansi` — `orchestration::strip_ansi` is a
different function with many callers, and deleting is right for its job of
reading a pane's ring, where cursor addressing legitimately re-writes one row.)

What it is NOT is a promise that everything accepted is a model. A column
header literally reading `provider/model` would be taken as one, because at
that point it is indistinguishable from an id. That is the deliberate direction
of error: under-recognise, never manufacture — a stray literal the CLI itself
printed sits in a picker beside real ids with the `custom…` escape intact,
whereas a spliced token is a launch that fails on an id nothing ever offered.

**Cost.** An opencode probe is two subprocesses instead of one, each under the
same 8s timeout, on the blocking pool. Only a COMPLETE probe is cached for the
app run: an installed opencode whose `models` run failed keeps its help-parsed
fallback for that call but is not remembered, so a provider configured — or an
`opencode auth login` finished — a minute later shows up without restarting
loomux, the same argument that already keeps an unavailable probe out of the
cache. The list may also be long: it is a flat dropdown by design, and neither
the backend nor the picker caps it — a silently truncated model list is worse
than a long one.

**Residual, for live validation.** The exact stdout layout of `opencode models`
is not documented and was not observed (constraint 3 — no agent ran the CLI).
Two layouts are covered by test — bare `provider/model` lines and tab-columned
rows — and any layout at all is covered by the guarantee above: the ids offered
are strings opencode itself printed, and a layout that yields none degrades to
today's curated list. A human running it once on a real install settles what it
actually prints.

## Usage and cost readback (#722 slice B)

Every other CLI loomux reads usage from writes a transcript file. OpenCode
writes a database, and the `session` row for a pane already carries the dollar
cost it computed itself plus **five** token counters (`SOURCE` + `LOCAL-OBSERVED`,
the DDL is quoted in `src-tauri/src/opencodedb.rs`). So the reader is one row,
not a fold over message records, and OpenCode gets **no `price_for` entry** —
loomux would be second-guessing a number the vendor already computed against
its own provider table.

That is why an opencode agent's dollars come back `estimated: false` and land
in `group_usage`'s **reported** basis, next to Claude's *estimated* one. A
group running both reads *mixed*, which is the honest label: blending a
price-table guess and a vendor's own invoice under one word would make neither
checkable.

**Two mappings are lossy, and both are decisions.** loomux has four token
buckets; OpenCode has five.

- **Reasoning folds into `output`.** It is a separate counter for OpenCode, and
  a real session on the maintainer's machine spent 1193 reasoning tokens
  against 1115 output ones — dropping it would have halved that session. It
  goes to `output` rather than anywhere else because that is where the CLI
  loomux compares against already puts it: Claude counts thinking inside
  `output_tokens`, so the fold makes one bucket mean one thing.
- **`cache_write` is `cache_creation`.** The same quantity under two vendors'
  names.

**A pane's usage is its session plus its subagent sessions.** OpenCode's
subagents are `session` rows of their own with `parent_id` set, and their spend
is spend the pane caused; charging only the root row would under-report exactly
the agents that fan out most. The rollup is a recursive CTE over `parent_id`,
so depth is not assumed — and it uses `UNION`, not `UNION ALL`, so a cycle in
those edges could never spin.

**Read-only, not `immutable`.** The connection is `SQLITE_OPEN_READ_ONLY`:
SQLite refuses every write on one, so loomux cannot corrupt or lock out a live
opencode whatever this code does. `immutable=1` was the tempting alternative —
it skips locking entirely — and it is wrong as the primary: an immutable
connection ignores the WAL and reads the main file alone, which for a live
agent means silently missing most of the session. A meter that under-reports
without saying so is worse than one that reports nothing. It survives only as a
*fallback* for a store whose writer died without checkpointing, where the
`-shm` rebuild a plain read-only open would need is itself a write.

**Every failure is a degrade.** Absent store, unopenable file, drifted schema,
lock contention past a 250ms bound — each yields a zero-usage agent and a fall
through to the statusline, never an error the group has to be rescued from.
The schema is a vendor's internal detail with no compatibility promise, so
drift is a *when*, not an *if*.

**Degraded is not the same as undiagnosable.** The snapshot cannot act on
*which* degrade it hit, but the record must still say: a drifted schema needs a
human and a never-booted pane needs nobody, and both otherwise surface only as
"not from the store". `note_opencode_db_degrade` writes one
`opencode-usage-degraded` line per **episode** per group, carrying the kind and
the underlying message. It has to be latched, because this runs on the polled
`group_usage` path — an unlatched line would be an audit entry every UI tick
for as long as the condition lasted, flooding the log exactly when something is
wrong with it. Latched by *kind*, not by message, so a varying error string
cannot defeat the latch; cleared on the first successful read, so a recurrence
after a real recovery is a new incident rather than one silenced for the life
of the process. `Absent` is never audited at all — a group whose opencode panes
have not booted has no store yet, which is the ordinary state. Same one-shot
shape as `HoldEpisode`'s `announced`/`notice_reported`.

**What is not read here.** Which session a pane owns — that is the next
section's, on the same connection: `opencodedb::session_usage_on` takes an open
connection precisely so identification pays for one open, not two. Until a
pane's session is named, `compute_usage_snapshot`'s opencode arm has no id to
key on and simply does not fire.

## Session identification (#722 slice C)

OpenCode has no `--session-id`. `--session` *continues* an existing session and
nothing pre-assigns one, so loomux cannot hand a pane its identity the way it
does claude's — it has to learn it afterwards. That makes the shape copilot's:
snapshot the store before the spawn, poll for what appeared, bind it.

**The project id cannot answer this, and that is not a detail.** OpenCode
derives it as `sha1("git-remote:" + host/path)` (`SOURCE`, `project.ts`), so
every worktree of one repo — which is every agent in a loomux group — resolves
to a single project row. What separates panes is the `session.directory`
column.

**A candidate is four things at once:** `parent_id IS NULL` (subagents are
`session` rows too, and binding a pane to its own subagent would make usage
and resume both answer about the wrong conversation while looking
healthy); in this pane's directory; absent from the pre-spawn baseline; and not
already bound to another pane in the group.

That last one is the difference from copilot, and it exists because the stores
differ. Copilot's is the machine's, and two panes racing in one directory is
the exotic case. A group's opencode store is written by **every pane in that
group**, and panes without their own worktree all run in the repo root — so "the newest new session in this
directory" naming *another pane's* session is the ordinary case here, not the
corner.

**Two candidates refuse rather than pick.** `docs/design/session-id-learning.md`
settled this exact class of contest already, and the asymmetry it settled it on
holds here unchanged: a refused match costs a pane that stays unidentified —
precisely the status quo of an opencode pane before this slice — while a wrong
one reports one agent's spend as another's and resumes a human into a
conversation that is not theirs, undetectably. Refusal is usually self-healing:
the watcher keeps polling, and when the other pane's watcher claims its
session, the count falls to one.

The residual is real and named rather than assumed away: two panes in the *same
directory*, spawned close enough together that neither's session existed when
the other's baseline was taken, both refuse and neither identifies. Panes are
spawned one at a time, seconds apart, so the ordinary case is that the earlier
pane's session is already in the later one's baseline — but when it does
happen, the timeout audits `contested` with a count, so the state is
diagnosable rather than a silent nothing.

**A baseline that cannot be read is not an empty baseline.** An empty one says
"the store held nothing", which makes everything in it a candidate; if the
truth was "the file could not be opened this instant", that hands this pane a
session that belongs to someone else. So a real degrade refuses to watch at
all and says so once in the audit log. A *missing* store is the opposite and
genuinely is empty — that is the first opencode pane in a group, whose file
opencode has not created yet.

**One watcher, not two.** The same session watcher serves copilot and opencode;
its baseline carries where to look, and the poll interval and deadline
come with it. OpenCode's deadline is ten minutes against copilot's ninety
seconds, and that is an honest gap rather than caution: loomux cannot verify
whether opencode writes the `session` row at TUI boot or at the first turn —
checking means running the real CLI, which constraint 3 forbids — and a
deadline chosen for "at boot" would leave every pane whose first turn was late
permanently unidentified, looking exactly like a CLI that was never installed.

### An id shape the validator rejected

`sanitize_session` rejected every opencode id. It admitted hex digits and
`-`: exactly a claude UUID. OpenCode mints `ses_` + 12 hex + 14 base62, so a
resume with an opencode session id failed as "invalid resume session id" with
nothing wrong with the id. It now admits ASCII alphanumerics plus `-` and
`_` — which still admits no separator, no `.`, no whitespace, no quote and no
shell metacharacter, so the `Path::join` and command-line interpolation
downstream keep every property they had.

### A store a killed process left behind

`opencodedb::open_readonly` is a plain read-only open with an `immutable=1`
**fallback**, and an immutable connection reads the main database file alone —
it never consults the WAL. A hard kill is exactly the state where that
distinction bites, because the main file holds what was last checkpointed and
the `-wal` holds everything committed since, which usually includes the pane's
own session row.

Measured on the artifacts a kill actually leaves, rather than assumed
(`an_opencode_store_left_by_a_killed_process_still_resolves_the_session`):

- With the whole set on disk — main file, dirty `-wal`, `-shm` — the session
  resolves. A read-only connection consults the WAL, which is the entire reason
  the primary open is not `immutable=1`.
- With the `-shm` swept (a reboot, a cleaner, a hand-copy that took the two
  files a human thinks of), it still resolves: SQLite rebuilds the wal-index
  given write access to the directory, and `SQLITE_OPEN_READ_ONLY` constrains
  the *database*, not its sidecars.
- The fallback's blindness is real all the same, and the test proves it on that
  same store instead of describing it: an `immutable=1` connection returns
  `Ok(None)` for the row living in the `-wal` while reading the checkpointed
  row beside it perfectly.

So the fallback loses crash-committed sessions **if** it engages, and nothing
on the resume path engages it on either artifact set. That is recorded rather
than fixed. The fix would be a `-wal`/`-shm` presence check before falling
back, and it belongs to whoever finds a reachable case: widening
`open_readonly` on a hypothetical trades a working degrade — a number for a
store that cannot be opened any other way — for a refusal, on no evidence.

One limit the test states about itself: the `-shm` it copies out from under a
live connection is coherent, where a real kill can leave a torn one. A torn
index forces SQLite's recovery path, which needs directory write access — the
case where the read-only open really could fail, and the one no test can
produce deterministically.

## The Sessions browser (#722 slice C2)

The sidebar lists resumable sessions from every CLI's own store, and opencode's
is a database rather than a directory of transcripts. Three decisions carry the
weight.

**It reads the human's GLOBAL store, not any group's.** A pane launched with
`OPENCODE_DB` set per group writes to `opencode_db_path(group)`, while a *solo*
pane — the only kind this sidebar can reopen — writes where an unadorned
`opencode` writes. Which file that is, is the vendor's own resolution ported
verbatim (`sessions::opencode_store_from`): `OPENCODE_DB` first (absolute as-is,
a bare name under the data directory), otherwise `<xdgData>/opencode/opencode.db`
with `xdgData` = `XDG_DATA_HOME` or `<home>/.local/share` — that fallback on
Windows too, which is why the observed path there is
`%USERPROFILE%\.local\share\opencode`. Only the default channel's file is read:
a listed row is worth showing only if the resume command beside it works, and
that command is a bare `opencode`, which reads exactly that file. Sessions in a
per-group store are deliberately absent: a bare `opencode` does not read that
file, so the resume command beside the row would not find the session.

**No index entry, and that is not an oversight.** `session-index.json` (#493)
exists to avoid re-reading the head of a transcript that has not changed. There
is no such cost here — one indexed `SELECT` returns every column, for every
session, at once — and reusing the index would be actively wrong-shaped: it is
keyed by file path and validated by `(mtime, len)`, so all N sessions would
collide on one key and invalidate together whenever any one of them was
written. The `LIST_LIMIT` cut is pushed into the SQL instead, and the merge is
a re-sort of the whole list rather than an append, so the limit keeps meaning
"the newest N sessions on this machine" rather than N per source.

**The frontend widened in the same change, because a row is not typed on the
wire.** `SessionInfo.source` is a plain string over IPC: the backend's set and
the frontend's `"claude" | "copilot"` union were never checked against each
other, so a third scanner shipping alone would have been silently mis-handled,
not rejected — an opencode session named `copilot · …` in the pane title, and
resumed with `claude --resume ses_…`. What moved with it: the reconciler's
`Cli`, `Pane.agentCli` (now `panerestore::sessionCliFromCommand`, so the set is
spelled once), and `agentResumeCommand`/`agentFreshCommand`, which have to know
that opencode names a session with `--session` and has no flag that
pre-assigns one — so its "start fresh with the same identity" arm keeps no
identity, because there is none to keep.

`panerestore`'s `SoloCli` deliberately did **not** move. It is bound to
`CliCaps::mcp_argv_seam`, not to what loomux can scan: opencode has no argv MCP
seam, a solo opencode pane is delivery-only from birth, and its recorded
command carries no identity flags for `stripSoloMcpFlags` to excise. That type
widens when the seam arrives, not when the sidebar learns to list the CLI.

## Model, variant and context (#993 S2c)

The per-pane context reader reads two more things out of the same store, on one
read-only connection: the session row's `model` column and the newest assistant
message's tokens. What `docs/design/pane-model-state.md` does with them is
recorded there (its S2c section); this section records what the store holds.

The plan named `packages/opencode/src/session/index.ts` as the second file to
check. There is no such file at the pin. `session/message-v2.ts` imports every
message type from `@opencode-ai/core/v1/session`, and the shapes below are read
from the files that define them.

**Observation 1 — `session.model` is JSON `{id, providerID, variant}`.**
`SOURCE` `packages/core/src/session/sql.ts`: the column is
`text({ mode: "json" })` typed `{ id: string; providerID: string; variant?:
string }`. The schema's `SessionModel` (`packages/schema/src/v1/session.ts`)
declares the same three fields. `SessionPrompt` (`packages/opencode/src/session/
prompt.ts`) calls `setAgentModel` whenever a prompt's agent, provider, model or
variant differs from the stored one. So the column holds the pane's **current**
model and variant, not the ones the session was created with. It writes
`variant ?? "default"`, and reads `"default"` back as no variant in the same
comparison, so loomux reads `"default"` as no effort level.

**Observation 2 — an assistant `message.data` carries `tokens{input, output,
reasoning, cache{read, write}}`.** `SOURCE` `packages/schema/src/v1/session.ts`,
`Assistant`: `tokens: { total?, input, output, reasoning, cache: { read, write }
}`, beside `modelID`, `providerID`, `variant?`, `summary?` and `finish?`.
`message.data` is `Omit<SessionV1.Info, "id" | "sessionID">` (`sql.ts`), so
`role` is in the document. Three more facts from the pin decide how the reader
takes a figure out of it:

- **`input` excludes the cache.** `Session.getUsage` (`packages/opencode/src/
  session/session.ts`) stores `input` as the provider's input count minus both
  cache counts. `input + cache.read + cache.write` is therefore what the call
  sent, which the same function names `contextTokens`.
- **A message is written with zeros and overwritten per step.** `prompt.ts`
  inserts each assistant message with every counter at `0`, and each
  `step-finish` in `session/processor.ts` replaces the counters with that step's
  usage. A finished message holds its last model call's figures, and an
  in-flight one holds zeros.
- **A compaction writes an assistant message of its own.** It has `summary:
  true` and `mode: "compaction"` (`session/compaction.ts`), and its call read the
  whole pre-compact history. opencode's own overflow check takes the newest
  finished assistant message (`MessageV2.latest`, `session/message-v2.ts`) and,
  when that is a summary, makes no judgement at all (`lastFinished.summary !==
  true`, `prompt.ts`). It never falls back to an older message.

**What the store does not hold: a context window.** The window is
`model.limit.context` in opencode's provider catalog (`session/overflow.ts`
reads it). It is never written to the store, the configuration docs say nothing
about it, and the one interface that returns it (`/config/providers`) needs an
`opencode serve` loomux does not run.

**The model spelling.** loomux joins the JSON as `providerID/id`, which is the
`provider/model` form `opencode models` prints and `--model` takes. That is the
spelling the launcher declared, so the two compare equal. A plain-string column
is kept verbatim. The usage reader (`session_usage_on`) uses the same decoder,
so its `model` is an id rather than the column's JSON text.

## Deliberately not done

- **Solo-pane full channel membership** (#288). Not a gap: a solo launch
  appends flags to a command line the human owns and cannot set environment,
  and opencode has no MCP flag. Recorded as a decision in
  `docs/design/cross-workspace-channel.md`'s matrix.
- **Driving `opencode serve` over HTTP** instead of a PTY+TUI pane. A different
  integration architecture from every other CLI; loomux is a terminal
  multiplexer and panes are the product.
- **A compact-nudge banner.** `auto_compact_banner_substrings` and its copilot
  counterpart are *observations of a live pane*, and constraint 3 forbids an
  agent spawning one to collect them. opencode gets an empty slice honestly,
  like gemini, rather than a guessed literal that would silently match nothing.

## Still for the human (live only)

1. **Zen entitlement.** The model id is settled — `opencode/deepseek-v4-flash-free`
   (`DOCS` Zen page format + the catalog opencode itself consumes) — but
   whether the account can call it needs a real run.
2. **One manual native-Windows pane spawn**: boot dialogs, delivery
   paste/submit, how the permission footer renders against the question-guard
   heuristics, `--auto` in-pane, loomux MCP tools visible, resume round-trip.
   The vendor recommends WSL over native Windows, so this is also where that
   risk is settled.
3. Whether the TUI statusline shows tokens/cost — display-only; usage does not
   depend on it, since the store carries per-session cost and token counters.
