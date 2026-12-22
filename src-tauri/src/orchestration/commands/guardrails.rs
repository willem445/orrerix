//! The persisted guardrail knobs, the group/strip/lock views, and the
//! workflow switch/apply/status commands. Moved from `orchestration/mod.rs`
//! by #3498 P2; see `commands/mod.rs`.

use super::*;

// ---------- the persisted guardrail knobs ----------
//
// Seven commands, one shape: read the current value, patch that one key in
// `group.json`, publish the new value into the in-memory guardrails the running
// loops read, audit. All off-thread as of #762.
//
// **Their reentrancy argument is one argument, made once here and cited by
// each.** A read-modify-write of a shared document is the textbook lost update:
// two of these running at once on the same group both read the pre-state, and
// the second write drops the first one's key — on the file that carries the
// group's consent-bearing guardrails. The webview thread used to make that
// impossible for free. [`OrchRegistry::group_file_io`] now makes it impossible
// on purpose, holding the read, the patch and the in-memory publish as one unit
// (so disk and memory cannot settle in opposite orders either), and its own doc
// carries the full argument including the lock order. Each command below states
// only what is specific to it.

/// **The whole tab strip's 4 s poll, in one read** (#1608). Replaces
/// `orch_group_summary` + `orch_group_usage` issued once per group-bound tab,
/// so the per-tick IPC fan-out collapses from 2xN to 1 and stops growing with
/// the human's tab count.
///
/// Served from the same published snapshot as [`orch_group_view`], with the
/// same no-registry-lock property and the same L6 enforcement. Its `meta`
/// reports the OLDEST group's age, so `stale` means "nothing on this strip is
/// older than this" — the strip's job is to be right about the tab that is in
/// trouble, and a payload-wide average would report it fresh because one tab
/// moved.
///
/// **Takes the caller's BOUND group ids, and that is not a per-tab read.** One
/// snapshot still serves every group and one IPC still serves the whole strip;
/// what `bound` does is tell the publisher which groups to cover.
///
/// It has to, and #1625 review round 2 is why. The publisher's strip tier was
/// `reg.groups` — the groups this session created or resumed. A tab can be bound
/// to a RESTORED orchestration, which lives on disk and never enters that map
/// (`list_recorded` reads the root directory directly), so those tabs got no
/// entry at all and lost the accrued-cost badge #194 P4 LOW-8 put on them
/// deliberately. The per-tab reads this replaced had no such gap: they answered
/// for any id the caller named.
///
/// So the strip stamps a lease per bound id, exactly as the group view stamps
/// one, and the publisher covers `reg.groups` plus every fresh strip lease. A
/// leased id the registry does not know is computed through the SAME functions
/// as any other — `group_summary` answers zero live agents, `group_usage_live_within`
/// reads that group's usage store — so a restored group's entry is
/// wire-identical to what the commands it replaced returned for it, by
/// construction rather than by a second disk path.
///
/// Ids that fail `command_group` are skipped rather than refused: the whole
/// call must not fail because one tab carries a stale id.
#[tauri::command]
pub async fn orch_strip_view(app: AppHandle, bound: Vec<String>) -> Value {
    let reg = reg_of(&app);
    run_blocking(move || {
        let now = Instant::now();
        for raw in &bound {
            if let Ok(g) = command_group(raw) {
                reg.views.note_strip_lease_at(&g, now);
            }
        }
        views::strip_view_payload(&reg.views.load(), now)
    })
    .await
}

