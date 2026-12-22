//! Session identity and resume: minting and sanitising session ids, resolving
//! a session reference, and finding a session's working directory across the
//! CLI stores (`StoreIndex`).
//! Design note: `docs/design/session-restore.md`.
//!
//! Moved out of `orchestration/mod.rs` verbatim by #3498 P4
//! (`docs/design/module-layout.md`). Outbound edges (#888): `crate::sessions`,
//! `crate::opencodedb`. Sibling files it calls: `agentmodel.rs`, `clis/mod.rs`,
//! `clis/opencode.rs`, `clis/pi.rs`.

use super::*;

/// Session ids get interpolated into a shell command line; validate (not
/// filter — a mangled id would silently resume the wrong session).
///
/// **The alphabet is ASCII alphanumerics plus `-` and `_`, and the widening to
/// reach that is deliberate (#722).** It used to be hex digits and `-`, which
/// is exactly a Claude UUID and nothing else — so every opencode id was
/// rejected outright: opencode mints `ses_` + 12 hex + 14 base62
/// (`ses_03bd2d53dffeiBvu9PvuCPjxT7`, `SOURCE`, `id.ts`), whose `_` and
/// mixed-case letters both fell outside. `spawn_agent(resume_session = <an
/// opencode id>)` failed as "invalid resume session id" with nothing malformed
/// about the id.
///
/// **The size of the widening, stated accurately:** the alphabet goes from 23
/// characters (`0-9a-fA-F` plus `-`) to 64 (`0-9A-Za-z` plus `-` and `_`), so
/// **41** characters were added — the non-hex ASCII letters, and `_`. It is
/// emphatically not "two more characters"; an earlier revision of this comment
/// said so and was wrong, which is worth not repeating in a validator whose
/// whole job is to bound what may reach a path join.
///
/// What the widening does *not* admit is the property that matters, and it is
/// unchanged: no path separator, no `.` (so `.`/`..` cannot be spelled), no
/// whitespace, no quote, no shell or PowerShell metacharacter, no NUL. Every
/// one of the 41 added characters is an ASCII letter, inert in a path
/// component and inert on a command line, so everything downstream that treats
/// a session id as a path component (the `Path::join` in
/// `read_session_transcript_events`) or interpolates it into a command line
/// keeps every guarantee it had. Same deliberate-widening shape as
/// `sanitize_model`'s `/`, and pinned the same way.
///
/// **The rules now live in `loomux_engine::pathseg` (#925), and two arrive with
/// them.** This was one of four near-identical copies of the same check; the
/// weakest of the four (`digest::is_safe_session_id`, which this comment used to
/// name as a downstream guarantee) was the one actually guarding the copilot
/// digest's `Path::join`, and it is gone. Consolidating adds two rules here that
/// were not written above: a **leading `-`** is refused (an id is interpolated
/// into a command line, where `-foo` is an option), and a **Windows reserved
/// device name** is refused. Neither can occur in a real session id — Claude
/// mints hyphenated hex UUIDs, opencode mints `ses_…`, both far longer than any
/// device name and neither starting with `-` — so the widening story above is
/// untouched and nothing real is newly rejected.
///
/// **This gate is global, not per-CLI, and that is a deliberate trade
/// (rev-306 NB2).** A malformed *claude* id — one carrying `g`-`z` — now gets
/// past this door and fails later, inside the CLI, instead of failing here.
/// Making the alphabet per-CLI is entirely possible (both callers have `cli`
/// in scope), and was rejected: this function is a **safety** gate answering
/// "can this string escape a path or an argument", not an **authenticity**
/// gate answering "is this a well-formed id for this vendor". It never
/// answered the second question anyway — `aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa`
/// names no session and passed cleanly before this change too — so per-CLI
/// shapes would buy an earlier error only for the narrow "typo that happens to
/// contain a non-hex letter" case, while adding a vendor-shape table whose
/// failure mode is refusing a *valid* session the day a vendor changes its id
/// format. That is precisely the bug this slice just fixed for opencode, and
/// it is not one to reintroduce for the others. Shape questions are answered
/// by `is_full_session_id` and roster resolution, where being wrong yields a
/// diagnosable "unknown session" rather than a flat refusal.
pub(in crate::orchestration) fn sanitize_session(s: &str) -> Option<String> {
    // The `trim()` is this function's own pre-existing contract, kept
    // deliberately across the #925 consolidation; only the checks are shared.
    let t = s.trim();
    loomux_engine::pathseg::check_segment(t)
        .ok()
        .map(|()| t.to_string())
}

