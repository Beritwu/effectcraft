//! D04-04 · T03 (reverse lookup) + T04 — the reverse lookup from the overlay instance to the
//! binding, the EC comp instance path and the property UID (through the real viewer pick and the
//! real typed-SDK edit); the five time domains kept apart with decimal-string boundary encoding;
//! the stale-proxy / ambiguity / non-invertible refusals; the ×1.2 right-halo XY edit over EC
//! comp `[42, 102)` changing **exactly** the 60 mapped frames (boundaries 119/180 in sequence
//! terms, 41/102 in comp terms) and nothing else; the post-rework pick; and the reopen parity.

use std::path::PathBuf;

use effectcraft_filmcraft::binding::MasterRef;
use effectcraft_filmcraft::master::{BindingInputs, assemble_binding_record};
use effectcraft_filmcraft::process::WorkerClient;
use effectcraft_filmcraft::{mapping, sha256};
use serde_json::json;

use crate::common::{self, Workspace};

const FRAME_TICK: i64 = 8_467_200_000;

/// The full coordinated fixture: worker + baseline, the EC master project + its rendered master
/// file, the placed overlay and its binding record.
struct Fixture {
    /// Kept alive for the whole test (the temp dir and the worker subprocess).
    _ws: Workspace,
    _proc: effectcraft_filmcraft::process::WorkerProcess,
    client: WorkerClient,
    baseline: common::Baseline,
    session: effectcraft_engine::Session,
    built: effectcraft_filmcraft::master::BuiltMaster,
    master_path: PathBuf,
    master_hash: String,
    ecproj: PathBuf,
    record: effectcraft_filmcraft::binding::BindingRecord,
    overlay_clip: String,
    overlay_track: String,
    track_index: i64,
}

fn fixture(label: &str) -> Fixture {
    let ws = Workspace::new(label);
    let (proc, client, baseline) = common::build_baseline(&ws);
    let mut session = common::ec_session();
    let spec = common::master_spec(&ws);
    let stage = ws.out("stage");
    std::fs::create_dir_all(&stage).expect("stage dir");
    let ecproj = stage.join(format!("{label}.ecproj"));
    let built = effectcraft_filmcraft::master::build_master_ecproj(&mut session, &spec, &ecproj).expect("build the master");
    let master_path = stage.join(format!("{label}-b-001.mov"));
    let started = std::time::Instant::now();
    effectcraft_filmcraft::master::render_master(&mut session, &built, &master_path, false).expect("render the master");
    eprintln!("[{label}] master render in {:?}", started.elapsed());
    let master_hash = common::file_hash(&master_path);
    // Place the master over `[90, 210)` on a dedicated overlay track and bind it.
    let imported = client.call("import_media", &json!({"items": [{"role": "master", "path": master_path.to_string_lossy()}]})).expect("import the master");
    let master_item = imported["items"]["master"]["item"].as_str().expect("item").to_string();
    let snap = client.call("snapshot", &json!({})).expect("snapshot");
    let generation = snap["generation"].as_str().expect("gen").to_string();
    let v1 = snap["sequences"][0]["video_tracks"][0]["id"].as_str().expect("v1").to_string();
    let placed = client
        .call(
            "place",
            &json!({
                "sequence": baseline.sequence,
                "item": master_item,
                "new_track": true,
                "time": (90 * FRAME_TICK).to_string(),
                "source_in": (12 * FRAME_TICK).to_string(),
                "duration": (120 * FRAME_TICK).to_string(),
                "expect_generation": generation,
            }),
        )
        .expect("place the overlay");
    let overlay_clip = placed["clip"].as_str().expect("clip").to_string();
    let overlay_track = placed["track"].as_str().expect("track").to_string();
    let track_index = placed["track_index"].as_i64().expect("index");
    let b = baseline.clips["B"].clone();
    let record = assemble_binding_record(&BindingInputs {
        binding_id: 1,
        source: (baseline.sequence.parse().expect("seq"), v1.parse().expect("track"), b.clip.parse().expect("clip"), b.item.parse().expect("item")),
        source_range: [30, 150],
        ec_project: ecproj.to_string_lossy().into_owned(),
        comp: built.comp.0,
        comp_frames: 144,
        comp_fps: [30, 1],
        comp_origin: 18,
        seq_origin: 78,
        handles: [12, 12],
        master: MasterRef { path: master_path.to_string_lossy().into_owned(), sha256: master_hash.clone(), frames: 144, has_alpha: true, master_in_frames: 12 },
        overlay: effectcraft_filmcraft::binding::OverlayRef { item: master_item, track: overlay_track.clone(), clip: overlay_clip.clone(), track_index },
        fc_generation: generation,
        joint_revision: "0".into(),
    });
    client.call("bind", &json!({"record": serde_json::to_value(&record).expect("record")})).expect("bind");
    Fixture { _ws: ws, _proc: proc, client, baseline, session, built, master_path, master_hash, ecproj, record, overlay_clip, overlay_track, track_index }
}

/// The hash of one rendered comp frame (exact pixel bytes).
fn frame_hash(session: &effectcraft_engine::Session, comp: effectcraft_engine::project::ItemId, frame: i64) -> String {
    let image = effectcraft_filmcraft::master::render_frame(session, comp, frame, [30, 1]);
    let mut bytes = Vec::with_capacity(image.data.len() * 16);
    for px in &image.data {
        for c in px {
            bytes.extend_from_slice(&c.to_bits().to_le_bytes());
        }
    }
    sha256::hex(&bytes)
}

/// The reverse lookup, the five time domains, the pick and the three mapping refusals.
#[test]
fn the_lookup_domains_and_picks_hold_together() {
    let fx = fixture("d04-04-lookup");
    lookup_reaches_the_comp_and_property(&fx);
    mapping_refusals_are_typed();
    picks_hit_the_same_named_layers(&fx);
    five_domains_and_the_encoding(&fx);
}

/// Overlay instance → binding → comp instance path → property, the real master file behind the
/// manifest, and the ambiguity/unknown refusals.
fn lookup_reaches_the_comp_and_property(fx: &Fixture) {
    let manifest = manifest_for(&fx.client);
    let path = mapping::reverse_lookup(&fx.overlay_clip, &manifest).expect("the overlay clip resolves");
    assert_eq!(path.binding_id, "1");
    assert_eq!(path.overlay_clip, fx.overlay_clip);
    assert_eq!(path.comp, fx.built.comp.0.to_string(), "the lookup lands on the real comp");
    assert_eq!(path.ec_project, fx.ecproj.to_string_lossy(), "and on the real EC project file");
    assert_eq!(path.instance_path, vec![fx.built.comp.0.to_string()]);
    assert_eq!(path.property, "transform/scale");
    // The property UID the precise write may touch is the right halo's scale uid.
    let (_, _right_layer, right_scale_uid, _, _) = fx.built.right_halo().expect("right halo");
    assert_ne!(*right_scale_uid, 0);
    // The fixture's master is a real file whose hash the manifest records, on the dedicated
    // overlay track the placement reported.
    assert!(fx.master_path.exists(), "the official master file exists");
    assert_eq!(fx.record.master.sha256, fx.master_hash, "the manifest records the real file hash");
    assert_eq!(fx.record.overlay.as_ref().expect("overlay").track, fx.overlay_track);
    assert_eq!(fx.record.overlay.as_ref().expect("overlay").track_index, fx.track_index);
    // Ambiguity is reported, never resolved by name or position: a second binding claiming the
    // same overlay clip makes the lookup ambiguous.
    let mut second = fx.record.clone();
    second.binding_id = "2".into();
    fx.client.call("bind", &json!({"record": serde_json::to_value(&second).expect("record")})).expect("bind the second");
    match mapping::reverse_lookup(&fx.overlay_clip, &manifest_for(&fx.client)) {
        Err(mapping::MappingError::Ambiguous { candidates }) => assert_eq!(candidates.len(), 2, "both bindings are candidates"),
        other => panic!("the lookup must be ambiguous, got {other:?}"),
    }
    fx.client.call("unbind", &json!({"binding_id": "2"})).expect("unbind the second");
    // An unknown clip has no binding.
    assert!(matches!(mapping::reverse_lookup("424242", &manifest_for(&fx.client)), Err(mapping::MappingError::UnknownBinding { .. })));
}

/// Stale proxy and non-invertible mappings are reported, never guessed through.
fn mapping_refusals_are_typed() {
    assert!(matches!(mapping::check_proxy_fresh("sha256:aa", "sha256:bb"), Err(mapping::MappingError::StaleProxy { .. })));
    assert!(mapping::check_proxy_fresh("sha256:aa", "sha256:aa").is_ok());
    assert!(matches!(mapping::check_invertible(95.0, false, "L"), Err(mapping::MappingError::NonInvertible { .. })));
    assert!(matches!(mapping::check_invertible(100.0, true, "L"), Err(mapping::MappingError::NonInvertible { .. })));
    assert!(mapping::check_invertible(100.0, false, "L").is_ok());
}

/// The picks: the same-named halos stay distinct by layer identity, and a box over both is
/// ambiguous by identity, never by name.
fn picks_hit_the_same_named_layers(fx: &Fixture) {
    let fps = [30i64, 1];
    let (_, right_layer, _, _, _) = fx.built.right_halo().expect("right halo");
    let at_right = effectcraft_filmcraft::master::pick_at(&fx.session, fx.built.comp, 48, fps, [1270.0, 558.0]).expect("pick the right halo");
    let primary = at_right.primary().expect("something solid under the right halo centre");
    assert_eq!(primary.layer.0, right_layer.0, "the pick hits the right halo layer by identity");
    assert_eq!(primary.name, "Halo");
    let at_left = effectcraft_filmcraft::master::pick_at(&fx.session, fx.built.comp, 48, fps, [600.0, 540.0]).expect("pick the left halo");
    let primary = at_left.primary().expect("something solid under the left halo centre");
    let (_, left_layer, _, _, _) = fx.built.left_halo().expect("left halo");
    assert_eq!(primary.layer.0, left_layer.0, "the pick hits the *other* same-named halo layer");
    let box_pick = effectcraft_filmcraft::master::pick_rect_at(&fx.session, fx.built.comp, 48, fps, [300.0, 250.0, 1300.0, 650.0]).expect("rect pick");
    assert!(box_pick.count >= 2 && box_pick.ambiguous, "both halos claim the box: {:?}", box_pick.count);
}

/// The five time domains at sequence frame 126, from the real FC probe + the real binding, and
/// the decimal-string boundary encoding round trip.
fn five_domains_and_the_encoding(fx: &Fixture) {
    let probe =
        fx.client.call("time_probe", &json!({"sequence": fx.baseline.sequence, "clip": fx.baseline.clips["B"].clip, "frame": 126})).expect("time_probe");
    assert_eq!(probe["source_sample_frame"], json!(66), "seq 126 → B source 66");
    assert_eq!(probe["fc_effect_frame"], json!(66), "no hold: the effect time equals the source sample");
    assert_eq!(probe["divergent"], json!(false));
    let domains = mapping::domains_at(&probe, &fx.record, 6).expect("the five domains compose");
    assert_eq!(domains.sequence_frame, 126);
    assert_eq!(domains.source_sample_frame, 66);
    assert_eq!(domains.fc_effect_frame, 66);
    assert_eq!(domains.ec_comp_frame, 48, "seq 126 → EC comp 48");
    assert_eq!(domains.ec_layer_frame, 42, "the probe layer's time origin sits at comp frame 6");
    let encoded = mapping::domains_to_json(&domains, "3");
    assert_eq!(encoded["ecCompFrame"], json!("48"), "frames travel as decimal strings");
    assert_eq!(encoded["jointRevision"], json!("3"));
    let decoded = mapping::domains_from_json(&encoded).expect("the domains read back");
    assert_eq!(decoded, domains);
}

fn manifest_for(client: &WorkerClient) -> effectcraft_filmcraft::binding::Manifest {
    let snap = client.call("snapshot", &json!({})).expect("snapshot");
    serde_json::from_value(snap["bindings"].clone()).expect("manifest")
}

/// The ×1.2 right-halo XY interval edit over comp `[42, 102)`: exactly the 60 mapped frames
/// change, the boundaries hold, the left halo / brightness / trajectory stay untouched, the
/// post-rework pick still hits the same target, and the edit survives the project reopen.
#[test]
fn the_interval_edit_changes_exactly_the_mapped_frames() {
    let mut fx = fixture("d04-04-edit");
    // Pre-edit: every comp frame hashes; two frames keep their pixels for the region checks.
    let pre_hashes: Vec<String> = (0..144).map(|f| frame_hash(&fx.session, fx.built.comp, f)).collect();
    let pre70 = effectcraft_filmcraft::master::render_frame(&fx.session, fx.built.comp, 70, [30, 1]);
    let pre50 = effectcraft_filmcraft::master::render_frame(&fx.session, fx.built.comp, 50, [30, 1]);
    // The trajectory keys before the edit.
    let right = fx.built.right_halo().expect("right halo").1;
    let pos_keys_before = layer_keys(&fx.session, right, "transform/position");
    // The edit: multiply ONLY the right halo's XY by 1.2 over comp [42, 102).
    let target = effectcraft_filmcraft::master::halo_target(&fx.built, "right").expect("the right halo target");
    let receipt = effectcraft_filmcraft::master::multiply_interval(&mut fx.session, target, 42, 102, 1.2, "d04-04-edit").expect("the SDK edit applies");
    assert!(receipt.is_applied(), "the edit really published: {receipt:?}");
    assert!(!receipt.changes.is_empty(), "the receipt lists the applied changes");
    // Post-edit: exactly frames 42..102 changed; the boundaries 41 and 102 did not.
    let changed: Vec<i64> = (0..144).filter(|&f| frame_hash(&fx.session, fx.built.comp, f) != pre_hashes[f as usize]).collect();
    let expected: Vec<i64> = (42..102).collect();
    assert_eq!(changed, expected, "exactly the 60 mapped comp frames changed");
    // The sequence-level mapping: 60 of the 240 sequence frames are affected, boundaries 119 and
    // 180 are untouched, and shots A / C never change (they carry no overlay).
    let affected: Vec<i64> =
        (0..240).filter(|&f| fx.record.source_frame_at(f).map(|s| (42..102).contains(&(s - fx.record.ec.comp_origin))).unwrap_or(false)).collect();
    assert_eq!(affected.len(), 60);
    assert_eq!(*affected.first().expect("first"), 120);
    assert_eq!(*affected.last().expect("last"), 179);
    // Frame 126 still maps to source 66 (the pick point of the record) after the edit.
    assert_eq!(fx.record.source_frame_at(126), Some(66));
    // Trajectory and brightness untouched: the position keys are identical, and at frame 70 the
    // halo centre keeps its exact colour while the halo *grew* (×1.2 around the centre).
    let pos_keys_after = layer_keys(&fx.session, right, "transform/position");
    assert_eq!(pos_keys_before, pos_keys_after, "the follow-hand trajectory is untouched");
    let post70 = effectcraft_filmcraft::master::render_frame(&fx.session, fx.built.comp, 70, [30, 1]);
    let post50 = effectcraft_filmcraft::master::render_frame(&fx.session, fx.built.comp, 50, [30, 1]);
    let px = |img: &effectcraft_engine::raster::Image, x: u32, y: u32| img.get(x as i64, y as i64);
    // The right halo centre at frame 70 interpolates to (1320, 530).
    let centre_before = px(&pre70, 1320, 530);
    let centre_after = px(&post70, 1320, 530);
    assert!(
        (centre_before[0] - centre_after[0]).abs() < 1e-4 && (centre_before[1] - centre_after[1]).abs() < 1e-4,
        "the halo centre brightness is unchanged: {centre_before:?} → {centre_after:?}"
    );
    // The left halo region is pixel-identical at frames 50 and 70.
    for (before, after) in [(&pre50, &post50), (&pre70, &post70)] {
        for (x, y) in [(600, 540), (480, 420), (720, 660)] {
            assert_eq!(px(before, x, y), px(after, x, y), "the left halo is untouched at ({x},{y})");
        }
    }
    // The halo grew: a point 300 px right of the centre was outside the pre-edit halo (half-width
    // 288 at 120 %) and is inside the post-edit one (half-width 345.6 at 144 %).
    let edge_before = px(&pre70, 1620, 530);
    let edge_after = px(&post70, 1620, 530);
    assert_ne!(edge_before, edge_after, "the ×1.2 growth reached 300 px from the centre");
    // The post-rework pick still hits the same target.
    let at_right = effectcraft_filmcraft::master::pick_at(&fx.session, fx.built.comp, 70, [30, 1], [1320.0, 530.0]).expect("the post-edit pick");
    assert_eq!(at_right.primary().expect("primary").layer.0, right.0, "the pick still hits the same right-halo layer");
    // Reopen parity: the edited project serialises, reloads, and carries the edit.
    let text = fx.session.project.to_file_json().expect("the project serialises");
    let reloaded = effectcraft_engine::project::Project::from_json(&text).expect("the project reloads");
    let comp = reloaded.comp(fx.built.comp).expect("the comp survives the reload");
    let layer = comp.layers.iter().find(|l| l.id == right).expect("the right halo layer survives");
    let scale = layer.props.prop("transform/scale").expect("the scale property survives");
    let scaled: Vec<&effectcraft_engine::project::Keyframe> = scale.keys.iter().filter(|k| (42..102).contains(&(k.time.0 / FRAME_TICK))).collect();
    assert!(!scaled.is_empty(), "the scale curve's keys survive the reload");
    // The interval edit is an evaluation-time modifier — the SDK never rewrites the stored keys
    // (the 120 % key at frame 70 stays 120) — so the reload proof is the ×1.2 modifier on
    // [42,102) surviving the round trip, exactly as the render applied it.
    let widened = scale.modifiers.iter().any(|m| (m.factor - 1.2).abs() < 1e-9 && m.start.0 == 42 * FRAME_TICK && m.end.0 == 102 * FRAME_TICK);
    assert!(widened, "the ×1.2 interval modifier on [42,102) is in the reloaded project");
    let position = layer.props.prop("transform/position").expect("the position property survives");
    assert_eq!(position.keys.len(), pos_keys_before.len(), "the trajectory keys survive the reload");
}

/// One layer property's keys as (tick, value) pairs.
fn layer_keys(session: &effectcraft_engine::Session, layer: effectcraft_engine::project::LayerId, prop: &str) -> Vec<(i64, String)> {
    let comp = session.project.comps().next().map(|(_, c)| c).expect("the comp");
    let layer = comp.layers.iter().find(|l| l.id == layer).expect("the layer");
    let p = layer.props.prop(prop).expect("the property");
    p.keys
        .iter()
        .map(|k| {
            let value = match &k.value {
                effectcraft_engine::project::Value::Vec3(v) => format!("{v:?}"),
                effectcraft_engine::project::Value::Scalar(s) => s.to_string(),
                other => format!("{other:?}"),
            };
            (k.time.0, value)
        })
        .collect()
}
