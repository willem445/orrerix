# Delivery confirmation and the paste guards

This note carries the design rationale for what loomux does at the pane, after the queue
has handed it a delivery: how it confirms that the text landed, how it refuses to paste
over a human's typing or over a live question, and how it tells its own text from a
question on screen. The queue itself is in [`delivery-queue.md`](delivery-queue.md).
The provenance records behind the masking are in
[`question-gate-authorship.md`](question-gate-authorship.md). The question registry
and its hold are in [`human-questions.md`](human-questions.md).

## Delivery confirmation

A delivery pastes text into a pane and presses Enter. Delivery is asynchronous, so the sender gets an immediate success. This section covers how the app learns whether the prompt landed, and what it does when it cannot tell.

### The feedback loop (#103)

The watchdog catches a pane that goes wholly silent. This loop catches the tighter case: one prompt lands in the input box but never submits.

- **Trigger.** When a delivery thread finishes with `confirmed == false`, it calls `notify_unconfirmed_delivery` with the outcome it recorded. The gate is the pure `should_notify_unconfirmed(confirmed)`.
- **Once per delivery.** The emission sits past the submit retries, at the single tail of the delivery thread. Retries never multiply it.
- **Action.** The alarm is buffered per pane and coalesced over `UNCONFIRMED_NOTICE_COALESCE_WINDOW` (15 s, #539). One `delivery-unconfirmed-notice` audit line names every buffered delivery id. The notice has no recipient pane. The audit line, the stranded badge and the self-heal policy are the record.
- **Wording.** A delivery whose text was observed to be gone gets the "eaten" wording (#585), not "may be sitting unsubmitted". Telling a reader to look for text that no longer exists sends them to an idle pane, and they conclude nothing is wrong.
- **Suppression is audited.** A confirmed delivery writes `notice-suppressed`, so a suppressed alarm is never silent (#445).

### Why the byte-burst heuristic is not enough (#112)

`submit_confirmed` trusts any output burst of at least `SUBMIT_CONFIRM_MIN_BYTES` (24) after Enter, and only when the pane reached quiet before Enter. The heuristic is wrong in both directions.

| Direction | Cause | Evidence |
| --- | --- | --- |
| False confirm | Error repaints, dialog interactions and spinner ticks clear the byte bar. | A prompt merged with a human-typed `/model` (#111) became `Unknown command: /modelRun ...`. The repaint passed the bar, so the destroyed task was recorded confirmed. An open `/model` picker also absorbed a delivery with no notice. |
| False unconfirm | The confirm loop only runs when the pane reached quiet. A busy pane skips it. | One session drew "unconfirmed" on 4 of 5 spawns. In all four the agent was already executing. The recovery (`get_output`) costs a multi-thousand-token garbled dump per false alarm, and a signal that cries wolf trains the reader to stop checking. |

The root cause is that no authoritative signal exists for a pasted prompt, only an inference over the byte stream. A ConPTY/xterm cursor desync (#430, #432) garbles that stream further. Retuning the byte threshold or the window cannot fix this, because the axis is wrong.

### Three states, not two

The key defect was treating "no evidence yet" as "probably lost". Claude Code accepts input while working and processes it later. A delivered message showed as `[Pasted text #5 +32 lines]` and `Press up to edit queued messages`: accepted and queued, while an unconfirmed alarm had already fired. A queued prompt produces no processing evidence (no burst, no hook) for an arbitrarily long time. That is correct CLI behavior. No signal fixes it, because there is nothing to observe yet.

| State | Meaning | Notice |
| --- | --- | --- |
| `Confirmed` | Positive evidence of acceptance. | None. |
| `Pending` | No evidence yet. Normal for a prompt queued into a busy pane. | Never. |
| `Failed` | Positive evidence of non-delivery, or a pane that went idle with none. | The alarm. |

`ConfirmSource` records which tier decided: `box`, `box_veto`, `hook`, `burst`, `idle` or `none`. `confirm_state_for` maps a source to a state: `Box`, `Hook` and `Burst` confirm. `BoxVeto` and `Idle` fail. `None` is pending. A pure function pins the mapping, so a swap of the veto arm for a confirm reddens a test.

### The tiers

| Tier | Signal | Two-sided? | When it decides |
| --- | --- | --- | --- |
| 1 | Box consumption: is our pasted text still at the tail of the input box? | Yes. Gone means accepted. Still there for the whole window means refused. | Only when its precondition verified for this delivery. |
| 2 | A `promptsubmit` marker record from the CLI's own submit hook. | Positive only. | Any time, even long after the window. |
| 3 | The output burst (`submit_confirmed`). | Positive only. | Only when Tier 1 does not govern. |

Burst is still evaluated on every tick when Tier 1 governs, but only to record `tier3_burst_would_confirm`. A box reading is stronger evidence than a burst, so the weaker signal never arbitrates against it.

### Tier 1: box consumption

After Enter, our known pasted text is either still findable at the tail end of the pane's output, or it is not.

- **Gone from the tail end** means the CLI took it, whether it is processing or queued: `ConfirmSource::Box`. The test is "tail end", not "anywhere". A CLI that echoes an accepted prompt into history would make "anywhere" true forever.
- **Still there for the whole confirm and retry window** means the CLI never accepted the input: `ConfirmSource::BoxVeto`. The window is `SUBMIT_CONFIRM_WINDOW` (600 ms) plus the spaced retries `SUBMIT_RETRY_DELAYS` (2.5 s then 4.5 s, sequential sleeps), so about 7.6 s across 15 or more polls. A veto on one early sample would misfire on ordinary redraw lag of tens of milliseconds. The window's width is the debounce.

#### The precondition: `echoed` is only a proxy

`echoed` (the paste verification) is a raw growth check of `ECHO_MIN_BYTES` (8) with no content comparison. A long paste that the CLI collapses to a placeholder satisfies it just as well as the literal text. The collapse threshold is undocumented. So Tier 1 verifies its precondition per delivery. Right before Enter, `deliver_prompt` reads the real tail and asks `box_holds_paste` whether the paste is findable. `box_holds_paste` serves both the precondition and the post-Enter check.

- **Found:** `tier1_governs = true`. Tier 1 decides in both directions.
- **Not found** (collapsed placeholder, or the echo never landed): Tier 1 declines. The delivery falls back to hook-or-burst for its initial window. The audit says so (`tier1_governed: false` and `tier1_decline`).

A placeholder-pattern matcher (`[Pasted text #N`, `Press up to edit queued messages`) would extend coverage to collapsed pastes. It is rejected. It is undocumented, Claude-only, version-fragile TUI chrome used as a confirmation source, and a format change would produce silent wrong confirmations. Watching Claude's transcript file is a durable alternative. It needs a new file format parser and is deferred.

#### Human input suppresses Tier 1 (`tier1_trusted`)

A human pressing Esc or Ctrl-C clears the box, and that looks the same as the CLI accepting our paste. A human mid-edit leaves the box occupied, and that looks the same as the CLI refusing it. So `tier1_trusted` (pure: `last_user_input_ms(pty) <= submit_sent_ms`) gates every point where Tier 1 can become a decision: both in-loop `Box` confirms and the end-of-window veto. Any human input since our own submit suppresses Tier 1 for the rest of that delivery, in both directions. The delivery then stays `Pending`.

The unresolved residual is "submitted" versus "rejected or errored". The box clears in both cases, and the audit makes it measurable.

#### The veto has a natural-exhaustion precondition (`final_window_outcome`)

`final_window_outcome` is the one pure decision point for `BoxVeto`. A veto needs all of these:

- No other tier has decided.
- Tier 1 governs this delivery.
- Tier 1's last reading was "still holding".
- The window ran to natural exhaustion (`window_exhausted_naturally`).
- Tier 1 is still trusted at the end.

An early exit for a question on screen, human typing or a failed retry write leaves the delivery `Pending`. A question may be intercepting Enter rather than refusing it, and a failed write usually means the pty is closing. The question-guarded late monitor decides from there. The function can only ever produce `BoxVeto`. It never invents or downgrades another outcome.

### Tier 2: the `promptsubmit` marker

Tier 2 reads `<agent-id>.promptsubmit.jsonl` in the group's `hooks/` directory (`promptsubmit_marker_path`, built through `group_dir_at` from a validated `GroupId` and `PathSegment`). The app only reads this file. A CLI submit hook is expected to append to it. The app installs no hook script, so in a stock install the file does not exist and Tier 2 resolves to `None`. Tiers 1 and 3 and the idle trigger carry the load. A missing or unreadable file degrades to `None`, never an error.

**Record shape.** `PromptSubmitRecord { text: Option<String> }` is one JSONL line.

- A JSON line yields its text from `prompt`, the documented Claude `UserPromptSubmit` field. `user_input` and `user_prompt` are tolerated as fallbacks only.
- An unparseable or non-JSON line yields `text: None`, an existence record. A torn write mid-append therefore never loses a poll's evidence.
- `prompt_landed` normalizes both sides (trim and collapse whitespace, which also washes out CRLF) and tests containment.

| `PromptLandedMatch` | Meaning |
| --- | --- |
| `None` | No record after the baseline. |
| `Existence` | A record with no text. Trusted on the baseline alone. A human submitting into the same pane during the window would false-confirm here. This precision cost is real and unmitigated. |
| `Content { merged }` | A record's text contains our paste. `merged: true` means a strict superset, the "merged with human-typed `/model`" shape. It counts as landed, because the agent received the task text, and is flagged as `confirm_merged` in the audit. |

**Docs facts** (checked against the CLI references, not inferred):

- Claude's `UserPromptSubmit` fires "when you submit a prompt, before Claude processes it". It has no matcher. The payload arrives on stdin as JSON with the text under `prompt`.
- The Copilot `userPromptSubmitted` event does not document its payload transport. A Copilot writer therefore cannot be trusted to supply text, and only the existence tier applies to it.
- Whether a submission swallowed as an unknown slash command still fires the hook is documented nowhere. If it does not, that case stays unconfirmed, which is the safe direction.

**Safety constraint on any marker writer.** For Claude's `UserPromptSubmit`, exit code 2 blocks processing and erases the human's prompt. Anything printed to stdout on exit 0 becomes model context. A writer must exit 0 and print nothing on every path. Its append target must be the marker file or `/dev/null`, never inherited stdout.

**The baseline.** `deliver_prompt` snapshots `promptsubmit_marker_len` before it pastes anything (before the paste, not before Enter). Only bytes after that offset count. A record from an earlier delivery or from the human's own prompt lies before the baseline and can never satisfy this delivery. This holds by construction, not by timing.

**Accepted residual.** A writer's body and trailing newline are separate `write(2)` calls. A baseline snapshot taken between them can leave a pre-baseline tail that parses as a non-JSON line after the offset. That promotes only to the weaker `Existence` tier. A torn Claude record cannot produce a false `Content` match, which needs a complete JSON `prompt`. The window is a few microseconds and the gap is accepted without an offset-versus-last-newline check.

**Not required, not decisive in-window.** Hook silence carries no information. Live data on a build that ran hooks: zero deliveries resolved `confirm_source: "hook"` across two groups. One busy pane's marker grew from 5 to 28 lines over 38 minutes while every delivery resolved by burst. Another sat frozen at 1 or 2 lines for 38 minutes while genuinely working. `confirmed = hook OR burst` can only add confirmations, and it cannot let the hook's absence veto a burst false positive. A hook-required design would turn every silently successful delivery into a false alarm. The measured spawn cost of a hook command was 87 to 98 ms, so burst (met by the TUI's synchronous repaint) wins nearly every healthy race.

**Precedence in the window.** The hook is polled on every tick regardless of `reached_quiet`. It is polled again between the spaced retries, and a match breaks out of the retry loop at once. A hook match proves the original Enter worked. A redundant Enter could blind-select an option in an unrelated dialog that appeared since. A late match upgrades `Pending`, or corrects an already-`Failed` delivery, for as long as the monitor runs (see below).

### Sizing the Tier 1 read

`box_holds_paste` asks whether the paste is in the last N bytes of the pane's output.

#### One constant decided two questions (#559)

N was a flat `BOX_TAIL_SCAN_BYTES` (4096), defined as `QUESTION_SCAN_TAIL_BYTES`. `QUEUE_FLUSH_MAX_BYTES` (24 KiB) lets one coalesced flush paste far more than that. Containment cannot hold when the haystack is smaller than the needle. For any paste past about 4 KiB the answer was `false` by arithmetic, before the pane was consulted. A token budget and a per-poll scan cost jointly decided whether a stranded delivery was ever noticed, and neither definition said so.

**Primary fix: say which `false` it is.** `BoxReading` replaces the bare bool at every Tier 1 consumer.

| Reading | What it establishes | Reached when |
| --- | --- | --- |
| `Holds` | Our text is at the box's tail end. | The paste is found. |
| `NotHolding` | An observed absence: consumed, collapsed or never landed. | The tail was long enough to contain the paste, and does not. |
| `Unverifiable` | Nothing. | No read (pty gone), or the tail is shorter than our own paste. |

Three consumers now take the reading, not a foregone `false`:

- `unconfirmed_disposition`: `Unverifiable` is `Notify`, never `IdleAuditOnly`. The quiet path is for a pane the app watched go idle. A reading that never happened is not that pane. Silence here left an oversized stranded batch with no notice, no self-heal and no badge.
- `stranded_selfheal_action`: `Unverifiable` has its own blocker, not `NotHolding`. Both refuse to press Enter, so the app writes to the pane no more often. It stops the badge from claiming the human's text is gone on the strength of arithmetic.
- The confirm arm: `ConfirmSource::Box` requires `NotHolding`. A false confirm lets a stranded batch merge into the next delivery. Declining to govern is a cost. Confirming something nobody observed is a defect.

Every decline is stated where it happens. `prompt-typed` carries `tier1_decline` (`null`, `"not-holding"` or `"unverifiable"`, the same tokens as `BoxReading::as_str`) with `tier1_paste_bytes` and `tier1_scan_bytes`. The late monitor writes `delivery-unconfirmed-box-unverifiable` whenever it reaches that reading.

**Secondary fix: derive the read from the paste.** `tier1_scan_bytes` asks for the paste's normalized length plus `BOX_TAIL_SCAN_BYTES` of headroom for framing and cursor chrome. `TIER1_SCAN_MAX_BYTES = QUEUE_FLUSH_MAX_BYTES + BOX_TAIL_SCAN_BYTES` (28,672 B) is the ceiling, derived rather than picked. Why not cap the flush at the scan window:

1. It widens nothing. The comparison was always paste-relative. Only the read was fixed. A paste of 4 KiB or less asks for what it always did.
2. Capping the flush would shrink coalescing sixfold to protect a number that was never about coalescing.
3. The cost is proportional to a paste already paid for. `LATE_MONITOR_QUESTION_SCAN_BYTES` (32 KiB) is the precedent.

`Unverifiable` is not dead code once the read is derived. A heavily escaped tail strips to far fewer characters than bytes. A fresh pane's ring can be short. A single queue entry above the flush cap still delivers alone (`plan_flush`'s cap is a ceiling, never a floor) and exceeds the ceiling by construction. The sizing is best-effort. The honesty is structural.

**Invariant: a box read must never be narrower than the read it revisits.** A precondition verified against a wide tail and polled against a narrow one reads the box as cleared on the first poll and confirms a delivery nothing observed.

- Within one `Tier1Scan`, reads are monotone. Its floor starts at `tier1_scan_bytes` and only rises.
- Two `Tier1Scan` instances exist: `deliver_now`'s (precondition, confirm loop, retry loop) and the late monitor's (its two arms). The monitor's first request can be narrower than a widened one from `deliver_now`. That is safe because every read widens itself before anything classifies it. A tail that is still too short yields `Unverifiable`, never `NotHolding`. A narrower first request costs a re-read, not a confirm.

What makes a `NotHolding` trustworthy is that the read covered the window, not that it matched an earlier read's byte count.

#### Measuring the residual (#583)

The slack was counted in raw bytes and spent after `strip_ansi` and whitespace normalization. A TUI repaint stream loses both. Near the flush cap there is almost no slack to spend.

| Paste (normalized) | Read asked for | Breakeven retention (below this, `Unverifiable`) |
| --- | --- | --- |
| 512 chars | 4,608 B | 11% |
| 1 KiB | 5,120 B | 20% |
| 4 KiB | 8,192 B | 50% |
| 8 KiB | 12,288 B | 67% |
| 16 KiB | 20,480 B | 80% |
| 24 KiB (`QUEUE_FLUSH_MAX_BYTES`) | 28,672 B | 85% |
| Past `TIER1_SCAN_MAX_BYTES` | 28,672 B (ceilinged) | Unreachable |

A 1 KiB prompt tolerates an 80% loss. A coalesced flush at the cap tolerates 14%. The deliveries that most need Tier 1 have the least room for error.

Above the ceiling the window is smaller than the needle before any tail is read. The delivery is `Unverifiable` at 100% retention. Slack tuning cannot reach it. Only a different ceiling would, which is a separate decision. `a_paste_past_the_scan_ceiling_is_unverifiable_at_any_density` pins it.

**Instrumentation, not a decision.** `Tier1ScanCensus` measures the read the reading was decided from, never a second read. Both records carry it as `tier1_scan_census`.

| Field | Meaning |
| --- | --- |
| `requested_bytes` | What the ring was asked for. Since #685 this is the final request of a read that may have widened. |
| `tail_bytes` | Raw bytes the ring returned. `null` means no read (pty gone). |
| `tail_chars` | The tail after `strip_ansi` and normalization. |
| `paste_chars` | The needle's length under the same normalization (not the raw `tier1_paste_bytes`). |
| `margin_chars` | `tail_chars - paste_chars`. Negative is exactly the `Unverifiable` length arm. |
| `retained_pct` | `tail_chars * 100 / tail_bytes`. The density the slack must buy through. |

The census holds lengths only. It never carries pasted text. `Tier1ScanCensus::to_json` is the single place the shape is built, so two records of one fact cannot drift into two vocabularies.

The census is written at two sites:

- `prompt-typed`, on every delivery including `Holds`. The question is a distribution, and a sample selected on outcome cannot answer it. The successes show the remaining headroom.
- `delivery-unconfirmed-box-unverifiable`, the late monitor's own reading. It is sampled minutes later against a much fuller ring, a second differently timed sample.

`the_census_margin_is_the_same_cliff_the_reading_decides` pins that the audit's arithmetic matches the code's. A census built on different arithmetic would answer another question convincingly.

Coalesced flushes frame each row with a marker (#632, #638), so `paste_chars` is slightly larger for them. Each record's breakeven comes from its own `paste_chars` and `requested_bytes`, so no correction is needed. `FLUSH_ITEM_OVERHEAD` (120 B per item) still bounds the composed text at `QUEUE_FLUSH_MAX_BYTES`.

**How to read the numbers** against a group's `audit.jsonl`:

```sh
# Outcome by paste size (4 KiB buckets) - the headline distribution.
jq -r 'select(.action=="prompt-typed") | .detail
       | [ (.tier1_scan_census.paste_chars/4096|floor), (.tier1_decline // "holds") ] | @tsv' \
  audit.jsonl | sort | uniq -c

# Retention, counting only reads that FILLED the window (see the confounder below).
jq -r 'select(.action=="prompt-typed") | .detail.tier1_scan_census
       | select(.tail_bytes == .requested_bytes)
       | [.paste_chars, .retained_pct, .margin_chars] | @tsv' audit.jsonl
```

Exclude one confounder first. `tail_bytes < requested_bytes` means the ring had not accumulated that much output. That is a short pane, not a dense one, and `retained_pct` over it describes the pane's whole history. The four possible readings:

1. Near-cap deliveries are mostly `holds` with a comfortably positive margin. The residual is theoretical. Keep the constant.
2. Mostly `unverifiable` on full windows with retention under the breakeven. The slack is the problem. Size the fix from the measured low-percentile retention: either a proportional slack (`paste / rho`) or strip before sizing and re-read.
3. `unverifiable` with `tail_bytes < requested_bytes`. A short ring, not density. Widening the slack buys nothing.
4. `paste_chars` past the ceiling. A proven regime. Read it separately, or it contaminates the retention distribution with reads that were foregone before they happened.

#### The measurement came back as reading 2 (#685)

Over 400 live Tier 1 reads on beta4, retention ran about 50%. Coverage collapsed with paste size: 58% `unverifiable` in the 1.5 to 2 KiB bucket, and 100% from 2.5 KiB up. There were zero false confirms in either regime. The residual was always the safe direction. But from a couple of KiB up, `box_reading` answered out of arithmetic and never consulted the pane.

The unit was the bug. The read asked for `paste_chars + BOX_TAIL_SCAN_BYTES` raw bytes, and the comparison spends post-strip characters. At about 50% retention the comparison got half the haystack. The slack is constant, so the shortfall grows with the paste until it crosses the needle's length.

`Tier1Scan` now counts the budget in the unit that is spent:

1. Read at the `tier1_scan_bytes` floor.
2. Measure what survived `strip_ansi` and normalization in this pane.
3. If that is short of the containment window, re-request scaled by the retention the read just showed: `requested * target / tail_chars`.

A measured retention is used rather than a constant. Density is a property of a CLI's repaint stream. One constant would be right for one CLI and wrong for the next, and it would over-read on every ordinary delivery. Scaling by the read in hand needs no constant.

What bounds the widening:

- **The target is the containment window**, `paste + BOX_TAIL_WINDOW_SLACK` (200 characters). An ordinary delivery clears it on the first read and never widens (`an_ordinary_delivery_still_takes_exactly_one_read`).
- **`TIER1_SCAN_MAX_BYTES` still caps the target**, so a paste past the ceiling stays `Unverifiable` at any density (`a_paste_past_the_ceiling_is_still_unverifiable_however_wide_the_ring_is`).
- **A read the ring under-fills ends the widening.** Fewer bytes back than asked means the ring holds no more. This is reading 3 and stays `Unverifiable`.
- **`TIER1_SCAN_WIDEN_ROUNDS` (3)** bounds the re-reads. Running out classifies the widest read taken. The raw ceiling is `OUTPUT_RING_CAP` (256 KiB), the whole readable universe.

This cannot manufacture a confirm. The first request is `tier1_scan_bytes` unchanged and widening only grows it. No read is narrower than the read the same call site took before. `box_reading` is untouched, and `Unverifiable` governs everywhere it did.

**Residual not closed.** A read landing between `paste_chars` and `paste_chars + BOX_TAIL_WINDOW_SLACK` post-strip characters can still return `NotHolding` off a tail cut mid-paste. `box_reading`'s own threshold is the needle's length, not the window's. The widening makes the band rarer. Narrowing it further means changing the classifier, which is a separate decision.

**Not decided.** What verification should claim for one paste larger than a whole coalesced flush is a posture question for a human. The ceiling is unchanged and that regime stays `Unverifiable`.

#### Framed composers and partial matches (#821)

The comparison runs on a de-framed form of both sides (`normalize_deframed`, which strips each row's leading decoration with `deframe`). Copilot's composer draws a gutter on every row it wraps a paste onto. Flattening the tail whole would put `┃` between the words and defeat containment on text plainly in the box.

- **Both sides are de-framed.** `is_frame_char` treats `*`, `|` and bullets as decoration. De-framing only the tail would strip a markdown list or table from the tail and keep it in the needle. Every such brief would then read as a confident `NotHolding`.
- **`box_holds_paste` is a disjunction** of the de-framed route and the flat route. De-framing is a superset, never a replacement. A wrap that pushes a mid-line `|` to a row start would otherwise lose a match the flat route finds.
- **A partial match is not an absence.** If the paste's own longest line (`paste_echo_probe`, 48 characters, at least 24) is still in the tail window while the whole paste does not match, `box_reading` answers `Unverifiable`. The text is evidently there and the rendering is what the code failed to read. Every arm of `box_reading` is asked of both routes and unioned, because `Unverifiable` is the safe answer.
- **Unchanged residual.** A hard mid-word wrap, or a boundary carrying decoration `deframe` cannot reach, still reads `NotHolding`. It did so before #821.
- **Census matches the comparison.** `tail_chars` and `paste_chars` both use `normalize_deframed`, so `margin_chars` differences two like quantities. The read-sizing sites keep `normalize_prompt_text`. An un-de-framed needle only asks for more tail, which is the safe direction.

### The late monitor: `Failed` is idle-without-evidence, not a timer

When the normal window closes `Pending`, `deliver_prompt` spawns a separate long-lived monitor thread (`run_late_confirmation_monitor`). It does not continue the delivery thread, which holds the per-pty delivery mutex for a bounded time. Holding that mutex for the 38 minutes the live episode needed would block every later delivery to the pane. The monitor polls every `LATE_MONITOR_POLL` (5 s).

`late_monitor_tick` is pure, with a `MonitorAction` result. Its precedence:

| Order | Action | Condition |
| --- | --- | --- |
| 1 | `Superseded` | A newer delivery now owns the pane. Exit and write and notify nothing. Checked before even a hook match. |
| 2 | `Confirm { merged, correction }` | A Tier 2 match. `correction` is true when a `failed` alarm already fired. Checked before `Expired`, so a match on the last tick still resolves. |
| 3 | `Expired` | The lifetime cap `LATE_MONITOR_MAX_LIFETIME` (4 hours) hit with nothing resolved. The monitor gives up silently and never manufactures a `Failed` verdict. |
| 4 | `KeepWaiting` | Already failed, not yet quiet long enough, or a question is on screen. |
| 5 | `DeclareFailed` | Quiet for `PENDING_IDLE_QUIET` (60 s), no question on screen, not yet failed. The only point a delivery is declared `Failed` off idleness. |

**This is another byte-count proxy, stated plainly.** "The pane is idle" reduces to `output_total` not growing, the same check the watchdog trusts. It is safer than `echoed` for two reasons. A minutes-scale margin dwarfs any gap in a CLI's streaming cadence. And it proves something a byte count can support (the pane stopped producing output), not something it structurally cannot (content presence). `PENDING_IDLE_QUIET` is its own constant, not `SUBMIT_QUIET` (1 s), which is tuned for "safe to press Enter".

**Residual.** Idle without hook evidence is not proof of non-delivery. A delivery that was accepted and fully processed by a CLI whose hook never fired would still false-alarm, after the whole busy period. With no marker writer, Tier 2 never arrives, so such a `Failed` verdict is permanent. Nothing retracts a false alarm on that pane. Closing it needs a durable signal such as transcript watching or a placeholder signal, not a wiring fix.

**The question guard.** A pane can be quiet because it holds a question for the human (an `AskUserQuestion`, a permission prompt). The human may be away for hours. `Failed` there would be the false alarm the design exists to remove. The monitor reuses `prompt_wait_detected`, the detector the paste guard already trusts, with `mask_own_paste` applied. A `Failed` transition needs quiet-for-threshold and no question on screen. The quiet clock keeps running under a dialog and the monitor refuses to act on it. After the human answers, the redraw is fresh activity, so the pane re-earns its quiet before an alarm. The detector's known gap is documented in its own doc: a footer wrapped across rows in a very narrow pane, or a reworded footer, will not match. The late monitor's question scan reads `LATE_MONITOR_QUESTION_SCAN_BYTES` (32 KiB), sized for a 5 s cadence, against 4 KiB for the 250 ms checkpoints. A dialog rendered above a long literally rendered paste then cannot fall outside the read.

**Corrections.** If a `failed` alarm already fired, a late match is announced as a correction (`delivery_confirmed_late_notice`, audit line `delivery-confirmed-late-notice`), not a second success. The reader needs to know the earlier alarm was wrong. It is written at most once per delivery.

**Monitor lifetime and clobbering.** Each tick, if `last_delivery[pty]`'s `submit_sent_ms` no longer matches the monitor's own, a newer delivery has superseded it. The monitor exits and writes nothing. Without this, a stale monitor could overwrite a newer delivery's outcome, or match the re-send's own hook record and announce "no re-send needed" about the re-send that is the only reason anything landed. The lifetime cap bounds the one monitor that is genuinely the pane's latest unresolved delivery.

### Audit shape: every tier records its own reading

`prompt-typed` carries `confirm_state` (`confirmed`, `pending`, `failed`), `confirm_source` (the deciding tier, if any) and `confirm_merged`. It also carries one independent field per tier, computed whichever tier decided:

- `tier1_governed` and `tier1_still_holding_at_end`. The latter is `null` when Tier 1 never governed the delivery, not `false`. "Never measured" and "measured and cleared" are different facts.
- `tier2_hook_matched`.
- `tier3_burst_would_confirm`.

A suite that pins pure functions proves nothing about whether the mechanism wins races in practice, because nothing recorded what lost. A live run can now compare, per delivery, what every tier said. That includes a Tier 1 veto burst would have disagreed with, and a hook match that arrived after burst had already won.

`should_notify_unconfirmed` and every `PasteGate::Abort` path are unchanged by the three-state model. What changed is when the alarm fires: from "end of the 7.6 s window" to "declared `Failed`", which for a `Pending` delivery can be much later.

### Supersession during a re-send's in-flight window (#454)

The supersession rule above was right, but its trigger was late. A newer delivery claimed the pane only by writing `last_delivery` at the end of its confirm window. That is under a second when its hook confirms in-window, and about 9 s in the worst case. The record its Enter produces exists almost at once. In that gap a stale monitor read "still mine" and matched the newer delivery's record as its own. The result was a misattributed `delivery-confirmed-late` row and, if it had already declared `Failed`, a "no re-send needed" correction about the very re-send that made anything land.

The race is wider than a re-send of the same text. `PromptLandedMatch::Existence` matches any record past the monitor's baseline, so on an existence-tier pane any newer delivery's Enter is enough. Unified admission serializes deliveries through one drainer per pane, but the late monitor is a detached thread holding no delivery mutex, so admission order does not constrain it.

**The fix is an ordering, in two halves. Both are required.**

- `record_inflight_delivery` claims the pane in the ledger immediately before `deliver_now`'s first Enter. So: ledger claim, then Enter, then hook record.
- The monitor takes its ledger observation (`observe_ledger`) after its hook read. Any hook evidence a tick can act on is checked against a ledger state at least as new as the evidence.

Together they close the window instead of narrowing it. A record a tick can see implies the claim already happened, so that tick's own ledger read sees supersession. With only the writer half, the gap shrinks to one tick's work and stays reachable.

**One map, one lock.** A separate in-flight map means two locks and a torn observation: read the in-flight map, miss the newer delivery, then read the ledger. That is the fused-lock defect the admission gate had to be fixed for. The claim goes into the same map under the same lock. `observe_ledger` returns every fact one tick decides from as one `LedgerView` value (`superseded`, `outstanding`, `newer_confirmed`). The in-flight claim reads as `confirmed: false`, the conservative value a `Pending` delivery already leaves. A delivery that dies mid-window therefore still arms the next delivery's stranded flush.

**One consequence, handled.** A stale monitor now exits while the newer delivery is still in flight. The stranded-badge drop it used to do a tick later can no longer happen for a delivery that confirms in-window, since that delivery spawns no monitor. `deliver_now` drops the badge itself on a `Confirmed` outcome. A confirmed delivery is direct proof the pane is not wedged.

**Evidence.** `supersession_race_property` in `crates/loomux-engine/src/queue.rs` searches every reachable interleaving of the newer delivery's steps, a late record for the old delivery, and the monitor's two reads, with one knob per half of the fix. The fixed shape is clean. Each single-knob mutation reddens. The as-shipped (pre-fix) shape reddens with 119 counter-examples, a figure recorded in #454 and not asserted in code. Two liveness tests keep "never confirm anything" from passing as a fix: a correct late confirm must stay reachable, including while a newer delivery races. `late_monitor_tick_supersession_wins_over_everything_including_a_hook_match` pins the precedence.

**Residual.** No test pins that `deliver_now` calls the recorder at its one call site. The property model's writer knob models that deletion instead.

## Human-input paste guard (#111)

### The problem

The quiet backstop (#43, `wait_for_user_quiet`) waits out *active* typing only. It releases the moment the human stops. It does not stop a paste from landing on a line the human typed and then **left sitting** in the box. The paste then appends to that text, and the submit Enter fires the merged line. The live repro was a pane holding `/model` when a delivery arrived. The CLI got `Unknown command: /modelRun ...`. The human's input was consumed and the delivery was destroyed.

The stranded-flush guard (#81/#84) does not help. It protects a *previous delivery's* text, not a human's fresh line, and it declines to flush once a human has typed.

So delivery runs a second gate before the paste. The gate tells a sitting human line from an empty box. It holds or aborts instead of merge-submitting.

### The signal is keystroke content, not output bytes

The guard tracks box occupancy from what the human *types*. Only that tells a sitting line from a submitted one. `write_pty` classifies each human write with the pure `classify_human_input`:

| Write | Class | Effect on the box |
|---|---|---|
| Printable text, or a bracketed paste | `Content` | A line now sits in the box |
| Enter, Ctrl-U, Ctrl-C | `Submit` | The box is clear |
| Navigation, backspace, bare escape sequences | `Neutral` | Unchanged, except backspace and DEL, which adjust the count |

The pane keeps a running character count of the box (`input_box_len`, #171) and the `input_pending` flag. A line that the human backspaces to empty reads as empty again. Delivery reads this state. It does not look at output bytes.

**Why not an output-byte floor.** The first version compared output growth since the last keystroke with a fixed 24-byte "burst" floor. It failed in both directions:

- One keystroke's input-line redraw in a full-repaint TUI can clear the floor. So can the agent's own streaming output. A still-sitting line then reads as *submitted*, and the paste merge-submits it. This is the #111 loss.
- A short submit (an empty Enter, a short command) never clears the floor. The box then reads as dirty forever, and every later delivery waits in a 60 s hold.

A keystroke has neither ambiguity. An Enter is a submit, however few bytes it echoes. Ambient output never touches the flag. A test pins this (`output_growth_never_flips_input_pending`).

A bracketed paste (`ESC[200~` ... `ESC[201~`) is `Content` whatever newline it contains. A pasted line that ends in `\n` is not read as submitted.

### The hold

`hold_for_human_input` drives the pure `resolve_paste_gate(box_pending, held, max_hold)` on each poll:

- `Paste` when the box is clear, or clears during the hold.
- `Hold` while the human's line sits.
- `Abort` at the cap (`HUMAN_INPUT_HOLD_MAX`, 60 s).

The gate is a pure decision plus a testable loop, as the quiet backstop is (`should_hold_for_user` / `hold_until_quiet`). Tests must exercise the loop and not only the decision (#40).

On `Abort` the delivery pastes **nothing**. The delivery stays in the pane's queue and the drainer retries it (see `crates/loomux-engine/src/queue.rs`). A hold that clears is audited as `delivery-held-for-input`, and the delivery then proceeds.

### `last_user_input_ms` is stamped only on keystroke evidence (#496, #518)

`write_pty` also runs for xterm's automatic replies to a program's terminal queries (colour probes, focus reports, DA/CPR, #179). No human is present for those. They classify as `Neutral` with a zero occupancy delta. If they stamped the "last human input" clock, a pane that only ever emitted such replies would hold the clock at "now" forever. That one timestamp is read by the autonomous idle tick's quiet window, the stranded-flush guard, the submit retries and the Tier-1 confirmation. All four would wait on a human who never touched the keyboard.

`PtyManager::note_user_input` therefore stamps the clock only when both conditions hold:

1. The write came from a human origin (`human_origin`, #518). An unstated origin counts as human. Believing a human typed only ever makes loomux hold *more*.
2. The bytes show keystroke evidence: `Content`, `Submit`, or a nonzero delta (backspace, DEL).

The bytes check reuses the #179 classifier. It does not add a second one.

The cost is deliberate. Tab, Home/End, F-keys, Ctrl-A/E/W/K and mouse or wheel reports are `Neutral` with zero delta. A human who only scrolls with the wheel, or navigates a menu, does not refresh the clock. This is safe because the question guard releases on *state* and not on activity (see below), and the idle tick raises a notice and takes no action.

`input_pending` and `input_box_len` are not gated on the origin bit. They are written under the same `ptys` lock as the timestamp, so the pair cannot tear. Under-counting occupancy is the one direction the classifier never takes, because reading an occupied box as empty is the clobber #111 exists to prevent.

**Per-write completeness.** The classifier has no state between writes. A query reply that split across two `write_pty` calls would have its tail read alone, and could stamp the clock. This does not happen today. xterm sends a reply as one `onData` event, and the frontend writer splits only above 16 KiB. Even then the failure goes toward the old behaviour for that one write. The note is here so a future CLI reply pattern that defeats it is easy to find.

**The `phantom-input-gated` breadcrumb is throttled per pane.** The same `Neutral` zero-delta class reaches the gated branch on every write while a human uses a pane (arrow-key bursts, wheel scrolling). An unthrottled breadcrumb per write would flood and rotate the 2 MB `breadcrumbs.log`. `phantom_gate_tick` (pure, in `pty.rs`) emits at most one line per pane per 5 s and reports how many gated writes it coalesced. A throttle was chosen over limiting emission to agent panes. That limit would need the per-write hot path in `pty.rs` to reach into the agent registry, which is new coupling.

### Residuals and the #112 boundary

Occupancy is *inferred* from keystrokes. It is not read from the box. True box-occupancy detection is #112.

- **False negatives** (the dangerous direction): an editor mode where Enter inserts a *soft* newline. A bare `\r` reads as a submit. This is fenced to #112.
- **False positives** (availability only): a stuck `input_pending`. Esc-to-clear, Ctrl-W and Ctrl-K resolve to `Neutral`, so a box that the human emptied this way still reads as pending. The 60 s hold ends the stall. The delivery stays queued, and the human's next Enter, Ctrl-U or Ctrl-C clears the flag.

This is the paste-path guard only. The confirm-window semantics (`submit_confirmed`) are #112 and are not changed here.

## Attention routing (#6) and question detection (#40)

The human is the bottleneck. Attention routing shows *which* pane needs them, so they do not scan panes. A background loop (`start_attention`, 3 s tick) reads each pane's output tail. The pure `attention_tick` turns the readings into one `AttentionItem` per pane that needs the human, each with a reason. This note covers the `waiting` reason: the pane is parked on an interactive prompt. The pty reads live in `attention_inputs`, so the policy is testable with synthetic maps and no real CLI.

The frontend routes each item by `pty_id` to `Pane.setAttention`. That paints the header chip. A listener also mirrors the state onto a minimized pane's **dock chip**, so docking never hides a question.

### Scope: every pane, not only agent panes (#40)

`waiting` applies to *any* live pane, including a plain shell that the human opened by hand to run a CLI. Such a pane has no roster identity, so the roster scan never saw it. `run_attention` makes two passes:

1. `attention_tick` over the roster, for all reasons.
2. `plain_pane_attention` over every live pty that is not an agent (`PtyManager::live_ids`). It raises `waiting` only.

Plain-pane items carry only `pty_id`. They are keyed in the shared `attn_quiet` and `attn_waiting_ack` maps by a synthetic `pty:<id>` key. A plain pane acks by pty id (`orch_ack_attention_pty`). The frontend badges any pane by `pty_id`. Group-scoped surfaces (board-row highlight, desktop toasts) stay group-scoped by construction.

### The `waiting` heuristic

A pane is `waiting` when all three hold:

- Its output has been quiet past `ATTENTION_QUIET_MS` (4 s).
- There was no recent human keystroke.
- Its ANSI-stripped tail looks like a live interactive prompt (`prompt_wait_detected`).

Quiet and no keystroke together separate a *live* prompt from the same words scrolled past, or from a prompt the human is already typing into.

**The tail read is bounded, because it happens under the keystroke path's lock (#717).** `attention_tail` asks `PtyManager::output_tail_bounded` for the trailing `ATTENTION_SCAN_BYTES` (4096) and strips ANSI *after* the read returns. The old code cloned the whole ring (up to 256 KB) under the global `ptys` mutex and sliced 4 KB off the copy. That mutex is also taken by `write_pty` and `note_user_input` on every keystroke, and the pane's reader thread queues on it. What the detectors see is byte-identical either way, so no assertion on the scan's *output* can police the size. The functions take the raw reader as a closure, so a test can reach the size of the request, which is the only thing it can check.

### What the detector matches (#40)

`prompt_wait_detected` is `prompt_wait_match(..).is_some()`. It once matched only a selection glyph that starts an option line, a `1. yes` numbered menu, `y/n` tokens and a fixed list of permission phrasings. Two real question styles slipped past, and both the pane chip and the dock dot stayed dark:

- **Claude Code `AskUserQuestion`** marks the active option in reverse video. That ANSI attribute is gone after stripping, so the option has no glyph. Fix: match the menu **footer** (`enter to select`, `enter to confirm`, `use arrow keys`, `↑↓`, `↑/↓`), which survives stripping.
- **Copilot CLI** draws its `❯` pointer inside a bordered box (`│ ❯ Yes`). After trimming, the option line never *starts* with the pointer. Fix: strip a line's leading box frame or bullet before checking that a `❯`, `›` or `→` pointer *leads* it.

### Two signal tiers, to avoid a false-positive storm

The footer and pointer signals look like prose. Agents write about keyboard UIs ("use arrow keys..."), paste shell prompts (`demo ❯ npm run dev`) and echo breadcrumbs (`a › b`). A *finished* agent stays output-quiet with that text in its tail for a long time, so the quiet gate alone does not save it. The signals are split by how safe each is against prose:

| Tier | Signals | Where it is read |
|---|---|---|
| Structured | Numbered `y/n` menu, `y/n` tokens, stock permission phrasings | The last ~12 lines |
| Prose-like | Selection pointer, plain-English footer | Only the last ~3 non-empty lines. The pointer must also *lead* a de-framed line |

A live menu paints its pointer and footer last. A finished turn is followed by the CLI's redrawn idle input box, which pushes any earlier pointer or phrase out of the last-3 window. This rules out a mid-line glyph and a leading glyph in finished prose, such as a `❯ npm run dev` repro line or a fenced `❯` block above the idle box.

The matched signals are `yes-no-token`, `permission-phrase`, `numbered-menu`, `menu-footer` and `pointer-option`. Fixtures under `src-tauri/tests/fixtures/attention/` (see its `README.md`) hold the positives (Claude footer, Copilot footer, pointer on the last line, a multi-choice menu, a real Claude MCP-approval capture) and the finished-turn prose negatives (`fp-*`, `idle-input-box.txt`, `streaming-output.txt`). All of them run through the real `strip_ansi` -> `prompt_wait_detected` path (`prompt_wait_detected_fires_on_interactive_question_fixtures`).

### The `waiting` ack is sticky (`attn_waiting_ack`)

The `waiting` reason is recomputed from the screen on each scan. Without care, focusing a pane whose menu is still on screen would clear the chip, and the next 3 s scan would light it again. `ack_attention` (fired when the human turns to the pane) records the pane in `attn_waiting_ack`. That suppresses `waiting` for the pane **until its output next changes**. Then the menu was answered or the CLI repainted, the ack re-arms, and a new prompt flags again.

### Known limits

- The footer match is per line. A footer that wraps across rows in a very narrow pane will not match. A localized or reworded footer will not match either. The pointer and structured signals still cover most such cases.
- The quiet gate is load-bearing. A menu that keeps emitting bytes (a blinking cursor, a live countdown) never goes quiet and never flags. Today's static menus do go quiet.
- The last-3-lines anchor misses a **footer-less** menu whose pointer sits at the top with three or more options below it. The pointer re-enters the window when the human arrows down. Real menus ship footers, so this is a miss in the safe direction.

## Interactive-question paste guard (#420)

### The problem

Copilot and Claude Code show interactive questions as a TUI dialog: a numbered or radio-select menu, a y/n permission prompt, `AskUserQuestion`. The question is not text in the input box. So neither earlier guard sees it. The quiet backstop (#43) tracks keystroke recency. The box guard (#111) tracks keystroke content. A live menu is neither.

A programmatic delivery that lands while a dialog is up pastes harmlessly, because menus ignore stray text. But the submit **Enter** does not merge text as in the box case. It **selects** the highlighted option, usually the first. That is worse than losing the delivery. It answers a question with an answer nobody chose, and it steers the agent's turn.

### Detection: reuse the attention detector

`prompt_wait_detected` already answers "is a question on screen". It keys on stable structural markers (see above) and does not parse option text. It already covers Copilot's boxed pointer and Claude's reverse-video `AskUserQuestion`. The guard reuses it.

**Fixture provenance.** The Copilot-flavoured fixtures are hand-built approximations of its TUI style. They are not live captures. No real capture existed, and spawning a real Copilot CLI to get one is forbidden (CLAUDE.md constraint 3). To ground `has_numbered_menu` against reality, `claude-mcp-approval.txt` is a verbatim capture of Claude Code's MCP-approval dialog from a live session's audit log, respaced only (the audit logging collapsed whitespace runs). Its footer survived too, so it witnesses `has_numbered_menu` *together with* `has_menu_footer`. It is not a sole-signal witness. `copilot-multichoice-question.txt` is the sole-signal witness. It is synthetic, with the footer and pointer absent and the menu scrolled out of the last-3 window. The two fixtures are complementary.

**What the detector does not catch.** It is structural-marker-only by design.

- A **free-text ask** ("What should I name the new module?") carries no marker. A delivery lands on it, and the pasted text is submitted *as the answer*.
- A footer wrapped across rows in a narrow pane does not match.
- A CLI release that rewords its footer or phrasing silently drops that signal until the fixtures and the detector are updated.

The guard cuts the "silently pick the highlighted option" hazard for the menu and permission shapes it can see. It is not a general guarantee that loomux never types over a CLI's question.

### One predicate at every submit-equivalent write

A delivery presses Enter in more than one place: the stranded-text flush (#81/#84), the first submit, and the spaced retries (#98). The flush Enter is the *first* write a delivery makes, and a question that was already on screen would eat it. The spaced retries (`SUBMIT_RETRY_DELAYS`, +2.5 s and +7 s after the first Enter) fire in the window where Copilot most often paints a permission dialog after it processes a prompt. All of these sites share one mechanism, not one bespoke check each:

| Piece | Role |
|---|---|
| `question_hold_predicate(tail, pasted_text)` | The core decision, generic over the tail read, with no `PtyManager` bound into it. A test drives it with scripted closures, with no PTY and no app handle. This closes a gap where a test that disabled the old predicate still passed the whole suite |
| `wait_for_question_clear(...)` | Binds the predicate to a live pane. It reuses the generic `hold_for_human_input` loop. Cap: `QUESTION_HOLD_MAX` = 120 s, longer than the 60 s box cap, because reading and deciding a question takes more attention than submitting a typed line. Called at the pre-paste checkpoint, the pre-Enter checkpoint and each retry |
| `question_active_now(...)` | A one-shot snapshot for the stranded-text flush. A wait would be redundant there. If a question is active, the flush is skipped, and the pre-paste checkpoint right after it holds, aborts or queues |
| `flush_stranded_text(...) -> bool` | The flush's check *and* write as one function. A test that drives it against a real `PtyManager` proves the wiring, not only the decision |
| `should_flush_before_paste_now(...)` and `retry_gate(...)` | Named pure decisions, not inline `&&`s, so the flush suppression and the retry outcome cannot drift apart |
| `record_aborted_preenter_outcome(...)` | Records the outcome of a pre-Enter abort, so the next delivery's flush sees an unconfirmed prior outcome |

`PtyManager::register_fake_for_test` builds a real ConPTY pair with a trivial child. That lets integration tests drive these functions without a Tauri `AppHandle` and without a real agent CLI. A fake pane must not be able to leak a process. Its child must exit on its own, and on Windows it can join the same kill-on-close Job Object that production panes use. A panicking test then cannot orphan a process that holds the build directory open.

**Residual, stated plainly.** Nothing in the test setup proves that `deliver_prompt` itself calls `record_aborted_preenter_outcome` at its one call site. Deleting that line reddens no test. Nothing proves that the retry loop's `if !confirmed { ... }` wrap sits in the right place either. Both are code-review evidence only. The flush has no such gap, because its check and write are one function.

### Release is state-based, not activity-based

The first version released the hold on a human keystroke that landed after the hold began. That was wrong at both ends:

- **Not sufficient.** An arrow key that navigates the still-open menu classifies as `Neutral`. It still satisfied the old condition and freed the Enter into the open dialog.
- **Not necessary.** xterm's automatic terminal-query replies can stamp the keystroke clock with no human present (#179).

Human activity is therefore dropped from the decision. `question_hold_predicate` takes no input-related parameter. Only the detector that said the question was there can say it is gone: `prompt_wait_detected` reads false.

One false read is not trusted alone, because a redraw can miss the menu for one poll. Release needs `QUESTION_RELEASE_CONSECUTIVE_CLEAR_POLLS` (2) consecutive clear polls. This applies only after the hold has seen a question at least once (`ever_shown`). A checkpoint that starts clear releases on its first check, with no delay (`held_ms == 0` through the real `hold_for_human_input` loop).

Tightening the clock in #496 does not make release activity-based again. An arrow key in an open menu is still `Neutral` and is still not stamped. This is lighter than attention routing's ack and quiet-gate machinery. That machinery debounces a frontend *badge* over a long window. This guard needs only "is the menu still painted right now".

### Self-echo is excluded by content, not by byte count

The pre-Enter and retry checkpoints read the tail *after* loomux's own bracketed paste. A delivered prompt can contain text that `prompt_wait_detected` matches: `(y/n)`, "do you want to run", "1. yes". This is ordinary agent traffic, such as "copilot asked `Do you want to run npm test?` and I can't answer". Without a fix, the delivery would hold on **itself**. A re-send reproduces the same match, so the hold never clears.

Two earlier fixes used a byte-count growth baseline: snapshot the output total after the paste, and hold only if it grew. Both were wrong in the same way, and a scratch test against a real `PtyManager` showed it. A baseline is one number that marks one instant as "before". It cannot say "this delta is our paste and that delta is their dialog" when both arrive in the same window. In the canonical #420 timeline, loomux pastes, Copilot processes it, and paints a dialog while the paste is still settling. Whichever instant the snapshot takes, the dialog is either baked into the baseline (invisible forever) or the growth check passes for the wrong reason. Moving *when* the snapshot is taken cannot fix a comparison on the wrong axis.

The fix: `deliver_prompt` knows the exact text it pasted. `mask_own_paste(tail, pasted_text)` removes every tail line that equals one of the pasted lines (trimmed, lowercased, as `prompt_wait_detected` normalizes) *before* the detector runs. `pasted_text` is `None` at the pre-paste checkpoint, because none of our text is on screen yet. It is `Some(text)` at pre-Enter and at every retry.

- A paste whose own prose contains "(y/n)" masks itself to nothing.
- A dialog painted beside, during or after that paste survives masking, because its lines are not ours. No snapshot, settle wait or timing window is left.

**Limit.** Masking needs the tail to show our own lines closely enough to match after trim and lowercase. A CLI that re-wraps a long pasted line, or normalizes whitespace beyond trim, can leave an unmasked fragment of our own text. This failure is narrower and different from the byte-count one. It is not removed in principle. Tests: `mask_own_paste_removes_exactly_our_own_lines`, and a real-`PtyManager` test in which a dialog seeded beside a large paste holds, while the same paste alone does not. Provenance-based masking of loomux's own notices and prompts is in [question-gate-authorship.md](question-gate-authorship.md).

### Retries skip once the submit is confirmed

A confirmed delivery is done. Its Enter landed and its turn started, so nothing is left to retry. Running the retry loop and its question hold anyway would show a false "held: question pending" badge when the pane later asks an unrelated question. It would also hold the pane's delivery mutex for up to `QUESTION_HOLD_MAX` and block every delivery behind it. The retry loop runs only `if !confirmed`. The guard protects deliveries in flight. It does not watch panes for questions in general.

### No dead `unreachable!()` in thread code

`retry_gate` takes only the question decision and has two outcomes: `Write { held_ms }` and `SkipQuestionPending { held_ms }`. An earlier variant for "human typing" could never be reached, and its `unreachable!()` arm was a latent panic in a detached thread. Human-typing precedence now lives in the caller's own early `break`.

### Cost

An early version cloned the whole output ring (up to 256 KB) and ran `strip_ansi` on it every 250 ms for up to 120 s, at up to four sites per delivery. `PtyManager::output_tail_bounded` now reads only the trailing `QUESTION_SCAN_TAIL_BYTES` (4096) off the back of the ring's `VecDeque`. The cost is bounded and does not depend on how much the pane has printed.

### Latency

Holds stack. A delivery can wait for the human-quiet backstop (up to `USER_QUIET_MAX_HOLD` = 90 s), then the box guard (`HUMAN_INPUT_HOLD_MAX` = 60 s), then the question guard at the pre-paste and pre-Enter checkpoints (`QUESTION_HOLD_MAX` = 120 s each). The pre-paste step re-checks up to `PREPASTE_RECHECK_ROUNDS` (3) times. Retries add more exposure, bounded and only while `!confirmed`. In the worst case, where every condition re-triggers, the chain lasts many minutes. The per-pane delivery mutex is not FIFO on Windows, so deliveries that queue behind it each wait for the whole chain. Arrival order is owned by the delivery queue, not by this mutex, so a long hold never reorders deliveries.

### The autopilot-consent dialog is exempt by construction

`confirm_copilot_autopilot_dialog` *answers* one specific Copilot dialog on purpose. From outside, that looks like the hazard this guard prevents. It does not collide, for these reasons:

- The flush, pre-paste and pre-Enter sites run *before* the kickoff Enter that the autopilot dialog appears in response to. A fresh `--autopilot` pane shows a normal input box until that first submit.
- The confirm runs *after* that Enter. It is scoped to `copilot_autopilot_prompt_detected`, a narrower and differently anchored detector than `prompt_wait_detected`.
- The retries run after the confirm's watch window has ended. The confirm has either answered or given up.

Both orderings are recorded as a comment on `HeldReason::InteractiveQuestion` and at the confirm call site.

**Residual.** If the dialog appears late enough that the confirm's fail-soft window misses it, the retries now *hold* on it. Before the guard, a lucky blind retry might have consented past it. An unattended `--autopilot` pane can now stall at the dialog for up to `QUESTION_HOLD_MAX` and abort. This trades a rare stall for never landing a retry on the wrong option of some other dialog. That is the correct direction for the same reason as the rest of this guard.

## The question guard reads the composed screen (#534)

`termgrid::render_visible` composes the pane's **currently-rendered rows and nothing else**. A hold that the byte ring keeps asserting is released when that screen shows the question is gone.

`render_visible` is a separate function and not a flag. A history half in the same function would keep matching a scrolled-off question and bring the bug back. History is not filtered out afterwards. It is **dropped as it scrolls** (`Screen::keep_history`), so no caller can reach it by accident. The *parked primary screen* behind an active alternate screen is excluded too. `into_text` shows it on purpose, because a `get_output` reader wants the context a pager covers. It is by definition not displayed, so a "still on screen" reading must not see it.

### What the grid evidence can prove, and what it cannot

It can prove a **negative about the composition**: replay these bytes at this geometry, and the text is not among the cells. It cannot prove a negative about the human's screen. The replay starts mid-stream against a blank grid. Content painted before the window and never repainted is absent here and present there.

*Ordering* closes that gap. The guard replays `QUESTION_GRID_REPLAY_BYTES` (64 KiB). The ring detector reads the last `QUESTION_SCAN_TAIL_BYTES` (4 KiB) **of that same buffer**. The detector's window is a strict subset of the replay. So the paint that caused the hold is inside the replayed window, and a match the ring made but the screen does not hold was overwritten or scrolled. Both readings come from **one** tail read. A second read would sample another instant, and the guard would compare two screens and call the difference evidence.

Five things it still cannot see. They are stated and not mitigated:

- **A resize during the read.** Geometry is *required*, never defaulted. Without `size()` there is no grid evidence. `get_output` can fall back to 80x24, because a wrong width only re-wraps prose that a human reads. Here a wrong width moves characters between cells, and a re-wrapped `(y/n)` would read as absent. A resize *during* the window still composes old-width paint at the new width. That is narrow, brief, and happens with the human's own hand on the window.
- **Escape sequences the replay does not implement.** It is not a terminal emulator. A CLI that places a dialog with an unhandled sequence composes it wrongly.
- **Wide characters.** They take one cell here and two in the real pane. A CJK-heavy dialog can shift a row's trailing text.
- **A blind-start composition that was never painted over.** A screen with fewer than `GRID_MIN_RENDERED_ROWS` (2) non-empty rows is `Unreadable`, not clear (`trustworthy_composition`). A blank screen is not a clear screen. The floor is a row count, not a coherence check. A garbled but well-populated composition passes it.
- **A CLI whose resting screen is one line.** The floor assumes a boxed UI. Every CLI loomux drives paints at least an input box. A CLI that does not would compose to `Unreadable` forever. The feature then never engages for it, and the pane keeps the badge-only behaviour. This is the safe direction. If a CLI with a minimal prompt is ever added, revisit this assumption. The fix would be a content-based trust test and not a taller floor.

### The release rule

`question_shown` takes both readings. **The ring is the trigger. The grid can only release.**

| Ring | Grid | Reading |
|---|---|---|
| no match | not consulted | clear |
| match | `Unreadable` | hold |
| match | `StillRendered` | hold |
| match | `NotRendered` | **clear** |
| match | `IdlePrompt` | **clear** |

`NotRendered` is the change #534 made. `IdlePrompt` is a second release. The screen shows the CLI at an empty input prompt, so the matched text is not a question anybody can answer. It is its own variant because it is a different finding. `not-rendered` says the dialog went away. `idle-prompt` says there was never a dialog. The #903 reading, its limits and the bounded override are in [question-gate-authorship.md](question-gate-authorship.md).

The grid never *creates* a hold that the ring did not. That would add a false-positive class: screen content the ring had already scrolled past, such as a `❯ npm run dev` in prose that the CLI has not yet scrolled away. Strengthening detection with rendered rows remains possible and is not done here. The `match` rows with `Unreadable` or `StillRendered` are the pre-#534 behaviour. The match is spelled as the two readings that *hold*, so a new `GridEvidence` variant must pick a side at compile time. It does not inherit one by accident.

`NotRendered` needs **both** sub-readings to come back empty. They are OR'd toward safety. A false `NotRendered` is the expensive error. A false `StillRendered` is the cheap one.

- `prompt_wait_detected` over the rendered rows catches a dialog that the CLI repainted with other text than the ring matched.
- `match_still_rendered` looks for *this* match anywhere on screen. The detector's own last-12-lines rule is **chronological**. It is written for a stream where recent means last. On a *spatial* layout it would miss a dialog that sits above twelve rows of status line and input box. The comparison flattens whitespace, so a line that the ring saw as one write and the screen wrapped over two rows still counts as displayed.

### The needle is re-read in its own terms, and it is a type

The second sub-reading helps only if it can find the thing again. One needle for every match (the matched **line**) is unsound for one signal class, in the false-release direction.

`m.line` comes from `strip_ansi` of the byte ring. `strip_ansi` deletes cursor addressing. A CLI that repaints one row by cursor address yields a *concatenation of several frames* that was never on any screen. That needle can never be found on a clean grid.

- For the four token-bearing signals this is harmless. The token is short, stable across repaints, and checked first.
- For `pointer-option` it is fatal. The evidence of that signal is a **position** (a glyph that leads a line), so it has no token and falls through to the line search. The search fails for a menu that is plainly displayed. The pointer rule in `prompt_wait_match` reads only the last three painted lines, so a live menu above the input box and status chrome would make *both* sub-readings empty. The result is `NotRendered`, a release, and an Enter into a live menu. That is the #420 harm, reached by the one class that cannot defend itself.

Two changes fix this, and the second matters more:

- **`pointer_rendered` re-reads the signal itself, spatially.** It checks every rendered row, de-framed by the same `leads_with_pointer` rule the ring detector uses. One definition means the re-read cannot drift looser (holds open on prose) or tighter (releases into a live menu) than the detector it stands in for. The line search stays as an extra disjunct for both kinds. When the line is clean it is the most specific evidence. When it is a repaint artifact it fails, which can add a hold but never remove one.
- **`QuestionNeedle` is an enum, not an `Option<&str>`.** Encoding "no token" as `None` left the choice to a comment, and the comment was wrong. With named kinds, `match_still_rendered` must handle each one, and a new signal class cannot inherit the hole by defaulting. General rule: when a fallback is unsound for one member of a set, the set is the wrong type.

`menu-footer` is reported **before** `pointer-option`. Real menus paint both, and the reported match decides which needle the re-read gets. Among signals that fired on one dialog, prefer the one whose evidence survives recomposition. This cannot change the boolean (a disjunction). It changes only which evidence is recorded and re-read.

`mask_own_paste` runs on **both** readings. Our own pasted, not-yet-submitted text sits in the input box. There it is truly *rendered*, and stays rendered, unlike in the ring, where it scrolls out of the 4 KiB window. Without the mask, a brief that quotes "do you want to proceed" would answer "still displayed" about itself and strand its own delivery.

### Why this is a release and not another badge

An earlier argument against releasing was specific: from an append-only byte ring, a live dialog and an answered one that has not scrolled away are byte-identical, so no reading could justify a release. The composed screen is that reading. The asymmetry is unchanged. A prompt held too long is recoverable by a human who is told. An Enter that auto-answers a live consent dialog is not recoverable. That is why the release is fenced so narrowly.

Four things must all hold before an Enter follows a grid-driven release. They are **not four independent signals**. Two are re-samples of one signal class at a later instant. What they defend against is transients, which is a real and different property from independence:

1. Two **consecutive** clear polls. This makes ordinary TUI redraw churn safe by hysteresis, not by the grid. A poll inside a repaint (erased, chrome painted, dialog row not yet) genuinely composes clear, and two such polls in a row would release. The window is narrow. A fully erased screen is `Unreadable`, so the composition must be erased *and* have at least two rows painted *and* miss the dialog row, twice at 250 ms. `d4b_a_poll_landing_mid_repaint_is_survived_by_the_hysteresis_not_by_the_grid` pins that boundary and does not assert it away.
2. A composition that passed `trustworthy_composition`.
3. `write_admission` re-reads box occupancy **at the instant of the write** (#532), plus the pre-Enter `preenter_admission`. Box occupancy is an independent signal. The question half of that gate is not. `question_active_now` reads the grid too, because otherwise it would re-assert the hold the guard had just released. Its value is the later instant, not a second opinion.
4. The pre-Enter checkpoint re-derives all of the above after the paste. This is a re-sample too, and it matters because the paste can take seconds.

**The box conjunct is not re-derived inside the question predicate.** That is a decision. It is enforced twice by construction: the pre-paste loop breaks only on `write_admission(input_pending, question_active_now)`, and the pre-Enter gate is `preenter_admission`. A second derivation would be a second place to get `input_pending`'s precedence wrong. That signal must not veto things it has no standing over, because it latches true over an empty box (a bare `ESC`, a TUI line-clear, the CLI consuming the line, #536). One derivation, at the point of the write, is the shape this subsystem settled on.

**Scope.** Two other `prompt_wait_detected` consumers stay on the byte ring: the late-confirmation monitor (`LATE_MONITOR_QUESTION_SCAN_BYTES`) and the attention scan. Neither decides a *write*. One picks an audit disposition and the other raises a badge. Neither carries the harm that this evidence bounds.

### A typed command's own menu footer (#3930)

`prompt_wait_match_with_palette` releases one footer row, and only for one delivery: a typed command whose CLI row names that row as `command_palette_footer`. Today that is agy's `/fork`. The release is one row of the footer tier, exact after trimming and lowercasing. Every other signal still matches.

The released screens are these. The typed delivery's pre-Enter and retry checkpoints see the footer row among the last painted lines, the typed command's own row above it in the window, and no other question signal in those windows. A pointer option anywhere in the window still holds. Every other reader keeps `prompt_wait_match`. That includes the attention chip, the plain-pane reader and the pre-paste checkpoint.

### What the audit records (#513(c))

`delivery-aborted-question` once recorded `to`, `stage`, `held_ms` and `recheck_round`, and nothing about what the guard keyed on. A live incident (#513) held an inbound queue five times over 27 minutes, and its trigger is still unknown for that reason. Every question-guard record (`delivery-aborted-question`, `delivery-held-for-question` and the retry path's `submit-retries-skipped`) now carries `matched`:

| Field | Meaning |
|---|---|
| `signal` | Which detector rule fired (`yes-no-token`, `permission-phrase`, `numbered-menu`, `pointer-option`, `menu-footer`). The fastest way to spot a rule that misfires on prose |
| `line` | The normalized line it fired on, capped at `QuestionMatch::MAX_LINE`. Diagnostic only. It is a `strip_ansi` artifact, and nothing may *decide* on it |
| `grid` | `still-rendered`, `not-rendered`, `idle-prompt` or `unreadable`: whether the composed screen agreed |
| `idle_row` | Whether the CLI's own input prompt was on that screen (#903) |

Up to 200 normalized characters of pane content reach `audit.jsonl` this way. That is not a new exposure class. The same file already persists the **full text of every delivered prompt** and every queued payload. The new field is narrower: only question-shaped lines, only on a hold or abort, capped, lowercased and local.

`matched: null` is a real answer, not a missing field. On an abort record it means the outcome and the detector disagree, and that is itself the finding. `prompt_wait_detected` is defined as `prompt_wait_match(..).is_some()`, so there is one detector. The audit cannot describe a different detector from the one the guard used.

`delivery-aborted-recheck` carries `matched` too. That exit records `blocked_on: "question"` and used to say nothing about *which* question. The pre-paste loop runs up to `PREPASTE_RECHECK_ROUNDS` times. On that exit `matched` is **the last sighting within the whole attempt**. It may predate the final round, and it may sit beside `blocked_on: "box_occupied"`, the gate that actually ended the attempt. A later round that saw nothing does not erase it. On this exit the useful fact is that the pane had a dialog at some point during the attempt.

## Notices are not questions (#576)

This section and the four after it cover the masking and screen-reading rules around the question
gate (#420). The delivered-text records and their provenance rules are in
[question-gate-authorship.md](question-gate-authorship.md).

**The rule behind all of them.** The gate may be wrong in one direction only. A hold that should
have cleared is the cheap error: the ten-minute `QuestionStale` badge reports it. A release into a
live dialog is the expensive error: the Enter selects whatever is highlighted. Every mask and
every narrowing below fails toward the hold.

### Problem

`prompt_wait_detected` asks "does this pane look parked on a question". Orrerix's own notices are
text *about* questions. A notice that quotes a question lands in a pane as one line:

```
[orrerix] <agent> reports blocked: Copilot is asking "Do you want to run npm test? (y/n)" and I cannot answer it
```

That line satisfies two **structured** signals at once: `do you want to run` (permission phrase)
and `(y/n)` (yes/no token). The detector reads structured signals across the last twelve non-empty
lines, so a redraw of the input box does not push them out. A held pane emits no new output, so
nothing scrolls the text away. The gate latches and does not clear itself.

The gate's call sites run *before* the entry they consider has written anything, so
`mask_own_paste` has nothing of its own to mask. The offending text belongs to the **previous**
delivery.

**Why the composed-screen reading (#534) cannot cover this.** #534 lets the grid release a hold the
ring still asserts. Orrerix's own text is genuinely rendered, so both readings agree it is on
screen, and both are right. The text is not a question. That is a claim about *authorship*, and no
reading of the screen can make it.

### The fix

`mask_loomux_notices` drops rows that lead with the notice marker (`[orrerix]`, and the legacy
`[loomux]` spelling). It needs no per-pane state, so it reaches the outer drainer gate, which has no
`pasted_text`. Every reader of a live pane applies it: both readings inside
`question_hold_predicate_sampled`, the late-confirmation monitor's idle scan, and the two
attention-chip readers (`attention_tick`, `plain_pane_attention`).

The chip readers matter as much as the gate. The same notice satisfies the chip's "parked on a
question" test, and its quiet precondition *because* a held pane is idle. The chip then reports
`waiting on a prompt` about a question nobody asked. That is the worse error: the gate's latch
reaches the human at ten minutes, and a wrong chip reaches nobody and trains the human to ignore
chips.

The split is deliberate. `prompt_wait_detected` answers "is this question-shaped", never "whose text
is this", and `mask_own_paste` needs a per-call argument that signature lacks. **Callers mask and
the detector detects.** A new reader of a live pane must mask first, or it forgets.

### The marker is forgeable in one direction only

- **Through the app: not forgeable.** `notify::sanitize_pane_text` rewrites `[` to `(` and `]` to
  `)` in every untrusted field before it enters a notice.
- **Pane output: not sanitized at all.** An agent can print a marker row itself: echo a notice back,
  quote one in a summary, or be induced to by a hostile prompt.

A marker row is evidence that *someone wrote a notice-shaped row*, never proof that Orrerix wrote
this one. So the mask claims exactly what that supports: **the one row the marker leads, never the
rows around it.**

The rejected alternative is the tempting one. A terminal wraps one logical notice line into a
contiguous run of rows, so masking the whole run would also catch a `(y/n)` that wrapped onto row
two. The marker cannot support that. A run-mask gives any pane the power to delete the rows below a
row of its own choosing. A real permission dialog painted there would be masked into "no question",
and the Enter that follows answers it. That is the #420 harm, reached from pane output. Pins
(`questions.rs`): `e3_a_quoted_marker_row_must_not_hide_a_genuine_dialog_below_it` and
`e4_a_dialog_painted_directly_under_a_marker_row_still_latches`.

### Residual, stated rather than mitigated

- A notice that **wraps** keeps the tokens that landed past its first row.
- A marker row that has **scrolled off** leaves its continuation unmarked.
- A row that both leads with the marker and *is itself* the live question is masked. This is the
  one-row-wide false-release surface. It needs a CLI that prefixes its own dialog rows with the
  marker. An agent that prints the whole thing has printed prose about a dialog, not rendered one.

The first two are under-masks, in the safe direction. Closing them needs Orrerix to know *what* it
wrote into a pane, not only that a row claims it did.

## Masking on what Orrerix wrote, not on what a row claims (#576)

The marker rule asks "does this row look like a notice", and exactly one row of a wrapped notice
does. Widening it is the one thing that cannot be done. The mask needs a second kind of evidence:
a record of the text Orrerix actually pasted.

### The record

`DeliveredNotices` is a per-pane, bounded, drop-oldest record of the **marker-led lines Orrerix
pasted into that pane**. `deliver_now` writes it (`record_delivered_text`) right after
`write_bytes` returns `Ok`, the one place Orrerix's text becomes bytes in a pane.

- **A pane cannot add to it.** The delivery side writes it from the text Orrerix pasted. Pane
  output, the direction the marker is forgeable in, cannot reach it. The mask keys off the record,
  never off the marker, so an agent-printed marker row widens nothing
  (`e14_an_agent_printed_marker_row_widens_nothing`).
- **Only Orrerix's own framing goes in.** `loomux_authored_lines` keeps marker-led lines and drops
  the rest. Kickoff briefs, prompt bodies and the verbatim payloads of a coalesced flush stay out.
  Recording them would blind the gate to ordinary agent content
  (`e16_the_record_holds_loomux_framing_and_never_agent_payload`,
  `e11_a_coalesced_flush_payload_still_latches_the_gate_by_design`).
- **A producer must opt the notice in** (next subsection).
- **Written after the write, never before.** A record of text that never reached the pane would let
  the mask claim rows nobody wrote. That is the fail-open direction.

A line is claimable only when both phases are done: the producer has promised it, and a write has
delivered it. Marking without a write claims text nobody painted. A write without a mark claims text
an agent may have chosen.

### The door: marker-led is necessary, never sufficient

A marker-led line is Orrerix's **framing**, and framing can carry a field somebody else chose. Take
a notice that carries an agent-supplied `note` and is delivered *to that agent's own pane*. The
sanitizer maps `[` and `]` to parentheses and strips control characters. It leaves ordinary words,
`?`, `(`, `)` and `❯`, which are everything a dialog row is made of. With one tool call it makes
itself, one agent could:

1. put a line of its own choosing into its own pane's record;
2. print that line's head into its own pane;
3. let its CLI paint a permission dialog that is exactly the line's remainder.

The run reconstructs, the dialog rows are masked, the gate reads clear, and Orrerix presses Enter
into a live question. **One party, no coincidences, deterministic.** A notice that embeds an agent's
own text, such as a re-grounding notice that pastes its directive ledger, gives the same shape.

So entry to the record is an explicit promise by the producer, not a property of the text:

> Every span of this text was either composed by Orrerix or **called in** by an agent other than
> the pane's own occupant.

The door is default-closed. **Omission is the safe direction.** A producer that never opts in leaves
its notices on the marker rule, and a wrapped notice latches until `QuestionStale` reports it.
Forgetting costs a hold, never a release. **No producer opts a notice in today.** The notice record
stays empty, and only the session prompt record widens the mask.

Untrusted text also passes `notify::sanitize_pane_text` before Orrerix adds its prefix, so it cannot
carry a marker token. The token is what makes a line a notice, and the token is what the scrub
removes.

**"Called in by" is deliberately weaker than "authored by".** The check sees which agent made the
tool call. It cannot see who dictated the words, and one agent telling another what to report is
ordinary traffic with no attack signature. The promise is written as what the code enforces. A
producer that opts in must argue it for every field it interpolates.

### What the mask claims with the record

`mask_loomux_notices_with_record` keeps the marker rule and adds two rules that anchor in the record
alone:

- **R-wrap, a wrapped notice.** A run of rows that starts at the START of a recorded line and
  reconstructs it **to its end** is claimed whole. Rows are compared case-folded with whitespace
  runs collapsed. The boundary between rows may eat one space (word wrap) or none (hard wrap).
- **R-top, a marker that scrolled off.** Every reading is truncated at the **top** (the ring keeps
  the last bytes, the grid the last rows), so the first non-empty row of a reading is the one place
  a line can appear headless. There, and only there, a run may anchor mid-line, and it must still
  reconstruct the line to its end. Elsewhere nothing was truncated, so the rows above would have
  shown the head (`e15_the_record_claims_only_a_run_that_reconstructs_a_delivered_line`). The anchor
  must also clear `R_TOP_MIN_ANCHOR_CHARS` (24). Without a floor, a one-character fragment could
  carry a claim over everything below it. A genuine scrolled-off continuation is a full terminal
  row.

**Reconstruct-to-the-end is the whole safety argument.** A run that merely *starts* a recorded line
proves nothing about the rows after it, and claiming them would be the rejected run-mask. Because
the run must consume the remainder exactly, the last claimed row is the line's last row, and
whatever the pane painted below stays untouched. A live dialog under a genuine, recorded notice
still latches (`e13_a_dialog_under_a_recorded_marker_row_still_latches`). Every failure ends the run
and keeps the rows: a mismatch, a CLI-truncated echo, a short reading, a line past the length cap.

**The pane width is not consulted.** Predicting wrap points needs the pane's geometry and the CLI's
own re-rendering (prefixes, re-indents, hard or word wrap). Being wrong fails dangerously, because a
wrongly predicted run claims a row that is not ours. Reconstruction asks the safe question instead:
not "where would this wrap" but "is this row, verbatim, the next thing we wrote".

### Bounds

- A recorded line is capped at `DELIVERED_NOTICE_CHARS` (512). A longer line is truncated, which
  costs that notice its wrap masking and nothing else.
- The record is bounded per pane and across panes, drop-oldest, and only as deep as the mask can
  use: a line can be claimed only while it is rendered, and the detector honours structured signals
  across the last twelve non-empty lines.
- **In memory only, deliberately.** The record's one consumer is a mask over a live pane's rendered
  tail, so it is worth exactly as long as those rows are on screen. Persisting it would put
  agent-authored text in a second on-disk place with its own schema-version burden, to buy masking
  for rows a restarted pane has usually redrawn past. Losing it degrades to the marker rule alone.
  `e6_a_wrapped_notice_no_longer_latches_once_the_record_says_we_wrote_it` pins both halves.
- `question_hold_predicate_sampled` takes the record as a **required** argument. An empty record is
  legitimate (a pane never written to, or one a restart cleared), but it must be stated, not
  acquired by omission.

### Residual: proxy authorship

An opted-in line's *content* can be partly agent-authored. A peer can instruct an agent to put exact
words into a notice, and the producer's check (callership) passes. Authorship cannot be enforced
from inside this mechanism. If a producer opts in, and the pane's occupant prints that line's head
into its own pane and triggers a dialog whose rows are the remainder, the run reconstructs and the
dialog is hidden. `e14c_a_marked_relay_line_is_claimable_and_that_is_the_stated_residual` pins this
as a known case.

Two levers exist if the cost is judged too high. Both are subtractions, not fixes: **drop R-top's
mid-line anchor for marked lines** (shrinks the surface, gives up the scrolled-off half), or **stop
marking altogether** (the wrap residual stays open and `QuestionStale` reports the latch).

Two shapes were rejected, and both look attractive:

- *Refuse to claim a continuation row that is itself question-shaped.* This is vacuous. The rows the
  record exists to claim are the ones that carry `(y/n)` and `do you want to run`.
- *Record only notices with no agent-supplied field.* This guts the motivating case, where the
  question-shaped tokens **are** the quoted note. Masking such a notice's wrap claims agent-chosen
  text. The only question is whether the author also occupies the pane, and the door decides that.

## Multi-row notices are fixed at the producer, not the mask (#632)

**Problem.** The mask claims one row per marker. Some of Orrerix's own notices are **several rows**
and ride the pty, so every row past the first reached the tail the gate and chips read. The main
case is a coalesced flush (`queue::coalesced_flush_text`). The flush **is** the prompt, and each
constituent is introduced by a banner row (`----- 3/5 · from <sender> · 4m12s ago -----`). Orrerix
writes these itself, every time. This is #576's self-latch one row further down.

**The tension.** The obvious fix teaches the mask a block form: "a banner row and everything until
the next banner". That is the run-mask again, and it gives every pane the power to hide a live
dialog. The mask's claim stays: one row, leading marker only.

**The fix is at the producer.** Every row Orrerix *authors* leads with the marker, and the existing
one-row rule claims it with no new power:

- **The marker comes first.** The banner is `[orrerix] ----- 3/5 · from … -----`. `deframe` strips
  whitespace and `│ ┃ | * ● • ◆`, and **not** `-`, so `----- [orrerix] …` would lead with the dash
  and survive.
- **A bullet in a continuation row is `•`, never `-`**, for the same reason.

**Why constituent payloads stay unmasked and can still latch.** The flush pushes each constituent's
text verbatim. Three reasons, and the first settles it:

1. **It is ordinary pane content.** The payload is byte-identical to what the same entry would have
   pasted alone. Masking it would give the coalesced path a blindness to question-shaped text that
   no other path has: a new over-mask, not the removal of an old one.
2. **The only rules that could reach it are forgeable.** A positional rule ("everything after a
   banner") is the run-mask. A content rule makes the detector trust bytes an agent chose.
3. **The error it leaves is the safe one.** An unmasked payload row makes the gate hold when it might
   have cleared, and `QuestionStale` escalates at ten minutes.

**Enforced at both ends, because they fail differently.** `unmaskable_framing_rows(rendered,
payloads)` returns the rows of a rendering that the mask leaves and that are not verbatim payload.
It works *through* `mask_loomux_notices`, so it cannot drift from the rule it stands in for. The
drainer asserts it at the flush call site, with the constituents' text as the exemption, so what is
pinned is the **split**. It is a `debug_assert`: CI's test builds are debug, so an edit that adds an
unmarked row fails where it lands, while a release build never panics a live session over an outcome
whose worst case is a gate that holds too long. Pins (`holds.rs`):
`every_framing_row_of_a_coalesced_flush_is_maskable_but_the_payload_is_left_alone` (both directions)
and `a_forged_banner_row_buys_an_agent_exactly_one_row_and_never_the_payload_below`.

**Residual.** Unchanged from #576: a wrapped notice keeps the tokens past its first row, and a
scrolled-off marker leaves its continuation unmarked. Both are under-masks.

## A pointer glyph with nothing after it is a prompt, not a menu (#727)

**Problem.** Deliveries to a pane resumed from an earlier session queued behind "an interactive
question is on screen" and never flushed: 25 minutes over a visibly idle pane. The phantom question
was the CLI's own input box. Claude Code paints an empty box as a bare `❯` on its own row, and
`leads_with_pointer` read that as a menu's highlighted choice. Every `delivery-aborted-question`
audit record fired on that glyph, and none on a real dialog.

**Why nothing could clear it.** The glyph poisons both readings at once:

- **On the ring**, the glyph sits in the last painted lines by construction: it *is* what the CLI
  redraws underneath everything. The mechanism that saves other `❯` false positives (prose scrolling
  out of the last-three-lines window) cannot reach it. `strip_ansi` also deletes cursor addressing,
  so the glyph concatenates onto whatever was addressed next, producing a "line" that was never on
  any screen.
- **On the grid**, `pointer_rendered` scans every rendered row and finds the same bare glyph. So
  `grid_evidence_for` answered `StillRendered` for any `pointer-option` match on that CLI, and
  #534's one release (match plus `NotRendered`) was unreachable for this signal class.

A resumed pane's restored screen is static, so the latch is permanent: the hold ends only when the
pane dies.

**Fix.** The pointer must lead *content*. `leads_with_pointer` requires something other than framing
after the glyph (`is_frame_char` on both sides, so a boxed empty prompt `│ ❯   │` reads like a bare
one). This narrows the **signal**, not the guard. A highlighted menu choice points *at an option*,
and no dialog's selected option is blank.

**Rejected: widening the notice mask instead.** The ring's matched line was `❯ [orrerix] …`, so
masking a notice through a leading prompt glyph would also have cleared the repro. That fixes the
wrong layer. The ring is *allowed* to over-match (it is the trigger and the grid releases). The mask
is the security-sensitive surface, where a widening claims rows Orrerix cannot prove it wrote. And
the bare glyph would still pin the grid at `StillRendered` for every other `pointer-option` hold on
that CLI.

Pins (`questions.rs`): `f1` to `f4`. `f1` first pins the glyph inside the detector's pointer
window, so it cannot pass for the reason other `❯` negatives do. `f3` is the fail-safe direction. The
fixture `fp-resumed-agent-idle-prompt.txt` is the restored screen of the pane that wedged.

**Residual.** A CLI that paints its empty box with a *placeholder* (`❯ Try "fix the build"`) still
leads a pointer with content. The answer there is a narrower signal, not a wider mask. Claude Code
adopted this shape for its suggested next prompt, and #3426 closes it for a faint placeholder (last
section).

**The assumption this rests on, stated so a TUI change is a known break: a pointer and the option it
points at render on the SAME row.** That is what makes "nothing after the glyph" mean "this points
at no option". A CLI that paints the glyph on its own row above a multi-row option, or a wrap that
lands exactly at the glyph, would make a *live* menu read as an empty prompt. That is the expensive
direction, and the surface has moved before: a CLI changed its input box from `> ` to a bare `❯`.
The damage is limited because `pointer-option` is one signal among several, and `grid_evidence_for`
also reads `prompt_wait_detected` over the whole screen. Re-check this signal on a CLI upgrade; `f3`
is the test to widen.

## A pointer glyph leading Orrerix's OWN text is not a menu either (#820)

**Problem.** On a copilot 1.0.77 fleet, deliveries stranded often. The pane chip said *stuck behind a
question the user needs to answer* while the screen held only Orrerix's own prompt, unsubmitted in
copilot's input box. This is #727 with the box **full** instead of empty.

**Cause: the self-echo exclusion compared the wrong thing.** `mask_own_paste` keeps the detector
from reading Orrerix's own paste as pane content. Its rule was whole-line equality. A CLI does not
render our paste as our lines:

| What copilot paints | Why equality misses it |
| --- | --- |
| chevron composer input row: `❯ <our line>` | `❯` is a pointer glyph and not framing, so nothing strips it |
| framed composer (1.0.64+): `┃ <our line>`, re-wrapped, `┃ ` on **every** row | each row is a *fragment* of our line |
| transcript echo of the submitted prompt: `❯ <our line>` plus a right-aligned dim `HH:mm` | a prefix and a suffix the pasted line lacks |

One surviving row is enough. `leads_with_pointer` needs only `❯`, `›` or `→` leading the de-framed
row. The chevron composer supplies that outright. In framed mode a wrap boundary supplies it
whenever a brief's own prose puts an arrow at a row start (`red → green`, `main → beta10`).

**Why it latched.** The #727 mechanism. Nothing repaints an unsubmitted box, so the ring is frozen
on the row, `grid_evidence_for` answers `StillRendered` on every poll, and `NotRendered` is
unreachable. The capped hold runs out, the delivery aborts with the text stranded in the box, and
the queue drainer's own gate (`question_active_now`, which has **no** `pasted_text`) re-reads the
frozen screen forever. Claude Code is not hit: its composer prefix is `>`, never a pointer glyph.

**Fix: compare against the row the CLI actually paints.** `mask_own_paste` keeps its rule (mask only
what Orrerix pasted) and changes how a row is *recognised* as ours:

- **De-framed**, through the shared `deframe`, so a bordered composer is compared on its content.
- **Wrap-reconstructed**, through the `reconstructs_to_end` discipline the notice mask uses:
  contiguous, in order, from the line's start, to its END. A run that does not account for the whole
  line claims nothing.
- **Pointer-stripped, as a second attempt only, above an evidence floor**
  (`SELF_ECHO_MIN_POINTER_CHARS`, 24). A box border is decoration. A pointer glyph is the entire
  `pointer-option` signal, so stripping one has to be paid for. `❯ Overwrite` is our composer
  holding a one-word paste *and* a live dialog's highlighted choice, byte for byte. The floor is
  waived only where `dialog_header_above` finds no question row heading the block above: a real
  dialog's option list is headed by the question it asks, and a composer never paints one.

**#727 said the answer to this shape was "a narrower signal, not a wider mask". This takes the other
one, because the evidence differs.** #727's residual was a CLI *placeholder*, hint text Orrerix does
not author and cannot recognise. Here the text after the glyph is **ours**, known exactly. The mask
#727 declined to widen was the notice mask, whose entry can be partly agent-authored.
`mask_own_paste`'s input is the literal byte string `deliver_prompt` just pasted, unreachable from
pane output. Narrowing the signal is also *exhausted*: no shape separates
`❯ Review requested changes on PR #814…` from copilot's own
`❯ 2. this should reach the agent — please confirm you see this message? (Esc to stop)`, an
arbitrary-prose option. Authorship is the only discriminator left, and the mask has it.

**Second finding: the hold that strands is the one with no evidence.** Capped holds and aborts carry
`matched: {signal, line, grid}` (#513). The hold a human sits in front of lives in the queue
drainer, which re-arms the gate every `QUEUE_DRAIN_POLL` with no cap, and its
`delivery-held-in-queue` row said `blocked_on: "question"` and nothing else. So
`question_active_witnessed` returns the poll's own witness and the drainer threads it into
`hold_escalation_step`, from the same poll as the admission it annotates.

Pins (`questions.rs`): `g1` to `g9`, over fixtures reconstructed from cited copilot-cli sources
(agents never spawn a real CLI). `g5_every_captured_real_dialog_still_holds_with_a_delivery_on_screen`
re-runs every captured dialog through the new exclusion, because the mask is the argument that
changed.

**Residuals.**

- Readers that call `question_active_now` with no `pasted_text` can still latch on a paste stranded
  by some *other* cause: the pre-paste re-verify loop in `deliver_now`, `stranded_marker_action`,
  `flush_stranded_text`, and the queue drainer. Closing this generally needs a per-pane record of
  delivered *payload* text, which `loomux_authored_lines` refuses because it would hand an agent a
  row-deleting mask over its own pane. The `matched` field makes such a hold name itself.
  **`stranded_marker_action` is deliberately left alone.** It materializes the pane's
  `stranded_text`, so it *could* supply a `pasted_text` with no new record. That is why it is the
  wrong place to do it in passing: that gate feeds a **blind Enter** with no downstream net, so
  masking more of the screen there decides when Orrerix presses Enter into a pane it cannot fully
  read. That needs its own fail-closed argument.
- A delivery whose every line is shorter than `SELF_ECHO_MIN_POINTER_CHARS`, in a chevron composer,
  is still unmasked. The floor keeps the fix from being a hole.
- The transcript echo (`❯ <our line>` plus `HH:mm`) is not masked: the trailing timestamp defeats
  reconstruct-to-end. It is transient. Once the ring stops matching, `question_shown` is false
  whatever the grid says, and copilot's repaints push the row out of the window.

## The same rendering at the box gate, and the failure direction inverts (#821)

**Problem.** `box_holds_paste` normalized its tail with `normalize_prompt_text`, which flattens the
whole string. Copilot's framed composer draws `┃ ` down **every** row a paste wrapped onto. The
gutter lands *inside* the haystack, interleaved through the needle: the tail normalizes to
`"┃ line one ┃ line two"` against a paste of `"line one line two"`, and containment fails on text
that is plainly still in the box.

**Why this is worse than a wrong answer.** The only thing between a failed containment and a
confident `NotHolding` was a length test: a tail shorter than the paste reads `Unverifiable`.
Decoration **adds** characters, so a tail whose gutters defeated the containment is always *longer*
than the paste. The one safety net is bypassed by the thing that caused the miss. (The window is the
paste length plus `BOX_TAIL_WINDOW_SLACK`, so a paste wrapping past about 100 rows also pushes its
own start out of range. De-framing fixes that too. Widening the slack would not.)

**What it costs.** `stranded_marker_action` retires the stranded marker when the box reads
`NotHolding`, on the rule that nothing retires on an absence of evidence. A false `NotHolding` is
not an absence of evidence. It is **counterfeit evidence of an absence**, the one input that rule
does not defend against. The marker retires while Orrerix's text is still in the box:

- the Enter that would submit it is never pressed, so the strand becomes permanent;
- the next queue entry pastes on top of it and both submit merged;
- the audit records `TextGone` for a pane whose text is still there.

**The failure direction inverts, and that changes the fix.** In #820 the gate was the question
detector: under-masking is safe, over-masking releases an Enter. Here a false `Holds` or
`Unverifiable` costs a retry, and a false `NotHolding` costs the collision. **`NotHolding` is the
reading that must be earned.** The fix has two coupled parts.

**1. `normalize_deframed`, on BOTH sides.** It is `normalize_prompt_text` with each line `deframe`d
first, using the shared `deframe`. De-framing the tail alone is the tempting version and it is
*worse than the bug*. `is_frame_char` counts `*`, `•`, `●`, `◆` and `|` as framing, so a brief with a
markdown bullet list or table would lose those characters from the tail and keep them in the needle.
Every such paste would fail containment and read as a confident `NotHolding`. De-framing both sides
cancels it. The read-*sizing* sites (`tier1_scan_bytes`, `Tier1Scan::for_paste`) keep
`normalize_prompt_text` on purpose: they size a request, so an un-de-framed needle only asks for
more tail. **Sizing a request may be conservative. Measuring a comparison may not.**
`Tier1Scan::read` and both terms of `Tier1ScanCensus::measure` normalize the same way, because
`margin_chars` is a difference and is meaningful only while both terms measure the same kind of
string.

**1b. The de-framed route is ADDED to the flat one, never substituted for it.** `box_holds_paste`
runs both normalizations and holds if either matches. So **#821 can only ever add `Holds`
readings.** That is structural, not argued, which matters because the argued version was wrong twice
(see the residuals).

**2. `paste_echo_probe`: a partial match is never an absence.** De-framing handles the decoration we
know about. The probe covers decoration we do not, *without modelling it*. If the longest line of our
paste is in the window but the whole paste does not match, the text is evidently there and the
rendering is what we failed to read. The answer is `Unverifiable`, which counts as no evidence. That
holds for a trailing scrollbar `┃`
([copilot-cli#4009](https://github.com/github/copilot-cli/issues/4009)), a re-indent, or whatever
the next TUI release paints.

The probe comes from **one line**. A probe of "the first N characters of the needle" spans a row
boundary once N passes the first line, so it dies to the decoration it exists to detect. A backstop
that fails the way the thing it backstops fails is not one. It takes the longest line, truncates to
`PASTE_ECHO_PROBE_CHARS` (48) so a wrapping line probes only its first row, and is floored at
`PASTE_ECHO_PROBE_MIN_CHARS` (24) so short lines yield no probe rather than a coincidence-prone one.

**Why not `reconstructs_to_end`.** It verifies row *structure*, which is more precise and more
brittle. In #820 that brittleness was free, because a failed reconstruction under-masks and costs a
hold. Here it would manufacture the confident negative this change removes. **The shared thing is the
definition of decoration (`deframe`), not the instrument built on it.**

Pins (`delivery_confirm.rs`): `h1` to `h6`, for example
`h4_a_genuinely_consumed_box_still_reads_as_gone_and_still_retires` (the fix cannot buy safety by
eroding the repair) and `h6_de_framing_never_costs_a_match_the_flat_comparison_would_have_found`.
The fixtures exercise different routes (`h1`'s gutter matches only de-framed, `h6`'s pipe wrap only
flat, `h3`'s scrollbar neither) and are reconstructed from cited sources, not captured.

**Residuals.**

- **The probe can fail**, more narrowly than "a pane under 48 columns breaks it". It matches against
  `normalize_deframed` of the tail, so a *word-wrapped* boundary is fine. It fails where its span
  crosses decoration `deframe` cannot reach (a trailing scrollbar `┃`) or a HARD mid-word wrap, which
  splits one word in two. That case is **not a regression**: `normalize_prompt_text` flattened the
  break the same way, so it read `NotHolding` before and after. #821 moves two things, both away
  from the dangerous reading: the gutter case goes from `NotHolding` to `Holds`, and residual
  failures go to `Unverifiable`.
- **De-framing can lose a match the flat comparison found.** A wrap can push a mid-line `|` or `*` to
  a row start, so `deframe` strips it from the tail while the needle keeps it (`ps aux | grep …`
  wrapped before the pipe). The probe does **not** catch this: it samples the same needle line and
  fails the same way. An earlier bound ("only in a pane narrow enough to wrap a sub-24-character
  line") was wrong, because it came from the case where no probe is *formed* and says nothing about
  whether a formed probe *matches*. A wrap boundary falls inside the 48-character sample whenever the
  composer is under 48 columns, and a 25 to 47 column split is this product's premise. **The flat
  route catches it**, as `Holds` (1b). A narrower `deframe` that spares `*` and `|` would dodge both
  known shapes, but it would still be a case analysis and would mint a second notion of decoration.
- The premise comes from copilot-cli issue evidence, not a live capture. The fix does not depend on
  which composer a pane gets. It is about *any* per-row decoration, not about `┃`.

## Question-SHAPED text is not a question, and a hold owes a bound it can reach (#903)

The resumed-pane half of #903 (the session prompt record, the header veto, the override's Enter) is
in [question-gate-authorship.md](question-gate-authorship.md). This section is about text that merely
*reads* like a question.

**Problem.** Deliveries were parked behind "an interactive question is on screen" on panes where
nobody was asked anything. Resumed panes held 30+ minutes with four deliveries stuck, until a human
killed them. The human's report is the diagnosis: the detection is flaky and no question was asked.

**Cause: the detector matches text, and the grid confirms the same text.** Every signal in
`prompt_wait_match` is a substring. The *structured* tiers read the last **twelve** painted lines,
justified as tokens that "don't occur in ordinary prose". A finished turn's report sits in those
lines, and half the tokens are ordinary English:

| token | tier before #903 | what writes it |
| --- | --- | --- |
| `yes/no` | wide (12 lines) | "a yes/no confirmation", in any prose about a prompt |
| `waiting for your` | wide | "waiting for your review", a normal sentence |
| `press enter to continue` | wide | quoted from docs; `fp-prose-arrow-keys.txt` has pinned this false positive since #40 |
| `(y/n)`, `do you want to proceed` | wide | a reviewer quoting the detector it is reviewing |

#534's composed-screen reading cannot save any of it. Its only release is `NotRendered` ("the dialog
went away"), and the prose has not gone anywhere. The latch is #727's and #820's: a resumed pane's
screen is static, and the drainer's poll (uncapped, unlike `deliver_now`'s own holds) re-reads the
identical screen every two seconds forever.

### The fix, in three layers, weakest evidence last

#### 1. A quieter detector

The three sentence-shaped phrases move to a `prose-permission-phrase` tier read only from the **last
painted lines**, the two-tier rule the pointer and menu footer have used since #40, now applied to
the tokens it never covered. A live prompt paints its phrase last. Prose writes it mid-paragraph,
above the CLI's redrawn box. Punctuated UI structure (`(y/n)`, `[y/n]`, `do you want to proceed`,
`❯ 1.`, `1. yes`) stays wide, because it *is* structure.

This narrows the **signal**, not the guard, and it is deliberately small. The audit never recorded
which token fired on the live panes (the `matched` field post-dates them), so the tiering moves only
phrases whose prose shape can be argued from the string. Guessing more would be tuning against an
unmeasured population.

#### 2. An idle composer beats "still rendered"

`GridEvidence::IdlePrompt` is checked **before** `StillRendered`. A composed screen that shows the
CLI's own input prompt in its bottom `IDLE_PROMPT_TAIL_ROWS` (8) rows, **and** no menu structure,
releases the hold, with the matched text still on screen.

*"Its own input prompt"* means a prompt row holding **nothing** or **nothing but text Orrerix
pasted**. The second half is needed because `mask_own_paste` REMOVES the rows it claims. At
`deliver_now`'s pre-Enter checkpoint, the one that runs with a `pasted_text`, the mask deletes
exactly the row that proves a composer is on screen. Reading idleness from the masked screen alone
answered "no composer" for a composer holding our own brief, so the pre-Enter gate re-asserted the
false positive and aborted with the paste stranded. That is worse than the original bug.

`Composed { masked, with_paste }` is the fix, and it is not a second recognizer. A row present in
`with_paste` and absent from `masked` is *precisely* a row the paste mask claimed, so the mask's own
rules (deframe, wrap reconstruction, #820's pointer strip and floor) are reused verbatim. Everything
that asks "is a question displayed" still reads the masked view only. The two views differ by the
**paste** mask alone: both have had `mask_loomux_notices_with_record` applied, because that mask also
removes rows, and diffing against an unmasked screen would read one of Orrerix's own `[orrerix] …`
rows as "the composer". Authorship of the *composer* is the signal. Authorship of anything Orrerix
ever wrote is not.

**The composer is whatever THAT CLI paints.** A reading that requires a **prompt glyph** is a fact
about Claude Code, not about composers, and it breaks the generic-tool rule: the bug existed
*because* one CLI has a glyph and another does not. Copilot's 1.0.64+ frame paints `┃ ` on every
wrapped row and **no glyph**. There the pre-paste gate would release, the brief paste, the composer
read as "not a composer", and the pre-Enter gate abort with the paste stranded. The audit of every
composer render this repo has evidence for:

| CLI / composer | how it paints a held paste | glyph? | mask claims it? |
| --- | --- | --- | --- |
| Claude Code box | `❯ <text>` | yes | yes |
| copilot chevron | `❯ <text>` | yes | yes |
| copilot framed 1.0.64+ | `┃ <text>` on every row | **no** | yes |
| copilot framed + scrollbar | `┃ <text>  ┃` | **no** | **no** (#821's residual) |
| opencode | no capture exists in this repo | unknown | yes, by construction |

The opencode composer is genuinely unknown, because no agent has run `opencode` here, so a
shape-based reading would be a guess. Authorship is not a guess: a row the paste mask claimed is
Orrerix's own text, whoever painted it. So the general clause asks nothing about shape. Only the
**emptiness** clause, which has no paste to key on, still recognises by appearance.

**Widening the composer reading widened the conjunct.** Claude Code's `AskUserQuestion` highlights
with reverse video, so `strip_ansi` leaves **no pointer**, only numbered options and a selection
footer. Under a `!pointer_rendered` conjunct, that dialog above a composer holding our paste would
read idle and release an Enter into a live selection. The conjunct is `!menu_structure_rendered`:
pointer, numbered option, or selection footer. Only the *structural* signals, because a conjunct
keyed on `prompt_wait_detected` would veto every release this layer exists to make (the prose is on
the masked screen by definition).

**The #40 split, applied to the conjunct's tokens.** `NUMBERED_MENU_TOKENS` and `MENU_FOOTER_TOKENS`
occur in finished-turn output (`fp-prose-arrow-keys.txt`: prose describing a file picker). Read over
the whole screen, one such sentence in a transcript carried "menu structure" forever and vetoed the
release for the very class of pane #903 is about. The pointer has no such problem, since prose does
not produce a glyph leading content. So: **pointer whole-screen, tokens in the bottom
`MENU_TOKEN_TAIL_ROWS` (4) rows.** The margin is nil. The reverse-video dialog's footer sits in the
*last slot* the window reaches: four rows up, above a closing border, a one-row composer and one
chrome row. One more row below it and it falls out.

Two details the change turns on:

- **Position from `with_paste`, evidence from `masked`.** Where a row *is* on screen is a fact about
  the render, so the window is measured on the view that still has the composer. What may *count* as
  evidence is only what Orrerix did not write, so claimed rows are filtered out first.
- **Row-wise, not flattened.** A flatten would manufacture `enter to select` from "…press Enter"
  ending one row and "to select…" starting the next. Erring toward "a menu is up" is cheap in
  general, but not when the invented evidence keeps a pane wedged.

`IDLE_PROMPT_TAIL_ROWS` is sized against the chrome *below* the composer. At the pre-Enter checkpoint
the composer is however many rows the brief wrapped onto, and only its last rows must be in range,
with everything painted under them. The captures put that at one to three rows.

This inverts #534's asymmetry for one case, on purpose. Weighting toward holding is right when the
question is *"did the dialog go away"*, where absence of evidence is all there is. It is wrong when
the question is *"was this ever a dialog"*, because there the screen gives **positive** evidence
that it was not: a CLI showing an empty free-text composer is not blocked on an answer. This is
#727's move one layer up.

The reading is hard to satisfy, **for layer 2**. An unreadable composition answers `false`, so the
ring's word stands. A prompt row under a live menu answers `false`, because the menu clause is a
conjunct and reads the **masked** view (our own brief in a chevron composer would otherwise veto the
release on evidence Orrerix wrote, #820's trap). The release still rides
`QUESTION_RELEASE_CONSECUTIVE_CLEAR_POLLS` (two consecutive clear polls).

**The assumption, stated so a TUI change is a known break: a CLI does not paint a modal question and
a free-text composer at the same time.** Every dialog in the fixture suite replaces the box while it
is up. If one paints a question *above* a live composer, the menu clause still catches the
menu-shaped ones. `h3_every_real_dialog_still_holds_and_none_of_them_reads_as_idle` is the test to
widen.

#### 3. A bounded last-resort override

Layers 1 and 2 fix the false positives that can be *characterized*. The human reports the detector
is flaky in general, so layer 3 assumes the next one will be shaped differently. After
`QUESTION_HOLD_OVERRIDE_AFTER` (15 min) held on the **question** gate, with two consecutive fresh
reads that show a prompt row, the drainer pastes anyway. It uses the queued-flush header and writes
an audited `delivery-question-override` row that carries the witness, so the next narrowing has the
evidence this one lacked.

Every term is re-proved on the poll that acts on it. `question_override_admits` is pure and takes a
*streak of fresh reads*, not a latched flag. A pane that reads idle for ten minutes and then paints
a dialog is ineligible on the very next poll.

*Where the bound sits.* Longer than `QUESTION_HOLD_STALE_AFTER` (10 min), so the human is badged and
has five minutes to look before Orrerix acts for them. Shorter than
`QUEUE_STILL_QUEUED_NOTICE_AFTER` (30 min), so the queue moves before the generic "still queued"
notice is the first anyone hears of it.
`h6_the_override_bound_sits_between_the_badge_and_the_still_queued_notice` pins the ordering, not the
number.

**The override keys on the WEAK reading, and that is the design.** Layer 2 releases on
`idle_prompt_rendered` (a prompt row **and** no menu structure). Layer 3 counts its streak on
`idle_prompt_row_rendered` (the prompt row alone). **The strong reading would make layer 3 dead
code.** It is exactly what `grid_evidence_for` already answers `IdlePrompt` to, so a pane that
satisfies it is not holding. The two readings differ on one shape only: a prompt row with a
pointer-at-content above it. So the override is the time-bounded downgrade of layer 2's own
menu-absent conjunct, not "a second, sloppier idleness test".

Is that shape safe to act on? On the evidence, it is the #727/#820 family, not a dialog. Every CLI in
the fixture suite *replaces* its composer while a dialog is up, so a screen with both a composer and
a pointer-at-content row is a composer plus pointer-shaped **prose** (`fp-leading-pointer-prose.txt`,
`fp-fenced-pointer-block.txt`, #820's composer captures). Requiring the conjunct would disable the
last resort against the false-positive family it was built for.
`h9_the_override_keys_on_the_weak_reading_and_layer_two_on_the_strong_one` pins both readings on one
screen.

#### Why a wrong override is cheap: the pre-Enter gate first

The override can be wrong. The two error directions differ in cost, and the *order* of the defences
matters.

**The expensive failure is a stray Enter, not a stray paste.** A delivery into a live dialog does not
merge text. The Enter *selects* whatever is highlighted, and nothing can undo it. What stops that is
`deliver_now`'s **pre-Enter** `wait_for_question_clear`. For a delivery that was not granted an
override, it runs unskipped against the screen masked with that delivery's own paste. On a live
dialog it holds, caps, and returns `AbortedPreEnter` with the Enter withheld. The human then finds
the brief in the box: untidy and recoverable. For a delivery that *was* granted an override, the
grant carries to the Enter, re-proved on fresh reads at the override's own weak-idleness standard
(see the authorship note for why, and the residual it leaves).

That defence is real only because `Composed` keeps both views. Without it, the pre-Enter reading
could not see a composer holding our own paste and answered `StillRendered` for prose and dialogs
alike. Now a composer holding our text releases and a live menu above it still holds
(`h8_the_pre_enter_checkpoint_releases_our_own_paste_and_still_holds_a_real_dialog`, both
directions).

**A hold with no reachable bound is what #903 is.** The queue never moves, work silently does not
happen, and a human eventually kills the pane. That is the loss of the delivery *and* the pane *and*
the human's trust in every future hold badge. This is the trade `QUESTION_HOLD_STALE_AFTER` (#532)
made one notch weaker: it concluded that a byte ring could not justify *releasing a write*, only
badging. Here the evidence is the pane's composed screen, read fresh, twice, fifteen minutes into a
hold the human has been badged about. `write_admission` still checks the box first, and
`question_override_admits` refuses anything but `HoldQuestion`. So **#510's absolute is untouched: a
human's own typed line is never overridden, at any age.**

### Limits, stated

- **An unreadable composition still holds forever.** No trustworthy grid means no idleness to
  observe, so the veto cannot fire and the override has nothing to count. Releasing on no evidence is
  what this guard must never do. The badge (#532) is the channel.
  `h7_an_unreadable_screen_still_holds_and_that_is_the_stated_limit` pins it.
- **A CLI whose empty box is a *placeholder*** did not read as idle (#727's residual). #3426 closes
  it for a faint placeholder. One painted in a grey colour still holds.
- **The override can paste into a live menu, and can press Enter into one.** Layer 3's term has no
  menu-absent conjunct, so a CLI that paints a dialog *above* a live composer would satisfy it. The
  bound is the weak-idleness standard, re-proved on fresh reads at the pre-Enter checkpoint, not a
  second unconditional gate. The residual is in the authorship note. It is stated here so a reader
  deciding whether to widen the override knows which gate holds the line.
- **The idleness reading is inferred from authorship, not observed.** "The composer is on screen
  holding only our text" is inferred from the paste mask claiming a row in the tail window. A CLI
  that echoed our text somewhere *other* than its composer, such as a transcript echo low on the
  screen, would read the same. No capture does this. Re-check on a TUI upgrade.
- **A composer the paste mask cannot claim is invisible to this reading.** Copilot's scrollbar shape
  (`┃ <text>  ┃`) is the known case: the trailing bar defeats reconstruct-to-end.
  `h12_the_two_shapes_the_audit_does_not_close_are_pinned_as_limits` pins it, with an assertion that
  fails if the mask ever *starts* claiming those rows, so the limit is deleted and does not outlive
  its cause.
- **A dialog footer can escape the token read by either of two routes**, and the margin is nil in
  both. *Vertically*, a composer holding a multi-row paste consumes window slots, so a footer above
  it drops out of reach. *Horizontally*, a footer that wraps in a narrow pane is two rows, neither
  holding the whole token, and the read is row-wise. Flattening would catch it but would also
  manufacture `enter to select` out of two unrelated lines, and inventing evidence that keeps a pane
  wedged is the failure #903 *is*. The pointer clause is unwindowed and still catches every dialog
  that paints a pointer at content: every capture in the suite except the reverse-video
  `AskUserQuestion`. A window measured from the **composer's own top row** would close the vertical
  route. It is not taken, because the pre-paste checkpoint has no paste, so there are no claimed rows
  to anchor it on, and a refinement that works at one of two checkpoints is a second rule, not a
  better one.
- **An EMPTY composer that paints no prompt glyph is not recognised.** With no paste there is no
  authorship to key on, so this clause must read shape. "A row of nothing but decoration" cannot be
  taken, because a dialog's blank framed row is byte-identical (`claude-askuserquestion.txt` has one
  inside the tail window). Such a pane gets no layer-2 release and falls through to the bounded
  override, which is what a last resort is for.
- **The override cannot fire while the drainer is inside `deliver_now`.** The thread that blocks
  samples the bound. For the #903 shape this is moot: a permanently false-positive gate never admits,
  so the drainer never enters `deliver_now` and polls at `QUEUE_DRAIN_POLL` (2 s).
- **The release check rides the drainer, not the attention tick.** The drainer lives exactly as long
  as the queue is non-empty and re-reads the pane every two seconds with no cap. A second reader on
  the attention tick would duplicate that read for no coverage, and cadenced work owes a bound and a
  reason.

### Pins

`composer.rs`: `h1_the_repro_screens_match_the_detector_and_release_anyway` asserts its own
preconditions (the ring still matches by a wide-tier signal #903 did *not* demote, and the match is
still rendered), so the release can only be the new reading.
`h5_the_last_resort_override_needs_every_term_on_the_same_poll` is the override's truth table, and
`h8` covers the pre-Enter shape `h1` cannot. The fixtures' chrome is byte-verbatim from #727's live
capture. The replayed turn text is **reconstructed**, because the issue records the footer and the
empty box, not the turn's body. `c3b_still_rendered_loses_to_an_idle_composer_underneath_it`
(`questions.rs`) replaced a self-contradictory screen (an inline yes/no prompt above an empty
composer, a shape no TUI paints, since an inline prompt takes the cursor).

## The CLI's suggested next prompt is not the human's line (#3426)

**Problem.** After a turn, Claude Code writes a guess at the human's next prompt into its empty input
box as placeholder text: `❯ main is green now — rebase onto origin/main and re-run CI`. Nobody typed
it. As text, that row is a prompt glyph leading content, and every reading took it at face value:

- to the ring and to `pointer_rendered` it is a `pointer-option` row, a hold on its own;
- to `idle_prompt_row_rendered` it is a composer that is **not empty**, so #903's idle release
  (`GridEvidence::IdlePrompt`) never fires, whatever else matched;
- the override counts the same weak reading, so `question_override_admits` never gets the two idle
  reads it needs. The fifteen-minute bound was reachable in code and unreachable on the pane.

One pane was held thirty minutes that way, with `idle_row:false` on every poll. The match was
`prose-permission-phrase` on finished-turn prose still on screen, exactly the class #903's release
exists for. This is #727's placeholder residual, in the shape that section said to watch for.

**Why text cannot answer it, and what does.** A suggestion and a typed line are the same characters
in the same cells. What differs is how they are painted. Claude Code paints the placeholder with
chalk `dim`, which is SGR 2 (faint). While the terminal has focus, the first character is inverse
video instead: its block cursor. Typed input is painted at normal intensity. So the discriminator is
the **cell attribute**.

The other option was the CLI's own idle signal (a hook- or transcript-derived "turn ended"). It was
not taken. The guard's only idleness evidence is the rendered composer, and a "turn ended" signal is
per-CLI plumbing. Worse, it says nothing about whether a dialog is on screen *now*, which is the
question this guard exists to answer.

**Where it lives.**

- `termgrid` records two attributes per cell, faint and inverse, and exposes them only through
  `render_visible_styled`. It stays ECMA-48-only and knows nothing about prompts. `render_screen`
  and `render_visible` are byte-for-byte unchanged, and `render_visible_styled`'s characters joined
  **are** `render_visible` (pinned in `termgrid`'s own tests). The SGR parse reads the raw parameter
  body. A digit filter would read the `2` in `38;2;R;G;B` as faint, so every truecolour span would
  turn faint and a typed line in a theme colour would pass as a placeholder.
- `question_visible` is the composition `question_sample` reads. It clears one row, the **lowest row
  that leads with a prompt glyph**, and only when every content cell after the glyph is faint (the
  first cell may be inverse instead: the cursor). Any cell at normal intensity refuses, and a refusal
  leaves the row exactly as `render_visible` had it. So the change can blank one faint,
  prompt-glyph-led row (normally the composer) and can never create a hold. A dialog's highlighted
  choice (`❯ 1. Yes`) is painted at normal intensity, so a dialog that paints a pointer is the lowest
  glyph-led row and stays unchanged.

**What stays true.** #510's absolute is untouched. `write_admission` checks `input_pending` (the
keystroke record, not the screen) first. A composer holding anything at normal intensity still reads
as not idle, so the override never counts a typed line as an idle read. The ring is unchanged, so
this is still "the grid may only release".

**Limits, stated.**

- **A glyph-less dialog under any faint row led by a prompt glyph.** The rule's scope is "the lowest
  prompt-glyph row", because the composer sits below the transcript. It does not check what that row
  *is*. A dialog that paints **no** glyph, like the reverse-video `AskUserQuestion`, leaves the
  lowest glyph-led row somewhere above it. Any such row whose content is all faint is cleared: a past
  prompt, or a dim hint or tool-output line starting with `❯`, `›`, `>` or `$`. The strong reading
  still holds on the dialog's menu structure. The **weak** reading, the override's, turns true. That
  is the #903 override residual with one more way in. It needs all of these: fifteen minutes, badged
  for five, a glyph-less dialog up, and a faint glyph-led row within the tail rows above it. What
  keeps it closed is facts about today's screens, not the rule. Claude Code paints past prompts at
  normal intensity, and no capture in the suite has a faint glyph-led row above a glyph-less dialog.
  `residual_a_faint_prompt_row_above_a_glyphless_dialog_reads_as_an_idle_composer` pins the gap and
  fails if the residual ever closes, so the disclosure is deleted and not left behind.
- **A placeholder painted in grey rather than faint is not recognised.** Colour is a theme choice with
  no ECMA-48 meaning, so `termgrid` does not record it. Such a CLI keeps the earlier behaviour: it
  holds, and the badge and override are its channels.
- **Only the placeholder's first row is cleared.** A suggestion that wraps leaves its continuation as
  faint text below an empty composer. The release still fires on the empty composer.
- **The assumption to re-check on a TUI upgrade: the placeholder is faint and typed input is not.**
  Claude Code's shipped bundle is the source. A CLI that dims typed text would make this rule read a
  human's line as a suggestion. The rule only ever releases a question hold on that basis, never a
  box-occupied one.

**Pins** (`src-tauri/tests/orchestration/fork.rs`, through the production predicate and its witness,
with the grid built by `question_visible` from raw bytes):
`an_idle_pane_whose_box_holds_only_the_cli_suggestion_takes_the_delivery` (focused and unfocused
rendering; its positive control is that the same bytes through plain `render_visible` hold, so the
fixture really is the wedge), `the_incidents_prose_match_is_released_by_a_suggestion_only_composer`,
`a_line_the_human_typed_still_holds` (three shapes, including a typed line beside faint text),
`a_real_dialog_still_holds_with_a_faint_prompt_row_above_it` and the residual pin above. The SGR
parse is pinned inline in `termgrid`.
