//! D04-03 · T03 + T06 (queue) — the transparent binding end to end: clip B's extended source
//! `[30, 150)` rendered as a 144-frame full-res straight-alpha no-audio ProRes 4444 master inside
//! a disposable working copy (the pre-existing render queue items untouched), the master placed
//! over sequence `[90, 210)` on a dedicated overlay track with a manifest that records every
//! identity, clean boundaries at frames 89/90/209/210 across two consecutive reworks, and the
//! guarantee that a missing master blocks delivery while the previous export stays intact.

use std::path::PathBuf;
use std::time::Duration;

use effectcraft_filmcraft::binding::MasterRef;
use effectcraft_filmcraft::d04::D04Error;
use effectcraft_filmcraft::master::{BindingInputs, HaloSpec, MasterSpec, assemble_binding_record};
use serde_json::{Value, json};

use effectcraft_filmcraft::process::{WorkerClient, WorkerProcess};

use crate::common::{self, Workspace};

const FRAME_TICK: i64 = 8_467_200_000;

/// Build the EC master project (plate + two halos + time probe) and render the official master
/// through the real render queue. `preseed` adds an unrelated queue item that must stay untouched.
fn render_official_master(
    session: &mut effectcraft_engine::Session,
    ws: &Workspace,
    label: &str,
    spec: MasterSpec,
    preseed: bool,
) -> (PathBuf, effectcraft_filmcraft::master::MasterReport, Option<Value>) {
    let stage = ws.out("stage");
    std::fs::create_dir_all(&stage).expect("stage dir");
    let ecproj = stage.join(format!("{label}.ecproj"));
    let output = stage.join(format!("{label}-b-001.mov"));
    let built = effectcraft_filmcraft::master::build_master_ecproj(session, &spec, &ecproj).expect("build the master ecproj");
    let started = std::time::Instant::now();
    let (report, untouched) = effectcraft_filmcraft::master::render_master(session, &built, &output, preseed).expect("render the master");
    eprintln!("[{label}] master render: 144 frames in {:?}", started.elapsed());
    (output, report, untouched)
}

/// One straight-alpha composite over an opaque background, in **linear light** (the light the
/// real compositor blends in), per channel.
fn over(px: [u8; 4], bg: [u8; 3]) -> [u8; 3] {
    let a = f32::from(px[3]) / 255.0;
    let lin = |v: u8| filmcraft_color::srgb_to_linear(f32::from(v) / 255.0);
    let back = |v: f32| (filmcraft_color::linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0).round() as u8;
    [back(a * lin(px[0]) + (1.0 - a) * lin(bg[0])), back(a * lin(px[1]) + (1.0 - a) * lin(bg[1])), back(a * lin(px[2]) + (1.0 - a) * lin(bg[2]))]
}

fn pixel_at(rgba: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * w + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

/// The real 144-frame full-res ProRes 4444 master: the file exists and decodes with the real FC
/// media stack to exactly 144 frames; the plate (a guide layer) is excluded so the master really
/// carries alpha — transparent, semi-transparent (the 50 % halo, straight, **not** double
/// premultiplied) and opaque populations; no audio; the pre-existing render queue item is
/// byte-identical before and after; the file hashes.
#[test]
fn the_master_renders_full_res_straight_alpha_with_no_audio() {
    let ws = Workspace::new("d04-03-master");
    let (_proc, _client, _baseline) = common::build_baseline(&ws);
    let mut session = common::ec_session();
    let (output, report, untouched) = render_official_master(&mut session, &ws, "master-a", common::master_spec(&ws), true);
    let meta = std::fs::metadata(&output).expect("master metadata");
    assert!(meta.len() > 100_000, "the master file really landed ({} bytes)", meta.len());
    assert_eq!(report.status_label, "Done");
    // The pre-existing, descheduled queue item is untouched by the master render.
    let untouched = untouched.expect("the preseed comparison rides along");
    assert_eq!(untouched["unchanged"], json!(true), "the pre-existing render queue item is byte-identical after the render");
    // The real FC media stack decodes it: 144 frames, alpha, no audio.
    let source = filmcraft_media::open_path(&output, &filmcraft_codecs::openers()).expect("decode the master");
    let info = source.info();
    let video = info.video.as_ref().expect("the master carries video");
    assert_eq!((video.width, video.height), (1920, 1080), "full resolution");
    assert!(video.has_alpha, "the master carries alpha");
    assert!(info.audio_streams.is_empty(), "the master carries no audio");
    let rate = video.frame_rate;
    let mut frames = 0i64;
    let mut frame72: Option<Vec<u8>> = None;
    let mut t = rate.tick_of(0);
    // The pinned decoder clamps requests past the end to the last frame instead of failing, so
    // the walk is bounded by the file's declared duration — and every frame inside it is really
    // decoded here (a decode error fails the test, it does not end the walk silently).
    let end = info.duration;
    while t < end {
        let frame = source
            .video_frame(filmcraft_media::FrameRequest { time: t, scale: 1.0 })
            .unwrap_or_else(|e| panic!("frame {t} of the declared duration must decode: {e}"));
        frames += 1;
        if frames == 72 {
            frame72 = Some(frame.to_rgba8());
        }
        t += rate.frame_duration();
    }
    assert_eq!(frames, 144, "the decoded frame count is exactly 144");
    let rgba = frame72.expect("frame 72 decoded");
    let w = 1920u32;
    // The plate is a guide layer and stays out of the master: the background is transparent.
    let clear = pixel_at(&rgba, w, 100, 950);
    assert_eq!(clear[3], 0, "the background is fully transparent (the plate leaked in otherwise)");
    // The right halo is opaque; the left halo (50 % opacity, the **cool** one: declared
    // [0.30, 0.76, 1.00]) is semi-transparent with straight alpha: its RGB stays at its own
    // full intensity — a double premultiply would scale every channel by the alpha (≈ halving
    // [78, 193, 255] down to [39, 96, 127]).
    let opaque = pixel_at(&rgba, w, 1300, 540);
    assert_eq!(opaque[3], 255, "the right halo is opaque");
    let semi = pixel_at(&rgba, w, 600, 540);
    assert!((110..=150).contains(&semi[3]), "the left halo is ~50 % alpha: {}", semi[3]);
    let (_, left) = common::master_halo_specs();
    for (got, want) in semi.iter().zip(left.color) {
        assert!((f32::from(*got) / 255.0 - want).abs() < 0.06, "straight alpha keeps the cool halo at its declared full intensity: {semi:?} vs {left:?}");
    }
    // The composite over black is monotone in the background and far from the double-premultiplied
    // value (a²·fg): with a ≈ 0.5 and the cool halo's red at 78, the correct red over black is
    // ≈ 55 in sRGB while a double premultiply would land near 19 — the check has teeth. (The full
    // tolerance-over-backgrounds evidence lives in d04_05, end to end on the delivered frames.)
    let a = f32::from(semi[3]) / 255.0;
    let over_black = over(semi, [0, 0, 0]);
    let over_white = over(semi, [255, 255, 255]);
    assert!(over_black[0] < over_white[0], "the composite is monotone in the background");
    let double_premul_red = (a * a * f32::from(semi[0])) as u8;
    assert!(
        i32::from(over_black[0]) - i32::from(double_premul_red) > 30,
        "the straight blend is far from the double-premultiplied one: {} vs {double_premul_red}",
        over_black[0]
    );
    // The file hashes with the crate's own SHA-256.
    let hash = common::file_hash(&output);
    assert!(hash.starts_with("sha256:") && hash.len() == 7 + 64, "the master hashes: {hash}");
}

/// The video-track items of one track of a snapshot.
fn track_items(snapshot: &Value, track_id: &str) -> Vec<Value> {
    let seq = &snapshot["sequences"][0];
    seq["video_tracks"]
        .as_array()
        .expect("video tracks")
        .iter()
        .chain(seq["audio_tracks"].as_array().expect("audio tracks").iter())
        .find(|t| t["id"].as_str() == Some(track_id))
        .map(|t| t["items"].as_array().cloned().expect("items"))
        .unwrap_or_default()
}

/// How many items of `track_id` cover sequence `frame`.
fn covers(items: &[Value], frame: i64) -> usize {
    items
        .iter()
        .filter(|i| {
            let s = i["start"].as_str().expect("t").parse::<i64>().expect("int") / FRAME_TICK;
            let d = i["duration"].as_str().expect("t").parse::<i64>().expect("int") / FRAME_TICK;
            frame >= s && frame < s + d
        })
        .count()
}

/// The coordinated overlay run: worker + baseline + rendered master + placed overlay + binding.
struct OverlayRun {
    ws: Workspace,
    _proc: WorkerProcess,
    client: WorkerClient,
    baseline: common::Baseline,
    session: effectcraft_engine::Session,
    spec: MasterSpec,
    master_path: PathBuf,
    master_hash: String,
    master_item: String,
    generation: String,
    v1: String,
    v1_before: Vec<Value>,
    overlay_track: String,
    overlay_clip: String,
    track_index: i64,
}

impl OverlayRun {
    fn record_for(&self, sha256: &str, joint_revision: &str) -> effectcraft_filmcraft::binding::BindingRecord {
        let b = self.baseline.clips["B"].clone();
        assemble_binding_record(&BindingInputs {
            binding_id: 1,
            source: (
                self.baseline.sequence.parse().expect("seq"),
                self.v1.parse().expect("track"),
                b.clip.parse().expect("clip"),
                b.item.parse().expect("item"),
            ),
            source_range: [30, 150],
            ec_project: self.ws.out("stage/ov.ecproj").to_string_lossy().into_owned(),
            comp: self.session.project.comps().next().map(|(id, _)| id.0).expect("the comp"),
            comp_frames: 144,
            comp_fps: [30, 1],
            comp_origin: 18,
            seq_origin: 78,
            handles: [12, 12],
            master: MasterRef {
                path: self.master_path.to_string_lossy().into_owned(),
                sha256: sha256.to_string(),
                frames: 144,
                has_alpha: true,
                master_in_frames: 12,
            },
            overlay: effectcraft_filmcraft::binding::OverlayRef {
                item: self.master_item.clone(),
                track: self.overlay_track.clone(),
                clip: self.overlay_clip.clone(),
                track_index: self.track_index,
            },
            fc_generation: self.generation.clone(),
            joint_revision: joint_revision.to_string(),
        })
    }
}

/// Build, render, import, place `[12, 132)` over `[90, 210)` and bind.
fn overlay_setup(label: &str) -> OverlayRun {
    let ws = Workspace::new(label);
    let (proc, client, baseline) = common::build_baseline(&ws);
    let snap0 = client.call("snapshot", &json!({})).expect("snapshot");
    let generation = snap0["generation"].as_str().expect("gen").to_string();
    let v1 = snap0["sequences"][0]["video_tracks"][0]["id"].as_str().expect("v1").to_string();
    let v1_before = track_items(&snap0, &v1);
    let mut session = common::ec_session();
    let spec = common::master_spec(&ws);
    let (master_path, _report, _untouched) = render_official_master(&mut session, &ws, "ov", spec.clone(), false);
    // The manifest hash is the real file's (the full decode-count verification runs in the
    // master test above and on a still through `verify_master` in d04_05).
    let master_hash = common::file_hash(&master_path);
    assert!(master_hash.starts_with("sha256:"));
    let imported = client.call("import_media", &json!({"items": [{"role": "master", "path": master_path.to_string_lossy()}]})).expect("import the master");
    let master_item = imported["items"]["master"]["item"].as_str().expect("item").to_string();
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
    let overlay_track = placed["track"].as_str().expect("track").to_string();
    let overlay_clip = placed["clip"].as_str().expect("clip").to_string();
    let track_index = placed["track_index"].as_i64().expect("index");
    let run = OverlayRun {
        ws,
        _proc: proc,
        client,
        baseline,
        session,
        spec,
        master_path,
        master_hash: master_hash.clone(),
        master_item,
        generation,
        v1,
        v1_before,
        overlay_track,
        overlay_clip,
        track_index,
    };
    let record = run.record_for(&master_hash, "0");
    run.client.call("bind", &json!({"record": serde_json::to_value(&record).expect("record")})).expect("bind");
    run
}

/// The overlay placement, the full manifest, the boundaries, two reworks, and the offline-master
/// delivery block — all on the real files.
#[test]
fn the_overlay_manifest_boundaries_and_reworks_hold_on_real_files() {
    let mut run = overlay_setup("d04-03-overlay");
    manifest_and_boundaries(&run);
    first_delivery_and_reworks(&mut run);
    offline_master_blocks_delivery(&run);
}

/// The manifest records every identity the requirements name, and the boundaries hold at
/// frames 89/90/209/210 with zero leakage.
fn manifest_and_boundaries(run: &OverlayRun) {
    let snap = run.client.call("snapshot", &json!({})).expect("snapshot");
    let manifest = &snap["bindings"];
    assert_eq!(manifest["bindings"].as_array().map(Vec::len), Some(1), "exactly one binding");
    let rec = &manifest["bindings"][0];
    let b = run.baseline.clips["B"].clone();
    assert_eq!(rec["source"]["clip"], json!(b.clip), "the manifest records the distinct source clip");
    assert_eq!(rec["overlay"]["clip"], json!(run.overlay_clip), "and the distinct overlay clip");
    assert_ne!(rec["source"]["clip"], rec["overlay"]["clip"]);
    assert_eq!(rec["ec"]["comp"], json!(run.session.project.comps().next().map(|(id, _)| id.0).expect("the comp").to_string()));
    assert_eq!(rec["handles"], json!([12, 12]));
    assert_eq!(rec["ec"]["comp_origin"], json!(18));
    assert_eq!(rec["ec"]["seq_origin"], json!(78));
    assert_eq!(rec["master"]["sha256"], json!(run.master_hash));
    assert_eq!(rec["master"]["master_in_frames"], json!(12));
    // Boundaries: frames 89/90/209/210 and the "exactly one active overlay" rule everywhere.
    let overlay_items = track_items(&snap, &run.overlay_track);
    assert_eq!(overlay_items.len(), 1, "one overlay item on its own track");
    for (frame, want) in [(0, 0), (89, 0), (90, 1), (126, 1), (209, 1), (210, 0), (239, 0)] {
        assert_eq!(covers(&overlay_items, frame), want, "frame {frame} overlay coverage");
    }
    // Zero leakage: the picture track is untouched, both audio beds are untouched, the reference
    // plate never entered the FC sequence, and the master adds no audio.
    assert_eq!(track_items(&snap, &run.v1), run.v1_before, "the neighbor clips never change");
    assert_eq!(snap["sequences"][0]["audio_tracks"].as_array().map(Vec::len), Some(2), "still exactly two audio tracks");
    let all_items: Vec<&Value> =
        snap["sequences"][0]["video_tracks"].as_array().expect("vt").iter().flat_map(|t| t["items"].as_array().expect("i").iter()).collect();
    let b = run.baseline.clips["B"].clone();
    let allowed = [b.item.clone(), run.baseline.clips["A"].item.clone(), run.baseline.clips["C"].item.clone(), run.master_item.clone()];
    assert!(all_items.iter().all(|i| allowed.contains(&i["item"].as_str().expect("item").to_string())), "no reference plate leaked into the sequence");
}

/// A first successful delivery (range-limited for speed), then two consecutive reworks: a new
/// master render + rebind each time, the overlay stays singular and the boundaries stay clean.
fn first_delivery_and_reworks(run: &mut OverlayRun) {
    let delivery = run.ws.out("delivery");
    std::fs::create_dir_all(&delivery).expect("delivery dir");
    let task = run
        .client
        .spawn_task(
            "export_sequence",
            &json!({"sequence": run.baseline.sequence, "output_dir": delivery.to_string_lossy(), "start_frame": 85, "end_frame": 95}),
        )
        .expect("spawn the export");
    let receipt = run.client.wait_task(&task, Duration::from_secs(300)).expect("the first export delivers");
    assert_eq!(receipt["frames"]["count"], json!(10));
    assert!(delivery.join("frames").join("frame_00085.png").exists(), "the delivered frames really landed");
    let mut last_hash = run.master_hash.clone();
    for round in 1..=2i64 {
        let mut rework = run.spec.clone();
        for halo in &mut rework.halos {
            if halo.name == "right" {
                let shift = 8.0 * round as f64;
                halo.position_keys = halo.position_keys.iter().map(|(f, p)| (*f, [p[0] + shift, p[1], p[2]])).collect::<Vec<_>>();
                let right: &mut HaloSpec = halo;
                right.position = [right.position[0] + shift, right.position[1], right.position[2]];
            }
        }
        // The rework re-renders over the same delivery path (the worker's skipExisting is off).
        let (path2, _report2, _untouched2) = render_official_master(&mut run.session, &run.ws, "ov", rework, false);
        assert_eq!(path2, run.master_path, "the rework re-renders to the same delivery path");
        let hash = common::file_hash(&run.master_path);
        assert_ne!(hash, last_hash, "the reworked master really changed (round {round})");
        last_hash = hash.clone();
        let mut record = run.record_for(&hash, &round.to_string());
        record.joint_revision = round.to_string();
        run.client.call("rebind", &json!({"binding_id": "1", "record": serde_json::to_value(&record).expect("record")})).expect("rebind");
        let snap = run.client.call("snapshot", &json!({})).expect("snapshot");
        assert_eq!(snap["bindings"]["bindings"][0]["master"]["sha256"], json!(hash), "the manifest carries the reworked master (round {round})");
        assert_eq!(snap["bindings"]["bindings"][0]["joint_revision"], json!(round.to_string()));
        let overlay_items = track_items(&snap, &run.overlay_track);
        assert_eq!(overlay_items.len(), 1, "still exactly one active overlay (round {round})");
        for (frame, want) in [(89, 0), (90, 1), (209, 1), (210, 0)] {
            assert_eq!(covers(&overlay_items, frame), want, "frame {frame} coverage after rework {round}");
        }
        assert_eq!(track_items(&snap, &run.v1), run.v1_before, "the picture track is untouched by the rework {round}");
    }
}

/// The missing master blocks delivery — and the previous export stays intact.
fn offline_master_blocks_delivery(run: &OverlayRun) {
    let delivery = run.ws.out("delivery");
    std::fs::remove_file(&run.master_path).expect("remove the master");
    let task = run
        .client
        .spawn_task(
            "export_sequence",
            &json!({"sequence": run.baseline.sequence, "output_dir": delivery.to_string_lossy(), "start_frame": 85, "end_frame": 95}),
        )
        .expect("spawn the blocked export");
    let err = run.client.wait_task(&task, Duration::from_secs(120)).expect_err("the offline master blocks delivery");
    match err {
        D04Error::Refused(r) => {
            assert_eq!(r.code, "MASTER_OFFLINE", "the typed refusal names the offline master: {r}");
            assert!(r.allowed_actions.iter().any(|a| a == "restore_the_master"), "the refusal names the recovery: {r:?}");
        }
        other => panic!("expected MASTER_OFFLINE, got {other:?}"),
    }
    assert!(delivery.join("frames").join("frame_00085.png").exists(), "the previous export stays intact");
    let leftovers: Vec<PathBuf> = std::fs::read_dir(&delivery)
        .expect("read delivery")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.file_name().map(|n| n.to_string_lossy().starts_with(".staging-")).unwrap_or(false))
        .collect();
    assert!(leftovers.is_empty(), "the failed delivery left no staging behind: {leftovers:?}");
}
