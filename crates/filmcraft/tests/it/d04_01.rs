//! D04-01 · T02 — the consistent snapshot over confined IPC, the 30 fps 240-frame A/B/C rough
//! cut assembled from the shipped `same-media-overlay` vector (cuts at 90 and 210, A and B on one
//! source media item under two clip ids), `Sequence::check()` on the candidate, the `.fcproj`
//! persisted with relative media paths and reopened cleanly, and stale-reference invalidation
//! after the reopen.

use effectcraft_filmcraft::binding::Manifest;
use effectcraft_filmcraft::d04::D04Error;
use serde_json::json;

use crate::common::{self, Workspace};

/// The assembly really places the vector: 240 frames at 30 fps, cuts at 90 and 210, A and B on
/// the same source item with source-in 30 under distinct clip ids, two audio beds, and the whole
/// candidate passes `Sequence::check()`.
#[test]
fn the_rough_cut_matches_the_vector_and_checks() {
    let ws = Workspace::new("d04-01-assemble");
    let (_proc, client, baseline) = common::build_baseline(&ws);
    // A and B share one source item; the clip ids differ (two placements of one media item).
    assert_eq!(baseline.clips["A"].item, baseline.clips["B"].item, "A and B share the source media");
    assert_ne!(baseline.clips["A"].clip, baseline.clips["B"].clip, "one item, two clip instances");
    assert_ne!(baseline.clips["C"].item, baseline.clips["A"].item, "C reads the tail media");
    // The snapshot carries the vector's structure.
    let snapshot = client.call("snapshot", &json!({})).expect("snapshot");
    let seq = &snapshot["sequences"][0];
    assert_eq!(seq["frames"], json!(240));
    assert_eq!(seq["settings"]["fps"], json!([30, 1]));
    assert_eq!(seq["settings"]["width"], json!(1920));
    // The library's `edit_points()` lists every clip boundary (start 0 and the 240 end included);
    // the vector's *cuts* are the interior ones.
    let all_points: Vec<i64> = seq["edit_points"].as_array().expect("points").iter().map(|t| t.as_str().expect("tick").parse().expect("int")).collect();
    assert!(
        all_points.contains(&(90i64 * 8_467_200_000i64)) && all_points.contains(&(210i64 * 8_467_200_000i64)),
        "cuts at 90 and 210 ride in the edit points: {all_points:?}"
    );
    let cuts: Vec<i64> = all_points.iter().copied().filter(|t| *t > 0 && *t < 240i64 * 8_467_200_000i64).collect();
    assert_eq!(cuts, vec![90i64 * 8_467_200_000i64, 210i64 * 8_467_200_000i64], "exactly two interior cuts");
    // The picture clips sit where the vector says, A/B on one track, source-in 30.
    let v1 = &seq["video_tracks"][0]["items"];
    assert_eq!(v1.as_array().map(Vec::len), Some(3));
    let starts: Vec<i64> = v1.as_array().expect("items").iter().map(|c| c["start"].as_str().expect("t").parse().expect("int")).collect();
    assert_eq!(starts, vec![0i64, 90i64 * 8_467_200_000i64, 210i64 * 8_467_200_000i64]);
    let src_ins: Vec<i64> = v1.as_array().expect("items").iter().map(|c| c["source_in"].as_str().expect("t").parse().expect("int")).collect();
    assert_eq!(src_ins, vec![30i64 * 8_467_200_000i64, 30i64 * 8_467_200_000i64, 0i64]);
    // Two audio beds: the linked dialogue (A1) and the independent music (A2).
    assert_eq!(seq["audio_tracks"].as_array().map(Vec::len), Some(2));
    assert_eq!(seq["audio_tracks"][0]["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(seq["audio_tracks"][1]["items"].as_array().map(Vec::len), Some(1));
    assert!(seq["audio_tracks"][0]["items"][0]["link"].as_str().is_some(), "the dialogue bed is linked");
    // Markers at the cuts and a subtitle track ride in the same snapshot.
    assert_eq!(seq["markers"].as_array().map(Vec::len), Some(2));
    assert_eq!(seq["caption_tracks"][0]["captions"].as_array().map(Vec::len), Some(2));
    assert_eq!(seq["check"], json!("ok"));
}

/// The snapshot is one consistent read: sequences, subtitles/markers, locked tracks and the
/// binding manifest all arrive together, ids and Ticks as decimal strings.
#[test]
fn the_snapshot_carries_sequences_markers_captions_locks_and_bindings() {
    let ws = Workspace::new("d04-01-snapshot");
    let (_proc, client, baseline) = common::build_baseline(&ws);
    let snapshot = client.call("snapshot", &json!({})).expect("snapshot");
    // Lock a track and bind a record; the next snapshot must show both.
    let track = snapshot["sequences"][0]["video_tracks"][0]["id"].as_str().expect("track").to_string();
    client.call("set_lock", &json!({"sequence": baseline.sequence, "track": track, "locked": true})).expect("set_lock");
    let record = binding_record(&baseline, &ws, &track);
    client.call("bind", &json!({"record": record})).expect("bind");
    let snapshot = client.call("snapshot", &json!({})).expect("snapshot");
    assert_eq!(snapshot["sequences"][0]["video_tracks"][0]["locked"], json!(true));
    assert_eq!(snapshot["bindings"]["bindings"].as_array().map(Vec::len), Some(1), "the bound record rides in the manifest");
    let bound = &snapshot["bindings"]["bindings"][0];
    assert_eq!(bound["binding_id"], json!("1"));
    assert_eq!(bound["source"]["clip"], json!(baseline.clips["B"].clip));
    // Every tick crossed the boundary as a decimal string.
    assert!(bound["fc_generation"].is_string());
    assert!(bound["joint_revision"].is_string());
    // The manifest parses as the typed record.
    let manifest: Manifest = serde_json::from_value(snapshot["bindings"].clone()).expect("manifest parses");
    assert_eq!(manifest.bindings.len(), 1);
}

pub fn binding_record(baseline: &common::Baseline, ws: &Workspace, track: &str) -> serde_json::Value {
    json!({
        "binding_id": "1",
        "mode": "overlay",
        "source": {
            "sequence": baseline.sequence,
            "track": track,
            "clip": baseline.clips["B"].clip,
            "item": baseline.clips["B"].item,
            "source_range_frames": [30, 150],
            "speed_percent": 100,
            "reverse": false
        },
        "ec": {
            "project": ws.out("b.ecproj").to_string_lossy(),
            "comp": "9",
            "comp_frames": 144,
            "comp_origin": 18,
            "seq_origin": 78,
            "comp_fps": [30, 1]
        },
        "master": {
            "path": ws.out("stage/b-001.mov").to_string_lossy(),
            "sha256": "sha256:00",
            "frames": 144,
            "has_alpha": true,
            "master_in_frames": 12
        },
        "overlay": null,
        "handles": [12, 12],
        "fc_generation": "1",
        "joint_revision": "0"
    })
}

/// The `.fcproj` persists with **relative** media paths and reopens cleanly: a fresh worker
/// (fresh generation) loads it, every reference resolves and the clips survive.
#[test]
fn the_fcproj_persists_relative_media_paths_and_reopens_cleanly() {
    let ws = Workspace::new("d04-01-persist");
    let (proc, client, baseline) = common::build_baseline(&ws);
    let fcproj = ws.out("project/main.fcproj");
    std::fs::create_dir_all(fcproj.parent().expect("proj dir")).expect("proj dir");
    let saved = client.call("save", &json!({"path": fcproj.to_string_lossy()})).expect("save");
    let text = std::fs::read_to_string(&fcproj).expect("read fcproj");
    // The envelope and the relative media paths.
    assert_eq!(text.parse::<serde_json::Value>().expect("json")["format"], json!("filmcraft.project"));
    assert!(!text.contains(&ws.read.to_string_lossy().to_string()), "the file must not carry absolute media paths:\n{text}");
    assert!(text.contains("media/source.png"), "the media path is relative to the project dir:\n{text}");
    assert!(saved["sha256"].as_str().expect("sha").starts_with("sha256:"));
    // A fresh worker process reopens it: fresh generation, all references resolve.
    let (proc2, client2) = common::connect(&ws);
    let opened = client2.call("open", &json!({"path": fcproj.to_string_lossy()})).expect("open");
    assert_eq!(opened["check"], json!("ok"));
    assert_eq!(opened["offline"].as_array().map(Vec::len), Some(0), "every reference resolves");
    let reopened = client2.call("snapshot", &json!({})).expect("snapshot");
    let seq = &reopened["sequences"][0];
    assert_eq!(seq["frames"], json!(240));
    let v1 = seq["video_tracks"][0]["items"].as_array().expect("items");
    assert_eq!(v1.len(), 3);
    let items_a: Vec<&serde_json::Value> = v1.iter().collect();
    assert_eq!(items_a[0]["item"], json!(baseline.clips["A"].item));
    assert_eq!(items_a[1]["item"], json!(baseline.clips["A"].item), "A and B still share the source item");
    // The reopen happened in a *fresh* worker session: its `open` advanced that session's
    // generation (0 -> 1) and the reopened snapshot carries the same generation.
    let gen_new = opened["generation"].as_str().expect("gen").parse::<u64>().expect("u64");
    assert!(gen_new >= 1, "the reopen advanced the generation ({gen_new})");
    assert_eq!(reopened["generation"], opened["generation"], "the snapshot carries the reopened generation");
    proc.shutdown();
    proc2.shutdown();
}

/// Stale references are invalidated after the reopen: a mutation pinned to the old generation is
/// refused (typed, with the recoverable revision), and so is a clip id from before the project
/// ever existed.
#[test]
fn stale_references_are_invalidated_after_reopen() {
    let ws = Workspace::new("d04-01-stale");
    let (_proc, client, baseline) = common::build_baseline(&ws);
    let old_generation = client.call("snapshot", &json!({})).expect("snapshot")["generation"].as_str().expect("gen").to_string();
    let fcproj = ws.out("stale/main.fcproj");
    std::fs::create_dir_all(fcproj.parent().expect("dir")).expect("dir");
    client.call("save", &json!({"path": fcproj.to_string_lossy()})).expect("save");
    client.call("open", &json!({"path": fcproj.to_string_lossy()})).expect("reopen");
    // The pinned-to-old-generation edit is refused.
    let err = client
        .call(
            "razor",
            &json!({"sequence": baseline.sequence, "clip": baseline.clips["B"].clip, "time": (150i64 * 8_467_200_000i64).to_string(), "expect_generation": old_generation}),
        )
        .unwrap_err();
    match err {
        D04Error::Refused(r) => {
            assert_eq!(r.code, "STALE_SELECTION");
            let current_gen = client.call("snapshot", &json!({})).expect("snapshot")["generation"].as_str().expect("gen").to_string();
            assert_eq!(r.recoverable_revision.as_deref(), Some(current_gen.as_str()));
        }
        other => panic!("a stale generation must be refused, got {other:?}"),
    }
    // Without the pin (the coordinator re-synced), the same edit works.
    client
        .call("razor", &json!({"sequence": baseline.sequence, "clip": baseline.clips["B"].clip, "time": (150i64 * 8_467_200_000i64).to_string()}))
        .expect("the unpinned edit runs after re-sync");
    // A clip id that never existed is not found.
    let err = client.call("razor", &json!({"sequence": baseline.sequence, "clip": "999999", "time": "100"})).unwrap_err();
    assert!(matches!(err, D04Error::Refused(ref r) if r.code == "NOT_FOUND"), "{err}");
}
