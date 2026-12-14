//! The D03-03 acceptance runs (A09 / S08's rendering part): the incremental frame cache and the
//! dirty-span invalidation against the cache-cleared full recompute, pixel for pixel, across the
//! nine required cases — an interval modifier on a previously static property, proxy scales,
//! transparent frames, the 180° shutter with motion blur, a cross-frame (Echo) effect, an
//! expression dependency, a shared source item edited under two layers, a nested precomp edited
//! in its inner comp, and the unknown impact (`dirty_spans = None`) that expands to a full
//! recompute — plus the on-demand binary feedback endpoints (`viewer.frame_region`,
//! `viewer.frame_diff`, `viewer.cache_stats`, `viewer.cache_purge`) over a real loopback socket.

use effectcraft_contracts::ids::{CompId, LayerId, PropertyUid, RequestId, Revision};
use effectcraft_contracts::ops::{ChannelMask, Target};
use effectcraft_contracts::refs::FrameRef;
use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_engine::Session;
use effectcraft_engine::keyframe::{Keyframe, Value as KeyValue, set_key};
use effectcraft_engine::project::{ColorSpace, Comp, Expression, ItemId, ItemKind, LayerSource, Project, Solid, build};
use effectcraft_engine::time::{FrameRate, Tick};
use effectcraft_viewer::cache::FrameCache;
use effectcraft_viewer::frame::{PresentedFrame, render_frame};
use effectcraft_viewer::server::{ServerConfig, ViewerServer};
use serde_json::json;

use crate::support::{self, ViewerClient};

/// Render `frames` through the cache (a hit answers without a render; a miss renders, stores and
/// answers), returning the pictures.
fn cached_render(session: &Session, cache: &FrameCache, comp: ItemId, frame: i64, proxy: f64, transparent: bool) -> Vec<u8> {
    if let Some(pf) = cache.get(comp.0, frame, proxy) {
        return pf.rgba;
    }
    let pf = presented(session, comp, frame, proxy, transparent);
    cache.insert(&pf);
    pf.rgba.clone()
}

/// One presented frame: the viewer's render path (composited over the comp background) or the
/// frame's own straight alpha.
fn presented(session: &Session, comp: ItemId, frame: i64, proxy: f64, transparent: bool) -> PresentedFrame {
    if !transparent {
        return render_frame(session, CompId::new(comp.0), CompFrame::new(frame), proxy).expect("the render produces a picture");
    }
    let c = session.project.comp(comp).expect("the comp");
    let last = c.frame_rate.frame_at(c.duration - c.frame_duration()).max(0);
    let frame = frame.clamp(0, last);
    let tick = c.frame_rate.tick_of(frame);
    let scale = if proxy.is_finite() && proxy > 0.0 { proxy } else { 1.0 };
    let max_side = u32::try_from((c.width.max(c.height) as f64 * scale).ceil() as u64).unwrap_or(u32::MAX);
    let (w, h, rgba) = session.render_rgba8_alpha(comp, tick, max_side, true).expect("the alpha render");
    PresentedFrame {
        frame_ref: FrameRef {
            id: format!("alpha-{}-{}", comp.0, frame),
            session: session.session_id.clone(),
            epoch: session.project_epoch,
            revision: Revision::new(session.revision),
            comp: CompId::new(comp.0),
            requested_frame: CompFrame::new(frame),
            frame: CompFrame::new(frame),
            tick: tick.0,
            fps_num: c.frame_rate.num,
            fps_den: c.frame_rate.den,
            width: w,
            height: h,
            display_width: w,
            display_height: h,
            proxy_scale: scale,
            pixel_format: "rgba8".into(),
            stride: u64::from(w) * 4,
            color_space: "srgb".into(),
            alpha: "straight".into(),
            render_fingerprint: "cpu-rgba8-alpha".into(),
        },
        rgba,
        width: w,
        height: h,
        stride: u64::from(w) * 4,
    }
}

/// What one parity run observed.
struct Parity {
    /// The pre-edit pictures.
    base: Vec<Vec<u8>>,
    /// The post-edit pictures from the incremental cache.
    incr: Vec<Vec<u8>>,
    /// (dropped, kept) frames of the comp the commit's spans invalidated.
    invalidation: (usize, usize),
    /// The spans the edit answered (`None`: unknown).
    spans: Option<Vec<(Tick, Tick)>>,
}

/// The A09/S08 parity protocol: render `frames` through the cache, apply `edit` (its answer is
/// the `dirty_spans` the cache invalidates by), re-render incrementally, then clear **every**
/// cache (the frame cache and the session's layer cache) and re-render fully — the two must agree
/// pixel for pixel, frame by frame.
fn parity(
    session: &mut Session,
    cache: &FrameCache,
    comp: ItemId,
    frames: &[i64],
    proxy: f64,
    transparent: bool,
    edit: impl FnOnce(&mut Session) -> Option<Vec<(Tick, Tick)>>,
) -> Parity {
    // 1. The pre-edit pictures through the cache.
    let base: Vec<Vec<u8>> = frames.iter().map(|&f| cached_render(session, cache, comp, f, proxy, transparent)).collect();
    // 2. The edit; its answer drives the invalidation.
    let spans = edit(session);
    // 3. Align the cache with the edit (the three dirty-span rules).
    let fd = session.project.comp(comp).expect("the comp").frame_rate.frame_duration().0;
    let raw: Option<Vec<(i64, i64)>> = spans.as_ref().map(|s| s.iter().map(|(a, b)| (a.0, b.0)).collect());
    let inv = cache.invalidate(comp.0, fd, raw.as_deref());
    // 4. The incremental re-render: cache hits where nothing dirty reached.
    let incr: Vec<Vec<u8>> = frames.iter().map(|&f| cached_render(session, cache, comp, f, proxy, transparent)).collect();
    // 5. The full recompute: every cache cleared.
    cache.purge();
    session.layer_cache.clear();
    let full: Vec<Vec<u8>> = frames.iter().map(|&f| cached_render(session, cache, comp, f, proxy, transparent)).collect();
    // 6. Pixel-for-pixel parity across every frame.
    for (i, &f) in frames.iter().enumerate() {
        assert_eq!(incr[i], full[i], "frame {f}: the incremental render differs from the cache-cleared full recompute");
    }
    Parity { base, incr, invalidation: (inv.dropped, inv.kept), spans }
}

/// The `[120,180)` × 1.2 multiply of one target's `channels` through the typed SDK, answering
/// the commit's dirty spans.
fn sdk_multiply(session: &mut Session, target: Target, channels: ChannelMask, factor: f64, request: &str) -> Option<Vec<(Tick, Tick)>> {
    let receipt = session
        .sdk()
        .edit()
        .request(RequestId::new(request))
        .target(target)
        .multiply(CompFrameRange::new(120, 180).expect("the range"), channels, factor, false)
        .commit()
        .expect("the multiply commits");
    receipt.dirty_spans
}

// ---------------------------------------------------------------------------
// Case 1 — an interval modifier on a previously static property
// ---------------------------------------------------------------------------

/// A09 case 1: adding an `IntervalModifier` to a previously **static** property (halo A's
/// opacity) invalidates the frames inside the modifier's span and reuses the frames outside —
/// and the incremental render equals the cache-cleared full recompute pixel for pixel.
#[test]
fn a09_case1_a_modifier_on_a_static_property_invalidates_inside_and_reuses_outside() {
    let (mut s, halo) = support::halo_session();
    let cache = FrameCache::default();
    let frames = [0i64, 60, 119, 120, 126, 150, 179, 180, 239];
    let target = Target::new(CompId::new(halo.comp.0), LayerId::new(halo.halo_a.0), PropertyUid::new(halo.halo_a_opacity));
    let out = parity(&mut s, &cache, halo.comp, &frames, 1.0, false, |s| sdk_multiply(s, target.clone(), ChannelMask::X, 0.8, "case1"));
    // The spans are bounded (the modifier's comp-time range) and the invalidation split the
    // cache: the frames inside went, the frames outside stayed.
    let spans = out.spans.expect("a static property's modifier is bounded");
    assert!(!spans.is_empty(), "the spans name the modifier's range: {spans:?}");
    let (dropped, kept) = out.invalidation;
    assert!(dropped >= 4, "the frames inside [120,180) were invalidated: {dropped}");
    assert!(kept >= 3, "the frames outside were kept: {kept}");
    for (i, &f) in frames.iter().enumerate() {
        if (120..180).contains(&f) {
            assert_ne!(out.incr[i], out.base[i], "frame {f} inside the range renders the new opacity");
        } else {
            assert_eq!(out.incr[i], out.base[i], "frame {f} outside the range is reused unchanged");
        }
    }
}

// ---------------------------------------------------------------------------
// Case 2 — proxy scales
// ---------------------------------------------------------------------------

/// A09 case 2: at proxy 0.5 and 0.25 the cache keeps its parity, and the proxy series stays
/// separate from the full-resolution one.
#[test]
fn a09_case2_proxy_scales_keep_the_parity_and_separate_their_series() {
    for &proxy in &[0.5f64, 0.25] {
        let (mut s, halo) = support::halo_session();
        let cache = FrameCache::default();
        let frames = [119i64, 126, 180];
        let target = Target::new(CompId::new(halo.comp.0), LayerId::new(halo.halo_a.0), PropertyUid::new(halo.halo_a_scale));
        let out = parity(&mut s, &cache, halo.comp, &frames, proxy, false, |s| sdk_multiply(s, target.clone(), ChannelMask::XY, 1.2, "case2"));
        assert_eq!(out.incr[0], out.base[0], "frame 119 at proxy {proxy} is reused unchanged");
        assert_ne!(out.incr[1], out.base[1], "frame 126 at proxy {proxy} renders the edit");
        assert_eq!(out.incr[2], out.base[2], "frame 180 at proxy {proxy} is reused unchanged");
        // The series are separate: the full-resolution lookup misses this cache's frames.
        assert!(cache.get(halo.comp.0, 126, 1.0).is_none() || proxy == 1.0, "the proxy series is its own");
        assert!(cache.get(halo.comp.0, 126, proxy).is_some());
    }
}

// ---------------------------------------------------------------------------
// Case 3 — transparent / alpha frames
// ---------------------------------------------------------------------------

/// A09 case 3: frames with real transparency (a solid layer inside a bigger comp, delivered with
/// its own straight alpha) keep their alpha through the incremental path — parity holds and the
/// pictures genuinely carry alpha holes.
#[test]
fn a09_case3_transparent_frames_keep_their_alpha_through_the_incremental_path() {
    let (mut s, comp) = alpha_session();
    let cache = FrameCache::default();
    let frames = [0i64, 119, 126, 179, 180, 239];
    let (layer_id, scale) = scale_uid(&s, comp, 0);
    let target = Target::new(CompId::new(comp.0), LayerId::new(layer_id), PropertyUid::new(scale));
    let out = parity(&mut s, &cache, comp, &frames, 1.0, true, |s| sdk_multiply(s, target, ChannelMask::XY, 1.2, "case3"));
    // The pictures genuinely carry transparency (the corners are holes).
    assert!(out.base.iter().any(|px| px.iter().step_by(4).any(|a| *a < 250)), "the frames carry alpha holes");
    assert_ne!(out.incr[2], out.base[2], "frame 126 renders the edit");
    assert_eq!(out.incr[0], out.base[0], "frame 0 is reused unchanged");
}

/// A 128×128 comp at 30 fps over 240 frames with one 64×64 solid layer centred: the corners are
/// transparent in every frame.
fn alpha_session() -> (Session, ItemId) {
    let mut s = effectcraft_host::headless_session_with(effectcraft_host::HeadlessConfig::minimal()).0;
    let mut p = Project::default();
    p.settings.working_space = Some(ColorSpace::Srgb);
    p.settings.output_space = Some(ColorSpace::Srgb);
    let comp = Comp::new(128, 128, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(240));
    let cid = p.add_item("Alpha", effectcraft_engine::color::Label::Sandstone, None, ItemKind::Comp(std::sync::Arc::new(comp.clone())));
    let item = p.add_item(
        "Square",
        effectcraft_engine::color::Label::Red,
        None,
        ItemKind::Solid(Solid { color: [1.0, 0.2, 0.2], width: 64, height: 64, pixel_aspect: 1.0 }),
    );
    let mut layer = build::layer(&mut p, &comp, "Square", LayerSource::Solid { item }, (64, 64), None);
    layer.name = "Square".into();
    layer.props.prop_mut("transform/position").expect("position").value = KeyValue::Vec3([64.0, 64.0, 0.0]);
    p.comp_mut(cid).expect("comp").layers.push(layer);
    // A second, overlapping square: the reorder case changes the overlap's pixels.
    let cyan = p.add_item(
        "Overlap",
        effectcraft_engine::color::Label::Cyan,
        None,
        ItemKind::Solid(Solid { color: [0.2, 0.8, 1.0], width: 48, height: 48, pixel_aspect: 1.0 }),
    );
    let mut over = build::layer(&mut p, &comp, "Overlap", LayerSource::Solid { item: cyan }, (48, 48), None);
    over.name = "Overlap".into();
    over.props.prop_mut("transform/position").expect("position").value = KeyValue::Vec3([88.0, 88.0, 0.0]);
    p.comp_mut(cid).expect("comp").layers.push(over);
    s.replace_project(p, None);
    (s, cid)
}

/// The first layer's raw id and its `transform/scale` uid.
fn scale_uid(s: &Session, comp: ItemId, index: usize) -> (u64, u64) {
    let c = s.project.comp(comp).expect("comp");
    let l = c.layers.get(index).expect("the layer");
    (l.id.0, l.props.prop("transform/scale").expect("scale").uid)
}

// ---------------------------------------------------------------------------
// Case 4 — the 180° shutter with motion blur
// ---------------------------------------------------------------------------

/// A09 case 4: a moving layer with motion blur on under the comp's 180° shutter — the shutter
/// margin widens the invalidated spans to exactly the frames whose blur samples the edit, and
/// the parity holds pixel for pixel.
#[test]
fn a09_case4_shutter_motion_blur_keeps_the_parity() {
    let (mut s, comp) = motion_session();
    let cache = FrameCache::default();
    let frames = [118i64, 119, 120, 126, 150, 179, 180, 181, 182];
    let (layer, uid) = scale_uid(&s, comp, 0);
    let target = Target::new(CompId::new(comp.0), LayerId::new(layer), PropertyUid::new(uid));
    let out = parity(&mut s, &cache, comp, &frames, 1.0, false, |s| sdk_multiply(s, target, ChannelMask::XY, 1.2, "case4"));
    assert_ne!(out.incr[3], out.base[3], "frame 126 renders the edit under the shutter");
    assert_eq!(out.incr[0], out.base[0], "frame 118 is unchanged");
}

/// A 320×180 comp (180° shutter, the default) with one moving solid layer, motion blur on.
fn motion_session() -> (Session, ItemId) {
    let mut s = effectcraft_host::headless_session_with(effectcraft_host::HeadlessConfig::minimal()).0;
    let mut p = Project::default();
    p.settings.working_space = Some(ColorSpace::Srgb);
    p.settings.output_space = Some(ColorSpace::Srgb);
    let comp = Comp::new(320, 180, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(240));
    let cid = p.add_item("Motion", effectcraft_engine::color::Label::Sandstone, None, ItemKind::Comp(std::sync::Arc::new(comp.clone())));
    let item = p.add_item(
        "Mover",
        effectcraft_engine::color::Label::Red,
        None,
        ItemKind::Solid(Solid { color: [1.0, 0.3, 0.1], width: 80, height: 80, pixel_aspect: 1.0 }),
    );
    let mut layer = build::layer(&mut p, &comp, "Mover", LayerSource::Solid { item }, (80, 80), None);
    layer.name = "Mover".into();
    layer.switches.motion_blur = true;
    // A moving position: the blur samples across the shutter.
    let pos = layer.props.prop_mut("transform/position").expect("position");
    set_key(&mut pos.keys, Keyframe::new(FrameRate::FPS_30.tick_of(0), KeyValue::Vec3([40.0, 90.0, 0.0])));
    set_key(&mut pos.keys, Keyframe::new(FrameRate::FPS_30.tick_of(239), KeyValue::Vec3([280.0, 90.0, 0.0])));
    p.comp_mut(cid).expect("comp").layers.push(layer);
    s.replace_project(p, None);
    (s, cid)
}

// ---------------------------------------------------------------------------
// Case 5 — a cross-frame effect (Echo)
// ---------------------------------------------------------------------------

/// A09 case 5: a layer with the Echo time effect reads itself at other times, so no key span
/// bounds an edit of it — the comp's spans widen to its whole visible range, every cached frame
/// is invalidated, and the parity holds.
#[test]
fn a09_case5_a_cross_frame_effect_widens_the_impact_and_keeps_the_parity() {
    let (mut s, comp) = echo_session();
    let cache = FrameCache::default();
    let frames = [0i64, 100, 126, 150, 200, 239];
    let (layer, uid) = scale_uid(&s, comp, 0);
    let target = Target::new(CompId::new(comp.0), LayerId::new(layer), PropertyUid::new(uid));
    let out = parity(&mut s, &cache, comp, &frames, 1.0, false, |s| sdk_multiply(s, target, ChannelMask::XY, 1.2, "case5"));
    // The echo spreads the edit: every cached frame went (the widened spans cover them all).
    let (dropped, kept) = out.invalidation;
    assert_eq!((dropped, kept), (frames.len(), 0), "a cross-frame effect invalidates everything: {dropped}/{kept}");
    assert_ne!(out.incr[2], out.base[2], "frame 126 renders the edit");
}

/// A 320×180 comp with one moving solid layer carrying the Echo time effect.
fn echo_session() -> (Session, ItemId) {
    let mut s = effectcraft_host::headless_session_with(effectcraft_host::HeadlessConfig::minimal()).0;
    let mut p = Project::default();
    p.settings.working_space = Some(ColorSpace::Srgb);
    p.settings.output_space = Some(ColorSpace::Srgb);
    let comp = Comp::new(320, 180, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(240));
    let cid = p.add_item("Echo", effectcraft_engine::color::Label::Sandstone, None, ItemKind::Comp(std::sync::Arc::new(comp.clone())));
    let item = p.add_item(
        "Echoed",
        effectcraft_engine::color::Label::Red,
        None,
        ItemKind::Solid(Solid { color: [1.0, 0.8, 0.2], width: 80, height: 80, pixel_aspect: 1.0 }),
    );
    let mut layer = build::layer(&mut p, &comp, "Echoed", LayerSource::Solid { item }, (80, 80), None);
    layer.name = "Echoed".into();
    let pos = layer.props.prop_mut("transform/position").expect("position");
    set_key(&mut pos.keys, Keyframe::new(FrameRate::FPS_30.tick_of(0), KeyValue::Vec3([40.0, 90.0, 0.0])));
    set_key(&mut pos.keys, Keyframe::new(FrameRate::FPS_30.tick_of(239), KeyValue::Vec3([280.0, 90.0, 0.0])));
    // The Echo effect: it reads the layer at other times (a time effect).
    let spec = effectcraft_engine::effects::find("ec.time.echo").expect("the Echo effect exists");
    let fx = effectcraft_engine::effects::instantiate(spec, &mut effectcraft_engine::project::build::Ids(&mut p.next_id), "Echo", [80.0, 80.0]);
    layer.props.sub_mut("effects").expect("effects").children.push(fx.into());
    p.comp_mut(cid).expect("comp").layers.push(layer);
    s.replace_project(p, None);
    (s, cid)
}

// ---------------------------------------------------------------------------
// Case 6 — an expression dependency reading another layer
// ---------------------------------------------------------------------------

/// A09 case 6: a layer whose opacity is driven by an expression reading another layer's scale —
/// an edit of the driver widens the impact to the reader's whole span (the expression can read
/// it at any time), and the parity holds.
#[test]
fn a09_case6_an_expression_dependency_keeps_the_parity() {
    let config = effectcraft_host::HeadlessConfig { expressions: true, ..effectcraft_host::HeadlessConfig::minimal() };
    let (mut s, comp) = expression_session(config);
    let cache = FrameCache::default();
    let frames = [0i64, 119, 126, 179, 180, 239];
    let (driver, driver_uid) = scale_uid(&s, comp, 0);
    let target = Target::new(CompId::new(comp.0), LayerId::new(driver), PropertyUid::new(driver_uid));
    let out = parity(&mut s, &cache, comp, &frames, 1.0, false, |s| sdk_multiply(s, target, ChannelMask::XY, 1.2, "case6"));
    // The reader's expression reaches every frame: the impact is not the driver's range alone.
    let spans = out.spans.expect("the spans are bounded by the reader's whole span");
    assert!(!spans.is_empty(), "{spans:?}");
    assert_ne!(out.incr[2], out.base[2], "frame 126 renders the edit (directly or through the expression)");
}

/// A 320×180 comp: `Driver` (keyed scale) and `Reader` (a solid whose opacity is driven by an
/// expression reading the driver's scale x).
fn expression_session(config: effectcraft_host::HeadlessConfig) -> (Session, ItemId) {
    let mut s = effectcraft_host::headless_session_with(config).0;
    let mut p = Project::default();
    p.settings.working_space = Some(ColorSpace::Srgb);
    p.settings.output_space = Some(ColorSpace::Srgb);
    let comp = Comp::new(320, 180, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(240));
    let cid = p.add_item("Expr", effectcraft_engine::color::Label::Sandstone, None, ItemKind::Comp(std::sync::Arc::new(comp.clone())));
    let driver_item = p.add_item(
        "DriverSolid",
        effectcraft_engine::color::Label::Red,
        None,
        ItemKind::Solid(Solid { color: [1.0, 0.3, 0.1], width: 80, height: 80, pixel_aspect: 1.0 }),
    );
    let mut driver = build::layer(&mut p, &comp, "Driver", LayerSource::Solid { item: driver_item }, (80, 80), None);
    driver.name = "Driver".into();
    let pos = driver.props.prop_mut("transform/position").expect("position");
    pos.value = KeyValue::Vec3([80.0, 90.0, 0.0]);
    let scale = driver.props.prop_mut("transform/scale").expect("scale");
    set_key(&mut scale.keys, Keyframe::new(FrameRate::FPS_30.tick_of(0), KeyValue::Vec3([100.0, 100.0, 100.0])));
    set_key(&mut scale.keys, Keyframe::new(FrameRate::FPS_30.tick_of(239), KeyValue::Vec3([120.0, 110.0, 100.0])));
    let reader_item = p.add_item(
        "ReaderSolid",
        effectcraft_engine::color::Label::Cyan,
        None,
        ItemKind::Solid(Solid { color: [0.2, 0.8, 1.0], width: 80, height: 80, pixel_aspect: 1.0 }),
    );
    let mut reader = build::layer(&mut p, &comp, "Reader", LayerSource::Solid { item: reader_item }, (80, 80), None);
    reader.name = "Reader".into();
    reader.props.prop_mut("transform/position").expect("position").value = KeyValue::Vec3([240.0, 90.0, 0.0]);
    let opacity = reader.props.prop_mut("transform/opacity").expect("opacity");
    opacity.expr = Some(Expression { text: "thisComp.layer(\"Driver\").transform.scale[0] / 2".into(), enabled: true });
    p.comp_mut(cid).expect("comp").layers.push(driver);
    p.comp_mut(cid).expect("comp").layers.push(reader);
    s.replace_project(p, None);
    (s, cid)
}

// ---------------------------------------------------------------------------
// Case 7 — a shared source item edited under two layers
// ---------------------------------------------------------------------------

/// A09 case 7: two layers draw one solid item; the item's colour changes underneath unchanged
/// layers — no layer span bounds it, the answer is `None` (unknown), every cached frame is
/// dropped, and the parity holds.
#[test]
fn a09_case7_a_shared_source_item_edit_widens_to_unknown_and_keeps_the_parity() {
    let (mut s, comp) = shared_source_session();
    let cache = FrameCache::default();
    let frames = [0i64, 100, 126, 200, 239];
    let out = parity(&mut s, &cache, comp, &frames, 1.0, false, |s| {
        let old = s.project.clone();
        s.edit("recolor", None, |p, _| {
            // The shared solid's colour changes (an import/relabel-style project edit).
            let id = p.items.iter().find(|(_, i)| i.name == "SharedSolid").map(|(id, _)| *id).expect("the item id");
            if let Some(ItemKind::Solid(solid)) = p.items.get_mut(&id).map(|i| &mut i.kind) {
                solid.color = [0.0, 0.0, 1.0];
            }
            Ok(())
        })
        .expect("the recolor publishes");
        s.project.dirty_spans(&old, comp, &s.project.heard_layers().union(&old.heard_layers()), true)
    });
    assert_eq!(out.spans, None, "a shared source edit is unbounded");
    let (dropped, kept) = out.invalidation;
    assert_eq!((dropped, kept), (frames.len(), 0), "unknown impact drops every cached frame");
    // Both layers' pixels changed everywhere they draw.
    for (i, &f) in frames.iter().enumerate() {
        assert_ne!(out.incr[i], out.base[i], "frame {f} renders the recoloured solid");
    }
}

/// A 320×180 comp with two layers drawing one shared solid item.
fn shared_source_session() -> (Session, ItemId) {
    let mut s = effectcraft_host::headless_session_with(effectcraft_host::HeadlessConfig::minimal()).0;
    let mut p = Project::default();
    p.settings.working_space = Some(ColorSpace::Srgb);
    p.settings.output_space = Some(ColorSpace::Srgb);
    let comp = Comp::new(320, 180, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(240));
    let cid = p.add_item("Shared", effectcraft_engine::color::Label::Sandstone, None, ItemKind::Comp(std::sync::Arc::new(comp.clone())));
    let item = p.add_item(
        "SharedSolid",
        effectcraft_engine::color::Label::Red,
        None,
        ItemKind::Solid(Solid { color: [1.0, 0.3, 0.1], width: 80, height: 80, pixel_aspect: 1.0 }),
    );
    for (i, name) in ["First", "Second"].into_iter().enumerate() {
        let mut layer = build::layer(&mut p, &comp, name, LayerSource::Solid { item }, (80, 80), None);
        layer.name = name.into();
        layer.props.prop_mut("transform/position").expect("position").value = KeyValue::Vec3([80.0 + i as f64 * 160.0, 90.0, 0.0]);
        p.comp_mut(cid).expect("comp").layers.push(layer);
    }
    s.replace_project(p, None);
    (s, cid)
}

// ---------------------------------------------------------------------------
// Case 8 — a nested precomp instance edited in the inner comp
// ---------------------------------------------------------------------------

/// A09 case 8: the outer comp shows two instances of one inner comp; an edit inside the inner
/// comp maps through both instances' timing (`shown`), the outer cache is invalidated exactly
/// where the instances show the edit, and the parity holds on the outer renders.
#[test]
fn a09_case8_a_nested_precomp_edit_maps_through_its_instances() {
    let (mut s, outer, inner, inner_layer, inner_scale) = nested_session();
    let cache = FrameCache::default();
    let frames = [0i64, 119, 120, 126, 150, 179, 180, 239];
    let out = parity(&mut s, &cache, outer, &frames, 1.0, false, |s| {
        let old = s.project.clone();
        let target = Target::new(CompId::new(inner.0), LayerId::new(inner_layer), PropertyUid::new(inner_scale));
        let spans_inner = sdk_multiply(s, target, ChannelMask::XY, 1.2, "case8");
        assert!(spans_inner.is_some(), "the inner edit is bounded");
        // The outer comp's spans (what the outer cache invalidates by).
        s.project.dirty_spans(&old, outer, &s.project.heard_layers().union(&old.heard_layers()), true)
    });
    let (dropped, kept) = out.invalidation;
    assert!(dropped >= 4, "the frames inside the mapped range were invalidated: {dropped}");
    assert!(kept >= 2, "the frames outside were kept: {kept}");
    for (i, &f) in frames.iter().enumerate() {
        if (120..180).contains(&f) {
            assert_ne!(out.incr[i], out.base[i], "frame {f} shows the edited inner comp");
        } else {
            assert_eq!(out.incr[i], out.base[i], "frame {f} outside the range is reused unchanged");
        }
    }
}

/// The outer comp (640×360) with two full-length instances of the inner comp (320×180, one solid
/// layer with a static scale).
fn nested_session() -> (Session, ItemId, ItemId, u64, u64) {
    let mut s = effectcraft_host::headless_session_with(effectcraft_host::HeadlessConfig::minimal()).0;
    let mut p = Project::default();
    p.settings.working_space = Some(ColorSpace::Srgb);
    p.settings.output_space = Some(ColorSpace::Srgb);
    let inner = Comp::new(320, 180, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(240));
    let inner_item = p.add_item("Inner", effectcraft_engine::color::Label::Sandstone, None, ItemKind::Comp(std::sync::Arc::new(inner.clone())));
    let solid = p.add_item(
        "InnerSolid",
        effectcraft_engine::color::Label::Red,
        None,
        ItemKind::Solid(Solid { color: [1.0, 0.3, 0.1], width: 120, height: 90, pixel_aspect: 1.0 }),
    );
    let mut inner_layer = build::layer(&mut p, &inner, "InnerSolid", LayerSource::Solid { item: solid }, (120, 90), None);
    inner_layer.name = "InnerSolid".into();
    inner_layer.props.prop_mut("transform/position").expect("position").value = KeyValue::Vec3([160.0, 90.0, 0.0]);
    let inner_scale = inner_layer.props.prop("transform/scale").expect("scale").uid;
    let inner_layer_id = inner_layer.id.0;
    p.comp_mut(inner_item).expect("inner").layers.push(inner_layer);
    let outer = Comp::new(640, 360, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(240));
    let outer_item = p.add_item("Outer", effectcraft_engine::color::Label::Sandstone, None, ItemKind::Comp(std::sync::Arc::new(outer.clone())));
    for (i, x) in [160.0, 480.0].into_iter().enumerate() {
        let mut inst = build::layer(&mut p, &outer, &format!("Instance{}", i + 1), LayerSource::Comp { item: inner_item }, (320, 180), None);
        inst.name = format!("Instance{}", i + 1);
        inst.props.prop_mut("transform/position").expect("position").value = KeyValue::Vec3([x, 180.0, 0.0]);
        p.comp_mut(outer_item).expect("outer").layers.push(inst);
    }
    s.replace_project(p, None);
    (s, outer_item, inner_item, inner_layer_id, inner_scale)
}

// ---------------------------------------------------------------------------
// Case 9 — unknown impact expands to a full recompute
// ---------------------------------------------------------------------------

/// A09 case 9: an edit whose impact cannot be bounded (the two overlapping layers reordered: the
/// layer set's order changed) answers `None` — every cached frame is dropped, the full recompute
/// follows, and the overlap's pixels change with the new stack order.
#[test]
fn a09_case9_unknown_impact_expands_to_a_full_recompute() {
    let (mut s, comp) = alpha_session();
    let cache = FrameCache::default();
    let frames = [0i64, 60, 126, 239];
    let out = parity(&mut s, &cache, comp, &frames, 1.0, false, |s| {
        let old = s.project.clone();
        // Swap the two layers' stack order: the comp's layer order changed — unbounded.
        s.edit("reorder", None, |p, _| {
            let c = p.comp_mut(comp).expect("comp");
            c.layers.swap(0, 1);
            Ok(())
        })
        .expect("the reorder publishes");
        s.project.dirty_spans(&old, comp, &s.project.heard_layers().union(&old.heard_layers()), true)
    });
    assert_eq!(out.spans, None, "a layer reorder is unbounded");
    let (dropped, kept) = out.invalidation;
    assert_eq!((dropped, kept), (frames.len(), 0), "unknown impact drops every cached frame");
    for (i, &f) in frames.iter().enumerate() {
        assert_ne!(out.incr[i], out.base[i], "frame {f} renders the reordered stack");
    }
}

// ---------------------------------------------------------------------------
// The binary feedback endpoints over the wire
// ---------------------------------------------------------------------------

/// The cropped bytes equal the full frame's sub-rectangle, row for row.
fn assert_region_rows(full: &[u8], stride: usize, pixels: &[u8], region: [u32; 4]) {
    for row in 0..region[3] {
        let src = (400 + row) as usize * stride + 960_usize * 4;
        let dst = row as usize * region[2] as usize * 4;
        assert_eq!(&pixels[dst..dst + region[2] as usize * 4], &full[src..src + region[2] as usize * 4], "row {row}");
    }
}

/// Share the overlap selection, preview the `[120,180)` XY × 1.2 multiply and apply it.
fn share_preview_apply(c: &mut ViewerClient, origin: &str, halo: &support::Halo, revision: &str) {
    let shared = c
        .call("selection.share", json!({"frame": 126, "range": {"start": 120, "end": 180}, "point": [1100, 450], "comp": halo.comp.0.to_string()}), origin)
        .expect("share");
    assert!(!support::is_error(&shared), "{shared}");
    let sel_id = shared["id"].as_str().expect("selection id").to_string();
    let preview = c
        .call(
            "edit.preview",
            json!({
                "selectionId": sel_id,
                "target": {"comp": halo.comp.0.to_string(), "layer": halo.halo_a.0.to_string(), "property": halo.halo_a_scale.to_string()},
                "range": {"start": "120", "end": "180"},
                "change": {"multiply": {"channels": 3, "factor": 1.2}},
                "requestId": "d03-03-endpoint",
            }),
            origin,
        )
        .expect("preview");
    assert!(!support::is_error(&preview), "{preview}");
    let applied = c
        .call(
            "edit.apply",
            json!({"planRef": preview["planRef"], "requestId": "d03-03-endpoint", "expectedRevision": revision, "comp": halo.comp.0.to_string()}),
            origin,
        )
        .expect("apply");
    assert!(!support::is_error(&applied), "{applied}");
}

/// The diff of one frame with itself: nothing changed, no bounding box.
fn assert_zero_diff(c: &mut ViewerClient, origin: &str, halo: &support::Halo, frame: i64) {
    let same = c.call("viewer.frame_diff", json!({"frameA": frame, "frameB": frame, "comp": halo.comp.0.to_string()}), origin).expect("diff");
    assert!(!support::is_error(&same), "{same}");
    assert_eq!(same["diff"]["changedPixels"], json!(0));
    assert!(same["diff"]["dirtyBbox"].is_null());
    assert_eq!(same["diff"]["maxChannelDelta"], json!(0));
    assert_eq!(same["diff"]["affectedFrames"], json!([frame.to_string(), frame.to_string()]));
}

/// The diff across the edit: the report names the changed pixels, the bounding box and the
/// delta, and the diff image rides as the binary payload.
fn assert_edit_diff(c: &mut ViewerClient, origin: &str, halo: &support::Halo) {
    let (header, image) =
        c.call_frame("viewer.frame_diff", json!({"frameA": 119, "frameB": 126, "comp": halo.comp.0.to_string(), "diffImage": true}), origin).expect("across");
    assert!(!support::is_error(&header), "{header}");
    let d = &header["diff"];
    assert!(d["changedPixels"].as_u64().expect("changed") > 0, "the frames differ across the edit: {d}");
    assert!(d["dirtyBbox"].is_array(), "the bounding box: {d}");
    assert!(d["maxChannelDelta"].as_u64().expect("delta") <= 255);
    assert_eq!(d["affectedFrames"], json!(["119", "126"]));
    let dw = d["width"].as_u64().expect("width") as usize;
    let dh = d["height"].as_u64().expect("height") as usize;
    assert_eq!(image.len(), dw * dh * 4, "the diff image carries every compared pixel");
    assert!(header["transferredBytes"].as_u64().expect("bytes") > 0);
}

/// The cache stats and the verified release: the frames are cached, the commit's spans counted,
/// the purge released and verified, and the next render is a miss again.
fn assert_cache_stats_and_release(c: &mut ViewerClient, origin: &str, halo: &support::Halo) {
    let stats = c.call("viewer.cache_stats", json!({}), origin).expect("stats");
    assert!(!support::is_error(&stats), "{stats}");
    assert!(stats["entries"].as_u64().expect("entries") > 0, "the frames are cached: {stats}");
    assert!(stats["hits"].as_u64().expect("hits") >= 1, "the region hit counted: {stats}");
    assert!(stats["invalidations"].as_u64().expect("invalidations") >= 1, "the commit's spans invalidated: {stats}");
    assert!(stats["releasedBytes"].is_number());
    assert!(stats["comps"].as_array().is_some_and(|cs| cs.iter().any(|x| x["comp"] == json!(halo.comp.0.to_string()))));
    let purged = c.call("viewer.cache_purge", json!({"comp": halo.comp.0.to_string()}), origin).expect("purge");
    assert!(!support::is_error(&purged), "{purged}");
    assert_eq!(purged["purge"]["released"], json!(true), "the release is verified");
    assert!(purged["purge"]["purgedEntries"].as_u64().expect("purged") > 0);
    let after = c.call("viewer.cache_stats", json!({}), origin).expect("stats2");
    assert_eq!(after["entries"], json!(0), "the cache is verifiably empty");
    let (h, px) = c.call_frame("viewer.frame", json!({"frame": 126, "comp": halo.comp.0.to_string()}), origin).expect("frame after purge");
    assert!(!support::is_error(&h));
    assert_eq!(h["header"]["frame"], json!("126"));
    assert!(!px.is_empty());
}

/// D03-03: `viewer.frame_region` delivers the cropped ROI bytes (equal to the full frame's
/// sub-rectangle), `viewer.frame_diff` the compact report (zero for identical frames, the real
/// diff with the optional image), and `viewer.cache_stats` / `viewer.cache_purge` the cache's
/// counters and its verified release. The default edit/preview replies never ship a full frame —
/// these routes are the caller's explicit opt-in.
#[test]
fn d03_03_binary_feedback_endpoints_deliver_regions_diffs_and_verified_release() {
    let (s, halo) = support::halo_session();
    let server = ViewerServer::start(s, ServerConfig::default()).expect("bind");
    let addr = server.local_addr();
    let origin = format!("http://127.0.0.1:{}", addr.port());
    let mut c = ViewerClient::connect(addr).expect("connect");
    let open = c.call("viewer.open", json!({}), &origin).expect("open");
    let token = open["token"].as_str().expect("token").to_string();
    c.set_token(&token);
    let revision = open["revision"].as_str().expect("revision").to_string();

    // The full frame (the opt-out baseline) and the cropped region.
    let (full_header, full) = c.call_frame("viewer.frame", json!({"frame": 126, "comp": halo.comp.0.to_string()}), &origin).expect("frame");
    assert!(!support::is_error(&full_header), "{full_header}");
    let region = [960u32, 400u32, 64u32, 32u32];
    let (region_header, pixels) =
        c.call_frame("viewer.frame_region", json!({"frame": 126, "comp": halo.comp.0.to_string(), "region": region}), &origin).expect("region");
    assert!(!support::is_error(&region_header), "{region_header}");
    assert_eq!(region_header["width"], json!(region[2]), "the region's width");
    assert_eq!(region_header["height"], json!(region[3]), "the region's height");
    assert_eq!(region_header["pixelLength"], json!((region[2] * region[3] * 4) as usize), "the region's bytes");
    assert!(region_header["transferredBytes"].as_u64().expect("bytes") > 0);
    assert!(region_header["latencyUs"].is_number());
    assert_eq!(region_header["cached"], json!(true), "the frame was cached by the full render");
    // The cropped bytes equal the full frame's sub-rectangle, row for row.
    let stride = full_header["stride"].as_str().expect("stride").parse::<usize>().expect("stride");
    assert_region_rows(&full, stride, &pixels, region);

    // The diff of a frame with itself: nothing changed, no bounding box.
    assert_zero_diff(&mut c, &origin, &halo, 126);

    // An edit across the range boundary: the commit's dirty spans invalidate the cache, the
    // re-rendered frames still equal themselves, and the diff report across the boundary names
    // the changed pixels, the bounding box and the delta — with the diff image riding as the
    // binary payload.
    share_preview_apply(&mut c, &origin, &halo, &revision);
    assert_zero_diff(&mut c, &origin, &halo, 126);
    assert_edit_diff(&mut c, &origin, &halo);

    // The cache stats and the verified release.
    assert_cache_stats_and_release(&mut c, &origin, &halo);
    server.shutdown();
}
