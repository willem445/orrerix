//! omp's adapter (#3983): its unattended flag, and the extension directory that
//! carries one pane's Orrerix MCP server.
//! Design note: `docs/design/omp.md`.
//!
//! Outbound edges (#888): no `tauri`, `PtyManager`, `OrchRegistry` or other
//! `src-tauri` module. IO: none. Sibling files it calls: `clis/mod.rs`.

use super::*;

/// omp's unattended flag. `--yolo` overrides `--approval-mode`; the user's
/// per-tool `deny` and `prompt` rules still apply (`docs/approval-mode.md`).
///
/// **The toggle OFF adds nothing**, as for every CLI here. omp's own default
/// approval mode is also yolo, so an unticked box does not make omp ask. A
/// flag that did would override the `tools.approvalMode` the user chose.
pub const OMP_UNATTENDED_FLAGS: &str = "--yolo";


/// The MCP server name in one omp pane's config, `<brand>-<agent id>`.
///
/// omp merges its MCP sources by server name, and a user or project `.omp`
/// config outranks an extension package. A per-pane name keeps a file that
/// declares a plain `orrerix` server from replacing the pane's entry.
#[doc(hidden)] // pub for integration tests
pub fn omp_server_name(agent: &PathSegment) -> String {
    format!("{MCP_SERVER}-{agent}")
}

/// The directory one omp pane names on `-e`: an extension package that holds
/// `mcp.json` and nothing else. It sits under the group's `configs`, never in
/// `~/.omp` or the repository's `.omp`.
#[doc(hidden)] // pub for integration tests
pub fn omp_extension_dir(configs: &Path, agent: &PathSegment) -> PathBuf {
    configs.join(format!("{agent}-omp"))
}

/// The `mcp.json` of one omp pane's extension directory.
///
/// omp has native MCP and no `--mcp-config` flag. It reads `mcpServers` from
/// `mcp.json` in a directory named on `-e` (`discovery/omp-plugins.ts`), with
/// the `type`/`url`/`headers` shape its own config files take.
///
/// **No `timeout` key, on purpose.** Unset, omp gives a tool call 10 minutes,
/// extended on progress; a set value becomes a hard cap on every tool call with
/// no extension (`mcp/timeout.ts`, `resolveMCPRequestDeadline`). Handshakes and
/// listings are 30 s either way.
#[doc(hidden)] // pub for integration tests
pub fn omp_mcp_config_json(port: u16, token: &str, server_name: &str) -> String {
    let mut servers = serde_json::Map::new();
    servers.insert(
        server_name.to_string(),
        json!({
            "type": "http",
            "url": format!("http://127.0.0.1:{port}/mcp"),
            "headers": agent_token_headers(token),
        }),
    );
    let cfg = json!({ "mcpServers": Value::Object(servers) });
    serde_json::to_string_pretty(&cfg).unwrap()
}
