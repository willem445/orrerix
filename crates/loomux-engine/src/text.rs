//! Pure string helpers shared by more than one part of the engine.
//!
//! Nothing here is a policy or a feature; each function is a cut or a parse
//! over a `&str` with no state, no IO and no error type. They live in this crate
//! because a module here that called back into `src-tauri` would point the
//! dependency arrow the wrong way. `orchestration/mod.rs` re-exports each under
//! the name it always had.

/// Last `n` bytes of `s`, cut on a char boundary (never mid-UTF8) — a short
/// diagnostic snippet for an exit notice, never the whole captured tail.
///
/// Shared rather than re-derived: two independent spellings of "walk back to a
/// boundary" is exactly the pair that drifts.
pub fn tail_snippet(s: &str, n: usize) -> &str {
    if s.len() <= n {
        return s;
    }
    let start = s.len() - n;
    let boundary = (start..=s.len()).find(|&i| s.is_char_boundary(i)).unwrap_or(s.len());
    &s[boundary..]
}

/// Extract the numeric PR id from a board task's `pr` field, which may be a bare
/// number (`7`), a `#7`, or a full PR URL (`…/pull/7`). `None` if no number is
/// found. Pure so the normalization is testable; the grant file is keyed `pr-<N>`.
pub fn pr_number(pr: &str) -> Option<u64> {
    // A PR URL ends in `/pull/<n>`; otherwise take the last run of digits.
    let tail = pr.rsplit(['/', '#', ' ']).find(|s| !s.is_empty()).unwrap_or(pr);
    let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}
