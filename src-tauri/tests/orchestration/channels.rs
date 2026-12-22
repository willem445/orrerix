//! Cross-workspace channels and standalone panes.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ---------- cross-workspace channels (#271) ----------
//
// `connect_agents`/`disconnect_agent` are Tauri commands (CLAUDE.md
// constraint 5) — driven directly against the registry here, exactly like
// `pause_group`/`mark_dead` elsewhere in this file, never through
// `dispatch()` (there is no MCP method that reaches them — see
// `no_mcp_tool_can_open_close_or_join_a_channel` below). `channel_send` /
// `channel_status` ARE agent-facing MCP tools, so those go through the real
// `dispatch()` path to exercise authz for real, mirroring `register_notify`.

fn channel_send(reg: &OrchRegistry, c: &Caller, text: &str) -> Result<String, String> {
    let r = dispatch(reg, c, "tools/call", &json!({ "name": "channel_send", "arguments": { "text": text } }))
        .unwrap();
    let out = r["content"][0]["text"].as_str().unwrap().to_string();
    if r["isError"] == true { Err(out) } else { Ok(out) }
}

fn channel_status(reg: &OrchRegistry, c: &Caller) -> Value {
    let r = dispatch(reg, c, "tools/call", &json!({ "name": "channel_status", "arguments": {} })).unwrap();
    assert_eq!(r["isError"], false, "channel_status must never error, got: {r}");
    serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn channel_message_text_carries_a_backend_built_sender_line() {
    // Pure formatting, pinned directly (mirrors notify.rs's notice-shape
    // tests): the sender identity is a distinct, structured segment loomux
    // adds — never something the caller's own text could produce by luck.
    let msg = channel_message_text("chan-3", "w-2 (worker, C:/tmp/repo-a)", "hello there");
    assert_eq!(msg, "[orrerix] channel chan-3 - w-2 (worker, C:/tmp/repo-a): hello there");
}

#[test]
fn orch_channel_event_payloads_all_carry_the_channels_display_number() {
    // #271 follow-up review finding: the surfaces pinned above are all
    // ordinary function returns, easy to assert on directly. The THREE
    // `orch-channel` event shapes (connected / disconnected-or-closed /
    // updated) are the remaining surface — but this codebase has no harness
    // for capturing an ACTUALLY emitted Tauri event (`self.app` is `None` in
    // every test registry, so `app.emit(...)` never fires here). The
    // payload-building functions (`channel_connected_event`/
    // `channel_disconnected_event`/`channel_updated_event`) are factored out
    // as pure functions for exactly this reason — the real call sites in
    // `connect_agents`/`disconnect_agent`/`set_sender` call the SAME
    // functions pinned here, so drift between "what's tested" and "what's
    // emitted" is structurally impossible, not just asserted.
    let members = vec![json!({ "agent_id": "w-1" }), json!({ "agent_id": "w-2" })];

    let connected = channel_connected_event("chan-9", "w-1", 4, members.clone());
    assert_eq!(connected["display_number"], json!(4), "got: {connected}");

    let disconnected = channel_disconnected_event(false, "chan-9", "w-2", 4, members.clone());
    assert_eq!(disconnected["display_number"], json!(4), "got: {disconnected}");

    let closed = channel_disconnected_event(true, "chan-9", "w-2", 4, members.clone());
    assert_eq!(closed["display_number"], json!(4), "got: {closed}");

    let updated = channel_updated_event("chan-9", "w-1", 4, members);
    assert_eq!(updated["display_number"], json!(4), "got: {updated}");
}

#[test]
fn delivery_held_event_names_the_pane_and_the_reason() {
    // #246: the pane-header badge needs enough in the payload to say WHAT is
    // held (the pty/agent) and WHY (the reason + a human-readable detail),
    // and the two reasons must produce genuinely different copy — a badge
    // that always said "held" with no distinction would fail the issue's
    // "naming what's held and why" bar just as much as no badge at all.
    let typing = delivery_held_event("w-1", &parse_gid("g-1"), 7, HeldReason::Typing);
    assert_eq!(typing["agent_id"], json!("w-1"), "got: {typing}");
    assert_eq!(typing["group"], json!("g-1"), "got: {typing}");
    assert_eq!(typing["pty_id"], json!(7), "got: {typing}");
    assert_eq!(typing["reason"], json!("typing"), "got: {typing}");
    assert!(typing["detail"].as_str().unwrap().contains("w-1"), "got: {typing}");

    let occupied = delivery_held_event("w-1", &parse_gid("g-1"), 7, HeldReason::BoxOccupied);
    assert_eq!(occupied["reason"], json!("box-occupied"), "got: {occupied}");
    assert_ne!(
        delivery_held_detail("w-1", HeldReason::Typing),
        delivery_held_detail("w-1", HeldReason::BoxOccupied),
        "the two hold reasons must read differently to a human watching the pane"
    );

    // #420: a third hold reason for a live interactive question, distinct from
    // both of the above.
    let question = delivery_held_event("w-1", &parse_gid("g-1"), 7, HeldReason::InteractiveQuestion);
    assert_eq!(question["reason"], json!("question"), "got: {question}");
    assert!(
        delivery_held_detail("w-1", HeldReason::InteractiveQuestion).to_lowercase().contains("question"),
        "the question hold's detail must say why: {}",
        delivery_held_detail("w-1", HeldReason::InteractiveQuestion)
    );
    assert_ne!(
        delivery_held_detail("w-1", HeldReason::InteractiveQuestion),
        delivery_held_detail("w-1", HeldReason::BoxOccupied),
        "the question hold must read differently from the box-occupied hold"
    );
}

#[test]
fn delivery_held_cleared_event_carries_the_pty_the_badge_was_shown_on() {
    // The frontend clears a pane's badge by pty_id alone (#246) — no agent_id
    // needed since the badge was already keyed by pty when it was raised.
    let cleared = delivery_held_cleared_event(7);
    assert_eq!(cleared["pty_id"], json!(7), "got: {cleared}");
}

// ---------- display_number: reflects what's ACTUALLY connected (#271 follow-up) ----------
//
// PR #285 live-testing feedback: the chip number always incremented, even
// across a disconnect — because it was derived from `id`'s ever-increasing
// `chan-N` suffix. `display_number` is a SEPARATE field: the lowest positive
// integer not used by any other currently-live channel, freed the instant
// its channel closes. `id` stays monotonic (audit trail unambiguity);
// `display_number` is what the human actually sees on the pane chip.

// ---------- pane-only CLIs (#3939) ----------

/// Two agy panes: one prepared at launch, one adopted on connect. Neither
/// holds a token, so each can only receive. Returns `(prepared, adopted)`.
fn agy_panes(reg: &OrchRegistry) -> (String, String) {
    let prepared = reg.solo_prepare("agy", "C:/tmp/solo", "agy prepared").unwrap();
    let prepared_id = prepared["agent_id"].as_str().unwrap().to_string();
    reg.solo_bind(&prepared_id, 811).unwrap();
    let adopted = reg.solo_adopt(812, "agy adopted", "C:/tmp/solo", Some("agy"), None).unwrap();
    let adopted_id = adopted["agent_id"].as_str().unwrap().to_string();
    (prepared_id, adopted_id)
}

// ---------- standalone panes + directional model (#271 W3 addendum) ----------
//
// Solo panes are faked exactly as orchestration-group agents are elsewhere in
// this file: `solo_prepare`/`solo_bind` mint an `AgentEntry` and bind it to a
// plain integer "pty id" (mirroring `reg.bind(&id, N)` above) — no real CLI,
// no real pty (CLAUDE.md constraint 3).

/// Mint a solo pane's identity (`solo_prepare`) and bind it to a fake pty
/// (`solo_bind`), mirroring the launcher round trip. Returns `(agent_id,
/// token)` — `token` is empty for a delivery-only CLI (no config seam).
pub(crate) fn spawn_solo(reg: &OrchRegistry, cli: &str, pty_id: u32) -> (String, String) {
    let prepared = reg.solo_prepare(cli, "C:/tmp/solo", "solo pane").unwrap();
    let agent_id = prepared["agent_id"].as_str().unwrap().to_string();
    reg.solo_bind(&agent_id, pty_id).unwrap();
    let token = reg.agent(&agent_id).unwrap().token;
    (agent_id, token)
}

// ---------- join sender semantics (review round 2, B1) ----------
//
// `sender_agent` means something different for a MINT (neither side
// connected: it designates the new channel's sender, and must be one of the
// two named panes) than for a JOIN (either side already connected: the
// channel's sender already exists, and `sender_agent` only CONFIRMS who that
// is — it is very often neither of the two panes in THIS call, e.g. a third
// party sender in a bigger star). The completion gesture can land on EITHER
// endpoint of a join — the sender or a plain receiver — and must succeed
// either way, always leaving the channel's existing sender untouched.

