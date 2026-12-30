//! Agent CLI probing: is a program on PATH, and which models does it offer?
//!
//! Most agent CLIs have no models API, but they document their model strings
//! in the `--model` section of their help text, so we run `<program> --help`
//! once (hidden, with a timeout), parse that section, and cache the result for
//! the app's lifetime.
//!
//! A CLI that can *enumerate* its models beats any parse of its own prose,
//! because it reports what the machine in front of the human is actually
//! configured for rather than what the vendor wrote in a help page. opencode
//! has one — `opencode models`, "List all available models from configured
//! providers" (<https://opencode.ai/docs/cli/>) — so that lives in
//! `ENUMERATORS` as DATA (the `CLI_CAPS` pattern): a second CLI gaining a list
//! command is a row there, not another branch in `probe_with`.
//!
//! The launcher merges whatever comes back with curated fallbacks, so a parse
//! miss degrades to suggestions rather than an empty dropdown.

use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const HELP_TIMEOUT: Duration = Duration::from_secs(8);

/// CLIs whose probe also runs `<program> --version` (#413 S5 review r2) —
/// DATA, the `ENUMERATORS` pattern, so a second CLI needing its version read
/// is a row here rather than a branch in `probe_with`. A CLI is listed only
/// where loomux decides something from the version: claude, whose per-pane
/// `--settings` file may carry a hook event only if the CLI knows it.
/// Every other CLI keeps its one or two runs.
const VERSION_PROBES: &[&str] = &["claude"];

/// The version a `--version` run printed: the first whitespace-separated token
/// shaped like `N.N[.N…]` (a leading `v` dropped). `claude --version` prints
/// `2.1.123 (Claude Code)`. `None` when no token has that shape — an
/// unreadable version is an unknown one, never a guess.
pub fn parse_cli_version(out: &str) -> Option<String> {
    out.split_whitespace().find_map(|tok| {
        let tok = tok.strip_prefix('v').unwrap_or(tok);
        let mut parts = tok.split('.');
        let first = parts.next()?;
        let rest: Vec<&str> = parts.collect();
        let numeric = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
        (numeric(first) && !rest.is_empty() && rest.iter().all(|p| numeric(p))).then(|| tok.to_string())
    })
}

#[derive(Clone, Serialize)]
pub struct CliProbe {
    /// The program ran and produced help output.
    pub available: bool,
    /// Model ids the CLI reported: its own enumeration where it has one
    /// (`ENUMERATORS`), otherwise parsed from the `--model` help section. May
    /// be empty, and the launcher merges curated suggestions either way.
    pub models: Vec<String>,
    /// Model id → context window in tokens, for the ids whose window the CLI
    /// itself printed beside them (#993 S8). Only pi's `--list-models` table
    /// carries one today ([`parse_context_windows_from_table`]), so every
    /// other CLI's map is empty — and an empty map is left off the wire
    /// entirely, which keeps their `probe_agent_cli` reply byte-for-byte what
    /// it was. Parallel to `models` rather than folded into it so the id list
    /// every existing reader takes stays a `Vec<String>`; an id with no entry
    /// here has no reported window, never a guessed one.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub model_context_windows: BTreeMap<String, u64>,
    /// The ids in `model_context_windows` whose window is a LOWER BOUND, not
    /// the exact count: the CLI printed it rounded, and the entry holds the
    /// bottom of that rounding interval ([`parse_token_count`]). A consumer
    /// labels such a window `reported-rounded` rather than `reported`. Every
    /// id here has an entry in the map; an id in the map but not here is exact.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub model_context_windows_rounded: BTreeSet<String>,
    /// The CLI's own version, read from `<program> --version` for the CLIs in
    /// [`VERSION_PROBES`] (#413 S5 review r2) and parsed by
    /// [`parse_cli_version`]. `None` for every other CLI, and for one whose
    /// version run failed — left off the wire then, so every other CLI's reply
    /// is byte-for-byte what it was. Read on the spawn path through
    /// [`cached_version`], never by running the CLI there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Human-readable failure reason when not available.
    pub error: Option<String>,
}

fn cache() -> &'static Mutex<HashMap<String, CliProbe>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CliProbe>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Extract model ids from a CLI's help text. Strategy: isolate the `--model`
/// option's description block, then collect quoted tokens plus bare tokens
/// that look like model ids (contain a digit, e.g. `gpt-5.2`,
/// `claude-sonnet-4.6`) and the literal `auto`.
pub fn parse_models_from_help(help: &str) -> Vec<String> {
    let Some(idx) = help.find("--model") else {
        return vec![];
    };
    // The block ends at the next option definition (a line whose first
    // non-space char is '-'), skipping the `--model` line itself.
    let mut block = String::new();
    for (i, line) in help[idx..].lines().enumerate() {
        if i > 0 && line.trim_start().starts_with('-') {
            break;
        }
        block.push_str(line);
        block.push('\n');
        if i > 14 {
            break;
        }
    }

    let mut out: Vec<String> = Vec::new();
    let mut push = |s: &str| {
        let s = s.trim();
        let ok = !s.is_empty()
            && s.len() <= 48
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
            && (s == "auto" || s.chars().any(|c| c.is_ascii_digit()) || !s.contains(' '));
        if ok && !out.iter().any(|x| x == s) {
            out.push(s.to_string());
        }
    };

    // Quoted tokens: 'fable', "gpt-5.3-codex".
    for quote in ['\'', '"'] {
        let mut rest = block.as_str();
        while let Some(start) = rest.find(quote) {
            let after = &rest[start + 1..];
            let Some(end) = after.find(quote) else { break };
            push(&after[..end]);
            rest = &after[end + 1..];
        }
    }
    // Bare model-ish tokens (digit + dash, so prose words don't match) and
    // the literal `auto` (copilot's pick-for-me value).
    for token in block.split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | ':' | ';')) {
        let t = token.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        if t == "auto" || (t.chars().any(|c| c.is_ascii_digit()) && t.contains('-')) {
            push(t);
        }
    }
    out
}

/// How one CLI enumerates its own models. Per-CLI differences live here as
/// DATA, the way `CLI_CAPS` carries the rest of them: adding a CLI that gained
/// a list command is a row, not a new code path.
struct Enumerator {
    /// The program name as probed (`probe_agent_cli` lower-cases before it
    /// looks anything up).
    program: &'static str,
    /// Arguments appended to the program. Constants only — never anything a
    /// caller supplied; see `run_cli`.
    args: &'static str,
    /// Parser for that command's stdout.
    parse: fn(&str) -> Vec<String>,
    /// Parser for the context windows the same stdout prints beside its ids,
    /// or `None` for a listing that prints none (#993 S8).
    windows: Option<fn(&str) -> ContextWindows>,
}

/// `opencode models` — "List all available models from configured providers"
/// (<https://opencode.ai/docs/cli/>). Deliberately WITHOUT `--refresh`: that
/// flag "[r]efresh[es] the models cache from models.dev" (same page), and a
/// background probe must not re-pull a remote catalog on the human's behalf —
/// the cached list is the one their own CLI would use anyway.
///
/// `pi --list-models [search]` (`SOURCE` `args.ts:196` at the pin in
/// `docs/design/pi.md`) is the second row. **HELP_TIMEOUT is 8 s; pi runs this
/// command under its own `AbortSignal.timeout(15_000)`** (`SOURCE`
/// `main.ts:864`) — its internal budget for a cold models.json refresh, not
/// ours. When a cold refresh loses our 8 s race the probe is killed mid-list,
/// the parse yields nothing, `probe_with` marks the answer incomplete and
/// `probe_cached` declines to cache it — so the picker keeps rendering only the
/// curated `[INHERIT_MODEL]` row and the NEXT probe retries, now against a
/// catalog pi has finished refreshing. Caching the miss would pin the worst
/// moment of the session for the rest of it, which is the same reason an
/// opencode `models` failure is never cached.
const ENUMERATORS: &[Enumerator] = &[
    Enumerator {
        program: "opencode",
        args: "models",
        parse: parse_models_from_list,
        windows: None,
    },
    Enumerator {
        program: "pi",
        args: "--list-models",
        parse: parse_models_from_table,
        windows: Some(parse_context_windows_from_table),
    },
    // `omp models --json` (#3983): one JSON document with each model's selector
    // and context window (`cli/models-cli.ts`). Never `refresh`, which forces a
    // catalog fetch.
    Enumerator {
        program: "omp",
        args: "models --json",
        parse: parse_omp_models,
        windows: Some(parse_omp_context_windows),
    },
    // `agy models` (#3919). Its layout is undocumented, so the parser reads the
    // slug column and no other, and the probe caches nothing it cannot read.
    Enumerator {
        program: "agy",
        args: "models",
        parse: parse_agy_models,
        windows: None,
    },
];

fn enumerator_for(program: &str) -> Option<&'static Enumerator> {
    ENUMERATORS.iter().find(|e| e.program == program)
}

/// Replace every ANSI escape sequence and control byte in one line with a
/// SPACE, so what is left is printable text with the removals still acting as
/// boundaries.
///
/// **Removing must never JOIN.** A tab is a control byte and a column
/// separator at the same time: delete it and `id<TAB>Human Name` becomes
/// `idHuman Name`, whose first token is `anthropic/claude-sonnet-4-5Claude` —
/// id-SHAPED but not an id, non-empty, and therefore promoted over the
/// help-parsed list and to the head of the human's picker (#939 review). The
/// same hazard applies to an escape sequence sitting mid-token. Substituting a
/// space instead makes one property structural: every id this module emits is a
/// verbatim whitespace-delimited token of the CLI's own output, never a
/// splice of two. The cost is the safe direction — a token interrupted by a
/// sequence splits into two unrecognisable halves and the line yields nothing.
fn plain_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // Swallow the sequence up to its terminating letter (CSI `m`, `K`,
            // …). An OSC string ends at BEL instead.
            for n in chars.by_ref() {
                if n.is_ascii_alphabetic() || n == '\u{7}' {
                    break;
                }
            }
            out.push(' ');
            continue;
        }
        out.push(if c.is_control() { ' ' } else { c });
    }
    out
}

/// The id shape every parser in this module emits: every `/`-separated segment
/// non-empty and made of id characters only. The empty segment is what rejects
/// a URL's `https://`, and a second `/` is accepted — an OpenRouter-style id
/// `openrouter/z-ai/glm-5.3-flash` is one id, not a prefix of one.
fn is_id_shaped(token: &str) -> bool {
    token.split('/').all(|seg| {
        !seg.is_empty() && seg.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | ':'))
    })
}

/// Parse a listing command's stdout into model ids: one `provider/model` id
/// per line, which is the shape opencode documents ("displays all models
/// available across your configured providers in the form of
/// `provider/model`" — <https://opencode.ai/docs/cli/>).
///
/// The docs state the id format but not the surrounding layout, so this models
/// no layout at all: each line is reduced to printable text (`plain_line`), its
/// first token is taken, and that token is kept only if it *is* an id.
/// Headings, spinners and progress chatter it has never seen are dropped, and a
/// wholly unfamiliar layout yields nothing — `probe_with` then leaves the
/// help-parsed list alone.
///
/// What this guarantees, and what it does not: **every id returned is a
/// verbatim whitespace-delimited token of the CLI's own output** — this cannot
/// splice two fields together, invent characters, or repair a broken one. It is
/// not a promise that every token it accepts is a model: a column header
/// literally reading `provider/model` would be accepted as one, because at that
/// point it is indistinguishable from an id, and the human sees it in a picker
/// beside real ids with the `custom…` escape still there. Erring that way is
/// deliberate — the parser is written against an unobserved layout, so it may
/// under-recognise, but it must never manufacture.
///
/// A CLI that listed bare ids instead would carry its own parser in its
/// `ENUMERATORS` row.
pub fn parse_models_from_list(out: &str) -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    for raw in out.lines() {
        let line = plain_line(raw);
        let line = line.trim().trim_start_matches(|c: char| matches!(c, '-' | '*' | '\u{2022}' | ' ' | '\t'));
        let Some(token) = line.split_whitespace().next() else { continue };
        if token.len() > 96 || !token.contains('/') {
            continue;
        }
        let is_id = is_id_shaped(token);
        if is_id && !models.iter().any(|m| m == token) {
            models.push(token.to_string());
        }
    }
    models
}

/// Each row of `omp models --json` as its `provider/id` selector and its context
/// window, if it states one. omp writes `{"models":[…]}`; the document is read
/// from the first `{`, so a notice printed above it does not lose the list. A
/// row whose selector is not id-shaped is dropped, and an unreadable document
/// yields nothing, which `probe_with` treats as an incomplete answer.
fn omp_model_rows(out: &str) -> Vec<(String, Option<u64>)> {
    let Some(start) = out.find('{') else {
        return Vec::new();
    };
    let Some(Ok(doc)) = serde_json::Deserializer::from_str(&out[start..])
        .into_iter::<serde_json::Value>()
        .next()
    else {
        return Vec::new();
    };
    let Some(models) = doc.get("models").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    models
        .iter()
        .filter_map(|m| {
            let id = m.get("selector").and_then(serde_json::Value::as_str)?;
            if !(id.contains('/') && is_id_shaped(id)) {
                return None;
            }
            let window = m.get("contextWindow").and_then(serde_json::Value::as_u64).filter(|w| *w > 0);
            Some((id.to_string(), window))
        })
        .collect()
}

/// The model ids `omp models --json` lists (#3983).
pub fn parse_omp_models(out: &str) -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    for (id, _) in omp_model_rows(out) {
        if !models.contains(&id) {
            models.push(id);
        }
    }
    models
}

/// The context window of each model `omp models --json` lists (#3983). The
/// figures are exact, so none is marked rounded.
pub fn parse_omp_context_windows(out: &str) -> ContextWindows {
    let mut windows = ContextWindows::default();
    for (id, window) in omp_model_rows(out) {
        if let Some(tokens) = window {
            windows.tokens.entry(id).or_insert(tokens);
        }
    }
    windows
}

/// `agy models` — one model per row, as a slug column then a label column. The
/// layout is not documented, so only the slug column is read. A header or a
/// label never passes `is_agy_slug`, so an unexpected layout yields nothing
/// rather than a label, the same rule `parse_models_from_list` states.
pub fn parse_agy_models(out: &str) -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    for raw in out.lines() {
        let line = plain_line(raw);
        let Some(slug) = two_space_columns(line.trim()).first().copied() else { continue };
        if is_agy_slug(slug) && !models.iter().any(|m| m == slug) {
            models.push(slug.to_string());
        }
    }
    models
}

/// A slug as `agy models` lists it: lowercase letters, digits and `-` `.` `_`,
/// with a digit or a `-` in it. A one-word header such as `model` fails the
/// second test, and `Model` fails the first.
fn is_agy_slug(token: &str) -> bool {
    token.len() <= 96
        && token
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.' | '_'))
        && token.chars().any(|c| c.is_ascii_digit() || c == '-')
}

/// Split one already-`plain_line`d table row into its columns: a run of two or
/// more spaces separates columns, and a SINGLE space never does — pi pads every
/// column to its width with `padEnd` before joining with two spaces
/// (`SOURCE` `list-models.ts:93-114`), so the run between two columns is two
/// spaces or more, and any shorter gap is part of a column's own value.
fn two_space_columns(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut cols: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < line.len() {
        if bytes[i] == b' ' && i + 1 < line.len() && bytes[i + 1] == b' ' {
            if i > start {
                cols.push(&line[start..i]);
            }
            while i < line.len() && bytes[i] == b' ' {
                i += 1;
            }
            start = i;
        } else {
            i += 1;
        }
    }
    if start < line.len() {
        cols.push(&line[start..]);
    }
    cols
}

/// Parse `pi --list-models` stdout into model ids (#2126 P4).
///
/// pi prints a two-space-padded column table — a header line
/// `provider  model  context  max-out  thinking  images`, then one row per
/// model sorted by provider then id, with `provider` and `model` as SEPARATE
/// columns (`SOURCE` `src/cli/list-models.ts` at the pin in `docs/design/pi.md`).
/// So the id is ASSEMBLED from the row's first two columns as
/// `{provider}/{model}` — what pi's own `--model` takes — rather than read out
/// of one token the way [`parse_models_from_list`] does.
///
/// Rule: the header is the first line whose first two whitespace tokens are
/// `provider` and `model`; every line AFTER it is `plain_line`d, split with
/// [`two_space_columns`], and kept only if both of its first two columns are
/// id-shaped ([`is_id_shaped`]). Lines before the header — pi's chalk-coloured
/// `Warning: errors loading models.json:` line above all — and the
/// `No models matching "…"` and `No models available. …` messages never reach a
/// column split at all, so they yield nothing; so does any post-header line
/// whose first two columns are not both ids.
///
/// The degrade direction is the module's own: under-recognise, never
/// manufacture. An unfamiliar line after the header is dropped, and an
/// unrecognised layout as a whole yields nothing, which `probe_with` treats as
/// an incomplete answer and leaves the help-parsed list alone.
pub fn parse_models_from_table(out: &str) -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    for (id, _) in pi_table_rows(out) {
        if !models.iter().any(|m| *m == id) {
            models.push(id);
        }
    }
    models
}

/// Parse `pi --list-models` stdout into model id → context window (#993 S8).
///
/// The rows are exactly [`parse_models_from_table`]'s — one row walk,
/// [`pi_table_rows`], feeds both, so every key here is an id the picker also
/// lists. The window is the row's cell under the header's `context` column,
/// read by [`parse_token_count`]; a header without that column, a row whose
/// column count differs from the header's (a cell that went missing would
/// shift every cell after it one column left), or a cell that does not parse
/// adds no entry. A repeated id keeps its first row's window, as the id list
/// keeps its first position.
pub fn parse_context_windows_from_table(out: &str) -> ContextWindows {
    let mut windows = ContextWindows::default();
    for (id, window) in pi_table_rows(out) {
        let Some(window) = window else { continue };
        if windows.tokens.contains_key(&id) {
            continue;
        }
        if window.rounded {
            windows.rounded.insert(id.clone());
        }
        windows.tokens.insert(id, window.tokens);
    }
    windows
}

/// What a listing said about its models' context windows: the two
/// `model_context_windows*` fields of [`CliProbe`], built together so an id
/// can never be tagged rounded without having a window.
#[derive(Default, Debug, PartialEq)]
pub struct ContextWindows {
    /// Model id → window in tokens (exact, or the lower bound for a rounded one).
    pub tokens: BTreeMap<String, u64>,
    /// The ids whose `tokens` entry is a lower bound read off a rounded spelling.
    pub rounded: BTreeSet<String>,
}

/// One context cell read back by [`parse_token_count`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct TokenCount {
    /// The exact count, or the lowest count pi could have printed this way.
    tokens: u64,
    /// True when the spelling was rounded, so `tokens` is a lower bound.
    rounded: bool,
}

/// Walk pi's `--list-models` table: every post-header row whose first two
/// columns are both id-shaped, as its assembled `{provider}/{model}` id plus
/// the parsed `context` cell where the table has that column and the cell is
/// aligned and readable. The rules are [`parse_models_from_table`]'s doc; this
/// is the one place they are implemented.
fn pi_table_rows(out: &str) -> Vec<(String, Option<TokenCount>)> {
    let mut rows = Vec::new();
    // Set on the header line: the header's column count, and the index of its
    // `context` column if it has one.
    let mut header: Option<(usize, Option<usize>)> = None;
    for raw in out.lines() {
        let line = plain_line(raw);
        let Some((width, context_col)) = header else {
            let mut tokens = line.split_whitespace();
            if tokens.next() == Some("provider") && tokens.next() == Some("model") {
                let cols = two_space_columns(&line);
                header = Some((cols.len(), cols.iter().position(|c| *c == "context")));
            }
            continue;
        };
        let cols = two_space_columns(&line);
        let (Some(provider), Some(model)) = (cols.first().copied(), cols.get(1).copied()) else {
            continue;
        };
        if is_id_shaped(provider) && is_id_shaped(model) {
            let window = context_col
                .filter(|_| cols.len() == width)
                .and_then(|i| cols.get(i))
                .and_then(|cell| parse_token_count(cell));
            rows.push((format!("{provider}/{model}"), window));
        }
    }
    rows
}

/// Read one of pi's printed token counts back into a number (#993 S8).
///
/// pi prints the count with `formatTokenCount` (`SOURCE`
/// `src/cli/list-models.ts:14-24` at the pin in `docs/design/pi.md`; the same
/// function is `DIST` `dist/cli/list-models.js:10-20` in the installed build):
/// below 1,000 the raw integer (`512`); otherwise the count in thousands or
/// millions with a `K`/`M` suffix — as an integer when it divides exactly
/// (`200K`, `1M`), and **rounded to one decimal place otherwise** (`toFixed(1)`:
/// 262,144 prints `262.1K`, 1,048,576 prints `1.0M`).
///
/// So an integer spelling is exact. A one-decimal spelling is not, and is
/// read as the **lower edge of its rounding interval**, tagged `rounded`:
/// the printed value minus half a printed tenth (50 tokens for `K`, 50,000
/// for `M`) — `262.1K` → 262,050 — clipped to the suffix's own floor. pi only
/// takes the `M` branch at 1,000,000 or more and prints exactly 1,000,000 as
/// `1M`, so a rounded `M` spelling means at least 1,000,001; likewise `K`
/// against 1,000. That clip is what decides `1.0M` → 1,000,001 and
/// `1.0K` → 1,001 (the unclipped edge would be 950,000 and 950). The
/// direction is the decision (#993 S8): this window feeds the compaction
/// threshold, where an understated window compacts a little early — safe —
/// and an overstated one lets the CLI's own emergency compaction fire first.
/// Reading the spelling at face value would overstate by up to that
/// half-tenth (1,050,000 prints `1.1M`); only for `1.0K`/`1.0M` does face value
/// fall below every count that prints it.
///
/// The edge is never above the real count. `toFixed(1)` picks the tenth
/// nearest the double `count / unit`, so that double is at least the unclipped
/// edge divided by `unit`; the double is within half an ulp of the exact
/// quotient, which scaled back by `unit` is far below one token; and the edge
/// and the count are both integers — so `count >= edge`. The clip is the
/// branch condition plus the exact-integer case. It is also TIGHT to within one
/// token: the smallest count printing each rounded spelling is the edge or the
/// edge plus one (plus one where the lower tie itself rounds down in binary —
/// 1,950,000 prints `1.9M`, so `2.0M` starts at 1,950,001).
///
/// Everything else — a second decimal, a decimal without a suffix, a sign, a
/// separator, an unknown suffix, an empty cell — is `None`, and so is a count
/// of `0`: a window of no tokens is not one, and a later percentage would
/// divide by it.
fn parse_token_count(cell: &str) -> Option<TokenCount> {
    let (number, unit) = match cell.as_bytes().last()? {
        b'K' => (&cell[..cell.len() - 1], 1_000u64),
        b'M' => (&cell[..cell.len() - 1], 1_000_000u64),
        _ => (cell, 1u64),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let count = match number.split_once('.') {
        None if digits(number) => {
            let tokens = number.parse::<u64>().ok()?.checked_mul(unit)?;
            TokenCount { tokens, rounded: false }
        }
        // A decimal only ever rides a suffix, and toFixed(1) prints exactly one digit.
        Some((whole, tenth)) if unit > 1 && tenth.len() == 1 && digits(whole) && digits(tenth) => {
            let tenths = tenth.parse::<u64>().ok()? * (unit / 10);
            let printed = whole.parse::<u64>().ok()?.checked_mul(unit)?.checked_add(tenths)?;
            // A rounded spelling never names exactly `unit` (that prints as the
            // integer `1K`/`1M`), and its branch needs `count >= unit` — so
            // `unit + 1` is a floor the half-tenth edge must not go below.
            let edge = printed.checked_sub(unit / 20)?.max(unit + 1);
            TokenCount { tokens: edge, rounded: true }
        }
        _ => return None,
    };
    (count.tokens > 0).then_some(count)
}

/// Run `<program> <args>` without a console window, bounded by a timeout.
///
/// `stdin` is `None` for a probe that only reads the CLI's output, and
/// `Some(line)` for one that has to ask a question first — `modelwire.rs`'s
/// list-models control request is the only caller that does, and it is why this
/// is `pub(crate)` rather than private. Sharing it rather than copying it is
/// deliberate: the fresh-PATH resolution, the hidden-window creation flag, the
/// two drain threads and the deadline poll are the parts that are easy to get
/// subtly wrong on Windows, and a second copy would be a second place to fix
/// each of them.
///
/// The payload is written and stdin is then CLOSED, which is what tells a CLI
/// reading a `stream-json` input stream that no more requests are coming. It is
/// written after the drain threads are already running, so a CLI that answers
/// before it has read the whole request cannot deadlock against a full stdout
/// pipe — though in practice the payload is a single short line, far inside the
/// pipe buffer.
pub(crate) fn run_cli(program: &str, args: &str, stdin: Option<&str>) -> Result<String, String> {
    // The program name is interpolated into a shell line on Windows (npm
    // shims are .cmd files that CreateProcess can't exec directly).
    if !program.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("invalid program name".into());
    }
    // `args` is only ever a literal (`--help`) or an `ENUMERATORS` row, both
    // compile-time constants — this checks that rather than trusting it, so
    // the shell line above stays obviously safe if a row is ever added.
    if !args.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' ')) {
        return Err("invalid probe arguments".into());
    }
    #[cfg(target_os = "windows")]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut c = Command::new("cmd");
        c.args(["/C", &format!("{program} {args}")]).creation_flags(CREATE_NO_WINDOW);
        c
    };
    #[cfg(not(target_os = "windows"))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-lc", &format!("{program} {args}")]);
        c
    };
    // Fresh PATH: a CLI installed after loomux started must still probe as
    // available (its dir is already in the registry PATH).
    if let Some(path) = crate::winpath::fresh_path() {
        cmd.env("PATH", path);
    }
    let mut child = cmd
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    // Drain both pipes on threads (help can exceed the pipe buffer) while
    // we poll for exit with a deadline. Stderr matters for diagnosis: the
    // shell's "not recognized" complaint lands there.
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stdout.read_to_string(&mut buf);
        buf
    });
    let mut stderr = child.stderr.take().unwrap();
    let err_reader = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stderr.read_to_string(&mut buf);
        buf
    });
    // After the drains are live, never before: a write that blocked on a full
    // stdout pipe with nobody reading it would hang until the deadline.
    // Dropping the handle closes stdin, which is the EOF a stream-json reader
    // waits for before it will exit.
    if let Some(payload) = stdin {
        if let Some(mut pipe) = child.stdin.take() {
            use std::io::Write;
            // A failed write is not fatal on its own — the CLI may have exited
            // first, and the reply (or the absence of one) on stdout is what
            // the caller actually reads.
            let _ = pipe.write_all(payload.as_bytes());
            let _ = pipe.write_all(b"\n");
            let _ = pipe.flush();
        }
    }
    let deadline = Instant::now() + HELP_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = reader.join().unwrap_or_default();
                if out.trim().is_empty() && !status.success() {
                    let err = err_reader.join().unwrap_or_default();
                    let first = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
                    if first.contains("not recognized") || first.contains("not found") {
                        return Err(format!("'{program}' was not found on PATH"));
                    }
                    return Err(format!(
                        "`{program} {args}` failed (exit {:?}){}",
                        status.code(),
                        if first.is_empty() { String::new() } else { format!(": {first}") }
                    ));
                }
                return Ok(out);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    return Err(format!("`{program} {args}` timed out"));
                }
                std::thread::sleep(Duration::from_millis(60));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// The probe itself, with process spawning factored out behind `run(program,
/// args) -> stdout` so the strategy can be tested without spawning an agent
/// CLI (constraint 3 — a real spawn burns the human's credits, and tests never
/// get to make that trade).
///
/// Two properties are structural here rather than asserted at a call site:
///
/// - **`--help` alone decides availability.** An enumerator that fails, times
///   out, or prints something unrecognisable must never turn an installed CLI
///   into a missing one — the launcher refuses a whole launch on `available:
///   false`.
/// - **Only a non-empty enumeration replaces the help-parsed list.** So the
///   failure path is exactly today's behaviour, not a worse one.
///
/// Returns the probe and whether it is COMPLETE: false when a CLI that has an
/// enumerator got nothing out of it, which is a degraded answer the caller
/// declines to cache — see `probe_agent_cli`. The `CliProbe` handed to the
/// frontend is unchanged either way; completeness is a caching fact, not a
/// wire field.
fn probe_with(program: &str, run: impl Fn(&str, &str) -> Result<String, String>) -> (CliProbe, bool) {
    let help = match run(program, "--help") {
        Ok(help) => help,
        Err(e) => {
            let probe = CliProbe {
                available: false,
                models: vec![],
                model_context_windows: BTreeMap::new(),
                model_context_windows_rounded: BTreeSet::new(),
                version: None,
                error: Some(if e.contains("cannot find") || e.contains("not found") || e.contains("os error 2") {
                    format!("'{program}' was not found on PATH")
                } else {
                    e
                }),
            };
            return (probe, false);
        }
    };
    let mut models = parse_models_from_help(&help);
    let mut windows = ContextWindows::default();
    let mut complete = true;
    if let Some(en) = enumerator_for(program) {
        // A second subprocess, on the blocking pool and under the same timeout
        // as the help run.
        let out = run(program, en.args).ok();
        let listed = out.as_deref().map(en.parse).unwrap_or_default();
        complete = !listed.is_empty();
        if complete {
            models = listed;
            // Windows come from the same listing as the ids or not at all: an
            // incomplete listing leaves the help-parsed ids, which carry none.
            if let (Some(parse_windows), Some(out)) = (en.windows, out.as_deref()) {
                windows = parse_windows(out);
            }
        }
    }
    // A third run only for a `VERSION_PROBES` CLI, under the same timeout. A
    // failed or unreadable one leaves the probe INCOMPLETE, for the reason a
    // failed enumeration does: caching "version unknown" would keep a gate
    // closed for the rest of the app run over one slow start.
    let mut version = None;
    if VERSION_PROBES.contains(&program) {
        version = run(program, "--version").ok().as_deref().and_then(parse_cli_version);
        complete &= version.is_some();
    }
    let probe = CliProbe {
        available: true,
        models,
        model_context_windows: windows.tokens,
        model_context_windows_rounded: windows.rounded,
        version,
        error: None,
    };
    (probe, complete)
}

fn probe_uncached(program: &str) -> (CliProbe, bool) {
    // No stdin: this probe only reads what the CLI prints unprompted.
    probe_with(program, |program, args| run_cli(program, args, None))
}

/// Probe an agent CLI (availability + model list). COMPLETE probes are cached
/// for the app run; failures and partial answers are NOT — a CLI installed
/// while loomux is running must become launchable on the next probe (spawns
/// already see it via fresh-PATH resolution), and by the same argument an
/// opencode whose `models` run failed — a network blip, a provider configured
/// or `opencode auth login` completed a minute later — must be able to report
/// its real list without a restart. Caching the degraded list would pin the
/// worst moment of the session for the rest of it.
///
/// The cost of not caching it is one extra pair of subprocess runs per probe
/// call for a CLI that keeps failing to enumerate — bounded by the same
/// timeout, off-thread, and rare in practice because the launcher memoizes its
/// own probes per app run too.
///
/// Off-thread (#746 — `crate::blocking::run_blocking`, P1 of
/// `docs/design/performance.md`). On a cache miss this spawns the agent CLI with
/// `--help` and poll-joins it for up to eight seconds, which Tauri ran on the
/// webview thread: the longest single stall any command in the census could
/// produce, and a process spawn there besides (INV-2). A CLI with an
/// `ENUMERATORS` row spends a second such run on its list command, so its
/// worst case is two timeouts, not one — off-thread, once per app run, and
/// bounded either way.
///
/// **Reentrancy — an interleaving accepted, not a guard.** The cache lock is
/// taken twice, released between, and off-thread two probes of the same program
/// can therefore both miss it and both run `--help`. That is deliberate rather
/// than overlooked. The probe only READS the machine — PATH, and for an
/// `ENUMERATORS` CLI the providers that machine has configured — so both
/// computations agree and the second `insert` overwrites an identical value;
/// in the one case they could differ (a provider list that changed between the
/// two runs) both answers are equally current, so keeping the later write is
/// right rather than merely harmless. The whole cost of the race is one
/// duplicate subprocess, once per CLI per session. Holding the lock across `probe_uncached` would fix
/// a non-problem by creating a real one: the launcher probes several CLIs to
/// build its picker, and serializing them behind one lock would turn N
/// independent eight-second worst cases into their SUM — the exact stall this
/// conversion exists to remove, moved rather than deleted.
#[tauri::command]
pub async fn probe_agent_cli(program: String) -> CliProbe {
    crate::blocking::run_blocking(move || probe_cached(&program)).await
}

/// The body of [`probe_agent_cli`], callable from a thread that is not serving
/// a command — the #1020 startup sweep warms this cache so the launcher's first
/// paint does not wait eight seconds for a `--help` run it could have had
/// already. Every rule above (what is cached, what is not, the accepted
/// interleaving) is this function's; the command is the delegation wrapper.
///
/// Blocking: never call it from the webview thread. `probe_agent_cli` is the
/// path that owns that concern.
pub(crate) fn probe_cached(program: &str) -> CliProbe {
    let program = program.trim().to_lowercase();
    if let Some(hit) = cache().lock().unwrap().get(&program) {
        return hit.clone();
    }
    let (probe, complete) = probe_uncached(&program);
    if probe.available && complete {
        cache().lock().unwrap().insert(program, probe.clone());
    }
    probe
}

/// The context window `program`'s CACHED probe reported for `model`, and
/// whether it printed that window rounded (#993 S2b — the consumer S8's
/// `model_context_windows*` fields were filled for).
///
/// **A lookup, never a probe.** The compact-nudge tick asks this for every pi
/// pane on every pass, so it must not be the thing that spawns `pi
/// --list-models`: a cache miss (the startup sweep has not answered yet, or
/// pi's listing was incomplete and so was never cached) is `None`, and the
/// window stays unknown until a probe lands. One lock and two map reads — no
/// clone of a listing that can hold well over a thousand ids. A poisoned lock
/// is also `None`: this is a best-effort read, not worth a panic on the tick.
///
/// The key is matched exactly as the probe filed it, `{provider}/{model}` —
/// the spelling pi's session file yields (`modelstate::pi_context_signal`).
pub(crate) fn cached_context_window(program: &str, model: &str) -> Option<(u64, bool)> {
    let program = program.trim().to_lowercase();
    let cache = cache().lock().ok()?;
    let probe = cache.get(&program)?;
    let tokens = *probe.model_context_windows.get(model)?;
    Some((tokens, probe.model_context_windows_rounded.contains(model)))
}

/// The version `program`'s CACHED probe read (#413 S5 review r2). **A lookup,
/// never a probe**: it runs on the spawn path, which must not spawn the CLI it
/// is configuring. A cold cache — a pane spawned before the startup sweep's
/// probe landed — is `None`, exactly like a CLI whose version could not be
/// read, and a caller gating on it must treat that as "not known to support".
/// A poisoned lock is `None` too.
pub(crate) fn cached_version(program: &str) -> Option<String> {
    let program = program.trim().to_lowercase();
    cache().lock().ok()?.get(&program)?.version.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const CLAUDE_STYLE_HELP: &str = "\
  --mcp-config <configs...>             Load MCP servers\n\
  --model <model>                       Model for the current session. Provide\n\
                                        an alias for the latest model (e.g.\n\
                                        'fable', 'opus', or 'sonnet') or a\n\
                                        model's full name (e.g.\n\
                                        'claude-fable-5').\n\
  -n, --name <name>                     Set a display name\n";

    /// Shaped like an `opencode --help` page — a fixture, not a transcript
    /// (constraint 3: no agent CLI is run to collect one). What it has to be
    /// is *representative on one point*: its `--model` section yields a
    /// non-empty help-parsed list (`gpt-5.1`), so "the enumerator replaced it"
    /// and "the enumerator fell back to it" are both observable.
    const OPENCODE_STYLE_HELP: &str = "\
  -h, --help            Print help\n\
  -m, --model <model>   Model to use, as a `provider/model` id (e.g.\n\
                        'opencode/gpt-5.1-codex'), or a configured alias\n\
                        like 'gpt-5.1'.\n\
  -s, --session <id>    Resume a session\n";

    /// `opencode models` output. The docs give the id format ("in the form of
    /// `provider/model`") but not the layout, so this fixture deliberately
    /// wraps the ids in the kinds of line a listing command might also print —
    /// the parser has to drop those rather than admit them.
    const OPENCODE_MODEL_LIST: &str = concat!(
        "Fetching models from models.dev\n",
        "\n",
        "anthropic/claude-sonnet-4-5\n",
        "anthropic/claude-haiku-4-5\n",
        "opencode/deepseek-v4-flash-free\n",
        "openrouter/anthropic/claude-sonnet-4\n",
        "\u{1b}[32mopencode/gpt-5.1-codex\u{1b}[0m\n",
        "anthropic/claude-sonnet-4-5\n",
        "See https://models.dev for the full catalog.\n",
    );

    /// The same command, if its output were TAB-COLUMNED — a layout the docs
    /// neither state nor rule out, and the one that broke the parser's
    /// degrade-safety claim in review (#939). Also a fixture, not a transcript.
    const OPENCODE_TABBED_LIST: &str = concat!(
        "provider\tmodel\tcost\n",
        "anthropic/claude-sonnet-4-5\tClaude Sonnet 4.5\t$3/$15\n",
        "opencode/deepseek-v4-flash-free\tDeepSeek V4 Flash Free\tfree\n",
    );

    fn opencode_ids() -> Vec<String> {
        ["anthropic/claude-sonnet-4-5", "anthropic/claude-haiku-4-5", "opencode/deepseek-v4-flash-free", "openrouter/anthropic/claude-sonnet-4", "opencode/gpt-5.1-codex"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    #[test]
    fn parses_claude_style_quoted_aliases() {
        let help = CLAUDE_STYLE_HELP;
        let models = parse_models_from_help(help);
        assert!(models.contains(&"fable".to_string()));
        assert!(models.contains(&"opus".to_string()));
        assert!(models.contains(&"sonnet".to_string()));
        assert!(models.contains(&"claude-fable-5".to_string()));
        assert!(!models.iter().any(|m| m == "name"), "must not leak the next option: {models:?}");
    }

    #[test]
    fn parses_copilot_style_bare_ids() {
        let help = "\
  --model MODEL        Set the AI model. Pass auto to pick automatically.\n\
                       Available: gpt-5.2, claude-sonnet-4.6, claude-haiku-4.5,\n\
                       gpt-5.3-codex\n\
  --no-color           Disable color\n";
        let models = parse_models_from_help(help);
        for m in ["gpt-5.2", "claude-sonnet-4.6", "claude-haiku-4.5", "gpt-5.3-codex"] {
            assert!(models.contains(&m.to_string()), "missing {m} in {models:?}");
        }
        assert!(!models.iter().any(|m| m == "no-color"), "next option leaked: {models:?}");
    }

    #[test]
    fn no_model_section_yields_empty() {
        assert!(parse_models_from_help("usage: foo [-h]").is_empty());
    }

    #[test]
    fn parses_a_provider_slash_model_listing() {
        let models = parse_models_from_list(OPENCODE_MODEL_LIST);
        assert_eq!(models, opencode_ids(), "ids in listed order, ANSI stripped, repeats dropped");
        assert!(!models.iter().any(|m| m.contains("models.dev")), "a URL is not an id: {models:?}");
        assert!(!models.iter().any(|m| m == "Fetching"), "prose leaked: {models:?}");
    }

    #[test]
    fn an_unrecognised_listing_yields_no_models() {
        // The failure mode that matters: a layout this parser has never seen
        // must produce NOTHING (so the caller keeps what it had), never a
        // half-scraped list of words.
        assert!(parse_models_from_list("No providers configured. Run `opencode auth login` first.\n").is_empty());
        assert!(parse_models_from_list("").is_empty());
    }

    #[test]
    fn a_tab_columned_listing_yields_clean_ids_never_a_splice() {
        // #939 review. A tab is a control byte AND a column separator: deleting
        // it glues the id to the next column into `…-4-5Claude`, which is
        // id-SHAPED, non-empty, and therefore promoted over the help-parsed
        // list and to the head of the picker.
        let models = parse_models_from_list(OPENCODE_TABBED_LIST);
        assert_eq!(
            models,
            vec!["anthropic/claude-sonnet-4-5".to_string(), "opencode/deepseek-v4-flash-free".to_string()],
            "the id extracts from its column; the rest of the row is not part of it"
        );
        for m in &models {
            assert!(
                !m.contains("Claude") && !m.contains("DeepSeek"),
                "a display-name column was spliced onto an id: {m}"
            );
        }
    }

    #[test]
    fn a_sequence_inside_a_token_splits_it_rather_than_healing_it() {
        // The same rule as the tab, for the other kind of removal: what is
        // taken out has to separate. Yielding nothing is the safe direction;
        // yielding a repaired-looking token is not.
        assert!(
            parse_models_from_list("anthro\u{1b}[0mpic/claude-sonnet-4-5\n").is_empty(),
            "a token interrupted mid-way must not be stitched back together"
        );
    }

    #[test]
    fn opencode_takes_its_models_from_the_models_subcommand() {
        let (probe, complete) = probe_with("opencode", |_program, args| match args {
            "--help" => Ok(OPENCODE_STYLE_HELP.to_string()),
            "models" => Ok(OPENCODE_MODEL_LIST.to_string()),
            other => panic!("probed an unexpected command: {other}"),
        });
        assert!(probe.available);
        assert_eq!(probe.models, opencode_ids());
        assert!(
            !probe.models.iter().any(|m| m == "gpt-5.1"),
            "what the CLI itself reports replaces what its help prose suggested: {:?}",
            probe.models
        );
        assert!(complete, "an answer from the CLI's own enumerator is the complete one");
    }

    #[test]
    fn a_tab_columned_listing_never_reaches_the_picker_as_a_splice() {
        // The same fixture through the probe seam, because THIS is where a
        // mangled id does its damage: a non-empty parse replaces the
        // help-parsed list, so junk here outranks the honest fallback.
        let (probe, complete) = probe_with("opencode", |_program, args| match args {
            "--help" => Ok(OPENCODE_STYLE_HELP.to_string()),
            _ => Ok(OPENCODE_TABBED_LIST.to_string()),
        });
        assert!(complete);
        assert_eq!(
            probe.models,
            vec!["anthropic/claude-sonnet-4-5".to_string(), "opencode/deepseek-v4-flash-free".to_string()]
        );
    }

    #[test]
    fn the_opencode_enumerator_asks_for_models_and_nothing_else() {
        // Its own test rather than a tail assertion on another one: a pin that
        // only runs after several unrelated asserts have passed is a pin no
        // red round ever reaches (#939 review).
        let calls = RefCell::new(Vec::new());
        let _ = probe_with("opencode", |program, args| {
            calls.borrow_mut().push(format!("{program} {args}"));
            Ok(String::new())
        });
        let seen: Vec<String> = calls.borrow().clone();
        assert_eq!(
            seen,
            vec!["opencode --help".to_string(), "opencode models".to_string()],
            "exactly `models` — never `models --refresh`, which re-pulls models.dev behind the human's back"
        );
    }

    #[test]
    fn a_failed_models_subcommand_falls_back_to_help_and_stays_available() {
        let (probe, complete) = probe_with("opencode", |_program, args| match args {
            "--help" => Ok(OPENCODE_STYLE_HELP.to_string()),
            _ => Err("`opencode models` timed out".into()),
        });
        assert!(probe.available, "an installed CLI whose list command failed is still installed");
        assert!(probe.error.is_none(), "and carries no error the launcher would refuse a launch on: {:?}", probe.error);
        assert_eq!(probe.models, vec!["gpt-5.1".to_string()], "falls back to the help-parsed list");
        assert!(!complete, "a fallback list must not be cached for the rest of the app run");
    }

    #[test]
    fn an_unreadable_models_listing_leaves_the_help_parsed_list_alone() {
        let (probe, complete) = probe_with("opencode", |_program, args| match args {
            "--help" => Ok(OPENCODE_STYLE_HELP.to_string()),
            _ => Ok("No providers configured.\n".to_string()),
        });
        assert!(probe.available);
        assert_eq!(probe.models, vec!["gpt-5.1".to_string()], "an empty parse must not empty the list");
        assert!(!complete, "nor may an empty enumeration be cached as the answer");
    }

    #[test]
    fn a_cli_without_an_enumerator_runs_only_help() {
        // copilot: no list command and no version gate. claude left this class
        // when #413 S5 r2 made it read its version (the test below).
        let calls = RefCell::new(Vec::new());
        let (probe, complete) = probe_with("copilot", |program, args| {
            calls.borrow_mut().push(format!("{program} {args}"));
            Ok(if args == "--help" { CLAUDE_STYLE_HELP.to_string() } else { String::new() })
        });
        assert!(probe.models.contains(&"sonnet".to_string()));
        assert!(complete, "a CLI with nothing to enumerate is answered in full by its help");
        assert_eq!(probe.version, None, "no version read for a CLI nothing gates on");
        let seen: Vec<String> = calls.borrow().clone();
        assert_eq!(seen, vec!["copilot --help".to_string()], "no list command and no version gate: one subprocess");
    }

    #[test]
    fn a_claude_probe_reads_its_version_and_nothing_else_extra() {
        let calls = RefCell::new(Vec::new());
        let (probe, complete) = probe_with("claude", |program, args| {
            calls.borrow_mut().push(format!("{program} {args}"));
            Ok(match args {
                "--help" => CLAUDE_STYLE_HELP.to_string(),
                "--version" => "2.1.123 (Claude Code)\n".to_string(),
                other => panic!("probed an unexpected command: {other}"),
            })
        });
        assert_eq!(probe.version.as_deref(), Some("2.1.123"));
        assert!(complete);
        assert_eq!(calls.borrow().clone(), vec!["claude --help".to_string(), "claude --version".to_string()]);
        let wire = serde_json::to_value(&probe).unwrap();
        assert_eq!(wire["version"], "2.1.123", "the version rides the wire for the CLI that has one");
    }

    #[test]
    fn an_unreadable_claude_version_is_unknown_and_left_uncached() {
        for out in [Err("`claude --version` timed out".to_string()), Ok("Claude Code\n".to_string())] {
            let out2 = out.clone();
            let (probe, complete) = probe_with("claude", move |_program, args| match args {
                "--help" => Ok(CLAUDE_STYLE_HELP.to_string()),
                _ => out2.clone(),
            });
            assert!(probe.available, "{out:?}: still installed");
            assert_eq!(probe.version, None, "{out:?}: unknown, never guessed");
            assert!(!complete, "{out:?}: an unknown version must not be cached for the app run");
            assert!(serde_json::to_value(&probe).unwrap().get("version").is_none(), "{out:?}: off the wire");
        }
    }

    #[test]
    fn parse_agy_models_reads_the_slug_column_and_never_the_label() {
        // Two columns, a slug then a label. The header and the repeated row
        // must not add anything.
        let out = "\
Model                              Label\n\
gemini-3.8-flash-medium            Gemini 3.8 Flash\n\
gemini-3.7-pro-high                Gemini 3.7 Pro (high)\n\
gemini-3.7-pro-high                Gemini 3.7 Pro (high)\n";
        let models = parse_agy_models(out);
        assert_eq!(models, vec!["gemini-3.8-flash-medium", "gemini-3.7-pro-high"]);
        // Control: no label word comes back as a model.
        assert!(models.iter().all(|m| !m.contains(' ') && !m.contains('(') && m != "Label"));
    }

    #[test]
    fn parse_cli_version_takes_the_first_version_shaped_token() {
        assert_eq!(parse_cli_version("2.1.123 (Claude Code)\n").as_deref(), Some("2.1.123"));
        assert_eq!(parse_cli_version("claude v2.1.9").as_deref(), Some("2.1.9"));
        assert_eq!(parse_cli_version("Claude Code").as_deref(), None);
        assert_eq!(parse_cli_version("2 (Claude Code)").as_deref(), None, "a bare integer is not a version");
        assert_eq!(parse_cli_version("2..1").as_deref(), None);
        assert_eq!(parse_cli_version("").as_deref(), None);
    }

    #[test]
    fn the_cached_version_lookup_reads_the_probe_cache() {
        // A key no real program has, so this insert cannot collide with another
        // test's (the cache is process-global).
        const KEY: &str = "claude-s5-cached-version-test";
        assert_eq!(cached_version(KEY), None, "a cold cache is an unknown version");
        let (probe, _) = probe_with("claude", |_program, args| {
            Ok(if args == "--version" { "2.1.76 (Claude Code)".to_string() } else { CLAUDE_STYLE_HELP.to_string() })
        });
        cache().lock().unwrap().insert(KEY.to_string(), probe);
        assert_eq!(cached_version(KEY).as_deref(), Some("2.1.76"));
        assert_eq!(cached_version(" CLAUDE-S5-CACHED-VERSION-TEST ").as_deref(), Some("2.1.76"), "normalised like probe_cached");
    }

    #[test]
    fn a_missing_program_never_reaches_its_enumerator() {
        let calls = RefCell::new(Vec::new());
        let (probe, complete) = probe_with("opencode", |_program, args| {
            calls.borrow_mut().push(args.to_string());
            Err("'opencode' was not found on PATH".into())
        });
        assert!(!probe.available);
        assert!(probe.models.is_empty());
        assert!(!complete, "and a missing CLI is never cached, so installing it mid-session works");
        assert_eq!(calls.borrow().len(), 1, "nothing to enumerate for a CLI that isn't installed");
    }

    /// pi's exact `--list-models` table, generated by the vendor's own
    /// algorithm (`SOURCE` `list-models.ts:83-114` at the pin in
    /// `docs/design/pi.md`: padEnd every column to its width, join with two
    /// spaces) over four rows — this is the LAYOUT pi prints, pasted verbatim;
    /// the row values are representative, since constraint 3 forbids running a
    /// real pi to collect one. Note the trailing spaces: the last column is
    /// padEnd'd too, so every row line ends in spaces the header does not have.
    const PI_MODEL_TABLE: &str = concat!(
        "provider    model               context  max-out  thinking  images\n",
        "anthropic   claude-haiku-4-5    200K     64K      yes       no    \n",
        "anthropic   claude-sonnet-4-5   200K     64K      yes       yes   \n",
        "google      gemini-3-pro        1M       64K      yes       yes   \n",
        "openrouter  z-ai/glm-5.3-flash  131K     32K      yes       no    \n",
    );

    fn pi_ids() -> Vec<String> {
        [
            "anthropic/claude-haiku-4-5",
            "anthropic/claude-sonnet-4-5",
            "google/gemini-3-pro",
            "openrouter/z-ai/glm-5.3-flash",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }

    /// pi's real `--help` around `--model` (`SOURCE` `args.ts:279-282`). It
    /// names NO model — so the help parse yields nothing, and the enumerator is
    /// pi's only source of ids. That is why pi gets an `ENUMERATORS` row at all.
    const PI_STYLE_HELP: &str = "\
Options:
  --provider <name>              Provider name (default: google)
  --model <pattern>              Model pattern or ID (supports \"provider/id\" and optional \":<thinking>\")
  --api-key <key>                API key (defaults to env vars)
";

    /// The load-error warning pi can print BEFORE the table
    /// (`SOURCE` `list-models.ts:36`: `chalk.yellow(...)` to stderr — here on
    /// stdout, as it arrives if the streams ever merge). The colour codes wrap
    /// the whole message, so the reset lands on the SECOND physical line.
    const PI_LOAD_WARNING: &str = concat!(
        "\u{1b}[33mWarning: errors loading models.json:\n",
        "models.json:3:5 unknown provider \"acme\"\u{1b}[39m\n",
    );

    /// Built from the row shape `toModelJson` writes (`cli/models-cli.ts`);
    /// no omp was run to collect it (constraint 3).
    const OMP_MODELS_JSON: &str = concat!(
        "Warning: models.yml validation failed\n",
        "{\"models\":[",
        "{\"provider\":\"anthropic\",\"id\":\"claude-sonnet-4-5\",\"selector\":\"anthropic/claude-sonnet-4-5\",\"contextWindow\":200000},",
        "{\"provider\":\"openrouter\",\"id\":\"z-ai/glm-5\",\"selector\":\"openrouter/z-ai/glm-5\",\"contextWindow\":null},",
        "{\"provider\":\"bad\",\"id\":\"x y\",\"selector\":\"bad/x y\",\"contextWindow\":1}",
        "]}\n",
    );

    #[test]
    fn parses_omp_models_json_into_selectors_and_exact_windows() {
        assert_eq!(
            parse_omp_models(OMP_MODELS_JSON),
            vec!["anthropic/claude-sonnet-4-5".to_string(), "openrouter/z-ai/glm-5".to_string()],
            "a selector that is not id-shaped is dropped"
        );
        let windows = parse_omp_context_windows(OMP_MODELS_JSON);
        assert_eq!(windows.tokens.get("anthropic/claude-sonnet-4-5"), Some(&200_000));
        assert_eq!(windows.tokens.len(), 1, "a null window adds no entry");
        assert!(windows.rounded.is_empty());
    }

    #[test]
    fn an_unreadable_omp_listing_yields_nothing() {
        for out in ["", "No models available.\n", "{\"models\":", "{\"other\":1}"] {
            assert!(parse_omp_models(out).is_empty(), "{out:?}");
        }
        assert!(!parse_omp_models(OMP_MODELS_JSON).is_empty(), "control: the parser does read a listing");
    }

    #[test]
    fn omp_enumerates_through_models_json_and_nothing_else() {
        let calls = RefCell::new(Vec::new());
        let (probe, complete) = probe_with("omp", |program, args| {
            calls.borrow_mut().push(format!("{program} {args}"));
            Ok(if args == "--help" { PI_STYLE_HELP.to_string() } else { OMP_MODELS_JSON.to_string() })
        });
        assert_eq!(calls.borrow().clone(), vec!["omp --help".to_string(), "omp models --json".to_string()]);
        assert!(complete);
        assert_eq!(probe.models.len(), 2);
        assert_eq!(probe.model_context_windows.get("anthropic/claude-sonnet-4-5"), Some(&200_000));
    }

    #[test]
    fn parses_pi_model_table_into_provider_slash_model_ids() {
        let models = parse_models_from_table(PI_MODEL_TABLE);
        assert_eq!(models, pi_ids(), "one id per row, assembled from the two id columns, in listed order");
        assert!(!models.iter().any(|m| m == "provider/model"), "the header row is not a model: {models:?}");
        assert!(
            !models.iter().any(|m| m.ends_with("200K") || m.ends_with("64K") || m.ends_with("yes") || m.ends_with("no")),
            "no context/max-out/thinking column leaked into an id: {models:?}"
        );
    }

    #[test]
    fn a_warning_line_before_the_pi_header_yields_nothing_extra() {
        // The warning lines are neither a header nor id-shaped rows, so they
        // contribute nothing — and the table after them still parses fully.
        assert!(
            parse_models_from_table(PI_LOAD_WARNING).is_empty(),
            "the warning alone yields nothing"
        );
        assert_eq!(parse_models_from_table(&format!("{PI_LOAD_WARNING}{PI_MODEL_TABLE}")), pi_ids());
    }

    #[test]
    fn a_tab_columned_pi_table_yields_nothing_never_a_splice() {
        // plain_line turns a tab into ONE space, which is not a two-space run:
        // a tab-columned table (a layout pi does not print, but a terminal or
        // a future rewrite could) has its rows collapse into a single column
        // each, so nothing is kept. What must never happen is the #939 splice —
        // `anthropic` glued to `claude-haiku-4-5` into one id-shaped token.
        const TABBED: &str = concat!(
            "provider\tmodel\tcontext\tmax-out\tthinking\timages\n",
            "anthropic\tclaude-haiku-4-5\t200K\t64K\tyes\tno\n",
            "openrouter\tz-ai/glm-5.3-flash\t131K\t32K\tyes\tno\n",
        );
        let models = parse_models_from_table(TABBED);
        assert!(models.is_empty(), "a tab column layout yields nothing: {models:?}");
        for m in &models {
            assert!(!m.contains("anthropicclaude") && !m.contains("anthropic claude"), "no splice: {m}");
        }
    }

    #[test]
    fn the_no_match_and_no_models_messages_yield_nothing() {
        // `SOURCE` list-models.ts:42 (formatNoModelsAvailableMessage — the docs
        // paths are install-dependent, so the fixture spells them loosely) and
        // :53. Neither contains the header, so neither reaches a column split.
        assert!(parse_models_from_table("No models matching \"glm\"\n").is_empty());
        assert!(parse_models_from_table(
            "No models available. Use /login to log into a provider via OAuth or API key. See:\n  providers.md\n  models.md\n"
        )
        .is_empty());
        assert!(parse_models_from_table("").is_empty());
    }

    #[test]
    fn a_post_header_line_whose_columns_are_not_ids_is_dropped() {
        // A fixture, not a transcript: pi prints nothing after the table today,
        // but the parser's contract is under-recognise rather than manufacture,
        // so a prose line that ever followed the table must not become a model
        // — `See` is not an id and `https://…` carries an empty `/`-segment.
        const WITH_FOOTER: &str = concat!(
            "provider    model               context  max-out  thinking  images\n",
            "See  https://docs.pi.dev  for the catalog\n",
            "anthropic   claude-haiku-4-5    200K     64K      yes       no    \n",
        );
        assert_eq!(parse_models_from_table(WITH_FOOTER), vec!["anthropic/claude-haiku-4-5".to_string()]);
    }

    #[test]
    fn pi_enumerates_through_list_models_and_nothing_else() {
        let calls = RefCell::new(Vec::new());
        let _ = probe_with("pi", |program, args| {
            calls.borrow_mut().push(format!("{program} {args}"));
            Ok(if args == "--help" { PI_STYLE_HELP.to_string() } else { PI_MODEL_TABLE.to_string() })
        });
        assert_eq!(
            calls.borrow().clone(),
            vec!["pi --help".to_string(), "pi --list-models".to_string()],
            "exactly `--list-models`, never with a search pattern"
        );
    }

    #[test]
    fn pi_enumerated_models_replace_the_help_parsed_list() {
        let (probe, complete) = probe_with("pi", |_program, args| match args {
            "--help" => Ok(PI_STYLE_HELP.to_string()),
            "--list-models" => Ok(PI_MODEL_TABLE.to_string()),
            other => panic!("probed an unexpected command: {other}"),
        });
        assert!(probe.available);
        assert_eq!(probe.models, pi_ids());
        assert!(complete, "pi's own table is the complete answer");
    }

    #[test]
    fn a_timed_out_pi_listing_falls_back_to_help_and_stays_uncached() {
        // The 8 s vs 15 s budget: pi's cold models.json refresh can lose our
        // probe's race. The probe must still report pi as installed, and the
        // incomplete answer must not be cached (the caller-side test for the
        // same rule is `worthKeeping` in test/modelcatalog.test.ts).
        let (probe, complete) = probe_with("pi", |_program, args| match args {
            "--help" => Ok(PI_STYLE_HELP.to_string()),
            _ => Err("`pi --list-models` timed out".into()),
        });
        assert!(probe.available, "an installed CLI whose list command timed out is still installed");
        assert!(probe.error.is_none(), "no error the launcher would refuse a launch on: {:?}", probe.error);
        assert!(probe.models.is_empty(), "pi's --help names no model, so there is nothing to fall back to");
        assert!(!complete, "a timed-out enumeration must not be cached for the rest of the app run");
    }

    /// A `--list-models` table whose `context` column carries every spelling
    /// pi's `formatTokenCount` produces (#993 S8): an exact `K` (`200K`), an
    /// exact `M` (`1M`), a raw count below 1,000 (`512`), and the two rounded
    /// forms (`262.1K` from 262,144; `1.0M` from 1,048,576). Generated by
    /// running pi's own `formatTokenCount` and column layout (`SOURCE`
    /// `list-models.ts:14-24`, `:58-114`) over these five models in node —
    /// never by running pi (constraint 3). The `max-out` column is rounded
    /// too (`65.5K`, `32.8K`), so a parser reading the wrong column would give
    /// different numbers here, not the same ones.
    const PI_CONTEXT_TABLE: &str = concat!(
        "provider    model               context  max-out  thinking  images\n",
        "anthropic   claude-haiku-4-5    200K     64K      yes       no    \n",
        "google      gemini-2.5-pro      1.0M     65.5K    yes       yes   \n",
        "google      gemini-3-pro        1M       64K      yes       yes   \n",
        "ollama      tiny-512            512      256      no        no    \n",
        "openrouter  z-ai/glm-5.3-flash  262.1K   32.8K    yes       no    \n",
    );

    fn windows(pairs: &[(&str, u64)]) -> BTreeMap<String, u64> {
        pairs.iter().map(|(id, n)| (id.to_string(), *n)).collect()
    }

    fn ids(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn pi_context_column_yields_exact_windows_and_lower_bounds_for_rounded_ones() {
        let got = parse_context_windows_from_table(PI_CONTEXT_TABLE);
        assert_eq!(
            got.tokens,
            windows(&[
                ("anthropic/claude-haiku-4-5", 200_000),
                // `1.0M` came from 1,048,576. Its half-tenth edge (950,000) sits
                // below the `M` branch's own floor, so the read is 1,000,001.
                ("google/gemini-2.5-pro", 1_000_001),
                ("google/gemini-3-pro", 1_000_000),
                ("ollama/tiny-512", 512),
                // `262.1K` came from 262,144; the bottom of [262.05K, 262.15K].
                ("openrouter/z-ai/glm-5.3-flash", 262_050),
            ]),
        );
        assert_eq!(
            got.rounded,
            ids(&["google/gemini-2.5-pro", "openrouter/z-ai/glm-5.3-flash"]),
            "exactly the decimal spellings are tagged rounded; integer and raw spellings are exact"
        );
        // The same rows the id list takes — a window never names an id the picker lacks.
        let listed: BTreeSet<String> = parse_models_from_table(PI_CONTEXT_TABLE).into_iter().collect();
        assert_eq!(got.tokens.keys().cloned().collect::<BTreeSet<_>>(), listed);
    }

    #[test]
    fn the_existing_pi_fixture_reads_its_context_column_too() {
        // PI_MODEL_TABLE predates S8; its context column is 200K/200K/1M/131K.
        let got = parse_context_windows_from_table(PI_MODEL_TABLE);
        assert_eq!(
            got.tokens,
            windows(&[
                ("anthropic/claude-haiku-4-5", 200_000),
                ("anthropic/claude-sonnet-4-5", 200_000),
                ("google/gemini-3-pro", 1_000_000),
                ("openrouter/z-ai/glm-5.3-flash", 131_000),
            ]),
        );
        assert!(got.rounded.is_empty(), "no decimal spelling, nothing rounded: {:?}", got.rounded);
    }

    #[test]
    fn a_pi_table_without_a_context_column_yields_no_windows_but_every_id() {
        // The header has no `context`, but its third column is a token count
        // pi prints the same way — a parser taking "the third column" would
        // report the max-out as the window.
        const NO_CONTEXT: &str = concat!(
            "provider    model               max-out  thinking  images\n",
            "anthropic   claude-haiku-4-5    64K      yes       no    \n",
            "google      gemini-3-pro        64K      yes       yes   \n",
        );
        assert_eq!(
            parse_models_from_table(NO_CONTEXT),
            vec!["anthropic/claude-haiku-4-5".to_string(), "google/gemini-3-pro".to_string()],
            "the ids still parse; positive control that the rows were walked"
        );
        assert_eq!(parse_context_windows_from_table(NO_CONTEXT), ContextWindows::default());
    }

    #[test]
    fn a_row_whose_cells_do_not_line_up_with_the_header_adds_no_window() {
        // Row 2 lost its context cell, so every cell after it moved one
        // column left and its `64K` max-out now sits AT the context index —
        // read by position alone it would be a 64,000-token window. The
        // column-count check keeps the misaligned row's window out, while its
        // id (still in the first two columns) is listed as before.
        const SHIFTED: &str = concat!(
            "provider    model               context  max-out  thinking  images\n",
            "anthropic   claude-haiku-4-5    200K     64K      yes       no    \n",
            "google      gemini-3-pro        64K      yes       yes   \n",
        );
        assert_eq!(parse_models_from_table(SHIFTED).len(), 2, "both ids still listed");
        let got = parse_context_windows_from_table(SHIFTED);
        assert_eq!(got.tokens, windows(&[("anthropic/claude-haiku-4-5", 200_000)]));
    }

    #[test]
    fn an_unreadable_context_cell_adds_no_window_for_that_row_alone() {
        const ODD_CELLS: &str = concat!(
            "provider  model  context  max-out  thinking  images\n",
            "a         zero   0        1K       no        no    \n",
            "a         two    1.25K    1K       no        no    \n",
            "a         raw    1.5      1K       no        no    \n",
            "a         sep    1,000    1K       no        no    \n",
            "a         unit   5G       1K       no        no    \n",
            "a         dash   -        1K       no        no    \n",
            "a         good   8K       1K       no        no    \n",
        );
        let got = parse_context_windows_from_table(ODD_CELLS);
        assert_eq!(got.tokens, windows(&[("a/good", 8_000)]), "only the readable cell yields a window");
        assert_eq!(parse_models_from_table(ODD_CELLS).len(), 7, "an unreadable window never costs the id");
    }

    #[test]
    fn a_rounded_lower_bound_never_exceeds_the_count_pi_printed_it_from() {
        // (count, what pi's formatTokenCount prints for it), produced by that
        // function (`SOURCE` list-models.ts:14-24) in node. The ties
        // (1,050 → `1.1K`, 1,050,000 → `1.1M`) land EXACTLY on the lower
        // edge: one token higher and these two would be overstated. The
        // suffix-floor rows (1,001 → `1.0K`, 1,000,001 → `1.0M`) are the
        // same from the other side — see the boundary test below.
        const PRINTED: &[(u64, &str)] = &[
            (1, "1"),
            (999, "999"),
            (1_000, "1K"),
            (1_001, "1.0K"),
            (1_049, "1.0K"),
            (1_050, "1.1K"),
            (1_151, "1.2K"),
            (65_536, "65.5K"),
            (131_072, "131.1K"),
            (262_144, "262.1K"),
            (999_949, "999.9K"),
            (999_999, "1000.0K"),
            (1_000_000, "1M"),
            (1_000_001, "1.0M"),
            (1_047_576, "1.0M"),
            (1_048_576, "1.0M"),
            (1_050_000, "1.1M"),
            (1_149_999, "1.1M"),
            (10_485_760, "10.5M"),
        ];
        for &(count, printed) in PRINTED {
            let read = parse_token_count(printed).unwrap_or_else(|| panic!("{printed} must parse"));
            assert!(read.tokens <= count, "{printed}: read {} overstates {count}", read.tokens);
            assert_eq!(read.rounded, printed.contains('.'), "{printed}: rounded iff a decimal spelling");
            if !read.rounded {
                assert_eq!(read.tokens, count, "{printed}: an integer spelling is exact");
            }
        }
        assert_eq!(parse_token_count("1.1K").map(|r| r.tokens), Some(1_050), "tie at 1,050");
        assert_eq!(parse_token_count("1.1M").map(|r| r.tokens), Some(1_050_000), "tie at 1,050,000");
    }

    #[test]
    fn a_rounded_spelling_at_the_suffix_boundary_reads_one_above_the_unit() {
        // pi takes the `M` branch only at 1,000,000 or more and prints exactly
        // 1,000,000 as `1M`, so `1.0M` names a count of at least 1,000,001 —
        // and 1,000,001 does print `1.0M` (row above). The half-tenth edge
        // alone would say 950,000: safe, but 50,001 tokens looser than the
        // spelling allows, on the commonest rounded spelling in pi's catalog.
        // Likewise `1.0K` against 1,000.
        let m = parse_token_count("1.0M").expect("1.0M parses");
        assert_eq!((m.tokens, m.rounded), (1_000_001, true), "1.0M reads one above the M floor");
        let k = parse_token_count("1.0K").expect("1.0K parses");
        assert_eq!((k.tokens, k.rounded), (1_001, true), "1.0K reads one above the K floor");
        // The floor clips only the first tenth: `1.1M`'s own edge is above it.
        assert_eq!(parse_token_count("1.1M").map(|r| r.tokens), Some(1_050_000));
        // And an integer spelling at the floor is exact, not clipped.
        assert_eq!(parse_token_count("1M").map(|r| r.tokens), Some(1_000_000));
        assert_eq!(parse_token_count("1K").map(|r| r.tokens), Some(1_000));
    }

    #[test]
    fn a_pi_probe_carries_its_windows_and_other_clis_put_nothing_on_the_wire() {
        let (pi, complete) = probe_with("pi", |_program, args| match args {
            "--help" => Ok(PI_STYLE_HELP.to_string()),
            _ => Ok(PI_CONTEXT_TABLE.to_string()),
        });
        assert!(complete);
        assert_eq!(pi.model_context_windows.get("google/gemini-3-pro"), Some(&1_000_000));
        assert_eq!(pi.model_context_windows.get("google/gemini-2.5-pro"), Some(&1_000_001));
        assert_eq!(pi.model_context_windows_rounded, ids(&["google/gemini-2.5-pro", "openrouter/z-ai/glm-5.3-flash"]));
        let wire = serde_json::to_value(&pi).unwrap();
        assert_eq!(wire["model_context_windows"]["ollama/tiny-512"], 512);
        assert_eq!(wire["model_context_windows_rounded"][0], "google/gemini-2.5-pro");

        // opencode has no windows parser: the reply's JSON has exactly the
        // three keys it had before S8, so no existing reader sees a change.
        let (opencode, _) = probe_with("opencode", |_program, args| match args {
            "--help" => Ok(OPENCODE_STYLE_HELP.to_string()),
            _ => Ok(OPENCODE_MODEL_LIST.to_string()),
        });
        let wire = serde_json::to_value(&opencode).unwrap();
        // Sorted here, so the pin holds whether or not serde_json's
        // `preserve_order` is unified on by some other crate in the graph.
        let keys: BTreeSet<&str> = wire.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            BTreeSet::from(["available", "error", "models"]),
            "no window keys for a CLI that prints none"
        );
        assert!(!opencode.models.is_empty(), "positive control: the opencode listing did parse");
    }

    #[test]
    fn an_incomplete_pi_listing_reports_no_windows() {
        // Windows ride the listing or nothing: a listing that yielded no ids
        // (here: only the no-models message) leaves the probe without any.
        let (probe, complete) = probe_with("pi", |_program, args| match args {
            "--help" => Ok(PI_STYLE_HELP.to_string()),
            _ => Ok("No models matching \"glm\"\n".to_string()),
        });
        assert!(!complete);
        assert!(probe.model_context_windows.is_empty() && probe.model_context_windows_rounded.is_empty());
    }

    #[test]
    fn the_cached_window_lookup_reads_the_probe_cache_and_tags_rounded_ids() {
        // A key no real program has, so this test's insert cannot collide with
        // another test's (the cache is process-global), and a fake runner, so
        // nothing is spawned to build the probe.
        const KEY: &str = "pi-s2b-cached-window-test";
        assert_eq!(cached_context_window(KEY, "google/gemini-3-pro"), None, "an uncached program has no window");
        let (probe, complete) = probe_with("pi", |_program, args| match args {
            "--help" => Ok(PI_STYLE_HELP.to_string()),
            _ => Ok(PI_CONTEXT_TABLE.to_string()),
        });
        assert!(complete);
        cache().lock().unwrap().insert(KEY.to_string(), probe);

        // An integer spelling is exact; a decimal one is tagged rounded.
        assert_eq!(cached_context_window(KEY, "google/gemini-3-pro"), Some((1_000_000, false)));
        assert_eq!(cached_context_window(KEY, "google/gemini-2.5-pro"), Some((1_000_001, true)));
        // The program key is normalised the way `probe_cached` files it.
        assert_eq!(cached_context_window(" PI-S2B-CACHED-WINDOW-TEST ", "ollama/tiny-512"), Some((512, false)));
        // A model the listing does not carry has no window, never a guess.
        assert_eq!(cached_context_window(KEY, "google/not-listed"), None);
        // Nor does the bare model id without its provider: the key is exact.
        assert_eq!(cached_context_window(KEY, "gemini-3-pro"), None);
    }
}
