//! Session-digest friction extraction (#250/#324 slice B).
//!
//! A worker's raw transcript (Claude `.jsonl`, Copilot `session-state`, or
//! OpenCode's SQLite `message`/`part` rows) is too large and too noisy to feed
//! an agent directly — full file contents, tool output, thinking blocks. This
//! module normalizes every source shape — one normalizer per CLI, all of them
//! producing [`TranscriptEvent`], and no parallel mechanism behind any of
//! them — into one small event stream, then reduces that stream, deterministically
//! and without any LLM, into "friction windows": the wall, the attempts, the
//! fix. Only those windows (plus three cheap anchors) are meant to reach an
//! agent — see `session_digest` in `mcp.rs` / `OrchRegistry::session_digest`
//! in `registry/persist.rs` for the registry-facing side that resolves a task/agent/pr
//! into a transcript and calls into here.
//!
//! Everything in this file is pure: it takes text/events in and returns data
//! out, so it is fixture-tested without touching disk or a real agent CLI
//! (never spawn one to produce test data — CLAUDE.md constraint 3).

use serde::Serialize;
use serde_json::Value;

fn truncate(s: &str, cap: usize) -> String {
    if s.chars().count() <= cap {
        s.to_string()
    } else {
        let head: String = s.chars().take(cap).collect();
        format!("{head}…")
    }
}

// ---------------------------------------------------------------------------
// Claude .jsonl normalization
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Copilot session-state normalization
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// OpenCode SQLite normalization
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Friction-window extraction (Stage-1 mechanical reduction, no LLM)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Friction keys — the cross-session identity of a wall (#324 recurrence)
// ---------------------------------------------------------------------------
//
// A friction window's `summary` is written for a human to read, so it is full
// of the things that make two hits of the SAME wall look different: absolute
// worktree paths, line numbers, byte counts, a branch name. `key` is the
// opposite — the smallest string that still says "this is that wall", so the
// same wall in two sessions produces one key and recurrence is countable
// without an LLM.
//
// The bias is deliberately toward UNDER-matching being visible and
// OVER-matching being invisible: a key that is too specific shows up as
// `recurrence: 0` on something that did recur (the agent then treats a real
// lesson as a one-off — a miss, and the status quo, which is what today's
// n=1 digest already forces on every window). A key that is too loose shows
// up as a confident count for two unrelated walls, which is worse: it
// manufactures evidence. So every normalization below drops a field only when
// that field is a per-session accident (a path, a line number), never when it
// is what distinguishes one failure from another (an error code, a
// subcommand).

// ---------------------------------------------------------------------------
// Session digest — friction windows + cheap anchors
// ---------------------------------------------------------------------------

// `is_safe_session_id` used to live here (review finding NB4). #925 deleted it
// rather than strengthening it in place, and the deletion is the point: it was
// a *predicate*, so its guarantee lasted exactly as long as the one call that
// invoked it, and its rule set — reject `/`, `\`, `.` and `..`, nothing else —
// admitted `"C:"`, `"CON"`, a leading `-`, an unbounded length, NUL and every
// non-ASCII byte straight through to `Path::join`.
//
// The replacement is `loomux_engine::pathseg::PathSegment`, parsed once in
// `OrchRegistry::read_session_transcript_events` and threaded to both path arms,
// so the property now travels with the value instead of being re-asserted (or
// forgotten) per call site. There is deliberately no `is_safe_session_id`
// shim left behind for a future caller to reach for.

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn claude_line(v: Value) -> String {
        v.to_string()
    }

    // ---- step 1: normalization ----

    // ---- step 2: friction-window extraction, one test per signature, red-before-green ----

    // ---- window count cap (review finding NB1) ----

    // The session-id path-safety unit tests that lived here (review finding
    // NB4) moved with the rule they covered: the family is now validated by
    // `loomux_engine::pathseg::PathSegment`, and its refusal/acceptance suite —
    // including every shape the old predicate let through — is in
    // `src-tauri/tests/pathseg.rs` (#925).

    // ---- build_digest anchors ----

    // ---- iso8601 parsing ----

    // ---- #324: friction keys and cross-session recurrence ----
    //
    // Two failure modes are being guarded against here, and they are not
    // symmetric. A key that is too SPECIFIC under-counts (a real recurrence
    // reads as a one-off) — bad, but no worse than the n=1 status quo. A key
    // that is too LOOSE over-counts, which manufactures evidence for a lesson
    // nobody actually hit twice. So there is a test for each direction.

    /// The builder sees exactly one session, so it must never invent a
    /// recurrence — the registry is the only thing that can fill these in.
    #[test]
    fn the_pure_builder_reports_no_recurrence_and_no_scan() {
        let d = digest_of(&one_wall());
        assert_eq!(d.windows[0].recurrence, 0);
        assert!(d.windows[0].corroborated_by.is_empty());
        assert_eq!(d.sessions_scanned, 0);
        assert!(!d.corroboration_capped);
    }

    // ---- OpenCode normalization (#722 slice B2) ----
    //
    // Every fixture below is the row shape OpenCode's own store holds:
    // `message.data` / `part.data` as JSON documents, per
    // `packages/{core/src/session/sql.ts,schema/src/v1/session.ts}` at
    // `anomalyco/opencode@f67e80c2` (tag `v1.18.11`). No opencode process is
    // ever started to produce them (CLAUDE.md constraint 3).

    fn oc_row(message_id: &str, role: &str, ts: i64, part: Value) -> crate::opencodedb::TranscriptRow {
        crate::opencodedb::TranscriptRow {
            message_id: message_id.into(),
            time_created_ms: ts,
            // The real document carries far more (agent, model, path, tokens…);
            // `role` is the only field this normalizer reads, and the extra
            // key is here so the fixture is a subset of the real shape rather
            // than a two-field invention.
            message_json: json!({ "role": role, "agent": "build" }).to_string(),
            part_json: part.to_string(),
        }
    }

    fn oc_text(text: &str) -> Value {
        json!({ "type": "text", "text": text })
    }

    /// A completed `bash` part, the exact `ToolPart`+`ToolStateCompleted`
    /// shape: `callID`/`tool` on the part, `input`/`output` on the state.
    fn oc_bash(call: &str, command: &str, output: &str) -> Value {
        json!({ "type": "tool", "callID": call, "tool": "bash",
                "state": { "status": "completed", "input": { "command": command },
                           "output": output, "title": command, "metadata": {},
                           "time": { "start": 1, "end": 2 } } })
    }

    fn oc_bash_error(call: &str, command: &str, error: &str) -> Value {
        json!({ "type": "tool", "callID": call, "tool": "bash",
                "state": { "status": "error", "input": { "command": command },
                           "error": error, "time": { "start": 1, "end": 2 } } })
    }

    /// An `edit` part. `path_key` is the input key the edit tool spells its
    /// target with — the pin ships two tools named `edit` that disagree
    /// (`filePath` vs `path`), which is why the normalizer reads both.
    fn oc_edit(call: &str, path_key: &str, file: &str, old: &str, new: &str) -> Value {
        json!({ "type": "tool", "callID": call, "tool": "edit",
                "state": { "status": "completed",
                           "input": { path_key: file, "oldString": old, "newString": new },
                           "output": "ok", "title": file, "metadata": {},
                           "time": { "start": 1, "end": 2 } } })
    }

}
