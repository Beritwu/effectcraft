//! D04-06 · T07 — the cut-following bindings: clips, overlays and bindings update across move,
//! trim-in, split, duplicate, overwrite, lift/ripple delete, unbind/rebind; the first
//! independent edit of a split segment isolates a writable EC comp; EC `dirty_spans`
//! back-project onto sequence instances (widened on unknown, verified against a
//! cache-cleared recompute); and from clean baselines: B trim-in +6 → seq/src/master in
//! `96 / 36 / 18` with seq 126 still mapping to src 66, split at seq 150 → right segment src in
//! `90` and master in `72` with editing the right never polluting the left, extensions past the
//! handles reporting the exact missing frame count, and unbind leaving source playable and EC
//! editable.

use std::path::PathBuf;

use effectcraft_contracts::ids::{CompId, LayerId, PropertyUid};
use effectcraft_filmcraft::binding::{BindingRecord, MasterRef};
use effectcraft_filmcraft::master::{BindingInputs, assemble_binding_record};
use effectcraft_filmcraft::{mapping, sha256};
use serde_json::{Value, json};

use crate::common::{self, Workspace};

const FRAME_TICK: i64 = 8_467_200_000;

struct Fixture {
    _ws: Workspace,
    _proc: effectcraft_filmcraft::process::WorkerProcess,
    client: effectcraft_filmcraft::process::WorkerClient,
    baseline: common::Baseline,
    session: effectcraft_engine::Session,
    built: effectcraft_filmcraft::master::BuiltMaster,
    master_path: PathBuf,
    record: BindingRecord,
    generation: String,
    v1: String,
}

/// The full fixture: worker + baseline + rendered master + placed overlay + binding 1.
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
    effectcraft_filmcraft::master::render_master(&mut session, &built, &master_path, false).expect("render the master");
    let master_hash = common::file_hash(&master_path);
    let imported = client.call("import_media", &json!({"items": [{"role": "master", "path": master_path.to_string_lossy()}]})).expect("import the master");
    let master_item = imported["items"]["master"]["item"].as_str().expect("item").to_string();
    let snap = client.call("snapshot", &json!({})).expect("snapshot");
    let generation = snap["generation"].as_str().expect("gen").to_string();
    let v1 = snap["sequences"][0]["video_tracks"][0]["id"].as_str().expect("v1").to_string();
    let placed = client
        .call(
            "place",
            &json!({"sequence": baseline.sequence, "item": master_item, "new_track": true, "time": (90 * FRAME_TICK).to_string(), "source_in": (12 * FRAME_TICK).to_string(), "duration": (120 * FRAME_TICK).to_string(), "expect_generation": generation}),
        )
        .expect("place the overlay");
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
        master: MasterRef { path: master_path.to_string_lossy().into_owned(), sha256: master_hash, frames: 144, has_alpha: true, master_in_frames: 12 },
        overlay: effectcraft_filmcraft::binding::OverlayRef {
            item: master_item,
            track: placed["track"].as_str().expect("track").to_string(),
            clip: placed["clip"].as_str().expect("clip").to_string(),
            track_index: placed["track_index"].as_i64().expect("index"),
        },
        fc_generation: generation.clone(),
        joint_revision: "0".into(),
    });
    client.call("bind", &json!({"record": serde_json::to_value(&record).expect("record")})).expect("bind");
    Fixture { _ws: ws, _proc: proc, client, baseline, session, built, master_path, record, generation, v1 }
}

fn b_record(fx: &Fixture, source_range: [i64; 2]) -> Value {
    let b = fx.baseline.clips["B"].clone();
    serde_json::to_value(assemble_binding_record(&BindingInputs {
        binding_id: 1,
        source: (fx.baseline.sequence.parse().expect("seq"), fx.v1.parse().expect("track"), b.clip.parse().expect("clip"), b.item.parse().expect("item")),
        source_range,
        ec_project: fx.built_master_project(fx),
        comp: fx.built.comp.0,
        comp_frames: 144,
        comp_fps: [30, 1],
        comp_origin: 18,
        seq_origin: 78,
        handles: [12, 12],
        master: fx.record.master.clone(),
        overlay: fx.record.overlay.clone().expect("overlay"),
        fc_generation: fx.generation.clone(),
        joint_revision: "0".into(),
    }))
    .expect("record")
}

impl Fixture {
    fn built_master_project(&self, _fx: &Fixture) -> String {
        self.record.ec.project.clone()
    }
}

/// B trim-in +6 → seq/src/master in `96 / 36 / 18`, seq 126 still maps to src 66, and extending
/// past the handles reports the exact missing frame count.
#[test]
fn trim_in_follows_the_cut_and_the_handles_report_exactly() {
    let fx = fixture("d04-06-trim");
    assert!(fx.master_path.exists(), "the official master file exists");
    assert_eq!(fx.record.master.sha256, common::file_hash(&fx.master_path), "the manifest records the real file hash");
    let b = fx.baseline.clips["B"].clone();
    // Trim-in +6: the head moves right by 6, the source window starts 6 later, the end holds.
    let trimmed = fx
        .client
        .call("trim", &json!({"sequence": fx.baseline.sequence, "clip": b.clip, "edge": "in", "frames": 6, "expect_generation": fx.generation}))
        .expect("trim-in");
    assert_eq!(trimmed["start"], json!((96 * FRAME_TICK).to_string()), "seq in 96");
    assert_eq!(trimmed["source_in"], json!((36 * FRAME_TICK).to_string()), "src in 36");
    assert_eq!(trimmed["end"], json!((210 * FRAME_TICK).to_string()), "the tail holds at 210");
    // seq 126 still maps to src 66 (the trim moved head and window together).
    let probe = fx.client.call("time_probe", &json!({"sequence": fx.baseline.sequence, "clip": b.clip, "frame": 126})).expect("time_probe");
    assert_eq!(probe["source_sample_frame"], json!(66));
    // The binding follows the cut: rebind with the new source window, and the master in reads 18.
    fx.client.call("rebind", &json!({"binding_id": "1", "record": b_record(&fx, [36, 150])})).expect("rebind");
    let snap = fx.client.call("snapshot", &json!({})).expect("snapshot");
    let manifest: effectcraft_filmcraft::binding::Manifest = serde_json::from_value(snap["bindings"].clone()).expect("manifest");
    let rec = manifest.bindings.iter().find(|r| r.binding_id == "1").expect("record 1");
    assert_eq!(rec.seq_start_frame(), 96, "the record's sequence start follows the trim");
    assert_eq!(rec.source_frame_at(96), Some(36), "src in 36");
    assert_eq!(rec.source_frame_at(96).expect("src") - rec.ec.comp_origin, 18, "master in 18");
    // Extending past the handles refuses with the exact missing count, atomically.
    let err = fx
        .client
        .call("trim", &json!({"sequence": fx.baseline.sequence, "clip": b.clip, "edge": "in", "frames": -40, "expect_generation": fx.generation}))
        .expect_err("the extension is short");
    match err {
        effectcraft_filmcraft::d04::D04Error::Refused(r) => {
            assert_eq!(r.code, "INSUFFICIENT_HANDLES", "{r}");
            assert!(r.reason.contains("front 4") && r.reason.contains("4 frame(s)"), "the exact missing count: {}", r.reason);
            assert!(r.allowed_actions.iter().any(|a| a == "re_render_master_with_more_handles"), "{r:?}");
            assert_eq!(r.recoverable_revision.as_deref(), Some(fx.generation.as_str()));
        }
        other => panic!("expected INSUFFICIENT_HANDLES, got {other:?}"),
    }
    // The refused trim changes nothing: compare against the state the legitimate trim +6 and
    // the rebind left behind (`snap` above), not the pre-trim baseline.
    let after = fx.client.call("snapshot", &json!({})).expect("snapshot");
    assert_eq!(after["sequences"][0]["video_tracks"], snap["sequences"][0]["video_tracks"], "the refused trim changed nothing");
    // The handles arithmetic on a fresh clip: a 60-frame window on a 150-frame still leaves 90.
    let placed = fx
        .client
        .call("place", &json!({"sequence": fx.baseline.sequence, "item": fx.baseline.clips["A"].item, "new_track": true, "time": "0", "source_in": "0", "duration": (60 * FRAME_TICK).to_string(), "expect_generation": fx.generation}))
        .expect("place the fresh clip");
    let facts = fx.client.call("safety_facts", &json!({"clip": placed["clip"]})).expect("safety_facts");
    assert_eq!(facts["handles_available"], json!(90), "150 − 60 = 90 handle frames");
    let ok = fx
        .client
        .call("safety_check", &json!({"op": {"op": "extend", "clip": placed["clip"].as_str().expect("clip"), "frames": 90}}))
        .expect("the 90-frame extension is allowed");
    assert_eq!(ok["allowed"], json!(true));
    let err = fx
        .client
        .call("safety_check", &json!({"op": {"op": "extend", "clip": placed["clip"].as_str().expect("clip"), "frames": 91}}))
        .expect_err("91 is one short");
    match err {
        effectcraft_filmcraft::d04::D04Error::Refused(r) => {
            assert_eq!(r.code, "INSUFFICIENT_HANDLES");
            assert!(r.reason.contains("1 frame(s) missing"), "the exact count: {}", r.reason);
        }
        other => panic!("expected INSUFFICIENT_HANDLES, got {other:?}"),
    }
}

/// The split at seq 150: right segment src in 90 / master in 72; the first independent edit of
/// the right segment isolates a writable EC comp; editing the right never pollutes the left;
/// dirty spans back-project (and widen on unknown) and survive a cache-cleared recompute.
#[test]
fn split_isolates_the_comp_and_the_dirty_spans_back_project() {
    let mut fx = fixture("d04-06-split");
    let b = fx.baseline.clips["B"].clone();
    // Split B at seq 150.
    let split = fx
        .client
        .call("razor", &json!({"sequence": fx.baseline.sequence, "clip": b.clip, "time": (150 * FRAME_TICK).to_string(), "expect_generation": fx.generation}))
        .expect("razor");
    let right = split["right"].as_str().expect("right").to_string();
    assert_eq!(split["right_source_in"], json!((90 * FRAME_TICK).to_string()), "the right segment's src in is 90");
    let right_record = assemble_binding_record(&BindingInputs {
        binding_id: 2,
        source: (fx.baseline.sequence.parse().expect("seq"), fx.v1.parse().expect("track"), right.parse().expect("clip"), b.item.parse().expect("item")),
        source_range: [90, 150],
        ec_project: fx.record.ec.project.clone(),
        comp: fx.built.comp.0,
        comp_frames: 144,
        comp_fps: [30, 1],
        comp_origin: 18,
        seq_origin: 78,
        handles: [12, 12],
        master: fx.record.master.clone(),
        overlay: fx.record.overlay.clone().expect("overlay"),
        fc_generation: fx.generation.clone(),
        joint_revision: "0".into(),
    });
    assert_eq!(right_record.seq_start_frame(), 150);
    assert_eq!(right_record.source_frame_at(150), Some(90), "right src in 90");
    assert_eq!(right_record.source_frame_at(150).expect("src") - right_record.ec.comp_origin, 72, "master in 72");
    fx.client.call("bind", &json!({"record": serde_json::to_value(&right_record).expect("record")})).expect("bind the right segment");
    // The left segment is untouched by the split's bookkeeping.
    let snap = fx.client.call("snapshot", &json!({})).expect("snapshot");
    let items = snap["sequences"][0]["video_tracks"][0]["items"].as_array().expect("items");
    let left = items.iter().find(|i| i["id"].as_str() == Some(b.clip.as_str())).expect("the left segment");
    assert_eq!(left["start"], json!((90 * FRAME_TICK).to_string()));
    assert_eq!(left["duration"], json!((60 * FRAME_TICK).to_string()));
    // The first independent edit of the split segment isolates a writable EC comp.
    let original_frame70 = fx.session.render_fx_hash(fx.built.comp, 70);
    let isolated = effectcraft_filmcraft::master::isolate_comp(&mut fx.session, &fx.built, "B-right isolated").expect("isolate");
    assert_ne!(isolated.0, fx.built.comp.0, "the isolated comp is a distinct item");
    let comp = fx.session.project.comp(isolated).expect("the isolated comp exists");
    let original = fx.session.project.comp(fx.built.comp).expect("the original comp exists");
    assert_eq!(comp.layers.len(), original.layers.len(), "the isolated copy carries the whole stack");
    // The pre-edit hashes of the isolated comp (inside and outside the mapped interval).
    let inside = [50i64, 60, 80, 100];
    let outside = [10i64, 41, 102, 130];
    let pre: Vec<(i64, String)> = inside.iter().chain(outside.iter()).map(|&f| (f, fx.session.render_fx_hash(isolated, f))).collect();
    // The independent edit lands on the isolated comp only.
    let (_, right_layer, right_scale_uid, _, _) = fx.built.right_halo().expect("right halo");
    let target = effectcraft_contracts::ops::Target::new(CompId::new(isolated.0), LayerId::new(right_layer.0), PropertyUid::new(*right_scale_uid));
    let receipt =
        effectcraft_filmcraft::master::multiply_interval(&mut fx.session, target, 42, 102, 1.2, "d04-06-isolated").expect("the isolated edit applies");
    assert!(receipt.is_applied());
    // The original comp never pollutes: frame 70 renders identically.
    assert_eq!(fx.session.render_fx_hash(fx.built.comp, 70), original_frame70, "the original comp is untouched");
    // The left segment's clip state is untouched by the right's edit.
    let snap = fx.client.call("snapshot", &json!({})).expect("snapshot");
    let left =
        snap["sequences"][0]["video_tracks"][0]["items"].as_array().expect("items").iter().find(|i| i["id"].as_str() == Some(b.clip.as_str())).expect("left");
    assert_eq!(left["start"], json!((90 * FRAME_TICK).to_string()));
    assert_eq!(left["duration"], json!((60 * FRAME_TICK).to_string()));
    // dirty_spans back-project onto the sequence; unknown widens to the whole bound shot.
    let (range, widened) = mapping::backproject_spans(receipt.dirty_spans.clone(), &right_record);
    assert!(!range.is_empty(), "the receipt's spans back-project onto sequence frames: {range:?}");
    assert!(!widened || range.len() == 1);
    let (wide, widened) = mapping::backproject_spans(None, &right_record);
    assert!(widened, "unknown impact widens");
    assert_eq!(wide, vec![(150, 210)], "the whole bound shot in sequence frames");
    // Verify against a cache-cleared recompute: a fresh session over the reloaded project
    // reproduces exactly the inside-changed / outside-unchanged split.
    let text = fx.session.project.to_file_json().expect("the edited project serialises");
    let mut fresh = common::ec_session();
    fresh.replace_project(effectcraft_engine::project::Project::from_json(&text).expect("the project reloads"), None);
    for (frame, want) in pre {
        let now = fresh.render_fx_hash(isolated, frame);
        let was_changed = inside.contains(&frame);
        if was_changed {
            assert_ne!(now, want, "frame {frame} inside the interval changed after the recompute");
        } else {
            assert_eq!(now, want, "frame {frame} outside the interval is unchanged after the recompute");
        }
    }
}

/// Every edit op updates the clips and the binding stays consistent: move, duplicate,
/// overwrite, lift/ripple with the locked-bed refusal, and unbind/rebind (source stays
/// playable, EC stays editable, a stale generation refuses).
#[test]
fn every_edit_op_updates_clips_and_bindings_without_polluting() {
    let mut fx = fixture("d04-06-ops");
    let c = fx.baseline.clips["C"].clone();
    // Move C into the gap the lift opens.
    fx.client
        .call("lift", &json!({"sequence": fx.baseline.sequence, "in_frame": 120, "out_frame_inclusive": 179, "expect_generation": fx.generation}))
        .expect("lift");
    fx.client.call("move_clip", &json!({"sequence": fx.baseline.sequence, "clip": c.clip, "frame": 150, "expect_generation": fx.generation})).expect("move");
    let snap = fx.client.call("snapshot", &json!({})).expect("snapshot");
    let moved =
        snap["sequences"][0]["video_tracks"][0]["items"].as_array().expect("items").iter().find(|i| i["id"].as_str() == Some(c.clip.as_str())).expect("C");
    assert_eq!(moved["start"], json!((150 * FRAME_TICK).to_string()), "C moved to 150");
    // Duplicate: a fresh clip on a fresh track, the original untouched.
    let dup = fx.client.call("duplicate", &json!({"sequence": fx.baseline.sequence, "clip": c.clip, "expect_generation": fx.generation})).expect("duplicate");
    let dup_clip = dup["clip"].as_str().expect("clip").to_string();
    assert_ne!(dup_clip, c.clip);
    let snap = fx.client.call("snapshot", &json!({})).expect("snapshot");
    let vtracks = snap["sequences"][0]["video_tracks"].as_array().expect("vt");
    let on_dup_track = vtracks.iter().find(|t| t["id"] == dup["track"]).expect("the fresh track");
    assert_eq!(on_dup_track["items"].as_array().map(Vec::len), Some(1));
    // Overwrite: a disposable clip lands on an empty slot without removing anything.
    let placed = fx.client.call("place", &json!({"sequence": fx.baseline.sequence, "item": fx.baseline.clips["C"].item, "new_track": true, "time": "0", "source_in": "0", "duration": (30 * FRAME_TICK).to_string(), "expect_generation": fx.generation})).expect("place the disposable");
    let over = fx
        .client
        .call(
            "overwrite",
            &json!({"sequence": fx.baseline.sequence, "clip": placed["clip"], "track": placed["track"], "frame": 100, "expect_generation": fx.generation}),
        )
        .expect("overwrite");
    assert_eq!(over["removed"].as_array().map(Vec::len), Some(0), "nothing was overwritten");
    assert_eq!(over["start"], json!((100 * FRAME_TICK).to_string()));
    // Lift/ripple with the locked bed: atomic refusal, then a clean ripple. The refusal targets
    // [180,210) — B's right segment — because the earlier lift already split the bed around the
    // [120,180) gap, so that range is the one the locked bed's tail piece still covers.
    let bed = snap["sequences"][0]["audio_tracks"][0]["id"].as_str().expect("bed").to_string();
    let items_before = snap["sequences"][0]["video_tracks"][0]["items"].clone();
    fx.client.call("set_lock", &json!({"sequence": fx.baseline.sequence, "track": bed, "locked": true})).expect("lock the bed");
    let err = fx
        .client
        .call("extract", &json!({"sequence": fx.baseline.sequence, "in_frame": 180, "out_frame_inclusive": 209, "expect_generation": fx.generation}))
        .expect_err("the locked bed refuses");
    assert!(err.to_string().contains("LOCKED_TRACK"), "{err}");
    let snap = fx.client.call("snapshot", &json!({})).expect("snapshot");
    assert_eq!(snap["sequences"][0]["video_tracks"][0]["items"], items_before, "the refused ripple changed nothing");
    fx.client.call("set_lock", &json!({"sequence": fx.baseline.sequence, "track": bed, "locked": false})).expect("unlock");
    let resp = fx
        .client
        .call("extract", &json!({"sequence": fx.baseline.sequence, "in_frame": 180, "out_frame_inclusive": 209, "expect_generation": fx.generation}))
        .expect("the unlocked ripple");
    assert_eq!(resp["gap_frames"], json!(30));
    assert_eq!(resp["ripple"], json!(true));
    // Unbind: the source stays playable and the EC comp stays editable.
    let unbound = fx.client.call("unbind", &json!({"binding_id": "1"})).expect("unbind");
    assert_eq!(unbound["source_playable"], json!(true), "the source clip stays playable");
    assert_eq!(unbound["media_resolves"], json!(true));
    let target = effectcraft_filmcraft::master::halo_target(&fx.built, "right").expect("the right halo target");
    let receipt = effectcraft_filmcraft::master::multiply_interval(&mut fx.session, target, 42, 60, 1.1, "d04-06-unbound")
        .expect("the EC stays editable after the unbind");
    assert!(receipt.is_applied());
    let snap = fx.client.call("snapshot", &json!({})).expect("snapshot");
    assert_eq!(snap["bindings"]["bindings"].as_array().map(Vec::len), Some(0), "binding 1 is gone from the manifest");
    // Rebind with a stale generation refuses, naming the recoverable revision.
    let mut stale = fx.record.clone();
    stale.fc_generation = "0".into();
    let err =
        fx.client.call("rebind", &json!({"binding_id": "1", "record": serde_json::to_value(&stale).expect("record")})).expect_err("the stale record refuses");
    match err {
        effectcraft_filmcraft::d04::D04Error::Refused(r) => {
            assert_eq!(r.code, "STALE_SELECTION", "{r}");
            assert_eq!(r.recoverable_revision.as_deref(), Some(fx.generation.as_str()));
        }
        other => panic!("expected STALE_SELECTION, got {other:?}"),
    }
}

/// Render one comp frame and hash its exact pixels (used for the pollution checks).
trait RenderHash {
    fn render_fx_hash(&self, comp: effectcraft_engine::project::ItemId, frame: i64) -> String;
}

impl RenderHash for effectcraft_engine::Session {
    fn render_fx_hash(&self, comp: effectcraft_engine::project::ItemId, frame: i64) -> String {
        let image = effectcraft_filmcraft::master::render_frame(self, comp, frame, [30, 1]);
        let mut bytes = Vec::with_capacity(image.data.len() * 16);
        for px in &image.data {
            for c in px {
                bytes.extend_from_slice(&c.to_bits().to_le_bytes());
            }
        }
        sha256::hex(&bytes)
    }
}
