//! The tab strip's published read (`views.rs`): what one publish pass computes
//! for a solo pane's group, which groups it covers, when a lease lapses and
//! when a payload reads as stale.
//!
//! One module of the `orchestration` integration-test target (`main.rs`).
//! Layout rules: docs/design/module-layout.md. Wire shape against the command
//! that serves it is in `tests/views.rs`.

use super::*;
use loomux_lib::orchestration::views::{strip_view_payload, ViewPublisher, STRIP_LEASE_MS, VIEW_STALE_AFTER_MS};
use std::time::Instant;

/// The live rows the strip's usage section carries for `group`.
fn live_rows<'a>(payload: &'a Value, group: &GroupId) -> &'a Vec<Value> {
    payload["groups"][group.as_str()]["usage"]["live_agents"]
        .as_array()
        .unwrap_or_else(|| panic!("no live_agents for {group} in {payload}"))
}

#[test]
fn a_pass_publishes_every_group_the_registry_knows() {
    let pane = solo_pane(941);
    let publisher = ViewPublisher::new();
    assert_eq!(publisher.strip_tier_computes(), 0, "nothing is computed before a pass runs");
    assert!(publisher.load().value.groups.is_empty(), "the cell starts empty");

    publisher.publish_pass_at(&pane.reg, Instant::now());

    let snap = publisher.load();
    let view = snap.value.groups.get(&pane.group).expect("the pane's repository group is published");
    assert!(!view.partial, "an uncontended registry computes every section");
    assert!(view.summary.is_null(), "no group has a roster to summarise any more");
    assert_eq!(
        publisher.strip_tier_computes() as usize,
        snap.value.groups.len(),
        "one compute per published group"
    );
}

#[test]
fn a_leased_group_the_registry_does_not_know_is_published_until_its_lease_lapses() {
    let pane = solo_pane(942);
    // A group that lives on disk only — a restored tab's. The registry never
    // saw it, so only a lease can put it in the strip.
    let restored = parse_gid("restored-1");
    fs::create_dir_all(pane.state.path().join(restored.as_str())).unwrap();
    let publisher = ViewPublisher::new();
    let t0 = Instant::now();

    publisher.publish_pass_at(&pane.reg, t0);
    assert!(
        !publisher.load().value.groups.contains_key(&restored),
        "an unleased group the registry does not hold is not computed"
    );

    publisher.note_strip_lease_at(&restored, t0);
    publisher.publish_pass_at(&pane.reg, t0);
    assert!(publisher.load().value.groups.contains_key(&restored), "the lease puts it in the strip");

    let lease = Duration::from_millis(STRIP_LEASE_MS);
    publisher.publish_pass_at(&pane.reg, t0 + lease);
    assert!(
        publisher.load().value.groups.contains_key(&restored),
        "a lease is still fresh at exactly its window"
    );

    let before = publisher.strip_tier_computes();
    publisher.publish_pass_at(&pane.reg, t0 + lease + Duration::from_millis(1));
    let snap = publisher.load();
    assert!(!snap.value.groups.contains_key(&restored), "one millisecond past the window it is dropped");
    assert!(snap.value.groups.contains_key(&pane.group), "a registered group is never dropped with it");
    assert_eq!(
        publisher.strip_tier_computes() - before,
        1,
        "the lapsed group costs nothing: only the registered group was computed"
    );
}

#[test]
fn a_payload_goes_stale_one_millisecond_past_the_threshold_and_not_before() {
    let pane = solo_pane(943);
    let publisher = ViewPublisher::new();
    let t0 = Instant::now();
    publisher.publish_pass_at(&pane.reg, t0);
    let snap = publisher.load();
    let stale_after = Duration::from_millis(VIEW_STALE_AFTER_MS);

    let at_edge = strip_view_payload(&snap, t0 + stale_after);
    assert_eq!(at_edge["meta"]["stale"], json!(false), "exactly the threshold is still fresh: {at_edge}");
    assert_eq!(at_edge["meta"]["age_ms"], json!(VIEW_STALE_AFTER_MS));

    let past = strip_view_payload(&snap, t0 + stale_after + Duration::from_millis(1));
    assert_eq!(past["meta"]["stale"], json!(true), "one millisecond later it is stale: {past}");
    assert_eq!(past["meta"]["partial"], json!(false));
    assert!(past["groups"][pane.group.as_str()].is_object(), "the stale payload still carries its group");
}

#[test]
fn a_live_solo_pane_gets_its_cache_age_and_prompt_cost_fields() {
    let pane = solo_pane(944);
    let publisher = ViewPublisher::new();
    publisher.publish_pass_at(&pane.reg, Instant::now());
    let payload = strip_view_payload(&publisher.load(), Instant::now());

    let rows = live_rows(&payload, &pane.group);
    let row = rows
        .iter()
        .find(|r| r["id"] == json!(pane.id))
        .unwrap_or_else(|| panic!("the live pane has a row: {payload}"));
    assert_eq!(row["role"], json!("solo"));
    assert_eq!(row["live"], json!(true));
    assert_eq!(row["cli"], json!("claude"), "a solo pane is read as its own CLI");
    // The cache-age chip's inputs, resolved by the backend so the frontend
    // keeps no table of its own.
    assert_eq!(row["cache_ttl_minutes"], json!(5), "claude's row sets the TTL");
    assert_eq!(row["cache_ttl_source"], json!("cli"), "no block and no session: the CLI row answered");
    assert!(row["cache_cooling_after_ms"].is_number(), "a known TTL has a cooling point: {row}");
    assert_eq!(row["compact_supported"], json!(true), "claude has a compact command");
    // The prompt-cost block exists for a live row; a pane with no transcript
    // has no price, and says so with null rather than zero.
    let cost = &row["prompt_cost"];
    assert!(cost.is_object(), "a live row carries prompt_cost: {row}");
    assert!(cost["price_model"].is_null(), "no transcript, no model, no price: {cost}");
    assert!(cost["context_tokens"].is_null(), "an unknown context is null, never zero: {cost}");
}

#[test]
fn a_closed_pane_has_no_live_row() {
    let pane = solo_pane(945);
    let (gone, _caller) = add_solo_pane(&pane, 946);
    pane.reg.mark_dead(&gone, Some(0));
    let publisher = ViewPublisher::new();
    publisher.publish_pass_at(&pane.reg, Instant::now());
    let payload = strip_view_payload(&publisher.load(), Instant::now());

    let ids: Vec<&str> = live_rows(&payload, &pane.group).iter().filter_map(|r| r["id"].as_str()).collect();
    assert!(ids.contains(&pane.id.as_str()), "the open pane is listed (the control): {ids:?}");
    assert!(!ids.contains(&gone.as_str()), "the closed pane is not: {ids:?}");
}
