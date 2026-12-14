//! The external SDK and Code Mode (D03-01, docs/native-sdk.zh-CN.md §1, docs/development/D03-precise-editing/README.md#d03-01):
//! the typed in-process SDK ([`effectcraft_engine::sdk`]) reached from **outside** the process that
//! holds the project, over one reused loopback connection.
//!
//! * [`SdkWireServer`] binds `127.0.0.1:0`, hands out a session-scoped token and serves typed
//!   requests by dispatching them **directly through [`effectcraft_engine::Session::sdk`]** — no
//!   legacy command is ever serialized or dispatched, so the session's journal stays empty for the
//!   whole path (the S07 proof).
//! * [`ExternalSdkClient`] is the caller's handle: a session-scoped handshake, connection reuse
//!   across many requests, one round trip per typed call, and explicit byte budgets on both sides.
//! * [`PlanComposer`] is Code Mode: user logic (filters, loops, closures) runs **here, in the
//!   client**, on one batch snapshot round trip; the runtime only ever receives a typed
//!   [`effectcraft_contracts::ops::EditPlan`] over supported operations and answers one
//!   [`effectcraft_contracts::receipt::EditReceipt`]. Generated code, closures and shells never
//!   enter the process that holds the project.
//!
//! # The wire protocol
//!
//! Length-prefixed JSON over one TCP connection: every message is `[u32 LE length][UTF-8 JSON]`,
//! the first message a `hello` proving the session token, then `call`/`reply` pairs. The methods
//! are the crate's typed surface — `capabilities`, `snapshot_properties` (many targets and frames
//! in **one** round trip: a per-frame loop never produces hidden calls), `preview`,
//! `commit_preview`, `apply_plan`, `render_frame`, `undo`, `redo`, `cancel` and (for the benchmark
//! harness) `reset`. The D03-03 binary-feedback methods add `fetch_frame_region` (cropped ROI
//! bytes instead of the full picture), `fetch_frame_diff` (a compact diff report, optionally the
//! diff image), `cache_stats` and `cache_purge` (the engine layer cache's report and its verified
//! release). Refusals are the canonical [`effectcraft_contracts::error::SdkError`], whose
//! `nothing_published` is true for every refusal by construction.
//!
//! # Budgets and cancellation (§1: operations, time, memory and return size are limited)
//!
//! [`WireBudgets`] bounds the plan's operation count, the per-request wall time (checked before
//! dispatch, between batch items and before rendering — a request past it is refused before
//! anything is published), the request and response frame sizes, and the cancelled-request store.
//! [`WireBudgets::max_cancelled`] bounds memory the same way the engine bounds its prepared-plan
//! store. `cancel` refuses the named request (or the next one on its connection) with
//! [`effectcraft_contracts::error::ErrorCode::Cancelled`] **before** the session is touched: a
//! cancelled request publishes nothing, and cancellation never interrupts a transaction the engine
//! already started (it publishes atomically or not at all).
//!
//! # Rule 15
//!
//! A missing capability is answered with the canonical capability table and typed errors — never
//! with a silent fallback to per-frame legacy commands. The server never dispatches a command, so
//! there is no fallback to take.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod client;
pub mod code_mode;
pub mod server;
pub mod wire;

pub use client::{BatchSnapshot, ClientBudgets, Counters, ExternalSdkClient, SnapshotTarget};
pub use code_mode::{ComposerBudgets, NamedTarget, PlanComposer};
pub use server::{CachePurgeReport, FrameDiffReport, FrameRegion, LayerCacheStats, RenderedFrame, SdkWireServer, ServerStats, WireBudgets};
pub use wire::WireError;

/// The property snapshot type the batch read returns (re-exported for callers that do not name the
/// engine path): raw keys with metadata, the static value, the expression result or error and the
/// effective value, in the evaluation order the renderer uses.
pub type PropertySnapshot = effectcraft_engine::sdk::PropertySnapshot;

/// The typed file-operation types the wire methods answer with (the engine's typed SDK owns the
/// one implementation both the Viewer's routes and this wire share).
pub use effectcraft_engine::sdk::{ExportReport, ExportRequest, ReopenReport, SaveReport};
