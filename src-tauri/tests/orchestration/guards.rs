//! The source-scanning guards: tests that read the repo's own source (via `CARGO_MANIFEST_DIR` or `include_str!`) rather than drive behaviour, kept together per docs/design/module-layout.md.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

/// Every `[orrerix] …` notice composed in the MCP surface either scrubs the text
/// it interpolates or is on this list, with a reason.
///
/// Default-deny, keyed on the notice's own leading literal rather than on a line
/// number or a binding's name (CLAUDE.md's guard convention: a rename must not
/// step over it, and a hand-derived position is valid only at the commit it was
/// derived on). A new arm that composes a notice out of agent text is a RED here
/// on the day it is written, which is what rev-2 asked for: the fix for one path
/// must not leave a fourth path discoverable only by a reviewer.
const NOTICE_SCRUB_EXEMPT: [(&str, &str); 2] = [
    (
        "\\n[orrerix] {g}",
        "the gate clause: `gate_status_line_with` composes loomux-owned text, and the one \
         untrusted half it can carry (gh stderr) is scrubbed at source by `gh_failure_text` \
         — pinned by `gh_stderr_reaching_the_gate_line_cannot_forge_a_loomux_notice`",
    ),
    (
        "[orrerix] {} ({}) recorded verdict",
        "the verdict POINTER (#3040 N2): every field it interpolates is loomux-owned — a \
         minted agent id, a workflow block id, a `Verdict` enum, the `u64` PR twice — and \
         the gate clause it nests is the row above. The summary was the one \
         delegate-authored field and it is GONE from this notice rather than scrubbed, \
         which is why the row reads as an exemption instead of a scrub. Pinned by \
         `an_undriven_verdict_copy_is_a_pointer_not_a_summary` and by the forgery sweep's \
         `review_verdict pointer` arm, which asserts no delegate text reaches the pane in \
         any spelling. Adding an agent-authored field back here means scrubbing it AND \
         withdrawing this row.",
    ),
];

#[test]
fn every_loomux_notice_composed_in_the_mcp_surface_scrubs_what_it_interpolates() {
    // The structural half of rev-2 F1b (INV4): the behavioural sweep above
    // proves today's paths are closed, and this proves a NEW one cannot open
    // quietly. It scans `mcp.rs` — the file where every delegate-callable tool
    // composes its own notice — for string literals that begin an `[orrerix] …`
    // line, and requires each one's `format!` call to mention a scrub.
    //
    // Stated blind spots, because a scan that does not enumerate its own limits
    // is a claim rather than a guard:
    //
    //   - a notice composed in ANOTHER module and merely delivered from here
    //     (today `report::structured_notice` is the only one, and it scrubs
    //     internally — pinned by its own unit tests in `report.rs`);
    //   - a scrub applied further up the call chain rather than inside the
    //     `format!` (that reads as a violation here, which is the safe
    //     direction: it must be argued into the exemption list above);
    //   - a notice assembled by `push_str` rather than `format!`;
    //   - **a new FIELD added beside a scrubbed one on an existing site.** This
    //     checks that a scrub is named in the call, not that every interpolated
    //     argument passes through one, so a second agent-authored field added
    //     to a call that already scrubs its first reads as compliant here.
    //
    // The behavioural sweep covers the first three: it drives the tools the
    // delegate is offered, however their text is assembled. It covers the
    // FOURTH only for a tool whose arguments it can satisfy — see its own doc
    // for that boundary, which is the one genuinely reviewer-checked gap
    // between these two guards.
    let src = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/orchestration/mcp.rs"),
    )
    .expect("mcp.rs must be readable");
    const SCRUBS: [&str; 3] = ["relay_payload", "relay_payload_keeping_lines", "sanitize_gh_text"];

    let mut sites = 0usize;
    let mut i = 0usize;
    while let Some(rel) = src[i..].find("format!(") {
        let at = i + rel;
        // BYTE offsets throughout, never char indices: `find` returns bytes, and
        // an earlier revision indexed a `Vec<char>` with one of them — which is
        // a panic exactly as far into the file as its non-ASCII prose has
        // accumulated (this file's comments are full of em dashes), not a
        // failure of the rule being guarded.
        let after = at + "format!(".len();
        i = after;
        // The literal is usually on the NEXT line — `format!(⏎    "[orrerix] …"` —
        // which is why this skips whitespace instead of matching `format!("`.
        // That earlier spelling found exactly one of the four sites in this file
        // and reported itself healthy, which is why the floor assertion below
        // exists: a scan that quietly stops matching is worse than no scan.
        let lit_start = match src[after..].char_indices().find(|(_, c)| !c.is_whitespace()) {
            Some((off, '"')) => after + off + 1,
            _ => continue,
        };
        let lit = &src[lit_start..];
        if !(lit.starts_with("[orrerix]") || lit.starts_with("\\n[orrerix]")) {
            continue;
        }
        sites += 1;
        // The call's own extent, by paren depth — not a fixed window, so a long
        // argument list cannot push the scrub out of view and pass.
        //
        // Parens are counted only in CODE. A naive walker counts them inside
        // string literals and comments too, and both appear here for real: the
        // verdict notice's own literal contains `({})`, and this file's comments
        // are prose full of parentheses. Today those happen to be balanced, so a
        // naive walk lands on the right byte by luck — one unbalanced `)` in a
        // literal or a comment and the extent silently becomes some other span
        // of the file, which is a tripwire that reports on the wrong thing while
        // looking healthy. Skipping both is the whole fix (rev-2 disposition,
        // item 2); nothing else about the scan changes.
        let mut depth = 0i32;
        let mut end = at;
        let mut chars = src[at..].char_indices().peekable();
        while let Some((k, c)) = chars.next() {
            match c {
                // A string literal: run to its unescaped close.
                '"' => {
                    while let Some((_, d)) = chars.next() {
                        if d == '\\' {
                            chars.next(); // the escaped char, whatever it is
                        } else if d == '"' {
                            break;
                        }
                    }
                }
                // A CHAR literal is `'x'` or `'\n'`. A lone `'` is a lifetime
                // (`&'a str`), and treating that as an opening quote would run
                // the skip to the next apostrophe anywhere in the file —
                // swallowing the `)` this walk exists to find. So the shape is
                // checked before anything is consumed.
                '\'' => {
                    let mut probe = chars.clone();
                    match (probe.next(), probe.next()) {
                        (Some((_, '\\')), _) => {
                            for (_, d) in chars.by_ref() {
                                if d == '\'' {
                                    break;
                                }
                            }
                        }
                        (Some(_), Some((_, '\''))) => {
                            chars.next();
                            chars.next();
                        }
                        _ => {} // a lifetime — ordinary code, not a literal
                    }
                }
                '/' if matches!(chars.peek(), Some((_, '/'))) => {
                    for (_, d) in chars.by_ref() {
                        if d == '\n' {
                            break;
                        }
                    }
                }
                '/' if matches!(chars.peek(), Some((_, '*'))) => {
                    chars.next();
                    let mut prev = '\0';
                    for (_, d) in chars.by_ref() {
                        if prev == '*' && d == '/' {
                            break;
                        }
                        prev = d;
                    }
                }
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = at + k;
                        break;
                    }
                }
                _ => {}
            }
        }
        assert!(depth == 0, "unterminated `format!(` at byte {at} — the walker lost the file");
        let call = &src[at..=end];
        // Matched on THIS site's own opening literal, never on the call text:
        // the verdict notice nests the exempt gate clause inside itself, so a
        // `contains` here would have exempted the very site rev-2 F1b is about
        // — the enclosing call, whose summary field is agent-authored — because
        // one of its arguments is on the list. A guard that can be switched off
        // by what it encloses is not a guard.
        if NOTICE_SCRUB_EXEMPT.iter().any(|(anchor, _)| lit.starts_with(anchor)) {
            continue;
        }
        assert!(
            SCRUBS.iter().any(|s| call.contains(s)),
            "an `[orrerix] …` notice in mcp.rs interpolates text without naming a scrub, and is \
             not on NOTICE_SCRUB_EXEMPT. If its fields are all loomux-owned, add it there WITH \
             the reason; if any of them is agent-authored, scrub it (#891 rev-2 F1b).\n\n{call}"
        );
    }
    assert!(
        sites >= 4,
        "the scan found only {sites} notice sites — it has stopped matching the file it guards, \
         which is the way a source scan dies silently"
    );
}

/// Whether `line` contains a REAL (live-code) call to `OrchRegistry::new(`,
/// as opposed to one merely mentioned inside a comment or a string literal
/// (a doc comment explaining this very guard, or this guard's own assertion
/// message, both name the construct literally).
///
/// #464 B2 review: the first cut of this guard filtered out any line
/// containing ANY `"` at all — which also, wrongly, excluded a perfectly
/// live construction such as `OrchRegistry::new(d.path().join("state"))`,
/// where the quote belongs to an ARGUMENT, not to something wrapping the
/// construct itself. Mutation-verified to catch exactly that shape: compare
/// where the construct text starts against where the line's first `"`
/// starts. If the construct starts first (or there is no quote at all on
/// the line), it's live code; if a quote opens before it, the construct
/// text is inside a string/doc-comment payload, not actually calling
/// anything.
fn is_live_registry_construction(line: &str) -> bool {
    if line.trim_start().starts_with("//") {
        return false; // a full-line comment can still literally spell the construct
    }
    // #502: a construction the test's own SUBJECT requires the helper not to
    // make — either a registry built the unguarded way precisely to prove
    // containment now holds without the helper, or one rooted somewhere the
    // helper cannot produce (a path that is not a directory, to force a real
    // enumeration failure).
    //
    // This pin's premise is that a raw `OrchRegistry::new(...)` silently
    // falls back to the user's REAL agent dirs. #502 removed that fallback
    // (`is_live_registry`: only the registry rooted at `default_root()` ever
    // resolves a home directory), so the premise no longer holds for these
    // few — but the pin is kept, and kept strict, because it also catches
    // the accidental case the containment rule is not the only defense
    // against. Marking a line is deliberately noisy and greppable so this
    // stays a handful of reviewed exceptions rather than a habit: a test
    // that is not ABOUT bare construction still routes through the helper.
    if line.contains(BARE_REGISTRY_CONTAINMENT_PIN) {
        return false;
    }
    match (line.find("OrchRegistry::new("), line.find('"')) {
        (Some(construct_at), Some(quote_at)) => construct_at < quote_at,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// The opt-out token for [`is_live_registry_construction`]. Written split so
/// this declaration is not itself a match when the pin scans this file.
const BARE_REGISTRY_CONTAINMENT_PIN: &str = concat!("containment", "-pin (#502)");

/// #464 B2: `claude_agents_dir_override`/`copilot_agents_dir_override` are
/// in-memory fields on an `OrchRegistry` instance, not persisted state, so a
/// registry built with a bare `OrchRegistry::new(...)` — skipping whichever
/// file's `relaunch_registry`/`test_registry` helper applies them — silently
/// falls back to the REAL `dirs::home_dir()/.claude/agents` /
/// `.../.copilot/agents` on its first spawn. That gap is exactly how the
/// orchestration suite's many "relaunch" tests (a second `OrchRegistry::new`
/// pointed at the same or a related state root) left 1,111 stray
/// `loomux-<group>-*.md` files under a real dev machine's `~/.claude/agents`
/// and 161 under `~/.copilot/agents` — found live on this machine while
/// fixing this issue. That can't be safely re-proven at runtime (probing it
/// would mean either touching the real home directory or faking `HOME`,
/// which only proves the fallback exists, not that nothing here still uses
/// it) — so this pins the invariant statically instead.
///
/// Reads every `tests/*.rs` file from disk at runtime (not `include_str!`,
/// which only sees the ONE file it's compiled into) so this covers the
/// whole integration-test suite in one place, not just this file: review
/// found `tests/lessonsfile.rs` and `tests/prompts.rs` each construct their
/// own `OrchRegistry` too (their own `test_registry()` helper, currently
/// safe but entirely unpinned) — a future edit to either, or a brand new
/// test file, reopened the leak with zero guard.
#[test]
fn no_registry_construction_bypasses_the_test_agent_dir_overrides() {
    // Recurse into subdirectories, not just the top level of `tests/`: the
    // standard `tests/common/mod.rs`-style shared-helper layout (or any
    // other subdirectory Rust's test harness recognizes) would otherwise
    // sit outside this pin's scan entirely (#464 round-2 review N1) — the
    // exact "partial enforcement, next one slips through the gap" shape
    // this whole ticket has been about. `walkdir`-free: `tests/` is a
    // handful of files, not worth a dependency for.
    fn collect_rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    let tests_dir = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests"));
    // Exactly one file legitimately needs a raw `OrchRegistry::new(...)` per
    // registry-construction helper it defines. Add a file here ONLY when it
    // gains a helper of its own — every other construction, in every file
    // at every depth (including brand new ones this list has never heard
    // of), must be zero. Keyed by path RELATIVE to `tests/` (forward
    // slashes), not bare filename, so a same-named file in a subdirectory
    // can never collide with a top-level one.
    let sanctioned: &[(&str, usize)] = &[
        ("groupid.rs", 1),       // registry_at
        ("orchestration/helpers.rs", 1), // relaunch_registry
        ("workflow/helpers.rs", 1), // relaunch_registry
        ("lessonsfile.rs", 1),   // test_registry
        ("prompts.rs", 1),       // test_registry
        ("perf_leaflocks.rs", 1), // test_registry
        ("opencodeusage.rs", 1), // test_registry
        // #2126 P3, the pi twin of the opencode row above. Same reason it is its
        // own binary (helpers do not cross integration-test targets), and it
        // carries the #1778 row convention rather than the older bare one: its
        // own `its_registry_helper_applies_every_override_this_allowlist_row_assumes`
        // asserts the helper really applies all four agent/hook dir overrides,
        // so this row's premise fails loudly in that binary if the helper ever
        // stops.
        ("piusage.rs", 1),       // test_registry (#2126 P3) — proof test above
        ("opencodesessions.rs", 1), // registry_at
        ("opencodedigest.rs", 1), // test_registry
        ("rootreg.rs", 1),        // registry_at
        ("manager_lifecycle.rs", 1), // relaunch_registry
        ("manager_prose.rs", 1),  // test_registry (#1161 M4)
        ("selfwatch.rs", 1),      // test_registry (#1601 Phase 0)
        ("liveness.rs", 1),       // test_registry (#1607, epic #1600)
        ("e2ehold_guard.rs", 1), // registry_at (#1603)
        ("views.rs", 1),          // test_registry (#1608)
        ("liveness.rs", 1),       // test_registry (#1608 L0/L1)
        // #1778 S3/S4. One row, and it is a DECISION to widen a default-deny
        // surface, so it carries the reason a later reader would need to
        // re-check it rather than only the helper's name.
        //
        // **Why this file needs its own helper at all**, which is the part that
        // could stop being true: a `tests/*.rs` file is its own integration-test
        // BINARY, and helpers do not cross binaries — `reviewdrive/` cannot
        // call `orchestration/`'s `relaunch_registry` any more than
        // `workflow/` can, which is why both of those already have a row here.
        // It is a separate target rather than more of `orchestration.rs` for
        // CLAUDE.md constraint 4's reason (an integration-test target is what
        // carries the comctl32-v6 manifest link args) and to stay off that
        // file's end-of-file append-conflict surface.
        //
        // **The proof this row names**, so the row can go stale rather than
        // merely be trusted: that file's own
        // `its_registry_helper_applies_every_override_this_allowlist_row_assumes`
        // asserts the helper really does apply all four agent/hook dir
        // overrides — which is the whole property #464 is about. If the helper
        // ever stops applying one, that test fails in its own binary and this
        // row's premise is gone with it.
        //
        // The per-line `containment-pin (#502)` marker is deliberately NOT used
        // here: that opt-out means "this test's subject requires the unguarded
        // construction", which is false of this file. The construction here is
        // the helper itself, which is exactly what this allowlist is for.
        ("reviewdrive/helpers.rs", 1), // relaunch_registry (#1778 S3/S4) — see above
        // #2519 slice A. Its own binary for `manager_lifecycle.rs`'s two
        // reasons (one subject; off this file's end-of-file append-conflict
        // surface), and therefore its own helper: helpers do not cross
        // integration-test binaries. The helper applies all four agent/hook dir
        // overrides — which is the property #464 is about — and the row is
        // checked against that by this scan alone, so a reader re-checking it
        // reads `lead.rs`'s `relaunch_registry` itself.
        ("lead.rs", 1),           // relaunch_registry (#2519 slice A)
        // #3304 S1, delivery triage. Its own binary for the `reviewdrive/helpers.rs`
        // row's two reasons (helpers do not cross integration-test targets, and
        // CLAUDE.md constraint 4 makes the target KIND what matters), plus one
        // of this feature's own: `docs/design/delivery-triage.md` says every
        // path that can hold a notice back lives in one file, and a test target
        // that reads it as one scope is the other half of that.
        //
        // **The proof this row names**, so it can go stale rather than merely be
        // trusted: `tests/triage.rs`'s own
        // `its_registry_helper_applies_every_override_this_allowlist_row_assumes`
        // asserts the helper really does apply all four agent/hook dir
        // overrides — the property #464 is about. If it ever stops applying one,
        // that test fails in its own binary and this row's premise is gone.
        ("triage.rs", 1),         // relaunch_registry (#3304 S1) — proof test above
        // #3040 P3a, the plan driver's twin of the `reviewdrive/helpers.rs` row above.
        // Its own binary for that row's two reasons (helpers do not cross
        // integration-test targets, and CLAUDE.md constraint 4 makes the target
        // KIND what matters), and therefore its own helper.
        //
        // **The proof this row names**, so it can go stale rather than merely be
        // trusted: `tests/plandrive.rs`'s own
        // `its_registry_helper_applies_every_override_this_allowlist_row_assumes`
        // asserts the helper really does apply all four agent/hook dir
        // overrides. If it ever stops applying one, that test fails in its own
        // binary and this row's premise is gone with it.
        ("plandrive.rs", 1),      // test_registry (#3040 P3a) — see above
        // #2515 C3, the codex twin of the `piusage.rs` row above. Same reason it
        // is its own binary (helpers do not cross integration-test targets),
        // and it carries the #1778 row convention: its own
        // `its_registry_helper_applies_every_override_this_allowlist_row_assumes`
        // asserts the helper really applies all four agent/hook dir overrides,
        // so this row's premise fails loudly in that binary if it ever stops.
        ("codexusage.rs", 1),     // test_registry (#2515 C3) — proof test in that file
        // #3263 S2. `tests/todo.rs` was S1's own binary (a new file rather than
        // an append to this one, for the end-of-file-append conflict class
        // CLAUDE.md's git section names), and S1 needed no registry at all: it
        // drove `apply_to`/`snapshot_at` against explicit paths. The MCP tools
        // cannot — they go through `OrchRegistry::todo_apply` — so that binary
        // gains a registry, and therefore its own helper, since helpers do not
        // cross integration-test targets.
        //
        // **The proof this row names**, so it can go stale rather than merely
        // be trusted: that file's own
        // `its_registry_helper_applies_every_override_this_allowlist_row_assumes`
        // spawns through the helper's registry and asserts all four agent/hook
        // dir overrides really took — which is the property #464 is about. If
        // the helper ever stops applying one, that test fails in its own binary
        // and this row's premise is gone with it.
        ("todo.rs", 1),           // relaunch_registry (#3263 S2) — proof test in that file
        // #3679, the quick drive. Its own binary for the `reviewdrive/helpers.rs`
        // row's two reasons (helpers do not cross integration-test targets, and
        // CLAUDE.md constraint 4 makes the target KIND what matters), and
        // therefore its own helper.
        //
        // **The proof this row names**, so it can go stale rather than merely be
        // trusted: `tests/quickdrive/guards.rs`'s own
        // `its_registry_helper_applies_every_override_this_allowlist_row_assumes`
        // asserts the helper really does apply all four agent/hook dir
        // overrides — the property #464 is about. If it ever stops applying one,
        // that test fails in its own binary and this row's premise is gone.
        ("quickdrive/helpers.rs", 1), // relaunch_registry (#3679) — proof test in guards.rs
    ];
    let mut files = Vec::new();
    collect_rs_files(tests_dir, &mut files);
    let mut checked = 0;
    for path in &files {
        let rel = path
            .strip_prefix(tests_dir)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let src = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let sites: Vec<&str> = src.lines().filter(|l| is_live_registry_construction(l)).collect();
        let expected = sanctioned.iter().find(|(f, _)| *f == rel).map(|(_, n)| *n).unwrap_or(0);
        assert_eq!(
            sites.len(),
            expected,
            "tests/{rel}: expected exactly {expected} raw `OrchRegistry::new(...)` (its own \
             sanctioned registry-construction helper, if any) — found {}. Every OTHER \
             construction must route through that file's `relaunch_registry`/`test_registry` \
             helper, or it leaks a generated agent file into the real ~/.claude or \
             ~/.copilot agents dir on its first spawn (#464). If this file is meant to gain its \
             own helper, add it to `sanctioned` above with its count (using its path relative to \
             `tests/`). All live sites found: {sites:?}",
            sites.len(),
        );
        checked += 1;
    }
    assert!(
        checked >= sanctioned.len(),
        "expected to check at least {} tests/**/*.rs files, only found {checked} — did the tests/ dir move?",
        sanctioned.len()
    );
}

/// Every `#[tauri::command]` site in `src/orchestration/mod.rs` and every file
/// in `src/orchestration/commands/` — where #3498 P2 moved them, one banner per
/// file, read as a directory so a new file there is scanned without a row — as
/// `(name, is_async, body)`.
///
/// A source scan, like `gh.rs`'s own `every_tauri_command_in_this_module_is_
/// async_and_delegates` (#724) — same mechanics, applied to the orchestration
/// module. Read from `CARGO_MANIFEST_DIR` rather than `include_str!` so a
/// tens-of-thousands-of-lines module is not baked into the test binary.
///
/// A chunk counts only when the first non-attribute line after the marker is
/// the `pub fn` / `pub async fn` itself, so the marker appearing inside a doc
/// comment (it does — `run_blocking`'s doc names it) is skipped rather than
/// mis-attributed to whatever function happens to follow.
fn orchestration_command_sites() -> Vec<(String, bool, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/orchestration");
    let mut paths = vec![root.join("mod.rs")];
    let entries: Vec<fs::DirEntry> = fs::read_dir(root.join("commands"))
        .expect("src/orchestration/commands/ must be readable from the manifest dir")
        .map(|e| e.expect("dir entry"))
        .collect();
    // A nested module directory (`commands/foo/mod.rs`) would be read by no
    // part of this site list, so a command in it would be judged by nothing. Refused
    // outright rather than scanned (#3547 review, rev-std N2): the layout is one
    // file per banner, and a subdirectory is a layout decision to make here first.
    let subdirs: Vec<String> = entries
        .iter()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        subdirs.is_empty(),
        "src/orchestration/commands/ must hold no subdirectory — found {subdirs:?}, which no \
         guard row reads"
    );
    let mut commands: Vec<_> = entries
        .iter()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .collect();
    commands.sort();
    paths.extend(commands);
    // Joined on a newline: a body ends at the first column-0 `}` below, and
    // every file ends on one, so no site's body can run into the next file.
    let src = paths
        .iter()
        .map(|p| fs::read_to_string(p).unwrap_or_else(|e| panic!("read {}: {e}", p.display())))
        .collect::<Vec<_>>()
        .join("\n");
    // Split so this test's own source never matches the marker it scans for.
    let marker = concat!("#[tauri::", "command]");
    let mut out = Vec::new();
    for chunk in src.split(marker).skip(1) {
        let mut sig: Option<&str> = None;
        for line in chunk.lines() {
            let t = line.trim_start();
            if t.is_empty() || t.starts_with("#[") || t.starts_with("#!") {
                continue;
            }
            sig = Some(t);
            break;
        }
        let Some(sig) = sig else { continue };
        let is_async = sig.starts_with("pub async fn ");
        let Some(after) = sig
            .strip_prefix("pub async fn ")
            .or_else(|| sig.strip_prefix("pub fn "))
        else {
            continue; // not a command signature (a doc-comment mention)
        };
        let Some(paren) = after.find('(') else { continue };
        let name = after[..paren].trim().to_string();
        // The body runs from the signature to the first closing brace in
        // column 0 — top-level items always close there.
        let from_sig = &chunk[chunk.find(sig).unwrap_or(0)..];
        let body = match from_sig.find("\n}") {
            Some(end) => from_sig[..end].to_string(),
            None => from_sig.to_string(),
        };
        out.push((name, is_async, body));
    }
    out
}

/// The polled orchestration commands #743 S4c moves off the webview main
/// thread: each must be an `async fn` whose body actually delegates.
///
/// Both halves matter and #724's mutation round is why: `async` alone does not
/// move the work, because Tauri polls a command's future on the main thread —
/// an `async fn` that calls its sync body inline is exactly as blocking as the
/// sync command it replaced.
///
/// **Scope: an allow-list of eight, NOT set equality over the module** — and
/// that is a smaller guarantee than the `gh.rs`/`git.rs` scans this borrows its
/// mechanics from. Those assert over every command they contain, so a new
/// offender forces a deliberate update. This one pins that these eight *stay*
/// converted and says nothing about a ninth polled sync command landing later.
/// Refusing a new unargued sync command anywhere in the crate is **E1's** job
/// (`perf_dispatch.rs` + its `SYNC_COMMANDS` manifest, performance.md INV-1),
/// which is slice **S2** — so a reader who wants that half should look there
/// and not mistake this test for it (rev-231 finding 1).
#[test]
fn the_polled_orchestration_commands_are_async_and_delegate_off_thread() {
    const OFF_THREAD: &[&str] = &[
        "orch_pause_group",
        "orch_resume_group",
        "orch_group_usage",
        "orch_autonomy",
        "orch_workflow_status",
        "orch_tasks",
        "orch_audit",
        "orch_merge_queue",
    ];
    let sites = orchestration_command_sites();

    // Vacuity guards. A marker that stopped matching, or a module that moved,
    // must fail loudly rather than pass over nothing.
    assert!(
        sites.len() >= 60,
        "the scan found only {} command sites in orchestration/ — the marker or the \
         signature shape has drifted, and every assertion below would be vacuous",
        sites.len()
    );
    let (_, autopilot_async, _) = sites
        .iter()
        .find(|(n, _, _)| n == "agent_autopilot_flags")
        .cloned()
        .expect("agent_autopilot_flags is a command site");
    assert!(
        !autopilot_async,
        "the scan must be able to tell a sync command from an async one; \
         `agent_autopilot_flags` is a static table lookup with nothing to delegate, \
         so it is the counter-specimen"
    );

    for want in OFF_THREAD {
        let (_, is_async, body) = sites
            .iter()
            .find(|(n, _, _)| n == want)
            .cloned()
            .unwrap_or_else(|| panic!("{want} must exist as a command site"));
        assert!(
            is_async,
            "#743 S4c: `{want}` is polled on a fixed cadence and does blocking I/O, so it must \
             be an `async fn` — a sync command is dispatched directly on the webview thread"
        );
        assert!(
            body.contains("run_blocking("),
            "#743 S4c: `{want}` is `async` but its body never reaches `run_blocking(` — Tauri \
             polls the future on the main thread, so an inline body is still main-thread work \
             (#724's mutation finding). Body:\n{body}"
        );
    }
}

/// The source half of the same guarantee: `mcp.rs` — the whole of what an
/// agent can reach — contains no call to the answer entry point and never
/// names the source type. A behavioural sweep can only drive tools that exist
/// today; this is what a slice adding one tomorrow trips over.
#[test]
fn the_mcp_surface_has_no_path_to_the_answer_entry_point() {
    let mcp = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/orchestration/mcp.rs"))
        .expect("read mcp.rs");
    assert!(
        !mcp.contains("answer_question("),
        "mcp.rs calls answer_question — the MCP surface is agent-reachable, so an answer tool \
         there would let an agent settle the question a HUMAN was asked (#946). Answers enter \
         only through trusted surfaces; add an AnswerSource variant and its own entry point."
    );
    assert!(
        !mcp.contains("AnswerSource"),
        "mcp.rs names AnswerSource — see above; the agent-reachable surface must not be able to \
         construct an answer provenance."
    );

    // Nothing else in the backend may become an answering surface without this
    // test noticing: the type is defined in `humanq.rs`, supplied by the trusted
    // `orch_question_answer` command (`commands/humanside.rs`) and taken by
    // `registry/questions.rs` (#3498 P3c moved `answer_question` there from
    // `mod.rs`), and nowhere else.
    fn collect_rs(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    collect_rs(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")), &mut files);
    assert!(files.len() > 10, "the source scan found almost nothing — did the tree move?");
    let mut mentions: Vec<String> = files
        .iter()
        .filter(|p| fs::read_to_string(p).is_ok_and(|s| s.contains("AnswerSource")))
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .collect();
    mentions.sort();
    assert_eq!(
        mentions,
        vec!["humanq.rs".to_string(), "humanside.rs".to_string(), "questions.rs".to_string()],
        "AnswerSource escaped its homes (humanq.rs defines it; commands/humanside.rs's \
         orch_question_answer supplies it; registry/questions.rs's answer_question takes it). A new file \
         naming it is a new answering surface — \
         which may be right (#947's bridge is planned), but is never accidental: read \
         humanq.rs's trust-boundary section, then update this list deliberately."
    );

    // ---- The closed SET of answer sources ----
    //
    // The two assertions above pin WHERE the type may be named. Neither pins
    // WHAT it can spell, and that is the boundary's actual load-bearing claim:
    // "there is no variant for an agent, and adding one would defeat the
    // feature rather than extend it." Without this, `AnswerSource::Agent` could
    // be added inside `humanq.rs` — a legitimate home — and every check above
    // would stay green while the trust boundary quietly acquired an
    // agent-shaped source.
    //
    // Read off the declaration rather than matched in Rust on purpose: an
    // exhaustive `match` would fail to COMPILE on a new variant, and a compile
    // error is the one failure that tells a reader nothing about behaviour.
    // This fails with a sentence instead.
    let humanq_src =
        fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/orchestration/humanq.rs"))
            .expect("read humanq.rs");
    let body = humanq_src
        .split_once("pub enum AnswerSource {")
        .and_then(|(_, rest)| rest.split_once('}'))
        .map(|(body, _)| body.to_string())
        .expect(
            "AnswerSource's declaration is no longer findable — it was renamed, moved, or grew a \
             struct variant with its own braces. Whichever it is, this pin must be re-aimed \
             deliberately rather than left silently matching nothing.",
        );
    let mut variants: Vec<String> = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("//"))
        .map(|l| l.trim_end_matches(',').to_string())
        .collect();
    variants.sort();
    assert_eq!(
        variants,
        vec!["Webview".to_string()],
        "the set of spellable answer sources changed. EVERY variant of AnswerSource is a way an \
         answer can enter the registry, so this list IS the trust boundary — adding one grants a \
         new party the power to settle a question the human was asked. A trusted surface (#947's \
         paired chat bridge) is a legitimate addition; anything an AGENT can reach is not, and \
         no variant may ever be constructible from mcp.rs. Update this list only alongside \
         humanq.rs's trust-boundary section."
    );
}

/// The same source half for DISMISSAL (#2137) — a second power over the same
/// registry, so a second guard rather than a widened one.
///
/// The two are kept apart deliberately. `AnswerSource` and `DismissSource` are
/// separate closed sets precisely so that a surface trusted to answer does not
/// silently acquire the right to clear the human's queue, and a test that
/// folded them together would be the place that difference stopped being
/// checkable.
#[test]
fn the_mcp_surface_has_no_path_to_the_dismiss_entry_point() {
    let mcp = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/orchestration/mcp.rs"))
        .expect("read mcp.rs");
    assert!(
        !mcp.contains("dismiss_question("),
        "mcp.rs calls dismiss_question — the MCP surface is agent-reachable, so a dismiss tool \
         there would let an agent clear a question the HUMAN was asked, on the human's behalf \
         (#2137). An agent whose own question went stale has withdraw_question, which settles it \
         visibly as `withdrawn`."
    );
    assert!(
        !mcp.contains("DismissSource"),
        "mcp.rs names DismissSource — see above; the agent-reachable surface must not be able to \
         construct a dismissal provenance."
    );

    // Nothing else in the backend may become a dismissing surface without this
    // test noticing: the type is defined in `humanq.rs`, supplied by the trusted
    // `orch_question_dismiss` command (`commands/humanside.rs`) and taken by
    // `registry/questions.rs` (#3498 P3c moved `dismiss_question` there from
    // `mod.rs`), and nowhere else.
    fn collect_rs(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    collect_rs(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")), &mut files);
    assert!(files.len() > 10, "the source scan found almost nothing — did the tree move?");
    let mut mentions: Vec<String> = files
        .iter()
        .filter(|p| fs::read_to_string(p).is_ok_and(|s| s.contains("DismissSource")))
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .collect();
    mentions.sort();
    assert_eq!(
        mentions,
        vec!["humanq.rs".to_string(), "humanside.rs".to_string(), "questions.rs".to_string()],
        "DismissSource escaped its homes (humanq.rs defines it; commands/humanside.rs's \
         orch_question_dismiss supplies it; registry/questions.rs's dismiss_question takes it). A new file \
         naming it is a new dismissing surface — \
         never accidental: read humanq.rs's trust-boundary section, then update this list \
         deliberately."
    );

    // ---- The closed SET of dismiss sources ----
    //
    // Read off the declaration rather than matched in Rust, for the answer
    // guard's reason: an exhaustive `match` fails to COMPILE on a new variant,
    // and a compile error is the one failure that tells a reader nothing about
    // behaviour. This fails with a sentence instead.
    let src =
        fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/orchestration/humanq.rs"))
            .expect("read humanq.rs");
    let body = src
        .split_once("pub enum DismissSource {")
        .and_then(|(_, rest)| rest.split_once('}'))
        .map(|(body, _)| body.to_string())
        .expect(
            "DismissSource's declaration is no longer findable — it was renamed, moved, or grew \
             a struct variant with its own braces. Whichever it is, this pin must be re-aimed \
             deliberately rather than left silently matching nothing.",
        );
    let mut variants: Vec<String> = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("//"))
        .map(|l| l.trim_end_matches(',').to_string())
        .collect();
    variants.sort();
    assert_eq!(
        variants,
        vec!["Webview".to_string()],
        "the set of spellable dismiss sources changed. Every variant is a party empowered to \
         clear a question the human was asked WITHOUT answering it, which is a different power \
         from answering and is why this list is not AnswerSource's. Nothing an agent can reach \
         belongs here."
    );
}

/// The backend's demo-gate set is a MIRROR of the board's, and this is what
/// stops the two spellings from drifting.
///
/// Scanned rather than duplicated: the frontend list is the one the board's own
/// chips and pickers read, so a status added there and not here would leave a
/// task parked on a human with no item ever raised. The scan resolves the
/// `PROTOTYPE_STATUS` identifier the TS list is written with, and PANICS rather
/// than passing if it cannot find either declaration — a guard that silently
/// watches nothing is worse than no guard.
#[test]
fn the_backend_demo_gate_set_matches_the_boards() {
    const TASKBOARD: &str = include_str!("../../../src/taskboard.ts");

    fn const_string(src: &str, name: &str) -> String {
        let decl = format!("export const {name} = \"");
        let start = src
            .find(&decl)
            .unwrap_or_else(|| panic!("src/taskboard.ts no longer declares `{name}` as a string \
                                       literal — this guard cannot resolve the demo-gate set"))
            + decl.len();
        let rest = &src[start..];
        rest[..rest.find('"').expect("unterminated string literal")].to_string()
    }

    let prototype = const_string(TASKBOARD, "PROTOTYPE_STATUS");
    let decl = "export const DEMO_STATUSES = [";
    let start = TASKBOARD
        .find(decl)
        .expect("src/taskboard.ts no longer declares `DEMO_STATUSES` — this guard watches nothing")
        + decl.len();
    let rest = &TASKBOARD[start..];
    let body = &rest[..rest.find(']').expect("unterminated DEMO_STATUSES array")];

    let front: Vec<String> = body
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|tok| match tok.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
            Some(lit) => lit.to_string(),
            // The only identifier the list is written with today. A NEW one
            // panics rather than being skipped, so the guard cannot quietly
            // start comparing a shorter list.
            None if tok == "PROTOTYPE_STATUS" => prototype.clone(),
            None => panic!(
                "DEMO_STATUSES member {tok:?} is neither a string literal nor a known constant — \
                 teach this guard to resolve it rather than letting it compare a short list"
            ),
        })
        .collect();

    assert!(!front.is_empty(), "the parsed frontend set must not be empty");
    let mut back: Vec<String> =
        loomux_lib::orchestration::DEMO_GATED_STATUSES.iter().map(|s| s.to_string()).collect();
    let mut front_sorted = front.clone();
    back.sort();
    front_sorted.sort();
    assert_eq!(
        back, front_sorted,
        "DEMO_GATED_STATUSES (src-tauri) and DEMO_STATUSES (src/taskboard.ts) have drifted — a \
         status parked on the human in one and not the other is a demo whose needs-you item is \
         never raised (#1151)"
    );
    // And the predicate agrees with its own set, in both directions.
    for status in &front {
        assert!(loomux_lib::orchestration::is_demo_gated(status), "{status} must be gated");
    }
    assert!(!loomux_lib::orchestration::is_demo_gated("in-progress"));
    assert!(!loomux_lib::orchestration::is_demo_gated(""));
}

/// The source half of the same guarantee: `mcp.rs` — the whole of what an agent
/// can reach — contains no call to the resolve entry point and never names the
/// source type. A behavioural sweep can only drive tools that exist today; this
/// is what a slice adding one tomorrow trips over.
#[test]
fn the_mcp_surface_has_no_path_to_the_item_resolve_entry_point() {
    let mcp = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/orchestration/mcp.rs"))
        .expect("read mcp.rs");
    assert!(
        !mcp.contains("resolve_needs_you"),
        "mcp.rs names resolve_needs_you — the MCP surface is agent-reachable, so a resolve tool \
         there would let an agent certify that the HUMAN had looked at something (#1151). \
         Resolves enter only through trusted surfaces; add a ResolveSource variant and its own \
         entry point. (Prose does not get an exemption: see the note on the needs-you arms.)"
    );
    assert!(
        !mcp.contains("ResolveSource"),
        "mcp.rs names ResolveSource — see above; the agent-reachable surface must not be able to \
         construct a resolve provenance."
    );
    // #2137. A SEPARATE assertion rather than a widened one: the two entry
    // points have different names, so `!contains("resolve_needs_you")` says
    // nothing at all about the dismiss one, and a slice wiring a dismiss tool
    // in would leave every check above green.
    assert!(
        !mcp.contains("dismiss_needs_you"),
        "mcp.rs names dismiss_needs_you — the MCP surface is agent-reachable, so a dismiss tool \
         there would let an agent clear the human's own queue on their behalf (#2137). An agent \
         whose ask went stale has withdraw_attention, which settles it visibly as a withdrawal."
    );

    // Nothing else in the backend may become a resolving surface without this
    // test noticing: the type is defined in `needsyou.rs`, supplied by the trusted
    // commands (`commands/humanside.rs`, `commands/guardrails.rs`) and taken
    // by `registry/questions.rs` (#3498 P3c moved `resolve_needs_you` there
    // from `mod.rs`), and nowhere else.
    fn collect_rs(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    collect_rs(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")), &mut files);
    assert!(files.len() > 10, "the source scan found almost nothing — did the tree move?");
    let mut mentions: Vec<String> = files
        .iter()
        .filter(|p| fs::read_to_string(p).is_ok_and(|s| s.contains("ResolveSource")))
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .collect();
    mentions.sort();
    assert_eq!(
        mentions,
        vec![
            "guardrails.rs".to_string(),
            "humanside.rs".to_string(),
            "needsyou.rs".to_string(),
            "questions.rs".to_string(),
        ],
        "ResolveSource escaped its homes (needsyou.rs defines it; commands/humanside.rs's \
         orch_needs_you_resolve/dismiss and commands/guardrails.rs's orch_answer_pane_ui \
         supply it; registry/questions.rs's resolve_needs_you takes it). A new file naming it is a new \
         resolving surface — \
         which may one day be right, but is never accidental: read needsyou.rs's resolve-boundary \
         section, then update this list deliberately."
    );

    // ---- The closed SET of resolve sources ----
    //
    // The two assertions above pin WHERE the type may be named. Neither pins
    // WHAT it can spell, and that is the boundary's actual load-bearing claim:
    // there is no variant for an agent, and adding one would defeat the feature
    // rather than extend it. Without this, `ResolveSource::Agent` could be added
    // inside `needsyou.rs` — a legitimate home — and every check above would stay
    // green while the trust boundary quietly acquired an agent-shaped source.
    //
    // Read off the declaration rather than matched in Rust on purpose: an
    // exhaustive `match` would fail to COMPILE on a new variant, and a compile
    // error is the one failure that tells a reader nothing about behaviour. This
    // fails with a sentence instead.
    let src =
        fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/orchestration/needsyou.rs"))
            .expect("read needsyou.rs");
    let decl = src
        .split_once("pub enum ResolveSource {")
        .expect("ResolveSource's declaration moved — find it before weakening this test")
        .1
        .split_once('}')
        .expect("unterminated enum body")
        .0;
    let variants: Vec<&str> = decl
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("//") && !l.starts_with("///"))
        .map(|l| l.trim_end_matches(','))
        .collect();
    assert_eq!(
        variants,
        vec!["Webview", "WebviewDismiss"],
        "ResolveSource gained or lost a variant. Every one of them is an entry point loomux \
         itself controls, and there is deliberately no agent-shaped one — a `board` or `agent` \
         variant would make a weaker settle indistinguishable from the human's acknowledgement, \
         which is the one thing `resolved_by` exists to keep unambiguous. The board's \
         auto-resolve and an agent's withdraw write their own tags for exactly this reason. \
         `WebviewDismiss` (#2137) is the human again, in the same webview, saying something \
         DIFFERENT — it widens no boundary, it adds a second thing the surface loomux already \
         trusted can say, and it writes its own tag so the two stay apart."
    );
}
