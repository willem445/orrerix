//! The role-contract templates and the fragments rendered into them: every
//! `include_str!("templates/*.md")` constant, the orchestrator playbook's
//! section index, the Rust-side fragments (`MERGE_QUEUE_NOTE`,
//! `REVIEW_DRIVER_NOTE`, `PLAN_DRIVER_NOTE`, `LOCKS_NOTE`, `LOCKS_ORCH_NOTE`)
//! and `role_template`.
//!
//! Moved out of `orchestration/mod.rs` verbatim by #3498 P2. It stays in
//! `src-tauri` beside `templates/`, so every `include_str!` path is unchanged,
//! and `mod.rs` re-exports it whole (`pub use templates::*`), so every
//! `orchestration::` spelling still resolves. The bytes are pinned by
//! `tests/fixtures/pre222/`; see docs/design/engine-extraction.md §6 for why
//! the template mapping lives here rather than in the engine.

use super::*;

