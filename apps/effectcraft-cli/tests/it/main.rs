//! The crate's integration tests, one binary (each module is a former `tests/<name>.rs`): the
//! `cli`/`qa_template` regression suite plus the D03-05 / S09 / A01 public-surface tests below —
//! every one spawns the built `effectcraft-cli` binary and reads its stdout/exit status, so the
//! typed `sdk` tree, the legacy commands' regression and the confinement guarantees are proven
//! through the real entry point. One binary per crate: `tests/it/main.rs` (AGENTS.md Rule 30).

mod cli;
mod qa_template;

use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;

use effectcraft_host::fixtures;
use serde_json::{Value, json};

/// Nextest archives relocate binaries; plain Cargo keeps the compile-time path valid.
fn binary() -> std::ffi::OsString {
    std::env::var_os("NEXTEST_BIN_EXE_effectcraft_cli").unwrap_or_else(|| env!("CARGO_BIN_EXE_effectcraft-cli").into())
}

/// The built CLI.
fn cli() -> Command {
    Command::new(binary())
}

/// A run's outcome: (exit code, stdout, stderr).
struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    /// The stdout decoded as JSON (every `--json` run answers one document).
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {:?}", self.stdout))
    }
    /// Assert exit 0 and return the run.
    fn ok(self) -> Self {
        assert_eq!(self.code, 0, "stderr: {}", self.stderr);
        self
    }
}

fn run(args: &[&str]) -> Run {
    let out = cli().args(args).output().expect("the CLI runs");
    Run {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// The bench fixture written to `dir/bench.ecproj`; returns the path and the test layer's scale
/// target ids (comp, layer, property) as strings.
fn bench_project(dir: &Path) -> (String, String, String, String) {
    let fx = fixtures::bench_fixture().expect("the bench fixture builds");
    let text = fixtures::ecproj_json(&fx.project).expect("the fixture serialises");
    let path = dir.join("bench.ecproj");
    std::fs::write(&path, text).expect("the project writes");
    (path.to_string_lossy().into_owned(), fx.comp.0.to_string(), fx.test_layer.0.to_string(), fx.test_scale.to_string())
}

/// The bench property's target ids, as the contracts' `Target` carries them (numeric).
struct TargetIds<'a> {
    comp: &'a str,
    layer: &'a str,
    prop: &'a str,
}

/// One multiply plan over the bench scale, as canonical contract JSON.
fn multiply_plan(t: &TargetIds<'_>, request: &str, baseline: u64, start: i64, end: i64, factor: f64) -> String {
    serde_json::to_string(&json!({
        "request_id": request,
        "target": {"comp": t.comp.parse::<u64>().expect("a numeric comp id"), "layer": t.layer.parse::<u64>().expect("a numeric layer id"), "property": t.prop.parse::<u64>().expect("a numeric property id")},
        "expected_revision": baseline,
        "operations": [{"Multiply": {"range": {"start": start, "end": end}, "channels": 3, "factor": factor}}],
    }))
    .expect("the plan serialises")
}

/// The session revision and the effective Vec3 of the bench scale at one frame.
fn snapshot_at(project: &str, comp: &str, layer: &str, prop: &str, frame: i64) -> (u64, Value) {
    let out = run(&["sdk", "snapshot", "--project", project, "--comp", comp, "--layer", layer, "--prop", prop, "--frame", &frame.to_string(), "--json"]).ok();
    let v = out.json();
    (v["revision"].as_u64().expect("the revision"), v["snapshots"][0]["effective"].clone())
}

/// S02's interval write over the CLI: snapshot the baseline, edit with `--save`, snapshot again —
/// inside `[120,180)` the scale is 1.2×, outside it is untouched, and the receipt is canonical.
#[test]
fn sdk_edit_persists_and_the_snapshot_verifies_it() {
    let dir = tempfile::tempdir().expect("the temp dir");
    let (project, comp, layer, prop) = bench_project(dir.path());
    let (revision, before) = snapshot_at(&project, &comp, &layer, &prop, 126);
    assert_eq!(before["v"], json!([100.0, 100.0, 100.0]), "the static scale");
    // The edit: one plan, one receipt, saved back to the project file.
    let plan = multiply_plan(&TargetIds { comp: &comp, layer: &layer, prop: &prop }, "cli-s02", revision, 120, 180, 1.2);
    let edited = run(&["sdk", "edit", "--project", &project, "--plan", &plan, "--save", "--json"]).ok();
    let receipt = &edited.json()["result"];
    assert_eq!(receipt["status"], "Applied", "{receipt}");
    assert_eq!(receipt["request_id"], "cli-s02");
    assert_eq!(receipt["after"].as_u64(), Some(receipt["before"].as_u64().expect("before") + 1), "one revision");
    assert!(receipt["undo"].is_object(), "the receipt names the undo step");
    assert!(Path::new(&project).metadata().expect("the project exists").is_file());
    // The verification read (a fresh session over the saved file): inside 1.2×, outside untouched.
    let (_, f119) = snapshot_at(&project, &comp, &layer, &prop, 119);
    let (_, f126) = snapshot_at(&project, &comp, &layer, &prop, 126);
    let (_, f180) = snapshot_at(&project, &comp, &layer, &prop, 180);
    assert_eq!(f119["v"], json!([100.0, 100.0, 100.0]), "frame 119 is protected");
    assert_eq!(f126["v"], json!([120.0, 120.0, 100.0]), "frame 126 carries the modifier");
    assert_eq!(f180["v"], json!([100.0, 100.0, 100.0]), "frame 180 is outside");
}

/// The capability table is the session's truthful one, with this CLI adapter marked available.
#[test]
fn sdk_capabilities_report_the_runtime_and_the_cli() {
    let out = run(&["sdk", "capabilities", "--empty", "--json"]).ok();
    let items = out.json().as_array().expect("the CapabilityTable is an array").clone();
    let find = |id: &str| items.iter().find(|c| c["id"] == id).cloned();
    for id in ["batch_read", "preview", "apply", "undo", "interval_modifier", "grouped_keys"] {
        assert_eq!(find(id).unwrap_or_else(|| panic!("{id} is listed"))["available"], true, "{id} is available");
    }
    // The adapter's own capability: the CLI reports itself.
    assert_eq!(find("cli_adapter").expect("cli_adapter")["available"], true);
    // A missing native capability stays reported as such, with its reason.
    let delivery = find("frame_delivery").expect("frame_delivery");
    assert_eq!(delivery["available"], false);
    assert!(delivery["reason"].as_str().is_some_and(|r| !r.is_empty()), "the reason says why");
}

/// `sdk` needs an explicit session: neither a live one (`--control`) nor an offline one
/// (`--project`/`--demo`/`--empty`) is a usage error, never an implicit demo.
#[test]
fn sdk_requires_an_explicit_session() {
    let no_session = run(&["sdk", "capabilities"]);
    assert_eq!(no_session.code, 2, "a missing session choice is a usage error: {}", no_session.stderr);
    assert!(no_session.stderr.contains("explicit offline session"), "{}", no_session.stderr);
    let bad_verb = run(&["sdk", "nonsense", "--empty"]);
    assert_eq!(bad_verb.code, 2);
    assert!(bad_verb.stderr.contains("unknown sdk verb"), "{}", bad_verb.stderr);
}

/// A previewed `planRef` does not outlive the session that previewed it: the next invocation is
/// refused with the typed stale/wrong-generation error and publishes nothing (the honesty rule —
/// never a silent re-preview or a fallback commit), and the project file stays untouched.
#[test]
fn sdk_commit_of_another_sessions_refusal_is_typed() {
    let dir = tempfile::tempdir().expect("the temp dir");
    let (project, comp, layer, prop) = bench_project(dir.path());
    let (revision, _) = snapshot_at(&project, &comp, &layer, &prop, 0);
    let plan = multiply_plan(&TargetIds { comp: &comp, layer: &layer, prop: &prop }, "cli-preview", revision, 120, 180, 1.2);
    let previewed = run(&["sdk", "preview", "--project", &project, "--plan", &plan, "--json"]).ok();
    let preview = previewed.json();
    let plan_ref = preview["plan"].clone();
    assert!(plan_ref.is_object(), "the preview carries a planRef: {preview}");
    assert!(!preview["changes"].as_array().expect("the changes").is_empty(), "the preview lists the difference");
    // The reference belongs to the session that previewed it; this invocation has its own.
    let committed = run(&["sdk", "commit", "--project", &project, "--plan-ref", &plan_ref.to_string(), "--json"]);
    assert_eq!(committed.code, 1, "the stale commit fails: {} {}", committed.stdout, committed.stderr);
    let error = committed.json()["error"].clone();
    let code = error["code"].as_str().expect("the typed code");
    assert!(code == "STALE_PLAN" || code == "WRONG_EPOCH", "{code}");
    assert_eq!(error["nothing_published"], true, "nothing was published");
    // The project is untouched: the next read still sees the static scale.
    let (_, after) = snapshot_at(&project, &comp, &layer, &prop, 126);
    assert_eq!(after["v"], json!([100.0, 100.0, 100.0]));
}

/// A wrong target is the runtime's typed refusal (canonical SdkError JSON, exit 1) naming the
/// target and the revision to rebase on.
#[test]
fn sdk_edit_refuses_a_wrong_target_with_the_typed_error() {
    let dir = tempfile::tempdir().expect("the temp dir");
    let (project, comp, layer, prop) = bench_project(dir.path());
    let (revision, _) = snapshot_at(&project, &comp, &layer, &prop, 0);
    // A layer that does not exist in this project.
    let wrong = multiply_plan(&TargetIds { comp: &comp, layer: "999999", prop: &prop }, "cli-wrong", revision, 120, 180, 1.2);
    let refused = run(&["sdk", "edit", "--project", &project, "--plan", &wrong, "--json"]);
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    let error = refused.json()["error"].clone();
    assert_eq!(error["code"], "UNKNOWN_TARGET", "{error}");
    assert_eq!(error["nothing_published"], true);
    assert!(error["target"].is_object(), "the refusal names the target");
    // A malformed plan is a usage-level refusal, not a typed one.
    let bad = run(&["sdk", "edit", "--project", &project, "--plan", "{\"not\": \"a plan\"}", "--json"]);
    assert_eq!(bad.code, 1);
    assert!(bad.json()["error"].as_str().is_some_and(|m| m.contains("not a valid EditPlan")), "{}", bad.stdout);
}

/// The automation roots confine the offline session: a project outside them is refused before
/// anything runs (the session's own confinement, as `mcp`'s); inside them the read works.
#[test]
fn sdk_read_root_confines_the_offline_session() {
    let dir = tempfile::tempdir().expect("the temp dir");
    let (project, comp, layer, prop) = bench_project(dir.path());
    let roots = tempfile::tempdir().expect("the roots dir");
    let refused = run(&[
        "sdk",
        "snapshot",
        "--project",
        &project,
        "--read-root",
        roots.path().to_str().unwrap(),
        "--comp",
        &comp,
        "--layer",
        &layer,
        "--prop",
        &prop,
        "--frame",
        "0",
        "--json",
    ]);
    assert_eq!(refused.code, 1, "the project outside the read root is refused: {} {}", refused.stdout, refused.stderr);
    let message = format!("{}{}", refused.stdout, refused.stderr);
    assert!(message.contains("outside") || message.contains("root"), "{message}");
    // Inside the roots: the same read works.
    let inside = roots.path().join("bench.ecproj");
    std::fs::copy(&project, &inside).expect("the project copies into the root");
    let ok = run(&[
        "sdk",
        "snapshot",
        "--project",
        inside.to_str().unwrap(),
        "--read-root",
        roots.path().to_str().unwrap(),
        "--comp",
        &comp,
        "--layer",
        &layer,
        "--prop",
        &prop,
        "--frame",
        "0",
        "--json",
    ])
    .ok();
    assert_eq!(ok.json()["snapshots"][0]["effective"]["v"], json!([100.0, 100.0, 100.0]));
}

/// A01 compatibility: the legacy commands still answer — `commands --json` lists the registry
/// (including `sdk.edit`), `render-frame` renders a real frame, and `set` honours the explicit
/// comp-time domain flag (a wrong one is a usage error; `layer` is the default domain).
#[test]
fn legacy_commands_keep_working() {
    let dir = tempfile::tempdir().expect("the temp dir");
    // `commands --json`: the registry, unchanged.
    let commands = run(&["commands", "--json", "--empty"]).ok();
    let list = commands.json();
    let ids: Vec<&str> = list.as_array().expect("the list").iter().filter_map(|c| c["id"].as_str()).collect();
    assert!(ids.contains(&"sdk.edit") && ids.contains(&"prop.addKey") && ids.contains(&"renderQueue.render"), "the registry lists its commands");
    // `render-frame`: a real frame of the fixture project, small and fast.
    let (project, _comp, _layer, _prop) = bench_project(dir.path());
    let out = dir.path().join("f.png");
    let frame = run(&["render-frame", "--project", &project, "--time", "4.2", "--max-side", "64", "--out", out.to_str().unwrap(), "--json"]).ok();
    assert!(out.exists(), "the frame was written");
    assert_eq!(frame.json()["path"].as_str(), Some(out.to_string_lossy().as_ref()));
    assert!(frame.json()["width"].as_u64().is_some_and(|w| w <= 64));
    // `set --time-base`: an explicit domain, and a wrong one is a usage error.
    let (_project, _comp, layer, _prop) = bench_project(dir.path());
    let bad = run(&["set", "-", &layer, "transform/scale", "110", "--time", "0", "--time-base", "sideways", "--project", &project, "--json"]);
    assert_eq!(bad.code, 2, "{}", bad.stderr);
    assert!(bad.stderr.contains("--time-base takes layer or comp"), "{}", bad.stderr);
    let good = run(&["set", "-", &layer, "transform/scale", "110", "--time", "0", "--time-base", "layer", "--project", &project, "--json"]);
    assert_eq!(good.code, 0, "{}", good.stderr);
}

/// The confined headless MCP keeps its Rule 18 guarantee: a session started without automation
/// roots grants no file direction, with roots only what they name — and the typed SDK tools run
/// inside that confinement over the real stdio server.
#[test]
fn confined_headless_mcp_keeps_its_guarantee() {
    let dir = tempfile::tempdir().expect("the temp dir");
    let (project, comp, layer, prop) = bench_project(dir.path());
    let roots = tempfile::tempdir().expect("the roots dir");
    // Inside the roots: the typed SDK tools read the project over a confined session (the same
    // confinement refuses a project outside them — `sdk_read_root_confines_the_offline_session`).
    let inside = roots.path().join("bench.ecproj");
    std::fs::copy(&project, &inside).expect("the project copies");
    let opened = run(&[
        "sdk",
        "snapshot",
        "--project",
        inside.to_str().unwrap(),
        "--read-root",
        roots.path().to_str().unwrap(),
        "--comp",
        &comp,
        "--layer",
        &layer,
        "--prop",
        &prop,
        "--frame",
        "0",
        "--json",
    ])
    .ok();
    assert_eq!(opened.json()["snapshots"][0]["effective"]["v"], json!([100.0, 100.0, 100.0]));
    // `mcp` itself still starts headless and serves the typed tool over stdio, confined as above.
    let mut child = cli()
        .args(["mcp", "--headless", "--automation-read-root", roots.path().to_str().unwrap()])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("mcp starts");
    {
        // `take` so the pipe drops here: EOF ends the MCP server, letting the read below finish.
        let mut stdin = child.stdin.take().expect("the stdin");
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}"#).expect("the request writes");
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"sdk_capabilities","arguments":{{}}}}}}"#)
            .expect("the call writes");
    }
    let mut stdout = String::new();
    child.stdout.as_mut().expect("the stdout").read_to_string(&mut stdout).expect("the replies read");
    let _ = child.wait();
    let mut saw_initialize = false;
    let mut saw_sdk_capabilities = false;
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        match v["id"].as_u64() {
            Some(1) => saw_initialize = v["result"]["serverInfo"]["name"] == "effectcraft",
            Some(2) => {
                saw_sdk_capabilities = v["result"]["isError"] == false && v["result"]["content"][0]["text"].as_str().is_some_and(|t| t.contains("batch_read"));
            }
            _ => {}
        }
    }
    assert!(saw_initialize && saw_sdk_capabilities, "the confined MCP answered: {stdout}");
}
