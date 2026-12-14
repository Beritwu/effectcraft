//! Overlap-aware picking and reverse object lookup (D02-04), 对照
//! `crates/ui-egui/src/panels/viewer/shapes.rs` and `crates/render/src/shapes.rs`.
//!
//! At the presented frame time it filters candidates by in/out points, visibility, solo and stack
//! order, and distinguishes **why** a point is hit: the layer's bounding region, a shape group's
//! fill, a mask's coverage, a transparent-alpha hole (which falls through rather than claiming the
//! point), or an effect's spread beyond the layer's bounds. It supports point and marquee picks,
//! multi-select, highlight cycling, the candidate count and each object's writable leaf
//! properties, and a reverse lookup from a selected object back to its rendered screen box.
//!
//! Selection and highlight are pure reads: they never edit the project, so browsing, picking,
//! highlighting, copying and clearing a selection produce zero undo-history steps (A03, D02-05).

use effectcraft_contracts::ids::{LayerId as CLayerId, PropertyUid};
use effectcraft_contracts::refs::{FrameRef, SelectedObject};
use effectcraft_geom::vec2;
use effectcraft_keyframe::{ShapePath, Value};
use effectcraft_project::{Comp, GroupKind, Layer, LayerSource, MaskMode};
use effectcraft_raster::Image;
use effectcraft_render::EvalCtx;
use effectcraft_time::Tick;
use serde::{Deserialize, Serialize};

use crate::geom::ViewTransform;

/// The straight alpha below which a pixel — composited or per-layer — counts as a transparent
/// hole that falls through to the layer behind (D02-04: "透明洞…禁止默认归给最上层").
const HOLE_ALPHA: f64 = 0.02;

/// A per-layer alpha probe (D02-04): the layer's own straight alpha at the comp point `cpt`,
/// rendered **in isolation** (source → masks → effects, nothing composited behind), or `None`
/// when the caller cannot probe (a portable build without a session, or a layer without pixels).
/// A probed alpha below [`HOLE_ALPHA`] makes the layer a [`Basis::AlphaHole`] **even when an
/// opaque layer renders behind it** — the composited frame's alpha alone cannot see a hole on a
/// front layer then. The loopback server wires this to [`crate::frame::isolated_layer_alpha`].
pub type LayerAlphaProbe<'a> = &'a dyn Fn(effectcraft_project::LayerId, [f64; 2]) -> Option<f64>;

/// Why a candidate is listed for a point or box (the hit basis a person confirms, D02-04).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Basis {
    /// The point is inside the layer's bounding region (its content box projected to comp space).
    Bounds,
    /// The point is inside a shape group's fill (`shapes::group_at`).
    Shape,
    /// The point is inside a mask's coverage.
    Mask,
    /// The point is inside the layer's bounds but transparent there (a mask hole or zero alpha):
    /// it falls through to the layer behind rather than claiming the point.
    AlphaHole,
    /// The point is outside the content bounds but inside the layer's effect spread (glow, shadow).
    EffectSpread,
}

impl Basis {
    /// Whether this basis is a solid hit (claims the point) rather than a fall-through or a weak
    /// spread. Alpha holes never claim a point by default (A03: "透明洞…禁止默认归给最上层").
    pub fn claims(self) -> bool {
        !matches!(self, Basis::AlphaHole | Basis::EffectSpread)
    }
}

/// One pick candidate: a layer the point or box touches, with its identity, bounds, basis,
/// editability and ambiguity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    /// The layer's identity (never its name or list position: same-named halos stay distinct).
    pub layer: CLayerId,
    pub name: String,
    /// The layer's content bounding box in comp pixels `[x, y, width, height]`.
    pub bbox: [f64; 4],
    pub basis: Basis,
    /// Whether the layer is locked (a locked layer is read-only, never editable, A03).
    pub locked: bool,
    /// Whether the layer can be edited at all (unlocked and carrying writable leaves).
    pub writable: bool,
    /// Stack depth, 0 = frontmost (the order a click cycles through).
    pub depth: usize,
    /// Whether more than one candidate shares this point/box (the caller lets the person choose;
    /// it is never resolved by name or position).
    pub ambiguous: bool,
    /// The layer's pixels come from footage: its internal pixels are a track/mask seed only, never
    /// directly writable without an editable object (D02-04).
    pub footage_seed_only: bool,
}

/// One writable leaf property of a layer (the on-demand property inspector, D02-04).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WritableProp {
    pub property: PropertyUid,
    pub match_id: String,
    /// The value kind (`number`, `color`, …) for the inspector.
    pub kind: String,
    /// The uid path (`@1/@2/@3`) of the leaf.
    pub path: String,
    pub writable: bool,
}

/// A point or marquee pick request, in comp pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickRequest {
    /// A single point `[x, y]`.
    pub point: Option<[f64; 2]>,
    /// A marquee box `[x, y, width, height]`.
    pub rect: Option<[f64; 4]>,
    /// Highlight cycling: which candidate (in depth order) to highlight.
    pub cycle: usize,
}

/// The result of a pick: the ordered candidates, how many, the highlighted one and whether the
/// point is ambiguous (more than one candidate).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickResult {
    pub candidates: Vec<Candidate>,
    pub count: usize,
    pub highlighted: Option<Candidate>,
    pub ambiguous: bool,
}

impl PickResult {
    /// The first candidate that claims the point (skipping alpha holes and effect spread), or
    /// `None` when nothing solid is under it.
    pub fn primary(&self) -> Option<&Candidate> {
        self.candidates.iter().find(|c| c.basis.claims())
    }
}

/// Run a [`PickRequest`] against `ectx`: point or marquee pick, then highlight cycling over the
/// ordered candidates. `image` is the presented frame's pixels and `probe` the per-layer isolated
/// alpha probe, both for transparent-hole detection. The result never edits the project (zero undo
/// steps, D02-05).
pub fn pick(ectx: &EvalCtx<'_>, req: &PickRequest, image: Option<&Image>, probe: Option<LayerAlphaProbe>) -> PickResult {
    let candidates = match (req.point, req.rect) {
        (Some(p), _) => pick_point(ectx, p, image, probe),
        (None, Some(r)) => pick_rect(ectx, r, image, probe),
        (None, None) => vec![],
    };
    let count = candidates.len();
    let ambiguous = count > 1;
    let highlighted = if candidates.is_empty() { None } else { Some(candidates[req.cycle % count].clone()) };
    PickResult { candidates, count, highlighted, ambiguous }
}

/// Visible layers eligible for a hit test at the context time, front to back: active at the time,
/// video switch on, not a camera or light, and soloed while any AV layer is soloed (the renderer's
/// own scope, so the pick matches what is drawn).
fn hit_testable(comp: &Comp, time: Tick) -> Vec<&Layer> {
    let any_solo = comp.layers.iter().any(|l| l.switches.solo && l.source.is_av());
    comp.layers.iter().filter(|l| l.is_active_at(time) && l.switches.video && !l.is_camera() && !l.is_light() && (!any_solo || l.switches.solo)).collect()
}

/// The layer's content bounding box projected to comp space as `[x, y, width, height]` (the
/// axis-aligned box of its transformed content corners). `None` for a layer without pixels.
pub fn comp_bbox(ectx: &EvalCtx<'_>, layer: &Layer) -> Option<[f64; 4]> {
    let quad = comp_quad(ectx, layer)?;
    let xs = [quad[0][0], quad[1][0], quad[2][0], quad[3][0]];
    let ys = [quad[0][1], quad[1][1], quad[2][1], quad[3][1]];
    let (x0, x1) = (xs.iter().cloned().fold(f64::INFINITY, f64::min), xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max));
    let (y0, y1) = (ys.iter().cloned().fold(f64::INFINITY, f64::min), ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max));
    Some([x0, y0, x1 - x0, y1 - y0])
}

/// The layer's content box as a comp-space quad (four corners, clockwise), for the rotated
/// point-in-quad test. `None` when the layer has no pixels or its corners are not finite.
fn comp_quad(ectx: &EvalCtx<'_>, layer: &Layer) -> Option<[[f64; 2]; 4]> {
    let b = effectcraft_render::content_bounds(ectx, layer)?;
    let (m, _) = ectx.layer_to_comp(layer);
    let corners = [[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]];
    let quad = corners.map(|c| {
        let q = m.apply(vec2(c[0], c[1]));
        [q.x, q.y]
    });
    (!quad.iter().flatten().any(|v| !v.is_finite())).then_some(quad)
}

/// Point-in-quad (the viewer's `point_in_quad`, extracted as pure maths): the point is on the same
/// side of every edge.
fn point_in_quad(p: [f64; 2], q: &[[f64; 2]; 4]) -> bool {
    let mut sign = 0.0;
    for i in 0..4 {
        let a = q[i];
        let b = q[(i + 1) % 4];
        let c = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        if c.abs() < 1e-9 {
            continue;
        }
        if sign == 0.0 {
            sign = c.signum();
        } else if c.signum() != sign {
            return false;
        }
    }
    true
}

/// Separating-axis test: does the comp-space quad `q` intersect the axis-aligned box
/// `[x, y, x+w, y+h]`? (A marquee may cross a layer without containing any corner.)
fn quad_intersects_box(q: &[[f64; 2]; 4], x: f64, y: f64, w: f64, h: f64) -> bool {
    let rect = [[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
    let axes = [[1.0, 0.0], [0.0, 1.0]].into_iter().chain((0..4).map(|i| {
        let j = (i + 1) % 4;
        [q[j][1] - q[i][1], q[i][0] - q[j][0]]
    }));
    for axis in axes {
        let project = |p: &[f64; 2]| p[0] * axis[0] + p[1] * axis[1];
        let (qmin, qmax) = q.iter().map(project).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
        let (rmin, rmax) = rect.iter().map(project).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
        if qmax < rmin || rmax < qmin {
            return false;
        }
    }
    true
}

/// Flatten a mask path to a polygon (each cubic segment sampled at four points), for the
/// point-in-mask coverage approximation. Tangents are relative to their vertex (the AE/Lottie
/// model), so the cubic control points are `v[i] + out[i]` and `v[i+1] + in[i+1]`.
fn flatten_path(sp: &ShapePath) -> Vec<[f64; 2]> {
    let n = sp.vertices.len();
    if n == 0 {
        return vec![];
    }
    let segs = if sp.closed { n } else { n.saturating_sub(1) };
    let tangent = |t: &[[f64; 2]], i: usize| t.get(i).copied().unwrap_or([0.0; 2]);
    let mut out = vec![sp.vertices[0]];
    for s in 0..segs {
        let (i, j) = (s, (s + 1) % n);
        let (p0, p3) = (sp.vertices[i], sp.vertices[j]);
        let o = tangent(&sp.out_tangents, i);
        let ino = tangent(&sp.in_tangents, j);
        let p1 = [p0[0] + o[0], p0[1] + o[1]];
        let p2 = [p3[0] + ino[0], p3[1] + ino[1]];
        if p1 == p0 && p2 == p3 {
            out.push(p3);
        } else {
            for k in 1..=4 {
                let t = k as f64 / 4.0;
                let mt = 1.0 - t;
                let x = mt * mt * mt * p0[0] + 3.0 * mt * mt * t * p1[0] + 3.0 * mt * t * t * p2[0] + t * t * t * p3[0];
                let y = mt * mt * mt * p0[1] + 3.0 * mt * mt * t * p1[1] + 3.0 * mt * t * t * p2[1] + t * t * t * p3[1];
                out.push([x, y]);
            }
        }
    }
    out
}

/// Point-in-polygon (ray casting, even-odd) over a flattened path.
fn point_in_polygon(p: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = (poly[i][0], poly[i][1]);
        let (xj, yj) = (poly[j][0], poly[j][1]);
        if (yi > p[1]) != (yj > p[1]) && p[0] < (xj - xi) * (p[1] - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Whether `layer`'s masks cover the layer-space point `lp`, with the mask **mode** honoured
/// exactly as the renderer applies them (`effectcraft_render::masks::apply`): the accumulator
/// starts at 1.0 for a leading Subtract (it removes from an otherwise opaque layer) and 0.0
/// otherwise, and every enabled closed mask combines by its mode — so a Subtract hole reports
/// `false` even though the point is inside the mask's path. `None` when the layer has no enabled
/// closed mask with a mode other than `None` (no mask basis applies). Feather is not modelled
/// (binary per-mask coverage), the same approximation the point-in-mask basis always had.
fn mask_coverage(ectx: &EvalCtx<'_>, layer: &Layer, lp: [f64; 2]) -> Option<bool> {
    let masks = layer.masks()?;
    let closed = |g: &effectcraft_project::PropGroup| matches!(ectx.group_value(layer, g, "path"), Some(Value::Path(sp)) if sp.closed);
    let list: Vec<&effectcraft_project::PropGroup> =
        masks.groups().filter(|g| g.enabled && closed(g) && matches!(g.kind, GroupKind::Mask { mode, .. } if mode != MaskMode::None)).collect();
    if list.is_empty() {
        return None;
    }
    let first_sub = matches!(list[0].kind, GroupKind::Mask { mode: MaskMode::Subtract, .. });
    let mut acc = if first_sub { 1.0 } else { 0.0 };
    let mut first = true;
    for g in list {
        let GroupKind::Mask { mode, inverted, .. } = g.kind else { continue };
        let Some(Value::Path(sp)) = ectx.group_value(layer, g, "path") else { continue };
        let mut cov = if point_in_polygon(lp, &flatten_path(&sp)) { 1.0 } else { 0.0 };
        if inverted {
            cov = 1.0 - cov;
        }
        let op = (ectx.f(layer, g, "opacity", 100.0) / 100.0).clamp(0.0, 1.0);
        let c = cov * op;
        // A leading Intersect/Darken covers like Add (the renderer's own first-mask rule).
        let mode = if first && matches!(mode, MaskMode::Intersect | MaskMode::Darken) { MaskMode::Add } else { mode };
        first = false;
        acc = match mode {
            MaskMode::Add => acc + c - acc * c,
            MaskMode::Subtract => acc * (1.0 - c),
            MaskMode::Intersect => acc * c,
            MaskMode::Lighten => acc.max(c),
            MaskMode::Darken => acc.min(c),
            MaskMode::Difference => (acc - c).abs(),
            MaskMode::None => acc,
        };
    }
    Some(acc >= HOLE_ALPHA)
}

/// The layer's effect spread region in comp space (its effect-bounds domain projected), or `None`
/// when the layer has no enabled effect.
fn effect_quad(ectx: &EvalCtx<'_>, layer: &Layer) -> Option<[[f64; 2]; 4]> {
    let has_effect = layer.effects().is_some_and(|fx| fx.groups().any(|g| g.enabled && matches!(g.kind, GroupKind::Effect { .. })));
    if !has_effect {
        return None;
    }
    let (size, corner) = ectx.effect_bounds(layer);
    let (m, _) = ectx.layer_to_comp(layer);
    let (x0, y0) = (corner[0], corner[1]);
    let corners = [[x0, y0], [x0 + size[0], y0], [x0 + size[0], y0 + size[1]], [x0, y0 + size[1]]];
    let quad = corners.map(|c| {
        let q = m.apply(vec2(c[0], c[1]));
        [q.x, q.y]
    });
    (!quad.iter().flatten().any(|v| !v.is_finite())).then_some(quad)
}

/// Classify why `layer` is a candidate for the comp point `cpt` (layer-space `lp`), given the
/// presented frame's pixels and the per-layer isolated alpha probe when the caller has them for
/// transparent-hole detection.
fn classify(ectx: &EvalCtx<'_>, layer: &Layer, cpt: [f64; 2], lp: [f64; 2], image: Option<&Image>, probe: Option<LayerAlphaProbe>) -> Basis {
    // The layer's own mask coverage decides first: a Subtract (or Intersect) mask cuts a hole
    // even where the composited picture is opaque — an opaque layer behind fills the hole in —
    // so the whole-frame alpha alone cannot see it (D02-04 audit fix).
    if let Some(covered) = mask_coverage(ectx, layer, lp) {
        return match covered {
            false => Basis::AlphaHole,
            true if is_shape_fill(ectx, layer, lp) => Basis::Shape,
            true => Basis::Mask,
        };
    }
    if is_shape_fill(ectx, layer, lp) {
        return Basis::Shape;
    }
    // No mask decides the point: the layer's **own** pixels, isolated from whatever renders
    // behind it, decide a transparent hole; the composited frame is the fallback when no probe
    // is wired (a portable pick without a session renderer).
    if probe.is_some_and(|p| p(layer.id, cpt).is_some_and(|a| a < HOLE_ALPHA)) {
        return Basis::AlphaHole;
    }
    if image.is_some_and(|img| alpha_at(img, cpt) < HOLE_ALPHA) {
        return Basis::AlphaHole;
    }
    Basis::Bounds
}

/// Whether the comp point's layer-space position `lp` is inside a shape group's fill.
fn is_shape_fill(ectx: &EvalCtx<'_>, layer: &Layer, lp: [f64; 2]) -> bool {
    matches!(layer.source, LayerSource::Shape)
        && layer.props.sub("contents").is_some_and(|c| effectcraft_render::shapes::group_at(ectx, layer, c, lp).is_some())
}

/// The straight alpha of the delivered picture at a comp point (0 = fully transparent), or 1 when
/// the point is off the picture. The caller passes the frame's own pixels for hole detection.
fn alpha_at(img: &Image, cpt: [f64; 2]) -> f64 {
    let (x, y) = (cpt[0].floor() as i64, cpt[1].floor() as i64);
    if x < 0 || y < 0 || x >= img.width as i64 || y >= img.height as i64 {
        return 1.0;
    }
    img.get(x, y)[3] as f64
}

/// The candidates under a comp point, front to back (D02-04 point pick). `image` is the presented
/// frame's pixels and `probe` the per-layer isolated alpha probe, for transparent-hole detection.
pub fn pick_point(ectx: &EvalCtx<'_>, point: [f64; 2], image: Option<&Image>, probe: Option<LayerAlphaProbe>) -> Vec<Candidate> {
    let mut out = vec![];
    for (depth, layer) in hit_testable(ectx.comp, ectx.time).into_iter().enumerate() {
        let basis = match basis_for_point(ectx, layer, point, image, probe) {
            Some(b) => b,
            None => continue,
        };
        let Some(bbox) = comp_bbox(ectx, layer) else { continue };
        out.push(candidate(layer, depth, bbox, basis));
    }
    finish(out)
}

/// The basis a point hits `layer` on, or `None` when the point misses it entirely.
fn basis_for_point(ectx: &EvalCtx<'_>, layer: &Layer, point: [f64; 2], image: Option<&Image>, probe: Option<LayerAlphaProbe>) -> Option<Basis> {
    let quad = comp_quad(ectx, layer)?;
    if point_in_quad(point, &quad) {
        return Some(match crate::geom::comp_to_layer(ectx, layer, point) {
            Ok(lp) => classify(ectx, layer, point, lp, image, probe),
            // A degenerate (singular) layer matrix cannot be addressed precisely: report the
            // bounding hit rather than guess a shape/mask basis.
            Err(_) => Basis::Bounds,
        });
    }
    if effect_quad(ectx, layer).is_some_and(|eq| point_in_quad(point, &eq)) {
        return Some(Basis::EffectSpread);
    }
    None
}

/// The candidates a marquee box `[x, y, w, h]` (comp pixels) touches, front to back (D02-04 box
/// pick): every layer whose content quad intersects the box, or whose effect spread does.
pub fn pick_rect(ectx: &EvalCtx<'_>, rect: [f64; 4], image: Option<&Image>, probe: Option<LayerAlphaProbe>) -> Vec<Candidate> {
    let (x, y, w, h) = (rect[0], rect[1], rect[2], rect[3]);
    let mut out = vec![];
    for (depth, layer) in hit_testable(ectx.comp, ectx.time).into_iter().enumerate() {
        let Some(quad) = comp_quad(ectx, layer) else { continue };
        let touches = quad_intersects_box(&quad, x, y, w, h);
        let basis = if touches {
            let centre = [x + w / 2.0, y + h / 2.0];
            match crate::geom::comp_to_layer(ectx, layer, centre) {
                Ok(lp) => classify(ectx, layer, centre, lp, image, probe),
                Err(_) => Basis::Bounds,
            }
        } else if effect_quad(ectx, layer).is_some_and(|eq| quad_intersects_box(&eq, x, y, w, h)) {
            Basis::EffectSpread
        } else {
            continue;
        };
        let Some(bbox) = comp_bbox(ectx, layer) else { continue };
        out.push(candidate(layer, depth, bbox, basis));
    }
    finish(out)
}

/// Build a candidate for `layer`, marking footage-internal pixels as a track/mask seed only.
fn candidate(layer: &Layer, depth: usize, bbox: [f64; 4], basis: Basis) -> Candidate {
    let locked = layer.switches.locked;
    let writable = !locked && !writable_props(layer).is_empty();
    Candidate {
        layer: CLayerId::new(layer.id.0),
        name: layer.name.clone(),
        bbox,
        basis,
        locked,
        writable,
        depth,
        ambiguous: false,
        footage_seed_only: matches!(layer.source, LayerSource::Footage { .. }),
    }
}

/// Flag ambiguity (more than one candidate at this point/box) on every candidate.
fn finish(mut cands: Vec<Candidate>) -> Vec<Candidate> {
    let ambiguous = cands.len() > 1;
    for c in cands.iter_mut() {
        c.ambiguous = ambiguous;
    }
    cands
}

/// The writable leaf properties of `layer` (the on-demand property inspector). A locked layer's
/// properties are all `writable: false` (read-only, A03); static-only properties (header-like
/// values) are listed but not writable.
pub fn writable_props(layer: &Layer) -> Vec<WritableProp> {
    let locked = layer.switches.locked;
    let mut out = vec![];
    layer.props.walk("", &mut |path, prop| {
        out.push(WritableProp {
            property: PropertyUid::new(prop.uid),
            match_id: prop.match_id.clone(),
            kind: value_kind(&prop.value).to_string(),
            path: path.trim_start_matches('@').to_string(),
            writable: !locked && !prop.static_only,
        });
    });
    out
}

/// The value kind name of a property value, for the inspector.
fn value_kind(v: &Value) -> &'static str {
    match v {
        Value::Scalar(_) | Value::Vec2(_) | Value::Vec3(_) => "number",
        Value::Color(_) => "color",
        Value::Bool(_) => "checkbox",
        Value::Enum(_) => "popup",
        Value::Path(_) => "path",
        Value::Text(_) | Value::Str(_) => "text",
        Value::Gradient(_) => "gradient",
        Value::Layer(_) => "layer",
    }
}

/// Reverse lookup: the rendered screen box `[x0, y0, x1, y1]` (device pixels) of a selected
/// object's layer content box, or `None` when the layer has no pixels or the frame cannot map it
/// (D02-04: "从对象反查画面").
pub fn reverse_lookup(ectx: &EvalCtx<'_>, tf: &ViewTransform, frame: &FrameRef, sel: &SelectedObject) -> Option<[f64; 4]> {
    let layer = ectx.comp.layer(effectcraft_project::LayerId(sel.layer.0))?;
    let bbox = comp_bbox(ectx, layer)?;
    let corners = [[bbox[0], bbox[1]], [bbox[0] + bbox[2], bbox[1]], [bbox[0] + bbox[2], bbox[1] + bbox[3]], [bbox[0], bbox[1] + bbox[3]]];
    let mut xs = Vec::with_capacity(4);
    let mut ys = Vec::with_capacity(4);
    for c in corners {
        let s = tf.comp_to_screen(frame, c)?;
        xs.push(s[0]);
        ys.push(s[1]);
    }
    let x0 = xs.iter().cloned().fold(f64::INFINITY, f64::min);
    let x1 = xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let y0 = ys.iter().cloned().fold(f64::INFINITY, f64::min);
    let y1 = ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    Some([x0, y0, x1, y1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_in_quad_and_box_intersection_are_pure() {
        let quad = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        assert!(point_in_quad([5.0, 5.0], &quad));
        assert!(!point_in_quad([15.0, 5.0], &quad));
        // A box crossing the quad without containing a corner still intersects.
        assert!(quad_intersects_box(&quad, 8.0, 8.0, 10.0, 10.0));
        assert!(!quad_intersects_box(&quad, 20.0, 20.0, 5.0, 5.0));
    }

    #[test]
    fn a_flattened_rectangular_mask_covers_its_interior() {
        let sp = ShapePath::rect([50.0, 50.0], 100.0, 100.0);
        let poly = flatten_path(&sp);
        assert!(point_in_polygon([50.0, 50.0], &poly));
        assert!(!point_in_polygon([200.0, 200.0], &poly));
    }

    #[test]
    fn value_kinds_are_named() {
        assert_eq!(value_kind(&Value::Scalar(1.0)), "number");
        assert_eq!(value_kind(&Value::Vec3([0.0; 3])), "number");
        assert_eq!(value_kind(&Value::Color([0.0; 4])), "color");
        assert_eq!(value_kind(&Value::Bool(true)), "checkbox");
        assert_eq!(value_kind(&Value::Path(ShapePath::default())), "path");
    }
}
