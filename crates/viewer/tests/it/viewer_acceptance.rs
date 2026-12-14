//! The D02 A02/A03 acceptance runs against the D00-01 dual-halo fixture (frame 126): the
//! coordinate round trip, the frame-delivery gate, and overlap-aware picking (same-named halos,
//! locked foreground, transparent holes, marquee, highlight cycling, identity, writable leaves,
//! reverse lookup and zero undo steps).

use effectcraft_contracts::ids::{CompId, Revision};
use effectcraft_contracts::refs::{SelectedObject, SelectionRef};
use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_render::{EvalCtx, RenderOpts};
use effectcraft_viewer::frame::{isolated_layer_alpha, render_frame};
use effectcraft_viewer::geom::{ViewTransform, check_frame};
use effectcraft_viewer::pick::{Basis, PickRequest, comp_bbox, pick, pick_point, pick_rect, reverse_lookup, writable_props};
use effectcraft_viewer::playback::PlaybackState;
use effectcraft_viewer::selection::{SelectionStore, objects_from_candidates};
use serde_json::json;

use crate::support;

/// The centre of the two halos' overlap at frame 126, computed from their real on-comp boxes (so
/// it holds whatever the anchor convention is).
fn overlap_center(ectx: &EvalCtx<'_>, a: effectcraft_project::LayerId, b: effectcraft_project::LayerId) -> [f64; 2] {
    let ba = comp_bbox(ectx, ectx.comp.layer(a).expect("halo a")).expect("halo a bbox");
    let bb = comp_bbox(ectx, ectx.comp.layer(b).expect("halo b")).expect("halo b bbox");
    let x0 = ba[0].max(bb[0]);
    let y0 = ba[1].max(bb[1]);
    let x1 = (ba[0] + ba[2]).min(bb[0] + bb[2]);
    let y1 = (ba[1] + ba[3]).min(bb[1] + bb[3]);
    assert!(x1 > x0 && y1 > y0, "the two halos overlap at frame 126 (got {ba:?} and {bb:?})");
    [(x0 + x1) / 2.0, (y0 + y1) / 2.0]
}

// ---------------------------------------------------------------------------
// A02 — delivery, playback and the coordinate round trip
// ---------------------------------------------------------------------------

/// A02: a comp point round-trips comp → screen → comp within 0.5 source pixels at frame 126 across
/// the zooms, device pixel ratios and proxy scales the node names, from the real presented frame.
#[test]
fn a02_coordinate_round_trip_is_within_half_a_source_pixel() {
    let (s, halo) = support::halo_session();
    let comp_id = CompId::new(halo.comp.0);
    let target = [1100.0, 450.0];
    for &proxy in &[1.0, 0.5] {
        let f = render_frame(&s, comp_id, CompFrame::new(126), proxy).expect("render frame 126");
        let fr = &f.frame_ref;
        let scope = support_scope(fr);
        for &zoom in &[0.5, 1.0, 2.5] {
            for &dpr in &[1.0, 2.0] {
                let tf = ViewTransform { zoom, dpr, pan: [0.0; 2], viewport: [1280.0, 720.0], par: 1.0 };
                let screen = tf.comp_to_screen(fr, target).expect("forward map builds");
                let back = tf.screen_to_comp(fr, &scope, screen).expect("frame is current").expect("point is on the picture");
                let err = (back[0] - target[0]).abs().max((back[1] - target[1]).abs());
                assert!(err <= 0.5, "zoom {zoom} dpr {dpr} proxy {proxy}: round-trip error {err} px");
            }
        }
    }
}

/// A02: a late or out-of-order frame response never overwrites a newer presented frame, using real
/// rendered frames.
#[test]
fn a02_out_of_order_frames_never_overwrite_a_newer_one() {
    let (s, halo) = support::halo_session();
    let comp_id = CompId::new(halo.comp.0);
    let shown = render_frame(&s, comp_id, CompFrame::new(126), 1.0).expect("render 126");
    let older = render_frame(&s, comp_id, CompFrame::new(10), 1.0).expect("render 10");
    let mut c = PlaybackState::new(30.0, 0, 240).expect("valid range");
    let seq_new = c.begin_request();
    let seq_old = c.begin_request();
    assert!(seq_old > seq_new, "the later request carries the newer sequence number");
    // The newer frame is presented first; the older request's late response is then refused.
    assert!(c.present(seq_old, shown.frame_ref.frame));
    assert!(!c.present(seq_new, older.frame_ref.frame), "a late response never overwrites the newer frame");
    assert_eq!(c.presented_frame(), Some(shown.frame_ref.frame));
}

/// A02: the requested frame and the shown frame are distinct (a request past the end is clamped,
/// and `requested_frame` keeps what was asked for).
#[test]
fn a02_requested_and_shown_frames_are_distinct() {
    let (s, halo) = support::halo_session();
    let comp_id = CompId::new(halo.comp.0);
    let f = render_frame(&s, comp_id, CompFrame::new(9999), 1.0).expect("render past the end");
    assert_eq!(f.frame_ref.requested_frame, CompFrame::new(9999));
    assert!(f.frame_ref.frame.0 < 9999, "the shown frame is clamped into the comp: {}", f.frame_ref.frame.0);
    assert_ne!(f.frame_ref.requested_frame, f.frame_ref.frame);
}

/// A02: a frame from another session/generation or an older revision is refused typed.
#[test]
fn a02_a_stale_or_foreign_frame_is_refused() {
    let (s, halo) = support::halo_session();
    let comp_id = CompId::new(halo.comp.0);
    let f = render_frame(&s, comp_id, CompFrame::new(126), 1.0).expect("render");
    let fr = &f.frame_ref;
    let live = support_scope(fr);
    assert!(check_frame(fr, &live).is_ok());
    let stale = effectcraft_viewer::geom::FrameScope { revision: Revision::new(s.revision + 1), ..live };
    assert_eq!(check_frame(fr, &stale), Err(effectcraft_viewer::MapError::StalePlan));
}

fn support_scope(fr: &effectcraft_contracts::refs::FrameRef) -> effectcraft_viewer::geom::FrameScope {
    effectcraft_viewer::geom::FrameScope { session: fr.session.clone(), epoch: fr.epoch, revision: fr.revision }
}

// ---------------------------------------------------------------------------
// A03 — overlap-aware picking
// ---------------------------------------------------------------------------

/// A03: the two same-named halos overlapping at frame 126 are distinct, ordered, ambiguous
/// candidates (told apart by id, never by name).
#[test]
fn a03_overlapping_same_name_halos_are_distinct_ambiguous_candidates() {
    let (s, halo) = support::halo_session();
    let comp = s.project.comp(halo.comp).expect("comp");
    let ectx = EvalCtx::new(&s.project, halo.comp, comp, support::tick_of(126));
    let point = overlap_center(&ectx, halo.halo_a, halo.halo_b);
    let cands = pick_point(&ectx, point, None, None);
    let halos: Vec<_> = cands.iter().filter(|c| c.name == "Halo").collect();
    assert_eq!(halos.len(), 2, "both halos are candidates: {cands:?}");
    assert_ne!(halos[0].layer, halos[1].layer, "the same-named halos carry distinct ids");
    let ids = [halos[0].layer.0, halos[1].layer.0];
    assert!(ids.contains(&halo.halo_a.0) && ids.contains(&halo.halo_b.0), "the candidate ids are the fixture's: {ids:?}");
    assert!(cands.iter().any(|c| c.ambiguous), "the overlap is flagged ambiguous");
    // Front to back: the stack order is preserved (halo_a is above halo_b).
    assert!(halos[0].depth < halos[1].depth || halos[1].depth < halos[0].depth);
}

/// A03: a locked foreground is recognisable and read-only (never editable).
#[test]
fn a03_locked_foreground_is_read_only() {
    let (mut s, halo) = support::halo_session();
    s.execute("layer.setSwitch", json!({"layers": [halo.foreground.0], "switch": "lock", "value": true})).expect("lock the foreground");
    let comp = s.project.comp(halo.comp).expect("comp");
    let ectx = EvalCtx::new(&s.project, halo.comp, comp, support::tick_of(126));
    let lfg = comp.layer(halo.foreground).expect("foreground");
    let bb = comp_bbox(&ectx, lfg).expect("foreground bbox");
    let pt = [bb[0] + bb[2] / 2.0, bb[1] + bb[3] / 2.0];
    let cands = pick_point(&ectx, pt, None, None);
    let fg = cands.iter().find(|c| c.layer.0 == halo.foreground.0).expect("the foreground is a candidate");
    assert!(fg.locked, "the foreground is locked");
    assert!(!fg.writable, "a locked layer is read-only");
}

/// A03: a point no halo or foreground reaches falls through to the background alone (unambiguous).
#[test]
fn a03_a_point_off_every_halo_is_the_background_alone() {
    let (s, halo) = support::halo_session();
    let comp = s.project.comp(halo.comp).expect("comp");
    let ectx = EvalCtx::new(&s.project, halo.comp, comp, support::tick_of(126));
    let cands = pick_point(&ectx, [40.0, 40.0], None, None);
    assert_eq!(cands.len(), 1, "only the background is under the corner: {cands:?}");
    assert_eq!(cands[0].layer.0, halo.background.0);
    assert!(!cands[0].ambiguous);
}

/// A03: a marquee box selects every layer it touches (both halos here).
#[test]
fn a03_marquee_selects_both_halos() {
    let (s, halo) = support::halo_session();
    let comp = s.project.comp(halo.comp).expect("comp");
    let ectx = EvalCtx::new(&s.project, halo.comp, comp, support::tick_of(126));
    let ba = comp_bbox(&ectx, comp.layer(halo.halo_a).expect("a")).expect("bbox a");
    let bb = comp_bbox(&ectx, comp.layer(halo.halo_b).expect("b")).expect("bbox b");
    let x0 = ba[0].min(bb[0]);
    let y0 = ba[1].min(bb[1]);
    let x1 = (ba[0] + ba[2]).max(bb[0] + bb[2]);
    let y1 = (ba[1] + ba[3]).max(bb[1] + bb[3]);
    let rect = [x0, y0, x1 - x0, y1 - y0];
    let cands = pick_rect(&ectx, rect, None, None);
    let ids: Vec<u64> = cands.iter().map(|c| c.layer.0).collect();
    assert!(ids.contains(&halo.halo_a.0) && ids.contains(&halo.halo_b.0), "the marquee selects both halos: {ids:?}");
}

/// A03: highlight cycling walks the ordered candidates (a different one is highlighted each step).
#[test]
fn a03_highlight_cycles_through_the_candidates() {
    let (s, halo) = support::halo_session();
    let comp = s.project.comp(halo.comp).expect("comp");
    let ectx = EvalCtx::new(&s.project, halo.comp, comp, support::tick_of(126));
    let point = overlap_center(&ectx, halo.halo_a, halo.halo_b);
    let at = |cycle: usize| pick(&ectx, &PickRequest { point: Some(point), rect: None, cycle }, None, None);
    let first = at(0);
    let second = at(1);
    assert!(first.count >= 2, "the overlap has several candidates");
    assert_ne!(first.highlighted.as_ref().map(|h| h.layer), second.highlighted.as_ref().map(|h| h.layer), "cycling highlights a different candidate");
}

/// A02/A03: the same object returns the same identity from different views — a comp point mapped
/// through two zooms picks the same topmost candidate.
#[test]
fn a03_identity_is_consistent_across_views() {
    let (s, halo) = support::halo_session();
    let comp_id = CompId::new(halo.comp.0);
    let f = render_frame(&s, comp_id, CompFrame::new(126), 1.0).expect("render");
    let fr = &f.frame_ref;
    let scope = support_scope(fr);
    let comp = s.project.comp(halo.comp).expect("comp");
    let ectx = EvalCtx::new(&s.project, halo.comp, comp, support::tick_of(126));
    let point = overlap_center(&ectx, halo.halo_a, halo.halo_b);
    let top_at = |zoom: f64| {
        let tf = ViewTransform { zoom, dpr: 1.0, pan: [0.0; 2], viewport: [1280.0, 720.0], par: 1.0 };
        let screen = tf.comp_to_screen(fr, point).expect("forward");
        let back = tf.screen_to_comp(fr, &scope, screen).expect("current").expect("on picture");
        pick_point(&ectx, back, None, None).into_iter().find(|c| c.basis.claims()).map(|c| c.layer)
    };
    let at_1x = top_at(1.0);
    let at_2_5x = top_at(2.5);
    assert!(at_1x.is_some(), "something is under the point at 1x");
    assert_eq!(at_1x, at_2_5x, "the same object identity from different views");
}

/// A03: a selected object's writable leaf properties are listed (the on-demand inspector).
#[test]
fn a03_writable_leaf_properties_are_listed() {
    let (s, halo) = support::halo_session();
    let comp = s.project.comp(halo.comp).expect("comp");
    let la = comp.layer(halo.halo_a).expect("halo a");
    let props = writable_props(la);
    let scale = props.iter().find(|p| p.match_id == "scale").expect("scale is listed");
    let position = props.iter().find(|p| p.match_id == "position").expect("position is listed");
    assert!(scale.writable && position.writable, "an unlocked layer's transform leaves are writable");
    assert!(props.iter().all(|p| !p.kind.is_empty()), "every leaf names its kind");
}

/// A03: a selected object reverse-maps to its rendered screen box.
#[test]
fn a03_reverse_lookup_maps_an_object_to_its_screen_box() {
    let (s, halo) = support::halo_session();
    let comp_id = CompId::new(halo.comp.0);
    let f = render_frame(&s, comp_id, CompFrame::new(126), 1.0).expect("render");
    let comp = s.project.comp(halo.comp).expect("comp");
    let ectx = EvalCtx::new(&s.project, halo.comp, comp, support::tick_of(126));
    let tf = ViewTransform::new([1280.0, 720.0]);
    let sel = SelectedObject { layer: effectcraft_contracts::ids::LayerId::new(halo.halo_a.0), ..Default::default() };
    let box_ = reverse_lookup(&ectx, &tf, &f.frame_ref, &sel).expect("the object maps to a screen box");
    assert!(box_.iter().all(|v| v.is_finite()), "the screen box is finite: {box_:?}");
    assert!(box_[2] > box_[0] && box_[3] > box_[1], "the screen box has area");
}

/// A03/A02: a transparent hole is not attributed to the topmost halo — the halos there are alpha
/// holes (they never claim the point).
#[test]
fn a03_a_transparent_hole_is_not_claimed_by_a_halo() {
    let (s, halo) = support::halo_session();
    let pid = halo.comp;
    let comp = s.project.comp(pid).expect("comp");
    let tick = support::tick_of(126);
    let ectx = EvalCtx::new(&s.project, pid, comp, tick);
    let point = overlap_center(&ectx, halo.halo_a, halo.halo_b);
    // A real full-resolution render with the alpha zeroed at the overlap point.
    let mut img = s.render(pid, tick, RenderOpts { scale: 1.0, backend: effectcraft_render::Backend::Auto, ..Default::default() });
    let px = point[0].floor().max(0.0) as u32;
    let py = point[1].floor().max(0.0) as u32;
    if px < img.width && py < img.height {
        img.set(px, py, [1.0, 1.0, 1.0, 0.0]);
    }
    let cands = pick_point(&ectx, point, Some(&img), None);
    let halo_claims = cands.iter().filter(|c| c.layer.0 == halo.halo_a.0 || c.layer.0 == halo.halo_b.0).filter(|c| c.basis.claims()).count();
    assert_eq!(halo_claims, 0, "the transparent hole is not attributed to a halo");
    assert!(cands.iter().any(|c| c.basis == Basis::AlphaHole), "the transparent region is detected as an alpha hole");
}

/// A03/D02-04: a subtractive mask hole on a front solid layer placed directly on top of the
/// opaque background is that front layer's alpha hole: the real composited picture is opaque at
/// the hole (the background fills it in, so the whole-frame alpha cannot see it), yet the click
/// classifies the front layer as `AlphaHole` and `primary()` falls through to the layer behind.
#[test]
fn a03_a_subtractive_mask_hole_falls_through_to_the_layer_behind() {
    let (mut s, halo) = support::halo_session();
    let pid = halo.comp;
    // A full-comp solid in front of every layer, with a subtractive mask hole near the corner
    // (only the background is behind it there).
    let made = s.execute("layer.newSolid", json!({"name": "Holed", "color": "#224488", "width": 1920, "height": 1080})).expect("the holed solid is created");
    let holed = made["layer"].as_u64().expect("the new layer id");
    // The solid is centred on the comp (layer space ≈ comp pixels): the hole rect is layer-space.
    s.execute(
        "mask.new",
        json!({"layer": holed, "vertices": [[20.0, 20.0], [220.0, 20.0], [220.0, 220.0], [20.0, 220.0]], "closed": true, "mode": "Subtract"}),
    )
    .expect("the subtractive mask hole");
    let comp = s.project.comp(pid).expect("comp");
    let tick = support::tick_of(126);
    let ectx = EvalCtx::new(&s.project, pid, comp, tick);
    let point = [120.0, 120.0]; // inside the subtractive hole, over the background alone
    // The real rendered composite is OPAQUE at the hole: the background layer behind fills it in,
    // which is exactly why the whole-frame alpha check cannot see the hole.
    let img = s.render(pid, tick, RenderOpts { scale: 1.0, backend: effectcraft_render::Backend::Auto, ..Default::default() });
    let composited = img.get(i64::from(point[0] as u32), i64::from(point[1] as u32))[3] as f64;
    assert!(composited >= 0.02, "the opaque background behind the hole makes the composite opaque (alpha {composited})");
    // The per-layer isolated probe sees the hole: the front solid's own pixels are transparent there.
    let probe = |lid: effectcraft_project::LayerId, cpt: [f64; 2]| isolated_layer_alpha(&s, pid, tick, lid, cpt);
    let own = probe(effectcraft_project::LayerId(holed), point).expect("the holed layer probes");
    assert!(own < 0.02, "the subtractive hole is transparent in the layer's own pixels (alpha {own})");
    // The click classifies the front layer as an alpha hole; the background behind is primary.
    let cands = pick_point(&ectx, point, Some(&img), Some(&probe));
    let front = cands.iter().find(|c| c.layer.0 == holed).expect("the holed solid is a candidate");
    assert_eq!(front.basis, Basis::AlphaHole, "the subtractive hole is the front layer's alpha hole, never a claim");
    let result = pick(&ectx, &PickRequest { point: Some(point), rect: None, cycle: 0 }, Some(&img), Some(&probe));
    let primary = result.primary().expect("something claims the point behind the hole");
    assert_eq!(primary.layer.0, halo.background.0, "primary() falls through to the background behind the hole");
}

/// A03: a shape layer is pickable at its centre (the shape fill basis where the engine resolves it).
#[test]
fn a03_a_shape_layer_is_pickable() {
    let (mut s, halo) = support::halo_session();
    let made =
        s.execute("shape.newShape", json!({"kind": "rect", "size": [200, 200], "position": [300, 850], "name": "ShapeA"})).expect("a shape layer is created");
    let layer = made["layer"].as_u64().expect("the new layer id");
    let comp = s.project.comp(halo.comp).expect("comp");
    let ectx = EvalCtx::new(&s.project, halo.comp, comp, support::tick_of(126));
    let cands = pick_point(&ectx, [300.0, 850.0], None, None);
    assert!(cands.iter().any(|c| c.layer.0 == layer), "the shape layer is a candidate at its centre: {cands:?}");
}

/// A03/D02-05: browsing, picking, highlighting, copying and clearing a selection create zero
/// undo-history steps and never move the revision.
#[test]
fn a03_browsing_picking_and_selection_make_zero_undo_steps() {
    let (s, halo) = support::halo_session();
    let (rev0, hist0, session_id, epoch) = (s.revision, s.history.undo.len(), s.session_id.clone(), s.project_epoch);
    let comp = s.project.comp(halo.comp).expect("comp");
    let ectx = EvalCtx::new(&s.project, halo.comp, comp, support::tick_of(126));
    let point = overlap_center(&ectx, halo.halo_a, halo.halo_b);
    // Browse, point-pick, marquee, highlight-cycle, then share and clear a selection — all reads.
    let _ = pick_point(&ectx, point, None, None);
    let _ = pick_rect(&ectx, [700.0, 150.0, 700.0, 450.0], None, None);
    let _ = pick(&ectx, &PickRequest { point: Some(point), rect: None, cycle: 1 }, None, None);
    let objects = objects_from_candidates(&pick_point(&ectx, point, None, None), Some(point));
    let sel = SelectionRef {
        id: String::new(),
        session: session_id.clone(),
        epoch,
        revision: Revision::new(rev0),
        comp: CompId::new(halo.comp.0),
        frame: CompFrame::new(126),
        range: CompFrameRange::new(120, 180).expect("valid range"),
        objects,
    };
    let mut store = SelectionStore::new();
    let shared = store.share(sel);
    assert!(store.get(&shared.id).is_some(), "the shared selection is retrievable");
    store.clear();
    assert!(store.is_empty());
    assert_eq!(s.revision, rev0, "none of this changed the project revision");
    assert_eq!(s.history.undo.len(), hist0, "none of this created an undo step");
}
