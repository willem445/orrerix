//! The Antigravity hook plugin's Tauri boundary (#3919): the plugin files the
//! app writes, the install line it shows, and the record it reads back.
//!
//! STUB on the red commit: each function answers wrongly on purpose, so the
//! tests in `tests/agyhook.rs` fail on their assertions. The implementation and
//! the commands follow on this branch.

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

/// Write the plugin files into `dir`. STUB: writes nothing.
pub fn write_plugin_files(_dir: &Path) -> Result<(), String> {
    Ok(())
}

/// Write the plugin under `root` and report its paths. STUB: reports empty paths.
pub fn status_under(_root: &Path) -> Result<AgyPluginStatus, String> {
    Ok(AgyPluginStatus {
        plugin_path: String::new(),
        hook_dir: String::new(),
        install_command: String::new(),
    })
}

/// Read one pane's record under `root`. STUB: reports every key as absent.
pub fn hook_read_under(_root: &Path, _key: &str) -> Result<AgyHookRecord, String> {
    Ok(AgyHookRecord {
        state: "absent",
        conversation_id: None,
    })
}
