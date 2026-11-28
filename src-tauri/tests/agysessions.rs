//! Antigravity conversations in the Sessions browser (#3919).
//!
//! The agy store is fixtured under the OS temp dir through the engine's test
//! seam, and the session index is pointed into the same fixture, so a scan
//! never writes outside it. Every assertion filters to the `agy` source, so a
//! developer's own sessions on the same machine cannot change the result.

use loomux_lib::sessions::{find_session_cwd, list_sessions_for_test, set_session_index_path_for_test};
use std::fs;
use std::path::PathBuf;

/// A store with two conversations. Only `conv-a` is named by the json, and the
/// json names it with the folder `C:\work\repo`.
fn fixture(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let root =
        std::env::temp_dir().join(format!("loomux-agyscan-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(root.join("brain").join("conv-a")).expect("brain folder");
    fs::create_dir_all(root.join("brain").join("conv-b")).expect("brain folder");
    fs::create_dir_all(root.join("cache")).expect("cache folder");
    fs::write(
        root.join("cache").join("last_conversations.json"),
        r#"{"C:\\work\\repo": "conv-a"}"#,
    )
    .expect("the json");
    root
}

#[test]
fn agy_conversations_are_listed_as_agy_rows_that_resume_with_their_own_flag() {
    let root = fixture("rows");
    loomux_engine::sessions::set_agy_store_root_for_test(Some(root.clone()));
    set_session_index_path_for_test(Some(root.join("session-index.json")));
    let (rows, _) = list_sessions_for_test();
    loomux_engine::sessions::set_agy_store_root_for_test(None);
    set_session_index_path_for_test(None);

    let agy: Vec<_> = rows.iter().filter(|s| s.source == "agy").collect();
    assert_eq!(agy.len(), 2, "one row per brain folder");
    let a = agy.iter().find(|s| s.id == "conv-a").expect("conv-a is listed");
    assert_eq!(a.cwd, r"C:\work\repo", "the folder the json names");
    assert_eq!(a.resume_command, "agy --conversation conv-a", "agy's own flag");
    let b = agy.iter().find(|s| s.id == "conv-b").expect("conv-b is listed");
    assert_eq!(b.cwd, "", "no folder is named, so the row names none");
    assert_eq!(b.resume_command, "agy --conversation conv-b");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn an_agy_session_folder_comes_from_the_json_and_from_nothing_else() {
    let root = fixture("cwd");
    loomux_engine::sessions::set_agy_store_root_for_test(Some(root.clone()));
    let named = find_session_cwd("agy", "conv-a");
    let unnamed = find_session_cwd("agy", "conv-b");
    loomux_engine::sessions::set_agy_store_root_for_test(None);

    assert_eq!(named, Ok(Some(r"C:\work\repo".to_string())));
    assert_eq!(unnamed, Ok(None), "a brain folder the json does not name has no folder");
    let _ = fs::remove_dir_all(&root);
}
