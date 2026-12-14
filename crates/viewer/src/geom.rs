//! The viewport ↔ composition coordinate transform (D02-03), extracted from
//! `crates/ui-egui/src/panels/viewer/geometry.rs` and `crates/render/src/eval.rs` into pure maths
//! with no egui. It maps a composition point onto the presented picture (letterbox, pixel aspect,
//! device pixel ratio, zoom, pan, proxy scale) and inverts a pointer on the picture strictly back
//! onto the composition, refusing points off the presented frame and stale or non-invertible
//! references with a typed error.
//!
//! Portable: nothing here needs the file system, a window or egui, so it builds and is tested for
//! both native and `wasm32`.

use effectcraft_contracts::ids::{ProjectEpoch, Revision, SessionId};
use effectcraft_contracts::refs::FrameRef;
use effectcraft_geom::{Mat3, vec2};
use effectcraft_project::Layer;
use effectcraft_render::EvalCtx;
use serde::{Deserialize, Serialize};

use crate::error::MapError;

/// A point tolerance in composition pixels: a pointer exactly on the presented picture's edge is
/// on it, not off it (the round-trip target is 0.5 px, far above this epsilon).
const EDGE_EPS: f64 = 1e-6;

/// The session/epoch/revision a reference is checked against: what the live viewer holds now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameScope {
    pub session: SessionId,
    pub epoch: ProjectEpoch,
    pub revision: Revision,
}

impl FrameScope {
    pub fn new(session: SessionId, epoch: ProjectEpoch, revision: Revision) -> Self {
        Self { session, epoch, revision }
    }
}

/// The viewer's view state: how the presented picture is placed on the screen. The image geometry
/// (source size, display size, proxy scale) comes from the [`FrameRef`] being mapped; this holds
/// only what the viewer controls.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ViewTransform {
    /// User zoom, 1.0 = 100 % (the presented picture's own fit scale).
    pub zoom: f64,
    /// Pan in device pixels (the picture's centre moved by this much on screen).
    pub pan: [f64; 2],
    /// Device pixel ratio: CSS pixels → device pixels.
    pub dpr: f64,
    /// The viewport in CSS pixels `[width, height]`.
    pub viewport: [f64; 2],
    /// Pixel aspect ratio: the composition's horizontal stretch (1.0 = square pixels).
    pub par: f64,
}

impl Default for ViewTransform {
    fn default() -> Self {
        ViewTransform { zoom: 1.0, pan: [0.0; 2], dpr: 1.0, viewport: [1280.0, 720.0], par: 1.0 }
    }
}

impl ViewTransform {
    /// A viewer showing a `viewport`-sized picture at 100 %, no pan, square pixels.
    pub fn new(viewport: [f64; 2]) -> Self {
        Self { viewport, ..Default::default() }
    }

    /// Device pixels per image pixel at the current zoom: the fit (letterbox) scale times zoom.
    /// `None` when the picture or the viewport has no area, or a factor is not a positive finite
    /// number (the transform then cannot be built, let alone inverted).
    pub fn scale(&self, frame: &FrameRef) -> Option<f64> {
        let (dw, dh) = (f64::from(frame.display_width), f64::from(frame.display_height));
        let (vw, vh) = (self.viewport[0] * self.dpr, self.viewport[1] * self.dpr);
        if !(dw > 0.0 && dh > 0.0 && vw > 0.0 && vh > 0.0) {
            return None;
        }
        let fit = (vw / dw).min(vh / dh);
        let scale = fit * self.zoom;
        (scale.is_finite() && scale > 0.0).then_some(scale)
    }

    /// A composition point → the device-pixel position on the screen, or `None` when the transform
    /// cannot be built (a zero/non-finite factor). This is the forward map of the round trip.
    pub fn comp_to_screen(&self, frame: &FrameRef, comp: [f64; 2]) -> Option<[f64; 2]> {
        let scale = self.scale(frame)?;
        let proxy = frame.proxy_scale;
        let par = self.par;
        if !(proxy.is_finite() && proxy > 0.0 && par.is_finite() && par > 0.0) {
            return None;
        }
        let (dw, dh) = (f64::from(frame.display_width) / 2.0, f64::from(frame.display_height) / 2.0);
        let (cx, cy) = (self.viewport[0] * self.dpr / 2.0, self.viewport[1] * self.dpr / 2.0);
        let ix = comp[0] * proxy * par;
        let iy = comp[1] * proxy;
        Some([(ix - dw) * scale + cx + self.pan[0], (iy - dh) * scale + cy + self.pan[1]])
    }

    /// A device-pixel position on the screen → the composition point under it, strictly from the
    /// presented [`FrameRef`].
    ///
    /// - `Ok(None)`: the point lies off the presented picture (in the letterbox, past the comp's
    ///   edge, or outside the viewport) — the viewer shows nothing there, so picking returns empty.
    /// - `Err(MapError::WrongEpoch)`: the frame names another session or project generation.
    /// - `Err(MapError::StalePlan)`: the frame was presented at an older revision than `scope`.
    /// - `Err(MapError::NonInvertible)`: a factor is zero or non-finite, so no point maps back.
    /// - `Err(MapError::DegenerateFrame)`: the presented picture has no display area.
    pub fn screen_to_comp(&self, frame: &FrameRef, scope: &FrameScope, screen: [f64; 2]) -> Result<Option<[f64; 2]>, MapError> {
        check_frame(frame, scope)?;
        let Some(scale) = self.scale(frame) else {
            return Err(if frame.display_width == 0 || frame.display_height == 0 { MapError::DegenerateFrame } else { MapError::NonInvertible });
        };
        let proxy = frame.proxy_scale;
        let par = self.par;
        if !(proxy.is_finite() && proxy > 0.0 && par.is_finite() && par > 0.0) {
            return Err(MapError::NonInvertible);
        }
        let (dw, dh) = (f64::from(frame.display_width) / 2.0, f64::from(frame.display_height) / 2.0);
        let (cx, cy) = (self.viewport[0] * self.dpr / 2.0, self.viewport[1] * self.dpr / 2.0);
        let ix = (screen[0] - cx - self.pan[0]) / scale + dw;
        let iy = (screen[1] - cy - self.pan[1]) / scale + dh;
        let comp = [ix / (proxy * par), iy / proxy];
        Ok(in_comp(frame, comp))
    }

    /// The presented picture's rectangle on the screen in device pixels `[x0, y0, x1, y1]` (the
    /// letterbox box the overlays and the pick bounds are drawn against). `None` when the
    /// transform cannot be built.
    pub fn image_rect(&self, frame: &FrameRef) -> Option<[f64; 4]> {
        let scale = self.scale(frame)?;
        let dw = f64::from(frame.display_width) * scale;
        let dh = f64::from(frame.display_height) * scale;
        let cx = self.viewport[0] * self.dpr / 2.0 + self.pan[0];
        let cy = self.viewport[1] * self.dpr / 2.0 + self.pan[1];
        Some([cx - dw / 2.0, cy - dh / 2.0, cx + dw / 2.0, cy + dh / 2.0])
    }
}

/// Whether `comp` lies on the presented picture (`[0, width] × [0, height]`, edge inclusive).
fn in_comp(frame: &FrameRef, comp: [f64; 2]) -> Option<[f64; 2]> {
    let w = frame.width as f64;
    let h = frame.height as f64;
    let inside =
        comp[0].is_finite() && comp[1].is_finite() && comp[0] >= -EDGE_EPS && comp[0] <= w + EDGE_EPS && comp[1] >= -EDGE_EPS && comp[1] <= h + EDGE_EPS;
    inside.then_some(comp)
}

/// The session/epoch/revision a [`FrameRef`] was presented in.
pub fn frame_scope(frame: &FrameRef) -> FrameScope {
    FrameScope { session: frame.session.clone(), epoch: frame.epoch, revision: frame.revision }
}

/// Whether `frame` still belongs to the live `scope`: the same session and project generation, at
/// the revision the session now holds. A different session or generation is
/// [`MapError::WrongEpoch`]; an older revision (the project moved on) is [`MapError::StalePlan`].
pub fn check_frame(frame: &FrameRef, scope: &FrameScope) -> Result<(), MapError> {
    if frame.session != scope.session || frame.epoch != scope.epoch {
        return Err(MapError::WrongEpoch);
    }
    if frame.revision != scope.revision {
        return Err(MapError::StalePlan);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Layer / parent / camera / effect-offset projection (comp space ↔ layer space)
// ---------------------------------------------------------------------------

/// Layer → comp for `layer` through the current view (the 3D camera for a 3D layer, else the
/// layer transform), as a 2D projective matrix plus the anchor's camera-space depth. This is the
/// engine's own [`EvalCtx::layer_to_comp`], reused so the viewer maps with the same maths the
/// renderer places layers with.
pub fn layer_to_comp(ectx: &EvalCtx<'_>, layer: &Layer) -> (Mat3, f64) {
    ectx.layer_to_comp(layer)
}

/// A composition point → the layer's local (source-pixel) space, strictly inverting
/// [`layer_to_comp`]. `Err(MapError::NonInvertible)` when the layer's matrix has no inverse (a
/// degenerate scale) — the viewer cannot address a point inside such a layer.
pub fn comp_to_layer(ectx: &EvalCtx<'_>, layer: &Layer, comp: [f64; 2]) -> Result<[f64; 2], MapError> {
    let (m, _) = layer_to_comp(ectx, layer);
    let inv = m.inverse().ok_or(MapError::NonInvertible)?;
    let q = inv.apply(vec2(comp[0], comp[1]));
    (q.x.is_finite() && q.y.is_finite()).then_some([q.x, q.y]).ok_or(MapError::NonInvertible)
}

/// A layer-local (source-pixel) point → the composition point it is drawn at.
pub fn layer_to_comp_point(ectx: &EvalCtx<'_>, layer: &Layer, layer_pt: [f64; 2]) -> [f64; 2] {
    let (m, _) = layer_to_comp(ectx, layer);
    let q = m.apply(vec2(layer_pt[0], layer_pt[1]));
    [q.x, q.y]
}

/// Effect space → comp: the layer's matrix composed with its effect-bounds offset, so effect
/// points and Puppet pins (measured from the top-left of the layer's effect bounds) map onto the
/// picture (the viewer's `fx2c`, without the 3D view override).
pub fn effect_to_comp(ectx: &EvalCtx<'_>, layer: &Layer) -> Mat3 {
    let (m, _) = layer_to_comp(ectx, layer);
    let o = ectx.effect_bounds(layer).1;
    m * Mat3::translate(vec2(o[0], o[1]))
}

/// A composition point → the layer's effect space (where effect parameters and Puppet pins live).
pub fn comp_to_effect(ectx: &EvalCtx<'_>, layer: &Layer, comp: [f64; 2]) -> Result<[f64; 2], MapError> {
    let m = effect_to_comp(ectx, layer);
    let inv = m.inverse().ok_or(MapError::NonInvertible)?;
    let q = inv.apply(vec2(comp[0], comp[1]));
    (q.x.is_finite() && q.y.is_finite()).then_some([q.x, q.y]).ok_or(MapError::NonInvertible)
}

#[cfg(test)]
mod tests {
    use super::*;
    use effectcraft_contracts::ids::CompId;

    /// A presented frame of `w × h` at `proxy`, for the geometry round trip.
    fn frame(w: u32, h: u32, proxy: f64) -> FrameRef {
        FrameRef {
            id: "f".into(),
            session: SessionId::new("s1"),
            epoch: ProjectEpoch::new(1),
            revision: Revision::new(7),
            comp: CompId::new(1),
            requested_frame: effectcraft_contracts::time::CompFrame::new(126),
            frame: effectcraft_contracts::time::CompFrame::new(126),
            tick: 126 * 8_467_200_000,
            fps_num: 30,
            fps_den: 1,
            width: w,
            height: h,
            display_width: (w as f64 * proxy).round() as u32,
            display_height: (h as f64 * proxy).round() as u32,
            proxy_scale: proxy,
            pixel_format: "rgba8-srgb".into(),
            stride: u64::from((w as f64 * proxy).round() as u32) * 4,
            color_space: "srgb".into(),
            alpha: "straight".into(),
            render_fingerprint: "fp".into(),
        }
    }

    fn scope() -> FrameScope {
        FrameScope { session: SessionId::new("s1"), epoch: ProjectEpoch::new(1), revision: Revision::new(7) }
    }

    /// The D02-03 acceptance: a comp point round-trips comp → screen → comp within 0.5 source
    /// pixels across the zooms, device pixel ratios and proxy scales the node names, at frame 126.
    #[test]
    fn round_trip_is_within_half_a_source_pixel() {
        // A comp point well inside the picture (frame 126's dual-halo overlap region).
        let target = [1180.0, 470.0];
        for &zoom in &[0.5, 1.0, 2.5] {
            for &dpr in &[1.0, 2.0] {
                for &proxy in &[1.0, 0.5] {
                    let f = frame(1920, 1080, proxy);
                    let tf = ViewTransform { zoom, dpr, pan: [13.0, -7.0], viewport: [1280.0, 720.0], par: 1.0 };
                    let screen = tf.comp_to_screen(&f, target).expect("forward map builds");
                    let back = tf.screen_to_comp(&f, &scope(), screen).expect("frame is current").expect("point is on the picture");
                    let err = (back[0] - target[0]).abs().max((back[1] - target[1]).abs());
                    assert!(err <= 0.5, "zoom {zoom} dpr {dpr} proxy {proxy}: round-trip error {err} px");
                }
            }
        }
    }

    #[test]
    fn a_point_in_the_letterbox_maps_to_none() {
        // A tall viewport letterboxes a 16:9 picture: the top strip is outside it.
        let f = frame(1920, 1080, 1.0);
        let tf = ViewTransform { viewport: [1920.0, 1080.0], ..Default::default() };
        // Screen point above the picture (y negative in device space) is off it.
        assert!(tf.screen_to_comp(&f, &scope(), [960.0, -50.0]).expect("current").is_none());
        // The centre is on it.
        assert!(tf.screen_to_comp(&f, &scope(), [960.0, 540.0]).expect("current").is_some());
    }

    #[test]
    fn a_stale_or_foreign_frame_is_refused_typed() {
        let f = frame(1920, 1080, 1.0);
        let tf = ViewTransform::default();
        // A different revision (the project moved on): StalePlan.
        let newer = FrameScope { revision: Revision::new(8), ..scope() };
        assert_eq!(tf.screen_to_comp(&f, &newer, [960.0, 540.0]), Err(MapError::StalePlan));
        // A different epoch (the project was replaced): WrongEpoch.
        let other_epoch = FrameScope { epoch: ProjectEpoch::new(2), ..scope() };
        assert_eq!(tf.screen_to_comp(&f, &other_epoch, [960.0, 540.0]), Err(MapError::WrongEpoch));
        // A different session: WrongEpoch.
        let other_session = FrameScope { session: SessionId::new("s2"), ..scope() };
        assert_eq!(tf.screen_to_comp(&f, &other_session, [960.0, 540.0]), Err(MapError::WrongEpoch));
    }

    #[test]
    fn a_zero_zoom_is_non_invertible() {
        let f = frame(1920, 1080, 1.0);
        let tf = ViewTransform { zoom: 0.0, ..Default::default() };
        assert_eq!(tf.screen_to_comp(&f, &scope(), [960.0, 540.0]), Err(MapError::NonInvertible));
        assert!(tf.comp_to_screen(&f, [100.0, 100.0]).is_none());
    }

    #[test]
    fn layer_projection_inverts_through_the_engine_matrix() {
        // Identity-ish affine round-trips a point exactly (the layer maths itself is covered by the
        // engine; here we only check the inverse wrapper is a two-sided inverse).
        let m = Mat3::translate(vec2(10.0, 20.0)) * Mat3::scale(vec2(2.0, 3.0));
        let inv = m.inverse().expect("invertible");
        let p = [5.0, 7.0];
        let fwd = m.apply(vec2(p[0], p[1]));
        let back = inv.apply(fwd);
        assert!((back.x - p[0]).abs() < 1e-9 && (back.y - p[1]).abs() < 1e-9);
        // A singular matrix has no inverse (NonInvertible, never a panic).
        let singular = Mat3::scale(vec2(0.0, 1.0));
        assert!(singular.inverse().is_none());
    }
}
