//! Session digests, group lifecycle, worktree-leak fixtures, compose-strip steering and attachments.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ---------- session_digest (#250/#324 slice B, gate tightened in slice D) ----------
//
// Slice B shipped an interim worker-kind-wide gate (role_hint hadn't landed
// yet). Slice D's binding rider tightens it to `role_hint == process` — these
// tests spawn their process-pro caller against a declared `process`-hinted
// block via `process_caller`/`rails_with_process_block`, not a plain worker.

// ---------- session_digest recurrence (#324) ----------
//
// The demo (#358) answered "what went wrong in THIS session". The
// process-pro's actual filter — "would a fresh worker on a different task in
// this repo hit the same wall?" — is a question about OTHER sessions, and
// with n=1 it could only ever be answered from the agent's own impression of
// how hard the session looked. That is the self-assessment bias #324's issue
// body was written to design out. These tests pin the mechanical answer.

// ---------- group lifecycle: summary & end-orchestration (#8) ----------

// ---------- #464: worktree-cutting fixtures must not leak %TEMP% dirs ----------

// ---------- #43: compose-strip steering + human-typing hold backstop ----------

// ---------- #72: steering-strip image attachments ----------

