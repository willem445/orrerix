//! The program status an agent CLI writes to its own terminal, as OSC 7501
//! (#3983).
//!
//! omp writes `ESC ]7501;state=…[:kind=…]:app=omp[:msg=…] ESC \` whenever its
//! run state changes, and `state=clear` when it exits. The bundled ConPTY
//! carries the sequence to the pty reader (`src-tauri/tests/osc7501.rs`
//! measures that). The protocol is
//! <https://mitchellh.com/writing/program-status-osc7501>; omp's writer is
//! `packages/coding-agent/src/utils/run-status.ts`. See `docs/design/omp.md`.
//!
//! Only omp's own root record is kept. A record from another program, or a
//! child record (`id=…`, omp's background jobs), is read and ignored.
//!
//! The sequence is program output, so anything that prints it can set the state.
//! It may raise or withhold an attention mark, and it must never do more.

/// What a program last reported about its own run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramState {
    /// At its prompt, waiting for an instruction.
    Idle,
    /// Running.
    Working,
    /// Waiting on the human, for an approval or an answer.
    Blocked,
    /// A turn finished and the human has not looked at it.
    Done,
    /// The turn failed.
    Error,
}

/// Whether a pane is waiting on the human, from its program's own report and
/// from what its screen looks like. A report of `blocked` is enough by itself,
/// and a report of `working` overrules a screen that merely looks like a
/// prompt. Every other state, and no report, leaves the screen to decide.
pub fn waits_on_human(state: Option<ProgramState>, screen_looks_waiting: bool) -> bool {
    match state {
        Some(ProgramState::Blocked) => true,
        Some(ProgramState::Working) => false,
        Some(ProgramState::Idle | ProgramState::Done | ProgramState::Error) | None => screen_looks_waiting,
    }
}

/// The only program whose reports are kept.
const APP: &str = "omp";
/// What every record starts with, after the `ESC`.
const INTRO: &[u8] = b"]7501;";
/// The longest record kept while it waits for its terminator. The protocol
/// bounds an encoded `msg` at 2732 bytes, and the other keys are short.
const MAX_RECORD: usize = 4096;
const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;

/// Reads a pane's output as it arrives and remembers the last reported state.
/// A record split across two reads is held until the rest of it arrives.
#[derive(Debug, Default)]
pub struct ProgramStatusScanner {
    /// The start of a sequence whose end has not arrived: from its `ESC`.
    carry: Vec<u8>,
    state: Option<ProgramState>,
}

impl ProgramStatusScanner {
    /// The state last reported, or `None` before any report and after `clear`.
    pub fn state(&self) -> Option<ProgramState> {
        self.state
    }

    /// Read the next bytes of the pane's output.
    ///
    /// This runs on every chunk of every pane, under the pane's output lock, so
    /// it reads `bytes` where they are and copies only a record that has not
    /// ended yet.
    pub fn feed(&mut self, bytes: &[u8]) {
        if self.carry.is_empty() {
            let pending = self.scan(bytes);
            self.keep(&bytes[pending..]);
            return;
        }
        // Join the held start with as much as a record can still need.
        let held = self.carry.len();
        let take = bytes.len().min((MAX_RECORD + 1).saturating_sub(held));
        let mut joined = std::mem::take(&mut self.carry);
        joined.extend_from_slice(&bytes[..take]);
        let pending = self.scan(&joined);
        if take == bytes.len() {
            self.keep(&joined[pending..]);
        } else {
            // The rest is read in place. An unfinished record that began in it
            // is read again from its start; one that began in the held part is
            // over the length limit and is dropped.
            let from = if pending < joined.len() && pending >= held { pending - held } else { take };
            let rest = &bytes[from..];
            let pending = self.scan(rest);
            self.keep(&rest[pending..]);
        }
    }

    /// Apply every whole record in `data`. Returns where an unfinished one
    /// starts, or the length of `data` when there is none.
    fn scan(&mut self, data: &[u8]) -> usize {
        let mut at = 0;
        while let Some(found) = data[at..].iter().position(|b| *b == ESC) {
            let start = at + found;
            let after = &data[start + 1..];
            let shared = after.len().min(INTRO.len());
            if after[..shared] != INTRO[..shared] {
                at = start + 1;
                continue;
            }
            if after.len() < INTRO.len() {
                return start;
            }
            let body = &after[INTRO.len()..];
            // The record ends at BEL or at `ESC \`. Another ESC ends nothing:
            // the record was cut off, and scanning goes on from that ESC.
            let Some(end) = body.iter().position(|b| *b == BEL || *b == ESC) else {
                return start;
            };
            let consumed = start + 1 + INTRO.len() + end;
            if body[end] == BEL {
                self.apply(&body[..end]);
                at = consumed + 1;
            } else if body.get(end + 1) == Some(&b'\\') {
                self.apply(&body[..end]);
                at = consumed + 2;
            } else if body.len() == end + 1 {
                return start;
            } else {
                at = consumed;
            }
        }
        data.len()
    }

    /// Hold an unfinished record for the next read, unless it is already too
    /// long to be one.
    fn keep(&mut self, tail: &[u8]) {
        if !tail.is_empty() && tail.len() <= MAX_RECORD {
            self.carry.extend_from_slice(tail);
        }
    }

    /// Apply one record's body: `key=value` pairs separated by `:`.
    fn apply(&mut self, body: &[u8]) {
        let Ok(body) = std::str::from_utf8(body) else {
            return;
        };
        let value = |key: &str| {
            body.split(':')
                .filter_map(|pair| pair.split_once('='))
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v)
        };
        // A child record says nothing about the run itself.
        if value("id").is_some() {
            return;
        }
        let state = match value("state") {
            // omp's teardown `clear` names no app.
            Some("clear") => None,
            Some(named) if value("app") == Some(APP) => match named {
                "idle" => Some(ProgramState::Idle),
                "working" => Some(ProgramState::Working),
                "blocked" => Some(ProgramState::Blocked),
                "done" => Some(ProgramState::Done),
                "error" => Some(ProgramState::Error),
                _ => return,
            },
            _ => return,
        };
        self.state = state;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(chunks: &[&[u8]]) -> Option<ProgramState> {
        let mut s = ProgramStatusScanner::default();
        for c in chunks {
            s.feed(c);
        }
        s.state()
    }

    #[test]
    fn each_state_omp_writes_is_read_with_either_terminator() {
        for (name, state) in [
            ("idle", ProgramState::Idle),
            ("working", ProgramState::Working),
            ("done", ProgramState::Done),
            ("error", ProgramState::Error),
        ] {
            for end in ["\x1b\\", "\x07"] {
                let seq = format!("text\x1b]7501;state={name}:app=omp{end}more");
                assert_eq!(after(&[seq.as_bytes()]), Some(state), "{seq:?}");
            }
        }
        let blocked = b"\x1b]7501;state=blocked:kind=permission:app=omp:msg=QXBwcm92ZQ==\x1b\\";
        assert_eq!(after(&[blocked]), Some(ProgramState::Blocked));
    }

    #[test]
    fn a_record_split_at_any_byte_is_still_read() {
        let whole = b"abc\x1b[1m\x1b]7501;state=blocked:app=omp\x1b\\def";
        for cut in 0..whole.len() {
            assert_eq!(
                after(&[&whole[..cut], &whole[cut..]]),
                Some(ProgramState::Blocked),
                "cut at {cut}"
            );
        }
        let bytes: Vec<&[u8]> = whole.chunks(1).collect();
        assert_eq!(after(&bytes), Some(ProgramState::Blocked), "one byte at a time");
    }

    #[test]
    fn the_latest_record_wins_and_clear_removes_it() {
        let working = b"\x1b]7501;state=working:app=omp\x1b\\";
        let idle = b"\x1b]7501;state=idle:app=omp\x1b\\";
        assert_eq!(after(&[working, idle]), Some(ProgramState::Idle));
        assert_eq!(after(&[working, b"\x1b]7501;state=clear\x1b\\"]), None);
    }

    #[test]
    fn child_records_other_programs_and_junk_change_nothing() {
        let blocked: &[u8] = b"\x1b]7501;state=blocked:app=omp\x1b\\";
        for noise in [
            &b"\x1b]7501;state=working:id=jobs/a:app=omp\x1b\\"[..],
            b"\x1b]7501;state=clear:id=jobs\x1b\\",
            b"\x1b]7501;state=working:app=other\x1b\\",
            b"\x1b]7501;state=working\x1b\\",
            b"\x1b]7501;state=sleeping:app=omp\x1b\\",
            b"\x1b]7501;?\x1b\\",
            b"\x1b]0;state=working:app=omp\x07",
        ] {
            assert_eq!(after(&[blocked, noise]), Some(ProgramState::Blocked), "{noise:?}");
        }
        assert_eq!(after(&[b"no escape here"]), None);
    }

    #[test]
    fn a_record_cut_off_by_another_escape_does_not_swallow_the_next() {
        let bytes = b"\x1b]7501;state=working:app\x1b[0m\x1b]7501;state=idle:app=omp\x1b\\";
        assert_eq!(after(&[bytes]), Some(ProgramState::Idle));
    }

    #[test]
    fn a_record_that_never_ends_is_dropped_rather_than_kept_forever() {
        let mut s = ProgramStatusScanner::default();
        s.feed(b"\x1b]7501;");
        s.feed(&vec![b'a'; MAX_RECORD + 1]);
        assert!(s.carry.is_empty());
        s.feed(b"\x1b]7501;state=idle:app=omp\x07");
        assert_eq!(s.state(), Some(ProgramState::Idle));
    }

    /// The reader works in place, so the joins between a held start and the next
    /// read are the part with arithmetic in it: a long chunk after a held start,
    /// a record beginning beyond the joined part, and one over the limit.
    #[test]
    fn a_held_start_followed_by_a_long_read_loses_nothing() {
        let filler = vec![b'.'; MAX_RECORD * 2];
        let idle: &[u8] = b"\x1b]7501;state=idle:app=omp\x07";

        // A held lone ESC, then a long read with a record at its end that is
        // itself cut off.
        let mut s = ProgramStatusScanner::default();
        s.feed(b"text\x1b");
        let mut long = b"[0m".to_vec();
        long.extend_from_slice(&filler);
        long.extend_from_slice(b"\x1b]7501;state=work");
        s.feed(&long);
        assert_eq!(s.state(), None);
        s.feed(b"ing:app=omp\x07");
        assert_eq!(s.state(), Some(ProgramState::Working));

        // A held record that the long read finishes, followed by more.
        let mut s = ProgramStatusScanner::default();
        s.feed(b"\x1b]7501;state=blocked:app=");
        let mut rest = b"omp\x1b\\".to_vec();
        rest.extend_from_slice(&filler);
        s.feed(&rest);
        assert_eq!(s.state(), Some(ProgramState::Blocked));
        s.feed(idle);
        assert_eq!(s.state(), Some(ProgramState::Idle));

        // A record starting just before the join limit is read whole.
        let mut s = ProgramStatusScanner::default();
        s.feed(b"\x1b");
        let mut near = vec![b'.'; MAX_RECORD - 5];
        near.extend_from_slice(idle);
        near.extend_from_slice(&filler);
        s.feed(&near);
        assert_eq!(s.state(), Some(ProgramState::Idle));
    }

    #[test]
    fn only_blocked_raises_a_mark_and_only_working_withholds_one() {
        use ProgramState::*;
        for screen in [false, true] {
            assert!(waits_on_human(Some(Blocked), screen));
            assert!(!waits_on_human(Some(Working), screen));
            for other in [None, Some(Idle), Some(Done), Some(Error)] {
                assert_eq!(waits_on_human(other, screen), screen, "{other:?}");
            }
        }
    }
}
