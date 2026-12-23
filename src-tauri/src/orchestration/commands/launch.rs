//! Launch-time commands: the per-CLI knob tables, `create_orchestration`,
//! `promote_to_orchestrator`, the launcher's workflow list/preview, and
//! pause/resume of a group. Moved from `orchestration/mod.rs` by #3498 P2;
//! see `commands/mod.rs`.

use super::*;

/// The flags the single-pane launcher appends to a `program` command when its
/// "autopilot / allow all" toggle is on (#101). Empty for CLIs with no known
/// unattended surface. Shares `single_pane_autopilot_flags` with the group
/// spawn path so the two can't drift. Stateless (no registry needed).
///
/// With `argv: true` the reply is a JSON array of words
/// ([`single_pane_autopilot_argv`]) instead of one string, for a caller that
/// quotes each word itself — a remote pane's ssh command line (#3951). Absent
/// or `false` is the string reply the local launcher has always read.
#[tauri::command]
pub fn agent_autopilot_flags(program: String, argv: Option<bool>) -> Value {
    if argv == Some(true) {
        json!(single_pane_autopilot_argv(&program))
    } else {
        Value::String(single_pane_autopilot_flags(&program))
    }
}

/// The model knobs (#687) loomux can actually set on `cli`, straight off its
/// [`CliCaps`] row: the `effort`/`context` value sets, and — always — the note
/// that says *why* a set is what it is.
///
/// The launcher's per-role selector reads this so a knob loomux cannot deliver
/// renders **disabled with the vendor's reason** rather than silently doing
/// nothing. That is the whole point of shipping the note alongside the values:
/// a hidden control reads as "loomux forgot", while a disabled one that says
/// "copilot reads effortLevel from ~/.copilot/settings.json" states the fact.
///
/// Stateless (no registry), and deliberately not a second copy of the vendor
/// facts — it reports [`CLI_CAPS`] verbatim, so the launcher, the workflow
/// parser and the spawn path can never disagree about what a CLI supports.
#[tauri::command]
pub fn agent_cli_knobs(cli: String) -> Value {
    cli_knobs_json(&cli)
}

/// The pure body of [`agent_cli_knobs`], so the wire shape is assertable
/// without a tauri runtime. An unknown CLI is `known: false` with both sets
/// empty — the launcher renders every knob disabled, which is the honest
/// answer for a CLI loomux has never evaluated.
pub fn cli_knobs_json(cli: &str) -> Value {
    let caps = cli_caps(cli);
    json!({
        "cli": cli,
        "known": caps.is_some(),
        "effort": {
            "values": caps.map(|c| c.effort_levels).unwrap_or(&[]),
            "note": caps.map(|c| c.effort_note).unwrap_or(""),
        },
        "context": {
            "values": caps.map(|c| c.context_variants).unwrap_or(&[]),
            "note": caps.map(|c| c.context_note).unwrap_or(""),
        },
    })
}

