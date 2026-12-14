//! The EffectCraft lightweight viewer page (node D02, docs/development/D02-viewer/README.md).
//!
//! A pure-Rust `wasm32` canvas viewer over the loopback session server ([`effectcraft-viewer`]'s
//! `server`): it blits the real engine frames it fetches, shows the playback bar and `[start,
//! end)` time range, the overlap candidate list with each hit's basis and ambiguity, and the
//! on-demand leaf property inspector. It is **not** the desktop timeline — no egui, eframe, winit,
//! rfd or cpal, and no handwritten JavaScript or TypeScript (AGENTS.md Rule 11); the browser side
//! is `wasm-bindgen`/`web-sys` over the portable view model in [`viewmodel`].
//!
//! [`viewmodel`] is portable (native and `wasm32`) and carries the testable logic — the time-range
//! selection, the letterbox fit and the domain→row conversions; [`glue`] (`wasm32` only) is the
//! DOM/Canvas binding that renders it.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod viewmodel;

#[cfg(target_arch = "wasm32")]
pub mod glue;

pub use viewmodel::{
    CandidateList, CandidateRow, FrameInfo, NumericBar, ObjectRow, PlaybackBar, PreviewRow, PropertyRow, SelectionInfo, StatusBoard, StatusLine, StatusSlot,
    StatusState, TimeRange, fit_rect, preview_rows, status_lines, value_text,
};
