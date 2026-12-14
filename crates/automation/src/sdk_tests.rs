//! S09 (docs/development/D03-precise-editing/README.md#d03-05, docs/native-sdk.zh-CN.md §5): the
//! MCP tools re-run S02, S04 and S05 over the typed SDK surface — permissions, diffs, receipts,
//! undo and journal/events compared against the runtime's own guarantees — the bridged app without
//! the SDK control channel is refused with an explicit capability error (never a per-frame
//! fallback), and the headless `SdkSession` stays independent of the adapters.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use effectcraft_contracts::error::{ErrorCode, SdkError};
use effectcraft_contracts::ids::RequestId;
use effectcraft_contracts::ops::KeyWrite;
use effectcraft_contracts::samples::benchmark_keys;
use effectcraft_engine::Event;
use effectcraft_engine::Session;
use effectcraft_engine::time::Tick;
use effectcraft_host::fixtures;
use serde_json::{Value, json};

use crate::confine::Confinement;
use crate::{Backend, McpServer, SignIn};

/// A server over a session holding the 720-frame bench fixture (the SDK benchmark project).
fn bench_server() -> McpServer {
    let fx = fixtures::bench_fixture().expect("the bench fixture builds");
    let mut s = Session::default();
    s.replace_project(fx.project.clone(), None);
    McpServer::new(Backend::headless(s))
}

/// The bench test layer's `transform/scale` target, as canonical contract JSON.
fn bench_target() -> Value {
    let fx = fixtures::bench_fixture().expect("the bench fixture builds");
    json!({"comp": fx.comp.0, "layer": fx.test_layer.0, "property": fx.test_scale})
}

/// Call a tool; assert it succeeded; return its JSON text decoded.
fn call_json(server: &mut McpServer, name: &str, args: Value) -> Value {
    let (content, err) = call_raw(server, name, args.clone());
    assert!(!err, "{name} {args}: {content:?}");
    assert_eq!(content[0]["type"], "text");
    serde_json::from_str(content[0]["text"].as_str().unwrap()).expect("the reply is JSON")
}

/// Call a tool; return (content, isError).
fn call_raw(server: &mut McpServer, name: &str, args: Value) -> (Vec<Value>, bool) {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}).to_string();
    let reply: Value = serde_json::from_str(&server.handle_line(&line).expect("reply")).unwrap();
    assert!(reply.get("error").is_none(), "{reply}");
    let r = &reply["result"];
    (r["content"].as_array().unwrap().clone(), r["isError"].as_bool().unwrap())
}

/// Call a tool that must refuse; return the canonical `SdkError` JSON it answered.
fn call_refused(server: &mut McpServer, name: &str, args: Value) -> SdkError {
    let (content, err) = call_raw(server, name, args);
    assert!(err, "{name} must be refused: {content:?}");
    serde_json::from_str(content[0]["text"].as_str().unwrap()).expect("the refusal is the canonical SdkError JSON")
}

/// The session behind a server.
fn session_of(server: &mut McpServer) -> &mut Session {
    server.backend().session().expect("headless")
}

/// The session's observable state: (journal entries, undo depth, redo depth, revision,
/// ProjectChanged events).
fn state_of(server: &mut McpServer) -> (usize, usize, usize, u64, usize) {
    let s = session_of(server);
    let events = s.events.iter().filter(|e| matches!(e, Event::ProjectChanged { .. })).count();
    (s.journal.len(), s.history.undo.len(), s.history.redo.len(), s.revision, events)
}

/// One batch snapshot of the bench scale at the given frames; the snapshots in request order.
fn snapshot(server: &mut McpServer, target: &Value, frames: &[i64]) -> Vec<Value> {
    let out = call_json(server, "sdk_snapshot", json!({"targets": [{"target": target, "frames": frames}]}));
    out["snapshots"].as_array().unwrap().clone()
}

/// The effective Vec3 of a snapshot, asserted to be one.
fn effective_vec(snap: &Value) -> [f64; 3] {
    let v = &snap["effective"];
    assert_eq!(v["t"], "Vec3", "the bench scale is a Vec3: {v}");
    let a = v["v"].as_array().unwrap();
    [a[0].as_f64().unwrap(), a[1].as_f64().unwrap(), a[2].as_f64().unwrap()]
}

/// One multiply plan as canonical contract JSON.
fn multiply_plan(target: &Value, request: &str, baseline: u64, factor: f64, start: i64, end: i64) -> Value {
    json!({
        "request_id": request,
        "target": target,
        "expected_revision": baseline,
        "operations": [{"Multiply": {"range": {"start": start, "end": end}, "channels": 3, "factor": factor}}],
    })
}

/// One grouped-write plan of the given keys.
fn write_plan(target: &Value, request: &str, baseline: u64, keys: Vec<KeyWrite>) -> Value {
    json!({"request_id": request, "target": target, "expected_revision": baseline, "operations": [{"WriteKeys": {"keys": keys}}]})
}

/// S02 over MCP: the interval multiply and the grouped write, each on its own session, each one
/// plan commit = one native transaction = one history step = one revision = one ProjectChanged =
/// one receipt, zero legacy dispatches, events preserved for the other entry points, and one undo
/// / one redo each restoring everything.
#[test]
fn mcp_sdk_replays_s02_on_both_operations() {
    // A: the 60-frame interval multiply, XY × 1.2 on [120,180).
    let mut server = bench_server();
    let target = bench_target();
    let (journal0, history0, _redo0, revision0, events0) = state_of(&mut server);
    let before = snapshot(&mut server, &target, &[119, 126, 180]);
    assert_eq!(effective_vec(&before[0]), [100.0, 100.0, 100.0]);
    let receipt = call_json(&mut server, "sdk_edit", json!({"plan": multiply_plan(&target, "s02-a", revision0, 1.2, 120, 180)}));
    assert_eq!(receipt["status"], "Applied", "{receipt}");
    assert_eq!(receipt["before"], revision0);
    assert_eq!(receipt["after"], revision0 + 1);
    assert_eq!(receipt["request_id"], "s02-a");
    assert!(receipt["undo"].is_object(), "the receipt names the undo step");
    let (journal, history, redo, revision, events) = state_of(&mut server);
    assert_eq!(journal, journal0, "zero legacy command dispatches");
    assert_eq!(history, history0 + 1, "one history step");
    assert_eq!(redo, 0, "no redo branch from a forward edit");
    assert_eq!(revision, revision0 + 1, "one revision");
    assert_eq!(events, events0 + 1, "one ProjectChanged");
    let after = snapshot(&mut server, &target, &[119, 126, 179, 180]);
    assert_eq!(effective_vec(&after[0]), [100.0, 100.0, 100.0], "frame 119 is protected");
    assert_eq!(effective_vec(&after[1]), [120.0, 120.0, 100.0], "frame 126 carries the modifier");
    assert_eq!(effective_vec(&after[2]), [120.0, 120.0, 100.0], "frame 179 is inside");
    assert_eq!(effective_vec(&after[3]), [100.0, 100.0, 100.0], "frame 180 is outside");
    // One undo fully restores; one redo fully restores.
    let undone = call_json(&mut server, "sdk_undo", json!({}));
    assert!(undone["revision"].as_u64().is_some());
    let restored = snapshot(&mut server, &target, &[126]);
    assert_eq!(effective_vec(&restored[0]), [100.0, 100.0, 100.0], "the undo removed the modifier");
    call_json(&mut server, "sdk_redo", json!({}));
    assert_eq!(effective_vec(&snapshot(&mut server, &target, &[126])[0]), [120.0, 120.0, 100.0], "the redo restored it");
    // The typed SDK stays independent of the adapter: the same session edits directly, and the
    // shared receipt store answers the MCP-committed request on the direct surface.
    let direct = {
        let s = session_of(&mut server);
        let mut sdk = s.sdk();
        let mut builder = sdk.edit().request(RequestId::new("direct-1")).target(serde_json::from_value(target.clone()).expect("the target decodes"));
        let range = effectcraft_contracts::time::CompFrameRange::new(10, 20).expect("range");
        builder = builder.multiply(range, effectcraft_contracts::ops::ChannelMask::XY, 1.1, false);
        builder.commit().expect("the direct SDK edit commits")
    };
    assert!(direct.is_applied(), "the headless SdkSession works with the adapter closed");
    let replay = call_json(&mut server, "sdk_edit", json!({"plan": multiply_plan(&target, "s02-a", revision0, 1.2, 120, 180)}));
    assert_eq!(replay["after"], receipt["after"], "the MCP retry still answers the original receipt");

    // B: the 60-key grouped write on its own session.
    let mut server = bench_server();
    let target = bench_target();
    let (journal0, history0, _redo0, revision0, _events0) = state_of(&mut server);
    let keys: Vec<KeyWrite> = benchmark_keys(60);
    let receipt = call_json(&mut server, "sdk_edit", json!({"plan": write_plan(&target, "s02-b", revision0, keys)}));
    assert_eq!(receipt["status"], "Applied", "{receipt}");
    let (journal, history, redo, revision, _events) = state_of(&mut server);
    assert_eq!(journal, journal0, "zero legacy command dispatches");
    assert_eq!(history, history0 + 1, "one history step for 60 keys");
    assert_eq!(revision, revision0 + 1, "one revision");
    assert_eq!(redo, 0);
    let readback = snapshot(&mut server, &target, &[59, 60, 119]);
    assert_eq!(readback[0]["raw_keys"].as_array().unwrap().len(), 60, "the 60 keys read back");
    assert_eq!(effective_vec(&readback[2]), [104.0, 106.0, 100.0], "the last key's value at frame 119");
    // One undo fully restores the keyless property; one redo restores the keys.
    call_json(&mut server, "sdk_undo", json!({}));
    assert!(snapshot(&mut server, &target, &[119])[0]["raw_keys"].as_array().unwrap().is_empty(), "the undo removed every key");
    call_json(&mut server, "sdk_redo", json!({}));
    assert_eq!(snapshot(&mut server, &target, &[119])[0]["raw_keys"].as_array().unwrap().len(), 60, "the redo restored every key");
}

/// S04 over MCP: wrong targets, duplicate times, empty plans and a no-op are refused or answered
/// truthfully with nothing published; the same request returns the original receipt and a
/// different plan under it is refused.
#[test]
fn mcp_sdk_replays_s04_errors_and_idempotency() {
    let mut server = bench_server();
    let target = bench_target();
    let (journal0, history0, redo0, revision0, events0) = state_of(&mut server);

    // A wrong target (a layer that does not exist) is strictly refused.
    let mut wrong = multiply_plan(&target, "s04-wrong", revision0, 1.2, 120, 180);
    wrong["target"]["layer"] = json!(999_999);
    let err = call_refused(&mut server, "sdk_edit", json!({"plan": wrong}));
    assert_eq!(err.code, ErrorCode::UnknownTarget);
    assert!(err.nothing_published);

    // Two keys at one layer time in one write: refused, nothing published.
    let clash = vec![
        KeyWrite::linear(Tick(508_032_000_000), effectcraft_engine::keyframe::Value::Vec3([100.0, 100.0, 100.0])),
        KeyWrite::linear(Tick(508_032_000_000), effectcraft_engine::keyframe::Value::Vec3([110.0, 110.0, 100.0])),
    ];
    let err = call_refused(&mut server, "sdk_edit", json!({"plan": write_plan(&target, "s04-clash", revision0, clash)}));
    assert_eq!(err.code, ErrorCode::DuplicateKeyTime);
    assert!(err.nothing_published);

    // An empty plan: refused.
    let empty = json!({"request_id": "s04-empty", "target": target, "expected_revision": revision0, "operations": []});
    let err = call_refused(&mut server, "sdk_edit", json!({"plan": empty}));
    assert_eq!(err.code, ErrorCode::InvalidValue);
    assert!(err.nothing_published);

    // Nothing above published anything.
    let (journal, history, redo, revision, events) = state_of(&mut server);
    assert_eq!((journal, history, redo, revision, events), (journal0, history0, redo0, revision0, events0));

    // A real multiply, undone: a redo branch exists and stays. (An undo is itself one published
    // step: it bumps the revision.)
    let receipt = call_json(&mut server, "sdk_edit", json!({"plan": multiply_plan(&target, "s04-real", revision0, 1.2, 120, 180)}));
    assert_eq!(receipt["status"], "Applied");
    call_json(&mut server, "sdk_undo", json!({}));
    let (_journal, history_after_undo, redo_after_undo, revision_after_undo, _events) = state_of(&mut server);
    assert_eq!(history_after_undo, history0, "the undo popped the step");
    assert_eq!(redo_after_undo, redo0 + 1, "the undo left a redo branch");

    // The factor-1.0 no-op at the current revision: a NoOp receipt, no revision bump, the redo
    // branch preserved.
    let noop = call_json(&mut server, "sdk_edit", json!({"plan": multiply_plan(&target, "s04-noop", revision_after_undo, 1.0, 120, 180)}));
    assert_eq!(noop["status"], "NoOp", "{noop}");
    assert_eq!(noop["before"], noop["after"], "a no-op never bumps the revision");
    let (_journal, _history, redo_now, _revision, _events) = state_of(&mut server);
    assert_eq!(redo_now, redo_after_undo, "the no-op leaves the redo branch intact");

    // The same request id with the same plan: the original receipt, not a new commit.
    let retry = call_json(&mut server, "sdk_edit", json!({"plan": multiply_plan(&target, "s04-real", revision0, 1.2, 120, 180)}));
    assert_eq!(retry["after"], receipt["after"], "the original receipt");
    // The same request id with a different plan: refused.
    let other = multiply_plan(&target, "s04-real", revision_after_undo, 1.5, 10, 20);
    let err = call_refused(&mut server, "sdk_edit", json!({"plan": other}));
    assert_eq!(err.code, ErrorCode::RequestConflict);
    assert!(err.nothing_published);

    // A stale baseline (the project moved on): refused with the typed conflict, naming the
    // revision to rebase on.
    let (_journal, _history, _redo, revision_now, _events) = state_of(&mut server);
    let err = call_refused(&mut server, "sdk_edit", json!({"plan": multiply_plan(&target, "s04-stale", revision0, 1.3, 30, 40)}));
    assert_eq!(err.code, ErrorCode::VersionConflict);
    assert!(err.nothing_published);
    assert_eq!(err.current.map(|c| c.0), Some(revision_now), "the refusal names the revision to rebase on");
    // The journal never grew: every refusal and every commit went through the typed surface.
    assert_eq!(session_of(&mut server).journal.len(), journal0, "zero legacy dispatches the whole way");
}

/// S05 over MCP: the typed surface works under the automation roots, the path checks refuse what
/// is outside them (and the project's own file), and the confinement is the session's own.
#[test]
fn mcp_sdk_confines_paths_and_still_edits() {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let base = std::env::temp_dir().join(format!("ec-mcp-sdk-s05-{}-{n}", std::process::id()));
    let (read, write, outside) = (base.join("in"), base.join("out"), base.join("elsewhere"));
    for d in [&read, &write, &outside] {
        std::fs::create_dir_all(d).unwrap();
    }
    let p = |d: &std::path::Path, f: &str| d.join(f).to_string_lossy().into_owned();

    let mut server = bench_server();
    server.backend().confine(Confinement::new(std::slice::from_ref(&read), std::slice::from_ref(&write)).unwrap());
    // The typed edit surface works under confinement: a plan touches properties, not files.
    let target = bench_target();
    let revision0 = snapshot(&mut server, &target, &[0])[0]["revision"].as_u64().unwrap();
    let receipt = call_json(&mut server, "sdk_edit", json!({"plan": multiply_plan(&target, "s05-edit", revision0, 1.2, 120, 180)}));
    assert_eq!(receipt["status"], "Applied", "{receipt}");

    // The path checks go through the session's confinement: inside a root, outside is refused.
    let inside_read = server.backend().check_read_path(&p(&read, "source.ecproj"));
    assert!(inside_read.is_ok(), "{inside_read:?}");
    let outside_read = server.backend().check_read_path(&p(&outside, "source.ecproj"));
    match outside_read {
        Err(crate::Error::Sdk(e)) => assert_eq!(e.code, ErrorCode::PolicyRefused, "{e}"),
        other => panic!("the read outside the roots must be refused: {other:?}"),
    }
    let outside_write = server.backend().check_write_path(&p(&outside, "saved.ecproj"));
    match outside_write {
        Err(crate::Error::Sdk(e)) => assert_eq!(e.code, ErrorCode::PolicyRefused, "{e}"),
        other => panic!("the write outside the roots must be refused: {other:?}"),
    }
    // Legacy file commands stay confined as before.
    let (content, err) = call_raw(&mut server, "save_project", json!({"path": p(&outside, "free.ecproj")}));
    assert!(err, "saving outside the write roots is refused: {content:?}");

    // Source protection: the saved project's own file is one the project reads, so a write there
    // is refused even inside a root.
    call_json(&mut server, "save_project", json!({"path": p(&write, "p.ecproj")}));
    match server.backend().check_write_path(&p(&write, "p.ecproj")) {
        Err(crate::Error::Sdk(e)) => assert_eq!(e.code, ErrorCode::PolicyRefused, "{e}"),
        other => panic!("the project's own file is protected: {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&base);
}

/// A fake desktop control channel recording every method it receives, answering `sdk.*` the way
/// an app without the typed SDK control channel does (`unknown method`).
fn sdk_unaware_app() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut out = stream.try_clone().unwrap();
        for line in BufReader::new(stream).lines() {
            let msg: Value = serde_json::from_str(&line.unwrap()).unwrap();
            let method = msg["method"].as_str().unwrap_or_default().to_string();
            record.lock().unwrap().push(method.clone());
            let mut reply = json!({"ok": false, "error": format!("unknown method `{method}`")});
            reply["id"] = msg["id"].clone();
            writeln!(out, "{reply}").unwrap();
        }
    });
    (port, seen)
}

/// S09's honesty rule over the bridge: an app without the SDK control channel is refused with an
/// explicit capability error naming what is missing — and no per-frame legacy command runs in its
/// place (the app saw no `engine.execute` at all).
#[test]
fn bridge_without_the_sdk_channel_is_refused_without_fallback() {
    let (port, seen) = sdk_unaware_app();
    let mut server = McpServer::new(Backend::bridge(&port.to_string(), SignIn::None).unwrap());
    let target = bench_target();
    let revision0 = 1u64;
    let (content, err) = call_raw(&mut server, "sdk_edit", json!({"plan": multiply_plan(&target, "s09-bridge", revision0, 1.2, 120, 180)}));
    assert!(err, "the bridged sdk_edit is refused: {content:?}");
    let text = content[0]["text"].as_str().unwrap().to_string();
    assert!(text.contains("does not expose the typed SDK"), "{text}");
    assert!(text.contains("no per-frame fallback"), "{text}");
    // The capability tool is refused the same way, and the app never saw a command dispatch.
    let (_, err) = call_raw(&mut server, "sdk_capabilities", json!({}));
    assert!(err);
    let methods: Vec<String> = seen.lock().unwrap().clone();
    assert!(methods.iter().all(|m| m.starts_with("sdk.")), "the app saw no legacy dispatch: {methods:?}");
    assert!(methods.contains(&"sdk.edit".to_string()) && methods.contains(&"sdk.capabilities".to_string()), "{methods:?}");
}

/// A fake app answering `sdk.edit` with the canonical typed `SdkError` JSON of a version conflict,
/// as an app build with the SDK control channel would: the bridge carries the typed refusal
/// through unchanged.
#[test]
fn bridge_carries_a_typed_refusal_through() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let refusal = SdkError::new(ErrorCode::VersionConflict, "baseline 3 does not match the current revision 5; re-read or re-preview")
        .at_revision(effectcraft_contracts::ids::Revision::new(5))
        .suggest("re-read");
    let body = serde_json::to_string(&refusal).unwrap();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut out = stream.try_clone().unwrap();
        for line in BufReader::new(stream).lines() {
            let msg: Value = serde_json::from_str(&line.unwrap()).unwrap();
            let mut reply = json!({"ok": false, "error": body});
            reply["id"] = msg["id"].clone();
            writeln!(out, "{reply}").unwrap();
        }
    });
    let mut server = McpServer::new(Backend::bridge(&port.to_string(), SignIn::None).unwrap());
    let target = bench_target();
    let err = call_refused(&mut server, "sdk_edit", json!({"plan": multiply_plan(&target, "s09-typed", 3, 1.2, 120, 180)}));
    assert_eq!(err.code, ErrorCode::VersionConflict);
    assert!(err.nothing_published);
    assert_eq!(err.current.map(|c| c.0), Some(5));
    assert_eq!(err.next.as_deref(), Some("re-read"));
}

/// The tool catalogue lists the typed SDK surface with its annotations (read-only for the reads
/// and the preview; the others destructive).
#[test]
fn sdk_tools_are_listed_with_annotations() {
    let mut server = bench_server();
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}).to_string();
    let reply: Value = serde_json::from_str(&server.handle_line(&line).unwrap()).unwrap();
    let tools = reply["result"]["tools"].as_array().unwrap().clone();
    let find = |name: &str| tools.iter().find(|t| t["name"] == name).cloned();
    for name in ["sdk_capabilities", "sdk_snapshot", "sdk_preview", "sdk_commit", "sdk_edit", "sdk_undo", "sdk_redo"] {
        let t = find(name).unwrap_or_else(|| panic!("{name} is listed"));
        assert!(t["description"].as_str().is_some_and(|d| !d.is_empty()), "{name}");
        assert!(t["inputSchema"].is_object(), "{name}");
    }
    assert_eq!(find("sdk_snapshot").unwrap()["annotations"]["readOnlyHint"], json!(true));
    assert_eq!(find("sdk_preview").unwrap()["annotations"]["readOnlyHint"], json!(true));
    assert_eq!(find("sdk_edit").unwrap()["annotations"]["readOnlyHint"], json!(false));
    assert_eq!(find("sdk_edit").unwrap()["annotations"]["destructiveHint"], json!(true));
}

/// An unknown tool argument is refused with the accepted list (the catalogue's contract), and a
/// malformed `plan` is a `BadArgs`, not a crash.
#[test]
fn sdk_tools_refuse_malformed_arguments() {
    let mut server = bench_server();
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "sdk_snapshot", "arguments": {"nonsense": 1}}}).to_string();
    let reply: Value = serde_json::from_str(&server.handle_line(&line).unwrap()).unwrap();
    assert!(reply["error"]["message"].as_str().is_some_and(|m| m.contains("unknown argument")), "{reply}");
    // A structurally invalid plan is a bad-args refusal (plain text), not a typed SDK error.
    let (content, err) = call_raw(&mut server, "sdk_edit", json!({"plan": {"not": "a plan"}}));
    assert!(err);
    assert!(content[0]["text"].as_str().unwrap().contains("not a valid EditPlan"), "{content:?}");
    // A missing plan names what the tool expects.
    let (content, err) = call_raw(&mut server, "sdk_edit", json!({}));
    assert!(err);
    assert!(content[0]["text"].as_str().unwrap().contains("must carry a `plan`"), "{content:?}");
}
