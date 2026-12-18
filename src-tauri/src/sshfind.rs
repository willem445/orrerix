//! The local OpenSSH client lookup (#887 S3, #3960): which `ssh.exe` an SSH
//! pane, the connection test and the remote reads spawn. Moved out of `pty.rs`
//! (file budget); `pty::find_ssh` re-exports `find_ssh` so callers are unchanged.

use std::path::{Path, PathBuf};

/// Candidate `ssh.exe` paths for the Windows inbox OpenSSH client, used only
/// when PATH has no `ssh.exe` at all (#887 S3). Pure (builds paths, touches no
/// filesystem) so the layout is unit-testable against fixed inputs, like
/// `git_bash_candidates_from`.
///
/// Both entries are the SAME install seen through two names, in the order they
/// should be tried:
///  - `System32\OpenSSH` — where Windows 10 1809+ ships the client.
///  - `Sysnative\OpenSSH` — the same directory as seen from a 32-bit process,
///    for which `System32` is silently redirected to `SysWOW64` (which has no
///    OpenSSH). Costs one extra `is_file` on a path that simply doesn't exist
///    for a 64-bit process, and is the difference between "found" and "not
///    installed" for one that isn't.
///
/// Driven entirely by `SystemRoot` rather than a literal `C:\Windows`: a machine
/// is free to have Windows anywhere, and hardcoding one operator's layout into
/// product code is what CLAUDE.md constraint 8 refuses. No `SystemRoot` at all
/// means no candidates — an empty list, not a guess.
#[cfg(target_os = "windows")]
fn ssh_candidates_from(system_root: Option<&Path>) -> Vec<PathBuf> {
    let Some(root) = system_root else {
        return Vec::new();
    };
    ["System32", "Sysnative"]
        .iter()
        .map(|dir| root.join(dir).join("OpenSSH").join("ssh.exe"))
        .collect()
}

/// Locate the local `ssh.exe` an SSH pane spawns (#887 S3): PATH first, then the
/// inbox OpenSSH install directory.
///
/// PATH wins deliberately — a user who installed a newer OpenSSH, or who puts a
/// wrapper on PATH ahead of the inbox client, has already expressed which ssh
/// they mean, and every other program on the machine honours that. The candidate
/// list below is the fallback for a STRIPPED PATH (a common enough shape in
/// locked-down environments, and the one case where "ssh isn't installed" would
/// otherwise be reported about a machine that ships it).
///
/// One exception to PATH order: a POSIX-layer build (see `is_posix_layer_ssh`)
/// is used only when no native client exists. Git Bash puts its own `ssh.exe`
/// first on PATH, so an app started from a Git Bash prompt otherwise gets a
/// client that cannot reach the Windows ssh-agent pipe.
///
/// `None` means no ssh client was found: the launcher then refuses the launch
/// with that reason instead of spawning a pane that dies on its first line.
#[cfg(target_os = "windows")]
pub(crate) fn find_ssh() -> Option<PathBuf> {
    let on_path: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).map(|dir| dir.join("ssh.exe")).collect())
        .unwrap_or_default();
    let system_root = std::env::var_os("SystemRoot").map(PathBuf::from);
    let candidates = on_path.into_iter().chain(ssh_candidates_from(system_root.as_deref()));
    pick_ssh(candidates, |p| p.is_file())
}

/// Runtime DLLs that sit beside a POSIX-layer `ssh.exe`: MSYS2 and Git for
/// Windows ship `msys-2.0.dll`, Cygwin ships `cygwin1.dll`.
#[cfg(target_os = "windows")]
const POSIX_LAYER_DLLS: [&str; 2] = ["msys-2.0.dll", "cygwin1.dll"];

/// Whether `ssh` is a POSIX-layer build (MSYS2, Git for Windows, Cygwin) rather
/// than a native Windows OpenSSH. Such a build cannot open the Windows
/// ssh-agent named pipe, so a key held by that agent (or by a password manager
/// that serves it) is invisible to it, and the login fails. The test is the
/// layer's runtime DLL in the same directory, not the path: an install can be
/// anywhere.
#[cfg(target_os = "windows")]
fn is_posix_layer_ssh(ssh: &Path, exists: &impl Fn(&Path) -> bool) -> bool {
    ssh.parent()
        .is_some_and(|dir| POSIX_LAYER_DLLS.iter().any(|dll| exists(&dir.join(dll))))
}

/// Pure core of `find_ssh`: the first existing native client in `candidates`,
/// else the first existing POSIX-layer one. The fallback keeps a machine whose
/// only client is Git's working, since a key file on disk still works there.
#[cfg(target_os = "windows")]
fn pick_ssh(
    candidates: impl IntoIterator<Item = PathBuf>,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let mut posix_layer = None;
    for cand in candidates {
        if !exists(&cand) {
            continue;
        }
        if !is_posix_layer_ssh(&cand, &exists) {
            return Some(cand);
        }
        posix_layer.get_or_insert(cand);
    }
    posix_layer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn ssh_candidates_follow_system_root_and_cover_the_wow64_view() {
        // Pure helper over a fixed root (#887 S3), so this asserts the layout and
        // the order rather than whatever this machine happens to have installed.
        // A relocated Windows must resolve too — the paths are built from
        // SystemRoot, never from a hardcoded C:\Windows.
        let cands = ssh_candidates_from(Some(Path::new(r"D:\Win")));
        assert_eq!(
            cands,
            vec![
                PathBuf::from(r"D:\Win\System32\OpenSSH\ssh.exe"),
                PathBuf::from(r"D:\Win\Sysnative\OpenSSH\ssh.exe"),
            ]
        );
        // No SystemRoot → no candidates at all. The fallback must not invent a
        // path to stat: "we don't know where Windows is" is not "try C:\Windows".
        assert!(ssh_candidates_from(None).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_posix_layer_ssh_yields_to_a_native_one_later_in_the_list() {
        // Git Bash puts Git's MSYS ssh first on PATH. That client cannot reach
        // the Windows agent pipe, so a native client later in the list wins.
        let files = [
            r"C:\Git\usr\bin\ssh.exe",
            r"C:\Git\usr\bin\msys-2.0.dll",
            r"C:\Cyg\bin\ssh.exe",
            r"C:\Cyg\bin\cygwin1.dll",
            r"C:\OpenSSH\ssh.exe",
            r"C:\Win\System32\OpenSSH\ssh.exe",
        ];
        let exists = |p: &Path| files.iter().any(|f| Path::new(f) == p);
        let cand = |s: &str| PathBuf::from(s);
        let path_order = vec![
            cand(r"C:\Git\usr\bin\ssh.exe"),
            cand(r"C:\Cyg\bin\ssh.exe"),
            cand(r"C:\OpenSSH\ssh.exe"),
            cand(r"C:\Win\System32\OpenSSH\ssh.exe"),
        ];
        assert_eq!(pick_ssh(path_order, exists), Some(cand(r"C:\OpenSSH\ssh.exe")));
        // A native client still keeps PATH order among natives.
        let natives = vec![
            cand(r"C:\Missing\ssh.exe"),
            cand(r"C:\Win\System32\OpenSSH\ssh.exe"),
            cand(r"C:\OpenSSH\ssh.exe"),
        ];
        assert_eq!(
            pick_ssh(natives, exists),
            Some(cand(r"C:\Win\System32\OpenSSH\ssh.exe"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_posix_layer_ssh_is_still_used_when_it_is_the_only_client() {
        // Key files on disk work with Git's ssh, so a machine with nothing else
        // must not be told that no client exists.
        let files = [r"C:\Git\usr\bin\ssh.exe", r"C:\Git\usr\bin\msys-2.0.dll"];
        let exists = |p: &Path| files.iter().any(|f| Path::new(f) == p);
        let only_git = vec![
            PathBuf::from(r"C:\Git\usr\bin\ssh.exe"),
            PathBuf::from(r"C:\Win\System32\OpenSSH\ssh.exe"),
        ];
        assert_eq!(
            pick_ssh(only_git, exists),
            Some(PathBuf::from(r"C:\Git\usr\bin\ssh.exe"))
        );
        assert_eq!(pick_ssh(Vec::new(), exists), None);
    }
}
