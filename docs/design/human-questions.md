# Human questions — asking without blocking

*#946. This note covers slice Q1: the registry, its MCP tools, and the trusted
answer surface — plus, from #1091, the shape of the ask itself (slice A), the
demo half of the same human-attention surface (slice B), the NEEDS-YOU panel and
its board deep-link (slices C and G, the Q2 surface), and the derived attention
reason and opt-in toast (slice D). The
chat bridge (#947 / T1) sits on top of what is described here and extends
this note as it lands.*

## The problem

A question an agent asks the human is, mechanically, a modal dialog in
its own CLI. While that dialog is on screen the pane cannot take **any**
delivery — loomux already knows this and correctly withholds pastes
(`HeldReason::InteractiveQuestion`, the "held: question pending" badge) — so
every notice addressed to that pane queues behind it, eight
deep, and then starts being refused.

The consequence is not "the agent waits". It is that **machine progress
stops on human absence**: one clarifying question asked while nobody was at the
keyboard holds everything addressed to that pane until someone returns.

So the requirement is narrow and absolute: *an agent must never enter a
state where human absence stops machine progress.*

## The shape, and the one that was rejected

**The pending question is engine state. Any presenter is a client of it.**

`questions.json` lives in the group directory beside `tasks.json` and
`state.json`. `ask_human` appends to it and returns an id immediately;
`answer_question` settles a row and delivers a notice; nothing anywhere waits.

The pending record is deliberately not an agent session: an agent pane is an LLM
session, and it compacts, it wedges, it dies. Nothing in the registry references
the webview, so the record outlives any presenter.

## The trust boundary

**Every agent may ASK. No agent may ever ANSWER.**

An answer settles a question the *human* was asked and releases the work waiting
on it. An agent that could produce one would be answering its own gate — the
same self-served-gate shape CLAUDE.md constraint 9 refuses for install and
security prompts — and the feature would be theatre rather than a mechanism.

Three layers hold it, and none of them is a convention a caller can opt out of:

1. **No answer tool exists.** `mcp.rs`'s `call_tool` is a closed match on tool
   names, and no arm of it reaches `OrchRegistry::answer_question`. An agent
   cannot call what has no name.
2. **The source is a property of the entry point, never an argument.**
   `AnswerSource` is a closed enum whose variants are trusted surfaces, and
   `orch_question_answer` hard-codes `AnswerSource::Webview` rather than
   accepting a `source` string. "Answer as someone else" has no spelling, so
   there is nothing to validate and nothing to forge.
3. **Provenance is durable.** Every settle and every refusal is audited with its
   source tag, so who answered — and what was turned away — is reconstructable
   from the log.

Two tests keep this true as the code grows, and each carries a deliberate
guard against proving nothing:

- `no_agent_token_can_answer_a_question_through_the_mcp_surface` drives every
  tool both roles are offered, plus the names a future slice might plausibly
  give an answer tool, and asserts the question still carries no answer. It
  ends with a **positive control**: an answer entered through the trusted path,
  asserted to land. Without it the sweep would pass for two indistinguishable
  reasons — the boundary held, or nothing was ever observable — and would keep
  passing even if the status field stopped being written.
- `the_mcp_surface_has_no_path_to_the_answer_entry_point` scans the source: no
  call to the entry point and no mention of `AnswerSource` in `mcp.rs`, the
  type confined to its two homes, and — the part that pins the boundary rather
  than the filing — **the closed set of `AnswerSource` variants**, read off the
  declaration itself. `AnswerSource::Agent` added inside `humanq.rs` is
  invisible to a "where may it be named" check and would hand an agent the
  power this whole section exists to withhold; the set assertion is what
  catches it.

**Adding an answering surface** (the #947 chat bridge is the planned one): add
an `AnswerSource` variant and a trusted entry point that supplies it. Never a
`source` parameter, and never an MCP tool.

The one settle an agent *can* perform is `withdraw_question`, and it is
deliberately the settle that produces no answer: an agent taking back its
own overtaken question is not the same power as deciding it.

## Public contracts this ships

### `questions.json`

An array of question records in the group dir. Every field past the required
core carries `#[serde(default)]`, so a file written by an older build loads.

| field | notes |
| --- | --- |
| `id` | `q-1`, `q-2`, … |
| `asker` | agent id that asked |
| `text`, `options`, `task`, `urgency` | as asked; `options` omitted when empty |
| `select` | `single` (default) \| `multi` — how many options may be picked (#1091) |
| `allow_free_text` | bool, **default `true`** — may the human type their own answer (#1091) |
| `status` | `pending` \| `answered` \| `withdrawn` \| `dismissed` (#2137) |
| `created_ms` | |
| `answer`, `settled_by`, `settled_ms` | present once settled |
| `reason` | the human's optional one-line dismissal reason; present only on a `dismissed` row (#2137) |

**`urgency` is carried and rendered, but does not key either the attention item
or the toast.** The NEEDS-YOU panel (slice C) reads it to flag a question's own
card with a red "urgent" tag; the derived `question` attention reason (slice D)
and the opt-in toast do not branch on it at all — every pending question raises
the same non-urgent amber `question` chip regardless of `urgency`, the same
posture `gate` already has. It is in the schema from the first slice because the
persisted shape is a contract, and adding a field later means migrating files
that are already holding questions a human has not answered.

**Ids are legible, not opaque.** `q-{highest + 1}`, read off the file exactly as
`upsert_task` mints `t-N`. Constraint 2 (no getrandom-based crates) is satisfied
either way — no crate is involved — and unpredictability buys nothing here: the
id is never a capability, since the only surfaces that can act on it are trusted
ones, and it *is* quoted in a board note, in the answer notice and (from #947) in
a chat message, where legibility is load-bearing. Ids are never reused: retention
only ever drops rows below the high-water mark that produced them.

**Reads are loud about a bad file.** `OrchRegistry::questions` treats an absent
file as empty and *every other failure as an error* — deliberately unlike
`tasks()`, which collapses all of them to an empty board. Every mutation is a
read-modify-write of the whole file, so a read that answered "no questions" for a
file it merely failed to parse would let the very next `ask_human` overwrite it,
destroying pending questions a human has not answered. That is the one loss this
registry exists to prevent. (`orch_questions_list`, which only reads, still shows
an empty list — it has no error channel and its caller renders a list.)

**Retention.** Settled rows are capped in the file at `SETTLED_RETAINED`, oldest
out first; the audit log keeps all of them regardless. Pending rows are *never*
pruned at any count — `PENDING_MAX` bounds them by refusing new asks instead,
loudly, because reaching it means questions are being asked faster than any human
could answer.

### The ask shape (#1091 slice A)

What the human is *offered*, as opposed to what they are asked. Three additive
pieces, mirroring the affordance a CLI's own question dialog has and this one
did not:

| piece | shape | default |
| --- | --- | --- |
| option items | `"ship it"` **or** `{"label": "ship it", "description": "one review, bigger diff"}` | — |
| `select` | `single` \| `multi` | `single` |
| `allow_free_text` | bool | **`true`** |

`OptionSpec` is an untagged enum (`Plain` \| `Detailed`), and **a
description-less option is normalized back to `Plain` before it is stored**,
whichever form it arrived in. Both halves earn their place: untagged is what
makes a Q1-era file — where every option was a bare string — parse with no
migration; normalizing on the way in is what stops a richer build silently
restyling every file it touches, so the object form appears on disk exactly
where a description was actually given.

**`allow_free_text` defaults to `true`, and that is the load-bearing default.**
The options are the alternatives the *agent* thought of; the answer
worth having is often the one it did not list, so denying the free-text box is
an explicit opt-out rather than something an ask can fall into. Two
consequences follow, and both are deliberate: a Q1 row with no such field reads
as `true` (free text was the only answer surface those rows were ever written
for), and `AskRequest::default` is hand-written rather than derived, because
`bool`'s derived `false` is precisely the value this field must never acquire
by accident.

**`select` and `allow_free_text` describe a list of options, so an ask that
gives either without one is refused** rather than absorbed. Each says the
agent believed it was shaping a choice the human would be offered;
storing them silently would leave that belief uncorrected, and — for
`allow_free_text: false` with no options — would register a question with
nothing at all to answer it with. For the same reason `select` is parsed with
`Urgency::parse`'s posture: an unrecognized value is an error, never a
defaulted `single`, because an agent that wrote `"multiple"` meant the
human to be able to pick several.

Bounds follow `validate_ask`'s existing refuse-never-truncate rule:
`OPTIONS_MAX` 8 unchanged, label `OPTION_TEXT_MAX` 200 unchanged, description
`OPTION_DESC_MAX` 500 (wider, because the description is where the trade-off
goes while the label stays short enough for a button). A truncated description
would cut exactly the part that decides the answer.

**Downgrade is not promised, and the asymmetry is the point.** An old build
reading a new file that carries an object option fails its parse *loudly* — the
posture the "reads are loud about a bad file" rule above argues for — rather
than dropping the row. Losing a pending question a human has not answered is
the one failure this registry exists to prevent, so a refusal a human can see
beats a silent read that a subsequent write would make permanent.

**A description is agent-authored text on its way to a trusted surface.** Up to
8 × 500 characters, written by an agent, persisted, and rendered by the
NEEDS-YOU panel — which is loomux's own webview. It is stored, never executed,
and bounded on both axes, so the registry's job is done; the obligation lands on
the renderer, and it is the same one every other agent-authored string in this
app carries: **labels and descriptions are set as text nodes, never as
`innerHTML`.** Stated here rather than left implicit because this slice is the
first to route agent text onto that surface, and the panel that renders it is
written in a different slice.

Both `select` and `allow_free_text` serialize **unconditionally**, following
`urgency` and `status` rather than `options` and `task`: the
`skip_serializing_if` fields are the ones that can be genuinely absent, while
these two always carry a value that decides how the row may be answered. A
pending question is a record a human may read straight out of the file, so it
says what it means instead of requiring the reader to know the defaults.

The answer stays **one string**. A surface composes it from the selection and
the free text; nothing structured is persisted beside it, because the consumer
is an LLM reading a pane notice, and labels quoted verbatim are unambiguous
there while a `selected: string[]` would be permanent schema for a fidelity the
notice and the audit line already carry.

### MCP tools

| tool | tier |
| --- | --- |
| `ask_human(text, options?, select?, allow_free_text?, task?, urgency?)` | a pane with Orrerix tools |
| `withdraw_question(id)` | the asker only |
| `list_questions()` | shared read |

The tools are on a pane's Orrerix tools surface (`docs/design/solo-tools.md`).
Withdrawing settles a row, and a row is its raiser's: a pane may withdraw only
the questions it asked (`owns_question`), and another pane's row is refused with
the owner named. The reads are shared on purpose — a pane that can see a
question it depends on is already outstanding is the opposite of a leak, and it
stops the same question being raised twice. The surface is gated twice: the
listing is cosmetic, and `call_tool`'s check is the gate.

### Tauri commands

`orch_questions_list(group_id)` (orch-read), `orch_question_answer(group_id,
id, answer)` (orch-control) and `orch_question_dismiss(group_id, id, reason?)`
(orch-control, #2137). All three parse `group_id` at the boundary through
`command_group`, like every sibling command.

`orch_questions_list` returns the **whole file**, deliberately not the capped
`list_questions` projection: that cap buys an agent context economy, and this
command's list-typed return has nowhere to carry the omitted count that keeps
the cap honest. Retention already bounds the file, so uncapped is a bounded
answer here.
Membership is enforced by *which file was read*: each group's questions live in
its own group dir, so another group's id is simply absent, and the refusal is the
same one an id that never existed gets.

### #2137 — the human dismisses a question

`orch_question_dismiss(group_id, id, reason?)` (orch-control) is a third
trusted entry point beside the two above. It settles a pending question as
`dismissed`, with an optional reason of at most 500 characters, and tells the
asker.

**Why a fourth status rather than an answer with empty text.** The three
settled states are three different facts about whether a decision was ever
obtained, and every reader of a settled question needs to tell them apart:
*answered* = the human decided and the asker acts on it; *withdrawn* =
the asker took it back before the human reached it; *dismissed* = the human
says it no longer matters, so nobody decided anything and the hold is
released. Folding a dismissal into `answered` with a blank `answer` would give
the asker a decision-shaped row with no decision in it, which is the one
misreading this whole feature has to prevent. `answer` therefore stays `None`
on a dismissed row and the reason lives in its own `reason` field — two facts,
two slots, and neither readable as the other.

**`DismissSource` is its own closed enum, not an `AnswerSource` variant.** Both
are entry-point-supplied closed sets, never caller-supplied strings, and
neither has an agent-shaped variant — the trust boundary at the top of this
note applies to dismissal unchanged, with its own behavioural sweep
(`no_agent_token_can_answer_a_question_through_the_mcp_surface` asserts the
row is not `Dismissed` either) and its own source scan
(`the_mcp_surface_has_no_path_to_the_dismiss_entry_point`). What they do not
share is the LIST. Answering is a strictly greater power: an answer is a
decision the asker then acts on, a dismissal decides nothing and only releases
a hold. One list behind both would mean a surface added for one — #947's chat
bridge is the planned answering surface — silently acquired the other. Which
surfaces may decide, and which may merely clear, is a decision worth making
twice.

Both variants happen to `tag()` as `"webview"`, and that is deliberate rather
than an oversight: `settled_by` answers *which surface settled this*, and it
was the same surface. *What it did* is `status`, which already tells a
dismissal from an answer, and spelling the distinction into the tag as well
would give two fields one job.

**An agent still cannot dismiss.** The verb an agent has for its own stale
question is `withdraw_question`, which settles the row visibly as `withdrawn`.
"The human says this no longer matters" is not something an agent may say on
the human's behalf — the same no-self-served-gate line the answer boundary
draws.

### The dismissal notice

```
[orrerix] question q-N dismissed by the human (via <source>) — NOT AN ANSWER:
nothing was decided, and the hold this question was placing on the work is
released. Un-block the task it cited and carry on; re-ask only if you still
need the decision. — reason: <reason>
```

(one line on the wire; wrapped here to fit the page).

**The fixed clause precedes the reason, and that ordering is the point.** The
asker's one dangerous misreading is to treat this as an answer, so the
words that rule it out are loomux-built and sit ahead of the payload, where no
cap on the line can reach them. A long reason loses its own tail instead of the
sentence that gives it its meaning — the same rule the answer notice follows
for its attribution.

**Two bounds, and only the inner one bites.** The reason is cut to
`DISMISS_REASON_MAX` (500) where it is sanitized, before composition; the
900-character `DISMISS_NOTICE_CAP` on the finished line is an outer backstop
that today cuts nothing, exactly as `ANSWER_NOTICE_CAP` (2400) sits outside
`ANSWER_TEXT_MAX` (2000). That it cannot bite is a *residual*, so it is pinned
as one — the test asserts the arithmetic that keeps it unreachable, and growing
the clause past that slack reddens a test rather than silently promoting the
outer cap to the limiter. The first draft of this feature asserted the notice
was exactly 900 characters long and went red at 757 on all three platforms
(run 33821135371); the number was a fact about the inner bound, not the outer
one, and the distinction is why both are written down here. The reason is untrusted text
entering an `[orrerix]` line and goes through `sanitize_gh_text` like every
other notice field; with no reason the trailing clause is omitted entirely,
because `— reason:` with nothing after it reads like a truncation the
asker has no way to distinguish from one.

**It is delivered whether or not there is a reason**, which is where this
differs from a note-less needs-you resolve (which deliberately delivers
nothing). A pending question is *holding work*: the asker marked a task
`blocked` citing `q-N` and is waiting for the row to settle, so a silent
dismissal would leave that task blocked on a question that no longer exists.
A delivery failure never fails the dismissal — the row is settled durably and
a cold asker finds it through `list_questions`.

**Nothing here touches the board.** The notice asks the asker to
un-block the task; it does not do it. Which row moves, and whether the
question is worth re-asking, stay the asker's calls, exactly as they
are for an answer.

### Who can read the reason — and why that differs from an item's

`reason` travels on the `list_questions` wire, which is a **shared read every
pane may call**. The needs-you registry does the opposite with the
equivalent field: `needsyou::project_list` withholds `resolution` and exposes
only `had_resolution: bool`, arguing that "a note the human typed to the
raiser is not thereby addressed to every other agent". Since
#2137 gives both registries a human-authored close-out, the two now handle the
same kind of text oppositely, and that is worth stating rather than leaving for
a reader to notice.

**It follows from the projections, not from a judgement about dismissal
reasons.** The item registry has a *projection type* — `AgentItem` — built for
exactly this withholding, so a field must be opted IN to reach an agent. The
question registry has none: `question_list` returns stored `Question` rows
whole, so `text`, `options` and `answer` are already visible to every pane and `reason`
is visible for the same reason they are. That asymmetry predates this change
(Q1 vs #1151) and #2137 inherits it.

**Which leaves a genuine question this note does not close**: a dismissal
reason is precisely the thing argued above to be *not a decision*, which is the
property the item side's withholding rests on. So the inherited answer is
defensible but not obviously right, and it is recorded here as inherited rather
than dressed up as chosen. Narrowing it later means giving this registry an
`AgentQuestion` projection — a change to a public wire contract, and the reason
it was not done inside a slice about a Dismiss button.

### The answer notice

`[orrerix] answer to q-N (via <source>): <answer>`, delivered to the asker's pane through the ordinary
delivery path (`deliver_question_notice`) — the same queue every other `[orrerix]`
notice uses, so the human sees it in the pane verbatim.

The answer is untrusted text entering an `[orrerix]` line. The human is trusted;
the pane still cannot tell one line from another, so an embedded newline would
forge a second line that reads as its own legitimate notice. It goes through
`sanitize_gh_text` like every other notice field, and the id and source tag —
which loomux builds — are emitted before it so the cap trims the answer's tail
rather than the attribution.

**A delivery failure never fails the answer.** No live asker, a full pane
queue, a restart mid-answer: the question is settled durably either way, and a
cold asker finds it through `list_questions`. That the registry is the
record and the notice only a notification is the whole design in one sentence.

### Audit actions

`question-open`, `question-answer`, `question-withdraw`, `question-reject`. The
reject line carries the reason (`unknown-question`, `already-settled`,
`invalid-answer`) and the source, which is what makes a probe visible rather
than merely refused.

## #1091: one human-attention surface, questions plus demos

#1091 folds a second kind of "needs the human" item — a **demo item** — into
the same NEEDS-YOU panel this registry feeds, per the human's demo-tracking
scope addition on the issue. A demo item is deliberately **not** a second
registry: it is a projection of the existing task board, in a demo-gated
status (`prototype` or `human-testing`). The record stays `tasks.json`; this
registry's `questions.json` is untouched by it. See #582/#958's `Task`
doc-comments for the rest of the board's own contract — this section covers
only what #1091 slice B adds to it.

> **Superseded as of #1151, and this section is kept because the reasoning
> below is still the board's.** A demo item is no longer a projection: it is a
> first-class row in a second registry, `needs-you.json`, described in
> [needs-you-items.md](needs-you-items.md). What follows about `Task.demo_path`,
> the demo-gated statuses and the board deep-link is unchanged and is what that
> registry's items *link to* — the item owns who asked, when, and open/resolved,
> while the task keeps owning `demo_path`, `pr`, `assignee` and its status.

### Items vs. questions — two registries, one panel

The panel is **one surface over two registries**, and folding them together was
rejected on purpose. `questions.json` is a shipped public contract with the trust
boundary this note spends three layers arguing for; *answering* a question
settles a decision the human was asked and releases the work waiting on it, while
*resolving* a needs-you item says only "I have looked". Entangling the two would
widen exactly the surface #946 kept narrow, and would migrate a live file holding
decisions nobody has made yet.

So `question` is deliberately **not** a needs-you `kind`, and the shapes stay
distinguishable where it matters:

| | question (`humanq`) | needs-you item (`needsyou`) |
| --- | --- | --- |
| the ask | decide this | look at this / tell us what you think |
| settling it | `answer_question` — releases held work | `resolve_needs_you` — acknowledges only |
| trusted source | closed `AnswerSource` | closed `ResolveSource` — same shape, same reason |
| agent may settle its own? | no; may `withdraw_question` | no; may `withdraw_attention` |
| terminal states | `answered` \| `withdrawn` (the decision was, or was not, obtained) | `resolved`, with `resolved_by` carrying which of three ways |
| what an agent reads of a settled row | the human's **verbatim answer** | `had_resolution` — that a note exists, **not the note** |

**That last row is a deliberate divergence, not an oversight** (#1151). The two
payloads are different speech acts, and the rule is not "items are more secret
than questions":

> **Text written *to* an agent reaches it. Text written *about* the human's own
> queue is not broadcast.**

An answer *exists to be read by an agent* — the agent asked "A or B?", work is
held pending the reply, and the answer is instructions addressed to the asker.
Withholding it would break the feature, which is why `list_questions` returns it
in full. A resolution note is the human annotating their own attention queue as
they clear it: the item resolves perfectly well without one, and nothing
downstream changes either way.

The note is not hidden from the agent it was plausibly written for —
`needsyou::resolve_notice` delivers it, sanitized, into the **raiser's own
pane**. What the projection declines to do is put it on a *shared* read that
every pane may call. And the reversal is asymmetric: narrow → wide is an
additive field, while wide → narrow breaks a shipped contract and cannot unring
the bell for notes already read. `had_resolution` keeps the failure mode that
would actually matter off the table, since an agent can tell that words exist and
ask rather than invent.

The mechanism is `needsyou::AgentItem`, an enumerated projection built
field-by-field with no spread and no derive, so a field added to `needsyou::Item`
cannot reach an agent surface merely by existing. See the "what an agent reads"
section of [needs-you-items.md](needs-you-items.md).

What they share is `Urgency` — imported from here rather than re-declared, so the
panel's one urgency-pinned sort is a single comparison rather than a mapping
table — and the `needs-you-cleared` watermark, which hides **settled rows of both
kinds** and touches neither file.

### `Task.demo_path` (slice B)

One additive, optional field: `demo_path: Option<String>` — the worktree path
where a demo of that task lives, e.g. `C:/Projects/loomux-worktrees/feat/x`.
Same `#[serde(default, skip_serializing_if = "Option::is_none")]` contract as
`parent`/`kind` (#958) — **not** every optional `Task` field: `pr`/`pr_base`/
`assignee`/`session`/`issue` carry only `#[serde(default)]` and write an
explicit `null` when absent, while `parent`/`kind`/`demo_path` omit the key
entirely. Either way a pre-#1091 `tasks.json` loads with the key simply
absent, and a board that never sets `demo_path` rewrites without gaining the
key (pinned the same way #958 pins it for `parent`/`kind`: a rewrite of an
untouched board must not gain the key).

**Explicit beats inferred.** The alternative — deriving a demo location from
the assignee pane's `cwd` — was rejected: an agent
preparing a demo often does so from an integration-branch worktree that no
single pane's `cwd` names, and inferring would need a new read command plus
its own ACL and perf-manifest entry to serve a worse answer than the
agent just recording the path it knows. `demo_path` is DISPLAY METADATA
ONLY, the same posture as `pr_base` (#581): nothing gates on it, and a stale or
wrong value misleads a human rather than opening anything.

Set through the same two surfaces every other task field goes through — no new
tool, no new command:

- **MCP** `upsert_task(..., demo_path?)` — the agent's write path,
  same untouched/empty-clears rule as `pr`/`pr_base` (omit to leave it,
  `""` to clear).
- **Tauri** `orch_upsert_task(..., demo_path?)` — the human board's own edit
  path, additive like the `parent`/`kind` args #958 added before it.

Deliberately **not** added to `TaskSummary` — the compact row `list_tasks`
returns (#245's size constraint: that row stays minimal by construction, and
slice B's plan never asked to widen it). A caller that needs
`demo_path` reads the full record: `get_task` (MCP) or `orch_tasks` (the human
board's own Tauri read, which carries `demo_path` on every row) — so the panel
this field exists for (slice C) needed no new read surface either. That read
stopped being whole `Task`s in #1317, which split the note BODIES out of it;
`demo_path` was never one of the fields deferred, so this is unaffected.

**What slice B did not build, at the time it landed.** No UI rendered
`demo_path` — a recorded path was visible only in `tasks.json`, in the audit
log, and to an MCP caller of `get_task` (never `list_tasks`, which deliberately
omits it, above). That gap closed with the NEEDS-YOU panel's DEMOS section
(slice C) and the task-board marker + deep-link (slice G) — both shipped; see
the slice C/D/G section below.

### Slices C, D, G: the NEEDS-YOU panel, the derived attention reason, and the board deep-link

The human's half Q1 left open (above) is now shipped, in three pieces that stay
disjoint on purpose (plan-783's D-vs-H conflict-avoidance note): a presenter
(C), a badge (D), and a board-side pointer at both (G). None of them adds a
Tauri command, a registry, or a second copy of a status set — each is wiring
over what Q1/slice B already persisted.

**Slice C — the panel.** A new `decisions` `EmbedKind` on agent panes
(`Alt+Q`), built the same way every other embed is: an overlay/flex-slot pane
feature, never a PTY resize (constraint 1). It reads `orch_questions_list` and
`orch_tasks` and writes through the commands that already existed —
`orch_question_answer` for a decision and `orch_upsert_task` for a demo's
feedback (the same call the task board's own buttons make) — so the panel and
the board can never disagree about either record. Two projections, `decisions.ts`'s pure core: pending questions
(unanswered) plus a faded settled tail capped at `SETTLED_SHOWN` (10, mirroring
`LIST_SETTLED_CAP`), and demo-gated board rows (`prototype`/`human-testing`),
each carrying whichever `demo_path`/`pr` the board holds. Answering composes the
chosen option labels (verbatim) and any free text into the one string
`answer_question` accepts — no structured `selected[]`, per the "answer stays
one string" rule above.

The panel-to-board direction (a question's card links to the `task` it cites)
and the board-to-panel direction slice G adds both ride one generic mechanism,
`paneembeds.ts`'s `requestEmbedFocus(kind, target)` over `embedfocus.ts`'s
`PendingEmbedFocus`: it parks a target id — one slot per embed kind, replacing
any undrained request for that kind rather than queueing — and lazily
constructs/opens the named embed, which drains the request (`take`, once) on
its own next render, since every embed is lazily constructed and renders from
an async refresh, so the target row may not exist yet at request time. Built
once in slice C because both directions need it and it is intra-pane wiring,
not a new command — see `src/embedfocus.ts` and `docs/design/embedded-panels.md`
for the surrounding embed-engine contract it rides.

**Slice D — the derived attention reason.** The 3-second attention scan gains a
`question` reason: any agent with a pending question it asked (`q.asker`,
counted from `questions.json`) gets a non-urgent amber chip, "N pending
question(s)" — ranked below `blocked`/`stranded`/`waiting`/`report` and above
`gate` in the scan's priority order, and re-derived every tick rather than
latched, so it clears the instant the last pending row is answered or
withdrawn. It rides the existing per-group opt-in desktop-toast path
for free — that path already fires for every
reason **except** `gate`, so a fresh question toasts exactly like a
blocked/report event once a group opts in, while a task merely reaching a merge
or demo gate (too common to alert on — every PR does it) still does not. See
the `urgency` correction above: this reason and its toast do not read
`urgency` at all.

**Slice G — the board marker + deep-link.** `taskboard.ts` derives, never
stores, two signals per row: **decision-blocked** — a pending question whose
`task` names this row (`blockedTaskMap`, built once per board render from the
pending-questions list) — and **demo-gated** — `isDemoGated`, the same status
set (`prototype`/`human-testing`) the panel's own DEMOS tier uses, moved here
from `decisions.ts` and re-exported so neither module holds its own copy.
`boardMarker` projects at most one chip per row: decision wins when a row is
somehow both, because it is the more specific, more blocking ask. The chip
routes through the same focus hook slice C built, opening the NEEDS-YOU panel
at the citing question (a decision chip) or at the row's own card (a demo
chip).
