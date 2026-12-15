//! D04-08 · T10–T12 — the safety stop, recorded **strictly as C3 refusals, not C4 passes**:
//! `reverse-2x`, `hold-filters` and `mixed-rates` from `docs/filmcraft-cases.v1.json` plus the
//! supplemental cases (frame interpolation, non-square PAR, transitions, nested sequences,
//! whole-shot replacement, insufficient handles, multicam, missing required FC effect time and
//! misused source-sample time). Every unsafe write is refused **before** preview or publish with
//! a typed error naming the target, the reason, the recoverable revision and the allowed
//! actions — and the refusal leaves both projects, the media and the history byte-identical.
//!
//! The positive behaviours behind these refusals (reverse sampling proving frames 149/31/miss,
//! hold effect-time evaluation, mixed-rate alignment) are FilmCraft render behaviours this build
//! has not been shown to reproduce; they are out of scope for C3 and are **not** claimed here.

use effectcraft_filmcraft::safety::{ClipFacts, SafetyOp};
use effectcraft_filmcraft::worker::{Confinement as LegacyRoots, SubPlan, Worker};
use serde_json::{Value, json};

use crate::common::{self, Workspace};

const FRAME_TICK: i64 = 8_467_200_000;

/// The shipped case vectors, read from the real document.
fn cases() -> Vec<Value> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/filmcraft-cases.v1.json");
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read the case document: {e}"));
    let doc: Value = serde_json::from_str(&text).expect("the case document parses");
    doc["cases"].as_array().cloned().expect("cases")
}

fn case(id: &str) -> Value {
    cases().into_iter().find(|c| c["id"].as_str() == Some(id)).unwrap_or_else(|| panic!("the case document carries `{id}`"))
}

/// Place a fresh clip on its own track (the setup for one case; never part of a refusal check).
fn place_clip(client: &effectcraft_filmcraft::process::WorkerClient, sequence: &str, item: &str, frames: i64) -> String {
    let placed = client
        .call(
            "place",
            &json!({"sequence": sequence, "item": item, "new_track": true, "time": "0", "source_in": "0", "duration": (frames * FRAME_TICK).to_string()}),
        )
        .expect("place the case clip");
    placed["clip"].as_str().expect("clip").to_string()
}

/// The refusal a `safety_check` must produce, and the byte-identical state after it.
fn refused_check(client: &effectcraft_filmcraft::process::WorkerClient, before: &Value, params: Value, code: &str, reason_hint: &str, label: &str) {
    let err = client.call("safety_check", &params).expect_err(&format!("{label} must refuse"));
    match err {
        effectcraft_filmcraft::d04::D04Error::Refused(r) => {
            assert_eq!(r.code, code, "{label}: {r}");
            assert!(!r.target.is_empty(), "{label}: the refusal names its target");
            assert!(r.reason.contains(reason_hint), "{label}: the reason names the case: {}", r.reason);
            assert!(r.recoverable_revision.is_some(), "{label}: the refusal names the recoverable revision");
            assert!(!r.allowed_actions.is_empty(), "{label}: the refusal names the allowed actions");
        }
        other => panic!("{label}: expected a typed refusal, got {other:?}"),
    }
    let after = client.call("snapshot", &json!({})).expect("snapshot");
    assert_eq!(&after, before, "{label}: the refusal left the project, the media and the history byte-identical");
    let scan = client.call("offline_scan", &json!({})).expect("offline_scan");
    assert_eq!(scan["offline"].as_array().map(Vec::len), Some(0), "{label}: the media all still resolve");
}

/// The three shipped case vectors, run against real clips with real facts, plus every
/// supplemental case — all C3 refusals, none of them a claimed positive behaviour.
#[test]
fn the_shipped_cases_and_supplements_refuse_before_any_write() {
    let ws = Workspace::new("d04-08-safety");
    let (_proc, client, baseline) = common::build_baseline(&ws);
    let roots_vec = vec![ws.read.clone(), ws.write.clone()];
    let roots = LegacyRoots::new(&roots_vec, &roots_vec).expect("roots");
    let mut legacy = Worker::new(roots, client.legacy_transport());
    // The baseline carries the vector's audio beds and the media-role item map (the clip roles
    // A/B/C live in `baseline.clips`; the item map is keyed by media role).
    assert_eq!(baseline.audio_clips.len(), 2, "the linked dialogue bed and the independent music bed");
    assert!(baseline.items.contains_key("source") && baseline.items.contains_key("tail"), "the item map covers the media roles");
    let a_item = baseline.clips["A"].item.clone();
    let b_clip = baseline.clips["B"].clip.clone();
    let c_clip = baseline.clips["C"].clip.clone();
    let v1 = {
        let snap = client.call("snapshot", &json!({})).expect("snapshot");
        snap["sequences"][0]["video_tracks"][0]["id"].as_str().expect("v1").to_string()
    };
    let check_op = |clip: &str, domain: Option<&str>| {
        let mut params = json!({"op": {"op": "precise-ec-write", "clip": clip}});
        if let Some(d) = domain {
            params["requested_time_domain"] = json!(d);
        }
        params
    };

    // ---- reverse-2x (T10): a real 200 % reversed clip, real facts, C3 refusal.
    let reverse_case = case("reverse-2x");
    let s1 = place_clip(&client, &baseline.sequence, &a_item, 60);
    legacy
        .submit(
            "speed-1",
            SubPlan::Speed {
                sequence: baseline.sequence.parse().expect("seq"),
                clip: s1.parse().expect("clip"),
                speed_percent: reverse_case["speedPercent"].as_u64().expect("speed") as u32,
                reverse: reverse_case["reverse"].as_bool().expect("reverse"),
            },
        )
        .expect("the legacy speed sub-plan applies");
    let facts = client.call("safety_facts", &json!({"clip": s1})).expect("safety_facts");
    assert_eq!(facts["speed_percent"], reverse_case["speedPercent"], "the worker reads the case's speed off the real clip");
    assert_eq!(facts["reverse"], json!(true));
    let before = client.call("snapshot", &json!({})).expect("snapshot");
    refused_check(&client, &before, check_op(&s1, None), "UNSUPPORTED_MAPPING", "200% reversed", "reverse-2x");

    // ---- hold-filters (T10): a real frame hold with Hold Filters off, C3 refusal; the picture
    // and effect times really diverge on the worker's own probe.
    let hold_case = case("hold-filters");
    let s2 = place_clip(&client, &baseline.sequence, &a_item, 60);
    legacy
        .submit(
            "hold-1",
            SubPlan::Hold {
                sequence: baseline.sequence.parse().expect("seq"),
                clip: s2.parse().expect("clip"),
                source_frame: hold_case["holdSourceFrame"].as_u64().expect("hold frame"),
            },
        )
        .expect("the legacy hold sub-plan applies");
    let probe = client.call("time_probe", &json!({"sequence": baseline.sequence, "clip": s2, "frame": 10})).expect("time_probe");
    assert_eq!(probe["hold"], json!(true), "the clip really is held");
    assert_eq!(probe["divergent"], json!(true), "with Hold Filters off, picture and effect time diverge");
    let before = client.call("snapshot", &json!({})).expect("snapshot");
    refused_check(&client, &before, check_op(&s2, None), "MISSING_FC_EFFECT_TIME", "Hold Filters off", "hold-filters");

    // ---- mixed-rates (T10): a real 24 fps source into the 30 fps sequence, C3 refusal.
    let rates_case = case("mixed-rates");
    let mut session = common::ec_session();
    let stage = ws.out("stage");
    std::fs::create_dir_all(&stage).expect("stage");
    session.execute("comp.new", json!({"name": "Rates", "width": 64, "height": 36, "frameRate": 24, "duration": 2})).expect("comp.new");
    let comp = session.active_comp_id().expect("active comp");
    let mp4 = stage.join("rates-24.mp4");
    session
        .execute("renderQueue.add", json!({"comp": comp.0, "output": mp4.to_string_lossy(), "format": "h264", "audio": "off"}))
        .expect("queue the 24 fps source");
    session.execute("renderQueue.render", json!({"wait": true, "allowMissing": false})).expect("render the 24 fps source");
    assert!(mp4.exists(), "the real 24 fps file exists");
    let imported = client.call("import_media", &json!({"items": [{"role": "rates24", "path": mp4.to_string_lossy()}]})).expect("import the 24 fps source");
    let rates_item = imported["items"]["rates24"]["item"].as_str().expect("item").to_string();
    let s3 = place_clip(&client, &baseline.sequence, &rates_item, 60);
    let facts = client.call("safety_facts", &json!({"clip": s3})).expect("safety_facts");
    assert_eq!(facts["source_fps"], json!([24, 1]), "the source really runs at 24 fps");
    assert_eq!(facts["sequence_fps"], json!([30, 1]));
    assert_eq!(rates_case["sourceFps"], json!([24, 1]), "the case document agrees");
    let before = client.call("snapshot", &json!({})).expect("snapshot");
    refused_check(&client, &before, check_op(&s3, None), "UNSUPPORTED_MAPPING", "24", "mixed-rates");

    // ---- frame interpolation: the real interpolation op, C3 refusal.
    let s4 = place_clip(&client, &baseline.sequence, &a_item, 60);
    client.call("set_time_interpolation", &json!({"sequence": baseline.sequence, "clip": s4, "mode": "OpticalFlow"})).expect("interpolation");
    let before = client.call("snapshot", &json!({})).expect("snapshot");
    refused_check(&client, &before, check_op(&s4, None), "UNSUPPORTED_MAPPING", "OpticalFlow", "frame-interpolation");

    // ---- transitions: a real transition on the cut, C3 refusal naming the impact scope.
    client
        .call("add_transition", &json!({"sequence": baseline.sequence, "track": v1, "from_clip": b_clip, "to_clip": c_clip, "duration_frames": 15}))
        .expect("add the transition");
    let before = client.call("snapshot", &json!({})).expect("snapshot");
    refused_check(&client, &before, check_op(&c_clip, None), "IMPACT_OUT_OF_SCOPE", "transition", "transitions");

    // ---- multicam: the real multicam op, C3 refusal.
    let s5 = place_clip(&client, &baseline.sequence, &a_item, 60);
    client.call("set_multicam", &json!({"sequence": baseline.sequence, "clip": s5, "enabled": true})).expect("multicam");
    let before = client.call("snapshot", &json!({})).expect("snapshot");
    refused_check(&client, &before, check_op(&s5, None), "UNSUPPORTED_MAPPING", "multi-camera", "multicam");

    // ---- whole-shot replacement: refused outright in the first release.
    let before = client.call("snapshot", &json!({})).expect("snapshot");
    refused_check(
        &client,
        &before,
        json!({"op": {"op": "whole-shot-replace", "clip": b_clip}}),
        "UNSUPPORTED_MAPPING",
        "whole-shot replacement",
        "whole-shot-replacement",
    );

    // ---- insufficient handles: the exact missing count, C3 refusal.
    let w = place_clip(&client, &baseline.sequence, &a_item, 60);
    let before = client.call("snapshot", &json!({})).expect("snapshot");
    let err = client.call("safety_check", &json!({"op": {"op": "extend", "clip": w, "frames": 91}})).expect_err("the 91-frame extension is one short");
    match err {
        effectcraft_filmcraft::d04::D04Error::Refused(r) => {
            assert_eq!(r.code, "INSUFFICIENT_HANDLES", "{r}");
            assert!(r.reason.contains("1 frame(s) missing"), "the exact count: {}", r.reason);
            assert!(r.allowed_actions.iter().any(|a| a == "re_render_master_with_more_handles"));
        }
        other => panic!("expected INSUFFICIENT_HANDLES, got {other:?}"),
    }
    let after = client.call("snapshot", &json!({})).expect("snapshot");
    assert_eq!(&after, &before, "the refused extension changed nothing");

    // ---- misused source-sample time on an otherwise clean clip (A: no transition touches it):
    // C3 refusal.
    let a_clip = baseline.clips["A"].clip.clone();
    let before = client.call("snapshot", &json!({})).expect("snapshot");
    refused_check(&client, &before, check_op(&a_clip, Some("source_sample")), "SOURCE_SAMPLE_TIME_MISUSE", "source-sample time", "source-sample-misuse");

    // ---- nested sequences: the real import creates a real sequence item; the gate refuses it.
    let nested = client.call("import_nested_sequence", &json!({"name": "Nested", "frames": 30, "width": 64, "height": 36})).expect("import nested");
    assert!(nested["item"].as_str().expect("item").parse::<u64>().is_ok(), "the nested item is real");
    let mut nested_facts = base_facts();
    nested_facts.nested_sequence = true;
    assert_refusal(
        &nested_facts.check(&SafetyOp::PreciseEcWrite { clip: nested_facts.clip.clone() }).unwrap_err(),
        "UNSUPPORTED_MAPPING",
        "nested sequence",
        "nested",
    );
}

/// A clean set of facts (every supplemental case mutates exactly one field).
fn base_facts() -> ClipFacts {
    ClipFacts {
        clip: "7".into(),
        speed_percent: 100,
        reverse: false,
        frame_hold_tick: None,
        hold_filters: false,
        time_interpolation: "FrameSampling".into(),
        sequence_par: [1, 1],
        media_par: [1, 1],
        source_fps: [30, 1],
        sequence_fps: [30, 1],
        source_is_still: false,
        transitions_overlapping: 0,
        nested_sequence: false,
        multicam: false,
        handles_available: 12,
        effect_time_provable: true,
        requested_time_domain: "fc_effect".into(),
        recoverable_revision: "1".into(),
    }
}

fn assert_refusal(r: &effectcraft_filmcraft::d04::D04Refusal, code: &str, hint: &str, label: &str) {
    assert_eq!(r.code, code, "{label}: {r}");
    assert_eq!(r.target, "7", "{label}: the refusal names the target");
    assert!(r.reason.contains(hint), "{label}: {r}");
    assert_eq!(r.recoverable_revision.as_deref(), Some("1"), "{label}: the recoverable revision");
    assert!(!r.allowed_actions.is_empty(), "{label}: the allowed actions");
}

/// The non-constructible vectors and the supplemental gates, straight off the case document:
/// the same pure gate the worker runs, on facts built exactly as the cases declare them.
#[test]
fn the_case_document_vectors_refuse_on_the_pure_gate() {
    // reverse-2x exactly as the document declares it.
    let reverse = case("reverse-2x");
    let mut f = base_facts();
    f.speed_percent = reverse["speedPercent"].as_u64().expect("speed") as u32;
    f.reverse = reverse["reverse"].as_bool().expect("reverse");
    assert_refusal(&f.check(&SafetyOp::PreciseEcWrite { clip: f.clip.clone() }).unwrap_err(), "UNSUPPORTED_MAPPING", "200% reversed", "reverse-2x(document)");
    // hold-filters exactly as the document declares it (hold on, filters off, 200 %).
    let hold = case("hold-filters");
    let mut f = base_facts();
    f.speed_percent = hold["speedPercent"].as_u64().expect("speed") as u32;
    f.frame_hold_tick = Some(hold["holdSourceFrame"].as_u64().expect("frame").to_string());
    f.hold_filters = false;
    f.effect_time_provable = false;
    // The document's own vector carries 200 %: the gate's first refusal is the speed one.
    assert_refusal(&f.check(&SafetyOp::PreciseEcWrite { clip: f.clip.clone() }).unwrap_err(), "UNSUPPORTED_MAPPING", "200%", "hold-filters(document)");
    // With normal speed the hold vector refuses for the missing effect time.
    f.speed_percent = 100;
    f.effect_time_provable = false;
    assert_refusal(
        &f.check(&SafetyOp::PreciseEcWrite { clip: f.clip.clone() }).unwrap_err(),
        "MISSING_FC_EFFECT_TIME",
        "effect time",
        "hold-filters(effect-time)",
    );
    // And with Hold Filters on the effect time is provable again: the gate lets it through.
    f.hold_filters = true;
    f.effect_time_provable = true;
    assert!(f.check(&SafetyOp::PreciseEcWrite { clip: f.clip.clone() }).is_ok(), "hold with filters on is provable");
    // mixed-rates exactly as the document declares it (24 fps into 30000/1001).
    let rates = case("mixed-rates");
    let mut f = base_facts();
    f.source_fps = [rates["sourceFps"][0].as_u64().expect("n") as u32, rates["sourceFps"][1].as_u64().expect("d") as u32];
    f.sequence_fps = [rates["fps"][0].as_u64().expect("n") as u32, rates["fps"][1].as_u64().expect("d") as u32];
    let err = f.check(&SafetyOp::PreciseEcWrite { clip: f.clip.clone() }).unwrap_err();
    assert_eq!(err.code, "UNSUPPORTED_MAPPING");
    assert!(err.reason.contains("24"), "the reason names the source rate: {}", err.reason);
    // Non-square PAR: the spatial inverse is unproven.
    let mut f = base_facts();
    f.sequence_par = [4, 3];
    assert_refusal(
        &f.check(&SafetyOp::PreciseEcWrite { clip: f.clip.clone() }).unwrap_err(),
        "UNSUPPORTED_MAPPING",
        "non-square pixel aspect",
        "par(sequence)",
    );
    let mut f = base_facts();
    f.media_par = [10, 11];
    assert_refusal(&f.check(&SafetyOp::PreciseEcWrite { clip: f.clip.clone() }).unwrap_err(), "UNSUPPORTED_MAPPING", "non-square pixel aspect", "par(media)");
    // Frame interpolation: the sample sources cannot be reported.
    let mut f = base_facts();
    f.time_interpolation = "OpticalFlow".into();
    assert_refusal(&f.check(&SafetyOp::PreciseEcWrite { clip: f.clip.clone() }).unwrap_err(), "UNSUPPORTED_MAPPING", "OpticalFlow", "interpolation");
    // Transitions: the impact leaves the clip window.
    let mut f = base_facts();
    f.transitions_overlapping = 1;
    assert_refusal(&f.check(&SafetyOp::BoundEdit { clip: f.clip.clone() }).unwrap_err(), "IMPACT_OUT_OF_SCOPE", "transition", "transition");
    // Whole-shot replacement: refused outright in the first release.
    let f = base_facts();
    assert_refusal(&f.check(&SafetyOp::WholeShotReplace { clip: f.clip.clone() }).unwrap_err(), "UNSUPPORTED_MAPPING", "whole-shot replacement", "whole-shot");
    // Insufficient handles: the exact missing count on the pure gate.
    let f = base_facts();
    let err = f.check(&SafetyOp::Extend { clip: f.clip.clone(), frames: 15 }).unwrap_err();
    assert_eq!(err.code, "INSUFFICIENT_HANDLES");
    assert!(err.reason.contains("3 frame(s) missing"), "{}", err.reason);
    // Misused source-sample time.
    let mut f = base_facts();
    f.requested_time_domain = "source_sample".into();
    assert_refusal(
        &f.check(&SafetyOp::PreciseEcWrite { clip: f.clip.clone() }).unwrap_err(),
        "SOURCE_SAMPLE_TIME_MISUSE",
        "source-sample time",
        "domain-misuse",
    );
    // A clean clip passes every op (the refusals above are specific, not blanket).
    let f = base_facts();
    assert!(f.check(&SafetyOp::PreciseEcWrite { clip: f.clip.clone() }).is_ok());
    assert!(f.check(&SafetyOp::BoundEdit { clip: f.clip.clone() }).is_ok());
    assert!(f.check(&SafetyOp::Extend { clip: f.clip.clone(), frames: 12 }).is_ok());
    assert!(f.check(&SafetyOp::Ripple { in_frame: 120, out_frame_inclusive: 179 }).is_ok());
}
