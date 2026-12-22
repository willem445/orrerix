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
fn repo_dir(parent: &Path, name: &str) -> PathBuf {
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
fn spawn_solo_in(reg: &OrchRegistry, cwd: &Path, pty: u32) -> (String, GroupId, Caller) {
    let prepared = reg.solo_prepare("claude", &cwd.to_string_lossy(), "solo pane").unwrap();
    let id = prepared["agent_id"].as_str().unwrap().to_string();
    let group = parse_gid(prepared["group"].as_str().unwrap());
    reg.solo_bind(&id, pty).unwrap();
    let token = reg.agent(&id).unwrap().token;
    let caller = reg.resolve_token(&token).expect("a solo pane's token must resolve");
    (id, group, caller)
}

/// Call one tool through the REAL dispatch. Returns `(is_error, text)`.
fn solo_call(reg: &OrchRegistry, c: &Caller, name: &str, args: Value) -> (bool, String) {
    let out = dispatch(reg, c, "tools/call", &json!({ "name": name, "arguments": args })).unwrap();
    let text = out["content"][0]["text"].as_str().unwrap_or("").to_string();
    (out["isError"] == json!(true), text)
}

fn solo_ok(reg: &OrchRegistry, c: &Caller, name: &str, args: Value) -> String {
    let (err, text) = solo_call(reg, c, name, args);
    assert!(!err, "{name} must succeed: {text}");
    text
}

fn solo_listing(reg: &OrchRegistry, c: &Caller) -> Vec<String> {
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

// ---------- the surface ----------

// ---------- the board, the inbox, and who shares them ----------

// ---------- channels ----------

