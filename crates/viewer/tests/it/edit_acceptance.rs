//! The D03-02/03/04 acceptance runs over the loopback viewer server and the shared edit
//! orchestration: A04 (the numeric-bar path multiplies only the target halo over `[120,180)`),
//! A05 (30000/1001 fps, offset, stretched, reversed layers, out-of-range keys, the single-frame
//! range, and the empty/inverted refusal), A06 (the deleted layer's stale selection refuses and
//! undo restores the id; the project switch answers `WrongEpoch`), A07 (undo depth 8 with one
//! undo/redo, and save/reopen isolating the earlier references), A08 (confinement and the
//! background render that outlives the connection) and A09 (the late frame never overwrites a
//! newer presented one). Every property-level proof runs through the real engine; every pixel
//! proof is a real CPU render of the D00-01 dual-halo fixture.

use effectcraft_contracts::error::ErrorCode;
use effectcraft_contracts::ids::{CompId, LayerId, PropertyUid, RequestId, Revision};
use effectcraft_contracts::ops::{ChannelMask, Target};
use effectcraft_contracts::refs::{SelectedObject, SelectionRef};
use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_engine::Session;
use effectcraft_engine::keyframe::Value as KeyValue;
use effectcraft_engine::project::{Comp, ItemKind, LayerSource, Project, Solid, build};
use effectcraft_engine::time::FrameRate;
use effectcraft_viewer::edit::{self, ApplyRequest, EditBaseline, NumericEditRequest, SelectionChange};
use effectcraft_viewer::playback::PlaybackState;
use effectcraft_viewer::server::{ServerConfig, ViewerServer};
use serde_json::{Value, json};

use crate::support::{self, ViewerClient};

/// A connected client plus the origin and the revision `viewer.open` answered.
struct Conn {
    client: ViewerClient,
    origin: String,
    revision: String,
}

fn connect(server: &ViewerServer) -> Conn {
    let addr = server.local_addr();
    let origin = format!("http://127.0.0.1:{}", addr.port());
    let mut client = ViewerClient::connect(addr).expect("connect");
    let open = client.call("viewer.open", json!({}), &origin).expect("open");
    assert!(!support::is_error(&open), "open succeeded: {open}");
    let token = open["token"].as_str().expect("token").to_string();
    client.set_token(&token);
    Conn { client, origin, revision: open["revision"].as_str().expect("revision").to_string() }
}

impl Conn {
    fn call(&mut self, route: &str, params: Value) -> Value {
        self.client.call(route, params, &self.origin).expect("response")
    }
    fn render(&mut self, comp: u64, frame: i64) -> Vec<u8> {
        let (header, pixels) = self.client.call_frame("viewer.frame", json!({"frame": frame, "comp": comp.to_string()}), &self.origin).expect("frame response");
        assert!(!support::is_error(&header), "frame {frame} succeeded: {header}");
        pixels
    }
    fn state(&mut self) -> Value {
        self.call("viewer.state", json!({}))
    }
}

fn components(v: &KeyValue) -> [f64; 3] {
    match v {
        KeyValue::Vec3(c) => *c,
        other => panic!("not a vec3: {other:?}"),
    }
}

/// The halo A scale's keyed value at one comp frame (the pre-edit curve, read through the
/// property's own evaluation).
fn keyed_scale(s: &Session, halo: &support::Halo, frame: i64) -> [f64; 3] {
    let comp = s.project.comp(halo.comp).expect("comp");
    let layer = comp.layer(halo.halo_a).expect("halo a");
    let prop = layer.props.find(halo.halo_a_scale).expect("scale");
    let t = comp.frame_rate.tick_of(frame);
    components(&prop.value_at(layer.layer_time(t)))
}

// ---------------------------------------------------------------------------
// A04 — the viewer numeric bar path (the External SDK path's parity is proven in
// `effectcraft-sdk-client`'s `interactive_acceptance`, from the same baseline)
// ---------------------------------------------------------------------------

/// A04: the numeric bar path multiplies the target halo's XY by 1.2 over `[120,180)` and nothing
/// else — the preview names the target, its unit, the boundary diffs and the single-use plan;
/// the apply commits one transaction with real dirty spans; frames 120..=179 render the grown
/// halo while 119, 180 and the outside frames stay byte-identical; the other halo's visible
/// pixels, the follow-hand trajectory and the opacity are untouched (proved property-side on the
/// SDK path from the same plan, and pixel-side here at the point only halo B covers); a spent
/// reference and a same-request retry never double the factor.
/// Share the selection at the frame-126 overlap (both same-named halos are confirmed candidates)
/// over `[120, 180)` and answer its id.
fn share_overlap_selection(c: &mut Conn, halo: &support::Halo) -> String {
    let shared = c.call("selection.share", json!({"frame": 126, "range": {"start": 120, "end": 180}, "point": [1100, 450], "comp": halo.comp.0.to_string()}));
    assert!(!support::is_error(&shared), "share succeeded: {shared}");
    let sel_id = shared["id"].as_str().expect("selection id").to_string();
    assert!(
        shared["objects"].as_array().is_some_and(|o| o.iter().any(|x| x["layer"] == json!(halo.halo_a.0.to_string()))),
        "the target halo is confirmed: {shared}"
    );
    sel_id
}

/// The `[120,180)` XY × 1.2 multiply preview of the shared selection.
fn preview_multiply(c: &mut Conn, halo: &support::Halo, sel_id: &str) -> Value {
    let preview = c.call(
        "edit.preview",
        json!({
            "selectionId": sel_id,
            "target": {"comp": halo.comp.0.to_string(), "layer": halo.halo_a.0.to_string(), "property": halo.halo_a_scale.to_string()},
            "range": {"start": "120", "end": "180"},
            "change": {"multiply": {"channels": 3, "factor": 1.2}},
            "requestId": "a04-viewer",
        }),
    );
    assert!(!support::is_error(&preview), "preview succeeded: {preview}");
    preview
}

/// Apply a preview through its single-use reference.
fn apply_multiply(c: &mut Conn, halo: &support::Halo, preview: &Value, revision: &str) -> Value {
    let applied =
        c.call("edit.apply", json!({"planRef": preview["planRef"], "requestId": "a04-viewer", "expectedRevision": revision, "comp": halo.comp.0.to_string()}));
    assert!(!support::is_error(&applied), "apply succeeded: {applied}");
    applied
}

/// The preview's shape: the target (uid path, unit, kind), the affected range and the boundary
/// diffs against the real keyed curve.
fn assert_preview_shape(preview: &Value, expected_path: &str, keyed: &[[f64; 3]]) {
    assert!(preview["planRef"]["id"].is_string(), "the single-use plan reference: {preview}");
    assert_eq!(preview["target"]["unit"], json!("%"), "the scale is a percent property");
    assert_eq!(preview["target"]["path"], json!(expected_path), "the target names its uid path (as `viewer.pick` carries)");
    assert_eq!(preview["target"]["kind"], json!("vec3"));
    assert_eq!(preview["affected"], json!([{"start": "120", "end": "180"}]), "the affected range");
    let diffs = preview["diffs"].as_array().expect("diffs");
    let diff_at = |frame: i64| diffs.iter().find(|d| d["frame"] == json!(frame.to_string())).unwrap_or_else(|| panic!("the diff at frame {frame}: {diffs:?}"));
    for (frame, position) in [(119, "start_minus1"), (120, "start"), (179, "end_minus1"), (180, "end")] {
        assert_eq!(diff_at(frame)["position"], json!(position), "the frame {frame} is labelled {position}");
    }
    // The before/after at frame 120: XY × 1.2 of the keyed curve, Z untouched.
    let d120 = diff_at(120);
    let b = d120["before"]["v"].as_array().expect("before vec");
    let a = d120["after"]["v"].as_array().expect("after vec");
    let k = keyed[120];
    assert!((b[0].as_f64().expect("x") - k[0]).abs() < 1e-9, "before = the keyed value: {b:?}");
    assert!((a[0].as_f64().expect("x") - k[0] * 1.2).abs() < 1e-9, "after x = 1.2 × keyed x: {a:?}");
    assert!((a[1].as_f64().expect("y") - k[1] * 1.2).abs() < 1e-9, "after y = 1.2 × keyed y");
    assert!((a[2].as_f64().expect("z") - k[2]).abs() < 1e-9, "after z untouched");
    // 119 and 180 are outside the range: before == after there.
    for frame in [119, 180] {
        let d = diff_at(frame);
        assert_eq!(d["before"], d["after"], "frame {frame} is outside the range");
    }
}

/// The apply's receipt and the four independent status slots.
fn assert_apply_receipt(applied: &Value, c: &mut Conn, before: &str, after: &str) {
    let receipt = &applied["outcome"]["receipt"];
    assert_eq!(receipt["status"], json!("Applied"));
    assert_eq!(receipt["requestId"], json!("a04-viewer"));
    assert_eq!(receipt["before"], json!(before));
    assert_eq!(receipt["after"], json!(after));
    assert!(receipt["undo"]["label"].as_str().is_some_and(|l| !l.is_empty()), "the undo reference");
    assert!(receipt["dirtySpans"].is_array(), "the commit reports real dirty spans (D03-03): {receipt}");
    let summary = &applied["outcome"]["frameSummary"];
    assert!(summary["frames"].is_array(), "the frame summary names the refresh ranges: {summary}");
    // The edit landed, the refresh awaits the next frame, save and export were never touched.
    let state = c.state();
    assert_eq!(state["editStatus"]["state"], json!("ok"));
    assert_eq!(state["refreshStatus"]["state"], json!("pending"));
    assert_eq!(state["saveStatus"]["state"], json!("idle"));
    assert_eq!(state["exportStatus"]["state"], json!("idle"));
}

/// The probe-frame pixels: inside the range the halo grew; the boundaries and the outside frames
/// are byte-identical; the pixel only halo B covers (inside B, outside A's grown box) never
/// changes.
fn assert_probe_pixels(base: &[(i64, Vec<u8>)], post: &[(i64, Vec<u8>)]) {
    let at = |list: &[(i64, Vec<u8>)], f: i64| list.iter().find(|&&(g, _)| g == f).map(|(_, p)| p.clone()).expect("the probe frame was rendered");
    for f in [120i64, 126, 150, 179] {
        assert_ne!(at(post, f), at(base, f), "frame {f} inside [120,180) renders the grown halo");
    }
    for f in [0i64, 119, 180, 239] {
        assert_eq!(at(post, f), at(base, f), "frame {f} outside [120,180) is byte-identical");
    }
    let px = |pixels: &[u8], x: u32, y: u32| -> [u8; 4] {
        let at = y as usize * 1920 * 4 + x as usize * 4;
        [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
    };
    assert_eq!(px(&at(post, 126), 1350, 450), px(&at(base, 126), 1350, 450), "the pixel only halo B covers is unchanged");
}

/// The spent reference, the same-request retry and the undo/redo round trip.
fn assert_retry_history(c: &mut Conn, halo: &support::Halo, sel_id: &str, preview: &Value, after: &str, base126: &[u8], post126: &[u8]) {
    // A spent reference is refused cleanly (nothing published, no double multiplication).
    let stale = c.call("edit.apply", json!({"planRef": preview["planRef"], "requestId": "a04-viewer", "expectedRevision": after}));
    assert!(support::is_error(&stale), "the spent reference is refused: {stale}");
    assert_eq!(stale["status"], json!(409));
    assert_eq!(stale["error"]["detail"]["code"], json!("STALE_PLAN"));
    assert_eq!(stale["error"]["detail"]["nothing_published"], json!(true));
    let state = c.state();
    assert_eq!(state["revision"], json!(after), "the refusal changed nothing");
    // A same-request retry after a fresh preview answers the original receipt — never a second
    // multiplication (frame 126 stays at 1.2×, not 1.44×).
    let preview2 = preview_multiply(c, halo, sel_id);
    let retry =
        c.call("edit.apply", json!({"planRef": preview2["planRef"], "requestId": "a04-viewer", "expectedRevision": after, "comp": halo.comp.0.to_string()}));
    assert!(!support::is_error(&retry), "the retry succeeded: {retry}");
    assert_eq!(retry["outcome"]["receipt"]["after"], json!(after), "the retry is the original receipt");
    let state = c.state();
    assert_eq!(state["revision"], json!(after), "the retry committed nothing new");
    assert_eq!(c.render(halo.comp.0, 126), post126, "the factor was not applied twice");
    // One undo restores the pre-edit picture; one redo restores the post-edit one.
    let undone = c.call("edit.undo", json!({}));
    assert!(!support::is_error(&undone), "undo succeeded: {undone}");
    assert_eq!(c.render(halo.comp.0, 126), base126, "one undo restores the pre-edit picture");
    let redone = c.call("edit.redo", json!({}));
    assert!(!support::is_error(&redone), "redo succeeded: {redone}");
    assert_eq!(c.render(halo.comp.0, 126), post126, "one redo restores the post-edit picture");
}

#[test]
fn a04_viewer_path_multiplies_only_the_target_halo_over_60_frames() {
    let (s, halo) = support::halo_session();
    // The pre-edit curve and the target's uid path, from the session before the server takes it.
    let keyed: Vec<[f64; 3]> = (0..240).map(|f| keyed_scale(&s, &halo, f)).collect();
    let expected_path = {
        let comp = s.project.comp(halo.comp).expect("comp");
        let layer = comp.layer(halo.halo_a).expect("halo a");
        layer.props.path_of(halo.halo_a_scale).expect("the uid path")
    };
    let server = ViewerServer::start(s, ServerConfig::default()).expect("bind loopback");
    let mut c = connect(&server);
    let open_revision = c.revision.clone();

    // The baseline renders at the probe frames.
    let probes = [0i64, 119, 120, 126, 150, 179, 180, 239];
    let render_probes = |c: &mut Conn| -> Vec<(i64, Vec<u8>)> { probes.iter().map(|&f| (f, c.render(halo.comp.0, f))).collect() };
    let baseline = render_probes(&mut c);
    let base_at = |f: i64| baseline.iter().find(|&&(g, _)| g == f).map(|(_, p)| p.clone()).expect("the probe frame was rendered");

    // Pick the target halo at frame 126 (the overlap) and share the selection over [120, 180).
    let sel_id = share_overlap_selection(&mut c, &halo);

    // edit.preview: the structured preview; it publishes nothing.
    let preview = preview_multiply(&mut c, &halo, &sel_id);
    assert_preview_shape(&preview, &expected_path, &keyed);
    let state = c.state();
    assert_eq!(state["revision"], c.revision.as_str(), "the preview bumped nothing");
    assert_eq!(state["historyDepth"], json!(0), "the preview created no history");

    // edit.apply: one transaction, the receipt, the real dirty spans and the frame summary.
    let applied = apply_multiply(&mut c, &halo, &preview, &open_revision);
    let after = (open_revision.parse::<u64>().expect("revision") + 1).to_string();
    assert_apply_receipt(&applied, &mut c, &open_revision, &after);
    c.revision = after.clone();

    // The post-edit renders: inside the range the halo is bigger; the boundaries and the outside
    // frames are byte-identical to the baseline.
    let post = render_probes(&mut c);
    assert_probe_pixels(&baseline, &post);

    // The spent reference, the same-request retry and the undo/redo round trip.
    assert_retry_history(&mut c, &halo, &sel_id, &preview, &after, &base_at(126), &post.iter().find(|&&(g, _)| g == 126).expect("frame 126").1);
    server.shutdown();
}

// ---------------------------------------------------------------------------
// A05 — fractional rate, offset, stretch, reverse, out-of-range keys, single frame
// ---------------------------------------------------------------------------

/// The A05 project: 30000/1001 fps over 240 frames with four 120×120 solid layers —
/// `offset` (layer time 0 at comp frame 30), `stretched` (150 %), `reversed` (−100 %, its first
/// keys last) and `keyed` (scale keys at comp frames 110 and 190, outside the edit range).
struct A05 {
    comp: effectcraft_project::ItemId,
    /// The four layers' raw ids (the project and the contract `LayerId` types are distinct;
    /// every boundary wraps them explicitly).
    offset: u64,
    stretched: u64,
    reversed: u64,
    keyed: u64,
}

fn a05_session() -> (Session, A05) {
    let mut s = effectcraft_host::headless_session_with(effectcraft_host::HeadlessConfig::minimal()).0;
    let fps = FrameRate::FPS_29_97;
    assert_eq!((fps.num, fps.den), (30000, 1001), "A05 runs at 30000/1001");
    let mut p = Project::default();
    let comp = Comp::new(640, 360, fps, fps.tick_of(240));
    let cid = p.add_item("Main", effectcraft_engine::color::Label::Sandstone, None, ItemKind::Comp(std::sync::Arc::new(comp.clone())));
    let colors = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 1.0, 0.0]];
    let names = ["Offset Solid", "Stretch Solid", "Reverse Solid", "Keyed Solid"];
    let mut layers = Vec::new();
    for (i, (name, color)) in names.iter().zip(colors).enumerate() {
        let item = p.add_item(name, effectcraft_engine::color::Label::None, None, ItemKind::Solid(Solid { color, width: 120, height: 120, pixel_aspect: 1.0 }));
        let mut layer = build::layer(&mut p, &comp, name, LayerSource::Solid { item }, (120, 120), None);
        layer.name = name.to_string();
        // Spread the four layers across the frame so their pixels never mix.
        let prop = layer.props.prop_mut("transform/position").expect("position");
        prop.value = KeyValue::Vec3([80.0 + i as f64 * 160.0, 180.0, 0.0]);
        match i {
            0 => {
                // Offset: layer time 0 sits at comp frame 30; keys at comp 30/90/150/210.
                layer.start_time = fps.tick_of(30);
                layer.in_point = layer.start_time;
                add_scale_keys(
                    &mut layer,
                    &[(0, [100.0, 100.0, 100.0]), (60, [120.0, 110.0, 100.0]), (120, [95.0, 105.0, 100.0]), (180, [130.0, 130.0, 100.0])],
                );
            }
            1 => {
                // Stretched at 150 %: layer time advances at 2/3 of comp time.
                layer.start_time = fps.tick_of(10);
                layer.in_point = layer.start_time;
                layer.stretch = 150.0;
                add_scale_keys(&mut layer, &[(0, [100.0, 100.0, 100.0]), (60, [120.0, 110.0, 100.0]), (120, [95.0, 105.0, 100.0])]);
            }
            2 => {
                // Reversed at −100 %: its first keys play last (comp 210 down to comp 30).
                layer.start_time = fps.tick_of(210);
                layer.in_point = fps.tick_of(30);
                layer.stretch = -100.0;
                add_scale_keys(
                    &mut layer,
                    &[(0, [130.0, 130.0, 100.0]), (60, [95.0, 105.0, 100.0]), (120, [120.0, 110.0, 100.0]), (180, [100.0, 100.0, 100.0])],
                );
            }
            _ => {
                // Keyed at comp frames 110 and 190 — both outside the [120,180) edit range.
                add_scale_keys(&mut layer, &[(110, [100.0, 100.0, 100.0]), (190, [110.0, 105.0, 100.0])]);
            }
        }
        layers.push(layer);
    }
    let ids = A05 { comp: cid, offset: layers[0].id.0, stretched: layers[1].id.0, reversed: layers[2].id.0, keyed: layers[3].id.0 };
    for layer in layers {
        p.comp_mut(cid).expect("comp").layers.push(layer);
    }
    s.replace_project(p, None);
    (s, ids)
}

/// One linear scale key per `(layer time, value)`; the offset/stretched/reversed layers pass
/// their keys in layer time (their comp frames follow from `start_time`/`stretch`), the keyed
/// layer's layer time is its comp frame.
fn add_scale_keys(layer: &mut effectcraft_engine::project::Layer, keys: &[(i64, [f64; 3])]) {
    let fps = FrameRate::FPS_29_97;
    let prop = layer.props.prop_mut("transform/scale").expect("scale");
    for &(layer_time, value) in keys {
        let tick = fps.tick_of(layer_time);
        effectcraft_engine::keyframe::set_key(&mut prop.keys, effectcraft_engine::keyframe::Keyframe::new(tick, KeyValue::Vec3(value)));
    }
}

/// A05: on 30000/1001 fps, over offset, stretched and reversed layers, the `[120,180)` XY × 1.2
/// multiply hits the same frames it names: all 240 frames probe to the keyed value × 1.2 inside
/// the range and the keyed value outside, the out-of-range keys of the selection stay untouched,
/// and the single-frame `[f, f+1)` range changes exactly frame `f`.
#[test]
fn a05_fractional_rate_offset_stretch_reverse_and_single_frame() {
    let (mut s, ids) = a05_session();
    for (name, layer) in [("offset", ids.offset), ("stretched", ids.stretched), ("reversed", ids.reversed), ("keyed", ids.keyed)] {
        let comp = s.project.comp(ids.comp).expect("comp");
        let l = comp.layer(effectcraft_project::LayerId(layer)).unwrap_or_else(|| panic!("the {name} layer"));
        let uid = l.props.prop("transform/scale").expect("scale").uid;
        let keyed: Vec<[f64; 3]> = (0..240)
            .map(|f| {
                let t = comp.frame_rate.tick_of(f);
                components(&l.props.find(uid).expect("scale").value_at(l.layer_time(t)))
            })
            .collect();
        // The raw keys before the edit: the multiply must not touch them (the out-of-range
        // selected keys included).
        let keys_before: Vec<(i64, KeyValue)> = l.props.find(uid).expect("scale").keys.iter().map(|k| (k.time.0, k.value.clone())).collect();
        let selection = SelectionRef {
            id: format!("a05-{name}"),
            session: s.session_id.clone(),
            epoch: s.project_epoch,
            revision: Revision::new(s.revision),
            comp: CompId::new(ids.comp.0),
            frame: CompFrame::new(126),
            // The selection's scope is wider than the edit range: the keys outside [120,180)
            // are selected but must stay untouched.
            range: CompFrameRange::new(100, 200).expect("valid"),
            objects: vec![SelectedObject { layer: LayerId::new(layer), basis: "shape fill".into(), ..Default::default() }],
        };
        let target = Target::new(CompId::new(ids.comp.0), LayerId::new(layer), PropertyUid::new(uid));
        let request = NumericEditRequest {
            selection,
            target: target.clone(),
            // The edit range is the narrower [120,180), not the selection's [100,200).
            range: Some(CompFrameRange::new(120, 180).expect("valid")),
            change: SelectionChange::Multiply { channels: ChannelMask::XY, factor: 1.2, overwrite: false },
            request_id: RequestId::new(format!("a05-{name}")),
            baseline: EditBaseline::of(&s),
        };
        let preview = edit::preview_numeric(&mut s, &request, &[]).expect("the preview builds");
        let outcome = edit::apply_numeric(
            &mut s,
            &ApplyRequest {
                plan_ref: preview.plan.clone(),
                request_id: Some(request.request_id.clone()),
                expected_revision: Some(preview.baseline),
                comp: Some(CompId::new(ids.comp.0)),
            },
        )
        .expect("the multiply commits");
        assert!(outcome.receipt.is_applied(), "{name}: the multiply applied");
        // All 240 frames through the SDK snapshot: the effective value is the keyed value × 1.2
        // (XY) inside [120,180) and the keyed value outside; the raw keys are untouched.
        for f in 0..240i64 {
            let snap = s.sdk().snapshot_property(&target, CompFrame(f)).expect("snapshot");
            let k = keyed[f as usize];
            let want = if (120..180).contains(&f) { [k[0] * 1.2, k[1] * 1.2, k[2]] } else { k };
            let got = components(&snap.effective);
            for c in 0..3 {
                assert!((got[c] - want[c]).abs() < 1e-9, "{name} frame {f}: effective {got:?}, expected {want:?}");
            }
        }
        let snap = s.sdk().snapshot_property(&target, CompFrame(150)).expect("snapshot");
        assert_eq!(snap.modifiers.len(), 1, "{name}: one modifier");
        assert_eq!((snap.modifiers[0].start.0, snap.modifiers[0].end.0), (fps_tick(120), fps_tick(180)), "{name}: comp-time range");
        assert_eq!(snap.modifiers[0].channels, ChannelMask::XY);
        let raw: Vec<(i64, KeyValue)> = snap.raw_keys.iter().map(|k| (k.time.0.0, k.value.clone())).collect();
        assert_eq!(raw, keys_before, "{name}: the raw keys are untouched");
    }
    // The single-frame edit: [150,151) on the keyed layer's scale changes exactly frame 150.
    let comp = s.project.comp(ids.comp).expect("comp");
    let l = comp.layer(effectcraft_project::LayerId(ids.keyed)).expect("keyed");
    let pos_uid = l.props.prop("transform/position").expect("position").uid;
    let before: Vec<[f64; 3]> = (0..240)
        .map(|f| {
            let t = comp.frame_rate.tick_of(f);
            components(&l.props.find(pos_uid).expect("position").value_at(l.layer_time(t)))
        })
        .collect();
    let target = Target::new(CompId::new(ids.comp.0), LayerId::new(ids.keyed), PropertyUid::new(pos_uid));
    let selection = SelectionRef {
        id: "a05-single".into(),
        session: s.session_id.clone(),
        epoch: s.project_epoch,
        revision: Revision::new(s.revision),
        comp: CompId::new(ids.comp.0),
        frame: CompFrame::new(150),
        range: CompFrameRange::new(150, 151).expect("single frame"),
        objects: vec![SelectedObject { layer: LayerId::new(ids.keyed), basis: "shape fill".into(), ..Default::default() }],
    };
    let request = NumericEditRequest {
        selection,
        target: target.clone(),
        range: Some(CompFrameRange::new(150, 151).expect("single frame")),
        change: SelectionChange::Multiply { channels: ChannelMask::XY, factor: 1.2, overwrite: false },
        request_id: RequestId::new("a05-single"),
        baseline: EditBaseline::of(&s),
    };
    let preview = edit::preview_numeric(&mut s, &request, &[]).expect("the single-frame preview");
    let outcome = edit::apply_numeric(
        &mut s,
        &ApplyRequest {
            plan_ref: preview.plan.clone(),
            request_id: Some(request.request_id.clone()),
            expected_revision: Some(preview.baseline),
            comp: Some(CompId::new(ids.comp.0)),
        },
    )
    .expect("the single-frame multiply commits");
    assert!(outcome.receipt.is_applied());
    for f in 0..240i64 {
        let snap = s.sdk().snapshot_property(&target, CompFrame(f)).expect("snapshot");
        let k = before[f as usize];
        let want = if f == 150 { [k[0] * 1.2, k[1] * 1.2, k[2]] } else { k };
        let got = components(&snap.effective);
        for c in 0..3 {
            assert!((got[c] - want[c]).abs() < 1e-9, "single frame 150: frame {f} effective {got:?}, expected {want:?}");
        }
    }
}

fn fps_tick(frame: i64) -> i64 {
    FrameRate::FPS_29_97.tick_of(frame).0
}

/// A05: the empty `[f, f)` and the inverted `[180, 120)` ranges are refused at the wire with
/// `nothing_published: true` — never treated as a whole-clip edit.
#[test]
fn a05_empty_and_inverted_ranges_are_refused_with_nothing_published() {
    let (s, halo) = support::halo_session();
    let server = ViewerServer::start(s, ServerConfig::default()).expect("bind");
    let mut c = connect(&server);
    let shared = c.call("selection.share", json!({"frame": 126, "range": {"start": 120, "end": 180}, "point": [1100, 450], "comp": halo.comp.0.to_string()}));
    let sel_id = shared["id"].as_str().expect("selection id").to_string();
    for (start, end) in [(126i64, 126i64), (180, 120)] {
        let refused = c.call(
            "edit.preview",
            json!({
                "selectionId": sel_id,
                "target": {"comp": halo.comp.0.to_string(), "layer": halo.halo_a.0.to_string(), "property": halo.halo_a_scale.to_string()},
                "range": {"start": start.to_string(), "end": end.to_string()},
                "change": {"multiply": {"channels": 3, "factor": 1.2}},
                "requestId": format!("a05-bad-{start}-{end}"),
            }),
        );
        assert!(support::is_error(&refused), "the range [{start}, {end}) is refused: {refused}");
        assert_eq!(refused["error"]["detail"]["code"], json!("INVALID_RANGE"), "{refused}");
        assert_eq!(refused["error"]["detail"]["nothing_published"], json!(true));
    }
    let state = c.state();
    assert_eq!(state["revision"], c.revision.as_str(), "the refusals changed nothing");
    assert_eq!(state["historyDepth"], json!(0));
    server.shutdown();
}

// ---------------------------------------------------------------------------
// A06 — deletion, stale references, the project switch
// ---------------------------------------------------------------------------

/// A06: deleting the layer at list position 2 (another layer takes the position) makes the stale
/// selection refuse — it never edits the layer that now sits at the old position — and one undo
/// restores the deleted layer id, with the same request then committing.
#[test]
fn a06_deleted_layer_refuses_the_stale_selection_and_undo_restores_it() {
    let (mut s, halo) = support::halo_session();
    let comp = s.project.comp(halo.comp).expect("comp");
    assert_eq!(comp.layers[2].id, halo.halo_b, "halo B sits at list position 2 in the fixture");
    let selection = SelectionRef {
        id: "a06-b".into(),
        session: s.session_id.clone(),
        epoch: s.project_epoch,
        revision: Revision::new(s.revision),
        comp: CompId::new(halo.comp.0),
        frame: CompFrame::new(126),
        range: CompFrameRange::new(120, 180).expect("valid"),
        objects: vec![SelectedObject { layer: LayerId::new(halo.halo_b.0), basis: "shape fill".into(), ..Default::default() }],
    };
    let request = |selection: SelectionRef, baseline: EditBaseline| NumericEditRequest {
        selection,
        target: Target::new(CompId::new(halo.comp.0), LayerId::new(halo.halo_b.0), PropertyUid::new(halo.halo_b_scale)),
        range: None,
        change: SelectionChange::Multiply { channels: ChannelMask::XY, factor: 1.2, overwrite: false },
        request_id: RequestId::new("a06-b"),
        baseline,
    };
    // Delete halo B: the background now occupies list position 2.
    s.execute("edit.clear", json!({"layers": [halo.halo_b.0]})).expect("delete the layer");
    let comp = s.project.comp(halo.comp).expect("comp");
    assert_eq!(comp.layers.len(), 3);
    assert_eq!(comp.layers[2].id, halo.background, "another layer occupies position 2");
    let revision = s.revision;
    // The stale selection refuses: StaleSelection, nothing published, and the layer that now sits
    // at position 2 is untouched.
    let baseline = EditBaseline::of(&s);
    let err = edit::preview_numeric(&mut s, &request(selection.clone(), baseline), &[]).expect_err("the stale selection refuses");
    assert_eq!(err.code, ErrorCode::StaleSelection, "{err}");
    assert!(err.nothing_published);
    assert_eq!(s.revision, revision, "the refusal changed nothing");
    // One undo restores the deleted layer id; the same request then previews and applies.
    assert!(s.undo(), "the undo restores the layer");
    assert!(s.project.comp(halo.comp).expect("comp").layer(halo.halo_b).is_some(), "the deleted layer id is back");
    let baseline = EditBaseline::of(&s);
    let preview = edit::preview_numeric(&mut s, &request(selection, baseline), &[]).expect("the preview after the undo");
    let outcome = edit::apply_numeric(
        &mut s,
        &ApplyRequest {
            plan_ref: preview.plan.clone(),
            request_id: Some(RequestId::new("a06-b")),
            expected_revision: Some(preview.baseline),
            comp: Some(CompId::new(halo.comp.0)),
        },
    )
    .expect("the apply after the undo");
    assert!(outcome.receipt.is_applied());
    let snap = s
        .sdk()
        .snapshot_property(&Target::new(CompId::new(halo.comp.0), LayerId::new(halo.halo_b.0), PropertyUid::new(halo.halo_b_scale)), CompFrame(126))
        .expect("snapshot");
    assert_eq!(snap.modifiers.len(), 1, "the restored layer took the modifier");
}

/// A06: switching the project advances the generation — the earlier selection and the earlier
/// plan reference both answer `WrongEpoch`, publishing nothing.
#[test]
fn a06_project_switch_refuses_earlier_generation_references() {
    let (mut s, halo) = support::halo_session();
    let selection = SelectionRef {
        id: "a06-epoch".into(),
        session: s.session_id.clone(),
        epoch: s.project_epoch,
        revision: Revision::new(s.revision),
        comp: CompId::new(halo.comp.0),
        frame: CompFrame::new(126),
        range: CompFrameRange::new(120, 180).expect("valid"),
        objects: vec![SelectedObject { layer: LayerId::new(halo.halo_a.0), basis: "shape fill".into(), ..Default::default() }],
    };
    let request = NumericEditRequest {
        selection: selection.clone(),
        target: Target::new(CompId::new(halo.comp.0), LayerId::new(halo.halo_a.0), PropertyUid::new(halo.halo_a_scale)),
        range: Some(CompFrameRange::new(120, 180).expect("valid")),
        change: SelectionChange::Multiply { channels: ChannelMask::XY, factor: 1.2, overwrite: false },
        request_id: RequestId::new("a06-epoch"),
        baseline: EditBaseline::of(&s),
    };
    let preview = edit::preview_numeric(&mut s, &request, &[]).expect("the preview on the first generation");
    let revision = s.revision;
    // Switch project: the generation advances, the revision restarts.
    let next = effectcraft_host::fixtures::halo_fixture(false).expect("the fixture builds");
    s.replace_project(next.project, None);
    assert!(s.project_epoch.0 > 1, "the replacement advanced the generation");
    // The earlier selection refuses (WrongEpoch) even on the new generation's baseline: the
    // selection itself names the earlier generation.
    let stale_request = NumericEditRequest { selection: selection.clone(), baseline: EditBaseline::of(&s), ..request.clone() };
    let err = edit::preview_numeric(&mut s, &stale_request, &[]).expect_err("the stale selection refuses");
    assert_eq!(err.code, ErrorCode::WrongEpoch, "{err}");
    assert!(err.nothing_published);
    // The earlier plan reference refuses too (WrongEpoch), consuming nothing.
    let err = edit::apply_numeric(
        &mut s,
        &ApplyRequest { plan_ref: preview.plan.clone(), request_id: None, expected_revision: None, comp: Some(CompId::new(halo.comp.0)) },
    )
    .expect_err("the stale plan refuses");
    assert_eq!(err.code, ErrorCode::WrongEpoch, "{err}");
    assert!(err.nothing_published);
    assert_eq!(s.revision, revision + 1, "only the replacement's own bump happened");
    // A fresh selection on the new generation previews and applies fine.
    let fresh = SelectionRef {
        id: "a06-fresh".into(),
        session: s.session_id.clone(),
        epoch: s.project_epoch,
        revision: Revision::new(s.revision),
        comp: CompId::new(halo.comp.0),
        frame: CompFrame::new(126),
        range: CompFrameRange::new(120, 180).expect("valid"),
        objects: selection.objects.clone(),
    };
    let request = NumericEditRequest {
        selection: fresh,
        target: request.target.clone(),
        range: request.range,
        change: request.change.clone(),
        request_id: RequestId::new("a06-fresh"),
        baseline: EditBaseline::of(&s),
    };
    let preview = edit::preview_numeric(&mut s, &request, &[]).expect("the fresh preview");
    let outcome = edit::apply_numeric(
        &mut s,
        &ApplyRequest {
            plan_ref: preview.plan,
            request_id: Some(RequestId::new("a06-fresh")),
            expected_revision: Some(preview.baseline),
            comp: Some(CompId::new(halo.comp.0)),
        },
    )
    .expect("the fresh apply");
    assert!(outcome.receipt.is_applied());
}

// ---------------------------------------------------------------------------
// A07 — undo depth, one undo/redo, save & reopen
// ---------------------------------------------------------------------------

/// A07: with the undo history depth set to 8, the 60-frame multiply is one history step; one
/// `edit.undo` restores the pre-edit picture exactly and one `edit.redo` restores the post-edit
/// one — over the wire, on real renders.
#[test]
fn a07_undo_depth_eight_one_undo_one_redo_over_the_routes() {
    let (mut s, halo) = support::halo_session();
    s.prefs.general.undo_levels = 8;
    let server = ViewerServer::start(s, ServerConfig::default()).expect("bind");
    let mut c = connect(&server);
    let base = c.render(halo.comp.0, 126);
    let shared = c.call("selection.share", json!({"frame": 126, "range": {"start": 120, "end": 180}, "point": [1100, 450], "comp": halo.comp.0.to_string()}));
    let sel_id = shared["id"].as_str().expect("selection id").to_string();
    let preview = c.call(
        "edit.preview",
        json!({
            "selectionId": sel_id,
            "target": {"comp": halo.comp.0.to_string(), "layer": halo.halo_a.0.to_string(), "property": halo.halo_a_scale.to_string()},
            "range": {"start": "120", "end": "180"},
            "change": {"multiply": {"channels": 3, "factor": 1.2}},
            "requestId": "a07-undo",
        }),
    );
    assert!(!support::is_error(&preview), "{preview}");
    let applied = c.call(
        "edit.apply",
        json!({"planRef": preview["planRef"], "requestId": "a07-undo", "expectedRevision": c.revision.clone(), "comp": halo.comp.0.to_string()}),
    );
    assert!(!support::is_error(&applied), "{applied}");
    c.revision = applied["outcome"]["receipt"]["after"].as_str().expect("after").to_string();
    let post = c.render(halo.comp.0, 126);
    assert_ne!(post, base, "the edit is visible");
    let state = c.state();
    assert_eq!(state["historyDepth"], json!(1), "one 60-frame edit is one history step");
    assert!((state["historyDepth"].as_u64().expect("depth")) <= 8, "the undo depth stays 8");
    let undone = c.call("edit.undo", json!({}));
    assert!(!support::is_error(&undone), "{undone}");
    assert_eq!(undone["revision"], json!((c.revision.parse::<u64>().expect("rev") + 1).to_string()));
    c.revision = undone["revision"].as_str().expect("revision").to_string();
    assert_eq!(c.render(halo.comp.0, 126), base, "one undo restores the pre-edit picture");
    let redone = c.call("edit.redo", json!({}));
    assert!(!support::is_error(&redone), "{redone}");
    c.revision = redone["revision"].as_str().expect("revision").to_string();
    assert_eq!(c.render(halo.comp.0, 126), post, "one redo restores the post-edit picture");
    server.shutdown();
}

/// A07: save & reopen isolates the earlier references (the selection and the plan reference of
/// the pre-reopen generation are refused), the reopened picture matches the pre-save one, and
/// the export written before the save and the one after the reopen decode to the same structure.
#[test]
fn a07_save_reopen_isolates_references_and_matches_pre_save() {
    let dir = support::temp_dir("a07-reopen");
    let config = effectcraft_host::HeadlessConfig { export: true, ..effectcraft_host::HeadlessConfig::minimal() };
    let (s, halo) = support::halo_session_with(config);
    let server = ViewerServer::start(s, ServerConfig::default()).expect("bind");
    let mut c = connect(&server);
    // The edit, the post-edit picture and the pre-save export.
    let shared = c.call("selection.share", json!({"frame": 126, "range": {"start": 120, "end": 180}, "point": [1100, 450], "comp": halo.comp.0.to_string()}));
    let sel_id = shared["id"].as_str().expect("selection id").to_string();
    let preview = c.call(
        "edit.preview",
        json!({
            "selectionId": sel_id,
            "target": {"comp": halo.comp.0.to_string(), "layer": halo.halo_a.0.to_string(), "property": halo.halo_a_scale.to_string()},
            "range": {"start": "120", "end": "180"},
            "change": {"multiply": {"channels": 3, "factor": 1.2}},
            "requestId": "a07-save",
        }),
    );
    assert!(!support::is_error(&preview), "{preview}");
    let plan_ref = preview["planRef"].clone();
    let applied = c.call(
        "edit.apply",
        json!({"planRef": plan_ref.clone(), "requestId": "a07-save", "expectedRevision": c.revision.clone(), "comp": halo.comp.0.to_string()}),
    );
    assert!(!support::is_error(&applied), "{applied}");
    c.revision = applied["outcome"]["receipt"]["after"].as_str().expect("after").to_string();
    let post = c.render(halo.comp.0, 126);
    let export_before = dir.join("before.mov");
    let exported = c.call("project.export", json!({"path": export_before.to_string_lossy(), "format": "uncompressed", "comp": halo.comp.0.to_string()}));
    assert!(!support::is_error(&exported), "the pre-save export succeeded: {exported}");
    assert_eq!(exported["frames"], json!(240), "the export carries the comp's 240 frames: {exported}");
    // Save, then reopen: the generation advances.
    let project_path = dir.join("project.ecproj");
    let saved = c.call("project.save", json!({"path": project_path.to_string_lossy()}));
    assert!(!support::is_error(&saved), "the save succeeded: {saved}");
    assert!(saved["bytes"].as_u64().expect("bytes") > 0);
    let state = c.state();
    assert_eq!(state["saveStatus"]["state"], json!("ok"));
    let reopened = c.call("project.reopen", json!({"path": project_path.to_string_lossy()}));
    assert!(!support::is_error(&reopened), "the reopen succeeded: {reopened}");
    let epoch = reopened["reopen"]["epoch"].as_str().expect("epoch").to_string();
    assert_ne!(epoch, "1", "the reopen advanced the generation: {reopened}");
    c.revision = reopened["reopen"]["revision"].as_str().expect("revision").to_string();
    // The earlier selection and plan reference are refused (nothing published).
    let stale_sel = c.call("selection.get", json!({"id": sel_id}));
    assert!(support::is_error(&stale_sel), "the stale selection is refused: {stale_sel}");
    let stale_apply = c.call("edit.apply", json!({"planRef": plan_ref, "requestId": "a07-save", "comp": halo.comp.0.to_string()}));
    assert!(support::is_error(&stale_apply), "the stale plan reference is refused: {stale_apply}");
    assert_eq!(stale_apply["status"], json!(409));
    // The reopened picture matches the pre-save one.
    assert_eq!(c.render(halo.comp.0, 126), post, "the reopened render matches the pre-save render");
    // The post-reopen export decodes to the same structure as the pre-save one.
    let export_after = dir.join("after.mov");
    let exported2 = c.call("project.export", json!({"path": export_after.to_string_lossy(), "format": "uncompressed", "comp": halo.comp.0.to_string()}));
    assert!(!support::is_error(&exported2), "the post-reopen export succeeded: {exported2}");
    let state = c.state();
    assert_eq!(state["exportStatus"]["state"], json!("ok"));
    let before = decode_structure(&export_before);
    let after = decode_structure(&export_after);
    assert_eq!(before, after, "both exports decode to the same structure");
    assert_eq!(after.0, 1920);
    assert_eq!(after.1, 1080);
    let _ = std::fs::remove_dir_all(&dir);
    server.shutdown();
}

/// The exported movie's structure through the Rust reader: (width, height, duration seconds,
/// frame rate num/den, has audio) — it decodes cleanly or the test fails.
fn decode_structure(path: &std::path::Path) -> (u32, u32, f64, i64, i64, bool) {
    let probed = effectcraft_media::probe(path.to_string_lossy().as_ref()).unwrap_or_else(|e| panic!("{} decodes: {e}", path.display()));
    (probed.width, probed.height, probed.duration.seconds(), probed.frame_rate.num, probed.frame_rate.den, probed.has_audio)
}

// ---------------------------------------------------------------------------
// A08 — confinement, session isolation and the background render
// ---------------------------------------------------------------------------

/// A08: a confined session refuses the save, reopen and export outside its roots (PolicyRefused)
/// and serves them inside; the browse/pick/selection routes are unaffected.
#[test]
fn a08_confinement_refuses_paths_outside_the_roots() {
    let dir = support::temp_dir("a08-in");
    let outside = support::temp_dir("a08-out");
    let (mut s, halo) = support::halo_session();
    s.confine(effectcraft_engine::confine::Confinement::new(std::slice::from_ref(&dir), std::slice::from_ref(&dir)).expect("the roots exist"));
    let server = ViewerServer::start(s, ServerConfig::default()).expect("bind");
    let mut c = connect(&server);
    // The browse routes still work inside the confinement.
    let (_, pixels) = c.client.call_frame("viewer.frame", json!({"frame": 126, "comp": halo.comp.0.to_string()}), &c.origin).expect("frame");
    assert!(!pixels.is_empty());
    // Save outside the write root: refused (PolicyRefused, 403); inside: served.
    let refused = c.call("project.save", json!({"path": outside.join("nope.ecproj").to_string_lossy()}));
    assert!(support::is_error(&refused), "the save outside the roots is refused: {refused}");
    assert_eq!(refused["status"], json!(403));
    assert_eq!(refused["error"]["kind"], json!("SDK"));
    assert_eq!(refused["error"]["detail"]["code"], json!("POLICY_REFUSED"));
    let allowed = c.call("project.save", json!({"path": dir.join("inside.ecproj").to_string_lossy()}));
    assert!(!support::is_error(&allowed), "the save inside the roots succeeded: {allowed}");
    // Reopen and export outside the read/write roots: refused.
    let refused = c.call("project.reopen", json!({"path": outside.join("nope.ecproj").to_string_lossy()}));
    assert!(support::is_error(&refused), "the reopen outside the roots is refused: {refused}");
    let refused = c.call("project.export", json!({"path": outside.join("nope.mov").to_string_lossy()}));
    assert!(support::is_error(&refused), "the export outside the roots is refused: {refused}");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&outside);
    server.shutdown();
}

/// A08: a background render started before the page closes keeps going; the reconnect reads the
/// unchanged live revision and the frame it produced, and the refresh status reports it.
#[test]
fn a08_background_render_lands_after_reconnect_with_refresh_status() {
    let (s, halo) = support::halo_session();
    let server = ViewerServer::start(s, ServerConfig::default()).expect("bind");
    let mut c = connect(&server);
    let revision = c.revision.clone();
    c.client.send_only("viewer.frame", json!({"frame": 126, "comp": halo.comp.0.to_string(), "background": true}), &c.origin).expect("send");
    let ack = c.client.read_json().expect("ack");
    assert_eq!(ack["status"], json!("rendering"));
    drop(c);
    // Reconnect: the same live session and revision, the background frame lands, and the
    // refresh status reports the outcome.
    let mut c = connect(&server);
    assert_eq!(c.revision, revision, "the live revision is unchanged across the disconnect");
    let mut landed = false;
    for _ in 0..400 {
        let state = c.state();
        if state["latestFrame"].get("frame").is_some() {
            assert_eq!(state["latestFrame"]["frame"], json!("126"));
            assert_eq!(state["historyDepth"], json!(0), "rendering created no undo step");
            assert_eq!(state["refreshStatus"]["state"], json!("ok"), "the detached render reported its outcome: {state}");
            landed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(landed, "the background render completed after the client disconnected");
    server.shutdown();
}

// ---------------------------------------------------------------------------
// A09 — the late frame gate over server-delivered frames
// ---------------------------------------------------------------------------

/// A09: a late frame response (the lower `request_seq`) never overwrites a newer presented
/// frame — with the real server-rendered pictures and the playback gate.
#[test]
fn a09_a_late_frame_never_overwrites_a_newer_presented_one() {
    let (s, halo) = support::halo_session();
    let server = ViewerServer::start(s, ServerConfig::default()).expect("bind");
    let mut c = connect(&server);
    let mut gate = PlaybackState::new(30.0, 0, 240).expect("valid");
    // Request frame 126 first (seq 1), then frame 10 (seq 2); the newer request's response is
    // presented first and the late one is refused.
    let seq_late = gate.begin_request();
    let (_, px_late) = c.client.call_frame("viewer.frame", json!({"frame": 126, "comp": halo.comp.0.to_string()}), &c.origin).expect("frame 126");
    let seq_new = gate.begin_request();
    let (_, px_new) = c.client.call_frame("viewer.frame", json!({"frame": 10, "comp": halo.comp.0.to_string()}), &c.origin).expect("frame 10");
    assert_ne!(px_late, px_new, "the two frames differ");
    assert!(seq_new > seq_late, "the later request carries the newer sequence number");
    assert!(gate.present(seq_new, CompFrame::new(10)), "the newer response is presented");
    assert!(!gate.present(seq_late, CompFrame::new(126)), "the late response never overwrites the newer frame");
    assert_eq!(gate.presented_frame(), Some(CompFrame::new(10)));
    server.shutdown();
}

// ---------------------------------------------------------------------------
// D03-04 — the complete end-to-end interactive flow
// ---------------------------------------------------------------------------

/// D03-04: the whole flow on one session — view, pick, time-limited edit, verify, undo, redo,
/// save, reopen and export — through the typed routes only.
#[test]
fn d03_04_end_to_end_flow_over_the_typed_routes() {
    let dir = support::temp_dir("a-d03-04");
    let config = effectcraft_host::HeadlessConfig { export: true, ..effectcraft_host::HeadlessConfig::minimal() };
    let (s, halo) = support::halo_session_with(config);
    let keyed126 = {
        let comp = s.project.comp(halo.comp).expect("comp");
        let layer = comp.layer(halo.halo_a).expect("halo a");
        let prop = layer.props.find(halo.halo_a_scale).expect("scale");
        let t = comp.frame_rate.tick_of(126);
        components(&prop.value_at(layer.layer_time(t)))
    };
    let server = ViewerServer::start(s, ServerConfig::default()).expect("bind");
    let mut c = connect(&server);

    // View: the real frame at 126.
    let base = c.render(halo.comp.0, 126);
    assert!(!base.is_empty());
    // Pick: the overlap carries both same-named halos as distinct candidates.
    let pick = c.call("viewer.pick", json!({"frame": 126, "point": [1100, 450], "comp": halo.comp.0.to_string()}));
    assert!(!support::is_error(&pick), "{pick}");
    assert!(pick["count"].as_u64().expect("count") >= 2, "the overlap is ambiguous: {pick}");
    // Time-limited edit: share the selection over [120,180), preview, apply.
    let shared = c.call("selection.share", json!({"frame": 126, "range": {"start": 120, "end": 180}, "point": [1100, 450], "comp": halo.comp.0.to_string()}));
    let sel_id = shared["id"].as_str().expect("selection id").to_string();
    let preview = c.call(
        "edit.preview",
        json!({
            "selectionId": sel_id,
            "target": {"comp": halo.comp.0.to_string(), "layer": halo.halo_a.0.to_string(), "property": halo.halo_a_scale.to_string()},
            "range": {"start": "120", "end": "180"},
            "change": {"multiply": {"channels": 3, "factor": 1.2}},
            "requestId": "flow-1",
            // The on-demand control frame at 126 (the boundary probes are 119/120/179/180).
            "extraFrames": ["126"],
        }),
    );
    assert!(!support::is_error(&preview), "{preview}");
    // Verify the preview names the target and the diffs against the real curve.
    let d = preview["diffs"].as_array().expect("diffs").iter().find(|d| d["frame"] == json!("126")).expect("the diff at 126");
    let after = d["after"]["v"].as_array().expect("after");
    assert!((after[0].as_f64().expect("x") - keyed126[0] * 1.2).abs() < 1e-9, "the preview's after value is 1.2× the keyed x: {after:?}");
    let applied = c.call(
        "edit.apply",
        json!({"planRef": preview["planRef"], "requestId": "flow-1", "expectedRevision": c.revision.clone(), "comp": halo.comp.0.to_string()}),
    );
    assert!(!support::is_error(&applied), "{applied}");
    c.revision = applied["outcome"]["receipt"]["after"].as_str().expect("after").to_string();
    let post = c.render(halo.comp.0, 126);
    assert_ne!(post, base, "the edit is visible");
    // Undo, redo.
    assert!(!support::is_error(&c.call("edit.undo", json!({}))));
    assert_eq!(c.render(halo.comp.0, 126), base, "undo restored the picture");
    assert!(!support::is_error(&c.call("edit.redo", json!({}))));
    assert_eq!(c.render(halo.comp.0, 126), post, "redo restored the picture");
    // Save, reopen, verify the reopened picture and the isolated old reference.
    let project_path = dir.join("flow.ecproj");
    assert!(!support::is_error(&c.call("project.save", json!({"path": project_path.to_string_lossy()}))));
    let reopened = c.call("project.reopen", json!({"path": project_path.to_string_lossy()}));
    assert!(!support::is_error(&reopened), "{reopened}");
    c.revision = reopened["reopen"]["revision"].as_str().expect("revision").to_string();
    assert!(support::is_error(&c.call("selection.get", json!({"id": sel_id}))), "the old selection is refused after the reopen");
    assert_eq!(c.render(halo.comp.0, 126), post, "the reopened picture matches");
    // Export: the real movie decodes to the comp's structure.
    let movie = dir.join("flow.mov");
    let exported = c.call("project.export", json!({"path": movie.to_string_lossy(), "format": "uncompressed", "comp": halo.comp.0.to_string()}));
    assert!(!support::is_error(&exported), "{exported}");
    assert_eq!(exported["frames"], json!(240));
    let (w, h, duration, num, den, audio) = decode_structure(&movie);
    assert!((w, h) == (1920, 1080), "the export is the comp's size: {w}×{h}");
    assert!((duration - 8.0).abs() < 1e-6, "the export is 8 seconds: {duration}");
    assert!((num, den) == (30, 1), "the export runs at 30 fps: {num}/{den}");
    assert!(!audio, "the no-audio export invented an audio track");
    let state = c.state();
    assert_eq!(state["exportStatus"]["state"], json!("ok"));
    let _ = std::fs::remove_dir_all(&dir);
    server.shutdown();
}
