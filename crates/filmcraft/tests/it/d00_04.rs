//! D00-04 · T01 — the two startup modes over the real worker subprocess (MCP and CLI off: the
//! SDK path only), the recorded capability table and resource delta, the client detach/reconnect
//! during background work, and the missing-root / out-of-root refusals with zero unauthorized
//! reads or writes. Linux headless; the Windows leg is recorded as untested in the acceptance
//! document (Rule 15).

use effectcraft_filmcraft::coord::{Coordinator, FcAvailability};
use effectcraft_filmcraft::process::{SpawnError, WorkerProcess};
use effectcraft_filmcraft::worker::{Confinement as LegacyRoots, Error as LegacyError, Refusal as LegacyRefusal, SubPlan, Worker};
use serde_json::json;

use crate::common::{self, Workspace};

/// Standalone mode: no worker started (editing off) — every FilmCraft capability reports
/// unavailable with an explicit reason while the EC SDK and the viewer model stay fully usable.
#[test]
fn standalone_ec_stays_usable_and_reports_fc_unavailable_with_a_reason() {
    let coord = Coordinator::standalone("editing mode is off: no FilmCraft worker is configured");
    match coord.availability() {
        FcAvailability::Unavailable { reason } => assert!(reason.contains("editing mode is off"), "{reason}"),
        other => panic!("standalone must report unavailable, got {other:?}"),
    }
    // The EC SDK answers typed plans with MCP and CLI off (the D02-01/A08 record, re-used).
    let mut session = common::ec_session();
    session.execute("comp.new", json!({"name": "Solo", "width": 64, "height": 36, "frameRate": 30, "duration": 1})).expect("comp.new");
    let comp = session.active_comp_id().expect("active comp");
    let receipt = session
        .sdk()
        .edit()
        .request(effectcraft_contracts::ids::RequestId::new("t01-standalone-edit"))
        .target(effectcraft_contracts::ops::Target::new(
            effectcraft_contracts::ids::CompId::new(comp.0),
            effectcraft_contracts::ids::LayerId::new(1),
            effectcraft_contracts::ids::PropertyUid::new(1),
        ))
        .commit();
    // The target names a layer that does not exist: the typed refusal proves the SDK path runs
    // with no worker at all — what matters is the typed answer, never a silent success.
    assert!(receipt.is_err(), "an unresolvable target must be refused, not committed");
    // The shared viewer model works with no worker at all.
    let mut playback = effectcraft_viewer::PlaybackState::new(30.0, 0, 240).expect("playback");
    playback.scrub(126);
    assert_eq!(playback.frame().0, 126);
    playback.set_proxy_scale(0.5);
    assert_eq!(playback.proxy_scale(), 0.5);
    let view = effectcraft_viewer::ViewTransform::new([1280.0, 720.0]);
    assert_eq!(view.zoom, 1.0);
}

/// A missing or nonexistent worker binary path: the coordinated open falls back to standalone
/// naming the path, and nothing panics or half-starts.
#[test]
fn a_missing_worker_binary_reports_unavailable_naming_the_path() {
    let missing = std::path::PathBuf::from("/nonexistent/effectcraft-filmcraft-worker-t01");
    let coord = Coordinator::open(Some(&missing), &[], &[]);
    match coord.availability() {
        FcAvailability::Unavailable { reason } => assert!(reason.contains("not found"), "{reason}"),
        other => panic!("a missing binary must not coordinate, got {other:?}"),
    }
    // The direct spawn path answers the same typed error.
    match WorkerProcess::connect(&missing, &[], &[]) {
        Err(SpawnError::BinaryNotFound { path }) => assert!(path.contains("effectcraft-filmcraft-worker-t01"), "{path}"),
        other => panic!("expected BinaryNotFound, got {other:?}"),
    }
}

/// Coordinated mode: the real subprocess answers the identity probe; the recorded capability
/// table carries the protocol, the pinned revision and the resource delta (spawn→probe latency,
/// the worker's own pid, and the subprocess being present).
#[test]
fn coordinated_probe_records_the_capability_table_and_resource_delta() {
    let ws = Workspace::new("t01-coordinated");
    let coord = Coordinator::coordinated(&common::worker_binary(), std::slice::from_ref(&ws.read), std::slice::from_ref(&ws.write))
        .expect("the real worker must coordinate");
    let table = coord.capabilities();
    match &table.filmcraft {
        FcAvailability::Available { protocol, filmcraft_revision, capabilities, worker_pid, startup_ms, subprocess_present } => {
            assert_eq!(*protocol, 1);
            assert_eq!(filmcraft_revision, effectcraft_filmcraft::probe::FC_REVISION);
            assert!(capabilities.contains(&"subPlan.probeMedia".to_string()));
            assert!(*worker_pid > 0 && *worker_pid != std::process::id());
            assert!(*startup_ms < 60_000, "the spawn→probe latency stays bounded: {startup_ms} ms");
            assert!(*subprocess_present, "the worker subprocess must be present");
        }
        other => panic!("coordinated mode must be available, got {other:?}"),
    }
    // The minimal typed sub-plan round trip: create + snapshot.
    let client = coord.client().expect("client");
    let created = client
        .call("create", &json!({"name": "T01", "width": 64, "height": 36, "fps_num": 30, "fps_den": 1, "frames": 10, "video_tracks": 1, "audio_tracks": 0}))
        .expect("create");
    let snapshot = client.call("snapshot", &json!({})).expect("snapshot");
    assert_eq!(snapshot["sequences"].as_array().map(Vec::len), Some(1));
    assert!(created["generation"].as_str().is_some());
    coord.process().expect("process").shutdown();
}

/// The D00-03 legacy protocol now runs over the **real** subprocess: the frozen `Worker` policy
/// layer drives the real process through the transport bridge (the closure mock replaced).
#[test]
fn the_d003_worker_protocol_runs_over_the_real_subprocess() {
    let ws = Workspace::new("t01-legacy");
    common::write_png(&ws.media("a.png"), [10, 20, 30], [200, 200, 200]);
    let (_proc, client) = common::connect(&ws);
    // The frozen policy layer gets a *wider* local root set (the harness authorizes /etc for the
    // frozen checks), so the out-of-root refusal below can only come from the **real** subprocess,
    // which knows just the workspace roots.
    let mut local_read = vec![ws.read.clone(), std::path::PathBuf::from("/etc")];
    local_read.push(ws.write.clone());
    let roots = LegacyRoots::new(&local_read, &local_read).expect("roots");
    let mut worker = Worker::new(roots, client.legacy_transport());
    let caps = worker.capabilities().expect("probe over the real process");
    assert_eq!(caps.filmcraft_revision, effectcraft_filmcraft::probe::FC_REVISION);
    // A legacy sub-plan really probes the real file.
    let info = worker.submit("1", SubPlan::ProbeMedia { path: ws.media("a.png") }).expect("probeMedia over the real process");
    assert_eq!(info["kind"], json!("Still"));
    assert_eq!(info["width"], json!(1920));
    // An out-of-root path is refused by the real worker, typed.
    let err = worker.submit("2", SubPlan::ProbeMedia { path: "/etc/hostname".into() }).unwrap_err();
    assert!(matches!(err, LegacyError::Refused(LegacyRefusal::OutsideAuthorizedRoots { .. })), "{err}");
}

/// A client detach during background work never aborts the task; a reconnected client reads the
/// completed result by handle (the A08-style record for the worker side).
#[test]
fn detach_during_background_work_then_reconnect_reads_the_result() {
    let ws = Workspace::new("t01-detach");
    let (proc, client) = common::connect(&ws);
    let worker_pid = proc.pid();
    // A small real sequence with a real clip whose export runs as a background task.
    common::write_png_sized(&ws.media("small.png"), (64, 36), [40, 80, 120]);
    client
        .call("create", &json!({"name": "Detach", "width": 64, "height": 36, "fps_num": 30, "fps_den": 1, "frames": 12, "video_tracks": 1, "audio_tracks": 0}))
        .expect("create");
    let snapshot = client.call("snapshot", &json!({})).expect("snapshot");
    let sequence = snapshot["sequences"][0]["id"].as_str().expect("seq").to_string();
    let imported = client.call("import_media", &json!({"items": [{"role": "pic", "path": ws.media("small.png").to_string_lossy()}]})).expect("import");
    client
        .call(
            "place",
            &json!({
                "sequence": sequence,
                "item": imported["items"]["pic"]["item"],
                "new_track": false,
                "track": snapshot["sequences"][0]["video_tracks"][0]["id"],
                "time": "0",
                "source_in": "0",
                "duration": (12 * 8_467_200_000i64).to_string(),
            }),
        )
        .expect("place the clip so the export range is real");
    let task = client.spawn_task("export_sequence", &json!({"sequence": sequence, "output_dir": ws.out("export").to_string_lossy()})).expect("spawn");
    // The frontend "disconnects": every client handle is dropped, the worker and its task live on.
    let detached = client.detach();
    assert_eq!(detached.worker_pid(), worker_pid);
    // The subprocess is still the same live process.
    assert!(proc.pid() == worker_pid);
    // Reconnect: a fresh client over the same process reads the task to its terminal state.
    let reconnected = proc.client();
    let result = reconnected.wait_task(&task, std::time::Duration::from_secs(120)).expect("the task must survive the detach");
    assert_eq!(result["state"], json!("done"));
    assert_eq!(result["frames"]["count"], json!(12));
    // The delivery really landed.
    assert!(ws.out("export").join("frames").join("frame_00000.png").exists());
    proc.shutdown();
}

/// Missing roots refuse the whole integration: the worker process exits with the typed refusal,
/// and the coordinator maps it to an unavailable capability with the reason.
#[test]
fn missing_roots_refuse_the_integration_with_an_explicit_reason() {
    let ws = Workspace::new("t01-roots");
    // A root that does not exist refuses the worker start.
    let missing = ws.dir.path().join("gone");
    let err = WorkerProcess::connect(&common::worker_binary(), std::slice::from_ref(&missing), std::slice::from_ref(&ws.write)).unwrap_err();
    match err {
        SpawnError::Refused(r) => {
            assert_eq!(r.code, "ROOTS_UNAVAILABLE");
            assert!(r.reason.contains("gone"), "{r}");
        }
        other => panic!("a missing root must refuse the start, got {other:?}"),
    }
    // No roots at all: the same refusal, and the coordinator falls back to standalone.
    let err = WorkerProcess::connect(&common::worker_binary(), &[], &[]).unwrap_err();
    match err {
        SpawnError::Refused(r) => assert_eq!(r.code, "NO_AUTHORIZED_ROOTS"),
        other => panic!("no roots must refuse the start, got {other:?}"),
    }
    let coord = Coordinator::open(Some(&common::worker_binary()), &[], &[]);
    match coord.availability() {
        FcAvailability::Unavailable { reason } => assert!(reason.contains("root"), "{reason}"),
        other => panic!("expected unavailable, got {other:?}"),
    }
    // The refused start left nothing behind.
    assert!(!missing.exists());
}

/// Out-of-root references — a media path outside the roots, a symlink escaping them, a dangling
/// symlink — are refused before any read or write, and a canary outside the roots is untouched.
#[test]
fn out_of_root_references_are_refused_with_zero_unauthorized_io() {
    let ws = Workspace::new("t01-escape");
    let (proc, client) = common::connect(&ws);
    // The canary lives outside both roots.
    let canary = ws.dir.path().join("canary.txt");
    std::fs::write(&canary, "untouched").expect("canary");
    let canary_before = std::fs::read_to_string(&canary).expect("canary read");
    // A project whose media reference points outside the roots.
    client
        .call("create", &json!({"name": "Escape", "width": 64, "height": 36, "fps_num": 30, "fps_den": 1, "frames": 10, "video_tracks": 1, "audio_tracks": 0}))
        .expect("create");
    let err = client.call("import_media", &json!({"items": [{"role": "evil", "path": canary.to_string_lossy()}]})).unwrap_err();
    assert!(matches!(err, effectcraft_filmcraft::d04::D04Error::Refused(ref r) if r.code == "OUTSIDE_AUTHORIZED_ROOTS"), "{err}");
    // A symlink inside the read root escaping to the canary: refused on read.
    let link = ws.read.join("media").join("escape.png");
    std::fs::create_dir_all(link.parent().expect("link parent")).expect("link parent");
    std::os::unix::fs::symlink(&canary, &link).expect("symlink");
    let err = client.call("import_media", &json!({"items": [{"role": "via-link", "path": link.to_string_lossy()}]})).unwrap_err();
    assert!(matches!(err, effectcraft_filmcraft::d04::D04Error::Refused(ref r) if r.code == "OUTSIDE_AUTHORIZED_ROOTS"), "{err}");
    // A dangling symlink: refused, never followed.
    let dangling = ws.read.join("media").join("dangling.png");
    std::os::unix::fs::symlink(ws.read.join("media").join("nowhere.png"), &dangling).expect("dangling symlink");
    let err = client.call("import_media", &json!({"items": [{"role": "dangling", "path": dangling.to_string_lossy()}]})).unwrap_err();
    assert!(err.refusal().is_some(), "{err}");
    // An out-of-root WRITE is refused too (the export output path).
    let err = client.call("save", &json!({"path": "/tmp/definitely-outside-the-roots.fcproj"})).unwrap_err();
    assert!(matches!(err, effectcraft_filmcraft::d04::D04Error::Refused(ref r) if r.code == "OUTSIDE_AUTHORIZED_ROOTS"), "{err}");
    // Zero unauthorized IO: the canary is byte-identical and nothing appeared outside the roots.
    assert_eq!(std::fs::read_to_string(&canary).expect("canary after"), canary_before);
    assert!(!std::path::Path::new("/tmp/definitely-outside-the-roots.fcproj").exists());
    proc.shutdown();
}
