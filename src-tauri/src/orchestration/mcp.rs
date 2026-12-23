//! Minimal MCP server (Streamable HTTP transport, JSON responses) for a
//! standalone pane's Orrerix tools.
//!
//! Hand-rolled JSON-RPC-over-POST instead of an SDK: every tool here is a
//! quick request/response (no server->client streaming), so the whole
//! protocol surface is `initialize`, `ping`, `tools/list`, and `tools/call`.
//! Identity comes from the agent token header (`brand::AGENT_TOKEN_HEADER`,
//! and every legacy spelling beside it) written into the pane's MCP config;
//! the token maps to (group, agent, role) and every tool is scoped to the
//! caller's group. Panes without a token can't reach this server's state at
//! all, and group A can never see group B.
//!
//! The only tokens minted are a standalone pane's (`Role::Solo`), so the
//! surface is `solotools`: the channel pair, the repository's task board,
//! its decision inbox and needs-you list, and the to-do tools.

use super::brand;
use super::{Caller, GroupId, OrchRegistry, Role, SOLO_GROUP};

// A standalone pane with Orrerix tools: its listing, its dispatch gate and the
// solo wording of the tool descriptions (#3968).
mod solotools;
// The board, inbox and to-do tool definitions (#3968).
mod boardtools;
// #1609: the thread-local read budget and the typed `Busy` a timed
// acquisition answers with. See `docs/design/lock-liveness.md`.
use loomux_engine::budget;
use loomux_engine::lockwatch::{Busy, BUSY_RETRY_AFTER_MS};
// #3263 S2/S5: the To-Do model, caps and ops the seven `todo_*` tools parse into.
use loomux_engine::todo;
use serde_json::{json, Value};
use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;

const MAX_BODY: usize = 1024 * 1024;

/// Bind on an ephemeral localhost port, record it in the registry, and serve
/// forever (one thread per request; tool calls that wait on pane binds can
/// block their thread without stalling other agents).
pub fn serve(reg: Arc<OrchRegistry>) {
    let server = match tiny_http::Server::http("127.0.0.1:0") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("orrerix: MCP server failed to bind: {e}");
            return;
        }
    };
    let port = server.server_addr().to_ip().map(|a| a.port()).unwrap_or(0);
    reg.set_port(port);
    loop {
        let req = match server.recv() {
            Ok(r) => r,
            Err(_) => break,
        };
        let reg = reg.clone();
        std::thread::spawn(move || handle(reg, req));
    }
}

fn respond(req: tiny_http::Request, code: u16, body: String) {
    let ct = tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..])
        .expect("static header");
    let _ = req.respond(tiny_http::Response::from_string(body).with_status_code(code).with_header(ct));
}

fn rpc_error(id: &Value, code: i64, message: &str) -> String {
    let mut err = json!({ "code": code, "message": message });
    // The `data` block is part of what `MCP_BUSY_CODE` MEANS, so it is
    // attached here rather than by each producer (#1609 review round 2, B2).
    // `tools/list`'s bound answers a `Busy` as an ordinary
    // `Err((code, message))` out of `dispatch`, which rendered a busy error
    // with no `data` at all — a second shape for one code, while
    // `docs/design/lock-liveness.md` §3 and `e2e/liveness.ts`'s
    // `jsonRpcErrorData` both specify exactly one. A client that follows the
    // documented contract (branch on `data.retryable`, back off by
    // `data.retry_after_ms`) got `null` and had to string-match the message.
    //
    // Attaching it at the one place every error envelope is rendered makes
    // the code and its data inseparable: a future producer of this code
    // cannot forget the half a machine reads.
    if code == MCP_BUSY_CODE {
        if let Some(o) = err.as_object_mut() {
            o.insert(
                "data".into(),
                json!({ "retryable": true, "retry_after_ms": BUSY_RETRY_AFTER_MS }),
            );
        }
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": err }).to_string()
}

/// JSON-RPC error code for "the registry is busy, this is retryable".
///
/// In the implementation-defined `-32000..=-32099` server range, one below
/// `-32000` which this server already uses for an auth refusal — a refusal is
/// permanent for that token and a busy is not, so they must never be one code.
pub const MCP_BUSY_CODE: i64 = -32001;

/// The busy error envelope: protocol-level, because token resolution runs
/// BEFORE the caller is known and there is no tool result to attach it to.
fn rpc_busy(id: &Value, busy: &Busy) -> String {
    // Delegates so there is ONE renderer for this code. `retry_after_ms` is a
    // flat constant (see `BUSY_RETRY_AFTER_MS`), so nothing per-`Busy` is lost
    // by rendering it centrally — and if it ever stops being flat, this is the
    // one call that has to start passing it through.
    rpc_error(id, MCP_BUSY_CODE, &format!("loomux busy: {busy}; retry"))
}

/// The busy text a READ tool answers with.
///
/// A tool RESULT (`isError: true`), not a protocol error — MCP separates the
/// two, and a busy read is an execution failure rather than a malformed
/// request. The result shape is also the one that reaches the model's context
/// as something it can act on.
///
/// "Nothing was executed" is true by construction, not by hope: a read tool
/// that ran out of budget unwound out of `call_tool` at a lock acquisition,
/// holding nothing and having written nothing (`lock-liveness.md` §4).
fn busy_tool_text(busy: &Busy) -> String {
    format!(
        "loomux busy: {busy}. Nothing was executed; retry in ~{} s.",
        busy.retry_after_ms().div_ceil(1000)
    )
}

/// Whether a tool only READS registry state, or may mutate it.
///
/// The distinction exists for exactly one reason: a read may be abandoned
/// partway through **by a budget timeout** and a mutation may not. A read tool
/// runs under [`budget::MCP_READ_BUDGET`] and unwinds on expiry; a mutating
/// tool is left to run under a [`budget::MutationScope`], and it is the
/// HANDLER's wait that is bounded instead.
///
/// That is a statement about the BUDGET, not a completion guarantee: a
/// re-entrant `lock_safe` panics a mutate helper thread rather than parking it
/// (#1702), so a mutation can end without a result — see [`worker_died_text`],
/// which is what its caller is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Read,
    Mutate,
}

/// Every tool name this surface lists for a standalone pane that has a board.
#[doc(hidden)]
pub fn all_listed_tool_names() -> Vec<String> {
    solotools::tool_defs()
        .into_iter()
        .filter_map(|d| d.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// The names [`tool_kind`] classifies as [`ToolKind::Read`].
///
/// Returned as data rather than re-typed in a test, so the test cannot drift
/// from the table it is checking.
#[doc(hidden)]
pub const READ_TOOLS: &[&str] = &[
    "list_tasks",
    "get_task",
    "list_questions",
    "list_needs_you",
    "channel_status",
    // `todo_list` and `todo_get` both reach `todo_snapshot`, which is
    // `load_store` plus a filter and takes no lock at all. The four writers are
    // deliberately absent and fall through to `Mutate`.
    "todo_list",
    "todo_get",
];

/// Classify one tool.
///
/// **Fail-closed, and that is the whole design.** The default arm is `Mutate`,
/// so a tool added without a line here is treated as mutating: it is left to
/// run, and no budget timeout unwinds it. The failure mode of a wrong
/// classification is asymmetric: a mutation wrongly called a read can be
/// abandoned halfway between two maps, while a read wrongly called a mutation
/// merely waits longer than it needed to.
pub fn tool_kind(name: &str) -> ToolKind {
    if READ_TOOLS.contains(&name) {
        ToolKind::Read
    } else {
        ToolKind::Mutate
    }
}

/// A read tool a caller can use to check whether a slow mutation landed.
///
/// Named per tool rather than guessed, because the sentence it goes into is an
/// instruction an agent will follow. `None` where there is no honest answer.
fn verify_with(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "upsert_task" | "remove_task" => "list_tasks",
        "ask_human" | "withdraw_question" => "list_questions",
        "request_attention" | "withdraw_attention" => "list_needs_you",
        "todo_add" | "todo_update" | "todo_complete" | "todo_delete" | "todo_restore" => {
            "todo_list"
        }
        _ => return None,
    })
}

/// What the longest-held tracked lock is right now, rendered for a human.
///
/// Phase 0's instrument, read from the one place a caller is about to be told
/// "this is taking a while": saying WHICH lock and WHO has it is the difference
/// between a diagnosis and a shrug, and it costs a non-blocking sample.
fn slowest_hold() -> Option<String> {
    let now = loomux_engine::lockwatch::mono_ms();
    let mut held = loomux_engine::lockwatch::held_locks(now);
    held.sort_by_key(|s| std::cmp::Reverse(s.held_ms));
    held.first().map(|s| {
        format!(
            "waiting on `{}`, held {:.0} s by {}:{}",
            s.name,
            s.held_ms as f64 / 1000.0,
            s.site_file,
            s.site_line
        )
    })
}

/// The result a MUTATING tool's caller gets when the handler's wait expires.
///
/// **Deliberately not an unwind, and this is the load-bearing decision of the
/// whole phase.** A mutating tool that has taken locks may already have
/// mutated, so it is left running on its own thread and runs AT MOST ONCE. The
/// alternative — a deadline around the body with the late result discarded —
/// produces DOUBLE execution the moment the agent retries a non-idempotent
/// tool, which for `spawn_agent` is the worst outcome available.
///
/// **At most once, not exactly once** (#1702). The two halves of that
/// guarantee have different strengths and this doc used to state the weaker
/// one as though it were the stronger. Nothing can make the tool run TWICE —
/// that is what the deadline-on-the-wait buys and it is untouched. But a tool
/// can now fail to complete at all: a re-entrant `lock_safe` panics this
/// helper thread rather than parking it, which is the improvement, and
/// [`worker_died_text`] is the answer that improvement owes its caller. A
/// completion guarantee this function's own sibling contradicts is worth
/// less than the narrower one that is true.
///
/// So the caller is told the truth and told what not to do with it.
fn still_executing_text(tool: &str) -> String {
    let waiting = slowest_hold().map(|w| format!(" ({w})")).unwrap_or_default();
    let verify = match verify_with(tool) {
        Some(read_tool) => format!(" — verify with `{read_tool}` first"),
        None => " — verify before re-issuing".to_string(),
    };
    format!(
        "`{tool}` is still executing after {} s{waiting}. It is still running — do NOT re-issue \
         it: a second call would run it twice{verify}.",
        budget::mutate_deadline().as_secs()
    )
}

/// The result a MUTATING tool's caller gets when the helper thread DIED —
/// ended without sending, which the channel reports as `Disconnected` (#1702).
///
/// Before this, both `recv_timeout` errors got [`still_executing_text`]: a
/// caller whose tool had already panicked was made to wait the full
/// [`budget::MCP_MUTATE_DEADLINE`] and then told the work would complete — the
/// wording that message carried before #1702 retracted it — of which every
/// clause was false. #1702 makes that reachable rather than
/// theoretical — a re-entrant `lock_safe` on a mutate helper thread now panics
/// instead of parking, which is the improvement, and this is the answer that
/// improvement owes its caller.
///
/// **It says "may have", not "did not".** The thread panicked at an unknown
/// point, so a partial write is exactly what cannot be ruled out — the one
/// thing a `loomux busy:` answer CAN say ("nothing was executed") is the thing
/// this must not. So it names the read tool instead and lets the agent look.
fn worker_died_text(tool: &str) -> String {
    let verify = match verify_with(tool) {
        Some(read_tool) => format!(" — verify with `{read_tool}` before re-issuing"),
        None => " — verify before re-issuing".to_string(),
    };
    format!(
        "internal error: `{tool}` ended without a result — the thread running it panicked, and \
         the crash log under the orrerix data directory names where. The tool may have \
         partially executed{verify}."
    )
}

fn handle(reg: Arc<OrchRegistry>, mut req: tiny_http::Request) {
    if !req.url().starts_with("/mcp") {
        respond(req, 404, json!({ "error": "not found" }).to_string());
        return;
    }
    if req.method() != &tiny_http::Method::Post {
        // Streamable HTTP allows GET for server-initiated streams; we have none.
        respond(req, 405, json!({ "error": "POST only" }).to_string());
        return;
    }

    let token = req
        .headers()
        .iter()
        .find(|h| is_agent_token_header(&h.field.to_string()))
        .map(|h| h.value.as_str().to_string());

    let mut body = String::new();
    if req.as_reader().take(MAX_BODY as u64 + 1).read_to_string(&mut body).is_err()
        || body.len() > MAX_BODY
    {
        respond(req, 400, json!({ "error": "bad body" }).to_string());
        return;
    }
    let msg: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(_) => {
            respond(req, 400, rpc_error(&Value::Null, -32700, "parse error"));
            return;
        }
    };

    // Auth, dispatch and both #1609 busy shapes live in `respond_to`, which
    // `handle_for_test` also calls — one definition of the order, rather than
    // an HTTP copy and a test copy that drift apart.
    match respond_to(&reg, &msg, token.as_deref()) {
        // A notification (no id) needs no body.
        None => respond(req, 202, String::new()),
        Some(reply) => respond(req, 200, reply),
    }
}

/// [`dispatch`], plus the two things that need the request's own `Arc` and so
/// cannot live inside the pure seam: the mutating-tool deadline, and the helper
/// thread that outlives it.
///
/// Every other method goes straight through, because its bound is already
/// inside `dispatch`: a read tool's `MCP_READ_BUDGET` frame, and — since
/// review B4 — `tools/list`'s own. `initialize` and `ping` take no lock at
/// all; that claim used to cover `tools/list` too and was wrong, because
/// `lock_menu` and `manager_block` both reach `groups` (and `lock_menu` can
/// reach `locks`).
///
/// **Why the deadline is here rather than in `dispatch`.** `dispatch` is the
/// HTTP-free seam the integration suite drives directly, by `&OrchRegistry`
/// reference; a helper thread needs an owned `Arc`, and `OrchRegistry::arc()`
/// is `None` for the bare registries most tests build. Threading the deadline
/// through `dispatch` would therefore have made it silently absent in exactly
/// the harness that is supposed to prove it. It is also honestly a TRANSPORT
/// property: what it bounds is how long one HTTP request thread waits, not how
/// long the work takes. The plan's L2b row named `dispatch`; it is driven
/// through [`handle_for_test`] instead, which is the seam the plan's own L2a
/// row introduces.
pub fn dispatch_bounded(
    reg: &Arc<OrchRegistry>,
    caller: &Caller,
    method: &str,
    params: &Value,
) -> Result<Value, (i64, String)> {
    let tool = match method {
        "tools/call" => params.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
        _ => return dispatch(reg, caller, method, params),
    };
    if tool_kind(&tool) != ToolKind::Mutate {
        return dispatch(reg, caller, method, params);
    }

    let (tx, rx) = std::sync::mpsc::channel();
    let (r, c, m, p, t) =
        (reg.clone(), caller.clone(), method.to_string(), params.clone(), tool.clone());
    std::thread::spawn(move || {
        let out = dispatch(&r, &c, &m, &p);
        // `send` fails only when the handler has already answered "still
        // executing" and dropped the receiver. The work still COMPLETED, and
        // this is where that fact reaches the audit log — a late completion
        // nobody can see is indistinguishable from one that never happened,
        // which is the state an operator would have to guess about after
        // reading the caller's "it is still running".
        //
        // Two things this is NOT, stated because the obvious reading of the
        // sentence above is wrong in both directions (#1609 review N8):
        //
        //  - it is not the ONLY record. `dispatch` writes its own `tool-result`
        //    line from inside this thread, before we get here; the `late: true`
        //    line is a SECOND one, and a reader reconciling the log will see
        //    both for one call.
        //  - it is not guaranteed. In the race where `send` wins as
        //    `recv_timeout` expires, the handler has already answered "still
        //    executing" while the value went through — so the caller is told
        //    to verify and no `late` line is written. Exactly-once is
        //    unaffected either way: the tool ran once, and `dispatch`'s own
        //    line records it.
        if let Err(std::sync::mpsc::SendError(late)) = tx.send(out) {
            let (ok, text) = match &late {
                Ok(v) => (true, v.to_string()),
                Err((_, m)) => (false, m.clone()),
            };
            r.audit(
                &c.group,
                &c.agent_id,
                "tool-result",
                json!({
                    "tool": t,
                    "ok": ok,
                    "late": true,
                    "text": text.chars().take(500).collect::<String>(),
                }),
            );
        }
    });

    await_mutate_result(&rx, &tool, budget::mutate_deadline(), &caller.group, &caller.agent_id)
}

/// Wait for one mutating tool's helper thread, and answer whichever of the
/// three things happened.
///
/// Split out of [`dispatch_bounded`] so the DECISION has a surface a test can
/// call (#1702). The thread and the `Arc` above it need a live registry;
/// "which answer does a died helper get" needs neither, and welding it into the
/// spawn seam is what left the `Disconnected` arm untested and wrong.
///
/// 1. `Ok` — the tool finished inside the deadline. Its own result, untouched.
/// 2. `Timeout` — it is still running. [`still_executing_text`]: it WILL
///    complete, do not re-issue.
/// 3. `Disconnected` — the sender was dropped without a send, so the thread
///    ended without producing a result: it panicked. [`worker_died_text`],
///    **immediately** rather than after the remaining deadline. Waiting out a
///    30 s deadline for an answer that has already failed to arrive is a
///    guaranteed-wasted 30 s of an agent's turn, and the sentence at the end of
///    it would be false in every clause.
#[doc(hidden)]
pub fn await_mutate_result(
    rx: &std::sync::mpsc::Receiver<Result<Value, (i64, String)>>,
    tool: &str,
    deadline: std::time::Duration,
    group: &GroupId,
    agent_id: &str,
) -> Result<Value, (i64, String)> {
    let (text, event) = match rx.recv_timeout(deadline) {
        Ok(out) => return out,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            (still_executing_text(tool), "mcp-mutate-slow")
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            (worker_died_text(tool), "mcp-mutate-died")
        }
    };
    crate::obs::breadcrumb(event, &format!("group={group} agent={agent_id} tool={tool}"));
    Ok(json!({
        "content": [json!({ "type": "text", "text": text })],
        "isError": true,
    }))
}

/// Resolve a request's token under [`budget::MCP_AUTH_BUDGET`].
///
/// Three outcomes, and they are three different facts a caller must be able to
/// tell apart: resolved, refused (this token is not one we manage — permanent),
/// and busy (we could not look — retryable). Before #1609 the third silently
/// became "no answer at all", which is the measured hole.
fn resolve_caller_bounded(
    reg: &OrchRegistry,
    token: Option<&str>,
    method: &str,
    id: &Value,
) -> Result<Caller, String> {
    match budget::read_budget(budget::MCP_AUTH_BUDGET, || {
        token.and_then(|t| reg.resolve_token(t))
    }) {
        Ok(Some(c)) => Ok(c),
        Ok(None) => {
            // Breadcrumb the rejection (method + whether a token was present),
            // never the token value or body.
            crate::obs::breadcrumb(
                "mcp-auth-fail",
                &format!("method={method} token_present={}", token.is_some()),
            );
            Err(rpc_error(
                id,
                -32000,
                &format!(
                    "unknown or missing {} token — this MCP server only serves agents it manages",
                    brand::AGENT_TOKEN_HEADER
                ),
            ))
        }
        Err(busy) => {
            crate::obs::breadcrumb("mcp-busy-auth", &format!("method={method} {}", busy.detail()));
            Err(rpc_busy(id, &busy))
        }
    }
}

/// [`handle`] with the HTTP stripped off: takes a parsed request, returns the
/// parsed response envelope (or `None` for a notification, which is acked with
/// no body).
///
/// The seam the plan's L2a/L2b rows drive. It exists because the two shapes
/// this phase adds — the `-32001` busy envelope and the still-executing tool
/// result — are produced OUTSIDE `dispatch`, so a test that drives `dispatch`
/// cannot see either of them. `handle` is this function plus `tiny_http`, so
/// there is one definition of the auth-and-dispatch order rather than two that
/// can drift.
#[doc(hidden)]
pub fn handle_for_test(reg: &Arc<OrchRegistry>, msg: &Value, token: Option<&str>) -> Option<Value> {
    let reply = respond_to(reg, msg, token)?;
    Some(serde_json::from_str(&reply).unwrap_or(Value::Null))
}

/// The whole of a request's handling, minus the transport: auth under a budget,
/// then dispatch with the mutating-tool deadline. Returns the response body as
/// a JSON string, or `None` for a notification (which is acked with no body).
fn respond_to(reg: &Arc<OrchRegistry>, msg: &Value, token: Option<&str>) -> Option<String> {
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("").to_string();

    // Notifications (no id) need no body — ack and move on.
    msg.get("id")?;

    let caller = match resolve_caller_bounded(reg, token, &method, &id) {
        Ok(c) => c,
        Err(refusal) => return Some(refusal),
    };

    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    Some(match dispatch_bounded(reg, &caller, &method, &params) {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
        Err((code, m)) => rpc_error(&id, code, &m),
    })
}

/// Protocol dispatch, separated from HTTP so tests can drive it directly.
/// Is `name` one of the agent-token header spellings this server accepts?
///
/// Case-insensitive because HTTP field names are, and because the `equiv` this
/// replaced was — a caller's CLI writes the header from a generated config and
/// nothing guarantees its casing round-trips through every proxy in between.
///
/// **Every accepted spelling, and that is not a convenience.** An agent's MCP
/// config is written once, at group create, and lives in that group's dir. A
/// group created before #1153 phase 3 presents the pre-rename header on every
/// call it will ever make, so a server reading only the current name would
/// fail every tool call in every live group the moment the app updated
/// underneath it — silently, as an auth failure rather than an upgrade error.
pub fn is_agent_token_header(name: &str) -> bool {
    brand::AGENT_TOKEN_HEADERS.iter().any(|n| name.eq_ignore_ascii_case(n))
}

pub fn dispatch(
    reg: &OrchRegistry,
    caller: &Caller,
    method: &str,
    params: &Value,
) -> Result<Value, (i64, String)> {
    match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2024-11-05");
            Ok(json!({
                "protocolVersion": requested,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": {
                    "name": format!("{}-orchestration", brand::MCP_SERVER),
                    "version": env!("CARGO_PKG_VERSION"),
                },
            }))
        }
        "ping" => Ok(json!({})),
        // Bounded (#1609 review B4): the one method every agent CLI issues at session
        // start and on every reconnect. A pure read, so the frame can unwind safely and
        // the busy answer is the protocol-level one: the caller has no tool result to
        // attach it to.
        "tools/list" => budget::read_budget(budget::MCP_READ_BUDGET, || {
            // Only a standalone pane is minted a token, so any other role here is a
            // forged or stale caller: it is listed nothing.
            let listing = if caller.role == Role::Solo {
                solotools::scope(solotools::tool_defs(), caller.group.as_str() != SOLO_GROUP)
            } else {
                Vec::new()
            };
            json!({ "tools": listing })
        })
        .map_err(|busy| (MCP_BUSY_CODE, format!("loomux busy: {busy}; retry"))),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));

            // The pre-call bookkeeping, INSIDE the budget for a read tool
            // (#1609). It was outside it until L2a caught that: `note_agent_ack`
            // takes `agents`, so a wedged `agents` parked every tool call HERE,
            // in front of a budget that only ever covered `call_tool`. A bound
            // that does not span the whole waited path is not a bound.
            //
            // Losing either on a busy read is the right trade: the ack is an
            // activity clock, and a `tool-call` audit line for a call that
            // provably did not execute is worth less than an answer. The
            // `lock-busy` breadcrumb records the incident regardless.
            let bookkeep = || {
                reg.audit(&caller.group, &caller.agent_id, "tool-call",
                    json!({ "tool": name, "args": args }));
                reg.note_agent_ack(&caller.agent_id);
            };
            // #1609. A READ tool runs under `MCP_READ_BUDGET` and may be
            // abandoned at a lock acquisition; the `Busy` becomes an
            // `isError` RESULT, which is the shape that reaches the model
            // as something it can retry. A MUTATING tool is left to RUN
            // inside a `MutationScope`, so no enclosing budget can ever
            // unwind it halfway between two maps — its bound is the
            // handler's WAIT instead (`dispatch_bounded`). Not a completion
            // guarantee: a panic on this thread still ends it early, and
            // `worker_died_text` is what the caller is told (#1702).
            let out = match tool_kind(name) {
                ToolKind::Read => {
                    match budget::read_budget(budget::MCP_READ_BUDGET, || {
                        bookkeep();
                        call_tool(reg, caller, name, &args)
                    }) {
                        Ok(r) => r,
                        Err(busy) => Err(busy_tool_text(&busy)),
                    }
                }
                ToolKind::Mutate => {
                    bookkeep();
                    let _scope = budget::MutationScope::enter();
                    call_tool(reg, caller, name, &args)
                }
            };
            let (text, is_error) = match out {
                Ok(t) => (t, false),
                Err(t) => (t, true),
            };
            if is_error {
                // Failure only, and only the tool name + caller — no args/output.
                crate::obs::breadcrumb(
                    "mcp-tool-fail",
                    &format!("group={} agent={} tool={name}", caller.group, caller.agent_id),
                );
            }
            reg.audit(&caller.group, &caller.agent_id, "tool-result", json!({
                "tool": name, "ok": !is_error,
                "text": text.chars().take(500).collect::<String>(),
            }));
            let content = vec![json!({ "type": "text", "text": text })];
            Ok(json!({ "content": content, "isError": is_error }))
        }
        _ => Err((-32601, format!("method not found: {method}"))),
    }
}

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": props, "required": required },
    })
}

/// `channel_send`/`channel_status` tool defs, shared by the standard tier
/// (below) and `Role::Solo`'s standalone two-tool surface — one definition,
/// so the two listings can never drift apart.
fn channel_tool_defs() -> [Value; 2] {
    [
        tool("channel_send",
            "Send a message to everyone you're currently connected to in your cross-workspace channel (a human connects panes together; you cannot). It is typed as a visible prompt into each peer's pane, prefixed with your identity so they know it's from you. Directional: the channel's SENDER may call this any time and it broadcasts to every receiver; a RECEIVER may call this only after the sender has messaged it (a one-time reply credit) and it goes to the sender ONLY, never another receiver. Errors if you aren't connected to anyone, or (as a receiver) haven't been messaged yet — check with channel_status().",
            json!({ "text": { "type": "string", "description": "The message to send. Sanitized before delivery: control characters are stripped and you cannot forge an [orrerix] system notice." } }),
            &["text"]),
        tool("channel_status",
            "Check whether you're connected to a cross-workspace channel: the sender's agent id, who else is in it (agent id, role, name, repo, direction, whether each can currently talk back), and whether YOU can currently channel_send (always true if you're the sender; true for a receiver only while it holds the reply credit). Read-only.",
            json!({}), &[]),
    ]
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// A string-array argument (#582: `deps`/`related`). Absent or null is `None`
/// — "leave this field untouched" — and an empty array is `Some(vec![])`, the
/// explicit "clear it". Anything that isn't an array of strings is an ERROR,
/// not a silent skip: a caller that passed `"t-3"` (or `[3]`) meant to set a
/// link, and quietly leaving the old array in place would tell it the write
/// succeeded while the board disagreed.
fn arg_str_array(args: &Value, key: &str) -> Result<Option<Vec<String>>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("{key} must be an array of task-id strings"))
            })
            .collect::<Result<Vec<String>, String>>()
            .map(Some),
        Some(_) => Err(format!("{key} must be an array of task-id strings")),
    }
}

/// A string argument that must actually BE a string when present (#324,
/// applying #582's rule above to `session_digest`'s three identifiers).
/// Absent or null is `None`; a present-but-wrong-typed value is an error, not
/// a silent `None`.
///
/// `arg_str` cannot make that distinction — it returns `None` for both — and
/// for an identifier argument the two mean opposite things. `session_digest`'s
/// own description invites `"PR number, #n, or URL"`, so `{"pr": 646}` is the
/// natural thing for a caller to send; through `arg_str` that reads as *no
/// identifier at all* and comes back "exactly one of task, agent, or pr is
/// required" — a message that contradicts what the caller plainly did, and
/// sends it looking for a bug in its own call shape rather than its arg type.
fn arg_str_strict<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

/// A boolean argument (#582: `claim`). Absent or null is `false`; a non-bool
/// is an error rather than a defaulted `false`, so `"claim": "true"` can never
/// read as "no claim requested" and hand the same task out twice.
fn arg_bool(args: &Value, key: &str) -> Result<bool, String> {
    Ok(arg_bool_opt(args, key)?.unwrap_or(false))
}

/// [`arg_bool`] for a flag whose default is not `false` (#1091:
/// `allow_free_text`). Absent or null is `None` — "the caller said nothing" —
/// which is a different fact from `Some(false)` when the default is `true`,
/// and the only one of the two that may be silently defaulted. The
/// wrong-type refusal is the same, byte for byte, by delegating below.
fn arg_bool_opt(args: &Value, key: &str) -> Result<Option<bool>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("{key} must be true or false")),
    }
}

/// `ask_human`'s `options` (#1091): each item is a bare string, or an object
/// `{label, description?}`. Absent or null is `None`, like every other
/// optional array here.
///
/// Hand-parsed rather than handed to serde's untagged deserializer because an
/// untagged enum that matches nothing reports only "data did not match any
/// variant", which tells an orchestrator neither which item was wrong nor what
/// the shapes are. Every refusal below names the shape it wanted; bounds and
/// emptiness are `validate_ask`'s, not repeated here.
fn arg_option_specs(args: &Value, key: &str) -> Result<Option<Vec<super::humanq::OptionSpec>>, String> {
    const SHAPE: &str = "must be an array of answer-option strings, or objects \
                         {\"label\": \"…\", \"description\": \"…\"}";
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(s) => Ok(super::humanq::OptionSpec::Plain(s.clone())),
                Value::Object(map) => {
                    let label = map
                        .get("label")
                        .and_then(Value::as_str)
                        .ok_or_else(|| format!("each {key} object needs a string \"label\""))?
                        .to_string();
                    let description = match map.get("description") {
                        None | Some(Value::Null) => String::new(),
                        Some(Value::String(d)) => d.clone(),
                        Some(_) => {
                            return Err(format!("an {key} \"description\" must be a string"))
                        }
                    };
                    Ok(super::humanq::OptionSpec::Detailed { label, description })
                }
                _ => Err(format!("{key} {SHAPE}")),
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Some),
        Some(_) => Err(format!("{key} {SHAPE}")),
    }
}

/// `upsert_task`'s `sprint` (#1272) — a strict whole-number argument.
///
/// Absent or null is `None` ("leave it untouched"), matching every other
/// optional field on this patch. `Value::as_u64` is what makes the refusals
/// fall out: a negative, a fraction and a JSON string all fail it, so `-1`,
/// `1.5` and `"3"` are refused rather than silently coerced or dropped.
///
/// Strictness is the same call `parent`/`kind` made: this argument is new and
/// has no live callers, so refusing a malformed value costs nothing and breaks
/// nothing — while a silently-dropped sprint would tell the orchestrator its
/// batching landed when the board never recorded it.
///
/// ZERO is deliberately accepted here and means CLEAR; the registry applies
/// that. It is not this parser's job to know that, but it IS this parser's job
/// not to reject it.
fn arg_sprint(args: &Value, key: &str) -> Result<Option<u32>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_u64() {
            Some(n) if n <= u32::MAX as u64 => Ok(Some(n as u32)),
            _ => Err(format!(
                "{key} must be a whole number >= 1 (or 0 to clear it), got: {v}"
            )),
        },
    }
}

/// `upsert_task`'s `links` (#1273) — an array of `{type, target, label?}`.
///
/// Hand-parsed for the same reason `arg_option_specs` is: serde's untagged
/// deserializer reports only "data did not match any variant", which tells an
/// orchestrator neither which entry was wrong nor what the shape should have
/// been. Every refusal below names the shape it wanted.
///
/// Absent or null is `None` (untouched); an empty array is `Some(vec![])`, the
/// explicit clear — the #582 array convention, unchanged. VALUE validation
/// (the closed type vocabulary, the length caps, the board-task misuse guard)
/// is the registry's, not repeated here: this parser's whole job is JSON shape.
fn arg_task_links(args: &Value, key: &str) -> Result<Option<Vec<super::TaskLink>>, String> {
    const SHAPE: &str = "must be an array of objects {\"type\": \"requirement|spec|design-note|test-case|doc|link\", \"target\": \"…\", \"label\": \"…\"}";
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Object(map) => {
                    let link_type = map
                        .get("type")
                        .and_then(Value::as_str)
                        .ok_or_else(|| format!("each {key} entry needs a string \"type\""))?
                        .to_string();
                    let target = map
                        .get("target")
                        .and_then(Value::as_str)
                        .ok_or_else(|| format!("each {key} entry needs a string \"target\""))?
                        .to_string();
                    let label = match map.get("label") {
                        None | Some(Value::Null) => None,
                        Some(Value::String(l)) => Some(l.clone()),
                        Some(_) => return Err(format!("a {key} \"label\" must be a string")),
                    };
                    Ok(super::TaskLink { link_type, target, label })
                }
                _ => Err(format!("{key} {SHAPE}")),
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Some),
        Some(_) => Err(format!("{key} {SHAPE}")),
    }
}

/// A whole-number argument (`due_ms`, `remind_ms`, `my_day`, `if_rev`).
///
/// Absent or null is `None`. `Value::as_u64` is what makes the refusals fall
/// out, on `arg_sprint`'s precedent: a negative, a fraction and a JSON string
/// all fail it, so `-1`, `1.5` and `"3"` are refused rather than coerced or
/// silently dropped. Strict because a dropped `if_rev` is the whole
/// concurrency guard going quiet — the caller would be told its guarded write
/// landed while nothing guarded it.
fn arg_u64(args: &Value, key: &str) -> Result<Option<u64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("{key} must be a whole number >= 0, got: {v}")),
    }
}

/// [`arg_u64`] for a field a caller may explicitly CLEAR.
///
/// Three states, and the nesting is what keeps them apart: `None` = the caller
/// said nothing, leave it alone; `Some(None)` = an explicit `null`, clear it;
/// `Some(Some(n))` = set it. Collapsing the first two — which a plain
/// `arg_u64` does — would make "remove this due date" unexpressible, and the
/// engine's `TodoUpdate` already carries the nested shape for exactly this.
fn arg_nullable_u64(args: &Value, key: &str) -> Result<Option<Option<u64>>, String> {
    match args.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(v) => v
            .as_u64()
            .map(|n| Some(Some(n)))
            .ok_or_else(|| format!("{key} must be a whole number >= 0, or null to clear it")),
    }
}

/// `color` (#3335): absent = leave alone, `null` = clear, a string = set —
/// [`arg_nullable_u64`]'s three states, for a string. The vocabulary is the
/// engine's (`todo::COLORS`, checked in `check_color`) and is deliberately not
/// repeated here, for `arg_priority`'s reason: two copies of one bound drift.
fn arg_nullable_str(args: &Value, key: &str) -> Result<Option<Option<String>>, String> {
    match args.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(s)) => Ok(Some(Some(s.clone()))),
        Some(_) => Err(format!("{key} must be a string, or null to clear it")),
    }
}

/// `priority`, 0..=[`todo::PRIORITY_MAX`].
///
/// The RANGE is checked by the engine (`check_priority`), not here, and is
/// deliberately not repeated: two copies of one bound is two chances to
/// drift, and the engine's is the one that also guards the pane's writes.
/// What this does is the JSON shape plus the `u8` narrowing, so `300` and
/// `"2"` are refused where they are written rather than truncated into a
/// legal-looking value on the way in.
fn arg_priority(args: &Value, key: &str) -> Result<Option<u8>, String> {
    match arg_u64(args, key)? {
        None => Ok(None),
        Some(n) if n <= u8::MAX as u64 => Ok(Some(n as u8)),
        Some(n) => Err(format!(
            "{key} must be 0..={}, got: {n}",
            todo::PRIORITY_MAX
        )),
    }
}

/// A string-array argument, refusing in the CALLER's vocabulary.
///
/// [`arg_str_array`] exists and does the same parse, but its refusal says
/// "an array of task-id strings" — true for `deps`/`related`, and a wrong and
/// confusing thing to tell someone who mistyped `tags`. Same shape, own
/// wording; the empty-array-clears convention (#582) is unchanged.
fn arg_str_array_named(args: &Value, key: &str) -> Result<Option<Vec<String>>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("{key} must be an array of strings"))
            })
            .collect::<Result<Vec<String>, String>>()
            .map(Some),
        Some(_) => Err(format!("{key} must be an array of strings")),
    }
}

/// `todo_update`'s `steps` — `[{id?, title, done?}]`.
///
/// Hand-parsed for `arg_task_links`' reason: serde's untagged deserializer
/// answers "data did not match any variant", which tells a caller neither
/// which step was wrong nor what the shape is. An `id` that is present names
/// an EXISTING step (the engine re-attaches whatever a newer build wrote on
/// it); an absent `id` mints a new one. `done` defaults to `false`, so a
/// caller can send `[{"title": "…"}]` for a fresh checklist.
///
/// An empty array is `Some(vec![])` — the explicit "clear every step" — which
/// is the #582 convention this file uses everywhere else.
fn arg_step_patches(args: &Value, key: &str) -> Result<Option<Vec<todo::StepPatch>>, String> {
    const SHAPE: &str = "must be an array of objects {\"id\": \"st-…\" (omit for a new step), \
                         \"title\": \"…\", \"done\": false}";
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Object(map) => {
                    let id = match map.get("id") {
                        None | Some(Value::Null) => None,
                        Some(Value::String(s)) => Some(s.clone()),
                        Some(_) => return Err(format!("a {key} \"id\" must be a string")),
                    };
                    let title = map
                        .get("title")
                        .and_then(Value::as_str)
                        .ok_or_else(|| format!("each {key} entry needs a string \"title\""))?
                        .to_string();
                    let done = match map.get("done") {
                        None | Some(Value::Null) => false,
                        Some(Value::Bool(b)) => *b,
                        Some(_) => return Err(format!("a {key} \"done\" must be true or false")),
                    };
                    Ok(todo::StepPatch { id, title, done })
                }
                _ => Err(format!("{key} {SHAPE}")),
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Some),
        Some(_) => Err(format!("{key} {SHAPE}")),
    }
}

/// Who the item records as its author.
///
/// Every field is registry-derived, never caller-supplied: `agent_id`, `group`
/// and `role` come off the resolved token, and the display name off the
/// roster. That is what makes the pane's attribution mark a fact about who
/// wrote the row rather than a string an agent chose for itself. A name the
/// roster cannot answer falls back to the id, which is always present — the
/// attribution degrades to something true rather than to an empty label.
fn todo_actor(reg: &OrchRegistry, caller: &Caller) -> todo::Actor {
    let name = reg
        .agent(&caller.agent_id)
        .map(|a| a.name)
        .unwrap_or_else(|| caller.agent_id.clone());
    todo::Actor::Agent {
        id: caller.agent_id.clone(),
        name,
        group: caller.group.as_str().to_string(),
        role: caller.role.as_str().to_string(),
    }
}

/// `(workspace key, the repo root as the group spelled it)` for this caller.
///
/// **The key is derived, never passed.** `todo::workspace_key` is the one
/// function that turns a path into a workspace identity (CLAUDE.md constraint
/// 6's neighbour: the key is a JSON map key and is never joined onto a path),
/// and the path it gets here is THIS group's own `repo` — so no argument on
/// any of the seven tools can name another project's list, and an agent cannot
/// widen its own reach by spelling a key. A group with no repo has no
/// workspace at all and is told so rather than silently falling back to the
/// global list, which would put a project note on the human's everywhere list
/// with nothing to say it happened.
fn todo_workspace(reg: &OrchRegistry, caller: &Caller) -> Result<(String, String), String> {
    let repo = reg
        .group(caller.group.as_str())
        .map(|g| g.repo)
        .filter(|r| !r.trim().is_empty())
        .ok_or_else(|| {
            "workspace scope unavailable: your group has no repo — pass scope: \"global\" to \
             use the human's everywhere list"
                .to_string()
        })?;
    Ok((todo::workspace_key(Path::new(&repo)), repo))
}

/// The `scope` argument: `"global"` or `"workspace"`, defaulting to
/// `"workspace"`.
///
/// `workspace` is the default because it is right for almost everything an
/// agent notices — a follow-up in this repo's code belongs on this repo's
/// list — and because the alternative default would quietly pile every
/// group's project notes onto the one list the human carries everywhere.
///
/// Returns the scope together with the `(key, root)` pair a write passes to
/// `todo_apply` so the store records the project's label for the pane's scope
/// switch. A global scope passes `None`, which is what leaves the workspace
/// table untouched.
fn todo_scope(
    reg: &OrchRegistry,
    caller: &Caller,
    args: &Value,
) -> Result<(todo::Scope, Option<(String, String)>), String> {
    match arg_str_strict(args, "scope")? {
        None | Some("workspace") => {
            let (key, root) = todo_workspace(reg, caller)?;
            Ok((todo::Scope::Workspace(key.clone()), Some((key, root))))
        }
        Some("global") => Ok((todo::Scope::Global, None)),
        Some(other) => Err(format!(
            "scope must be \"global\" or \"workspace\", got: {other}"
        )),
    }
}

/// Resolve an id the caller is ALLOWED to see, or refuse with `unknown todo`.
///
/// The visible set is {the global list} ∪ {this caller's own workspace list},
/// and an id outside it is refused with the SAME wording an id that never
/// existed gets. That sameness is the point: a distinct "not yours" would let
/// a caller probe another project's list for which ids exist, which is
/// `require_in_group`'s "unknown agent" posture applied to items. A group with
/// no repo simply sees the global list and nothing else — the missing
/// workspace narrows what is visible, it never widens it.
///
/// Called BEFORE every mutating arm, because `todo_apply` itself has no notion
/// of who is asking: the engine refuses an id that is absent or tombstoned,
/// and this is what refuses an id that is present but not the caller's.
fn todo_visible(
    reg: &OrchRegistry,
    caller: &Caller,
    id: &str,
) -> Result<todo::TodoItem, String> {
    let mine = todo_workspace(reg, caller).ok().map(|(key, _)| key);
    reg.todo_snapshot(None)
        .items
        .into_iter()
        .find(|i| {
            i.id == id
                && match &i.scope {
                    todo::Scope::Global => true,
                    todo::Scope::Workspace(k) => mine.as_deref() == Some(k.as_str()),
                }
        })
        .ok_or_else(|| format!("unknown todo: {id}"))
}

/// `todo_visible`, for the one caller whose subject is a TOMBSTONE (#3263 S5).
///
/// `todo_visible` reads `todo_snapshot`, which filters tombstones out — so
/// `todo_restore` could not use it: every call would answer "unknown todo"
/// before the engine ever saw the id.
///
/// **The visibility rule is the SAME rule, applied to the same field**, and
/// that is the point of it being a sibling rather than a flag: an id outside
/// {the global list, the caller's own workspace} answers `unknown todo: <id>`
/// exactly as a live one does, so nothing here tells an agent whether another
/// project's list ever held that id. A tombstone this caller may not see and
/// an id that never existed are one answer.
///
/// An EXPIRED tombstone is deliberately NOT filtered here: the engine refuses
/// it as `unknown todo` for its own stated reason (the row is one this build
/// has already undertaken to drop), and duplicating that window check in two
/// places is two clocks to keep in step.
fn todo_visible_including_deleted(
    reg: &OrchRegistry,
    caller: &Caller,
    id: &str,
) -> Result<todo::TodoItem, String> {
    let mine = todo_workspace(reg, caller).ok().map(|(key, _)| key);
    reg.todo_item_including_deleted(id)
        .filter(|i| match &i.scope {
            todo::Scope::Global => true,
            todo::Scope::Workspace(k) => mine.as_deref() == Some(k.as_str()),
        })
        .ok_or_else(|| format!("unknown todo: {id}"))
}

/// The `(key, root)` a write against an EXISTING item passes, so a workspace
/// item's project label is refreshed by the edit the way an add records it.
/// `None` for a global item, and `None` when the group has no repo — neither
/// has a workspace record to touch.
fn todo_workspace_for(
    reg: &OrchRegistry,
    caller: &Caller,
    item: &todo::TodoItem,
) -> Option<(String, String)> {
    match &item.scope {
        todo::Scope::Global => None,
        todo::Scope::Workspace(_) => todo_workspace(reg, caller).ok(),
    }
}

/// Audit a refusal this layer made, in the shape
/// `OrchRegistry::todo_apply` uses for the ones the engine made.
///
/// A cross-workspace id and a malformed argument never reach `todo_apply`, so
/// without this they would be the only two refusals in the feature that leave
/// no trace — and a caller repeatedly probing ids it may not see is precisely
/// the event the human needs to be able to find afterwards. Same action, same
/// two detail keys, so one `todo-refused` filter over the audit log answers
/// the question regardless of which layer said no.
fn audit_todo_refusal(reg: &OrchRegistry, caller: &Caller, action: &str, reason: &str) {
    reg.audit(
        &caller.group,
        &caller.agent_id,
        "todo-refused",
        json!({ "action": action, "reason": reason }),
    );
}

/// Run a to-do arm, auditing whatever it refuses before handing the refusal
/// back — so the arms below can use `?` and still leave a row.
fn todo_arm(
    reg: &OrchRegistry,
    caller: &Caller,
    action: &str,
    body: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    body().map_err(|e| {
        audit_todo_refusal(reg, caller, action, &e);
        e
    })
}

/// The compact row `todo_list` returns — deliberately NOT the whole item.
///
/// `TodoItem` carries notes (up to 20 KB each), every step's text and two full
/// `Actor` records; a list of fifty of them is a payload an agent pays for on
/// a call whose question is "what is on the list". The full record is one
/// `todo_get` away, and that is the same split `list_tasks`/`get_task` already
/// make for the board.
fn todo_row(item: &todo::TodoItem) -> Value {
    json!({
        "id": item.id,
        "title": item.title,
        "status": item.status,
        "due_ms": item.due_ms,
        "priority": item.priority,
        "important": item.important,
        "tags": item.tags,
        "steps_done": item.steps.iter().filter(|s| s.done).count(),
        "steps_total": item.steps.len(),
        "updated_by": item.updated_by.label(),
        "rev": item.rev,
    })
}

/// `todo_list`'s `query`: whitespace-separated terms, ALL of which must appear
/// (case-insensitive substring) in the title or the notes.
///
/// The `filematch.ts` semantics the plan names, spelled in Rust rather than
/// reached for across the seam — the frontend module is TypeScript and this is
/// three lines. An empty or whitespace-only query matches everything, which is
/// what makes `query: ""` behave as "no filter" rather than as a filter
/// nothing can satisfy.
fn todo_matches(item: &todo::TodoItem, query: &str) -> bool {
    let hay = format!("{} {}", item.title, item.notes).to_lowercase();
    query
        .split_whitespace()
        .all(|term| hay.contains(&term.to_lowercase()))
}

/// Run one tool for `caller`. Every caller is a standalone pane
/// (`Role::Solo`), so the gate below is the one place that decides what a token
/// may call: `solotools::gate` spells the surface a second time, and
/// `tools/list` is built from `solotools::tool_defs`. A tool added to an arm
/// below without a name in the gate is unreachable by design.
fn call_tool(reg: &OrchRegistry, caller: &Caller, name: &str, args: &Value) -> Result<String, String> {
    if caller.role != Role::Solo {
        return Err("permission denied: these tools are for a standalone pane with Orrerix tools, and this token is not one"
            .into());
    }
    solotools::gate(name, caller.group.as_str() != SOLO_GROUP)?;
    match name {
        "list_tasks" => {
            let include_all = arg_bool(args, "include_all")?;
            let hot_only = arg_bool(args, "hot_only")?;
            // #1684: the two flags answer opposite questions — one returns
            // every done row, the other refuses to carry any — so letting the
            // quieter of the two win would silently mislead. Same Err shape
            // every other refusal in this match returns.
            if hot_only && include_all {
                return Err(
                    "hot_only and include_all are contradictory: hot_only drops every done row, \
                     include_all returns every row — pass one or neither"
                        .into(),
                );
            }
            let (rows, omitted_done) = reg.task_summaries_for_list_tasks(&caller.group, include_all, hot_only);
            // `wip` (#1175) rides the board read rather than getting a tool of
            // its own: a cap is only ever actionable next to the rows it is
            // about, and an orchestrator that had to make a second call to
            // learn it would learn it after deciding. An **empty array** for
            // every group that declares none, which is the whole of what a
            // reader has to check — the key is always present, so its absence
            // never has to be told apart from "no caps".
            Ok(json!({
                "tasks": rows,
                "omitted_done": omitted_done,
                                "wip": json!([]),
                // #1272. Derived from the whole board on every read, never
                // stored — so there is no board-level sprint state that could
                // disagree with the rows. Rides this read for exactly the
                // reason `wip` does: it is only ever actionable next to the
                // rows it is about. `null` when no open row carries a sprint
                // (a board that runs none, or one whose last open row just
                // went done), and the key is ALWAYS present, so "no sprints"
                // never has to be told apart from "the field is missing".
                "current_sprint": reg.current_sprint_for(&caller.group),
            })
            .to_string())
        }
        "get_task" => {
            let id = arg_str(args, "id").ok_or("id required")?;
            let task = reg.get_task(&caller.group, id).ok_or_else(|| format!("unknown task: {id}"))?;
            // NEVER `to_string(&task)`. `Task` is the storage shape and also
            // carries the human's own board state, so serializing it here hands
            // agents every field it will ever gain — which is how `cleared_ms`
            // reached this response while four other surfaces said it could not
            // (#1152 review round 1). `agent_task_view` is the agent-facing
            // projection, and its exhaustive destructure is what stops the next
            // field repeating this.
            Ok(serde_json::to_string(&super::agent_task_view(&task)).unwrap_or_default())
        }

        // ---- the human-question registry (#946) ----
        //
        // Three tools, and there is deliberately NO FOURTH. Nothing on this
        // surface can answer a question: `OrchRegistry::answer_question` is
        // reachable only from the trusted `orch_question_answer` command, and
        // an agent that could settle a question the human was asked would be
        // answering its own gate. `no_agent_token_can_answer_a_question_through_the_mcp_surface`
        // and `the_mcp_surface_has_no_path_to_the_answer_entry_point` are what
        // keep that true as this file grows.
        "list_questions" => {
            let (rows, omitted_settled) = reg.question_list(&caller.group)?;
            Ok(json!({ "questions": rows, "omitted_settled": omitted_settled }).to_string())
        }
        "ask_human" => {
            let text = arg_str(args, "text").ok_or("text required")?;
            let urgency = match arg_str_strict(args, "urgency")? {
                Some(u) => super::humanq::Urgency::parse(u)?,
                None => super::humanq::Urgency::default(),
            };
            let options = arg_option_specs(args, "options")?.unwrap_or_default();
            let select = match arg_str_strict(args, "select")? {
                Some(s) => Some(super::humanq::Select::parse(s)?),
                None => None,
            };
            let q = reg.ask_human(
                &caller.group,
                &caller.agent_id,
                super::humanq::AskRequest {
                    text: text.to_string(),
                    options,
                    select,
                    allow_free_text: arg_bool_opt(args, "allow_free_text")?,
                    task: arg_str_strict(args, "task")?.map(str::to_string),
                    urgency,
                },
            )?;
            Ok(solotools::ask_reply(&q.id))
        }
        "withdraw_question" => {
            let id = arg_str(args, "id").ok_or("id required")?;
            solotools::owns_question(reg, caller, id)?;
            let q = reg.withdraw_question(&caller.group, &caller.agent_id, id)?;
            Ok(format!("{} withdrawn — it is no longer in the human's inbox", q.id))
        }

        // ---- the needs-you item registry (#1151 slice B) ----
        //
        // Three tools, and — exactly as with the question tier above — there is
        // deliberately NO FOURTH. Nothing on this surface can RESOLVE an item:
        // the registry's resolve method is reachable only from the trusted
        // `orch_needs_you_resolve` command, and the provenance it records comes
        // from a closed enum with no agent-shaped variant. An agent that could
        // clear the human's own attention queue would be certifying that the
        // human had looked at something they may never have seen.
        //
        // **Neither that method nor that type is NAMED here, and the omission is
        // deliberate rather than stylistic.** The two guards below scan this file
        // for those identifiers, and prose naming one would cost each guard an
        // allowlist row it cannot verify: "it is only a comment" is not something
        // a text scan can check, and the row would still be sitting there on the
        // day the comment became code. `needsyou.rs`'s module doc sets this
        // precedent for the question registry's equivalent type, for this reason.
        // `no_agent_token_can_resolve_a_needs_you_item_through_the_mcp_surface`
        // and `the_mcp_surface_has_no_path_to_the_item_resolve_entry_point` are
        // what keep that true as this file grows.
        //
        // Withdrawing is NOT that fourth tool: it settles a row as
        // `withdrawn:<agent>`, which is visibly not an acknowledgement — the
        // same distinction `withdraw_question` draws, pinned the same way.
        "list_needs_you" => {
            let (rows, omitted_resolved) = reg.needs_you_list(&caller.group)?;
            Ok(json!({ "items": rows, "omitted_resolved": omitted_resolved }).to_string())
        }
        "request_attention" => {
            let kind = super::needsyou::Kind::parse(
                arg_str_strict(args, "kind")?.ok_or("kind required: \"demo\" or \"feedback\"")?,
            )?;
            let text = arg_str_strict(args, "text")?.ok_or("text required")?;
            let urgency = match arg_str_strict(args, "urgency")? {
                Some(u) => super::needsyou::Urgency::parse(u)?,
                None => super::needsyou::Urgency::default(),
            };
            let task = arg_str_strict(args, "task")?.map(str::trim).filter(|t| !t.is_empty());
            // **The task-existence check lives HERE, and
            // `needsyou::validate_raise` says so in its own doc.** It is not a
            // defect for the registry's other callers — the board hook supplies
            // the id of a row it has just written — and it is one for this tool.
            // A phantom id costs both kinds their LINK: the panel joins the row
            // live, so the human gets a card pointing at nothing. It costs a
            // `demo` more than that — the auto-resolve filters
            // `is_open_demo_for`, i.e. it fires only for a DEMO item and only on
            // a real row's transition, so a demo linked to nothing has no way to
            // settle but by hand. (`feedback` never auto-resolves at all, whatever
            // its task — so this check buys it the link, not a settle.)
            // Refused BY NAME, because a caller that mistyped `t-7` as `t7`
            // needs to see which string was wrong.
            //
            // Deliberately not pushed down into the registry: `raise_needs_you`
            // would then read `tasks.json` from inside the items lock, which is
            // the nesting `needs_you_lock`'s doc rules out in the other
            // direction.
            if let Some(t) = task {
                if !reg.tasks(&caller.group).iter().any(|row| row.id == t) {
                    return Err(format!(
                        "unknown task: {t} — an item must name a live row on this board: the \
                         human's panel joins that row to show what to look at, and for a demo it \
                         is also what lets the board settle the item later. Check list_tasks."
                    ));
                }
            }
            let raised = reg.raise_needs_you(
                &caller.group,
                &caller.agent_id,
                super::needsyou::RaiseRequest {
                    kind,
                    text: text.to_string(),
                    task: task.map(str::to_string),
                    urgency,
                },
            )?;
            // **The reply says WHICH of the two things happened**, because they
            // differ in a way the caller cannot otherwise see: a deduped raise
            // keeps the EXISTING row's text and discards the one just written
            // (`needsyou::Raised::fresh` exists for exactly this). Returning a
            // bare id for both would let "I asked for a look at the empty state"
            // become the board hook's generic "parked in prototype for your
            // look" with nothing to notice it by.
            Ok(if raised.fresh {
                format!(
                    "{} registered — it is in the human's needs-you queue now. DO NOT WAIT FOR IT: \
                     nothing is gated on this, so carry on. list_needs_you has it meanwhile, \
                     across a /compact and across a restart, and withdraw_attention takes it back \
                     if it is overtaken by events. You cannot resolve it — only the human can.",
                    raised.item.id
                )
            } else {
                format!(
                    "{} was ALREADY OPEN for {} — this is that item, not a new one, and ITS text \
                     stands: what you just wrote was NOT recorded. One open demo per task is \
                     deliberate (parking the row raises it for you), so if your ask is genuinely \
                     different from \"this is parked, go look\", raise it as kind \"feedback\" \
                     rather than as a second demo.",
                    raised.item.id,
                    raised.item.task.as_deref().unwrap_or("that task")
                )
            })
        }
        "withdraw_attention" => {
            let id = arg_str(args, "id").ok_or("id required")?;
            solotools::owns_item(reg, caller, id)?;
            let item = reg.withdraw_needs_you(&caller.group, &caller.agent_id, id)?;
            Ok(format!(
                "{} withdrawn — it is out of the human's needs-you queue. The row is kept, settled \
                 as withdrawn rather than resolved, so it is never mistaken for the human having \
                 looked.",
                item.id
            ))
        }

        "upsert_task" => {
            let claim = arg_bool(args, "claim")?;
            let task = reg.upsert_task(
                &caller.group,
                &caller.agent_id,
                arg_str(args, "id"),
                super::TaskPatch {
                    title: arg_str(args, "title").map(str::to_string),
                    status: arg_str(args, "status").map(str::to_string),
                    issue: arg_str(args, "issue").map(str::to_string),
                    pr: arg_str(args, "pr").map(str::to_string),
                    pr_base: arg_str(args, "pr_base").map(str::to_string),
                    demo_path: arg_str(args, "demo_path").map(str::to_string),
                    // STRICT (#3261), for the `parent`/`kind` reason spelled
                    // out below: this argument is new here and has no live
                    // callers, so refusing a non-string costs nothing — and a
                    // description silently dropped is the failure the field
                    // exists to prevent, an agent told the write landed while
                    // the human's board still says nothing about the row.
                    description: arg_str_strict(args, "description")?.map(str::to_string),
                    assignee: arg_str(args, "assignee").map(str::to_string),
                    session: arg_str(args, "session").map(str::to_string),
                    note: arg_str(args, "note").map(str::to_string),
                    deps: arg_str_array(args, "deps")?,
                    related: arg_str_array(args, "related")?,
                    // STRICT on both, unlike the eight lax `arg_str` fields
                    // above (rev-611 NB3). Not an inconsistency for its own
                    // sake: those eight have live callers, so tightening them
                    // is a behavior change that belongs in its own PR, while
                    // these two are new here and have none — strictness costs
                    // nothing and breaks nothing. And a silently-dropped
                    // `parent` is the worse failure of the set: the caller is
                    // told the write worked and believes it built a tree the
                    // board does not have.
                    parent: arg_str_strict(args, "parent")?.map(str::to_string),
                    kind: arg_str_strict(args, "kind")?.map(str::to_string),
                    // #1272/#1273, strict for the same reason as the two
                    // above: both are new here, so nothing can break.
                    sprint: arg_sprint(args, "sprint")?,
                    links: arg_task_links(args, "links")?,
                    // #1152: the human board's archive stamp, spelled out as
                    // `None` rather than swept up by `..Default::default()`.
                    // The field is the HUMAN's view of their own board and no
                    // MCP tool exposes it — writing it here explicitly is what
                    // makes that a decision on the record, and what stops a
                    // future `TaskPatch` field from reaching agents by omission.
                    cleared: None,
                    // #1349, strict for the same reason as the four above: new
                    // here, so nothing can break — and a SILENTLY DROPPED guard
                    // is the worst possible failure for this particular
                    // argument, since the caller would be told the guarded write
                    // landed while it was in fact unguarded.
                    expect_link_etag: arg_str_strict(args, "expect_link_etag")?.map(str::to_string),
                    claim,
                },
            )?;
            // A claim names its holder back: the whole point of the guarded
            // write is knowing WHO ended up with the task, not just that the
            // call succeeded.
            let claimed = if claim {
                format!(" (claimed by {})", task.assignee.as_deref().unwrap_or("?"))
            } else {
                String::new()
            };
            Ok(format!("{} \"{}\" — {}{claimed}", task.id, task.title, task.status))
        }
        "remove_task" => {
            let id = arg_str(args, "id").ok_or("id required")?;
            reg.delete_task(&caller.group, &caller.agent_id, id)?;
            Ok(format!("removed {id}"))
        }
        "channel_send" => {
            let text = arg_str(args, "text").ok_or("text required")?;
            reg.channel_send(caller, text)
        }
        "channel_status" => {
            Ok(reg.channel_status(caller).to_string())
        }

        // ---------- the human's To-Do list (#3263 S2) ----------
        //
        // THIN, by the add-orch-tool checklist's rule: every arm below parses
        // JSON, resolves the caller's scope/identity from the REGISTRY, and
        // hands a `TodoOp` to `reg.todo_apply`, which owns the load → apply →
        // atomic write, the audit row and the change event. No state change
        // happens here. The only judgement these arms make that the registry
        // cannot is WHOSE list an id belongs to (`todo_visible`), because the
        // engine has no notion of a caller.
        //
        // There is no role check in any of them, deliberately and in line with
        // the arms above that also have none: the tools are on the shared
        // tier, and the three classes with a positive surface — solo, manager,
        // lead — are gated once at the top of this function, where a tool
        // added later cannot forget to be.
        "todo_list" => todo_arm(reg, caller, "todo-list", || {
            let (scope, _) = todo_scope(reg, caller, args)?;
            let include_done = arg_bool(args, "include_done")?;
            let query = arg_str_strict(args, "query")?.unwrap_or_default();
            let snap = reg.todo_snapshot(Some(&scope));
            let mut items: Vec<&todo::TodoItem> = snap
                .items
                .iter()
                .filter(|i| include_done || !i.is_done())
                // An archived item is live data that the default views hide
                // (`TodoOp::Archive` sets `archived_ms`, #3263 S5); the plan's
                // row for this tool says the listing excludes them, so it does
                // — the human's Completed view is the pane's surface for
                // those, not this.
                //
                // The residual stated here at S2 (review round 1, finding 6) —
                // that nothing in the tree could build an archived item, so
                // deleting this filter reddened nothing — is DISCHARGED by the
                // slice that gave the field a writer:
                // `mcp_todo_list_omits_an_archived_row_while_todo_get_still_returns_it`
                // in `tests/todo.rs` is the case that paragraph asked for, with
                // the pre-archive listing as its control.
                .filter(|i| i.archived_ms.is_none())
                .filter(|i| todo_matches(i, query))
                .collect();
            items.sort_by_key(|i| (i.order, i.created_ms));
            Ok(json!({
                "scope": scope,
                "items": items.iter().map(|i| todo_row(i)).collect::<Vec<_>>(),
                // The pane shows this as a banner rather than discovering it
                // one refused write at a time, and an agent deserves the same:
                // a `true` here means every write below WILL be refused, and
                // the reason is a build downgrade, not anything it did.
                "read_only": snap.read_only,
            })
            .to_string())
        }),
        "todo_get" => todo_arm(reg, caller, "todo-get", || {
            let id = arg_str(args, "id").ok_or("id required")?;
            let item = todo_visible(reg, caller, id)?;
            serde_json::to_string(&item).map_err(|e| format!("could not serialise the item: {e}"))
        }),
        "todo_add" => todo_arm(reg, caller, "todo-add", || {
            let (scope, workspace) = todo_scope(reg, caller, args)?;
            let title = arg_str(args, "title").ok_or("title required")?.to_string();
            let op = todo::TodoOp::Add(todo::TodoAdd {
                scope,
                title,
                notes: arg_str_strict(args, "notes")?.map(str::to_string),
                due_ms: arg_u64(args, "due_ms")?,
                remind_ms: arg_u64(args, "remind_ms")?,
                priority: arg_priority(args, "priority")?,
                important: arg_bool_opt(args, "important")?,
                tags: arg_str_array_named(args, "tags")?,
                steps: arg_str_array_named(args, "steps")?,
                my_day: arg_u64(args, "my_day")?,
            });
            let applied = reg
                .todo_apply(
                    Some(&caller.group),
                    &todo_actor(reg, caller),
                    op,
                    workspace.as_ref().map(|(k, r)| (k.as_str(), r.as_str())),
                )
                .map_err(|e| e.to_string())?;
            serde_json::to_string(&applied.item)
                .map_err(|e| format!("could not serialise the item: {e}"))
        }),
        "todo_update" => todo_arm(reg, caller, "todo-update", || {
            let id = arg_str(args, "id").ok_or("id required")?;
            // Visibility FIRST, so another workspace's id is `unknown todo`
            // rather than an edit that lands.
            let item = todo_visible(reg, caller, id)?;
            let workspace = todo_workspace_for(reg, caller, &item);
            // `order_after` is three states, not two: absent = leave the
            // position alone, null = move to the top, an id = move after that
            // item. Collapsing null into absent would silently ignore the one
            // spelling that means "first".
            let order_after = match args.get("order_after") {
                None => None,
                Some(Value::Null) => Some(todo::OrderAfter::Start),
                Some(Value::String(s)) => Some(todo::OrderAfter::Item(s.clone())),
                Some(_) => {
                    return Err(
                        "order_after must be a to-do id string, or null to move it to the top"
                            .into(),
                    )
                }
            };
            let op = todo::TodoOp::Update(todo::TodoUpdate {
                id: id.to_string(),
                if_rev: arg_u64(args, "if_rev")?,
                title: arg_str_strict(args, "title")?.map(str::to_string),
                notes: arg_str_strict(args, "notes")?.map(str::to_string),
                due_ms: arg_nullable_u64(args, "due_ms")?,
                remind_ms: arg_nullable_u64(args, "remind_ms")?,
                my_day: arg_nullable_u64(args, "my_day")?,
                priority: arg_priority(args, "priority")?,
                important: arg_bool_opt(args, "important")?,
                tags: arg_str_array_named(args, "tags")?,
                color: arg_nullable_str(args, "color")?,
                steps: arg_step_patches(args, "steps")?,
                order_after,
            });
            let applied = reg
                .todo_apply(
                    Some(&caller.group),
                    &todo_actor(reg, caller),
                    op,
                    workspace.as_ref().map(|(k, r)| (k.as_str(), r.as_str())),
                )
                .map_err(|e| e.to_string())?;
            serde_json::to_string(&applied.item)
                .map_err(|e| format!("could not serialise the item: {e}"))
        }),
        "todo_complete" => todo_arm(reg, caller, "todo-complete", || {
            let id = arg_str(args, "id").ok_or("id required")?;
            let done = arg_bool_opt(args, "done")?.ok_or("done required (true or false)")?;
            let item = todo_visible(reg, caller, id)?;
            let workspace = todo_workspace_for(reg, caller, &item);
            let applied = reg
                .todo_apply(
                    Some(&caller.group),
                    &todo_actor(reg, caller),
                    todo::TodoOp::Complete { id: id.to_string(), done },
                    workspace.as_ref().map(|(k, r)| (k.as_str(), r.as_str())),
                )
                .map_err(|e| e.to_string())?;
            serde_json::to_string(&applied.item)
                .map_err(|e| format!("could not serialise the item: {e}"))
        }),
        "todo_delete" => todo_arm(reg, caller, "todo-delete", || {
            let id = arg_str(args, "id").ok_or("id required")?;
            let item = todo_visible(reg, caller, id)?;
            let workspace = todo_workspace_for(reg, caller, &item);
            let applied = reg
                .todo_apply(
                    Some(&caller.group),
                    &todo_actor(reg, caller),
                    todo::TodoOp::Delete { id: id.to_string() },
                    workspace.as_ref().map(|(k, r)| (k.as_str(), r.as_str())),
                )
                .map_err(|e| e.to_string())?;
            Ok(json!({ "deleted": applied.ids, "purged": applied.purged }).to_string())
        }),
        // #3263 S5. The one arm that resolves its subject through
        // `todo_visible_including_deleted`, because its subject IS a tombstone
        // — see that function for why it is a sibling rather than a flag.
        "todo_restore" => todo_arm(reg, caller, "todo-restore", || {
            let id = arg_str(args, "id").ok_or("id required")?;
            let item = todo_visible_including_deleted(reg, caller, id)?;
            let workspace = todo_workspace_for(reg, caller, &item);
            let applied = reg
                .todo_apply(
                    Some(&caller.group),
                    &todo_actor(reg, caller),
                    todo::TodoOp::Restore { id: id.to_string() },
                    workspace.as_ref().map(|(k, r)| (k.as_str(), r.as_str())),
                )
                .map_err(|e| e.to_string())?;
            // The whole item, as `todo_get` returns one: a caller restoring a
            // row wants to see what came back, and "it had steps and a due
            // date" is the answer to "did I get the right one".
            serde_json::to_string(&applied.item)
                .map_err(|e| format!("could not serialise the item: {e}"))
        }),

        _ => Err(format!("unknown tool: {name}")),
    }
}
