//! The D02 A08 acceptance runs against the loopback session server: `viewer.open`/`frame`/`pick`/
//! `selection.get`/`selection.share`/`state` over a real `127.0.0.1` TCP socket, the origin/token/
//! route refusals, a cross-session reference refusal, and a headless render that survives a client
//! disconnect and is read back on reconnect.

use std::time::Duration;

use effectcraft_viewer::server::{ServerConfig, ViewerServer};
use serde_json::json;

use crate::support::{self, ViewerClient};

/// A08: the server opens a session, delivers a real binary frame, shares a stable selection and
/// reports the live state — all over loopback, with the session reused across opens.
#[test]
fn a08_server_opens_frames_state_and_shares_selections() {
    let (s, halo) = support::halo_session();
    let server = ViewerServer::start(s, ServerConfig::default()).expect("bind loopback");
    let addr = server.local_addr();
    assert!(addr.ip().is_loopback(), "the server listens on loopback only");
    let origin = format!("http://127.0.0.1:{}", addr.port());

    let mut c = ViewerClient::connect(addr).expect("connect");
    let open = c.call("viewer.open", json!({}), &origin).expect("open response");
    assert!(!support::is_error(&open), "open succeeded: {open}");
    let token = open["token"].as_str().expect("token").to_string();
    let session_id = open["sessionId"].as_str().expect("sessionId").to_string();
    assert!(!session_id.is_empty());
    assert!(open["url"].as_str().expect("url").starts_with("http://127.0.0.1:"), "a loopback url");
    c.set_token(&token);

    // A repeated open reuses the same live session/project (no duplicate project is loaded).
    let open2 = c.call("viewer.open", json!({}), &origin).expect("open2");
    assert_eq!(open2["sessionId"], open["sessionId"], "the session is reused");
    assert_eq!(open2["epoch"], open["epoch"], "the project generation is reused");
    c.set_token(open2["token"].as_str().expect("token2"));

    // viewer.frame returns a raw binary RGBA8 payload bound to a FrameRef.
    let (header, pixels) = c.call_frame("viewer.frame", json!({"frame": 126, "comp": halo.comp.0.to_string()}), &origin).expect("frame");
    assert!(!support::is_error(&header), "frame succeeded: {header}");
    let plen = header["pixelLength"].as_u64().expect("pixelLength") as usize;
    assert_eq!(pixels.len(), plen, "the pixel bytes match the header length");
    assert!(plen > 0, "the frame carries pixels");
    let fw = &header["header"];
    assert_eq!(fw["frame"], json!("126"), "the shown frame is 126, as a decimal string");
    assert_eq!(fw["width"], json!(1920), "the source width rides on the wire");
    assert!(fw["revision"].is_string(), "the revision is a decimal string, not a JSON number");

    // viewer.pick returns ordered candidates for the overlap.
    let pick = c.call("viewer.pick", json!({"frame": 126, "point": [1100, 450], "comp": halo.comp.0.to_string()}), &origin).expect("pick");
    assert!(!support::is_error(&pick), "pick succeeded: {pick}");
    assert!(pick["count"].as_u64().expect("count") >= 1, "something is under the point");

    // selection.share + selection.get round-trip a stable, credential-free reference.
    let shared = c
        .call("selection.share", json!({"frame": 126, "range": {"start": 120, "end": 180}, "point": [1100, 450], "comp": halo.comp.0.to_string()}), &origin)
        .expect("share");
    assert!(!support::is_error(&shared), "share succeeded: {shared}");
    let sel_id = shared["id"].as_str().expect("sel id").to_string();
    assert!(shared.get("token").is_none(), "the selection reference carries no credential");
    let got = c.call("selection.get", json!({"id": sel_id}), &origin).expect("get");
    assert!(!support::is_error(&got), "get succeeded: {got}");
    assert_eq!(got["id"], json!(sel_id));
    assert_eq!(got["revision"], open["revision"], "the selection names the live revision");
    assert!(got["objects"].as_array().is_some_and(|a| !a.is_empty()), "the background is under the point");

    // viewer.state reports the live revision, no undo steps, and the latest frame.
    let state = c.call("viewer.state", json!({}), &origin).expect("state");
    assert_eq!(state["revision"], open["revision"]);
    assert_eq!(state["historyDepth"], json!(0), "open/frame/pick/share created no history");
    assert!(state["latestFrame"].get("frame").is_some(), "the rendered frame is the latest");
    server.shutdown();
}

/// A08: an unauthorized origin, a missing or wrong token, a route outside the viewer surface (no
/// script/command/file injection) and a cross-session reference are all refused.
#[test]
fn a08_unauthorized_origin_token_route_and_cross_session_are_refused() {
    let (s, _halo) = support::halo_session();
    let server = ViewerServer::start(s, ServerConfig::default()).expect("start");
    let addr = server.local_addr();
    let origin = format!("http://127.0.0.1:{}", addr.port());

    let mut c = ViewerClient::connect(addr).expect("connect");
    let open = c.call("viewer.open", json!({}), &origin).expect("open");
    let token = open["token"].as_str().expect("token").to_string();
    c.set_token(&token);

    // An unauthorized origin is refused even with a valid token.
    let mut bad_origin = ViewerClient::connect(addr).expect("connect");
    bad_origin.set_token(&token);
    let r = bad_origin.call("viewer.state", json!({}), "http://evil.example").expect("resp");
    assert!(support::is_error(&r), "a foreign origin is refused: {r}");
    assert_eq!(r["status"], json!(401));
    // A loopback-prefix lookalike is not loopback.
    let r = bad_origin.call("viewer.state", json!({}), "http://127.0.0.1.evil.example").expect("resp");
    assert_eq!(r["status"], json!(401));

    // A missing token is refused.
    let mut no_token = ViewerClient::connect(addr).expect("connect");
    let r = no_token.call("viewer.state", json!({}), &origin).expect("resp");
    assert!(support::is_error(&r));
    assert_eq!(r["status"], json!(401));

    // A wrong token is refused.
    let mut wrong = ViewerClient::connect(addr).expect("connect");
    wrong.set_token("not-the-token");
    let r = wrong.call("viewer.state", json!({}), &origin).expect("resp");
    assert!(support::is_error(&r));
    assert_eq!(r["status"], json!(401));

    // A route outside the viewer surface is refused: no script, command or filesystem route exists.
    for route in ["layer.setSwitch", "script.run", "file.open", "engine.batch", "prop.set"] {
        let r = c.call(route, json!({}), &origin).expect("resp");
        assert!(support::is_error(&r), "the route `{route}` is refused: {r}");
        assert_eq!(r["status"], json!(404), "an unknown route is a 404");
    }

    // A cross-session reference (another session's id) is refused.
    let r = c.call("viewer.state", json!({"sessionId": "another-session"}), &origin).expect("resp");
    assert!(support::is_error(&r), "a cross-session reference is refused: {r}");
    assert_eq!(r["status"], json!(403));

    server.shutdown();
}

/// A08: a reopen — a second viewer tab or a reconnect — issues a fresh token **without**
/// invalidating the already-open tab's token; empty, missing and evicted tokens stay refused
/// (the live set is capped, oldest first).
#[test]
fn a08_reopen_keeps_earlier_tokens_valid() {
    let (s, _halo) = support::halo_session();
    let server = ViewerServer::start(s, ServerConfig::default()).expect("start");
    let addr = server.local_addr();
    let origin = format!("http://127.0.0.1:{}", addr.port());

    let mut c = ViewerClient::connect(addr).expect("connect");
    let open = c.call("viewer.open", json!({}), &origin).expect("open");
    let token1 = open["token"].as_str().expect("token1").to_string();
    c.set_token(&token1);

    // A second viewer tab opens: a distinct token is issued.
    let open2 = c.call("viewer.open", json!({}), &origin).expect("open2");
    let token2 = open2["token"].as_str().expect("token2").to_string();
    assert_ne!(token1, token2, "each open issues a fresh token");

    // The first tab's token remains valid after the second open (it was not overwritten).
    let r = c.call("viewer.state", json!({}), &origin).expect("state with token1");
    assert!(!support::is_error(&r), "token1 is still valid after the reopen: {r}");
    c.set_token(&token2);
    let r = c.call("viewer.state", json!({}), &origin).expect("state with token2");
    assert!(!support::is_error(&r), "token2 is valid: {r}");

    // An empty token is refused.
    let mut empty = ViewerClient::connect(addr).expect("connect");
    empty.set_token("");
    let r = empty.call("viewer.state", json!({}), &origin).expect("resp");
    assert!(support::is_error(&r), "an empty token is refused: {r}");

    // Eviction is bounded: past the cap the oldest token is refused while the newest still works.
    let mut last = String::new();
    for _ in 0..33 {
        let o = c.call("viewer.open", json!({}), &origin).expect("open");
        last = o["token"].as_str().expect("token").to_string();
    }
    c.set_token(&token1);
    let r = c.call("viewer.state", json!({}), &origin).expect("resp");
    assert!(support::is_error(&r), "the evicted oldest token is refused: {r}");
    c.set_token(&last);
    let r = c.call("viewer.state", json!({}), &origin).expect("resp");
    assert!(!support::is_error(&r), "the newest token still works after eviction: {r}");
    server.shutdown();
}

/// D02-04: `viewer.pick` carries each candidate's writable leaf properties on the wire
/// (`writableProps`: property uid as a decimal string, match id, kind, path, editability) — an
/// unlocked halo's transform leaves are writable, a locked layer's leaves are all read-only.
#[test]
fn a08_pick_exposes_writable_props_per_candidate() {
    let (mut s, halo) = support::halo_session();
    // Lock the background before the server starts (the viewer surface itself is read-only).
    s.execute("layer.setSwitch", json!({"layers": [halo.background.0], "switch": "lock", "value": true})).expect("lock the background");
    let server = ViewerServer::start(s, ServerConfig::default()).expect("start");
    let addr = server.local_addr();
    let origin = format!("http://127.0.0.1:{}", addr.port());

    let mut c = ViewerClient::connect(addr).expect("connect");
    let open = c.call("viewer.open", json!({}), &origin).expect("open");
    c.set_token(open["token"].as_str().expect("token"));

    // The overlap point: the same-named halos carry their writable leaves on every candidate.
    let pick = c.call("viewer.pick", json!({"frame": 126, "point": [1100, 450], "comp": halo.comp.0.to_string()}), &origin).expect("pick");
    assert!(!support::is_error(&pick), "pick succeeded: {pick}");
    let cands = pick["candidates"].as_array().expect("candidates");
    let halo_c = cands.iter().find(|x| x["name"] == json!("Halo")).expect("a halo is a candidate");
    let leaves = halo_c["writableProps"].as_array().expect("writableProps rides on the candidate");
    assert!(!leaves.is_empty(), "the halo carries its writable leaves");
    for m in ["scale", "position"] {
        let p = leaves.iter().find(|x| x["matchId"] == json!(m)).unwrap_or_else(|| panic!("`{m}` is listed: {leaves:?}"));
        assert_eq!(p["writable"], json!(true), "an unlocked halo's `{m}` is writable");
        assert!(p["property"].as_str().is_some_and(|s| !s.is_empty()), "the property uid is a decimal string");
        assert!(p["kind"].as_str().is_some_and(|s| !s.is_empty()), "the leaf names its kind");
        assert!(p["path"].is_string(), "the leaf names its uid path");
    }

    // The corner: the locked background's leaves are all read-only.
    let corner = c.call("viewer.pick", json!({"frame": 126, "point": [40, 40], "comp": halo.comp.0.to_string()}), &origin).expect("pick corner");
    assert!(!support::is_error(&corner), "corner pick succeeded: {corner}");
    let bg = corner["candidates"].as_array().expect("candidates").iter().find(|x| x["name"] == json!("Background")).expect("the background");
    assert_eq!(bg["locked"], json!(true), "the background is locked");
    let bg_leaves = bg["writableProps"].as_array().expect("writableProps on the locked layer");
    assert!(!bg_leaves.is_empty(), "the locked layer still lists its leaves");
    assert!(bg_leaves.iter().all(|x| x["writable"] == json!(false)), "a locked layer's leaves are all read-only: {bg_leaves:?}");
    server.shutdown();
}

/// A08: a headless render started in the background keeps going after the page closes, and a
/// reconnect reads the live revision and the frame it produced.
#[test]
fn a08_background_render_survives_a_client_disconnect() {
    let (s, halo) = support::halo_session();
    let server = ViewerServer::start(s, ServerConfig::default()).expect("start");
    let addr = server.local_addr();
    let origin = format!("http://127.0.0.1:{}", addr.port());

    let mut c = ViewerClient::connect(addr).expect("connect");
    let open = c.call("viewer.open", json!({}), &origin).expect("open");
    let token = open["token"].as_str().expect("token").to_string();
    let revision = open["revision"].as_str().expect("revision").to_string();
    c.set_token(&token);

    // Start a background render, read the ack, then close the page before the frame is read.
    c.send_only("viewer.frame", json!({"frame": 126, "comp": halo.comp.0.to_string(), "background": true}), &origin).expect("send");
    let ack = c.read_json().expect("ack");
    assert_eq!(ack["status"], json!("rendering"), "the background render was accepted");
    drop(c);

    // Reconnect: the same live session and revision, and the background frame lands.
    let mut c2 = ViewerClient::connect(addr).expect("reconnect");
    let open2 = c2.call("viewer.open", json!({}), &origin).expect("open2");
    assert_eq!(open2["revision"], json!(revision), "the live revision is unchanged across the disconnect");
    c2.set_token(open2["token"].as_str().expect("token2"));

    let mut landed = false;
    for _ in 0..400 {
        let st = c2.call("viewer.state", json!({}), &origin).expect("state");
        if st["latestFrame"].get("frame").is_some() {
            assert_eq!(st["latestFrame"]["frame"], json!("126"), "the background frame is frame 126");
            assert_eq!(st["historyDepth"], json!(0), "rendering created no undo step");
            landed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(landed, "the background render completed after the client disconnected");
    server.shutdown();
}
