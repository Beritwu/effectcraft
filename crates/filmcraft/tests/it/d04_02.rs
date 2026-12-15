//! D04-02 · T02 (basic) + T07 (basic) — the coordinated timeline viewer model over the shared
//! `effectcraft_viewer` state: view changes (zoom, proxy-independent scale, DPR) never change the
//! resolution; sequence frames 36 and 126 both resolve to source frame 66 selecting distinct
//! instances A vs B; Whole-Film ↔ Comp toggle; the presented frame binds joint revision,
//! sequence Tick, clip instance and media fingerprint; keyboard and Agent plans replay to
//! identical cuts on clean twin copies; lift keeps the tail, ripple moves once, a locked linked
//! track refuses atomically; the inclusive-tail `[120, 180)` maps to FC marks `in=120, out=179`.

use effectcraft_filmcraft::timeline::{CoordinatedTimeline, KeyboardKey, Mode, TimelinePlan, fc_out_inclusive, fc_range_frames};
use serde_json::{Value, json};

use crate::common::{self, Workspace};

const FRAME_TICK: i64 = 8_467_200_000;

/// View state (zoom / proxy scale / DPR / pan / PAR / viewport) changes the picture, never the
/// cut (T02): frames 36 and 126 resolve to source frame 66 under distinct instances A and B
/// before *and* after every view knob moves.
#[test]
fn view_changes_never_change_the_resolution() {
    let ws = Workspace::new("d04-02-view");
    let (_proc, client, baseline) = common::build_baseline(&ws);
    let (mut tl, _snap) = common::coordinated_timeline(&client, &baseline, 0);
    let before = (tl.resolve(36), tl.resolve(126));
    // Frames 36 (shot A) and 126 (shot B) both land on source frame 66.
    assert_eq!(before.0.source_frame, Some(66), "seq 36 → src 66 in shot A");
    assert_eq!(before.1.source_frame, Some(66), "seq 126 → src 66 in shot B");
    assert_eq!(before.0.role.as_deref(), Some("A"));
    assert_eq!(before.1.role.as_deref(), Some("B"));
    assert_ne!(
        before.0.clip.as_ref().expect("A clip").clip,
        before.1.clip.as_ref().expect("B clip").clip,
        "the same source frame selects two distinct instances"
    );
    assert_eq!(before.0.clip.as_ref().expect("A").item, before.1.clip.as_ref().expect("B").item, "A and B share the source media item");
    // Every view knob moves; the resolution is untouched.
    tl.view_mut().zoom = 2.75;
    tl.view_mut().dpr = 3.0;
    tl.view_mut().par = 0.75;
    tl.view_mut().pan = [-64.0, 32.0];
    tl.view_mut().viewport = [640.0, 360.0];
    let after = (tl.resolve(36), tl.resolve(126));
    assert_eq!(before, after, "zoom / proxy scale / DPR never enter the resolution");
    // The shared viewer state really is the viewer's own.
    tl.playback_mut().scrub(126);
    assert_eq!(tl.playback().frame().0, 126);
    assert_eq!(tl.playback().loop_range().start().0, 0);
    assert_eq!(tl.playback().loop_range().end().0, 240);
}

/// Whole-Film ↔ Comp toggle over a real binding: the bound clip resolves its comp frame in both
/// modes, and the presented frame carries joint revision, sequence Tick, clip and fingerprint.
#[test]
fn comp_mode_binds_the_frame_to_revision_tick_clip_and_fingerprint() {
    let ws = Workspace::new("d04-02-comp");
    let (_proc, client, baseline) = common::build_baseline(&ws);
    // Bind shot B to a real EC comp reference (comp origin 18, seq origin 78).
    let snapshot = client.call("snapshot", &json!({})).expect("snapshot");
    let track = snapshot["sequences"][0]["video_tracks"][0]["id"].as_str().expect("track").to_string();
    let record = crate::d04_01::binding_record(&baseline, &ws, &track);
    client.call("bind", &json!({"record": record})).expect("bind");
    let (mut tl, _snap) = common::coordinated_timeline(&client, &baseline, 7);
    assert_eq!(tl.mode(), Mode::WholeFilm);
    // Whole-Film: the frame resolves through the sequence, and the bound clip still reports its
    // comp frame (66 − 18 = 48).
    let r = tl.resolve(126);
    assert_eq!(r.source_frame, Some(66));
    assert_eq!(r.comp_frame, Some(48), "seq 126 → B src 66 → EC comp 48");
    // The toggle flips the presentation mode and back.
    assert_eq!(tl.toggle_mode(), Mode::Comp);
    assert_eq!(tl.resolve(126).comp_frame, Some(48));
    assert_eq!(tl.toggle_mode(), Mode::WholeFilm);
    // The presented frame binds all four facts at the joint revision 7.
    let pf = tl.presented(126);
    assert_eq!(pf.joint_revision, "7");
    assert_eq!(pf.sequence_tick, (126 * FRAME_TICK).to_string());
    assert_eq!(pf.frame, 126);
    assert_eq!(pf.clip.expect("clip B").clip, baseline.clips["B"].clip);
    assert!(pf.media_fingerprint.expect("fingerprint").starts_with("sha256:"), "the source media fingerprint rides along");
    // Shot A presents its own instance.
    let pa = tl.presented(36);
    assert_eq!(pa.clip.expect("clip A").clip, baseline.clips["A"].clip);
    // Shot boundaries and track candidates ride in the model.
    let shots = tl.shots();
    assert_eq!(shots.len(), 3);
    assert_eq!((shots[0].start_frame, shots[0].end_frame), (0, 90));
    assert_eq!((shots[1].start_frame, shots[1].end_frame), (90, 210));
    assert_eq!((shots[2].start_frame, shots[2].end_frame), (210, 240));
    assert!(tl.tracks().iter().any(|t| t.kind == "video"), "the video track is a candidate");
    assert!(tl.tracks().iter().filter(|t| t.kind == "audio").count() >= 2, "both audio beds are candidates");
}

/// Apply one plan through the worker and return the response.
fn apply(client: &effectcraft_filmcraft::process::WorkerClient, tl: &CoordinatedTimeline, plan: &TimelinePlan, sequence: &str, generation: &str) -> Value {
    let ops = tl.worker_ops(plan, sequence, generation);
    assert_eq!(ops.len(), 1, "one plan is one worker operation");
    let (op, params) = &ops[0];
    client.call(op, params).unwrap_or_else(|e| panic!("the worker refused `{op}`: {e}"))
}

/// The video-track items of a snapshot (ids and Ticks are deterministic across identical twins).
fn picture_items(snapshot: &Value) -> Value {
    snapshot["sequences"][0]["video_tracks"][0]["items"].clone()
}

/// Keyboard and Agent produce the **same** plan for the same intent, and replaying them on clean
/// twin copies yields identical cuts (T02 人机剪点相同 / T07 basic).
#[test]
fn keyboard_and_agent_plans_replay_to_identical_cuts_on_clean_twins() {
    struct Intent {
        label: &'static str,
        /// An optional setup plan applied identically to both twins first.
        setup: Option<TimelinePlan>,
        key: KeyboardKey,
        role: &'static str,
        frame: i64,
        agent: Value,
    }
    let intents = vec![
        Intent { label: "split", setup: None, key: KeyboardKey::Split, role: "B", frame: 150, agent: json!({"op": "split"}) },
        Intent { label: "trim-in", setup: None, key: KeyboardKey::TrimIn(6), role: "B", frame: 0, agent: json!({"op": "trim", "edge": "in", "frames": "6"}) },
        Intent {
            label: "move",
            // V1 has no free slot until the lift opens one; the setup is identical on both twins.
            setup: Some(TimelinePlan::Lift { in_frame: 120, out_frame_inclusive: 179 }),
            key: KeyboardKey::Move,
            role: "C",
            frame: 150,
            agent: json!({"op": "move"}),
        },
        Intent {
            label: "lift",
            setup: None,
            key: KeyboardKey::Lift(120, 180),
            role: "",
            frame: 0,
            agent: json!({"op": "lift", "in_frame": "120", "out_frame": "180"}),
        },
        Intent {
            label: "ripple-delete",
            setup: None,
            key: KeyboardKey::RippleDelete(120, 180),
            role: "",
            frame: 0,
            agent: json!({"op": "rippleDelete", "in_frame": "120", "out_frame": "180"}),
        },
    ];
    for intent in intents {
        let ws_k = Workspace::new(&format!("d04-02-twin-k-{}", intent.label));
        let ws_a = Workspace::new(&format!("d04-02-twin-a-{}", intent.label));
        let (_pk, client_k, base_k) = common::build_baseline(&ws_k);
        let (_pa, client_a, base_a) = common::build_baseline(&ws_a);
        let (tl_k, snap_k) = common::coordinated_timeline(&client_k, &base_k, 0);
        let (tl_a, snap_a) = common::coordinated_timeline(&client_a, &base_a, 0);
        let gen_k = snap_k["generation"].as_str().expect("gen").to_string();
        let gen_a = snap_a["generation"].as_str().expect("gen").to_string();
        // The setup (when any) applies identically to both twins.
        if let Some(setup) = &intent.setup {
            apply(&client_k, &tl_k, setup, &base_k.sequence, &gen_k);
            apply(&client_a, &tl_a, setup, &base_a.sequence, &gen_a);
        }
        // Re-read the snapshots after the setup so the timelines know the new layout.
        let (tl_k, _snap_k) = common::coordinated_timeline(&client_k, &base_k, 0);
        let (tl_a, _snap_a) = common::coordinated_timeline(&client_a, &base_a, 0);
        let clip_k = if intent.role.is_empty() { String::new() } else { base_k.clips[intent.role].clip.clone() };
        let clip_a = if intent.role.is_empty() { String::new() } else { base_a.clips[intent.role].clip.clone() };
        let kb = tl_k.plan_from_keyboard(intent.key, &clip_k, intent.frame);
        let mut agent_cmd = intent.agent.clone();
        agent_cmd["clip"] = json!(clip_a);
        if intent.label == "split" || intent.label == "move" {
            agent_cmd["frame"] = json!(intent.frame.to_string());
        }
        let ag = tl_a.plan_from_agent(&agent_cmd).unwrap_or_else(|e| panic!("{}: agent plan: {e}", intent.label));
        assert_eq!(kb, ag, "the two entry points produce the same plan for `{}`", intent.label);
        // Replay each on its own clean twin and compare the resulting cuts.
        apply(&client_k, &tl_k, &kb, &base_k.sequence, &gen_k);
        apply(&client_a, &tl_a, &ag, &base_a.sequence, &gen_a);
        let end_k = client_k.call("snapshot", &json!({})).expect("snapshot k");
        let end_a = client_a.call("snapshot", &json!({})).expect("snapshot a");
        assert_eq!(picture_items(&end_k), picture_items(&end_a), "the twin replays of `{}` cut identically", intent.label);
        assert!(end_k["sequences"][0]["check"].as_str() == Some("ok"), "the cut passes Sequence::check()");
    }
}

/// Lift (gap delete) keeps the tail fixed; ripple delete moves everything after the range
/// exactly once; a locked linked track refuses the whole operation atomically; the marked
/// half-open `[120, 180)` maps to the FC inclusive marks `in=120, out=179`.
#[test]
fn lift_keeps_the_tail_ripple_moves_once_and_locked_links_refuse_atomically() {
    // The inclusive-tail mapping itself.
    assert_eq!(fc_out_inclusive(180), 179);
    assert_eq!(fc_range_frames(120, 179), 60);
    let ws_probe = Workspace::new("d04-02-tail");
    let (_pp, client_p, base_p) = common::build_baseline(&ws_probe);
    let (tl_p, snap_p) = common::coordinated_timeline(&client_p, &base_p, 0);
    let kb = tl_p.plan_from_keyboard(KeyboardKey::Lift(120, 180), "", 0);
    assert_eq!(kb, TimelinePlan::Lift { in_frame: 120, out_frame_inclusive: 179 }, "the keyboard's half-open range becomes the FC inclusive marks");
    let ag = tl_p.plan_from_agent(&json!({"op": "lift", "in_frame": "120", "out_frame": "180"})).expect("agent lift");
    assert_eq!(kb, ag);
    let generation = snap_p["generation"].as_str().expect("gen").to_string();

    // Lift: the tail (shot C) never moves; the gap stays.
    let ws_lift = Workspace::new("d04-02-lift");
    let (_pl, client_l, base_l) = common::build_baseline(&ws_lift);
    let (tl_l, _snap_l) = common::coordinated_timeline(&client_l, &base_l, 0);
    let plan = tl_l.plan_from_keyboard(KeyboardKey::Lift(120, 180), "", 0);
    let resp = apply(&client_l, &tl_l, &plan, &base_l.sequence, &generation);
    assert_eq!(resp["gap_frames"], json!(60));
    assert_eq!(resp["ripple"], json!(false));
    assert_eq!(resp["shifted"].as_array().map(Vec::len), Some(0), "a lift never shifts anything");
    let snap = client_l.call("snapshot", &json!({})).expect("snapshot");
    let items = picture_items(&snap);
    let spans: Vec<(i64, i64)> = items
        .as_array()
        .expect("items")
        .iter()
        .map(|i| {
            (
                i["start"].as_str().expect("t").parse::<i64>().expect("int") / FRAME_TICK,
                (i["start"].as_str().expect("t").parse::<i64>().expect("int") + i["duration"].as_str().expect("t").parse::<i64>().expect("int")) / FRAME_TICK,
            )
        })
        .collect();
    assert_eq!(spans, vec![(0, 90), (90, 120), (180, 210), (210, 240)], "the tail keeps its place and the gap stays");

    // Ripple: everything after the range moves left by exactly 60 — once.
    let ws_rip = Workspace::new("d04-02-ripple");
    let (_pr, client_r, base_r) = common::build_baseline(&ws_rip);
    let (tl_r, _snap_r) = common::coordinated_timeline(&client_r, &base_r, 0);
    let plan = tl_r.plan_from_keyboard(KeyboardKey::RippleDelete(120, 180), "", 0);
    let resp = apply(&client_r, &tl_r, &plan, &base_r.sequence, &generation);
    assert_eq!(resp["gap_frames"], json!(60));
    assert_eq!(resp["ripple"], json!(true));
    let snap = client_r.call("snapshot", &json!({})).expect("snapshot");
    let spans: Vec<(i64, i64)> = picture_items(&snap)
        .as_array()
        .expect("items")
        .iter()
        .map(|i| {
            let s = i["start"].as_str().expect("t").parse::<i64>().expect("int");
            (s / FRAME_TICK, (s + i["duration"].as_str().expect("t").parse::<i64>().expect("int")) / FRAME_TICK)
        })
        .collect();
    assert_eq!(spans, vec![(0, 90), (90, 120), (120, 150), (150, 180)], "the right pieces moved once, by exactly the gap");

    // The locked linked bed refuses the whole lift atomically (nothing changes).
    let ws_lock = Workspace::new("d04-02-lock");
    let (_pk2, client_k2, base_k2) = common::build_baseline(&ws_lock);
    let (tl_k2, snap_k2) = common::coordinated_timeline(&client_k2, &base_k2, 0);
    let before = picture_items(&snap_k2);
    let bed_track = snap_k2["sequences"][0]["audio_tracks"][0]["id"].as_str().expect("bed").to_string();
    client_k2.call("set_lock", &json!({"sequence": base_k2.sequence, "track": bed_track, "locked": true})).expect("set_lock");
    let plan = tl_k2.plan_from_keyboard(KeyboardKey::Lift(120, 180), "", 0);
    let ops = tl_k2.worker_ops(&plan, &base_k2.sequence, &generation);
    let (op, params) = &ops[0];
    let err = client_k2.call(op, params).expect_err("the locked bed refuses");
    let text = err.to_string();
    assert!(text.contains("LOCKED_TRACK"), "the typed refusal names the lock: {text}");
    let snap = client_k2.call("snapshot", &json!({})).expect("snapshot");
    assert_eq!(picture_items(&snap), before, "a refused lift changes nothing");

    // The structured preview lists the affected tracks, markers and linked groups up front, and
    // refuses a locked linked partner before anything is applied.
    let (tl_pv, _snap_pv) = common::coordinated_timeline(&client_k2, &base_k2, 0);
    let preview = tl_pv.preview(&TimelinePlan::Lift { in_frame: 120, out_frame_inclusive: 179 });
    assert_eq!(preview.affected_tracks.len(), 3, "the video track and both beds are touched");
    assert!(preview.affected_tracks.iter().any(|t| t.locked), "the re-read snapshot sees the lock");
    assert_eq!(preview.refusal.as_ref().expect("the locked bed refuses up front").code, "LOCKED_TRACK");
    assert!(!preview.linked_groups.is_empty(), "the dialogue link group rides in the preview");
    assert_eq!(preview.markers.len(), 0, "no cut marker sits inside [120, 180)");
    assert_eq!(preview.changes[0]["action"], json!("lift"));
    assert_eq!(preview.changes[0]["out_frame_inclusive"], json!(179));
    // A split of shot A while the linked bed's track is locked refuses up front as LOCKED_LINKED_TRACK.
    let split_a = tl_pv.plan_from_keyboard(KeyboardKey::Split, &base_k2.clips["A"].clip, 45);
    let preview = tl_pv.preview(&split_a);
    assert_eq!(preview.markers.len(), 2, "the cut markers ride in the preview");
    let refusal = preview.refusal.expect("the locked link refuses up front");
    assert_eq!(refusal.code, "LOCKED_LINKED_TRACK");
    assert!(preview.linked_groups.iter().any(|g| g.locked), "the group reports its locked member");
}
