//! Real-frame delivery (D02-02): render a composition frame through the engine's own renderer and
//! bind the pixels to a [`FrameRef`] that names everything a pointer, an edit plan or a receipt
//! must carry back — the session, project generation, revision, comp, the requested and the shown
//! frame, the exact tick and rational frame rate, the source and display sizes, the proxy sampling
//! ratio, the stride, the colour space and alpha convention, and an opaque fingerprint of the
//! camera and render settings the frame was drawn with.
//!
//! The render reuses [`effectcraft_engine`]'s session renderer (the same footage, expression,
//! layer cache and accelerator the desktop app, CLI and MCP use), so the bytes are the real engine
//! picture, never a stand-in (AGENTS.md Worker rule 1).

use std::hash::{Hash, Hasher};

use effectcraft_contracts::ids::{CompId, Revision, SessionId};
use effectcraft_contracts::refs::FrameRef;
use effectcraft_contracts::time::CompFrame;
use effectcraft_engine::Session;
use effectcraft_engine::raster::Image;
use effectcraft_engine::render::RenderOpts;
use effectcraft_render::{Backend, EvalCtx};
use effectcraft_time::Tick;
use serde::{Deserialize, Serialize};

use crate::error::ViewerError;

/// One presented frame: its [`FrameRef`] and the raw RGBA8 pixels it names (row-major, `stride`
/// bytes per row, straight alpha). The pixels are what the viewer shows; the `FrameRef` is the
/// handle every later request (pick, edit, receipt) is bound to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresentedFrame {
    pub frame_ref: FrameRef,
    /// Raw RGBA8 pixels, `display_width × display_height`, `stride = display_width * 4` bytes/row.
    pub rgba: Vec<u8>,
    /// The delivered picture's size in pixels.
    pub width: u32,
    pub height: u32,
    /// Row stride in bytes.
    pub stride: u64,
}

impl PresentedFrame {
    /// The pixel at `(x, y)` in delivered-picture coordinates, or `None` outside it.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let row = y as usize * self.stride as usize;
        let at = row + x as usize * 4;
        let b = self.rgba.get(at..at + 4)?;
        Some([b[0], b[1], b[2], b[3]])
    }
}

/// Render `comp`'s frame `requested` at `proxy_scale` (1.0 = full resolution) and bind it to a
/// [`FrameRef`]. The frame the engine shows is clamped into the comp's duration; `requested_frame`
/// keeps what was asked for so a request still in flight is distinguishable from the shown one
/// (A02: "区分请求帧与呈现帧").
///
/// # Errors
///
/// [`ViewerError`] when the comp does not exist in the session, or the render produces no picture.
pub fn render_frame(session: &Session, comp: CompId, requested: CompFrame, proxy_scale: f64) -> Result<PresentedFrame, ViewerError> {
    let pid = effectcraft_project::ItemId(comp.0);
    let Some(c) = session.project.comp(pid) else {
        return Err(ViewerError::new(effectcraft_contracts::error::ErrorCode::UnknownTarget, format!("comp {} is not in the session", comp.0)));
    };
    let proxy = if proxy_scale.is_finite() && proxy_scale > 0.0 { proxy_scale } else { 1.0 };
    // The last frame is the last one that starts before the comp ends (the engine's own rule).
    let last = c.frame_rate.frame_at(c.duration - c.frame_duration()).max(0);
    let frame = CompFrame::new(requested.0.clamp(0, last));
    let tick = c.frame_rate.tick_of(frame.0);
    let opts = RenderOpts { scale: proxy, backend: effectcraft_engine::render::Backend::Auto, ..Default::default() };
    let img: Image = session.render(pid, tick, opts);
    if img.is_empty() {
        return Err(ViewerError::new(
            effectcraft_contracts::error::ErrorCode::InsufficientResources,
            format!("the render of comp {} at frame {} produced no picture", comp.0, frame.0),
        ));
    }
    // Composite over the comp background: what the viewer shows, opaque 8-bit RGBA.
    let rgba = img.to_rgba8_over(c.background);
    let width = img.width;
    let height = img.height;
    let stride = u64::from(width) * 4;
    let frame_ref = FrameRef {
        id: frame_id(&session.session_id, comp, frame, session.revision),
        session: session.session_id.clone(),
        epoch: session.project_epoch,
        revision: Revision::new(session.revision),
        comp,
        requested_frame: requested,
        frame,
        tick: tick.0,
        fps_num: c.frame_rate.num,
        fps_den: c.frame_rate.den,
        width: c.width,
        height: c.height,
        display_width: width,
        display_height: height,
        proxy_scale: proxy,
        pixel_format: "rgba8-srgb".to_string(),
        stride,
        color_space: color_space(session),
        alpha: "straight".to_string(),
        render_fingerprint: fingerprint(&opts, c.renderer),
    };
    Ok(PresentedFrame { frame_ref, rgba, width, height, stride })
}

/// A deterministic frame id naming the session, comp, shown frame and revision it belongs to.
fn frame_id(session: &SessionId, comp: CompId, frame: CompFrame, revision: u64) -> String {
    format!("view-{}-{}-{}-{}", session.0, comp.0, frame.0, revision)
}

/// The per-layer isolated alpha probe (D02-04): `layer`'s own straight alpha at the comp point
/// `cpt`, rendered **alone** through the session's renderer — its source, masks and effects, with
/// nothing composited behind — at full resolution. This is what lets a pick see a transparent
/// hole on a front layer (a Subtract mask hole, a transparent footage region) even when an opaque
/// layer renders behind it and the composited picture is opaque there.
///
/// `None` when the comp or the layer cannot be addressed, the layer has no pixels at this time,
/// or its layer matrix cannot map `cpt` back (a degenerate matrix): the caller then falls back to
/// the composited frame's alpha, never to a guess.
pub fn isolated_layer_alpha(
    session: &Session,
    comp: effectcraft_project::ItemId,
    tick: Tick,
    layer: effectcraft_project::LayerId,
    cpt: [f64; 2],
) -> Option<f64> {
    let project = &session.project;
    let comp_ref = project.comp(comp)?;
    let l = comp_ref.layer(layer)?;
    let ectx = EvalCtx::new(project, comp, comp_ref, tick);
    let opts = RenderOpts { scale: 1.0, backend: Backend::Auto, ..Default::default() };
    // The layer's own buffer after source → masks → effects (the renderer's `layer_content`, the
    // same pixels sampleImage reads), from the session's footage host and layer cache.
    let buf = session.renderer(opts).layer_content(&ectx, l)?;
    // The buffer is in comp space for 2D shapes with comp-space effects, otherwise in layer
    // space (the same split the effect host applies); map the comp point into it accordingly.
    let lp = if ectx.effects_in_comp(l) { cpt } else { crate::geom::comp_to_layer(&ectx, l, cpt).ok()? };
    let (px, py) = buf.to_px(lp);
    Some(buf.img.sample_bilinear_clamped(px, py)[3] as f64)
}

/// The project's output colour space name (sRGB unless the project says otherwise).
fn color_space(session: &Session) -> String {
    session.project.settings.output_space.map_or_else(|| "srgb".to_string(), |cs| format!("{cs:?}").to_lowercase())
}

/// An opaque fingerprint of the camera and render settings a frame was drawn with: the render
/// options and the comp's renderer, hashed so two frames match only when drawn the same way.
fn fingerprint(opts: &RenderOpts, renderer: effectcraft_engine::project::Renderer) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // The options are serialized (they are `Serialize`); the comp renderer is a plain enum.
    let opts_json = serde_json::to_string(opts).unwrap_or_else(|_| format!("{opts:?}"));
    opts_json.hash(&mut h);
    format!("{renderer:?}").hash(&mut h);
    format!("{:016x}", h.finish())
}
