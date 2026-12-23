# Design: prompt-cache age — the pane chip and compacting before idle

Status: implemented (issue #3407). Extended by #3831: the chip on every agent pane,
see [Which panes wear the chip](#which-panes-wear-the-chip-3831), and the TTL read off
a session's own cache writes, see [Detecting the TTL](#detecting-the-ttl).

## Problem

A provider's prompt cache is keyed on the conversation prefix and expires a fixed
time after the last request that read or wrote it. A wake after it has expired
re-reads the whole context at the uncached price. For a long-lived agent
session that is the whole session: ≈1.3 M cache-read tokens a wake while the cache is warm,
and the same prefix written back at the cache-WRITE rate when it is not. Nobody
could see how long a pane had been quiet compared with that TTL. The human could
not tell whether a compact would be cheap now or wasted later.

## What the chip claims, and what it cannot

**The cache is not observable.** No CLI, transcript or API response tells orrerix
that a prefix is still cached. Two things are observable:

1. **When the pane last made a model request** — the moment its usage counters
   moved (below).
2. **The provider's documented lifetime rule.** Anthropic: "By default, the cache
   has a 5-minute lifetime", measured "from the start of the request that writes
   or reads the cache entry, not from the end of its response", refreshed on each
   use, with a paid 1-hour option. OpenAI: a prefix "remains eligible for reuse for
   30 minutes after its most recent write or reuse" on GPT-5.6 and later, and
   "typically remain[s] active for around 5 to 10 minutes of inactivity" on earlier
   models. Both were checked 2026-09-23.

`hot` / `cooling` / `cold` is an **inference** from those two facts, and every
surface says "inferred, not observed".

**The inference errs toward hot, and the error has a known size.** The provider
starts its clock when a request STARTS. orrerix sees the request when its counters
land, which is at the END of the response, rounded up to the next usage tick. So
the observed age is younger than the real one by the length of the last response
plus at most one tick. The cooling band below is sized to cover ordinary
responses. It does not cover the extreme case the Anthropic docs name: a
four-minute stream against a five-minute TTL. That case is a stated residual.

## Why it is derived from the usage sampler, never a new poll

`compute_group_usage` already refreshes every live agent's cumulative counters on
the polled publisher's strip tier (`docs/design/polled-views.md`), about once a
second. "The counters moved since the last reading" is the same thing as "a request
landed since the last reading". So `cacheage::fold_activity` runs inside the merge
the collector already performs (`merge_usage_entry`), on the reading the tick
already made. There is no second transcript read, no new clock and no new thread.

It reads the **four counters every usage source already fills**, never a per-vendor
timestamp field. That keeps it CLI-agnostic (CLAUDE.md constraint 8): a claude
transcript, a codex rollout, pi's session file and a structured pane's stream all
produce it the same way. The price is that a source carrying no tokens produces no
activity. Today that is a statusline-only row (copilot), and that CLI has no TTL
anyway.

The fold's rules, each pinned in `crates/loomux-engine/src/cacheage.rs`:

- **Growth is judged on the total.** A reading that moves tokens between buckets at
  an equal total, or a lower reading from a different source replacing the row, is
  not a request.
- **A wake is growth after at least `WAKE_GAP_MS` (1 min) of quiet**, and it records
  the delta. Growth inside the gap is the same turn continuing: the clock advances
  and the recorded wake stands.
- **A first sighting is never folded.** A row that arrives already carrying tokens
  has a cumulative total, not a request. Charging that total to one wake would
  report a session's whole history as its last wake, so its activity stays unknown
  until its counters next move.
- **Growth is measured from the last token-bearing reading of the same source**
  (`Activity.baseline`), never from whatever the row held last. The usage merge
  lets a zero-token statusline read that carries a dollar figure replace a
  transcript row (the residual stated at `merge_usage_entry`). Differencing the
  next transcript read against those zeros would report the whole session as one
  wake and snap the chip to `hot`. So a zero-token reading never becomes the
  baseline, and a token-bearing reading from a *different* source re-baselines:
  the two sources count different things, so the reading records no wake and
  does not move the clock. A new agent's first rows (`none`, or a `$0.00`
  statusline on a subscription plan) carry no tokens, so its first real request
  still folds from zero.

The result persists with the row, as its `activity` object, in the usage
store ([usage-store.md](usage-store.md)). The field is additive: an older row
reads as unknown. So a chip survives an app restart with the right age.

### The last wake's cost

The chip's menu shows what the first request(s) after the last quiet stretch cost,
split three ways: tokens **read** from the cache, tokens **written** to it, and
**uncached** input, plus the dollar delta when both readings carried one. That
split shows what cold costs. A warm wake is mostly cache-read (0.1x input on
Anthropic's table). A cold wake is mostly cache-written (1.25x on the 5-minute
cache, 2x on the 1-hour one) plus input. At the
tick's one-second cadence the delta is usually one request. When two requests land
inside one tick it covers both. That only ever makes the figure larger: it never
shows a cold wake as a warm read.

## The TTL table, and where it lives

- **The per-CLI default is `CliCaps::cache_ttl_minutes`.** The TTL is a fact about
  the vendor, like every other `CliCaps` field, so it is written down once and
  looked up rather than re-derived as `if cli == …` at a call site. The value is
  **the conservative one on purpose**: guessing a TTL longer than the account really
  gets makes the chip say `hot` over a cache that is gone, which is the one wrong
  answer this feature exists to prevent. claude takes 5 (not the paid 1 h). codex
  takes 5 (the earlier-models rule, because the model is not known to the lookup and the
  30-minute rule belongs to newer models only). copilot, opencode and pi route to
  several providers, so their honest default is `None`: the chip shows the age and
  claims no state. gemini documents no fixed lifetime, so it is also `None`.
- **Above the CLI default sits what the session's own records show** (#3831): the
  lifetime of its last cache write, where the CLI records one. See *Detecting
  the TTL* below. A detected value above a day is ignored, not clamped, because no
  provider documents a longer cache.
- **The backend resolves it, and the frontend keeps no table.** Each usage row
  carries `cache_ttl_minutes` and `cache_cooling_after_ms` already resolved
  (`resolve_ttl`, `cooling_after_ms`), with `cache_ttl_source` naming the rung
  that answered: `session` or `cli`. A second copy of the table in
  TypeScript would be a second place for the answer to drift.
- **One resolver, for every consumer.** `cacheage::resolve_ttl` takes a declared
  override, the detected value and the CLI, in that order of precedence. The usage
  row calls it with no declared override. The chip and the next-prompt estimate
  that reads the chip's TTL ([prompt-cost.md](prompt-cost.md)) both take the row's
  answer, so a pane cannot read `hot` on one TTL and price a prompt on another.

### Detecting the TTL

A pane has nowhere to declare a TTL.
On the conservative default alone, an account on the 1-hour cache would see its
own panes read `cold` after five minutes, and the next-prompt estimate would
price a cold write that is not happening.

The Messages API reports each request's cache write split by lifetime. Its
response `usage` carries `"cache_creation": { "ephemeral_5m_input_tokens": …,
"ephemeral_1h_input_tokens": … }`, and "the current `cache_creation_input_tokens`
field equals the sum of the values in the `cache_creation` object" (prompt-caching
reference, checked 2026-10-09). That Claude Code copies that object into its
transcript unchanged is an **observation, not a documented contract**: 1,219
assistant records written by Claude Code 2.1.284 to 2.1.295 on one machine, every
one carrying both keys, summing to the total in all of them.

The claude transcript fold reads it, in the pass it already makes. Three rules,
each pinned:

1. **The last cache-writing request decides.** A later write on a different
   lifetime replaces the reading, which is what follows an account whose cache
   lifetime changes mid-session.
2. **Within one request, the shorter bucket wins.** The API allows both in one
   request on the condition that "cache entries with longer TTL must appear
   before shorter TTLs", so in a mixed request the long-lived entry is the front
   of the prompt and the short-lived one is the conversation's tail. When the
   tail expires, the next request writes it again whatever the front did. The
   chip's one forbidden answer is `hot` over a cache that is gone, so the
   request's lifetime is its shortest.
3. **A read-only request changes nothing.** A hit refreshes an entry for the
   lifetime it was written with (the pricing page's duration for a cache hit is
   "Same duration as the preceding write"), so it is no evidence of a change.
   Neither is a write whose record names no bucket.

**Precedence: the session, then the CLI.**

- The detected value is evidence about this session, so it outranks an
  assumption about its CLI.
- The CLI default is what is left.

The detected value is persisted with the usage row
(`detected_cache_ttl_minutes`, additive: [usage-store.md](usage-store.md)), so a
tick whose fresh read comes back empty does not drop the pane to its CLI's
default for that tick. A persisted value of `0`, or one above a day, is ignored
rather than trusted.

Only claude's transcript carries a lifetime today. pi's `usage` has one
`cacheWrite` count and a codex rollout one `cache_write_input_tokens`, with no
lifetime beside either, and opencode's session row is a running total. Those
three stay on the CLI default.

## The chip

`hot 3m` → `cooling 48m/60m` → `cold`, or `idle 12m` where no TTL is known.

- **Cooling starts at `cooling_after_ms(ttl)`**: the TTL minus a band of a fifth of
  it, never narrower than two minutes (48 min on a 60-minute TTL, 3 min on a
  5-minute one). The floor is wider than the response-duration error above for an
  ordinary response.
- **Cold starts at the TTL.** The chip never says `hot` or `cooling` over an
  expired cache.
- **No timer of its own.** The reading rides the tab strip's existing snapshot read
  (`orch_strip_view`, every few seconds, gated on visibility). `main.ts` hands each
  pane its reading on the same subscription the Agents tab's idle rung uses, and
  the label is re-derived against the clock on each delivery. Minute-granularity
  text needs no faster tick, and a hidden window does not need one at all.
- **Chrome only** (constraint 1). The chip is a header button with the queue and
  mail chips' shrink weight. Its menu is `showContextMenu`'s floating overlay. No
  PTY is resized.
- **The menu prices the next prompt** three ways: with the cache as it is,
  cold, and as the same prompt in a fresh agent. That estimate reads this chip's
  state and TTL and resolves neither itself; its formula, its price table and its
  limits are [prompt-cost.md](prompt-cost.md).
- **The Agents tab** shows the same label per row, from the same reading
  (`PaneFacts.cache`). It is a second axis beside the state ladder, never an input
  to it: how long ago a pane last spoke says nothing about whether it is working now.

## Residuals

- **The hot-side error:** as large as the last response's duration plus one tick
  (above). The cooling band absorbs the ordinary case, not a multi-minute stream.
- **No activity from a token-less source** (a statusline row). Today that is only
  copilot, whose TTL is unknown anyway.
- **Only claude's transcript records a cache lifetime.** Every other CLI's TTL
  is the CLI default; nothing is detected for it.
- **A cache write by something other than the conversation** that lands in the
  transcript on a shorter lifetime would read as the session's until its next
  write. None was seen in the sample *Detecting the TTL* cites, and the error is
  toward `cold`, the safe direction.
- **A first sighting is unknown.** A row first seen with tokens already on it shows
  no chip until its next request.

## Which panes wear the chip (#3831)

The chip needs two things the backend can look up: the pane's identity, to find its usage
row, and a usage source. For claude and pi the source is a session file named by a session
id. Before #3831 a solo pane had neither: `__solo__` rows read the class default CLI and no
session, so the chip never showed on one.

- **Adopt at spawn (decision 1, yes).** `bindSoloIfNeeded` (`src/main.ts`) gives every
  launcher agent pane an identity once its pty exists. A pane the
  launcher gave a channel identity (`solo_prepare`) is bound as before. Every other pane
  with a known harness is adopted with `orch_solo_adopt(pty, name, cwd, cli, session)`:
  delivery-only, no token, nothing appended to its command line. The launcher's CLI and
  session are passed, so claude and pi need no second round trip.
- **The session id.** `orch_human_pane_session(agent_id, session_id)` records it on a
  `Role::Solo` entry. It refuses any other role, a different id on record, and an id that is not one path
  component (the usage reader builds a transcript path from it). A solo pane is not
  persisted, because `__solo__` has no roster. The
  same id again is a success that changes nothing, so a restored pane can re-report the session its
  entry already holds.
- **Restored panes.** A restore (the resume, fresh and dormant arms), a fork and a resume that falls
  back to a fresh respawn each give the pane an identity through `remintSoloIdentity`, which calls
  `soloPrepare`. Each of those five call sites calls `reportHumanSession` right after the pane's pty
  is bound, so a restored pane's session reaches the backend at once. A session the pane learns
  later reaches it through the session-identified hook, which calls the same function. The two cover
  both orders: a session known when the identity is set is reported then, and one learned after is
  reported by the hook. The adopt-on-connect path and the launch path
  (`bindSoloIfNeeded`) call it too.
  A restore arm also adopts a harness pane that the remint left without an identity. `remintSoloIdentity`
  mints none for a CLI it does not recognise, such as opencode, so `adoptIfEligible` adopts it there with its
  CLI and its session, and the usage row then reads that CLI's own store.
- **The CLI.** `compute_group_usage` and `agent_context_signals_for_group` resolve a pane's
  CLI with `cli_for_agent`, which reads the pane's own `solo_cli` (#2167).
- **The lookup.** `cacheAgeFor(strip, identity)` takes one identity: the pane's channel
  identity (`cacheIdentityOfPane`). It returns
  a reading or one gap: `no-identity`, `no-row`, `no-tokens:<source>` (`statusline` for
  copilot, `none` before any request), or `no-request-yet`. `cacheGapTitle` writes the
  tooltip for each gap. The chip shows `cache —` only on a pane that runs a harness.

**Contract changes (each one public).** `orch_human_pane_session` is a new command: ACL
`allow-orch-human-pane-session` in the `orch-control` set, one manifest row, and the
`app_commands_len_is_<N>` count. `orch_solo_adopt` gains two optional arguments, `cli` and
`session_id`; a caller that passes neither behaves as before. The usage row's fields are
unchanged in PR A.

**Costs.** `agent_context_signals_for_group` clones each running agent that has a session id, once
per call.

**Residuals.**

- `orch_human_pane_session` is an async command over `run_blocking`, as `todo_apply` is, and
  it still goes through `mutating_command`. Its audit append is
  file I/O. A synchronous
  command doing that on the webview thread is what `perf_dispatch.rs` (INV-1) refuses without a
  debt row, and a debt row needs an owning issue that has accepted the scope. None does.
- SSH panes, and panes whose CLI the frontend does not know, get no identity. Gemini is not a
  session source here, so it reads as a terminal.
- **A session has one live holder.** `human_pane_session` and `solo_adopt` refuse a session
  that another live pane holds, and a dead pane gives its claim up with its pty. Two live panes
  on one transcript would merge into one usage row. In `solo_adopt` the question and the insert
  that answers it are one critical section, as they are in `human_pane_session`, so two panes
  adopted on one session at the same moment cannot both pass.
  **The refusal is the adoption itself, so it reaches Connect too.** A pane that is adopted on
  its first Connect gesture (`adoptIfEligible`) passes its session with the adoption. If a live
  pane already holds that session, the adoption is refused and the pane is left with no channel
  identity at all: its Connect menu shows the not-capable reason, and it cannot join a channel,
  for as long as the holder lives. The adoption is retried on each right-click and succeeds once
  the holder's pty has exited. Its chip reads `cache —` as not registered throughout. A distinct
  gap for "another pane holds this session" is a follow-up.
- **The solo group's usage store and series never rotate.** `__solo__` never ends, and its rows
  carry real counters from this change on. `usage-series.jsonl` gains a row per moved key per
  bucket with no retention. A retention policy for a group that never ends is a separate
  decision, so it is not made here.

## Tests

- `crates/loomux-engine/src/cacheage.rs` (unit): TTL resolution, including the
  session rung and an unknown CLI, and the rung that answered; the cooling band;
  every arm of the fold (no growth, bucket shuffle, wake after the gap, same turn
  inside it, the inclusive boundary, first-ever movement, a lower dollar figure).
- `src-tauri/tests/orchestration/cacheage.rs`: the fold through the real usage
  merge and `group_usage`, persisted to `usage.json`; the resolved TTL on a row; a
  detected TTL sitting between no declared value and the CLI default; a statusline
  read between two transcript reads never becoming the wake's baseline; and a solo
  pane's usage row read from its own session.
- `src-tauri/src/usage.rs` (unit): the detected TTL's three rules, on the claude
  fold: the last cache-writing request decides, the shorter bucket wins within
  one request, and a read-only request changes nothing.
- `test/cacheage.test.ts`: the state boundaries against the row's own threshold,
  the "cannot say" rungs, the labels, flooring, the wake line, the tooltip's
  inferred-not-observed wording, every way the strip lookup answers null, the
  identity rule, and each gap rung.
- The header chip, its menu and the Agents-tab cell are DOM wiring over those
  modules, validated by hand.
