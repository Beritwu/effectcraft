//! S05 on the native path (D01-02): a confined [`Session`] (`Session::confine`, without
//! `effectcraft-automation`) refuses reading and writing outside its roots — through commands,
//! the footage and services a project names by itself, `engine.batch`, a replay and the native
//! path checks — while the locked-layer, render-in-progress and journal semantics stay as they
//! were, and a refusal never reaches the journal.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use crate::Session;
use crate::confine::Confinement;
use crate::project::{Footage, ItemId, ItemKind, Proxy};
use crate::time::Tick;

/// A session confined to `read` / `write` (both must exist).
fn confined(read: &[PathBuf], write: &[PathBuf]) -> Session {
    let mut s = Session::default();
    s.confine(Confinement::new(read, write).unwrap());
    s
}

/// The folders a confinement test works in: (base, read root, write root, outside).
fn folders() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let (read, write, outside) = (tmp.path().join("in"), tmp.path().join("out"), tmp.path().join("elsewhere"));
    for d in [&read, &write, &outside] {
        std::fs::create_dir_all(d).unwrap();
    }
    (tmp, read, write, outside)
}

/// A footage source that shows a frame for anything asked of it inside the roots.
struct AnyFrame;
impl crate::render::FootageSource for AnyFrame {
    fn frame(&self, _: ItemId, _: &Footage, _: Tick) -> Option<Arc<crate::raster::Image>> {
        Some(Arc::new(crate::raster::Image::new(1, 1)))
    }
}

fn footage_at(path: &Path) -> Footage {
    Footage { path: path.to_string_lossy().into_owned(), ..Default::default() }
}

/// Reading outside the read roots is refused by name, by `..` and while relative; nothing runs
/// and nothing is journaled.
#[test]
fn a_confined_session_refuses_reading_files_outside_the_roots() {
    let (_tmp, read, _write, outside) = folders();
    std::fs::write(outside.join("secret.png"), b"x").unwrap();
    let mut s = confined(std::slice::from_ref(&read), &[]);
    // The native path check agrees with the command check.
    assert!(s.check_read_path(&read.join("open.png").to_string_lossy()).is_ok());
    assert!(s.check_read_path(&outside.join("secret.png").to_string_lossy()).is_err());
    assert!(s.check_read_path("open.png").is_err(), "relative");
    // Commands without file parameters run as before under confinement.
    s.execute("comp.new", json!({"name": "C", "width": 16, "height": 16, "duration": 1})).unwrap();
    assert_eq!(s.journal.len(), 1);
    // A command reading outside: refused before it runs.
    let e = s.execute("file.import", json!({"path": outside.join("secret.png")})).unwrap_err().to_string();
    assert!(e.contains("outside the automation roots"), "{e}");
    // `..` out of a root, and a bare relative path.
    let up = format!("{}/../elsewhere/secret.png", read.display());
    let e = s.execute("file.import", json!({"path": up})).unwrap_err().to_string();
    assert!(e.contains("`..` is not allowed"), "{e}");
    assert!(s.execute("file.import", json!({"path": "secret.png"})).is_err());
    // Every refusal above changed nothing and was no journal entry.
    assert_eq!(s.journal.len(), 1, "{:?}", s.journal);
}

/// A symbolic link inside a read root that leads out is resolved and refused like a path given
/// directly (Unix).
#[cfg(unix)]
#[test]
fn a_symlink_out_of_a_read_root_is_refused() {
    let (_tmp, read, _write, outside) = folders();
    std::fs::write(outside.join("secret.png"), b"x").unwrap();
    std::os::unix::fs::symlink(&outside, read.join("link")).unwrap();
    let through_link = read.join("link/secret.png");
    let mut s = confined(&[read], &[]);
    let e = s.execute("file.import", json!({"path": through_link.clone()})).unwrap_err().to_string();
    assert!(e.contains("outside the automation roots"), "{e}");
    // The footage a project names by itself is refused through the same link.
    let f = footage_at(&through_link);
    assert!(s.footage.frame(ItemId(1), &f, Tick::ZERO).is_none());
    assert!(s.journal.is_empty());
}

/// `Session::confine` wraps the session's footage and services: files inside the roots read as
/// before, files outside are refused (a missing frame, a `PermissionDenied`), and the wrapping
/// outlives `replace_project` — the policy is session-wide.
#[test]
fn confined_footage_and_services_read_only_inside_the_roots() {
    let (_tmp, read, _write, outside) = folders();
    std::fs::write(read.join("b.txt"), b"in").unwrap();
    std::fs::write(outside.join("b.txt"), b"out").unwrap();
    let mut s = Session { footage: Arc::new(AnyFrame), ..Default::default() };
    s.confine(Confinement::new(std::slice::from_ref(&read), &[]).unwrap());
    let inside = footage_at(&read.join("a.png"));
    let away = footage_at(&outside.join("a.png"));
    assert!(s.footage.frame(ItemId(1), &inside, Tick::ZERO).is_some());
    assert!(s.footage.frame(ItemId(1), &away, Tick::ZERO).is_none());
    let why = s.footage.problem(&away).unwrap();
    assert!(why.contains("outside the automation read roots"), "{why}");
    // File reads through the session's services.
    assert_eq!(s.services.read_file(&read.join("b.txt").to_string_lossy()).unwrap(), b"in");
    let e = s.services.read_file(&outside.join("b.txt").to_string_lossy()).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{e}");
    // Replacing the project (File ▸ New) keeps both the policy and the wrapping.
    s.execute("file.newProject", json!({})).unwrap();
    assert!(s.confinement.is_some());
    assert!(s.footage.frame(ItemId(1), &inside, Tick::ZERO).is_some());
    assert!(s.footage.frame(ItemId(1), &away, Tick::ZERO).is_none());
    assert_eq!(s.services.read_file(&read.join("b.txt").to_string_lossy()).unwrap(), b"in");
    assert!(s.services.read_file(&outside.join("b.txt").to_string_lossy()).is_err());
}

/// The project's own files (footage, a proxy, the project file) are never written over by a
/// native write check, confined or not; a confined session additionally refuses every path
/// outside its write roots.
#[test]
fn a_native_write_path_check_refuses_the_files_the_project_reads() {
    let (_tmp, read, write, outside) = folders();
    let footage_path = write.join("clip.png");
    let proxy_path = write.join("clip_proxy.bin");
    let project_path = write.join("p.ecproj");
    let build = |s: &mut Session| {
        let id = Arc::make_mut(&mut s.project).add_item("clip", crate::color::Label::None, None, ItemKind::Footage(footage_at(&footage_path)));
        let proxy = Proxy { footage: footage_at(&proxy_path), enabled: true };
        Arc::make_mut(&mut s.project).items.get_mut(&id).unwrap().proxy = Some(Box::new(proxy));
        s.path = Some(project_path.to_string_lossy().into_owned());
    };
    // Confined: outside the write roots first, then the project's own files.
    let mut s = confined(std::slice::from_ref(&read), std::slice::from_ref(&write));
    build(&mut s);
    let e = s.check_write_path(&outside.join("x.png").to_string_lossy()).unwrap_err().to_string();
    assert!(e.contains("outside the automation roots"), "{e}");
    assert!(s.check_write_path("x.png").is_err(), "relative");
    let e = s.check_write_path(&footage_path.to_string_lossy()).unwrap_err().to_string();
    assert!(e.contains("footage"), "{e}");
    let e = s.check_write_path(&proxy_path.to_string_lossy()).unwrap_err().to_string();
    assert!(e.contains("proxy"), "{e}");
    let e = s.check_write_path(&project_path.to_string_lossy()).unwrap_err().to_string();
    assert!(e.contains("project's own file"), "{e}");
    // A path inside a write root that the project doesn't read: writable.
    assert!(s.check_write_path(&write.join("out.png").to_string_lossy()).is_ok());
    // Unconfined (a native SDK session that set no roots): the source guard still holds.
    let mut free = Session::default();
    build(&mut free);
    assert!(free.confinement.is_none());
    assert!(free.check_write_path(&footage_path.to_string_lossy()).is_err());
    assert!(free.check_write_path(&proxy_path.to_string_lossy()).is_err());
    assert!(free.check_write_path(&project_path.to_string_lossy()).is_err());
    assert!(free.check_write_path(&outside.join("x.png").to_string_lossy()).is_ok());
}

/// A write path that is a file symlink to a file the project reads is refused through the real
/// path it resolves to, not only through the spelled path (D01-03): `Confinement::check` resolves
/// links inside the roots, and the source guard is applied to what the write would land on.
#[cfg(unix)]
#[test]
fn a_file_symlink_to_protected_footage_is_refused_on_write() {
    let (_tmp, read, write, _outside) = folders();
    let footage_path = write.join("clip.png");
    std::fs::write(&footage_path, b"x").unwrap();
    std::os::unix::fs::symlink(&footage_path, write.join("link.png")).unwrap();
    let mut s = confined(std::slice::from_ref(&read), std::slice::from_ref(&write));
    Arc::make_mut(&mut s.project).add_item("clip", crate::color::Label::None, None, ItemKind::Footage(footage_at(&footage_path)));
    // The spelled link is not a protected file; the real path it resolves to is the project's
    // footage, and the write check refuses it through that.
    let err = s.check_write_path(&write.join("link.png").to_string_lossy()).unwrap_err().to_string();
    assert!(err.contains("footage"), "{err}");
    // A file the project doesn't read still writes.
    assert!(s.check_write_path(&write.join("plain.png").to_string_lossy()).is_ok());
}

/// A replay runs through `Session::execute`, so a confined session's roots bind it: a step
/// targeting a path outside is refused (and journaled never), one inside runs, and a start
/// project outside the roots is refused too.
#[test]
fn a_replay_under_a_confined_session_cannot_reach_outside_the_roots() {
    let (_tmp, read, write, outside) = folders();
    let mut s = confined(std::slice::from_ref(&read), std::slice::from_ref(&write));
    let bad = format!(
        r#"{{"start": "new"}}
{{"command": "comp.new", "params": {{"name": "A"}}}}
{{"command": "file.saveAs", "params": {{"path": "{outside}/x.ecproj"}}}}
"#,
        outside = outside.to_string_lossy()
    );
    let report = crate::replay::run(&mut s, &bad, &crate::replay::Options::default());
    assert!(!report.ok, "{report:?}");
    let failure = report.first_failure.unwrap();
    assert_eq!(failure.command.as_deref(), Some("file.saveAs"));
    let error = failure.error.clone().unwrap_or_default();
    assert!(error.contains("outside the automation roots"), "{failure:?}");
    // The successful step before it is journaled; the refused one is not.
    assert!(s.journal.iter().any(|(id, _)| id == "comp.new"));
    assert!(!s.journal.iter().any(|(id, _)| id == "file.saveAs"));
    // The same script saving inside the write root runs.
    let ok = format!(
        r#"{{"start": "new"}}
{{"command": "comp.new", "params": {{"name": "A"}}}}
{{"command": "file.saveAs", "params": {{"path": "{out}/ok.ecproj"}}}}
"#,
        out = write.to_string_lossy()
    );
    let mut s2 = confined(std::slice::from_ref(&read), std::slice::from_ref(&write));
    let report = crate::replay::run(&mut s2, &ok, &crate::replay::Options::default());
    assert!(report.ok, "{report:?}");
    assert!(write.join("ok.ecproj").is_file());
    // A start project outside the roots is refused before it is opened.
    let start = format!(r#"{{"start": {{"project": "{outside}/p.ecproj"}}}}"#, outside = outside.to_string_lossy());
    let mut s3 = confined(&[read], &[write]);
    let report = crate::replay::run(&mut s3, &start, &crate::replay::Options::default());
    assert!(!report.ok && !report.panicked, "{report:?}");
    assert!(report.first_failure.unwrap().error.unwrap().contains("outside the automation roots"));
    assert!(s3.journal.is_empty());
}

/// A batch is checked step by step before any of it runs: one step writing outside refuses the
/// whole batch with nothing journaled, and a batch inside the roots runs.
#[test]
fn a_confined_session_checks_batch_steps_before_running_them() {
    let (_tmp, read, write, outside) = folders();
    let mut s = confined(&[read], &[write]);
    let steps = json!({"steps": [
        {"command": "comp.new", "params": {"name": "B"}},
        {"command": "file.saveAs", "params": {"path": outside.join("b.ecproj").to_string_lossy()}},
    ]});
    let e = s.execute("engine.batch", steps).unwrap_err().to_string();
    assert!(e.contains("outside the automation roots"), "{e}");
    assert!(s.journal.is_empty(), "no step of a refused batch ran");
    let steps = json!({"steps": [{"command": "comp.new", "params": {"name": "B"}}]});
    s.execute("engine.batch", steps).unwrap();
    assert!(s.journal.iter().any(|(id, _)| id == "comp.new"));
}

/// The refusals that predate confinement stay: a locked layer is not edited, edits while a
/// script renders wait (inspections still run), and none of these failures is a journal entry.
#[test]
fn a_confined_session_keeps_the_locked_layer_and_render_wait_refusals() {
    let (_tmp, read, write, outside) = folders();
    let mut s = confined(&[read], &[write]);
    s.execute("comp.new", json!({"name": "C", "width": 16, "height": 16, "duration": 1})).unwrap();
    let [a, b] = ["A", "B"].map(|n| s.execute("layer.newSolid", json!({"name": n})).unwrap()["layer"].as_u64().unwrap());
    s.execute("layer.setSwitch", json!({"layers": [b], "switch": "lock", "value": true})).unwrap();
    let journaled = s.journal.len();
    assert!(journaled > 0);
    // A locked layer is left alone, as everywhere.
    let e = s.execute("layer.setParent", json!({"layers": [b], "parent": a})).unwrap_err().to_string();
    assert!(e.contains("is locked"), "{e}");
    // While a script renders, edits wait and the allowed inspections run.
    s.script_ui.render_host = Some(1);
    let e = s.execute("layer.newSolid", json!({"name": "X"})).unwrap_err().to_string();
    assert!(e.contains("A script is rendering"), "{e}");
    assert!(s.execute("renderQueue.list", json!({})).is_ok());
    s.script_ui.render_host = None;
    // A confinement refusal on top of all of it.
    assert!(s.execute("file.import", json!({"path": outside.join("x.png")})).is_err());
    // Every refusal above added nothing to the journal.
    assert_eq!(s.journal.len(), journaled, "{:?}", s.journal);
}
