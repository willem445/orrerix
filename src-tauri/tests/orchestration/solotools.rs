//! A standalone pane started with Orrerix tools (#3968): the per-repository
//! group it is minted into, and the task board, decision inbox and channel
//! pair that group gives it.
//!
//! One module of the `orchestration` integration-test target (`main.rs`).
//! Layout rules: docs/design/module-layout.md. The to-do half is in
//! `tests/todo.rs`, which owns the data-root redirection a to-do write needs.

use super::*;
use loomux_lib::orchestration::{group_id_for_repo, solo_group_for_cwd, solo_repo_root};

/// What the gate says to a solo pane that has a board and asks for a tool off
/// its surface.
const SOLO_GATE: &str = "is not on a standalone pane's surface";

/// Tool names the removed orchestration tiers used to list; the gate refuses every one.
const REMOVED_TOOLS: [&str; 15] = [
    "spawn_agent", "send_prompt", "kill_agent", "report", "list_agents", "get_state", "set_state",
    "queue_merge", "drive_review", "drive_plan", "message_orchestrator", "notify_when",
    "post_issue_comment", "group_usage", "read_playbook",
];

/// The surface, spelled out in the test too: it is the contract, and a list
/// read back out of the code under test would only agree with itself.
const SOLO_SURFACE: [&str; 19] = [
    "channel_send",
    "channel_status",
    "list_tasks",
    "get_task",
    "upsert_task",
    "remove_task",
    "ask_human",
    "list_questions",
    "withdraw_question",
    "request_attention",
    "withdraw_attention",
    "list_needs_you",
    "todo_list",
    "todo_get",
    "todo_add",
    "todo_update",
    "todo_complete",
    "todo_delete",
    "todo_restore",
];

/// `<parent>/<name>` with a `.git` directory: a repository as far as the
/// minter reads one.
pub(crate) fn repo_dir(parent: &Path, name: &str) -> PathBuf {
    let p = parent.join(name);
    fs::create_dir_all(p.join(".git")).unwrap();
    p
}

/// A linked worktree of `main`, laid out the way `git worktree add` does: a
/// `.git` FILE in the worktree naming an admin directory under the main
/// repository, which holds a `commondir` pointing at the main git directory and
/// a `gitdir` back-pointer to the worktree's `.git` file.
fn linked_worktree(parent: &Path, main: &Path, name: &str, relative: bool) -> PathBuf {
    worktree_of(parent, &main.join(".git"), name, relative)
}

/// [`linked_worktree`] over any git directory: the main `.git` of a normal
/// checkout, or a bare repository such as `repo.git`.
fn worktree_of(parent: &Path, git_dir: &Path, name: &str, relative: bool) -> PathBuf {
    let admin = git_dir.join("worktrees").join(name);
    fs::create_dir_all(&admin).unwrap();
    fs::write(admin.join("commondir"), "../..\n").unwrap();
    let wt = parent.join(name);
    fs::create_dir_all(&wt).unwrap();
    fs::write(admin.join("gitdir"), format!("{}\n", wt.join(".git").display())).unwrap();
    let target = if relative {
        format!("../{}/worktrees/{name}", git_dir.strip_prefix(parent).unwrap().display())
    } else {
        admin.to_string_lossy().into_owned()
    };
    fs::write(wt.join(".git"), format!("gitdir: {target}\n")).unwrap();
    wt
}

fn id_of(dir: &Path) -> String {
    solo_group_for_cwd(&dir.to_string_lossy())
        .unwrap_or_else(|| panic!("{} must name a group", dir.display()))
        .0
        .as_str()
        .to_string()
}

/// Mint a claude solo pane in `cwd` and bind it to a fake pty, as the
/// launcher's round trip does. Returns `(agent id, group, caller)`.
pub(crate) fn spawn_solo_in(reg: &OrchRegistry, cwd: &Path, pty: u32) -> (String, GroupId, Caller) {
    let prepared = reg.solo_prepare("claude", &cwd.to_string_lossy(), "solo pane").unwrap();
    let id = prepared["agent_id"].as_str().unwrap().to_string();
    let group = parse_gid(prepared["group"].as_str().unwrap());
    reg.solo_bind(&id, pty).unwrap();
    let token = reg.agent(&id).unwrap().token;
    let caller = reg.resolve_token(&token).expect("a solo pane's token must resolve");
    (id, group, caller)
}

/// Call one tool through the REAL dispatch. Returns `(is_error, text)`.
pub(crate) fn solo_call(reg: &OrchRegistry, c: &Caller, name: &str, args: Value) -> (bool, String) {
    let out = dispatch(reg, c, "tools/call", &json!({ "name": name, "arguments": args })).unwrap();
    let text = out["content"][0]["text"].as_str().unwrap_or("").to_string();
    (out["isError"] == json!(true), text)
}

pub(crate) fn solo_ok(reg: &OrchRegistry, c: &Caller, name: &str, args: Value) -> String {
    let (err, text) = solo_call(reg, c, name, args);
    assert!(!err, "{name} must succeed: {text}");
    text
}

pub(crate) fn solo_listing(reg: &OrchRegistry, c: &Caller) -> Vec<String> {
    dispatch(reg, c, "tools/list", &Value::Null).unwrap()["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap_or("").to_string())
        .collect()
}

// ---------- the id ----------

#[test]
fn a_repository_and_its_subfolders_name_one_group() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_dir(tmp.path(), "app");
    let sub = repo.join("src").join("deep");
    fs::create_dir_all(&sub).unwrap();
    assert_eq!(id_of(&repo), id_of(&sub), "a pane in a subfolder shares the repository's board");
    // Spelling the path differently (a trailing separator, a `.` component)
    // must not split the board either.
    let dotted = format!("{}{}.", repo.display(), std::path::MAIN_SEPARATOR);
    assert_eq!(id_of(&repo), id_of(Path::new(&dotted)));
}

#[test]
fn a_linked_worktree_names_its_main_repositorys_group() {
    let tmp = tempfile::tempdir().unwrap();
    let main = repo_dir(tmp.path(), "app");
    let abs = linked_worktree(tmp.path(), &main, "app-feature", false);
    let rel = linked_worktree(tmp.path(), &main, "app-other", true);
    let want = id_of(&main);
    assert_eq!(id_of(&abs), want, "an absolute gitdir resolves to the main repository");
    assert_eq!(id_of(&rel), want, "a relative gitdir resolves to the main repository");
    fs::create_dir_all(abs.join("src")).unwrap();
    assert_eq!(id_of(&abs.join("src")), want, "and so does a subfolder of the worktree");
    assert!(want.starts_with("solo-app-"), "the id carries the main checkout's name, not the worktree's: {want}");
    // The root, not just the id, is the MAIN checkout — it is what the to-do
    // workspace is keyed from.
    let root = solo_repo_root(&abs.to_string_lossy()).unwrap();
    assert_eq!(
        fs::canonicalize(&root).unwrap(),
        fs::canonicalize(&main).unwrap(),
        "a linked worktree's root is the main checkout"
    );
}

#[test]
fn a_forged_gitdir_pointer_names_the_folder_itself() {
    // `evil/.git` claims to be a worktree of `app` and points at its admin
    // directory — but that directory's back-pointer names `app-wt`, not `evil`.
    let tmp = tempfile::tempdir().unwrap();
    let main = repo_dir(tmp.path(), "app");
    let honest = linked_worktree(tmp.path(), &main, "app-wt", false);
    let evil = tmp.path().join("evil");
    fs::create_dir_all(&evil).unwrap();
    let admin = main.join(".git").join("worktrees").join("app-wt");
    fs::write(evil.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
    assert_eq!(id_of(&honest), id_of(&main), "control: the honest worktree still resolves to the main repository");
    assert_ne!(id_of(&evil), id_of(&main), "a forged pointer must not borrow another repository's board");
    let root = solo_repo_root(&evil.to_string_lossy()).unwrap();
    assert_eq!(fs::canonicalize(&root).unwrap(), fs::canonicalize(&evil).unwrap());
    // And an admin directory with no back-pointer at all proves nothing.
    fs::remove_file(admin.join("gitdir")).unwrap();
    assert_ne!(id_of(&honest), id_of(&main), "no back-pointer, no trust");
}

#[test]
fn a_self_made_admin_directory_outside_worktrees_names_the_folder_itself() {
    // `evil` writes its OWN admin directory, back-pointer and all, and names the
    // victim's `.git` as its `commondir`. Both git-shaped checks the pointer alone
    // can pass — the back-pointer agrees — but the admin directory is not under
    // the victim's `worktrees/`, where git always puts one.
    let tmp = tempfile::tempdir().unwrap();
    let victim = repo_dir(tmp.path(), "victim");
    let evil = tmp.path().join("evil");
    let admin = tmp.path().join("evil-admin");
    fs::create_dir_all(&evil).unwrap();
    fs::create_dir_all(&admin).unwrap();
    fs::write(admin.join("commondir"), format!("{}\n", victim.join(".git").display())).unwrap();
    fs::write(admin.join("gitdir"), format!("{}\n", evil.join(".git").display())).unwrap();
    fs::write(evil.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
    assert_ne!(id_of(&evil), id_of(&victim), "a self-made admin directory must not borrow the victim's board");
    let root = solo_repo_root(&evil.to_string_lossy()).unwrap();
    assert_eq!(fs::canonicalize(&root).unwrap(), fs::canonicalize(&evil).unwrap());

    // The same forgery INSIDE `victim/.git` but not under `worktrees/` fails too.
    let inside = victim.join(".git").join("elsewhere");
    fs::create_dir_all(&inside).unwrap();
    fs::write(inside.join("commondir"), "..\n").unwrap();
    fs::write(inside.join("gitdir"), format!("{}\n", evil.join(".git").display())).unwrap();
    fs::write(evil.join(".git"), format!("gitdir: {}\n", inside.display())).unwrap();
    assert_ne!(id_of(&evil), id_of(&victim), "an admin directory beside `worktrees/` is not a worktree's");

    // Control: the real layout, through the same helper the other tests use, resolves.
    let honest = linked_worktree(tmp.path(), &victim, "honest", false);
    assert_eq!(id_of(&honest), id_of(&victim));
}

#[test]
fn worktrees_of_a_bare_repository_share_one_group() {
    let tmp = tempfile::tempdir().unwrap();
    let bare = tmp.path().join("repo.git");
    fs::create_dir_all(&bare).unwrap();
    let a = worktree_of(tmp.path(), &bare, "wt-a", false);
    let b = worktree_of(tmp.path(), &bare, "wt-b", true);
    assert_eq!(id_of(&a), id_of(&b), "two worktrees of one bare repository share a board");
    let root = solo_repo_root(&a.to_string_lossy()).unwrap();
    assert_eq!(fs::canonicalize(&root).unwrap(), fs::canonicalize(&bare).unwrap(), "the bare directory is the root");
    assert!(id_of(&a).starts_with("solo-repogit-"), "{}", id_of(&a));
}

#[test]
fn different_repositories_name_different_groups_even_with_one_folder_name() {
    let tmp = tempfile::tempdir().unwrap();
    let a = repo_dir(&tmp.path().join("one"), "app");
    let b = repo_dir(&tmp.path().join("two"), "app");
    let c = repo_dir(tmp.path(), "other");
    let (ia, ib, ic) = (id_of(&a), id_of(&b), id_of(&c));
    assert_ne!(ia, ib, "two folders called `app` are two repositories");
    assert_ne!(ia, ic);
    assert!(ia.starts_with("solo-app-") && ib.starts_with("solo-app-"), "{ia} {ib}");
}

#[test]
fn a_folder_inside_no_repository_names_itself() {
    let tmp = tempfile::tempdir().unwrap();
    let plain = tmp.path().join("scratch");
    let child = plain.join("child");
    fs::create_dir_all(&child).unwrap();
    assert_ne!(id_of(&plain), id_of(&child), "with no repository above them, each folder is its own place");
    assert_eq!(id_of(&plain), id_of(&plain), "and the same folder is always the same place");
}

#[test]
fn a_submodule_style_gitfile_names_the_folder_it_sits_in() {
    // `.git` is a FILE here too, but it points at `.git/modules/<n>` with no
    // `commondir`: not a linked worktree, so there is no main checkout to find.
    let tmp = tempfile::tempdir().unwrap();
    let outer = repo_dir(tmp.path(), "outer");
    let modules = outer.join(".git").join("modules").join("inner");
    fs::create_dir_all(&modules).unwrap();
    let inner = outer.join("inner");
    fs::create_dir_all(&inner).unwrap();
    fs::write(inner.join(".git"), format!("gitdir: {}\n", modules.display())).unwrap();
    assert_ne!(id_of(&inner), id_of(&outer), "a submodule is its own repository");
}

#[test]
fn a_pane_with_no_usable_folder_has_no_group_to_share() {
    assert!(solo_group_for_cwd("").is_none());
    assert!(solo_group_for_cwd("   ").is_none());
    assert!(solo_group_for_cwd("C:/tmp/loomux-no-such-folder-3968").is_none());
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("a-file");
    fs::write(&file, "x").unwrap();
    assert!(solo_group_for_cwd(&file.to_string_lossy()).is_none(), "a file is not a folder");
}

#[test]
fn every_minted_id_is_one_the_validator_accepts_and_no_other_minter_makes() {
    let tmp = tempfile::tempdir().unwrap();
    let names = ["-weird", "ünïcödé", "A B", "UPPER", "a-very-long-repository-directory-name-well-past-the-slug-cap", "x"];
    let mut seen = HashSet::new();
    for name in names {
        let dir = repo_dir(tmp.path(), name);
        let id = id_of(&dir);
        assert!(GroupId::parse(&id).is_ok(), "{id:?} (from {name:?}) must pass the validator");
        assert!(id.starts_with("solo-"), "{id}");
        let (slug_and_dash, hex) = id.rsplit_once('-').unwrap();
        assert_eq!(hex.len(), 16, "the digest is 16 hex digits: {id}");
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit()), "{id}");
        assert!(slug_and_dash.len() <= "solo-".len() + 16, "the slug is capped at 16: {id}");
        // The orchestration minter's id for the same folder never equals it, and
        // never has its shape (it ends in exactly eight hex digits).
        let other = group_id_for_repo(&dir.to_string_lossy());
        assert_ne!(id, other);
        assert!(seen.insert(id), "two folders must not share an id");
    }
}

// ---------- minting ----------

#[test]
fn solo_prepare_joins_the_repositorys_group_and_registers_it_in_memory_only() {
    let (reg, d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_dir(tmp.path(), "app");
    assert!(reg.group(solo_group_id()).is_none(), "precondition");

    let first = reg.solo_prepare("claude", &repo.to_string_lossy(), "one").unwrap();
    fs::create_dir_all(repo.join("sub")).unwrap();
    let third = reg.solo_prepare("claude", &repo.join("sub").to_string_lossy(), "three").unwrap();
    assert_eq!(first["group"], third["group"], "two panes of one repository share a group");

    let group = parse_gid(first["group"].as_str().unwrap());
    assert_ne!(group.as_str(), SOLO_GROUP);
    let info = reg.group(group.as_str()).expect("the group is registered in memory");
    assert_eq!(
        fs::canonicalize(&info.repo).unwrap(),
        fs::canonicalize(&repo).unwrap(),
        "the group's repo is the repository root, which is what the to-do workspace is keyed from"
    );
    for id in [first["agent_id"].as_str().unwrap(), third["agent_id"].as_str().unwrap()] {
        assert_eq!(reg.agent(id).unwrap().group, group);
    }

    // Nothing on disk says "orchestration": a `group.json` would list it as a
    // restorable group, and `agents.json` as a roster.
    let dir = d.path().join(group.as_str());
    assert!(dir.join("configs").is_dir(), "the per-agent MCP configs live in the group dir");
    assert!(!dir.join("group.json").exists(), "no group.json");
    assert!(!dir.join("agents.json").exists(), "no agents.json");
    drop(d);
}

#[test]
fn a_pane_that_cannot_carry_a_token_stays_in_the_shared_group() {
    let (reg, _d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_dir(tmp.path(), "app");
    let gem = reg.solo_prepare("gemini", &repo.to_string_lossy(), "g").unwrap();
    assert_eq!(gem["delivery_only"], json!(true));
    assert_eq!(gem["group"], json!(SOLO_GROUP), "no token means no board: {gem}");
    let nowhere = reg.solo_prepare("claude", "", "n").unwrap();
    assert_eq!(nowhere["group"], json!(SOLO_GROUP), "{nowhere}");
}

#[test]
fn the_claude_line_adds_the_orrerix_server_without_hiding_the_users_own() {
    let (reg, _d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_dir(tmp.path(), "app");
    let out = reg.solo_prepare("claude", &repo.to_string_lossy(), "c").unwrap();
    let args = out["mcp_args"].as_str().unwrap();
    assert!(args.contains("--mcp-config \""), "{args}");
    assert!(args.contains("--allowedTools mcp__orrerix"), "{args}");
    assert!(
        !args.contains("--strict-mcp-config"),
        "strict mode would hide every MCP server the human configured: {args}"
    );
}

/// omp has no `--mcp-config` flag (#3983). The pane names an extension
/// directory on `-e`, and that directory holds its `mcp.json`.
#[test]
fn the_omp_line_names_a_per_pane_extension_directory_that_holds_the_mcp_server() {
    let (reg, d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_dir(tmp.path(), "app");
    let out = reg.solo_prepare("omp", &repo.to_string_lossy(), "o").unwrap();
    assert_eq!(out["delivery_only"], json!(false), "{out}");
    let id = out["agent_id"].as_str().unwrap().to_string();
    let group = out["group"].as_str().unwrap().to_string();

    let ext = d.path().join(&group).join("configs").join(format!("{id}-omp"));
    assert_eq!(out["mcp_args"], json!(format!("-e \"{}\"", ext.display())), "{out}");

    let body: Value = serde_json::from_str(&fs::read_to_string(ext.join("mcp.json")).unwrap()).unwrap();
    let servers = body["mcpServers"].as_object().unwrap();
    assert_eq!(servers.len(), 1, "{body}");
    let server = &servers[&format!("orrerix-{id}")];
    assert_eq!(server["type"], json!("http"), "{body}");
    // A set `timeout` would cap every tool call, where omp's own default is ten
    // minutes and extends on progress.
    assert!(server.get("timeout").is_none(), "{body}");
    assert!(server["url"].as_str().unwrap().starts_with("http://127.0.0.1:"), "{body}");
    let token = reg.agent(&id).unwrap().token;
    assert!(
        server["headers"].as_object().unwrap().values().any(|v| v == &json!(token)),
        "the pane's token is the header: {body}"
    );

    // The directory holds that token, so the pane's death removes it.
    reg.solo_bind(&id, 3910).unwrap();
    reg.on_pty_exit(3910, Some(0), "", 0, true);
    assert!(!ext.exists(), "the extension directory outlived its pane");
}

/// An omp rewind moves the pane to a new session id. That one change is taken;
/// any other different id is still refused.
#[test]
fn an_omp_pane_takes_the_id_its_own_store_says_the_session_moved_to() {
    const ORIGINAL: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
    const CHILD: &str = "11111111-1111-4111-8111-111111111111";
    let (reg, _d) = test_registry();
    let store = tempfile::tempdir().unwrap();
    loomux_lib::sessions::set_omp_sessions_root_for_test(Some(store.path().to_path_buf()));
    let dir = store.path().join("-r");
    fs::create_dir_all(&dir).unwrap();
    let original = dir.join(format!("2026-12-01T00-01-00-000Z_{ORIGINAL}.jsonl"));
    fs::write(&original, format!("{{\"type\":\"session\",\"id\":\"{ORIGINAL}\",\"cwd\":\"/r\"}}\n")).unwrap();

    let adopted = reg.solo_adopt(3920, "o", "/r", Some("omp"), Some(ORIGINAL)).unwrap();
    let id = adopted["agent_id"].as_str().unwrap();
    assert!(reg.human_pane_session(id, CHILD).is_err(), "the store does not say it moved");

    fs::write(
        dir.join(format!("2026-12-01T00-02-00-000Z_{CHILD}.jsonl")),
        format!(
            "{{\"type\":\"session\",\"id\":\"{CHILD}\",\"cwd\":\"/r\",\"parentSession\":\"{ORIGINAL}\",\"forkTrigger\":\"rewind\"}}\n"
        ),
    )
    .unwrap();
    reg.human_pane_session(id, CHILD).unwrap();
    assert_eq!(reg.agent(id).unwrap().session_id.as_deref(), Some(CHILD));
    assert!(reg.human_pane_session(id, ORIGINAL).is_err(), "it does not move back");
    loomux_lib::sessions::set_omp_sessions_root_for_test(None);
}

// ---------- the surface ----------

#[test]
fn a_pane_with_a_board_lists_exactly_the_solo_surface() {
    let (reg, _d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let (_id, group, solo) = spawn_solo_in(&reg, &repo_dir(tmp.path(), "app"), 801);
    assert_ne!(group.as_str(), SOLO_GROUP, "precondition: the pane has a board");
    let mut listed = solo_listing(&reg, &solo);
    listed.sort();
    let mut want: Vec<String> = SOLO_SURFACE.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(listed, want);
}

#[test]
fn the_gate_and_the_listing_agree_for_a_solo_pane() {
    let (reg, _d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let (_id, _group, solo) = spawn_solo_in(&reg, &repo_dir(tmp.path(), "app"), 802);
    let listed = solo_listing(&reg, &solo);
    // The universe: the solo surface plus names the orchestration tiers used to list.
    let mut all: Vec<String> = SOLO_SURFACE.iter().map(|s| s.to_string()).collect();
    all.extend(REMOVED_TOOLS.iter().map(|s| s.to_string()));

    let (mut refused, mut admitted) = (0usize, 0usize);
    for name in &all {
        // `{}` fails every listed tool's own argument check, so nothing here
        // writes — which is also why the answer's TEXT is what is read: a
        // listed tool answers with its argument error, never with the gate's.
        let (_is_error, text) = solo_call(&reg, &solo, name, json!({}));
        let gated = text.contains(SOLO_GATE);
        if listed.contains(name) {
            assert!(!gated, "{name} is listed and the gate refused it: {text}");
            admitted += 1;
        } else {
            assert!(gated, "{name} is not listed and the gate let it through: {text}");
            refused += 1;
        }
    }
    assert_eq!(admitted, SOLO_SURFACE.len(), "every listed tool exists in the universe");
    assert_eq!(refused, REMOVED_TOOLS.len(), "and the gate was really asked about the rest");
}

#[test]
fn a_pane_in_the_shared_group_keeps_the_channel_pair_alone() {
    let (reg, _d) = test_registry();
    let (_id, group, solo) = {
        let prepared = reg.solo_prepare("claude", "C:/tmp/loomux-no-such-folder-3968", "x").unwrap();
        let id = prepared["agent_id"].as_str().unwrap().to_string();
        reg.solo_bind(&id, 803).unwrap();
        let token = reg.agent(&id).unwrap().token;
        let c = reg.resolve_token(&token).unwrap();
        (id, c.group.clone(), c)
    };
    assert_eq!(group.as_str(), SOLO_GROUP);
    assert_eq!(solo_listing(&reg, &solo), vec!["channel_send".to_string(), "channel_status".to_string()]);
    let (err, text) = solo_call(&reg, &solo, "upsert_task", json!({ "title": "x" }));
    assert!(err && text.contains("no group-scoped power"), "no board, no board tools: {text}");
}

#[test]
fn a_pane_with_a_board_is_still_refused_every_orchestration_tool() {
    let (reg, _d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let (_id, _group, solo) = spawn_solo_in(&reg, &repo_dir(tmp.path(), "app"), 804);
    for (name, args) in [
        ("spawn_agent", json!({ "task": "x", "kind": "worker" })),
        ("send_prompt", json!({ "agent_id": "w-1", "text": "hi" })),
        ("kill_agent", json!({ "agent_id": "w-1" })),
        ("report", json!({ "outcome": "done", "note": "x" })),
        ("list_agents", json!({})),
        ("get_state", json!({})),
        ("set_state", json!({ "state": "{}" })),
        ("queue_merge", json!({ "pr": "1" })),
        ("drive_review", json!({ "pr": "1", "worker_session": "s" })),
        ("drive_plan", json!({ "issue": 1 })),
        ("message_orchestrator", json!({ "text": "hi" })),
        ("notify_when", json!({ "kind": "pr_checks", "pr": "1" })),
        ("post_issue_comment", json!({ "issue": 1, "body": "x" })),
        ("group_usage", json!({})),
        ("read_playbook", json!({ "section": "x" })),
    ] {
        let (err, text) = solo_call(&reg, &solo, name, args);
        assert!(err && text.contains(SOLO_GATE), "{name} must be refused by the solo gate: {text}");
    }
}

// ---------- the board, the inbox, and who shares them ----------

#[test]
fn two_panes_of_one_repository_share_a_board_and_another_repository_does_not() {
    let (reg, _d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let app = repo_dir(tmp.path(), "app");
    let (a_id, _, a) = spawn_solo_in(&reg, &app, 811);
    let (b_id, _, b) = spawn_solo_in(&reg, &app, 812);
    let (_c_id, _, c) = spawn_solo_in(&reg, &repo_dir(tmp.path(), "other"), 813);

    let made = solo_ok(&reg, &a, "upsert_task", json!({ "title": "wire the thing", "status": "queued" }));
    assert!(made.contains("wire the thing"), "{made}");
    let id = made.split_whitespace().next().unwrap().to_string();

    let rows = |reg: &OrchRegistry, who: &Caller| -> Vec<Value> {
        let out: Value = serde_json::from_str(&solo_ok(reg, who, "list_tasks", json!({}))).unwrap();
        out["tasks"].as_array().unwrap().clone()
    };
    assert_eq!(rows(&reg, &b).len(), 1, "the second pane in the repository sees the first's row");
    assert_eq!(rows(&reg, &b)[0]["title"], json!("wire the thing"));
    assert!(rows(&reg, &c).is_empty(), "a pane in another repository sees none of it");

    // Claiming takes the row for the caller, with no one else involved.
    solo_ok(&reg, &b, "upsert_task", json!({ "id": id, "claim": true }));
    let row = rows(&reg, &a).remove(0);
    assert_eq!(row["assignee"], json!(b_id), "the claimant is the pane that claimed it");
    assert_ne!(row["assignee"], json!(a_id));
    assert_eq!(row["status"], json!("in-progress"));
    let full = solo_ok(&reg, &a, "get_task", json!({ "id": id }));
    assert!(full.contains("wire the thing"), "get_task reads the same row: {full}");

    solo_ok(&reg, &a, "remove_task", json!({ "id": id }));
    assert!(rows(&reg, &b).is_empty());
}

#[test]
fn the_board_survives_a_restart_because_the_group_id_is_derived_not_remembered() {
    let (reg, d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let app = repo_dir(tmp.path(), "app");
    let (_i, _g, a) = spawn_solo_in(&reg, &app, 821);
    solo_ok(&reg, &a, "upsert_task", json!({ "title": "outlives the process" }));
    drop(reg);

    let again = relaunch_registry(d.path());
    let (_i2, _g2, a2) = spawn_solo_in(&again, &app, 822);
    let out: Value = serde_json::from_str(&solo_ok(&again, &a2, "list_tasks", json!({}))).unwrap();
    assert_eq!(out["tasks"][0]["title"], json!("outlives the process"), "{out}");
}

#[test]
fn a_solo_pane_can_ask_withdraw_and_raise_in_its_repositorys_inbox() {
    let (reg, _d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let app = repo_dir(tmp.path(), "app");
    let (a_id, group, a) = spawn_solo_in(&reg, &app, 831);
    let (b_id, _, b) = spawn_solo_in(&reg, &app, 832);

    let reply = solo_ok(&reg, &a, "ask_human", json!({ "text": "Ship it as one PR or two?", "options": ["one", "two"] }));
    assert!(reply.starts_with("q-1 registered"), "{reply}");
    assert!(reply.contains("DO NOT WAIT"), "{reply}");
    assert!(
        !reply.contains("task blocked") && !reply.contains("dispatching"),
        "the orchestrator's instructions are not this pane's: {reply}"
    );
    let qs = reg.questions(&group).unwrap();
    assert_eq!(qs.len(), 1);
    assert_eq!(qs[0].asker, a_id, "the asker is the pane, not a role");

    let listed: Value = serde_json::from_str(&solo_ok(&reg, &b, "list_questions", json!({}))).unwrap();
    assert_eq!(listed["questions"].as_array().unwrap().len(), 1, "the inbox is the repository's, not the pane's");
    // Listing is shared, withdrawing is not: B is refused A's row, by name, and the row
    // is untouched — A is never left waiting on something taken back behind its back.
    let (err, text) = solo_call(&reg, &b, "withdraw_question", json!({ "id": "q-1" }));
    assert!(err && text.contains("permission denied") && text.contains(&a_id), "{text}");
    assert!(!reg.questions(&group).unwrap()[0].status.is_settled(), "the refused withdraw changed nothing");
    // An unknown id is the registry's answer, the same one every caller gets.
    let (err, text) = solo_call(&reg, &b, "withdraw_question", json!({ "id": "q-99" }));
    assert!(err && text.contains("unknown question"), "{text}");
    solo_ok(&reg, &a, "withdraw_question", json!({ "id": "q-1" }));
    assert!(reg.questions(&group).unwrap()[0].status.is_settled(), "the asker may withdraw its own");

    let raised = solo_ok(&reg, &a, "request_attention", json!({ "kind": "feedback", "text": "Is this the right shape?" }));
    assert!(raised.starts_with("n-1 registered"), "{raised}");
    let items: Value = serde_json::from_str(&solo_ok(&reg, &b, "list_needs_you", json!({}))).unwrap();
    assert_eq!(items["items"].as_array().unwrap().len(), 1);
    let (err, text) = solo_call(&reg, &b, "withdraw_attention", json!({ "id": "n-1" }));
    assert!(err && text.contains("permission denied") && text.contains(&a_id), "{text}");
    assert!(
        !reg.needs_you(&group).unwrap()[0].status.is_resolved(),
        "the refused withdraw changed nothing"
    );
    solo_ok(&reg, &a, "withdraw_attention", json!({ "id": "n-1" }));
    assert!(reg.needs_you(&group).unwrap()[0].status.is_resolved(), "the raiser may withdraw its own");
    assert_ne!(a_id, b_id, "control: two panes, so the refusal is about ownership");
}

#[test]
fn the_humans_answer_is_typed_into_the_pane_that_asked() {
    let (reg, _d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let app = repo_dir(tmp.path(), "app");
    let (a_id, group, a) = spawn_solo_in(&reg, &app, 841);
    let (_b_id, _, _b) = spawn_solo_in(&reg, &app, 842);
    // No app handle in a test, so nothing is typed; every delivery is still audited as a
    // `prompt` row naming the pane it was addressed to.

    solo_ok(&reg, &a, "ask_human", json!({ "text": "Which branch?" }));
    reg.answer_question(&group, "q-1", "use main", humanq::AnswerSource::Webview).unwrap();

    let sent: Vec<_> = reg
        .audit_log_windowed(&group)
        .0
        .into_iter()
        .filter(|e| e.action == "prompt" && e.detail["text"].as_str().is_some_and(|t| t.contains("use main")))
        .collect();
    assert_eq!(sent.len(), 1, "exactly one notice carries the answer");
    assert_eq!(
        sent[0].detail["to"].as_str(),
        Some(a_id.as_str()),
        "and it went to the ASKER, not to the other pane in the repository: {:?}",
        sent[0].detail
    );
}

// ---------- channels ----------

#[test]
fn two_panes_of_one_repository_can_still_talk_over_a_channel() {
    let (reg, _d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let app = repo_dir(tmp.path(), "app");
    let (a_id, ga, a) = spawn_solo_in(&reg, &app, 851);
    let (b_id, gb, b) = spawn_solo_in(&reg, &app, 852);
    assert_eq!(ga, gb);

    reg.connect_agents(&ga, &a_id, &gb, &b_id, &a_id).unwrap();
    let sent = solo_ok(&reg, &a, "channel_send", json!({ "text": "hello neighbour" }));
    assert!(sent.contains("1 peer"), "{sent}");
    assert!(
        reg.audit_log_windowed(&ga)
            .0
            .iter()
            .any(|e| e.action == "channel-message" && e.detail["to"] == json!(b_id)),
        "the message is audited as delivered to the other pane"
    );
    // The receiver holds a reply credit, as ever.
    let replied = solo_ok(&reg, &b, "channel_send", json!({ "text": "hello back" }));
    assert!(replied.contains("replied"), "{replied}");
}

#[test]
fn a_pane_with_a_board_still_channels_with_another_repository() {
    let (reg, _d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let (a_id, ga, a) = spawn_solo_in(&reg, &repo_dir(tmp.path(), "app"), 861);
    let (b_id, gb, _b) = spawn_solo_in(&reg, &repo_dir(tmp.path(), "other"), 862);
    assert_ne!(ga, gb);
    reg.connect_agents(&ga, &a_id, &gb, &b_id, &a_id).unwrap();
    solo_ok(&reg, &a, "channel_send", json!({ "text": "across repositories" }));
    assert!(reg
        .audit_log_windowed(&gb)
        .0
        .iter()
        .any(|e| e.action == "channel-message" && e.detail["to"] == json!(b_id)));

    let status: Value = serde_json::from_str(&solo_ok(&reg, &a, "channel_status", json!({}))).unwrap();
    let repo = status["peers"]
        .as_array()
        .and_then(|m| m.iter().find(|x| x["agent_id"] == json!(b_id)))
        .map(|x| x["repo"].as_str().unwrap_or("").to_string())
        .unwrap_or_default();
    assert!(repo.ends_with("other"), "channel_status names the peer's real repository, not `(standalone)`: {repo}");
}

#[test]
fn the_listing_describes_every_tool() {
    // The board tools take their description from one table (`solotools::describe`)
    // and fall back to nothing, so a tool added to the surface without a row would
    // list with an empty description. Positive control: the listing is not empty.
    let (reg, _d) = test_registry();
    let tmp = tempfile::tempdir().unwrap();
    let (_id, _group, caller) = spawn_solo_in(&reg, &repo_dir(tmp.path(), "app"), 871);
    let listing = dispatch(&reg, &caller, "tools/list", &Value::Null).unwrap();
    let tools = listing["tools"].as_array().unwrap();
    assert_eq!(tools.len(), SOLO_SURFACE.len(), "the listing is the whole surface");
    for t in tools {
        let name = t["name"].as_str().unwrap_or("");
        let description = t["description"].as_str().unwrap_or("");
        assert!(!description.trim().is_empty(), "{name} lists with an empty description");
    }
}
