//! MCP dispatch: protocol, role filtering and cross-group access.
//!
//! One module of the `orchestration` integration-test target (`main.rs`),
//! split out of the former single-file `tests/orchestration.rs` by #3498 P1
//! as a pure move. Layout rules: docs/design/module-layout.md.

use super::*;

// ---------- MCP dispatch: protocol, role filtering, cross-group access ----------

pub(crate) fn setup_mcp() -> (OrchRegistry, tempfile::TempDir, Caller, Caller) {
    let (reg, dir) = test_registry();
    let g = reg.create_group("C:/tmp/repo", rails()).unwrap();
    let orch = reg.spawn_agent(&g.id, Role::Orchestrator, "orch", "", false, None).unwrap();
    let worker = reg.spawn_agent(&g.id, Role::Worker, "w", "task", false, None).unwrap();
    let co = reg.resolve_token(&orch.token).unwrap();
    let cw = reg.resolve_token(&worker.token).unwrap();
    (reg, dir, co, cw)
}

#[test]
fn initialize_echoes_protocol_version() {
    let (reg, _d, co, _cw) = setup_mcp();
    let r = dispatch(&reg, &co, "initialize", &json!({ "protocolVersion": "2025-03-26" })).unwrap();
    assert_eq!(r["protocolVersion"], "2025-03-26");
    assert!(r["capabilities"]["tools"].is_object());
}

