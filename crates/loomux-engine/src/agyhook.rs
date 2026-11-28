//! The Antigravity hook plugin's reader (#3919).
//!
//! The plugin's record script writes one file per Solo pane, `<dir>/<key>.json`,
//! through a temporary file renamed into place. A reader therefore sees the old
//! record or the new one, never a half-written file. A file this module does not
//! recognise reads as waiting. The record layout is the plugin's own; agy's hook
//! stdin fields are documented at https://antigravity.google/docs/hooks/.

use crate::pathseg::PathSegment;
use serde_json::Value;
use std::io;
use std::path::{Path, PathBuf};

/// What one read of a pane's hook file found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookRead {
    /// No file: the hook has not run for this pane, or the plugin is not installed.
    Absent,
    /// A file this module does not recognise as a record yet.
    Waiting,
    /// The conversation id the hook reported.
    Found(String),
}

/// Parse one record. `Found` only for a JSON object whose `conversationId` is one
/// plain path segment, so the id can name a file and a flag without escaping.
pub fn parse_hook_record(text: &str) -> HookRead {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) else {
        return HookRead::Waiting;
    };
    match map.get("conversationId").and_then(Value::as_str) {
        Some(id) if PathSegment::parse(id).is_ok() => HookRead::Found(id.to_string()),
        _ => HookRead::Waiting,
    }
}

/// The directory the record script writes into, under Orrerix's data root.
pub fn hook_dir_under(data_root: &Path) -> PathBuf {
    data_root.join("agy-hooks")
}

/// The folder the plugin is written to, under Orrerix's data root. The install
/// line shows this path.
pub fn plugin_dir_under(data_root: &Path) -> PathBuf {
    data_root.join("agy-plugin").join("orrerix")
}

/// Read one pane's record from `dir`. The key must be one plain path segment, so
/// the only file this can name is `<dir>/<key>.json`.
pub fn read_hook_record(dir: &Path, key: &str) -> Result<HookRead, String> {
    PathSegment::parse(key).map_err(|e| format!("hook key {key:?}: {e}"))?;
    let path = dir.join(key).with_extension("json");
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(parse_hook_record(&text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(HookRead::Absent),
        Err(e) => Err(format!("reading the hook record: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_with_a_plain_id_is_found_and_anything_else_is_waiting() {
        assert_eq!(
            parse_hook_record(r#"{"event":"SessionStart","conversationId":"conv-9"}"#),
            HookRead::Found("conv-9".to_string())
        );
        // Edges: an id with a space, a traversal, no id, a torn record, and a non-object.
        assert_eq!(parse_hook_record(r#"{"conversationId":"a b"}"#), HookRead::Waiting);
        assert_eq!(parse_hook_record(r#"{"conversationId":"../x"}"#), HookRead::Waiting);
        assert_eq!(parse_hook_record(r#"{"workspacePaths":[]}"#), HookRead::Waiting);
        assert_eq!(parse_hook_record(r#"{"conversationId":"conv-9""#), HookRead::Waiting);
        assert_eq!(parse_hook_record("[]"), HookRead::Waiting);
    }

    #[test]
    fn a_missing_record_is_absent_and_a_key_that_is_not_one_segment_is_refused() {
        let dir = std::env::temp_dir().join(format!("loomux-hook-absent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temp directory");
        assert_eq!(read_hook_record(&dir, "k-absent"), Ok(HookRead::Absent));
        assert!(read_hook_record(&dir, "../escape").is_err(), "a traversal key is refused");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_record_for_one_key_is_never_read_for_another() {
        let dir = std::env::temp_dir().join(format!("loomux-hook-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temp directory");
        std::fs::write(dir.join("k-a.json"), r#"{"conversationId":"conv-a"}"#).expect("a record");
        assert_eq!(read_hook_record(&dir, "k-a"), Ok(HookRead::Found("conv-a".to_string())));
        assert_eq!(
            read_hook_record(&dir, "k-b"),
            Ok(HookRead::Absent),
            "another key's record is not this pane's"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_plugin_and_hook_dirs_sit_under_the_data_root() {
        let root = std::env::temp_dir().join("orrerix-data");
        assert_eq!(plugin_dir_under(&root), root.join("agy-plugin").join("orrerix"));
        assert_eq!(hook_dir_under(&root), root.join("agy-hooks"));
    }
}
