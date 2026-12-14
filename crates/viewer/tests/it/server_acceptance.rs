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
