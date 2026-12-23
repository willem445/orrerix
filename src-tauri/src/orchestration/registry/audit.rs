//! The audit log and the records of what an agent said: appending
//! (`audit`), reading it back whole or windowed (`audit_log*`), the MCP
//! poll-read limit, the state-write note and the directive ledger
//! (`note_directive`), as an `impl OrchRegistry` block (#3498). The designs
//! are `docs/design/orchestration.md` and
//! `docs/design/crash-observability.md`.

use super::*;

impl OrchRegistry {
    // ---------- audit ----------

    /// Append one JSON line to the group's audit log. Best-effort: auditing
    /// must never take the orchestration down.
    pub fn audit(&self, group: &GroupId, actor: &str, action: &str, detail: Value) {
        append_audit(&self.root, group, actor, action, detail);
    }

    /// `audit_log`, plus **whether the `AUDIT_VIEW_LIMIT` window actually cut
    /// anything** (#579 review NB1).
    ///
    /// The viewer never needed this: a timeline showing the most recent 5000
    /// entries is what it is for. A *derivation* does, and the difference is
    /// not cosmetic. `front_door_refusals` counts refusals in what it was
    /// handed and reports `refused_omitted` as the difference between that
    /// count and what it listed — so on a truncated read it would report
    /// `refused_omitted: 0` while older refusals had been cut away before it
    /// ever saw them: a capped list reading as complete, which is the exact
    /// failure mode #579's own design note names and `.loomux/lessons.md`
    /// catalogues.
    ///
    /// Reported by the reader that KNOWS, rather than inferred downstream from
    /// `entries.len() == AUDIT_VIEW_LIMIT`: a log holding exactly the cap was
    /// not truncated, and a derivation that called that "truncated" would cry
    /// wolf on a boundary it has no way to resolve. Same job as #569's
    /// `PauseSuppression::window_start_seen` — say when the scan ran off the
    /// start of its own timeline — with an exact signal available here because
    /// this is where the cut happens.
    ///
    /// **Fails soft (#3469).** This is polled — by the viewer in follow mode
    /// and by the derivations on their edges — so a read the allocator refuses
    /// must cost one tick, not the process. [`Self::try_audit_log_windowed`]
    /// is the fallible read; here its `Err` is reported once
    /// (`poll-read-failed`, see [`Self::note_poll_read`]) and degrades to
    /// **an empty window marked truncated**. `truncated: true` is not a
    /// fudge: it is this function's existing way of saying "history exists
    /// that this answer did not see", which is exactly true, so the two
    /// derivations that honour the flag (`front_door_refusals`,
    /// `refusal_roster`) read the degrade as a partial window rather than as
    /// "nothing was ever refused".
    ///
    /// **Only those two.** [`Self::audit_log`] drops the flag, so its three
    /// callers see the degrade as a plain EMPTY timeline (#3493 review N1):
    /// `resume_group`'s pause-suppression notice is computed from nothing and
    /// not re-sent (a one-shot edge, so that report is lost for the episode);
    /// `audit_derived_orphans` reports no audit-derived orphans (the snapshot
    /// half of `queue_orphans` is unaffected); and the `orch_audit` viewer
    /// shows an empty log for the tick. The `poll-read-failed` row is the
    /// record in all three. That is the same flag-dropping those callers
    /// already did at the 5000-entry cut, now reached on a failed read too.
    pub fn audit_log_windowed(&self, group: &GroupId) -> (Vec<AuditEntry>, bool) {
        let read = self.try_audit_log_windowed(group);
        self.note_poll_read(group, "audit", read.as_ref().map(|_| ()).map_err(String::as_str));
        read.unwrap_or_else(|_| (Vec::new(), true))
    }

    /// The fallible audit-window read (#3469). `Err` only for the two outcomes
    /// that are new with the bounded reader — a generation over
    /// [`AUDIT_READ_LIMIT_BYTES`], or the allocator refusing the buffer or the
    /// window — never for the ones the pre-#3469 read already tolerated: a
    /// generation that is missing, unreadable or not UTF-8 is skipped exactly
    /// as it was.
    ///
    /// Two allocation shapes changed, not only the one that became fallible.
    /// The generations are parsed **one at a time** rather than concatenated
    /// into one `String` (which at a full `audit.1.jsonl` plus a busy
    /// `audit.jsonl` was a ~13 MB buffer grown by an infallible `push_str`),
    /// and parsed entries go into a window **bounded at
    /// `AUDIT_VIEW_LIMIT`**, grown fallibly and never past that cap, instead of a `Vec` of
    /// every entry in both files trimmed afterwards. The answer is identical —
    /// same entries, same order, `truncated` true exactly when more than
    /// `AUDIT_VIEW_LIMIT` parsed — and the peak is the window, not the log.
    #[doc(hidden)] // pub for integration tests
    pub fn try_audit_log_windowed(&self, group: &GroupId) -> Result<(Vec<AuditEntry>, bool), String> {
        use loomux_engine::boundedread::{read_to_string_bounded, BoundedReadError};
        let dir = self.group_dir(group);
        let limit = self.poll_read_limit(AUDIT_READ_LIMIT_BYTES);
        // Grown on demand and capped at the limit (#3493 review N2): a small
        // log costs a small window, and a full one never holds more than
        // `AUDIT_VIEW_LIMIT` slots — rather than 5001 x 88 B reserved on every
        // poll whatever the log's size.
        let mut window: VecDeque<AuditEntry> = VecDeque::new();
        let mut truncated = false;
        let mut skipped = 0usize;
        for name in ["audit.1.jsonl", "audit.jsonl"] {
            let text = match read_to_string_bounded(&dir.join(name), limit) {
                Ok(t) => t,
                Err(e @ (BoundedReadError::TooLarge { .. } | BoundedReadError::Refused { .. })) => {
                    return Err(format!("{name}: {e}"));
                }
                // Missing, unreadable or not UTF-8: skipped, as the
                // `if let Ok(..) = fs::read_to_string` this replaced skipped it.
                Err(_) => continue,
            };
            for line in text.lines() {
                match parse_audit_line(line) {
                    None => {}
                    Some(Err(())) => skipped += 1,
                    Some(Ok(entry)) => {
                        if window.len() == AUDIT_VIEW_LIMIT {
                            window.pop_front();
                            truncated = true;
                        }
                        loomux_engine::boundedread::try_grow_capped(&mut window, AUDIT_VIEW_LIMIT)
                            .map_err(|_| format!("the allocator refused to grow the audit window past {} entries", window.len()))?;
                        window.push_back(entry); // within the capacity just ensured
                    }
                }
            }
        }
        if skipped > 0 && self.audit_skips_notified.lock_safe().insert(group.clone(), skipped) != Some(skipped) {
            // Only on a change: follow mode re-polls this, and a pre-fix log
            // keeps its torn lines forever (see `audit_skips_notified`).
            crate::obs::breadcrumb("audit-lines-unreadable", &format!("group={group} skipped={skipped}"));
        }
        // `Vec::from(VecDeque)` reuses the deque's buffer — no second window.
        Ok((Vec::from(window), truncated))
    }

    /// Report a poll-path read's outcome (#3469): the FIRST failure of a
    /// reader for a group writes a breadcrumb and a `poll-read-failed` audit
    /// row; later failures of the same reader are silent until one succeeds
    /// and re-arms it. Latched because the readers are polled (the viewer's
    /// follow mode, the chart's 30 s tick) and a row per poll would bury the
    /// log it is reporting on — `audit_skips_notified`'s reason, applied here.
    ///
    /// The audit append itself is one small line, so reporting a refusal does
    /// not repeat the large request that was refused.
    pub(in crate::orchestration) fn note_poll_read(&self, group: &GroupId, reader: &'static str, outcome: Result<(), &str>) {
        let key = (group.clone(), reader);
        match outcome {
            Ok(()) => {
                self.poll_read_failed.lock_safe().remove(&key);
            }
            Err(e) => {
                // Lock released before `audit` takes `AUDIT_LOCK`: this latch
                // orders against nothing.
                let first = self.poll_read_failed.lock_safe().insert(key);
                if first {
                    crate::obs::breadcrumb("poll-read-failed", &format!("group={group} reader={reader} {e}"));
                    self.audit(group, brand::AUDIT_ACTOR, "poll-read-failed", json!({ "reader": reader, "error": e }));
                }
            }
        }
    }

    /// The read ceiling in force for a poll-path reader, honouring the test
    /// seam (#3469).
    pub(in crate::orchestration) fn poll_read_limit(&self, default: u64) -> u64 {
        self.poll_read_limit_override.lock_safe().unwrap_or(default)
    }

}
