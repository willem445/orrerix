//! Where a group lives on disk: `group_dir_at` (CLAUDE.md constraint 6), the
//! group id for a repo, and the group-repo check.
//! Design note: `docs/design/groupid-and-path-roots.md`.
//!
//! Moved out of `orchestration/mod.rs` verbatim by #3498 P4
//! (`docs/design/module-layout.md`). Outbound edges (#888): no `tauri`,
//! `PtyManager`, `OrchRegistry` or other `src-tauri` module. It calls no
//! sibling file.

use super::*;

/// The two checks every group-minting path runs against the repository path it
/// was handed, before anything is created.
///
/// Extracted from `create_orchestration_group` (#2519) rather than restated in
/// `lead_prepare`: the quote guard in particular is not obvious, and a second
/// copy that forgot it would be a pane whose command line the path escapes.
pub(in crate::orchestration) fn validate_group_repo(repo: &str) -> Result<(), String> {
    // Paths are interpolated into a quoted shell line; a quote inside one
    // would escape it. (Windows filesystems forbid `"` in names; this
    // guards the Unix builds and hand-typed paths.)
    if repo.contains('"') {
        return Err("repository path must not contain a quote character".into());
    }
    if !Path::new(repo).is_dir() {
        return Err(format!("repository path does not exist: {repo}"));
    }
    Ok(())
}

/// **The single place a group-scoped path is assembled** (#904) — the
/// `group_dir(root, &GroupId)` the issue asked for, as a free function so that
/// the callers holding a bare `root` (`append_audit` and
/// `promptsubmit_marker_path`, both reached from `deliver_now`, which has no
/// registry) share it rather than each writing their own join.
/// [`OrchRegistry::group_dir`] is the `&self` convenience over this.
///
/// Because [`GroupId`] does not implement `AsRef<Path>`, a validated id cannot
/// be joined onto anything except through this function — the shortcut is not
/// merely discouraged, it is unspellable. `the_orchestration_root_is_joined_with_a_group_in_exactly_one_place`
/// pins that no second join grows back.
pub(crate) fn group_dir_at(root: &Path, group: &GroupId) -> PathBuf {
    root.join(group.as_str())
}

/// Stable, filesystem-safe group id for a repo path, so relaunching an
/// orchestrator on the same repo reattaches to the same state directory.
///
/// #904: "filesystem-safe" is now a checkable claim rather than an assertion —
/// the output of this function must always satisfy [`GroupId::parse`], which is
/// what `the_minter_can_never_produce_an_id_its_own_validator_rejects` pins.
/// The one shape that used to violate it was a repo *directory* whose name
/// begins with `-`: the slug kept the dash and the id led with it, which
/// `GroupId::parse` refuses (a bare `-foo` is an option to any command line the
/// id reaches). Leading dashes are stripped here so the minter cannot mint
/// something the validator would reject. The delta is confined to repo
/// directories named `-…`, which get a different state directory than they
/// would have before.
#[doc(hidden)] // pub for integration tests
pub fn group_id_for_repo(repo: &str) -> String {
    let norm = repo.replace('\\', "/").to_lowercase();
    let norm = norm.trim_end_matches('/');
    let h = fnv1a64(norm.as_bytes());
    let slug: String = norm
        .rsplit('/')
        .next()
        .unwrap_or("repo")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    let slug = slug.trim_start_matches('-');
    let slug = if slug.is_empty() { "repo" } else { slug };
    format!("{slug}-{:08x}", (h >> 32) as u32 ^ h as u32)
}

/// FNV-1a, 64 bit. Written out rather than taken from `DefaultHasher`: that
/// hasher's output is not stable across Rust versions, and these digests name
/// directories on disk.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Every id [`solo_group_for_cwd`] mints starts with this. No other minter's id
/// can: [`group_id_for_repo`] ends in `-` and exactly eight hex digits, and
/// this one ends in `-` and sixteen, so the two families never name one
/// directory.
pub const SOLO_REPO_GROUP_PREFIX: &str = "solo-";

/// The path as a plain string, without the `\\?\` prefix that
/// `fs::canonicalize` adds on Windows. For a label a human reads and for the
/// path a to-do workspace is keyed from, never for a comparison.
fn plain_path(p: &Path) -> String {
    let s = p.to_string_lossy().into_owned();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s
    }
}

/// The main repository a linked worktree belongs to, or `None` when `dot_git`
/// is a file that does not honestly point at one (a submodule, a corrupt or
/// forged file).
///
/// A linked worktree has a `.git` FILE holding `gitdir: <main>/.git/worktrees/<n>`,
/// and that directory holds a `commondir` file naming the main git directory and
/// a `gitdir` file pointing BACK at the worktree's `.git` file. All are plain
/// file reads: no `git` process runs, so this is cheap enough for a pane launch
/// and cannot hang on a credential prompt.
///
/// **The pointer is not trusted until two checks agree.** A `.git` FILE is text
/// anyone can write into a folder, and a folder could name another repository's
/// board in two ways.
///
/// 1. By pointing at that repository's admin directory. Git's own back-pointer
///    is the proof the admin directory belongs to THIS folder: the `gitdir` file
///    in it must canonicalize to this folder's `.git` file.
/// 2. By making an admin directory of its own, with a matching back-pointer and a
///    `commondir` that names the victim. So the admin directory must also sit
///    where git always puts one: its canonical parent must be the canonical
///    `commondir` target's `worktrees` directory (`<repo.git>/worktrees` for a
///    bare repository).
///
/// If either check fails the caller keys on the folder itself.
///
/// The root is the canonical `commondir` target's parent when that directory is
/// named `.git` (a normal checkout), and the directory itself otherwise — a bare
/// repository (`repo.git`) whose worktrees all share it.
fn main_root_of_gitfile(dir: &Path, dot_git: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(dot_git).ok()?;
    let target = text.lines().find_map(|l| l.trim().strip_prefix("gitdir:"))?.trim();
    let target = Path::new(target);
    // A relative target is joined onto the PLAIN spelling of `dir`: on Windows a
    // `\\?\` path takes its `..` components literally, so a join onto the
    // canonical one would never resolve.
    let linked =
        if target.is_absolute() { target.to_path_buf() } else { PathBuf::from(plain_path(dir)).join(target) };
    let back = fs::read_to_string(linked.join("gitdir")).ok()?;
    let back = Path::new(back.trim());
    let back = if back.is_absolute() { back.to_path_buf() } else { linked.join(back) };
    if fs::canonicalize(back).ok()? != fs::canonicalize(dot_git).ok()? {
        return None;
    }
    let common = fs::read_to_string(linked.join("commondir")).ok()?;
    let common = Path::new(common.trim());
    let common = if common.is_absolute() { common.to_path_buf() } else { linked.join(common) };
    let common = fs::canonicalize(common).ok()?;
    if fs::canonicalize(&linked).ok()?.parent()? != fs::canonicalize(common.join("worktrees")).ok()? {
        return None;
    }
    if common.file_name().and_then(|n| n.to_str()) == Some(".git") {
        common.parent().map(Path::to_path_buf)
    } else {
        Some(common)
    }
}

/// The directory a standalone pane's **board** belongs to: the MAIN repository
/// root of `cwd`, so a pane in a linked worktree and a pane in the repository
/// itself name one place. A `cwd` that is inside no repository names itself.
///
/// `None` for an empty path, or one that is not an existing directory — a pane
/// with no folder has no board to share, and the caller keeps it in the shared
/// `__solo__` group.
#[doc(hidden)] // pub for integration tests
pub fn solo_repo_root(cwd: &str) -> Option<PathBuf> {
    if cwd.trim().is_empty() {
        return None;
    }
    let start = fs::canonicalize(cwd).ok().filter(|p| p.is_dir())?;
    for dir in start.ancestors() {
        let dot_git = dir.join(".git");
        if dot_git.is_dir() {
            return Some(dir.to_path_buf());
        }
        if dot_git.is_file() {
            return Some(main_root_of_gitfile(dir, &dot_git).unwrap_or_else(|| dir.to_path_buf()));
        }
    }
    Some(start)
}

/// The group id, and the repository root it stands for, that a standalone pane
/// with Orrerix tools uses for its task board, decision inbox and to-do
/// workspace (#3968). `None` where [`solo_repo_root`] is `None`.
///
/// **One id per repository.** `solo-{slug}-{16 hex}`: the slug is the root's
/// folder name, trimmed to 16 characters for the human reading a directory
/// listing, and the digest is FNV-1a over [`loomux_engine::todo::workspace_key`]
/// of the root — the same key the to-do store uses, so two spellings of one
/// folder (case, separators, `\\?\`) cannot give two boards. The digest, not the
/// slug, is what keeps two folders with one name apart.
///
/// The result goes through [`GroupId::parse`] like every other id. If the
/// validator ever refuses a minted id this returns `None` and the pane keeps the
/// shared group, which has no board: the failure is a missing feature, never a
/// path nobody checked.
#[doc(hidden)] // pub for integration tests
pub fn solo_group_for_cwd(cwd: &str) -> Option<(GroupId, String)> {
    let root = solo_repo_root(cwd)?;
    let key = loomux_engine::todo::workspace_key(&root);
    let slug: String = root
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(16)
        .collect();
    let slug = slug.trim_start_matches('-');
    let slug = if slug.is_empty() { "repo" } else { slug };
    let id = format!("{SOLO_REPO_GROUP_PREFIX}{slug}-{:016x}", fnv1a64(key.as_bytes()));
    GroupId::parse(&id).ok().map(|g| (g, plain_path(&root)))
}
