//! Orrerix tools for standalone agent panes: the registry, persistence, audit
//! log and visible prompt delivery behind a pane's task board, decision inbox,
//! needs-you list, to-do list and channels.
//!
//! A pane started with Orrerix tools belongs to a per-repository *group* (see
//! `grouppath::solo_group_for_cwd`) and runs a CLI connected to the Orrerix MCP
//! server (see `mcp.rs`) with a per-pane identity token. Panes are
//! frontend-owned, so binding round-trips: the frontend opens the pane, then
//! reports its pty id back.
//!
//! Messages between panes are deliberately *typed into the recipient's CLI*
//! (bracketed paste + Enter) rather than delivered out of band: the human sees
//! every prompt exactly as if they had written it, can steer any pane, and the
//! audit log (`audit.jsonl`) records the full text.

pub mod digest;
pub mod humanq;
pub mod mcp;
pub mod needsyou;
pub mod structured;
/// The To-Do store (#3263 slice S1): where `todo.json` lives, the
/// load-or-quarantine read, the atomic write, the audit row and the change
/// event. The model and the pure `apply` are `loomux_engine::todo`.
pub mod todo;
pub mod views;

// Items that live in the `loomux-engine` crate, re-exported here under their
// original paths so a call site in this crate or in the integration suite keeps
// resolving to them. The `pub use` lines are the list, so it cannot go stale.
pub use loomux_engine::termgrid;
pub use loomux_engine::usageseries;
pub use loomux_engine::groupid::{self, GroupId, GroupIdError};
pub use loomux_engine::pathseg::{PathSegment, SegmentError};
pub use loomux_engine::rootreg::{RootError, RootRegistry};
pub use loomux_engine::notify;
pub use loomux_engine::text::pr_number;
pub(crate) use loomux_engine::text::tail_snippet;
pub use loomux_engine::model::{
    self, cli_can_host, cli_caps, cli_pane_only, fork_delegate_refusal, fork_refusal, pane_only_refusal,
    premints_session_id, CliCaps,
    Containment, ForkSeam, ReadyMarker, Role, CLAUDE_FORK_PREMINTS_CHILD_ID, CLI_CAPS, CONTEXT_VARIANTS,
    EFFORT_LEVELS, SUPPORTED_CLIS,
};
pub(crate) use loomux_engine::model::{default_model, sanitize_model_opt};
pub use loomux_engine::model::Delivery;
pub use loomux_engine::brand;
pub use loomux_engine::brand::NOTICE_MARKER;
pub use loomux_engine::subproc::{
    capture_raw_with_timeout, gh_capture_admitted, wait_bounded, GH_CAPTURE_MAX_LEAKED_READERS,
    GH_CAPTURE_TIMEOUT,
};
#[doc(hidden)]
pub use loomux_engine::subproc::{
    capture_raw_with_failing_wait_for_test, drain_parked_readers_for_test, gh_capture_live_readers,
    gh_capture_parked_readers, seed_leaked_readers_for_test,
};
pub(super) use loomux_engine::fsatomic::atomic_write;
// The per-pane delivery FIFO and its two mutable maps (#445/#468/#562).
pub use loomux_engine::{queue, queuestate};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Weak};
// #1609: the thread-local read budget, MutationScope and the six budget
// constants. See `docs/design/lock-liveness.md`.
use loomux_engine::budget;
use loomux_engine::lockwatch::TrackedMutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

use crate::obs::LockExt;

mod templates;
pub use templates::*;
mod agentmodel;
pub use agentmodel::*;
mod auditlog;
pub use auditlog::*;
mod board;
pub use board::*;
mod channelmodel;
pub use channelmodel::*;
mod clis;
pub use clis::*;
mod compactnudge;
pub use compactnudge::*;
mod drainer;
pub use drainer::*;
mod exits;
pub use exits::*;
mod fork;
pub use fork::*;
mod grouppath;
pub use grouppath::*;
mod guardrails;
pub use guardrails::*;
mod holds;
pub use holds::*;
mod humaninput;
pub use humaninput::*;
mod noticemask;
pub use noticemask::*;
mod panetail;
pub use panetail::*;
mod pathkey;
pub use pathkey::*;
mod persona;
pub use persona::*;
mod questionhold;
pub use questionhold::*;
mod refusals;
pub use refusals::*;
mod screen;
pub use screen::*;
mod solopane;
pub use solopane::*;
mod statusline;
pub use statusline::*;
mod strandedpolicy;
pub use strandedpolicy::*;
mod submit;
pub use submit::*;
mod ticks;
pub use ticks::*;
mod tier1;
pub use tier1::*;
mod tuning;
pub use tuning::*;
mod unconfirmed;
pub use unconfirmed::*;
mod usagestore;
pub use usagestore::*;
mod usageview;
pub use usageview::*;

/// The registry's declared lock order (#1610, plan §3 Phase 3a).
///
/// **Smaller is outer.** A thread may take a larger rank while holding a
/// smaller one; taking a smaller one while holding a larger one is an
/// inversion, and [`loomux_engine::lockwatch`] panics on it in debug and test
/// builds and breadcrumbs `lock-order-violation` in release.
///
/// # Why a table and not thirteen comments
///
/// #1600 §3 opens on the problem this closes: seventeen mutexes on one struct
/// with no declared order, and `resolve_token`'s own comment explaining that
/// "locking them together would pin a lock order no other call site promises to
/// respect". Thirteen doc comments in this file DO state an order. Every one of
/// them is true and none of them can fail a build — which is §2.2's finding
/// about this repo's guards in one sentence. The consts below are those
/// thirteen claims, merged, in a form the run time checks.
///
/// # What is NOT here, and why that is not a hole
///
/// About sixty-five registry fields are still UNRANKED, and a lock with no rank
/// may nest under anything. That is the plan's design rather than an unfinished
/// edge: an unranked lock breadcrumbs `lock-rank-unranked` the first time it
/// nests under anything, so the rows this table is missing announce themselves
/// from the field instead of waiting to be noticed. The ranked set is exactly
/// the set someone has already written an ordering claim about — a rank
/// invented for a lock nobody has reasoned about would be a fact the checker
/// enforces and no one has checked.
///
/// # The gaps
///
/// Ranks are spaced so a new lock can be slotted between two existing ones
/// without renumbering: a renumbering changes every line at once, and a diff in
/// which every line changed is one nobody can review for ORDER — the single
/// property these values carry.
pub mod lockorder;

mod registry;
pub use registry::*;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

mod commands;
pub use commands::*;
