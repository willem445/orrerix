//! The Antigravity hook plugin's Tauri boundary (#3919): the plugin files the
//! app writes, the install line it shows, and the record it reads back.
//!
//! The reader and the path rules live in `loomux_engine::agyhook`. This file
//! owns the writes, which go under Orrerix's data root only, and the wire shapes
//! the webview reads. Nothing here writes under `~/.gemini`: the human installs
//! the plugin with `agy plugin install`, and the app shows that line.

use loomux_engine::agyhook::{hook_dir_under, plugin_dir_under, read_hook_record, HookRead};
use std::path::Path;

/// The plugin's files, embedded at build time so the app writes the bytes the
/// repo holds. Paths are relative to this file.
pub const AGY_PLUGIN_FILES: &[(&str, &str)] = &[
    ("plugin.json", include_str!("../agy-plugin/plugin.json")),
    ("hooks.json", include_str!("../agy-plugin/hooks.json")),
    ("record-conversation.cjs", include_str!("../agy-plugin/record-conversation.cjs")),
];

/// Where the plugin is, where the hook records go, and the one line that
/// installs the plugin. Camel-case on the wire.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgyPluginStatus {
    pub plugin_path: String,
    pub hook_dir: String,
    pub install_command: String,
}

/// One pane's hook record as the webview reads it.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgyHookRecord {
    pub state: &'static str,
    pub conversation_id: Option<String>,
}

/// Write the plugin files into `dir`, replacing an earlier copy. Each call
/// rewrites all three files, so an upgraded app refreshes the plugin the next
/// time the status is read.
pub fn write_plugin_files(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    for (name, body) in AGY_PLUGIN_FILES {
        std::fs::write(dir.join(name), body).map_err(|e| format!("writing {name}: {e}"))?;
    }
    Ok(())
}

/// Write the plugin under `root` and report the paths the app shows.
pub fn status_under(root: &Path) -> Result<AgyPluginStatus, String> {
    let plugin = plugin_dir_under(root);
    let hooks = hook_dir_under(root);
    write_plugin_files(&plugin)?;
    std::fs::create_dir_all(&hooks).map_err(|e| format!("creating {}: {e}", hooks.display()))?;
    let plugin_path = plugin.display().to_string();
    Ok(AgyPluginStatus {
        install_command: format!("agy plugin install \"{plugin_path}\""),
        plugin_path,
        hook_dir: hooks.display().to_string(),
    })
}

/// Read one pane's record under `root`. A key that is not one plain name is
/// refused by the engine before any read.
pub fn hook_read_under(root: &Path, key: &str) -> Result<AgyHookRecord, String> {
    let dir = hook_dir_under(root);
    Ok(match read_hook_record(&dir, key)? {
        HookRead::Absent => AgyHookRecord {
            state: "absent",
            conversation_id: None,
        },
        HookRead::Waiting => AgyHookRecord {
            state: "waiting",
            conversation_id: None,
        },
        HookRead::Found(id) => AgyHookRecord {
            state: "found",
            conversation_id: Some(id),
        },
    })
}

/// The plugin status under Orrerix's data root. The writes run on the blocking
/// pool, off the webview thread.
#[tauri::command]
pub async fn agy_plugin_status() -> Result<AgyPluginStatus, String> {
    let root = loomux_engine::obs::data_root();
    crate::blocking::spawn_counted(move || status_under(&root))
        .await
        .map_err(|e| format!("the plugin status task failed: {e}"))?
}

/// One pane's hook record, read from the hook directory under the data root.
#[tauri::command]
pub async fn agy_hook_read(key: String) -> Result<AgyHookRecord, String> {
    let root = loomux_engine::obs::data_root();
    crate::blocking::spawn_counted(move || hook_read_under(&root, &key))
        .await
        .map_err(|e| format!("the hook record task failed: {e}"))?
}
