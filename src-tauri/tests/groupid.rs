//! `GroupId` — the validated group identifier, and the path seams that can no
//! longer be handed an id that is not one (#904; layer 2 of #888 §0).
//!
//! Integration tests, not unit tests: they link the full lib, which on Windows
//! needs the comctl32-v6 manifest `build.rs` embeds via `-tests`-scoped link
//! args (CLAUDE.md constraint 4).
//!
//! The suite is in three parts, and the middle one is the one that would be
//! easy to leave out:
//!
//! 1. **Refusal** — every path-shaped id the constructor must reject.
//! 2. **Acceptance** — every id shape loomux actually mints or has on disk. A
//!    validator that rejects a real group id is not hardening, it is an outage,
//!    and this half is what makes the alphabet a claim rather than a guess.
//! 3. **The seams** — the sites that once each joined the root themselves,
//!    now all routed through `group_dir_at`, driven end to end.

use loomux_lib::orchestration::{
    generated_agent_handle, group_id_for_repo, promptsubmit_marker_path, solo_group_for_cwd, GroupId,
    GroupIdError, OrchRegistry, PathSegment, SOLO_GROUP,
};
use loomux_lib::sessions::detect_orch_signature;
use serde_json::json;

/// This file's one sanctioned `OrchRegistry::new` (#464, pinned by
/// `no_registry_construction_bypasses_the_test_agent_dir_overrides` in
/// `tests/orchestration/`). Nothing here spawns an agent, but the guard is
/// deliberately structural rather than case-by-case: a raw registry whose
/// agent-dir overrides are unset writes generated custom-agent files into the
/// developer's REAL `~/.claude/agents` on its first spawn, and "this test
/// doesn't spawn one *yet*" is exactly the reasoning that filled a real agents
/// dir with 1,111 stray files.
///
/// Takes the root rather than minting one, because these tests care about
/// where the root IS: the point of the escape probes is that a path lands
/// somewhere other than under it.
fn registry_at(root: &std::path::Path, scratch: &std::path::Path) -> OrchRegistry {
    let reg = OrchRegistry::new(root.to_path_buf());
    reg.set_claude_agents_dir_override(scratch.join("claude-agents"));
    reg.set_copilot_agents_dir_override(scratch.join("copilot-agents"));
    reg.set_compact_hook_dir_override(scratch.join("compacthook"));
    reg.set_copilot_hooks_dir_override(scratch.join("copilot-hooks"));
    reg
}

// ─────────────────────────── 1. refusal ───────────────────────────

/// The traversal alphabet, one shape per row. Each is a *distinct* way to name
/// something other than a single child of the orchestration root, so a
/// regression that re-opens one of them cannot hide behind the others passing.
#[test]
fn parse_refuses_every_path_shaped_group_id() {
    let cases: &[(&str, GroupIdError)] = &[
        // the classic traversal, and the pieces it is built from
        ("..", GroupIdError::IllegalChar('.')),
        ("../escaped", GroupIdError::IllegalChar('.')),
        ("../../../../Users/me/.ssh", GroupIdError::IllegalChar('.')),
        ("..\\escaped", GroupIdError::IllegalChar('.')),
        (".", GroupIdError::IllegalChar('.')),
        // a dot anywhere at all, which is what makes `..` unspellable
        ("g.1", GroupIdError::IllegalChar('.')),
        // separators, forward and back
        ("a/b", GroupIdError::IllegalChar('/')),
        ("a\\b", GroupIdError::IllegalChar('\\')),
        ("/absolute", GroupIdError::IllegalChar('/')),
        ("\\\\server\\share", GroupIdError::IllegalChar('\\')),
        // absolute-path markers and NTFS alternate data streams
        ("C:", GroupIdError::IllegalChar(':')),
        ("C:/Windows", GroupIdError::IllegalChar(':')),
        ("g:stream", GroupIdError::IllegalChar(':')),
        // nothing at all
        ("", GroupIdError::Empty),
        // bytes a filesystem or a log line would rather not see
        ("g\0x", GroupIdError::IllegalChar('\0')),
        ("g\nx", GroupIdError::IllegalChar('\n')),
        ("g x", GroupIdError::IllegalChar(' ')),
        (" g", GroupIdError::IllegalChar(' ')),
        ("g ", GroupIdError::IllegalChar(' ')),
        ("g*", GroupIdError::IllegalChar('*')),
        ("g?", GroupIdError::IllegalChar('?')),
        // non-ASCII: where homoglyph and normalization confusion would live
        ("grüppe", GroupIdError::IllegalChar('ü')),
        ("группа", GroupIdError::IllegalChar('г')),
        // a bare `-foo` is an option to any command line the id reaches
        ("-evil", GroupIdError::LeadingDash),
        ("--", GroupIdError::LeadingDash),
        // Windows device names: a path that opens a device, not a file
        ("con", GroupIdError::ReservedDeviceName),
        ("CON", GroupIdError::ReservedDeviceName),
        ("NuL", GroupIdError::ReservedDeviceName),
        ("com3", GroupIdError::ReservedDeviceName),
        ("LPT9", GroupIdError::ReservedDeviceName),
    ];
    for (raw, expected) in cases {
        assert_eq!(
            GroupId::parse(raw),
            Err(expected.clone()),
            "GroupId::parse({raw:?}) must be refused with {expected:?}"
        );
    }
}

/// The cap, exactly at the boundary in both directions — the half of a length
/// rule that off-by-one errors live in.
#[test]
fn parse_refuses_only_ids_past_the_length_cap() {
    let at_cap = "a".repeat(GroupId::MAX_LEN);
    assert!(
        GroupId::parse(&at_cap).is_ok(),
        "an id of exactly MAX_LEN must be accepted"
    );

    let over = "a".repeat(GroupId::MAX_LEN + 1);
    assert_eq!(
        GroupId::parse(&over),
        Err(GroupIdError::TooLong(GroupId::MAX_LEN + 1))
    );
}

/// The refusal must be a refusal, not a repair. If `parse` ever started
/// trimming or stripping, two different strings would name one directory — and
/// a membership check and a path join would then disagree about which group
/// they were talking about.
#[test]
fn parse_never_rewrites_an_id_into_a_valid_one() {
    for raw in ["  g-1  ", "g-1/", "/g-1", "g-1\n", "-g-1"] {
        assert!(
            GroupId::parse(raw).is_err(),
            "{raw:?} must be REFUSED, not normalized into a neighbouring valid id"
        );
    }
}

/// Deserialization is a construction site. A state file written by an older
/// build — or edited by hand — must not be able to hand the process an id the
/// constructor would have refused.
#[test]
fn deserialization_goes_through_the_same_gate() {
    assert_eq!(
        serde_json::from_str::<GroupId>("\"repo-1a2b3c4d\"")
            .unwrap()
            .as_str(),
        "repo-1a2b3c4d"
    );
    assert!(
        serde_json::from_str::<GroupId>("\"../escaped\"").is_err(),
        "a traversal id in a persisted file must fail to deserialize"
    );
    // …and the wire shape is unchanged: a bare string, so no persisted file or
    // frontend payload changes format.
    assert_eq!(
        serde_json::to_string(&GroupId::parse("repo-1a2b3c4d").unwrap()).unwrap(),
        "\"repo-1a2b3c4d\""
    );
}

// ────────────────────────── 2. acceptance ──────────────────────────

/// Every id shape loomux mints or has on disk today. Sourced from the code
/// rather than invented: `group_id_for_repo`'s `{slug}-{8hex}`, the `-{n}`
/// concurrency suffix `create_group_ex` appends, the `SOLO_GROUP` constant, the
/// short ids this repo's own suite uses, and two real ids off live groups.
#[test]
fn parse_accepts_every_group_id_shape_the_codebase_actually_uses() {
    let real: &[&str] = &[
        // group_id_for_repo: {slug}-{8hex}
        "loomux-68435179",
        "repo-1a2b3c4d",
        "sempkg-74fe4043",
        // slug keeps '_' and digits, and may be a bare "repo" fallback
        "my_repo-00000000",
        "repo-ffffffff",
        "2024-deadbeef",
        // the -{n} suffix for concurrent groups on one repo
        "loomux-testbed-cc077f09-2",
        "repo-1a2b3c4d-10",
        // the reserved solo pseudo-group
        SOLO_GROUP,
        // a standalone pane's per-repository group (#3968): solo-{slug}-{16hex}
        "solo-loomux-0123456789abcdef",
        "solo-repo-ffffffffffffffff",
        // the shapes this repo's own test suite creates
        "g",
        "g1",
        "g-1",
        "group-1",
        "no-such-group",
        // historical worktree-derived shapes named in mod.rs's #502 note
        "loomux-tmpAB12cd-1a2b3c4d",
        "loomux-repo-1a2b3c4d",
    ];
    for id in real {
        assert!(
            GroupId::parse(id).is_ok(),
            "{id:?} is a group id loomux really uses — refusing it is an outage, not hardening"
        );
    }
}

/// The minter and the validator must not be able to disagree. This is the
/// no-regression property in its strongest available form: whatever repo path
/// goes in, what comes out is something `GroupId::parse` accepts.
///
/// The inputs are deliberately hostile *repo paths*, because that is the input
/// `group_id_for_repo` actually takes — including the one shape that used to
/// break the property (a repo directory whose name starts with `-`).
#[test]
fn the_minter_can_never_produce_an_id_its_own_validator_rejects() {
    let repos: &[&str] = &[
        "C:/tmp/repo",
        "C:\\Projects\\loomux",
        "/home/me/work/my_project",
        "C:/dev/-weird",
        "C:/dev/---",
        "C:/dev/....",
        "C:/dev/ ",
        "C:/dev/CON",
        "C:/dev/a-very-long-repository-directory-name-well-past-the-slug-cap",
        "C:/dev/ünïcödé",
        "C:/dev/repo with spaces",
        "C:/dev/repo/",
        "",
        "/",
    ];
    for repo in repos {
        let id = group_id_for_repo(repo);
        assert!(
            GroupId::parse(&id).is_ok(),
            "group_id_for_repo({repo:?}) minted {id:?}, which its own validator refuses"
        );
    }
}

/// The per-repository solo minter (#3968) is the third minter, and the same
/// property holds for it: whatever folder goes in, what comes out is an id the
/// validator accepts — including a folder named with a leading dash, non-ASCII,
/// or far past the slug cap. (A device name such as `CON` is not here: a folder
/// of that name cannot be made on Windows, and the slug filter is the same code
/// for it as for every name below.) A name this platform refuses is skipped, with
/// a floor so the loop cannot pass by skipping all.
#[test]
fn the_solo_repo_minter_can_never_produce_an_id_its_own_validator_rejects() {
    let tmp = tempfile::tempdir().unwrap();
    let mut minted = 0usize;
    for name in [
        "-weird",
        "---",
        "ünïcödé",
        "repo with spaces",
        "a-very-long-repository-directory-name-well-past-the-slug-cap",
        "x",
    ] {
        let dir = tmp.path().join(name);
        if std::fs::create_dir_all(dir.join(".git")).is_err() {
            continue;
        }
        let Some((id, _root)) = solo_group_for_cwd(&dir.to_string_lossy()) else {
            panic!("{name:?} exists, so it must name a group");
        };
        assert!(
            GroupId::parse(id.as_str()).is_ok(),
            "solo_group_for_cwd minted {id:?} for {name:?}, which its own validator refuses"
        );
        minted += 1;
    }
    assert!(minted >= 5, "the loop must really mint ids, not skip them all: {minted}");
}

// ─────────────────────────── 3. the seams ───────────────────────────

/// **What slice 2 changed about this section, stated up front.**
///
/// In slice 1 these seams took `&str` and refused at the join, so each had a
/// test passing it `"../escaped"` and asserting the refusal. They now take a
/// [`GroupId`], and those refusal tests are GONE — not weakened, *unspellable*:
/// there is no way to hand a traversal id to any of them any more. The property
/// moved from a runtime assertion to the type, where
/// `parse_refuses_every_path_shaped_group_id` pins it once for all of them.
///
/// What is left here is what a type cannot state on its own: that a **validated**
/// id lands where it should, under the root and nowhere else. That is the
/// containment half, and it is the half a refusal test never covered.

/// Every group-scoped path descends from the one declared root helper, so this
/// is the property that replaces four separate "refuses a traversal" tests: for
/// an id the constructor accepts, every seam produces a path INSIDE the root.
///
/// The positive assertions are not decoration — without them a `group_dir` that
/// had stopped returning anything at all would still pass a containment check.
#[test]
fn every_group_scoped_path_lands_under_the_orchestration_root() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("orchestration");
    let reg = registry_at(&root, tmp.path());
    let g = GroupId::parse("repo-1a2b3c4d").unwrap();

    // The audit writer, driven for real: the file exists, and it is under the
    // root rather than beside it.
    reg.audit(&g, "human", "probe", json!({ "probe": "#904" }));
    let audit = root.join("repo-1a2b3c4d").join("audit.jsonl");
    assert!(audit.is_file(), "a valid group id must audit normally");

    // The two free-function seams, which take a bare `root` and therefore used
    // to each own a join of their own.
    let marker = promptsubmit_marker_path(&root, &g, &PathSegment::parse("w-1").unwrap());
    assert_eq!(marker, root.join("repo-1a2b3c4d").join("hooks").join("w-1.promptsubmit.jsonl"));

    let db = reg.opencode_db_path(&g);
    assert!(
        db.starts_with(&root),
        "opencode_db_path escaped the root: {}",
        db.display()
    );
}

/// The handle that becomes a FILE NAME under `~/.claude/agents` and
/// `~/.copilot/agents` — the one interpolation whose blast radius is outside
/// loomux's own root entirely.
///
/// The refusal is now the type's (see this section's opening note). What still
/// needs asserting is that a handle built from a *valid* id carries no path
/// separator of its own: this string is used as a filename, and `end_group`'s
/// reclaim matches on its shape.
#[test]
fn the_generated_agent_handle_is_a_single_filename_component() {
    let handle = generated_agent_handle(&GroupId::parse("g-1").unwrap(), "worker")
        .expect("a valid group id must produce a handle");
    assert_eq!(handle, "loomux-g-1-worker");
    assert!(
        !handle.contains('/') && !handle.contains('\\') && !handle.contains(".."),
        "the handle is used as a FILE NAME under the user's CLI agents dir: {handle:?}"
    );
}

/// **The single-assembly-point claim, as a test rather than as prose** (#904).
///
/// The design note and `groupid.rs`'s module doc both say a group path is built
/// in one place and only there. That sentence was *false* for the whole of
/// slice 1 — `append_audit` and `promptsubmit_marker_path` each had a join of
/// their own — and nothing caught it but a reviewer.
///
/// # Why this is the third version
///
/// v1 was eleven literal needles; rev-440 broke it by naming `.join(g.as_str())`,
/// the exact line this change deleted from `sessions.rs`. v2 parsed arguments
/// structurally but decided "is this a group?" from the **binding's name**
/// (`group`/`gid`/`g.id`), so rev-450 broke it with the same line — `g` is not
/// on that list. Any guard that asks what a variable is *called* can be stepped
/// over by renaming it, and a security tripwire with that property is theatre.
///
/// # So this one does not ask about names at all
///
/// It is **default-deny on two name-independent axes**, and a group path has to
/// cross at least one of them:
///
/// 1. **The receiver.** A group path is `<orchestration root>/<group>`, so every
///    expression that builds a path *from the root* is denied unless it is on
///    [`ROOT_USES`]. That catches `default_root().join(g.as_str())` — rev-450's
///    case — because the offending part is the receiver, whatever the argument
///    is called. It also catches clone-then-`push`, since the `.clone()` is
///    itself a root use.
/// 2. **The `.as_str()` shape.** Turning a typed id into a path component is
///    spelled `x.as_str()`, and `Vec<String>::push(x.as_str())` does not
///    compile — so a `.join(…as_str())` or `.push(…as_str())` is a path build
///    almost by construction, regardless of receiver or name. Exactly one is
///    permitted: `group_dir_at`'s own.
///
/// A third, weaker pass keeps the old name heuristic as a *supplement* for a
/// group joined onto some already-derived directory. It is allowed to be
/// incomplete; the two axes above are near-total — the one shape that crosses
/// neither is a [`ROOT_USES`]-sanctioned root alias feeding a path component
/// built without `.as_str()`, which is exactly what this weaker pass is here to
/// catch.
///
/// # Scope: both production source roots, and why the second one is required
///
/// Every `.rs` under `src-tauri/src` **and** under `crates/loomux-engine/src`.
/// Tests are not scanned — they build expected paths from group ids constantly,
/// which is their job.
///
/// The compiler covers what no scan can: `GroupId` has no `AsRef<Path>`, so it
/// cannot reach a `join` as a *value*. That absence is asserted here, since
/// nothing else enforces it.
///
/// That assertion is what forces the second root, and it is a security
/// property, not tidiness. `GroupId` is defined in `loomux-engine` (#888 slice
/// A2), and Rust's orphan rule means a foreign impl of a foreign trait —
/// `AsRef<Path>` for `GroupId` — can be written in **exactly one crate**: the
/// one that owns the type. So the only directory where the violation can now be
/// spelled at all is `crates/loomux-engine/src`. A scan confined to
/// `src-tauri/src` would still pass every run, forever, while watching a
/// directory the defect can no longer reach — an inert tripwire that reads as
/// enforcement, which is worse than no test, because CLAUDE.md constraint 6
/// cites this assertion as the enforcement of the whole `group_id` path-trust
/// boundary.
///
/// The generalization for the batches still to come: when a type moves, the
/// question is not "where did the violation used to live" but **"where can it
/// be spelled now"** — and for a trait impl the orphan rule answers that
/// exactly. `ROOTS` below asserts per root that it found files, and a further
/// assertion pins that the file *defining* `GroupId` was actually in scope, so
/// a stale root fails loudly instead of scanning nothing.
///
/// The same move is why the impl is now matched on its **shape** rather than on
/// the single spelling `impl AsRef<Path> for GroupId`: the defining file
/// imports neither `Path` nor `AsRef` by a qualified path, so the qualified
/// forms are the likely ones there, and a scan that only knew the bare form
/// would report green on them.
///
/// # What this scan catches, and what it does not
///
/// Stated plainly, because a guard that implies completeness it does not have
/// is how the *previous* two versions of this test came to be trusted while
/// broken. This is a **textual** scan; the honest claim is "it catches the
/// spellings anyone would actually write", not "it cannot be evaded".
///
/// Caught:
///
/// - both production source roots (`ROOTS`), i.e. every directory where the
///   impl can legally be written at all;
/// - the `AsRef<…Path>` impl with either position qualified or bare —
///   `impl AsRef<Path>`, `impl AsRef<std::path::Path>`,
///   `impl std::convert::AsRef<Path>`, and the mixed forms;
/// - the two name-independent join axes (the root receiver, and the
///   `.as_str()` path-component shape), whatever the binding is called.
///
/// **Not** caught, and no attempt is made to:
///
/// - an **aliased import** — `use std::path::Path as P;` then
///   `impl AsRef<P> for GroupId`. The text simply is not there to match.
/// - a **macro-generated** impl, for the same reason.
/// - an impl **header split across lines**: this scan reads one line at a time.
/// - **`PathBuf::push`**, which cannot be told from `Vec::push` textually. It
///   appears nowhere in either crate today; it would not be caught if it were
///   the first one added.
/// - a `GroupId` reached through a **re-export alias** in the impl header.
///
/// That tail is unbounded, and chasing it with more pattern-matching buys less
/// than it costs — a scan is not a type system. What actually holds the
/// property is the **compiler**: with no `AsRef<Path>` in the tree, a `GroupId`
/// cannot reach a `join` as a value at all. This scan is defence in depth over
/// the *string* inside one, and over a second assembly point growing back; it
/// is the cheaper half of the guarantee, not the load-bearing one.
#[test]
fn the_orchestration_root_is_joined_with_a_group_in_exactly_one_place() {
    /// The declared path-assembly points, one per identifier family, each
    /// matched on its exact text and each required to appear **exactly once**.
    ///
    /// #904 landed this as a single `&str` because there was a single family.
    /// #925 added the second — `copilot_session_dir_at`, for the agent-session
    /// id — and the shape generalizes rather than duplicating: a new family
    /// adds a row here and inherits the exactly-once count, instead of growing
    /// a parallel test that could drift from this one.
    const PERMITTED: &[(&str, &str)] = &[
        (
            "root.join(group.as_str())",
            "group_dir_at — the group family (#904)",
        ),
        (
            "root.join(session.as_str())",
            "copilot_session_dir_at — the agent-session family (#925)",
        ),
    ];

    /// Every sanctioned expression that builds a path from the orchestration
    /// root. Anything else that touches it is a finding until it is argued for
    /// and added here — that is what makes this default-deny rather than a
    /// blocklist. Normalized (whitespace collapsed) before comparison.
    const ROOT_USES: &[&str] = &[
        // The assembly point itself, and the two free-function seams that hand
        // the root to it rather than joining it themselves.
        "group_dir_at(&self.root, group)",
        "append_audit(&self.root, group, actor, action, detail);",
        // Non-group paths under the root: per-CLI home overrides, the agent
        // sequence counter. Literal or `format!`-built, never a caller's id.
        "Some(self.root.join(format!(\"{}-{sub}\", cli_dir.trim_start_matches('.'))))",
        "return Some(self.root.join(\"copilot-home\"));",
        // #2515 C1: codex's home, and the same #502 containment rule its
        // copilot neighbour above is here for — a registry that is not the
        // user's live one gets a stand-in INSIDE its own root rather than
        // reaching `$CODEX_HOME`/`~/.codex`, so a throwaway registry (every
        // `test_registry()` in this suite) cannot leave profile files in a
        // human's real codex home. A literal segment, never a caller's id: the
        // agent id becomes a FILE NAME under this directory, and that half is
        // sanctioned separately in `tests/pathseg.rs`.
        "return Some(self.root.join(\"codex-home\"));",
        "self.root.join(\"agent-seq.json\")",
        // Siblings of the root, not children of it.
        "self.root.parent().unwrap_or(&self.root).join(\"ghshim\")",
        "self.root.parent().unwrap_or(&self.root).join(\"compacthook\")",
        // Handing the root itself onward: `state_root()`, and two background
        // tasks that own a clone. None of these append a segment.
        "self.root.clone()",
        "let root = self.root.clone();",
        "let root = reg.root.clone();",
    ];

    fn normalize(line: &str) -> String {
        line.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Does this line build a path *from the orchestration root*?
    fn touches_root(line: &str) -> bool {
        let n = line.replace(' ', "");
        ["self.root", "reg.root", "state_root()", "default_root()"]
            .iter()
            .any(|r| n.contains(r))
            && [".join(", ".push(", ".clone()", ".to_path_buf()", ".parent()"]
                .iter()
                .any(|m| n.contains(m))
    }

    /// Argument text of every `.join(`/`.push(` on this line, to the matching
    /// close paren (nesting-aware, so `format!("{a}-{b}")` is read whole).
    fn call_args(line: &str, openers: &[&str]) -> Vec<String> {
        let mut out = Vec::new();
        for opener in openers {
            let mut from = 0usize;
            while let Some(rel) = line[from..].find(opener) {
                let start = from + rel + opener.len();
                let mut depth = 1i32;
                let mut end = line.len();
                for (i, c) in line[start..].char_indices() {
                    match c {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                end = start + i;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                out.push(line[start..end].to_string());
                from = start;
            }
        }
        out
    }

    /// Axis 2: a path component made by unwrapping a typed value.
    fn is_as_str_component(arg: &str) -> bool {
        let t = arg.trim();
        // A tuple argument is a `Vec::push`, never a path build.
        !t.starts_with('(') && t.ends_with(".as_str()")
    }

    /// Supplementary heuristic only — see the doc. Literals are never groups.
    fn names_a_group(arg: &str) -> bool {
        let t = arg.trim();
        if t.starts_with('"') && t.ends_with('"') && t.len() >= 2 {
            return false;
        }
        let a = t.replace(['&', '*', ' '], "");
        a.contains("group") || a.contains("gid") || a.contains("g.id") || a.contains("info.id")
    }

    /// Every PRODUCTION source root in the workspace, each with the crate label
    /// an offender from it is reported under — two crates can hold a `mod.rs`,
    /// and a bare file name would no longer say which one.
    ///
    /// The engine root is not symmetry; see this test's doc for why leaving it
    /// out would make the `AsRef<Path>` assertion below unfalsifiable.
    const ROOTS: &[(&str, &str)] = &[
        ("src-tauri", concat!(env!("CARGO_MANIFEST_DIR"), "/src")),
        (
            "loomux-engine",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../crates/loomux-engine/src"),
        ),
    ];

    let mut files: Vec<(&str, std::path::PathBuf)> = Vec::new();
    for (label, root) in ROOTS {
        let mut found = Vec::new();
        collect_rs_files(std::path::Path::new(root), &mut found);
        // Asserted PER ROOT rather than on the total: a mistyped or stale root
        // contributes nothing and would hide behind the other root's file
        // count. `collect_rs_files` returns silently on an unreadable dir, so
        // without this a wrong path is indistinguishable from a clean scan.
        assert!(
            !found.is_empty(),
            "no `.rs` found under the {label} source root ({root}) — a root that scans nothing \
             is a tripwire that cannot fire"
        );
        files.extend(found.into_iter().map(|p| (*label, p)));
    }
    assert!(files.len() > 5, "the source scan found almost nothing — check the paths");

    // The anchor, and the assertion that survives the NEXT move. A file count
    // cannot tell "both roots scanned" from "one root scanned twice"; what has
    // to be in scope is the file that DEFINES `GroupId`, because the orphan rule
    // puts the only writable `impl AsRef<Path> for GroupId` there and nowhere
    // else. Matched on content rather than on a path, so slice A3/A4 may
    // relocate the module again and this fails loudly instead of quietly
    // scanning past it.
    assert!(
        files.iter().any(|(_, p)| {
            std::fs::read_to_string(p).is_ok_and(|s| s.contains("pub struct GroupId(String)"))
        }),
        "the scan never reached the file that DEFINES `GroupId`. Wherever that file lives is the \
         one crate an `impl AsRef<Path> for GroupId` can legally be written in (orphan rule), so \
         a scan that misses it enforces nothing — add its source root to `ROOTS`."
    );

    let mut offenders: Vec<String> = Vec::new();
    let mut permitted_seen = vec![0usize; PERMITTED.len()];
    let mut has_asref_path_impl = false;

    for (label, path) in &files {
        let src = std::fs::read_to_string(path).unwrap();
        let name = format!("{label}/{}", path.file_name().unwrap().to_string_lossy());
        for (i, line) in src.lines().enumerate() {
            let trimmed = line.trim_start();
            // A comment may spell the construct literally — several do, to
            // explain this very rule.
            if trimmed.starts_with("//") {
                continue;
            }
            // The `AsRef<Path>` absence, matched on SHAPE rather than on one
            // spelling — of the TYPE or of the TRAIT. Neither is spelled bare
            // unless the file imports it, and the file that now DEFINES
            // `GroupId` imports neither, so the qualified forms are the likely
            // ones here and a needle pinned to `impl AsRef<Path>` would step
            // over them while reporting green. Both positions are therefore
            // matched by suffix:
            //
            //   impl AsRef<Path>                  for GroupId
            //   impl AsRef<std::path::Path>       for GroupId
            //   impl std::convert::AsRef<Path>    for GroupId
            //   impl core::convert::AsRef<std::path::Path> for GroupId   (and mixed)
            //
            // Deliberately NOT chased further: an aliased import
            // (`use std::path::Path as P`), a macro-generated impl, a header
            // split across lines. Those are unbounded for a textual scan and
            // more regex buys less than it costs — see this test's doc, which
            // states the residual limits rather than claiming completeness.
            // `AsRef<str>`/`Borrow<str>`, which `GroupId` legitimately has, do
            // not end in `Path`, and `Borrow` is not in the trait position.
            let n = trimmed.replace(' ', "");
            if let Some((head, _)) = n.split_once(">forGroupId") {
                if let Some((before_trait, ty)) = head.rsplit_once("AsRef<") {
                    // `impl`, or `impl` + a module path ending in `convert::`.
                    // Suffix-matched so an attribute or `pub` before it is fine.
                    let in_trait_position = before_trait.ends_with("impl")
                        || (before_trait.contains("impl")
                            && before_trait.ends_with("convert::"));
                    let names_path = ty == "Path" || ty.ends_with("::Path");
                    if in_trait_position && names_path {
                        has_asref_path_impl = true;
                    }
                }
            }
            if let Some(i) = PERMITTED.iter().position(|(text, _)| line.contains(text)) {
                permitted_seen[i] += 1;
                continue;
            }
            let mut flag = |why: &str| {
                offenders.push(format!("{name}:{}: [{why}] {trimmed}", i + 1));
            };
            // Axis 1 — default-deny on the root.
            if touches_root(line) && !ROOT_USES.contains(&normalize(trimmed).as_str()) {
                flag("unsanctioned use of the orchestration root");
            }
            // Axis 2 — the `.as_str()` path-component shape, any receiver.
            // `.push(` belongs to THIS axis only: `Vec<String>::push(x.as_str())`
            // does not compile, so an `.as_str()` push is a path build — but a
            // plain `Vec::push(group.clone())` is not, and feeding `.push(` to
            // the name heuristic below flagged 21 of them.
            if call_args(line, &[".join(", ".push("])
                .iter()
                .any(|a| is_as_str_component(a))
            {
                flag("`.as_str()` path component outside a declared assembly point");
            } else if call_args(line, &[".join("]).iter().any(|a| names_a_group(a)) {
                flag("argument names a group");
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "a group path must be assembled ONLY in `group_dir_at` (#904), and the orchestration \
         root may only be used as `ROOT_USES` sanctions. Found {} site(s):\n{}\n\nIf one of these \
         is legitimate, add its exact normalized text to `ROOT_USES` with a comment saying why \
         — that argument is the point of this test.",
        offenders.len(),
        offenders.join("\n")
    );
    for (i, (text, whose)) in PERMITTED.iter().enumerate() {
        assert_eq!(
            permitted_seen[i], 1,
            "expected exactly one `{text}` — {whose} — found {}. Zero means the declared \
             assembly point was renamed or deleted and this scan is now watching nothing; more \
             than one means a second assembly point grew back.",
            permitted_seen[i]
        );
    }
    assert!(
        !has_asref_path_impl,
        "`GroupId` must not implement `AsRef<Path>`: a validated id becomes a path only \
         through `group_dir_at`, and the impl would make every `join` in the tree a second \
         assembly point"
    );
}

/// **Every group-taking command parses at the boundary** (#904, rev-440 N1).
///
/// This is the guard whose absence let `orch_channel_connect` ship unthreaded
/// through a whole slice: the join guard above watches the *sink*, and nothing
/// watched the *source*. The invariant is mechanical, so it should be a scan
/// rather than a habit — a `#[tauri::command]` whose signature takes a
/// group-shaped `String` must call `command_group` (or `GroupId::parse`) in its
/// own body.
///
/// It is the more valuable of the two guards, because the sink is one function
/// and the sources are fifty.
///
/// **`FILES` is a list because group-taking commands stopped living in one
/// file** (#2663): `gh.rs` gained two, and a scan pointed at `mod.rs` alone
/// would have watched nothing where the newest source is. Each file carries its
/// OWN floor rather than contributing to one total, because a root that stops
/// being scanned reports zero silently and a shared floor absorbs that — the
/// same reason CLAUDE.md constraint 6 makes the join scan name every root.
/// Since #3498 P2 the orchestration commands live one banner per file in
/// `orchestration/commands/`, so that directory is rows — and a directory of
/// rows is the shape whose next file is the one nobody listed, which is why
/// the scan also requires every `.rs` there to be a row.
///
/// **`Option<String>` is matched as well as `String`**, for the same reason: a
/// group id a command may omit is still a group id, and `gh.rs`'s two take that
/// shape. The one pre-existing site of it, `resume_orch_session`'s `group_hint`,
/// already parses — so widening the parameter match added coverage without
/// adding a finding, which is what a widening should look like.
#[test]
fn every_group_taking_command_parses_its_id_at_the_boundary() {
    /// Every file holding `#[tauri::command]`s, with the floor of group-taking
    /// ones each must still yield.
    ///
    /// **`gh.rs`'s floor IS its population**, and the two numbers are different
    /// kinds of thing on purpose (rev-final round 1, finding 1). A floor of 1
    /// against a population of 2 would have passed with one of the two commands
    /// renamed out of the shape — `checked == 1 >= 1`, `unparsed` empty because
    /// the parameter no longer matches, and that command silently unscanned:
    /// exactly the "a root that stops being scanned reports zero silently"
    /// argument that split these floors, at half scale. gh.rs has two
    /// group-taking commands and will have two until someone adds one, so an
    /// exact floor costs a one-line edit when that happens and catches a rename
    /// of EITHER until then.
    ///
    /// **The orchestration commands stay slack**, and that asymmetry is argued
    /// rather than left over: they gain and lose group-taking commands most
    /// rounds, so an exact floor would fail on every unrelated addition and be
    /// relaxed within a week — which is how a guard stops guarding. When they
    /// all lived in `mod.rs` its one floor was 45; #3498 P2 split them one
    /// banner per file (68 group-taking at the split), so each of those files
    /// now carries a floor of 1 — a root that stops being scanned still reads
    /// 0 and fails on its own row — and the old 45 survives unchanged as
    /// [`ORCHESTRATION_FLOOR`] over their sum, so the scan must still SEE the
    /// class at the scale it did. `mod.rs` and `commands/mod.rs` are rows with
    /// a floor of 0: they hold no command today, but one added to either is
    /// still scanned. gh.rs's floor pins its class exactly.
    const FILES: &[(&str, usize)] = &[
        ("src/orchestration/mod.rs", 0),
        ("src/orchestration/commands/mod.rs", 0),
        ("src/orchestration/commands/attention.rs", 1),
        ("src/orchestration/commands/autonomy.rs", 1),
        ("src/orchestration/commands/channels.rs", 1),
        ("src/orchestration/commands/guardrails.rs", 1),
        ("src/orchestration/commands/humanside.rs", 1),
        ("src/orchestration/commands/launch.rs", 1),
        ("src/orchestration/commands/mergegate.rs", 1),
        ("src/orchestration/commands/panes.rs", 1),
        ("src/orchestration/commands/quick.rs", 1),
        ("src/orchestration/commands/tasks.rs", 1),
        ("src/gh.rs", 2),
    ];
    /// The floor `mod.rs` alone carried before #3498 P2, over the SUM of the
    /// orchestration rows.
    const ORCHESTRATION_FLOOR: usize = 45;

    // Every `.rs` in `orchestration/commands/` must be a row: a new command
    // file this scan does not read is one whose group ids nobody checks.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/orchestration/commands");
    let entries: Vec<std::fs::DirEntry> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()))
        .map(|e| e.expect("dir entry"))
        .collect();
    // A nested module directory (`commands/foo/mod.rs`) would be read by no
    // row in `FILES`, so a command in it would be judged by nothing. Refused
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
    let mut on_disk: Vec<String> = entries
        .iter()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".rs"))
        .map(|n| format!("src/orchestration/commands/{n}"))
        .collect();
    on_disk.sort();
    let mut rows: Vec<String> = FILES
        .iter()
        .map(|(rel, _)| rel.to_string())
        .filter(|rel| rel.starts_with("src/orchestration/commands/"))
        .collect();
    rows.sort();
    assert!(on_disk.len() >= 5, "read_dir found only {on_disk:?} — the directory moved");
    assert_eq!(
        on_disk, rows,
        "every file in src/orchestration/commands/ must be a FILES row, and every such row a file"
    );

    let mut orchestration_checked = 0usize;

    let mut unparsed = Vec::new();
    for (rel, floor) in FILES {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
        let src = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = src.lines().collect();

        let mut checked = 0usize;
        let mut i = 0usize;
        while i < lines.len() {
            if lines[i].trim() != "#[tauri::command]" {
                i += 1;
                continue;
            }
            // The command runs from here to the first column-0 `}`.
            let start = i;
            let mut end = i + 1;
            while end < lines.len() && lines[end] != "}" {
                end += 1;
            }
            let body: String = lines[start..=end.min(lines.len() - 1)].join("\n");

            // A group-shaped `String` PARAMETER (never a `&GroupId` — that is
            // already proof).
            //
            // Matched by SHAPE, not by a list of four names (rev-450 N12): find
            // each `: String` / `: Option<String>`, walk back over the identifier,
            // and ask whether THAT names a group. Scans the whole body text, not
            // line ends, because most of these signatures are one-liners — a
            // line-anchored version of this found 29 of `mod.rs`'s 48 and said so.
            let takes_group_string = [": String", ": Option<String>"].iter().any(|pat| {
                let b = body.as_bytes();
                let mut found = false;
                let mut from = 0usize;
                while let Some(rel) = body[from..].find(pat) {
                    let at = from + rel;
                    let mut s = at;
                    while s > 0 {
                        let c = b[s - 1] as char;
                        if c.is_ascii_alphanumeric() || c == '_' {
                            s -= 1;
                        } else {
                            break;
                        }
                    }
                    let name = &body[s..at];
                    if name.contains("group") || name == "gid" {
                        found = true;
                        break;
                    }
                    from = at + 2;
                }
                found
            });

            if takes_group_string {
                checked += 1;
                if !(body.contains("command_group(") || body.contains("GroupId::parse(")) {
                    let name = lines[start..=end.min(lines.len() - 1)]
                        .iter()
                        .find(|l| l.contains("pub async fn ") || l.contains("pub fn "))
                        .map(|l| l.trim().to_string())
                        .unwrap_or_else(|| format!("(command at line {})", start + 1));
                    unparsed.push(format!("{rel}:{}: {name}", start + 1));
                }
            }
            i = end + 1;
        }

        assert!(
            checked >= *floor,
            "expected at least {floor} group-taking commands in {rel}, found {checked} — the \
             scan is no longer matching the command shape there. A line-anchored version of \
             the parameter match once found 29 of `mod.rs`'s 48, and this floor is what said \
             so; a root that stops being scanned at all reports 0, which a single shared \
             floor would have absorbed."
        );
        if rel.starts_with("src/orchestration/") {
            orchestration_checked += checked;
        }
    }

    assert!(
        orchestration_checked >= ORCHESTRATION_FLOOR,
        "expected at least {ORCHESTRATION_FLOOR} group-taking commands across the orchestration \
         rows, found {orchestration_checked} — the scan has stopped seeing the class it guards"
    );

    assert!(
        unparsed.is_empty(),
        "every `#[tauri::command]` taking a group id must parse it at the boundary via \
         `command_group` (#904, CLAUDE.md constraint 6). {} do not:\n{}",
        unparsed.len(),
        unparsed.join("\n")
    );
}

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

/// A directory under the orchestration root is a name from OUTSIDE this
/// process — anything at all can create one. `session_roles` walks that
/// listing and feeds what it finds straight back into group-scoped reads, so
/// the listing is parsed, not trusted.
///
/// **The first version of this test could not fail** (rev-440 B3): it seeded the
/// squatter with `group.json` alone, and `session_roles` emits a row only per
/// record from `merged_records` — `agents.json` plus the audit log — so it
/// produced nothing with *or* without the parse filter, and would have held
/// just as well for a perfectly valid directory name. It asserted an emptiness
/// that had nothing to do with the guard.
///
/// So the squatter now carries a session-bearing `agents.json`: a row **would**
/// be emitted if the filter were removed. And the valid group beside it, seeded
/// identically, is the positive control that tells "filtered" apart from
/// "this fixture never produces anything" — the failure mode the first version
/// walked straight into.
#[test]
fn a_directory_that_is_not_a_well_formed_group_id_is_not_treated_as_a_group() {
    fn seed(root: &std::path::Path, dir_name: &str, session: &str) {
        let dir = root.join(dir_name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("group.json"),
            format!(r#"{{"group_id":"{dir_name}","repo":"C:/tmp/x"}}"#),
        )
        .unwrap();
        // One roster row with a session id — what `session_roles` turns into a
        // `SessionRole`. Absent this, the fixture proves nothing.
        std::fs::write(
            dir.join("agents.json"),
            format!(
                r#"[{{"id":"w-1","role":"worker","name":"w","session":"{session}",
                     "cwd":"C:/tmp/x","status":"running","updated_ms":1}}]"#
            ),
        )
        .unwrap();
    }

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("orchestration");
    let reg = registry_at(&root, tmp.path());

    seed(&root, "not a group!", "sess-squatter");
    seed(&root, "repo-1a2b3c4d", "sess-valid");

    let roles = reg.session_roles();

    // Positive control: the identically-seeded VALID group IS enumerated. If
    // this fails, the fixture is wrong and the negative assertion below is
    // worthless.
    assert!(
        roles.iter().any(|r| r.session_id == "sess-valid"),
        "the fixture must produce a row for a valid group — otherwise the refusal below is \
         vacuous. Got {} row(s): {:?}",
        roles.len(),
        roles.iter().map(|r| &r.session_id).collect::<Vec<_>>()
    );

    // The guard: the squatter, seeded the same way, is not.
    assert!(
        roles.iter().all(|r| r.session_id != "sess-squatter"),
        "a directory whose name is not a valid group id must not be enumerated as a group"
    );
}

/// The one group id in the codebase whose source is **agent-writable**: an
/// agent's own transcript. The scraped id is persisted into the session index
/// and comes back in as `resume_orch_session(group_hint)`, which joins it onto
/// the orchestration root.
///
/// The scrape's `take_while` alphabet already excluded separators, so these are
/// the shapes it let through and `GroupId::parse` does not.
#[test]
fn a_group_id_scraped_from_an_agent_written_transcript_is_validated() {
    let long = "a".repeat(GroupId::MAX_LEN + 1);
    for hostile in ["CON", "-evil", long.as_str()] {
        let text = format!("You are \"w\" (w-2), a worker agent in loomux group {hostile} for X.");
        let (role, gid) = detect_orch_signature(&text).unwrap();
        assert_eq!(role, "worker");
        assert_eq!(
            gid, None,
            "transcript-scraped group id {hostile:?} must read as no-group, not travel on to a path join"
        );
    }

    let ok = "You are \"w\" (w-2), a worker agent in loomux group sempkg-74fe4043 for X.";
    let (role, gid) = detect_orch_signature(ok).unwrap();
    assert_eq!(role, "worker");
    assert_eq!(gid.as_deref(), Some("sempkg-74fe4043"));
}
