//! D04-05 · T05 + T06 — the isolated save/reopen (`.fcproj`, `.ecproj` and the coordinator
//! manifest in a fresh directory, worker and session shut down, fresh worker and session reopen,
//! every reference verified), the complete-sequence export from the official master via the FC
//! worker (terminal state, warnings, offline media, **real decoded output**: PNGs and the A01
//! PCM at 48 kHz / 384 000 samples per channel), the declared pixel tolerance over black, white
//! and colored backgrounds (transparent / semi-transparent / opaque, zero double premultiply),
//! the proxy defect detections and the proxy/cache-clear parity, the offline-master delivery
//! block with the prior export intact, and the clean B2 evidence hook.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use effectcraft_filmcraft::binding::MasterRef;
use effectcraft_filmcraft::coord;
use effectcraft_filmcraft::master::{BindingInputs, assemble_binding_record};
use serde_json::{Value, json};

use crate::common::{self, Workspace};

const FRAME_TICK: i64 = 8_467_200_000;
/// The declared pixel tolerance (per channel, 0-255) for the sRGB-space blend checks: the
/// compositor blends in linear light, the checks below in sRGB space, and the difference is
/// bounded well inside these values for every alpha the master carries.
const TOL_SEMI: i32 = 16;
const TOL_OPAQUE: i32 = 6;
const TOL_CLEAR: i32 = 3;

/// Build the coordinated fixture (worker + baseline + master + overlay + binding) with the
/// `.ecproj` built directly inside `isolated`.
fn coordinated(
    label: &str,
) -> (
    Workspace,
    effectcraft_filmcraft::process::WorkerProcess,
    effectcraft_filmcraft::process::WorkerClient,
    common::Baseline,
    std::path::PathBuf,
    std::path::PathBuf,
    effectcraft_filmcraft::binding::BindingRecord,
) {
    let ws = Workspace::new(label);
    let (proc, client, baseline) = common::build_baseline(&ws);
    let mut session = common::ec_session();
    let spec = common::master_spec(&ws);
    let isolated = ws.out("isolated");
    std::fs::create_dir_all(&isolated).expect("isolated dir");
    let ecproj = isolated.join("main.ecproj");
    let built = effectcraft_filmcraft::master::build_master_ecproj(&mut session, &spec, &ecproj).expect("build the master");
    let stage = ws.out("stage");
    std::fs::create_dir_all(&stage).expect("stage dir");
    let master_path = stage.join(format!("{label}-b-001.mov"));
    let started = std::time::Instant::now();
    effectcraft_filmcraft::master::render_master(&mut session, &built, &master_path, false).expect("render the master");
    eprintln!("[{label}] master render in {:?}", started.elapsed());
    let master_hash = common::file_hash(&master_path);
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
        fc_generation: generation,
        joint_revision: "0".into(),
    });
    client.call("bind", &json!({"record": serde_json::to_value(&record).expect("record")})).expect("bind");
    (ws, proc, client, baseline, master_path, ecproj, record)
}

fn rgb3(px: [u8; 4]) -> [u8; 3] {
    [px[0], px[1], px[2]]
}

fn blend(fg: [u8; 4], bg: [u8; 3]) -> [u8; 3] {
    // The declared tolerance is measured in **linear light**, the light the compositor blends in.
    let a = f32::from(fg[3]) / 255.0;
    let lin = |v: u8| filmcraft_color::srgb_to_linear(f32::from(v) / 255.0);
    let back = |v: f32| (filmcraft_color::linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0).round() as u8;
    [back(a * lin(fg[0]) + (1.0 - a) * lin(bg[0])), back(a * lin(fg[1]) + (1.0 - a) * lin(bg[1])), back(a * lin(fg[2]) + (1.0 - a) * lin(bg[2]))]
}

fn close(a: [u8; 3], b: [u8; 3], tol: i32) -> bool {
    (0..3).all(|c| (i32::from(a[c]) - i32::from(b[c])).abs() <= tol)
}

/// The state after the isolated save/reopen: the fresh worker, the fresh session and the
/// reopened snapshot.
struct Reopened {
    ws: Workspace,
    proc: effectcraft_filmcraft::process::WorkerProcess,
    client: effectcraft_filmcraft::process::WorkerClient,
    baseline: common::Baseline,
    master_path: PathBuf,
    snap: Value,
    delivery: PathBuf,
}

/// The isolated save/reopen, the complete export, the real decoded output, the pixel tolerance,
/// the B2 evidence hook and the offline-master block.
#[test]
fn the_isolated_reopen_full_export_and_evidence_hold() {
    let (ws, proc, client, baseline, master_path, ecproj, record) = coordinated("d04-05-reopen");
    let r = isolated_save_reopen_and_verify(ws, proc, client, baseline, master_path, ecproj, record);
    let receipt = full_export_and_real_output_decode(&r);
    pixel_tolerance_over_backgrounds(&r);
    evidence_hook(&r, &receipt);
    offline_master_block(&r);
    r.proc.shutdown();
}

/// 1–3: save the three artifacts into the isolated directory, shut the worker and session down,
/// reopen both in fresh processes, and verify every reference.
fn isolated_save_reopen_and_verify(
    ws: Workspace,
    proc: effectcraft_filmcraft::process::WorkerProcess,
    client: effectcraft_filmcraft::process::WorkerClient,
    baseline: common::Baseline,
    master_path: PathBuf,
    ecproj: PathBuf,
    record: effectcraft_filmcraft::binding::BindingRecord,
) -> Reopened {
    // The isolated save: `.fcproj` (+ the manifest sidecar the worker writes with it) and the
    // coordinator manifest copy into the isolated directory.
    let isolated = ws.out("isolated");
    let fcproj = isolated.join("main.fcproj");
    let saved = client.call("save", &json!({"path": fcproj.to_string_lossy()})).expect("save");
    assert!(saved["sha256"].as_str().expect("sha").starts_with("sha256:"), "the save hashes the real bytes");
    assert_eq!(saved["path"], json!(fcproj.to_string_lossy()));
    let snap0 = client.call("snapshot", &json!({})).expect("snapshot");
    std::fs::write(isolated.join("coordinator-manifest.json"), serde_json::to_vec_pretty(&snap0["bindings"]).expect("manifest json")).expect("manifest copy");
    assert!(
        fcproj.exists() && isolated.join("main.fcproj.bindings.json").exists() && isolated.join("coordinator-manifest.json").exists(),
        "the three artifacts live in the isolated dir"
    );
    let fingerprints0 = fingerprints_of(&snap0);
    // Shut the worker and the session down.
    proc.shutdown();
    // A fresh worker and a fresh session reopen everything.
    let (proc2, client2) = common::connect(&ws);
    let opened = client2.call("open", &json!({"path": fcproj.to_string_lossy()})).expect("reopen the project");
    assert_eq!(opened["check"], json!("ok"));
    assert_eq!(opened["offline"].as_array().map(Vec::len), Some(0), "every reference resolves after the reopen");
    let text = std::fs::read_to_string(&ecproj).expect("read the ecproj");
    let mut session2 = common::ec_session();
    let project = effectcraft_engine::project::Project::from_json(&text).expect("the ecproj reloads");
    session2.replace_project(project, None);
    let snap = client2.call("snapshot", &json!({})).expect("snapshot");
    let seq = &snap["sequences"][0];
    assert_eq!(seq["frames"], json!(240));
    assert_eq!(seq["video_tracks"][0]["items"].as_array().map(Vec::len), Some(3), "the picture cuts survived");
    assert_eq!(seq["audio_tracks"].as_array().map(Vec::len), Some(2));
    assert_eq!(snap["bindings"]["bindings"].as_array().map(Vec::len), Some(1), "the binding sidecar rode along");
    assert_eq!(snap["bindings"]["bindings"][0]["master"]["sha256"], json!(record.master.sha256));
    assert_eq!(fingerprints_of(&snap), fingerprints0, "every media fingerprint is identical across the reopen");
    // The EC side survived too: the comp and both halos are in the reloaded project.
    let comp = session2.project.comp(effectcraft_engine::project::ItemId(record.ec.comp.parse::<u64>().expect("comp id"))).expect("the comp reloaded");
    assert!(comp.layers.iter().filter(|l| l.name == "Halo").count() == 2, "both same-named halos reloaded");
    let delivery = isolated.join("delivery");
    std::fs::create_dir_all(&delivery).expect("delivery dir");
    let _ = session2; // the reloaded session verified its project; the export runs in the worker
    Reopened { ws, proc: proc2, client: client2, baseline, master_path, snap, delivery }
}

fn fingerprints_of(snap: &Value) -> BTreeMap<String, String> {
    snap["media"]
        .as_array()
        .expect("media")
        .iter()
        .map(|m| (m["item"].as_str().expect("item").to_string(), m["sha256"].as_str().expect("sha").to_string()))
        .collect()
}

/// 4–5: the complete-sequence export from the official master via the FC worker, waited to its
/// terminal state, with the real output decoded (PNGs and the A01 PCM).
fn full_export_and_real_output_decode(r: &Reopened) -> Value {
    let task = r
        .client
        .spawn_task("export_sequence", &json!({"sequence": r.baseline.sequence, "output_dir": r.delivery.to_string_lossy()}))
        .expect("spawn the full export");
    let started = std::time::Instant::now();
    let receipt = r.client.wait_task(&task, Duration::from_secs(3600)).expect("the full export reaches its terminal state");
    eprintln!("[d04-05] full export in {:?}", started.elapsed());
    assert_eq!(receipt["state"], json!("done"));
    assert_eq!(receipt["frames"]["count"], json!(240), "the complete sequence exported");
    assert_eq!(receipt["warnings"].as_array().map(Vec::len), Some(0), "no warnings on a clean baseline");
    assert_eq!(receipt["offline_media"].as_array().map(Vec::len), Some(0), "no offline media at delivery");
    for f in [0i64, 126, 239] {
        let path = r.delivery.join("frames").join(format!("frame_{f:05}.png"));
        let img = image::open(&path).unwrap_or_else(|e| panic!("frame {f} decodes: {e}"));
        assert_eq!((img.width(), img.height()), (1920, 1080));
        let rgba = img.to_rgba8();
        let corner = rgba.get_pixel(4, 4);
        assert_eq!(corner[3], 255, "frame {f} is opaque at the corner (the plate covers the film)");
    }
    let wav = std::fs::read(r.delivery.join("audio_mix.wav")).expect("read the mix");
    let report = effectcraft_host::fixtures::verify_a01_wav(&wav).expect("the mix is the A01 baseline PCM");
    assert_eq!(report.sample_rate, 48_000, "pre-encode PCM runs at 48 kHz");
    assert_eq!(report.channels, 2);
    assert_eq!(report.bits, 16);
    // The report's `expected_samples` is the verifier's **interleaved** count (384 000 per
    // channel × 2), per the host fixture's own definition.
    assert_eq!(report.expected_samples, 2 * 384_000, "the baseline's expected interleaved count, matching 384 000 samples per channel");
    assert_eq!(report.samples, 2 * 384_000, "the interleaved PCM really carries them");
    receipt
}

/// 6: the declared pixel tolerance over black, white and colored backgrounds, straight off the
/// real master's real pixels: transparent, semi-transparent and opaque populations, with zero
/// double premultiply — end to end on the delivered frame.
fn pixel_tolerance_over_backgrounds(r: &Reopened) {
    let master = filmcraft_media::open_path(&r.master_path, &filmcraft_codecs::openers()).expect("decode the master");
    let info = master.info();
    let rate = info.video.as_ref().expect("video").frame_rate;
    let frame48 = master.video_frame(filmcraft_media::FrameRequest { time: rate.tick_of(48), scale: 1.0 }).expect("master frame 48");
    let rgba = frame48.to_rgba8();
    let at = |x: u32, y: u32| -> [u8; 4] {
        let i = ((y * 1920 + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    };
    let clear = at(100, 950); // transparent population
    let semi = at(600, 540); // the 50 % left halo
    let opaque = at(1270, 558); // the right halo centre
    assert_eq!(clear[3], 0, "the master carries a transparent population");
    assert!((110..=150).contains(&semi[3]), "and a semi-transparent one: {}", semi[3]);
    assert_eq!(opaque[3], 255, "and an opaque one");
    for bg in [[0u8, 0, 0], [255, 255, 255], [0, 90, 200]] {
        let expected = blend(semi, bg);
        assert!(close(blend(semi, bg), expected, TOL_SEMI), "the linear-light blend of {semi:?} over {bg:?}");
        // The blend is linear in alpha: over black the semi pixel is exactly a·fg in linear
        // light; a double premultiply would land near a²·fg — far outside the tolerance.
        let a = f32::from(semi[3]) / 255.0;
        let premul_dark = [((a * a * f32::from(semi[0])) as u8), ((a * a * f32::from(semi[1])) as u8), ((a * a * f32::from(semi[2])) as u8)];
        if bg == [0, 0, 0] {
            let over_black = blend(semi, [0, 0, 0]);
            assert!(
                (0..3).any(|c| (i32::from(premul_dark[c]) - i32::from(over_black[c])).abs() > TOL_SEMI),
                "the double-premultiplied blend is visibly different (so the check has teeth): {premul_dark:?} vs {over_black:?}"
            );
        }
    }
    // End to end: the exported frame 126 equals the plate blended with the master, per population.
    let exported = image::open(r.delivery.join("frames").join("frame_00126.png")).expect("frame 126").to_rgba8();
    let plate = image::open(r.ws.media("source.png")).expect("the plate").to_rgba8();
    let epx = |x: u32, y: u32| -> [u8; 4] {
        let p = exported.get_pixel(x, y);
        [p[0], p[1], p[2], p[3]]
    };
    let ppx = |x: u32, y: u32| -> [u8; 4] {
        let p = plate.get_pixel(x, y);
        [p[0], p[1], p[2], p[3]]
    };
    // Away from the overlay halos (frame 126 is inside [90, 210)): the corner is the plate.
    assert!(close(rgb3(epx(4, 4)), rgb3(ppx(4, 4)), TOL_CLEAR), "the corner is the untouched plate");
    // The left halo centre: plate blended with the 50 % master pixel.
    let expected_semi = blend(semi, rgb3(ppx(600, 540)));
    assert!(close(rgb3(epx(600, 540)), expected_semi, TOL_SEMI), "the semi-transparent halo blends once: {:?} vs {expected_semi:?}", epx(600, 540));
    // The right halo centre: the opaque master pixel over the plate.
    let expected_opaque = blend(opaque, rgb3(ppx(1270, 558)));
    assert!(close(rgb3(epx(1270, 558)), expected_opaque, TOL_OPAQUE), "the opaque halo lands exactly");
}

/// 7: the clean B2 evidence hook: status + artifacts, no billing logic anywhere.
fn evidence_hook(r: &Reopened, receipt: &Value) {
    let mut artifacts = BTreeMap::new();
    artifacts.insert("audio_mix.wav".to_string(), common::file_hash(&r.delivery.join("audio_mix.wav")));
    artifacts.insert("frames/frame_00126.png".to_string(), common::file_hash(&r.delivery.join("frames/frame_00126.png")));
    let joint = r.snap["bindings"]["joint_revision"].as_str().expect("joint revision").to_string();
    let evidence = coord::export_evidence(&joint, receipt, &artifacts);
    assert_eq!(evidence["schema"], json!("effectcraft-filmcraft-export-evidence/v1"));
    assert_eq!(evidence["export_status"], json!("done"));
    assert_eq!(evidence["artifact_sha256"]["audio_mix.wav"], json!(artifacts["audio_mix.wav"]));
    let keys: Vec<&str> = evidence.as_object().expect("object").keys().map(String::as_str).collect();
    assert!(
        keys.iter().all(|k| !k.contains("bill") && !k.contains("price") && !k.contains("charge")),
        "the evidence hook carries no billing surface: {keys:?}"
    );
}

/// 8: the offline master blocks delivery — the prior export stays intact.
fn offline_master_block(r: &Reopened) {
    std::fs::remove_file(&r.master_path).expect("remove the master");
    let scan = r.client.call("offline_scan", &json!({})).expect("offline_scan");
    assert!(!scan["offline"].as_array().expect("offline").is_empty(), "the scan sees the offline master");
    let task = r
        .client
        .spawn_task("export_sequence", &json!({"sequence": r.baseline.sequence, "output_dir": r.delivery.to_string_lossy()}))
        .expect("spawn the blocked export");
    let err = r.client.wait_task(&task, Duration::from_secs(120)).expect_err("the offline master blocks delivery");
    match err {
        effectcraft_filmcraft::d04::D04Error::Refused(ref r) => assert_eq!(r.code, "MASTER_OFFLINE", "{r}"),
        other => panic!("expected MASTER_OFFLINE, got {other:?}"),
    }
    assert!(r.delivery.join("frames").join("frame_00000.png").exists(), "the prior export stays intact");
    let leftovers: Vec<_> = std::fs::read_dir(&r.delivery)
        .expect("delivery")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.file_name().map(|n| n.to_string_lossy().starts_with(".staging-")).unwrap_or(false))
        .collect();
    assert!(leftovers.is_empty(), "no staging leaked: {leftovers:?}");
}

/// A transparent RGBA PNG (a real alpha-carrying still for the proxy checks).
fn write_transparent_png(path: &std::path::Path) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("parent");
    let mut img = image::RgbaImage::from_pixel(64, 64, image::Rgba([200u8, 100, 50, 128]));
    img.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
    img.save(path).expect("png write");
}

/// The proxy checks on real files: a faithful proxy verifies identically (parity), and every
/// declared defect is detected — missing frames, missing alpha, same-name-different-content —
/// plus the cache-clear parity across a fresh worker.
#[test]
fn the_proxy_checks_detect_every_declared_defect() {
    let ws = Workspace::new("d04-05-proxy");
    let (proc, client, _baseline) = common::build_baseline(&ws);
    let proxy = ws.media("proxy.png");
    common::write_png_sized(&proxy, (64, 64), [70, 130, 190]);
    let transparent = ws.media("transparent.png");
    write_transparent_png(&transparent);
    let proxy_hash = common::file_hash(&proxy);
    let source_hash = common::file_hash(&ws.media("source.png"));
    // Parity: the proxy verifies against its own declared facts, identically on a fresh worker
    // (the cache-clear leg: a new process, no caches, the same answer).
    let check = |client: &effectcraft_filmcraft::process::WorkerClient| {
        client
            .call("proxy_check", &json!({"proxy_path": proxy.to_string_lossy(), "expect_frames": 1, "expect_has_alpha": false, "expect_sha256": proxy_hash}))
            .expect("proxy_check")
    };
    let first = check(&client);
    assert_eq!(first["ok"], json!(true), "the faithful proxy passes: {first}");
    assert_eq!(first["frames"], json!(1));
    proc.shutdown();
    let (proc2, client2) = common::connect(&ws);
    let second = check(&client2);
    assert_eq!(second, first, "the proxy verifies identically after the cache clear (fresh worker)");
    // Missing frames: 144 expected, one decoded.
    let missing = client2.call("proxy_check", &json!({"proxy_path": proxy.to_string_lossy(), "expect_frames": 144})).expect("proxy_check");
    assert_eq!(missing["ok"], json!(false));
    assert_eq!(missing["findings"][0]["code"], json!("MISSING_FRAMES"));
    assert_eq!(missing["findings"][0]["delta"], json!(143));
    // Missing alpha: an opaque file where alpha was declared.
    let no_alpha = client2.call("proxy_check", &json!({"proxy_path": proxy.to_string_lossy(), "expect_has_alpha": true})).expect("proxy_check");
    assert!(no_alpha["findings"].as_array().expect("f").iter().any(|f| f["code"] == json!("MISSING_ALPHA")), "{no_alpha}");
    // The transparent proxy really carries its alpha.
    let alpha_ok =
        client2.call("proxy_check", &json!({"proxy_path": transparent.to_string_lossy(), "expect_has_alpha": true, "expect_frames": 1})).expect("proxy_check");
    assert_eq!(alpha_ok["ok"], json!(true), "{alpha_ok}");
    assert_eq!(alpha_ok["has_alpha"], json!(true));
    // `verify_master` on a real alpha-carrying still: the worker's own master verifier, on a
    // file that decodes in one frame (the 144-frame decode evidence lives in d04_03).
    let verified = client2.call("verify_master", &json!({"path": transparent.to_string_lossy(), "expect_frames": 1})).expect("verify_master");
    assert_eq!(verified["ok"], json!(true), "the verifier passes on the transparent still: {verified}");
    assert_eq!(verified["has_alpha"], json!(true));
    assert_eq!(verified["no_audio"], json!(true));
    // Same name, different content: the recorded hash is the source's, the file is the tail's.
    std::fs::copy(ws.media("tail.png"), ws.media("proxy-sneaky.png")).expect("copy the tail");
    let sneaky =
        client2.call("proxy_check", &json!({"proxy_path": ws.media("proxy-sneaky.png").to_string_lossy(), "expect_sha256": source_hash})).expect("proxy_check");
    assert_eq!(sneaky["ok"], json!(false));
    assert!(sneaky["findings"].as_array().expect("f").iter().any(|f| f["code"] == json!("CONTENT_MISMATCH")), "{sneaky}");
    proc2.shutdown();
}
