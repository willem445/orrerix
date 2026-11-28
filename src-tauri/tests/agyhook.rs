//! The Antigravity hook plugin's boundary (#3919): the plugin files the app
//! writes, the install line it shows, and the record it reads back.

use loomux_lib::agyhook::{hook_read_under, status_under, write_plugin_files, AGY_PLUGIN_FILES};
use std::path::PathBuf;

/// A fresh directory under the system temp dir, named for one test.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("orrerix-agyhook-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    dir
}

#[test]
fn the_plugin_written_is_the_repo_plugin_and_nothing_else() {
    let dir = scratch("files");
    let plugin = dir.join("agy-plugin").join("orrerix");
    write_plugin_files(&plugin).expect("the plugin is written");
    let mut names: Vec<String> = std::fs::read_dir(&plugin)
        .expect("the plugin folder exists")
        .map(|e| e.expect("a directory entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["hooks.json", "plugin.json", "record-conversation.cjs"]);
    for (name, body) in AGY_PLUGIN_FILES {
        assert_eq!(
            std::fs::read_to_string(plugin.join(name)).expect("a plugin file"),
            *body,
            "{name}"
        );
    }
    // The embedded bytes are the checked-in plugin, so the app ships what the tests read.
    let embedded = AGY_PLUGIN_FILES
        .iter()
        .find(|entry| entry.0 == "plugin.json")
        .expect("plugin.json is embedded");
    assert_eq!(embedded.1, include_str!("../agy-plugin/plugin.json"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_install_line_names_the_plugin_folder_under_the_data_root() {
    let root = scratch("status");
    let status = status_under(&root).expect("the status reads");
    let plugin = root.join("agy-plugin").join("orrerix");
    assert_eq!(status.plugin_path, plugin.display().to_string());
    assert_eq!(
        status.install_command,
        format!("agy plugin install \"{}\"", plugin.display())
    );
    assert_eq!(status.hook_dir, root.join("agy-hooks").display().to_string());
    // The plugin is on disk before the line is shown, so the install names a real folder.
    assert!(
        plugin.join("plugin.json").is_file(),
        "status_under writes the plugin it names"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_record_reader_answers_each_state_in_the_shape_the_webview_reads() {
    let root = scratch("read");
    let hooks = root.join("agy-hooks");
    std::fs::create_dir_all(&hooks).expect("the hook directory");
    std::fs::write(
        hooks.join("k-1.json"),
        r#"{"event":"SessionStart","conversationId":"conv-1"}"#,
    )
    .expect("a record");
    std::fs::write(hooks.join("k-2.json"), r#"{"conversationId":"conv-"#).expect("a torn record");
    let wire = |key: &str| {
        let rec = hook_read_under(&root, key).expect("a plain key reads");
        serde_json::to_value(rec).expect("the record serialises")
    };
    assert_eq!(
        wire("k-1"),
        serde_json::json!({"state": "found", "conversationId": "conv-1"})
    );
    assert_eq!(
        wire("k-2"),
        serde_json::json!({"state": "waiting", "conversationId": null})
    );
    assert_eq!(
        wire("k-absent"),
        serde_json::json!({"state": "absent", "conversationId": null})
    );
    // Edge: a key that is not one plain name is refused before any read.
    assert!(
        hook_read_under(&root, "../k-1").is_err(),
        "a traversal key is refused"
    );
    let _ = std::fs::remove_dir_all(&root);
}
