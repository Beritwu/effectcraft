//! The EffectCraft lightweight viewer (node D02, docs/development/D02-viewer/README.md).
//!
//! A pure-Rust viewer over the same [`effectcraft_engine::Session`] the desktop app, CLI and MCP
//! server drive: it delivers real engine frames, maps a pointer on a presented frame back onto the
//! composition, resolves overlap-aware pick candidates and writable leaf properties, hands out
//! stable selection references, and orchestrates the shared numeric-bar/Agent edit (preview, apply,
//! undo/redo, save, reopen, export — D03-02). Nothing here touches egui, eframe, winit, rfd or
//! cpal (AGENTS.md Rule 11); the browser page ([`effectcraft-viewer-web`]) reuses the portable
//! view model in this crate and adds only `web-sys` DOM/Canvas glue.
//!
//! # Modules
//!
//! - [`geom`] (D02-03): the viewport ↔ composition coordinate transform (letterbox, pixel aspect,
//!   device pixel ratio, zoom, pan, proxy scale) and its strict inverse from a presented
//!   [`FrameRef`](effectcraft_contracts::refs::FrameRef), plus layer/parent/camera/effect-offset
//!   projection. Portable (native and wasm32).
//! - [`playback`] (D02-02): the portable playback and frame-controller state (play, pause, scrub,
//!   ±1 frame, `[start, end)` loop span, zoom, reset) with the monotonic `request_seq` gate that
//!   stops a late or out-of-order frame from overwriting a newer presented frame (A02).
//! - [`frame`] (D02-02): real-frame delivery — render a comp frame through the engine and bind it
//!   to a `FrameRef` carrying the session, epoch, revision, comp, requested/shown frame, tick,
//!   frame rate, sizes, stride, colour space, alpha convention and render fingerprint.
//! - [`pick`] (D02-04): overlap-aware candidate resolution at the presented frame time (in/out
//!   points, visibility, solo, stack order), distinguishing bounding-box, shape/mask coverage,
//!   transparent-alpha holes and effect spread, with writable leaf properties and reverse lookup
//!   from a selected object back to its rendered screen box.
//! - [`selection`] (D02-05): the stable, credential-free `SelectionRef` the user explicitly
//!   shares, its decimal-string web codec and its invalidation on deletion or project replacement,
//!   with zero undo-history steps during browse/pick/highlight/copy/clear.
//! - [`edit`] (D03-02): the shared numeric-bar and Agent edit orchestration — the one `EditPlan`
//!   builder both entry paths call, the structured preview (target, unit, old/new values, affected
//!   range, boundary diffs, single-use `PlanRef`, on-demand control frames), the typed apply with
//!   idempotent request dedup and clean stale-plan refusal, the four independent status slots
//!   (`edit_status`, `refresh_status`, `save_status`, `export_status`) and the typed, confined
//!   save/reopen/export. Portable (native and wasm32).
//! - [`cache`] (D03-03): the bounded incremental frame cache — presented frames reused across the
//!   revision an edit bumps, invalidated by the edit's `dirty_spans` (unknown: all; confirmed
//!   zero: none; bounded: only the overlapping frames), with every drop accounted.
//! - [`server`] (D02-01, native only): the loopback session server — `viewer.open`, `viewer.frame`,
//!   `viewer.pick`, `selection.get` and `viewer.state` over `127.0.0.1` with an origin allowlist
//!   and a per-session bearer token, headless render that survives a client disconnect (A08); the
//!   D03-02 edit routes (`edit.preview`, `edit.apply`, `edit.undo`, `edit.redo`, `project.save`,
//!   `project.reopen`, `project.export`) and the D03-03 binary-feedback routes (`viewer.frame_region`,
//!   `viewer.frame_diff`, `viewer.cache_stats`, `viewer.cache_purge`) run over the same session.
//!
//! [`effectcraft-viewer-web`]: https://github.com/storytold/effectcraft

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod cache;
pub mod edit;
pub mod error;
pub mod frame;
pub mod geom;
pub mod pick;
pub mod playback;
pub mod selection;

#[cfg(not(target_arch = "wasm32"))]
pub mod server;

pub use cache::{CacheCounters, CacheStatsView, CompSummary, FrameCache, Invalidation, PurgeReport};
pub use edit::{
    ApplyRequest, DiffPosition, EditBaseline, EditOutcome, EditTargetInfo, ExportReport, ExportRequest, FrameSummary, NumericEditRequest, NumericPreview,
    PreparedPlanInfo, ReopenReport, SaveReport, SelectionChange, StatusBoard, StatusSlot, StatusState, ValueDiff, apply_numeric, export_formats,
    export_project, export_to_wire, outcome_to_wire, plan_from_selection, plan_ref_from_wire, plan_ref_to_wire, prepared_info_to_wire, preview_numeric,
    preview_to_wire, receipt_to_wire, redo_numeric, reopen_project, reopen_to_wire, save_project, save_to_wire, target_info, undo_numeric, unit_of,
    validate_selection,
};
pub use error::{MapError, ViewerError};
pub use frame::{PresentedFrame, isolated_layer_alpha, render_frame};
pub use geom::{FrameScope, ViewTransform};
pub use pick::{Basis, Candidate, LayerAlphaProbe, PickRequest, PickResult, WritableProp, pick, pick_point, pick_rect, reverse_lookup, writable_props};
pub use playback::PlaybackState;
pub use selection::SelectionStore;
