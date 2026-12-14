//! The EffectCraft lightweight viewer (node D02, docs/development/D02-viewer/README.md).
//!
//! A pure-Rust viewer over the same [`effectcraft_engine::Session`] the desktop app, CLI and MCP
//! server drive: it delivers real engine frames, maps a pointer on a presented frame back onto the
//! composition, resolves overlap-aware pick candidates and writable leaf properties, and hands out
//! stable selection references. Nothing here touches egui, eframe, winit, rfd or cpal (AGENTS.md
//! Rule 11); the browser page ([`effectcraft-viewer-web`]) reuses the portable view model in this
//! crate and adds only `web-sys` DOM/Canvas glue.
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
//! - [`server`] (D02-01, native only): the loopback session server — `viewer.open`, `viewer.frame`,
//!   `viewer.pick`, `selection.get` and `viewer.state` over `127.0.0.1` with an origin allowlist
//!   and a per-session bearer token, headless render that survives a client disconnect (A08).
//!
//! [`effectcraft-viewer-web`]: https://github.com/storytold/effectcraft

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod error;
pub mod frame;
pub mod geom;
pub mod pick;
pub mod playback;
pub mod selection;

#[cfg(not(target_arch = "wasm32"))]
pub mod server;

pub use error::{MapError, ViewerError};
pub use frame::{PresentedFrame, isolated_layer_alpha, render_frame};
pub use geom::{FrameScope, ViewTransform};
pub use pick::{Basis, Candidate, LayerAlphaProbe, PickRequest, PickResult, WritableProp, pick, pick_point, pick_rect, reverse_lookup, writable_props};
pub use playback::PlaybackState;
pub use selection::SelectionStore;
