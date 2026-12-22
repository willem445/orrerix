//! A pane's output tail: ANSI stripping, spinner-frame collapsing and the
//! capped tail text, and the attention tail signals.
//! Design note: `docs/design/orchestration.md`.
//!
//! Moved out of `orchestration/mod.rs` verbatim by #3498 P4
//! (`docs/design/module-layout.md`). Outbound edges (#888): no `tauri`,
//! `PtyManager`, `OrchRegistry` or other `src-tauri` module. It calls no
//! sibling file.

use super::*;
/// How many RAW bytes of a pane's output ring one attention tick reads (#717).
/// Everything the scan looks for (a prompt, a question, a menu) is the last
/// thing the CLI painted, so the tail has always been all it needed — but the
/// read used to fetch the whole (up to 256 KB) ring and slice these bytes off
/// the end, and that fetch happens under the global `ptys` mutex, the one
/// `write_pty`/`note_user_input` take on every keystroke and the one the pane's
/// own reader thread contends with on the ring behind it. Bounding the REQUEST
/// is the entire point: the stripped text handed to the detectors is
/// byte-identical either way (`strip_ansi(&ring[len-N..])` is
/// `strip_ansi(&last_N)`), so what changes is only how long the lock is held.
pub const ATTENTION_SCAN_BYTES: usize = 4096;

/// Everything `attention_tick`'s phase 2 reads out of ONE pane's masked tail.
///
/// A struct rather than two parallel `HashMap`s (#2811 S5a) because both
/// answers come from the same `mask_loomux_notices_with_record` call, and
/// keeping them together is what makes that literal: two maps built in one
/// closure invite a later edit to compute one of them somewhere else, off a
/// tail that was never masked — which is precisely the defect the mask exists
/// to prevent.
pub(in crate::orchestration) struct PaneTailSignals {
    /// The pane's tail looks like an interactive prompt awaiting an answer
    /// (`prompt_wait_detected`) — one input to the `waiting` reason.
    pub(in crate::orchestration) shaped: bool,
    /// The provider spend/usage limit this pane is sitting on, if any
    /// (`providerlimit::limit_in_tail`).
    pub(in crate::orchestration) limit: Option<&'static providerlimit::LimitPattern>,
}

/// One pane's attention-scan tail: a BOUNDED raw read of its output ring,
/// ANSI-stripped (#717).
///
/// `read` is the raw-byte reader — `PtyManager::output_tail_bounded` at every
/// production call site (`attention_inputs` for agent panes,
/// `pane_attention_inputs_from` for plain ones). A closure rather than the
/// manager itself for the same reason `Tier1Scan::read` takes one: the SIZE of
/// the request is the only thing an assertion can reach here. Slicing the last
/// `ATTENTION_SCAN_BYTES` off a whole-ring read produces a byte-identical
/// string, so a test that only looks at the returned text cannot tell a 4 KB
/// copy under the `ptys` mutex from a 256 KB one — and the copy is the defect.
///
/// The strip runs OUTSIDE the read (the reader has already released both locks
/// by the time it returns), so no scanning happens under the lock at all.
pub fn attention_tail(read: impl FnOnce(usize) -> Option<Vec<u8>>) -> Option<String> {
    read(ATTENTION_SCAN_BYTES).map(|raw| strip_ansi(&raw))
}

/// Strip ANSI escape sequences (CSI, OSC, two-byte ESC) and carriage
/// returns so `get_output` returns readable text from raw terminal bytes.
pub fn strip_ansi(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0x1b {
            i += 1;
            match bytes.get(i) {
                Some(b'[') => {
                    // CSI: parameters/intermediates until a final byte 0x40-0x7E.
                    i += 1;
                    while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                    i += 1;
                }
                Some(b']') => {
                    // OSC: until BEL or ESC \.
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                Some(_) => i += 2 - 1, // two-byte escape: skip the introducer
                None => {}
            }
            continue;
        }
        if b == b'\r' || (b < 0x20 && b != b'\n' && b != b'\t') {
            i += 1;
            continue;
        }
        // Decode this UTF-8 unit; fall back to skipping the byte.
        let len = match b {
            0x00..=0x7f => 1,
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => 1,
        };
        if let Ok(s) = std::str::from_utf8(&bytes[i..(i + len).min(bytes.len())]) {
            out.push_str(s);
        }
        i += len;
    }
    out
}

