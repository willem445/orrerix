//! The Antigravity hook plugin's reader (#3919).
//!
//! STUB on the red commit: every function answers wrongly on purpose, so the
//! tests below fail on their assertions. The implementation follows on this
//! branch.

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

/// Parse one record. STUB: always reads as waiting.
pub fn parse_hook_record(_text: &str) -> HookRead {
    HookRead::Waiting
}

/// The directory the record script writes into. STUB: returns the root unchanged.
pub fn hook_dir_under(data_root: &Path) -> PathBuf {
    data_root.to_path_buf()
}

/// The folder the plugin is written to. STUB: returns the root unchanged.
pub fn plugin_dir_under(data_root: &Path) -> PathBuf {
    data_root.to_path_buf()
}

/// Read one pane's record from `dir`. STUB: accepts every key and finds nothing.
pub fn read_hook_record(_dir: &Path, _key: &str) -> Result<HookRead, String> {
    Ok(HookRead::Absent)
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
