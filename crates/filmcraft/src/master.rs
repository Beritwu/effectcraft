//! The EC side of the transparent-binding flow (D04-03 / D04-04): build the bound shot
//! composition, render the official master through the **real** EC render queue (ProRes 4444,
//! straight alpha, no audio, guides excluded), apply the local interval edit through the **real**
//! typed SDK, and pick rendered frames through the **real** viewer pick helpers.
//!
//! The composition follows the documented geometry (§4.2): a reference plate layer (guide, audio
//! off, layer start at −comp_origin frames so comp frame 0 shows source frame `comp_origin`), two
//! same-named halo layers (the right one carries the scale curve and the follow-hand trajectory
//! and is the precise-write target), and an offset probe layer whose time origin sits at comp
//! frame `probe_offset` (the fifth time domain of the T04 probe).

use std::path::Path;
use std::sync::Arc;

use effectcraft_contracts::ids::{CompId, LayerId, PropertyUid, RequestId, Revision};
use effectcraft_contracts::ops::{ChannelMask, Target};
use effectcraft_contracts::time::CompFrameRange;
use effectcraft_engine::color::Label;
use effectcraft_engine::project::{
    ColorSpace, Comp, Footage, FootageKind, ItemId, ItemKind, Keyframe, Layer, LayerId as ProjectLayerId, LayerSource, Project, Solid, Value as PropValue,
    build,
};
use effectcraft_engine::raster::Image;
use effectcraft_engine::render::RenderOpts;
use effectcraft_render::EvalCtx;
use effectcraft_time::{FrameRate, Tick};
use effectcraft_viewer::{PickRequest, PickResult, pick};
use serde_json::{Value, json};

use crate::binding::{BindingRecord, ClipRef, EcRef, MasterRef, OverlayRef};
use crate::d04::D04Error;

fn refuse(code: &str, target: impl Into<String>, reason: impl Into<String>) -> D04Error {
    D04Error::Refused(crate::d04::D04Refusal::new(code, target, reason))
}

/// One halo layer of the bound composition.
#[derive(Debug, Clone)]
pub struct HaloSpec {
    /// Both halos carry the same display name — they are told apart by id, never by name.
    pub name: &'static str,
    pub color: [f32; 3],
    /// Static position when `position_keys` is empty.
    pub position: [f64; 3],
    pub size: (u32, u32),
    /// Layer opacity percent (50 gives the semi-transparent region the alpha checks need).
    pub opacity: f64,
    /// (comp frame, XYZ percent) scale keys — the interval-multiplied curve.
    pub scale_keys: Vec<(i64, [f64; 3])>,
    /// (comp frame, XYZ) position trajectory keys; empty = static position.
    pub position_keys: Vec<(i64, [f64; 3])>,
}

/// The bound shot composition spec (the B-shot baseline: 144 frames, source window [18,162)).
#[derive(Debug, Clone)]
pub struct MasterSpec {
    pub width: u32,
    pub height: u32,
    pub fps: [i64; 2],
    /// The composition's frame count (144).
    pub frames: i64,
    /// The source frame shown at comp frame 0 (18).
    pub comp_origin: i64,
    /// B's source media file (the reference plate).
    pub plate: String,
    pub halos: Vec<HaloSpec>,
    /// The offset probe layer's time origin, in comp frames (6).
    pub probe_offset_frames: i64,
    pub comp_name: &'static str,
}

/// What [`build_master_ecproj`] produced: the comp and the layer identities, by halo name.
#[derive(Debug, Clone)]
pub struct BuiltMaster {
    pub comp: ItemId,
    /// Halo name → (layer id, transform/scale uid, transform/position uid, transform/opacity uid).
    pub halos: Vec<(String, ProjectLayerId, u64, u64, u64)>,
    pub plate: ProjectLayerId,
    pub probe: ProjectLayerId,
}

impl BuiltMaster {
    /// The right halo's identity (the precise-write target of the baseline).
    pub fn right_halo(&self) -> Option<&(String, ProjectLayerId, u64, u64, u64)> {
        self.halos.iter().find(|(name, ..)| name == "right")
    }
    /// The left (other, same-named) halo's identity.
    pub fn left_halo(&self) -> Option<&(String, ProjectLayerId, u64, u64, u64)> {
        self.halos.iter().find(|(name, ..)| name == "left")
    }
}

/// Build the bound composition into a fresh EC project, install it in the session and save the
/// `.ecproj`. Returns the comp and layer identities.
pub fn build_master_ecproj(session: &mut effectcraft_engine::Session, spec: &MasterSpec, ecproj_path: &Path) -> Result<BuiltMaster, D04Error> {
    let rate = FrameRate::new(spec.fps[0], spec.fps[1]);
    let mut project = Project::default();
    project.settings.working_space = Some(ColorSpace::Srgb);
    project.settings.output_space = Some(ColorSpace::Srgb);
    // The reference plate footage (the real source file; probed geometry comes from the spec).
    let plate_item = project.add_item(
        "B Source Plate",
        Label::None,
        None,
        ItemKind::Footage(Footage {
            path: spec.plate.clone(),
            kind: FootageKind::Still,
            width: spec.width,
            height: spec.height,
            pixel_aspect: 1.0,
            frame_rate: rate,
            duration: rate.tick_of(spec.comp_origin + spec.frames + 24),
            has_video: true,
            has_audio: false,
            ..Default::default()
        }),
    );
    let comp = Comp::new(spec.width, spec.height, rate, rate.tick_of(spec.frames));
    let comp_item = project.add_item(spec.comp_name, Label::Sandstone, None, ItemKind::Comp(Arc::new(comp.clone())));
    // Halo solids.
    let mut halo_items = Vec::new();
    for halo in &spec.halos {
        let item = project.add_item(
            &format!("{} Halo Solid", halo.name),
            Label::None,
            None,
            ItemKind::Solid(Solid { color: halo.color, width: halo.size.0, height: halo.size.1, pixel_aspect: 1.0 }),
        );
        halo_items.push(item);
    }
    let probe_item =
        project.add_item("TimeProbe Solid", Label::None, None, ItemKind::Solid(Solid { color: [0.35, 0.55, 0.75], width: 16, height: 16, pixel_aspect: 1.0 }));
    // Layers, top of stack first: right halo, left halo, probe, plate.
    let view = project.comp(comp_item).ok_or_else(|| refuse("INTERNAL", "master", "the comp item vanished"))?.clone();
    let mut layers: Vec<Layer> = Vec::new();
    let mut identities = Vec::new();
    for (slot, halo) in spec.halos.iter().enumerate() {
        // Both halos carry the **same** layer name ("Halo") — the same-name overlap the pick must
        // resolve by layer identity, never by name. The spec name stays the internal identity key
        // (`BuiltMaster::halos`), so targeting the right halo is unaffected.
        let mut l = build::layer(&mut project, &view, "Halo", LayerSource::Solid { item: halo_items[slot] }, halo.size, None);
        l.name = "Halo".to_string();
        set_position(&mut l, halo, rate);
        set_scale_keys(&mut l, halo, rate);
        set_opacity(&mut l, halo.opacity);
        let (scale_uid, pos_uid, opacity_uid) = uids(&l);
        identities.push((halo.name.to_string(), l.id, scale_uid, pos_uid, opacity_uid));
        layers.push(l);
    }
    let mut probe = build::layer(&mut project, &view, "TimeProbe", LayerSource::Solid { item: probe_item }, (16, 16), None);
    probe.name = "TimeProbe".to_string();
    probe.switches.guide = true;
    probe.switches.audio = false;
    probe.start_time = rate.tick_of(spec.probe_offset_frames);
    probe.in_point = Tick::ZERO;
    probe.out_point = rate.tick_of(spec.frames);
    set_position_static(&mut probe, [100.0, 100.0, 0.0]);
    let probe_id = probe.id;
    layers.push(probe);
    let mut plate = build::layer(&mut project, &view, "Plate", LayerSource::Footage { item: plate_item }, (spec.width, spec.height), None);
    plate.name = "Plate".to_string();
    plate.switches.guide = true;
    plate.switches.audio = false;
    // The documented geometry: the layer starts at −comp_origin frames, so comp frame 0 shows
    // source frame comp_origin and comp frame `frames` shows source frame comp_origin+frames.
    plate.start_time = Tick(-rate.tick_of(spec.comp_origin).0);
    plate.in_point = Tick::ZERO;
    plate.out_point = rate.tick_of(spec.frames);
    let plate_id = plate.id;
    layers.push(plate);
    {
        let stack = project.comp_mut(comp_item).ok_or_else(|| refuse("INTERNAL", "master", "the comp item vanished"))?;
        stack.layers = layers.into();
    }
    session.replace_project(project, None);
    let text = session
        .project
        .to_file_json()
        .map_err(|e| refuse("PROJECT_FORMAT", ecproj_path.to_string_lossy().as_ref(), format!("the project does not serialise: {e}")))?;
    std::fs::write(ecproj_path, text.as_bytes()).map_err(|e| refuse("IO", ecproj_path.to_string_lossy().as_ref(), format!("cannot write: {e}")))?;
    Ok(BuiltMaster { comp: comp_item, halos: identities, plate: plate_id, probe: probe_id })
}

fn set_position(l: &mut Layer, halo: &HaloSpec, rate: FrameRate) {
    if halo.position_keys.is_empty() {
        set_position_static(l, halo.position);
        return;
    }
    let Some(prop) = l.props.prop_mut("transform/position") else { return };
    prop.keys.clear();
    for &(frame, value) in &halo.position_keys {
        effectcraft_engine::keyframe::set_key(&mut prop.keys, Keyframe::new(rate.tick_of(frame), PropValue::Vec3(value)));
    }
}

fn set_position_static(l: &mut Layer, position: [f64; 3]) {
    if let Some(prop) = l.props.prop_mut("transform/position") {
        prop.value = PropValue::Vec3(position);
        prop.keys.clear();
    }
}

fn set_scale_keys(l: &mut Layer, halo: &HaloSpec, rate: FrameRate) {
    let Some(prop) = l.props.prop_mut("transform/scale") else { return };
    prop.keys.clear();
    for &(frame, value) in &halo.scale_keys {
        effectcraft_engine::keyframe::set_key(&mut prop.keys, Keyframe::new(rate.tick_of(frame), PropValue::Vec3(value)));
    }
}

fn set_opacity(l: &mut Layer, opacity: f64) {
    if let Some(prop) = l.props.prop_mut("transform/opacity") {
        prop.value = PropValue::Scalar(opacity);
    }
}

fn uids(l: &Layer) -> (u64, u64, u64) {
    let scale = l.props.prop("transform/scale").map_or(0, |p| p.uid);
    let pos = l.props.prop("transform/position").map_or(0, |p| p.uid);
    let op = l.props.prop("transform/opacity").map_or(0, |p| p.uid);
    (scale, pos, op)
}

/// Isolate a writable copy of the bound composition: the **first independent edit** of a split
/// segment gets its own comp instance, and the original stays behind for the untouched segments
/// (D04-06: 拆分后首段独立编辑隔离可写 EC 合成).
pub fn isolate_comp(session: &mut effectcraft_engine::Session, built: &BuiltMaster, name: &str) -> Result<ItemId, D04Error> {
    let comp =
        session.project.comp(built.comp).ok_or_else(|| refuse("NOT_FOUND", built.comp.0.to_string(), "the bound comp is not in the session project"))?.clone();
    let name = name.to_string();
    let err_name = name.clone();
    session
        .edit("Isolate Comp", None, move |proj, _| {
            let item = proj.add_item(&name, Label::Sandstone, None, ItemKind::Comp(Arc::new(comp)));
            Ok(item)
        })
        .map_err(|e| refuse("INTERNAL", err_name, format!("the comp could not be isolated: {e}")))
}

/// The master render report: the queue item's terminal state and output path.
#[derive(Debug, Clone)]
pub struct MasterReport {
    pub item: u64,
    pub output: String,
    pub status_label: String,
}

/// Render the official master through the real EC render queue: ProRes 4444, RGBA, straight
/// alpha, no audio, guide layers off, full resolution, whole comp. When `preseed_existing` is
/// set, an unrelated queue item is pre-seeded (render flag off) and its JSON is compared before
/// and after — the pre-existing items must stay untouched.
pub fn render_master(
    session: &mut effectcraft_engine::Session,
    built: &BuiltMaster,
    output: &Path,
    preseed_existing: bool,
) -> Result<(MasterReport, Option<Value>), D04Error> {
    let mut preseed_before: Option<Value> = None;
    let output_text = output.to_string_lossy().into_owned();
    let mut preseed_id = None;
    if preseed_existing {
        session
            .execute(
                "renderQueue.add",
                json!({"comp": built.comp.0, "output": output.with_file_name("untouched.mov").to_string_lossy(), "format": "prores", "guideLayers": "allOff"}),
            )
            .map_err(|e| refuse("RENDER_QUEUE", "preseed", format!("cannot pre-seed the unrelated item: {e}")))?;
        let list = session.execute("renderQueue.list", json!({})).map_err(|e| refuse("RENDER_QUEUE", "list", e.to_string()))?;
        let first = list["items"][0].clone();
        preseed_id = first["id"].as_u64();
        session
            .execute("renderQueue.setRender", json!({"item": first["id"], "render": false}))
            .map_err(|e| refuse("RENDER_QUEUE", "preseed", format!("cannot deschedule the unrelated item: {e}")))?;
        let after_seed = session.execute("renderQueue.list", json!({})).map_err(|e| refuse("RENDER_QUEUE", "list", e.to_string()))?;
        preseed_before = after_seed["items"].as_array().and_then(|a| a.first().cloned());
    }
    let added = session
        .execute(
            "renderQueue.add",
            json!({
                "comp": built.comp.0,
                "output": output_text,
                "format": "prores",
                "proresProfile": "4444",
                "channels": "rgba",
                "color": "straight",
                "audio": "off",
                "guideLayers": "allOff",
                "timeSpan": "comp",
                "resolution": "full",
                "skipExisting": false,
                // The master is a clean, deterministic plate of keyed layers: motion blur and
                // frame blending would only add sub-frame sampling cost, never picture the spec
                // asks for.
                "motionBlur": false,
                "frameBlending": "offForAll",
            }),
        )
        .map_err(|e| refuse("RENDER_QUEUE", "add", format!("cannot queue the master: {e}")))?;
    // A single-comp add answers with the item itself; a `comps` add answers `{"added": [id…]}`.
    let item = added
        .get("added")
        .and_then(|a| a.as_array().and_then(|arr| arr.first().cloned()))
        .and_then(|v| v.as_u64())
        .or_else(|| added.get("id").and_then(Value::as_u64))
        .ok_or_else(|| refuse("RENDER_QUEUE", "add", format!("the queue added nothing: {added}")))?;
    session
        .execute("renderQueue.render", json!({"wait": true, "allowMissing": false}))
        .map_err(|e| refuse("RENDER_QUEUE", "render", format!("the master render failed: {e}")))?;
    let list = session.execute("renderQueue.list", json!({})).map_err(|e| refuse("RENDER_QUEUE", "list", e.to_string()))?;
    let found = list["items"].as_array().and_then(|a| a.iter().find(|i| i["id"].as_u64() == Some(item))).cloned();
    let Some(found) = found else {
        return Err(refuse("RENDER_QUEUE", item.to_string(), "the master item vanished from the queue"));
    };
    let status = found["statusLabel"].as_str().unwrap_or_default().to_string();
    if status != "Done" {
        return Err(refuse("RENDER_QUEUE", item.to_string(), format!("the master item ended in `{status}`")));
    }
    // The pre-existing item must be byte-identical after the render.
    let untouched = preseed_before.map(|want| {
        let after = list["items"].as_array().and_then(|a| a.iter().find(|i| i["id"] == want["id"])).cloned().unwrap_or(Value::Null);
        json!({"before": want, "after": after, "unchanged": after == want})
    });
    let _ = preseed_id;
    Ok((MasterReport { item, output: output_text, status_label: status }, untouched))
}

/// The precise-write target of a halo: comp/layer/property identity for the typed SDK.
pub fn halo_target(built: &BuiltMaster, side: &str) -> Result<Target, D04Error> {
    let found = match side {
        "right" => built.right_halo(),
        _ => built.left_halo(),
    };
    let Some((_, layer, scale_uid, _, _)) = found else {
        return Err(refuse("NOT_FOUND", side, "the composition carries no such halo"));
    };
    Ok(Target::new(CompId::new(built.comp.0), LayerId::new(layer.0), PropertyUid::new(*scale_uid)))
}

/// The local interval edit through the real typed SDK: multiply the target's XY channels by
/// `factor` on `[start, end)` comp frames, leaving keys, expression and outside values untouched.
/// One transaction: one history step, one revision, one receipt (D03-04 flow).
pub fn multiply_interval(
    session: &mut effectcraft_engine::Session,
    target: Target,
    start_frame: i64,
    end_frame: i64,
    factor: f64,
    request_id: &str,
) -> Result<effectcraft_contracts::receipt::EditReceipt, D04Error> {
    let range = CompFrameRange::new(start_frame, end_frame).ok_or_else(|| refuse("BAD_RANGE", request_id, "the interval is empty or inverted"))?;
    let revision = Revision::new(session.revision);
    session
        .sdk()
        .edit()
        .request(RequestId::new(request_id))
        .baseline(revision)
        .target(target)
        .multiply(range, ChannelMask::XY, factor, true)
        .commit()
        .map_err(|e| refuse("SDK_EDIT", request_id, e.to_string()))
}

/// Render one comp frame (the presented picture a pick works on).
pub fn render_frame(session: &effectcraft_engine::Session, comp: ItemId, frame: i64, fps: [i64; 2]) -> Image {
    let rate = FrameRate::new(fps[0], fps[1]);
    session.render(comp, rate.tick_of(frame), RenderOpts::default())
}

/// Pick at a comp point of a rendered frame through the real viewer pick helpers.
pub fn pick_at(session: &effectcraft_engine::Session, built_comp: ItemId, frame: i64, fps: [i64; 2], point: [f64; 2]) -> Result<PickResult, D04Error> {
    let image = render_frame(session, built_comp, frame, fps);
    let rate = FrameRate::new(fps[0], fps[1]);
    let time = rate.tick_of(frame);
    let comp_obj = session.project.comp(built_comp).ok_or_else(|| refuse("NOT_FOUND", built_comp.0.to_string(), "no such comp"))?;
    let ectx = EvalCtx::new(&session.project, built_comp, comp_obj, time);
    Ok(pick(&ectx, &PickRequest { point: Some(point), rect: None, cycle: 0 }, Some(&image), None))
}

/// Rect-pick (the ambiguity demo: two same-named halos inside one box stay distinct by id).
pub fn pick_rect_at(session: &effectcraft_engine::Session, built_comp: ItemId, frame: i64, fps: [i64; 2], rect: [f64; 4]) -> Result<PickResult, D04Error> {
    let image = render_frame(session, built_comp, frame, fps);
    let rate = FrameRate::new(fps[0], fps[1]);
    let time = rate.tick_of(frame);
    let comp_obj = session.project.comp(built_comp).ok_or_else(|| refuse("NOT_FOUND", built_comp.0.to_string(), "no such comp"))?;
    let ectx = EvalCtx::new(&session.project, built_comp, comp_obj, time);
    Ok(pick(&ectx, &PickRequest { point: None, rect: Some(rect), cycle: 0 }, Some(&image), None))
}

/// Everything one binding record needs, gathered by the caller.
pub struct BindingInputs {
    pub binding_id: u64,
    /// (sequence, track, clip, item) decimal-string-ready ids.
    pub source: (u64, u64, u64, u64),
    pub source_range: [i64; 2],
    pub ec_project: String,
    pub comp: u64,
    pub comp_frames: i64,
    pub comp_fps: [i64; 2],
    pub comp_origin: i64,
    pub seq_origin: i64,
    pub handles: [i64; 2],
    pub master: MasterRef,
    pub overlay: OverlayRef,
    pub fc_generation: String,
    pub joint_revision: String,
}

/// Assemble the binding record for a placed overlay (the manifest entry requirements §3 names:
/// independent source/overlay ids, comp, handles, time origins, master hash).
pub fn assemble_binding_record(inputs: &BindingInputs) -> BindingRecord {
    let (sequence, track, clip, item) = inputs.source;
    let id = crate::d04::boundary::id_to_string;
    BindingRecord {
        binding_id: id(inputs.binding_id),
        mode: "overlay".into(),
        source: ClipRef {
            sequence: id(sequence),
            track: id(track),
            clip: id(clip),
            item: id(item),
            source_range_frames: inputs.source_range,
            speed_percent: 100,
            reverse: false,
        },
        ec: EcRef {
            project: inputs.ec_project.clone(),
            comp: id(inputs.comp),
            comp_frames: inputs.comp_frames,
            comp_origin: inputs.comp_origin,
            seq_origin: inputs.seq_origin,
            comp_fps: inputs.comp_fps,
        },
        master: inputs.master.clone(),
        overlay: Some(inputs.overlay.clone()),
        handles: inputs.handles,
        fc_generation: inputs.fc_generation.clone(),
        joint_revision: inputs.joint_revision.clone(),
    }
}
