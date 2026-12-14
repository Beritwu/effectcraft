//! The `wasm32` DOM/Canvas glue (D02): the browser side of the lightweight viewer page. It blits
//! the real engine frames it fetches into a `<canvas>` through `CanvasRenderingContext2d` /
//! `ImageData`, and renders the portable view model's playback bar, candidate list and property
//! rows into the DOM. There is no egui/eframe and no handwritten JavaScript or TypeScript here
//! (AGENTS.md Rule 11): everything is Rust, and `wasm-bindgen` generates the JS boundary.
//!
//! The canvas holds a frame at its presented resolution; the page's CSS scales and letterboxes the
//! canvas element for zoom, and [`crate::viewmodel::fit_rect`] gives the overlay rectangles. The
//! selection/highlight overlays are drawn against those rects and never enter the exported frame.

use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{CanvasRenderingContext2d, Document, HtmlCanvasElement, ImageData};

use crate::viewmodel::{CandidateList, PlaybackBar, PreviewRow, PropertyRow, SelectionInfo, StatusBoard, status_lines};

/// The viewer page's canvas: it blits frames and renders the view model's rows into the DOM.
#[wasm_bindgen]
pub struct Viewer {
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    document: Document,
}

/// The methods JavaScript calls across the `wasm-bindgen` boundary: only primitives and byte
/// slices cross it, so the view model's Rust structs stay on the Rust side (the render helpers
/// below turn them into DOM text).
#[wasm_bindgen]
impl Viewer {
    /// Bind a `<canvas>` element (looked up by id) and its 2D context.
    #[wasm_bindgen(constructor)]
    pub fn new(canvas_id: &str) -> Result<Viewer, JsValue> {
        let document = web_sys::window().and_then(|w| w.document()).ok_or_else(|| JsValue::from_str("no document"))?;
        let canvas = document
            .get_element_by_id(canvas_id)
            .ok_or_else(|| JsValue::from_str("no canvas element"))?
            .dyn_into::<HtmlCanvasElement>()
            .map_err(|_| JsValue::from_str("the element is not a canvas"))?;
        let ctx = canvas
            .get_context("2d")
            .map_err(|e| JsValue::from_str(&format_err(&e)))?
            .and_then(|o| o.dyn_into::<CanvasRenderingContext2d>().ok())
            .ok_or_else(|| JsValue::from_str("no 2D context"))?;
        Ok(Viewer { canvas, ctx, document })
    }

    /// The canvas's current width in pixels.
    #[wasm_bindgen(getter)]
    pub fn width(&self) -> u32 {
        self.canvas.width()
    }

    /// The canvas's current height in pixels.
    #[wasm_bindgen(getter)]
    pub fn height(&self) -> u32 {
        self.canvas.height()
    }

    /// Blit one RGBA8 frame (row-major, `width × height`) into the canvas at its presented size.
    /// The page's CSS scales the canvas element for zoom and letterbox; this writes the pixels.
    pub fn show_frame(&self, rgba: &[u8], width: u32, height: u32) -> Result<(), JsValue> {
        self.canvas.set_width(width);
        self.canvas.set_height(height);
        self.ctx.clear_rect(0.0, 0.0, f64::from(width), f64::from(height));
        let image = to_image_data(rgba, width, height)?;
        self.ctx.put_image_data(&image, 0.0, 0.0)?;
        Ok(())
    }

    /// Write `text` into the element with `id` as its text content (creating the element if the
    /// page did not pre-place it). The render helpers below funnel through this.
    pub fn set_text(&self, id: &str, text: &str) -> Result<(), JsValue> {
        let el = match self.document.get_element_by_id(id) {
            Some(el) => el,
            None => {
                let el = self.document.create_element("div")?;
                el.set_id(id);
                let body = self.document.body().ok_or_else(|| JsValue::from_str("no document body"))?;
                body.append_child(&el)?;
                el
            }
        };
        el.set_text_content(Some(text));
        Ok(())
    }
}

/// The Rust-side render helpers: they turn the portable view model's rows into DOM text. They are
/// plain Rust (not across the JS boundary), so they take the view model's structs directly.
impl Viewer {
    /// Render the playback bar's labels into a status element (id `viewer-status`): the frame, the
    /// loop span, the proxy sampling ratio and the actual rate (A02's disclosures).
    pub fn show_playback(&self, status_id: &str, bar: &PlaybackBar) -> Result<(), JsValue> {
        let playing = if bar.playing { "▶ playing" } else { "⏸ paused" };
        let text = format!("frame {}  [{}, {})  {}  {}  {}", bar.frame, bar.loop_start, bar.loop_end, bar.proxy_label(), bar.rate_label(), playing,);
        self.set_text(status_id, &text)
    }

    /// Render a pick's candidate count, ambiguity and the ordered rows into an element (id
    /// `viewer-pick`), so the person can see what is under the point and cycle the highlight.
    pub fn show_candidates(&self, pick_id: &str, list: &CandidateList) -> Result<(), JsValue> {
        let mut text = list.count_label();
        if list.ambiguous {
            text.push_str("  (ambiguous — choose)");
        }
        for (i, row) in list.rows.iter().enumerate() {
            let mark = if list.highlighted == Some(i) { "▶ " } else { "  " };
            let lock = if row.locked { " [locked, read-only]" } else { "" };
            let seed = if row.seed_only { " [footage seed only]" } else { "" };
            text.push_str(&format!("\n{}#{} {} — {}{lock}{seed}", mark, row.layer, row.name, row.basis));
        }
        self.set_text(pick_id, &text)
    }

    /// Render a selection's objects and scope into an element (id `viewer-selection`).
    pub fn show_selection(&self, sel_id: &str, info: &SelectionInfo) -> Result<(), JsValue> {
        let mut text = format!("selection {}  frame {}  {}", info.id, info.frame, info.range_label());
        for o in &info.objects {
            let prop = o.property.as_deref().map_or_else(String::new, |p| format!("/@{p}"));
            text.push_str(&format!("\n  layer {}{prop} — {} ({})", o.layer, o.basis, o.sharing));
        }
        self.set_text(sel_id, &text)
    }

    /// Render leaf property rows into an element (id `viewer-props`): the on-demand inspector.
    pub fn show_properties(&self, props_id: &str, rows: &[PropertyRow]) -> Result<(), JsValue> {
        let mut text = String::new();
        for r in rows {
            let w = if r.writable { "" } else { " (read-only)" };
            text.push_str(&format!("\n{} {} [{}]{}", r.match_id, r.kind, r.path, w));
        }
        self.set_text(props_id, text.trim_start())
    }

    /// Render the four independent status slots into a status element (D03-02: "分别显示修改、
    /// 刷新、保存和导出结果" — edit, refresh, save and export each show their own line; one
    /// failing never overwrites another's result).
    pub fn show_edit_status(&self, status_id: &str, board: &StatusBoard) -> Result<(), JsValue> {
        let mut text = String::new();
        for line in status_lines(board) {
            let rev = line.revision.as_deref().map_or(String::new(), |r| format!(" rev {r}"));
            text.push_str(&format!("\n{}: {}{rev} — {}", line.slot, line.state, line.message));
        }
        self.set_text(status_id, text.trim_start())
    }

    /// Render the shared preview's rows into an element (id `viewer-preview`): the target with
    /// its unit, the range, the affected ranges, the boundary & in-range diffs (old → new), the
    /// plan reference and the warnings. No frame pixels — the default preview reply never ships
    /// a full picture (D03-03).
    pub fn show_preview(&self, preview_id: &str, rows: &[PreviewRow]) -> Result<(), JsValue> {
        let mut text = String::new();
        for r in rows {
            text.push_str(&format!("\n{}: {}", r.label, r.value));
        }
        self.set_text(preview_id, text.trim_start())
    }
}

/// Build an [`ImageData`] from row-major RGBA8 bytes.
fn to_image_data(rgba: &[u8], width: u32, height: u32) -> Result<ImageData, JsValue> {
    let expected = width as usize * height as usize * 4;
    if rgba.len() != expected {
        return Err(JsValue::from_str(&format!("the frame is {} bytes, expected {expected}", rgba.len())));
    }
    ImageData::new_with_u8_clamped_array_and_sh(wasm_bindgen::Clamped(rgba), width, height)
}

/// A `JsValue`'s message as a string (for error reporting; AGENTS.md Rule 15).
fn format_err(e: &JsValue) -> String {
    e.as_string().unwrap_or_else(|| "a canvas error".to_string())
}
