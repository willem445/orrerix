//! The Orrerix engine core: the part of the app that does not link Tauri.
//!
//! `src-tauri` depends on this crate. The arrow never points back. No `tauri`
//! crate may enter this crate's dependency tree, directly or through another
//! crate. A headless daemon (`crates/loomux-server`) must build this core
//! without webkit2gtk. Anything the engine needs from the host arrives as a
//! trait or a plain value, never as an `AppHandle`.
//!
//! # Rules that still hold
//!
//! - No getrandom-based crates. They break the Windows 10 baseline (hard
//!   constraint 2 in `CLAUDE.md`). See `Cargo.toml` before you add a dependency.
//! - [`groupid::GroupId`] is the one validating constructor for a group id. It
//!   has no `AsRef<Path>`. [`pathseg::PathSegment`] holds the shared checks for
//!   every other id that becomes a path component. A source-scanning test in
//!   `src-tauri/tests/groupid.rs` reads both source roots, because the orphan
//!   rule puts the only possible `AsRef<Path>` impl in this crate.
//! - Inline unit tests are fine here. Nothing in this crate links Tauri or
//!   needs the comctl32-v6 manifest that `src-tauri` tests need.
//! - `src-tauri/src/orchestration/mod.rs` re-exports these modules under their
//!   original paths. The name `orchestration` is a kept compatibility name.
//!
//! See `docs/design/engine-extraction.md` for the boundary argument.
//!
//! # Modules
//!
//! - [`agyhook`]: reader for the Antigravity hook plugin's per-pane records.
//! - [`boundedread`]: fallible, size-limited whole-file reads for poll paths.
//! - [`brand`]: the `loomux` to `orrerix` filesystem, environment and protocol
//!   compatibility seam.
//! - [`budget`]: the thread-local lock-wait budget that read paths run under.
//! - [`cacheage`]: prompt-cache age inference from usage counters.
//! - [`fsatomic`]: durable whole-file replace (temp file, fsync, rename).
//! - [`groupid`]: the validated group identifier.
//! - [`harness`]: adapters for agent CLIs that report what they did.
//! - [`lockwatch`]: instrumented mutexes and the declared lock order.
//! - [`model`]: the agent data model (the pane role, deny tiers, per-CLI
//!   capability table).
//! - [`notify`]: text scrubbing for untrusted bytes in an `[orrerix] ...` notice.
//! - [`obs`]: crash observability (panic hook, crash log, trace).
//! - [`pathseg`]: the validated path-component identifier.
//! - [`proctree`]: the descendant walk behind pane teardown.
//! - [`published`]: an immutable snapshot cell with one writer and many readers.
//! - [`queue`]: pure core of the per-pane delivery queue.
//! - [`queuestate`]: the delivery subsystem's two mutable maps.
//! - [`rootreg`]: the registry of server-declared filesystem roots.
//! - [`selfwatch`]: the app watching itself for stalls and lock holds.
//! - [`sessions`]: discovery of each CLI's session store.
//! - [`subproc`]: bounded child-process capture for `gh` and `git`.
//! - [`termgrid`]: composed-screen reconstruction from a raw terminal stream.
//! - [`text`]: small pure string helpers.
//! - [`todo`]: the To-Do model and its pure `apply`.
//! - [`usageseries`]: the persisted usage time series.
//! - [`winpath`]: fresh `PATH` resolution on Windows.

pub mod agyhook;
pub mod brand;
pub mod boundedread;
pub mod budget;
pub mod cacheage;
pub mod fsatomic;
pub mod groupid;
pub mod harness;
pub mod lockwatch;
pub mod model;
pub mod notify;
pub mod obs;
pub mod pathseg;
pub mod proctree;
pub mod published;
pub mod queue;
pub mod queuestate;
pub mod rootreg;
pub mod selfwatch;
pub mod sessions;
pub mod subproc;
pub mod termgrid;
pub mod text;
pub mod todo;
pub mod usageseries;
pub mod winpath;
