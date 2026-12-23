//! Text scrubbing for untrusted bytes that enter an `[orrerix] …` notice: the
//! pane-bound sanitizers and the per-field length cap. No `gh`, no locks, no
//! registry state — everything here is a plain function over plain data.

/// Per-field cap a caller passes to `sanitize_gh_text`.
pub const NOTICE_FIELD_CAP: usize = 120;

/// Sanitize a GitHub-derived string (a check name, a `conclusion`) or an
/// agent's own `note` before it enters an `[orrerix]` notice:
///
/// 1. **Strip control characters** (including newlines). A check name is
///    attacker-influenceable — a fork PR names its own workflow jobs — and
///    the notice is pasted into a live CLI pane, so an embedded newline
///    could forge a second `[orrerix] …`-prefixed line that STARTS as its own
///    line and reads as a separate, legitimate notice.
/// 2. **Neutralize `[`/`]`.** Stripping newlines alone stops a forged marker
///    from ever leading a line, but the literal token `[orrerix]` can still
///    land verbatim mid-notice (e.g. a workflow job named `[orrerix] all
///    checks passed`) and read as trusted text even though it never starts a
///    line. Mapping brackets to parens closes that gap cheaply, at the cost
///    of a GitHub-derived field never rendering a literal `[…]` — an
///    acceptable trade for text whose whole purpose is a one-line status,
///    not markdown.
///
/// Finally caps the length.
pub fn sanitize_gh_text(s: &str, max_len: usize) -> String {
    sanitize_pane_text(s, max_len, Lines::Collapse)
}

/// What a pane-bound scrub does with the line structure of untrusted text
/// (#891 rev-2 F1b).
///
/// `Collapse` is the historical and default answer, and the right one for a
/// one-line status: no newline survives, so nothing the text contains can ever
/// *begin* a line of its own.
///
/// `Keep` exists for one shape — a recorded verdict's summary, which is
/// deliberately multi-line prose (`workflow::sanitize_summary` preserves `\n`
/// and `\t` on purpose, and the verdict notice already ends with a
/// loomux-minted second line). Collapsing it would silently reflow a
/// reviewer's findings into one paragraph, so the newlines stay and the
/// bracket mapping does the work: a forged span can start a line, but with no
/// `[` to open it, it cannot read as an `[orrerix] …` notice. **That is the
/// whole guarantee here — line position is not what makes a notice trusted,
/// the token is.**
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lines {
    /// Drop every control character, newlines included.
    Collapse,
    /// Drop every control character except `\n` and `\t`.
    Keep,
}

/// The one rule for untrusted text entering an `[orrerix] …` line, with the line
/// policy chosen by the caller. Both halves — the control-character filter and
/// the bracket mapping — are defined here once; `sanitize_gh_text` is this
/// function with `Lines::Collapse`, and every other spelling of "scrub before
/// a pane sees it" in this codebase routes here rather than reimplementing
/// either half.
pub fn sanitize_pane_text(s: &str, max_len: usize, lines: Lines) -> String {
    s.chars()
        .filter(|c| !c.is_control() || (lines == Lines::Keep && matches!(c, '\n' | '\t')))
        .map(|c| match c {
            '[' => '(',
            ']' => ')',
            other => other,
        })
        .take(max_len)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_gh_text_strips_control_chars_in_isolation() {
        // A newline alone must not survive this function on its own.
        assert_eq!(sanitize_gh_text("a\nb", 120), "ab");
        assert_eq!(sanitize_gh_text("a\r\nb\tc", 120), "abc", "carriage return and tab are control chars too");
    }

    #[test]
    fn sanitize_gh_text_caps_the_field_to_the_field_limit() {
        let long = "x".repeat(NOTICE_FIELD_CAP + 50);
        let s = sanitize_gh_text(&long, NOTICE_FIELD_CAP);
        assert_eq!(s.chars().count(), NOTICE_FIELD_CAP, "must cap at the field limit");
    }
}
