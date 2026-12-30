//! The tab strip's polled read.

use super::*;

// ---------- the tab strip's polled read ----------

/// **The whole tab strip's 4 s poll, in one read** (#1608). One call serves
/// every group-bound tab, so the per-tick IPC fan-out does not grow with the
/// human's tab count.
///
/// Served from the published snapshot, with no registry lock and the same L6
/// enforcement. Its `meta` reports the OLDEST group's age, so `stale` means
/// "nothing on this strip is older than this" — the strip's job is to be right
/// about the tab that is in trouble, and a payload-wide average would report it
/// fresh because one tab moved.
///
/// **Takes the caller's BOUND group ids, and that is not a per-tab read.** One
/// snapshot still serves every group; `bound` tells the publisher which groups
/// to cover. The publisher's strip tier is `reg.groups` — the groups this
/// session created or resumed. A tab can be bound to a RESTORED group, which
/// lives on disk and never enters that map, so it would get no entry and lose
/// its accrued-cost badge (#194 P4 LOW-8).
///
/// So the strip stamps a lease per bound id, and the publisher covers
/// `reg.groups` plus every fresh strip lease. A leased id the registry does not
/// know is computed through the SAME functions as any other, so a restored
/// group's entry has the same shape as a live one's, by construction rather
/// than by a second disk path.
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

