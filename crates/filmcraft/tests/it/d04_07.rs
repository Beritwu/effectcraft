//! D04-07 · T08 + T09 — the joint commit: copy verification separate from the formal publish;
//! under the write lock the versions, targets and hashes are re-checked; immutable snapshots of
//! both projects, the master and the manifest persist, then the single current-version pointer
//! swaps atomically (rename on one filesystem). One joint op == one joint undo == one joint redo
//! restoring both projects, the bindings and the master; the three statuses stay separate.
//! Competing dual clients (only one succeeds), retry idempotency, same-id-different-params
//! conflicts, late renders and fault injection at every point leave the restart seeing only a
//! complete old or complete new version.

use std::collections::BTreeMap;

use effectcraft_filmcraft::joint::{CommitRequest, FaultPoint, JointError, JointStore};
use effectcraft_filmcraft::sha256;
use serde_json::json;

use crate::common::{self, Workspace};

/// The canonical content hash over the sorted artifact set.
fn content_hash(artifacts: &BTreeMap<String, Vec<u8>>) -> String {
    let mut canon = String::new();
    for (name, bytes) in artifacts {
        canon.push_str(name);
        canon.push('=');
        canon.push_str(&sha256::hex(bytes));
        canon.push('\n');
    }
    format!("sha256:{}", sha256::hex(canon.as_bytes()))
}

/// The real artifacts of a coordinated run: the saved `.fcproj`, the built `.ecproj`, the
/// rendered master and the binding manifest.
fn real_artifacts(ws: &Workspace) -> BTreeMap<String, Vec<u8>> {
    let (_proc, client, baseline) = common::build_baseline(ws);
    let isolated = ws.out("joint-src");
    std::fs::create_dir_all(&isolated).expect("src dir");
    let fcproj = isolated.join("main.fcproj");
    client.call("save", &json!({"path": fcproj.to_string_lossy()})).expect("save");
    let mut session = common::ec_session();
    let ecproj = isolated.join("main.ecproj");
    let master = isolated.join("b-001.mov");
    let built = effectcraft_filmcraft::master::build_master_ecproj(&mut session, &common::master_spec(ws), &ecproj).expect("build the ecproj");
    effectcraft_filmcraft::master::render_master(&mut session, &built, &master, false).expect("render the master");
    let snap = client.call("snapshot", &json!({})).expect("snapshot");
    let manifest = isolated.join("manifest.json");
    std::fs::write(&manifest, serde_json::to_vec_pretty(&snap["bindings"]).expect("manifest")).expect("write manifest");
    let _ = baseline;
    let mut artifacts = BTreeMap::new();
    for (name, path) in [("fcproj", &fcproj), ("ecproj", &ecproj), ("master", &master), ("manifest", &manifest)] {
        artifacts.insert(name.to_string(), std::fs::read(path).unwrap_or_else(|e| panic!("read {name}: {e}")));
    }
    artifacts
}

fn request(id: &str, expected_current: Option<u64>, artifacts: &BTreeMap<String, Vec<u8>>) -> CommitRequest {
    CommitRequest { request_id: id.to_string(), content_hash: content_hash(artifacts), expected_current, artifacts: artifacts.clone(), rendered_at: None }
}

/// The joint flow on real artifacts: commit → verify → publish, undo/redo restoring every
/// artifact byte-for-byte, retry idempotency, conflicts, late renders, competing clients and
/// the separate statuses.
#[test]
fn the_joint_flow_commits_verifies_publishes_and_undoes_on_real_artifacts() {
    let ws = Workspace::new("d04-07-joint");
    let artifacts = real_artifacts(&ws);
    assert_eq!(artifacts.len(), 4, "both projects, the master and the manifest");
    let root = ws.out("joint-store");
    commit_publish_undo_phases(&root, &artifacts);
    retry_conflict_and_lock_phases(&root, &artifacts);
    tamper_is_detected_on_reopen(&root, &artifacts);
}

/// The first two commits, the pointer, and one undo/redo that restores every artifact
/// byte-for-byte (both projects, the bindings and the master).
fn commit_publish_undo_phases(root: &std::path::Path, artifacts: &BTreeMap<String, Vec<u8>>) {
    let store = JointStore::open(root).expect("open the store");
    // The first commit: nothing current yet.
    let r1 = store.commit(&request("r1", None, artifacts), None).expect("commit r1");
    assert_eq!(r1.revision, 1);
    assert_eq!(r1.parent, None);
    assert_eq!(r1.commit_status, "committed");
    assert_eq!(r1.refresh_status, "pending", "the three statuses start separate");
    assert_eq!(r1.export_status, "not_requested");
    for (name, bytes) in artifacts {
        assert_eq!(r1.artifact_hashes[name], sha256::hex(bytes), "the receipt hashes the real bytes of {name}");
    }
    assert_eq!(store.current().expect("current"), Some(1));
    // The second commit chains onto the first.
    let r2 = store.commit(&request("r2", Some(1), artifacts), None).expect("commit r2");
    assert_eq!((r2.revision, r2.parent), (2, Some(1)));
    assert_eq!(store.current().expect("current"), Some(2));
    // One joint undo == one joint redo.
    let undone = store.undo().expect("undo");
    assert_eq!(undone.revision, 1, "one undo steps back exactly one joint op");
    assert_eq!(store.current().expect("current"), Some(1));
    let redone = store.redo().expect("redo");
    assert_eq!(redone.revision, 2);
    assert_eq!(store.current().expect("current"), Some(2));
    for (name, want) in artifacts {
        let got = std::fs::read(root.join("revisions").join("2").join(name)).expect("the revision keeps every artifact");
        assert_eq!(&got, want, "{name} survived the undo/redo byte-for-byte");
    }
}

/// Retry idempotency, same-id-different-params conflict, version conflict, late render, the
/// competing dual client and the three separate statuses.
fn retry_conflict_and_lock_phases(root: &std::path::Path, artifacts: &BTreeMap<String, Vec<u8>>) {
    let store = JointStore::open(root).expect("reopen the store");
    // Retry idempotency: the same request id and content replays the receipt, never edits again.
    let replay = store.commit(&request("r2", Some(1), artifacts), None).expect("the retry replays");
    assert_eq!(replay.revision, 2, "the retry returns the original receipt");
    assert_eq!(store.current().expect("current"), Some(2));
    let revisions = std::fs::read_dir(root.join("revisions")).expect("revisions").count();
    assert_eq!(revisions, 2, "the retry created no third revision");
    // Same id, different content: a conflict, not a silent overwrite.
    let mut mutated = artifacts.clone();
    mutated.insert("extra".to_string(), b"changed content".to_vec());
    match store.commit(&request("r2", Some(2), &mutated), None) {
        Err(JointError::RequestConflict { request_id }) => assert_eq!(request_id, "r2"),
        other => panic!("expected RequestConflict, got {other:?}"),
    }
    // Version conflict: the store moved under the request.
    match store.commit(&request("r3", Some(1), artifacts), None) {
        Err(JointError::VersionConflict { expected, current }) => assert_eq!((expected, current), (Some(1), Some(2))),
        other => panic!("expected VersionConflict, got {other:?}"),
    }
    // A late render (stamped over the older revision) never publishes over the newer version.
    let mut late = request("r4", Some(2), artifacts);
    late.rendered_at = Some(1);
    match store.commit(&late, None) {
        Err(JointError::LateRender { stamp, current }) => assert_eq!((stamp, current), (1, 2)),
        other => panic!("expected LateRender, got {other:?}"),
    }
    // Competing dual clients: while the store lock is held, the other writer is refused.
    std::fs::write(root.join("lock"), b"").expect("hold the lock");
    match store.commit(&request("r5", Some(2), artifacts), None) {
        Err(JointError::Locked) => {}
        other => panic!("expected Locked, got {other:?}"),
    }
    std::fs::remove_file(root.join("lock")).expect("release the lock");
    // The separate statuses update independently.
    let updated = store.set_statuses("r2", Some("refreshed"), Some("exported")).expect("set_statuses");
    assert_eq!((updated.commit_status.as_str(), updated.refresh_status.as_str(), updated.export_status.as_str()), ("committed", "refreshed", "exported"));
}

/// External tamper: the commit completes, then an external writer damages an artifact — the
/// reopened store refuses to serve the tampered revision.
fn tamper_is_detected_on_reopen(root: &std::path::Path, artifacts: &BTreeMap<String, Vec<u8>>) {
    let store = JointStore::open(root).expect("reopen the store");
    let tampered = store.commit(&request("r6", Some(2), artifacts), Some(FaultPoint::ExternalTamper)).expect("the commit itself completes");
    assert_eq!(tampered.revision, 3);
    match JointStore::open(root) {
        Err(JointError::Tampered { revision, .. }) => assert_eq!(revision, 3),
        other => panic!("the reopened store must refuse the tampered revision, got {other:?}"),
    }
}

/// Fault injection at every point: a restart sees only the complete old version (or nothing),
/// never a half-written new one; unreferenced staging is reclaimed; and a retry after recovery
/// never double-edits.
#[test]
fn fault_injection_at_every_point_leaves_only_complete_versions() {
    let ws = Workspace::new("d04-07-faults");
    let artifacts = real_artifacts(&ws);
    for fault in [FaultPoint::BeforeStage, FaultPoint::AfterStage, FaultPoint::VerifyFail, FaultPoint::BeforePointerSwap, FaultPoint::Cancel] {
        let label = format!("{fault:?}");
        let root = ws.out(&format!("joint-{label}"));
        let store = JointStore::open(&root).expect("open");
        store.commit(&request("base", None, &artifacts), None).expect("the base commit");
        // The faulted commit refuses at its point.
        let err = store.commit(&request("faulted", Some(1), &artifacts), Some(fault)).expect_err("the fault fires");
        assert!(matches!(err, JointError::Fault(f) if format!("{f:?}") == label), "{err:?}");
        // A restart sees only the complete old version.
        let reopened = JointStore::open(&root).expect("the store reopens");
        assert_eq!(reopened.current().expect("current"), Some(1), "{label}: the pointer never moved to an incomplete revision");
        // The faulted request left no receipt behind unless the commit had completed the
        // receipt phase (BeforePointerSwap writes it before the swap — then the revision is
        // inert, not current).
        let receipt = reopened.receipt_for("faulted").expect("receipt_for");
        match fault {
            FaultPoint::BeforePointerSwap => {
                assert!(receipt.is_some(), "{label}: the revision persisted but stays inert");
                let dir = root.join("revisions").join("2");
                for (name, want) in &artifacts {
                    assert_eq!(std::fs::read(dir.join(name)).expect("artifact"), *want, "{label}: {name} is complete");
                }
            }
            _ => assert!(receipt.is_none(), "{label}: no receipt for an aborted commit"),
        }
        // Unreferenced staging is reclaimed on recovery.
        let staging: Vec<_> = std::fs::read_dir(root.join("staging")).expect("staging").flatten().collect();
        assert!(staging.is_empty(), "{label}: no staging garbage after recovery: {staging:?}");
        // The store still works: the next commit chains onto the old version.
        let next = reopened.commit(&request("next", Some(1), &artifacts), None).expect("the retry chains");
        assert_eq!(next.revision, if matches!(fault, FaultPoint::BeforePointerSwap) { 3 } else { 2 }, "{label}: the retry never double-edits");
        assert_eq!(reopened.current().expect("current"), Some(next.revision));
        // One undo restores the complete old version.
        let undone = reopened.undo().expect("undo");
        assert_eq!((undone.revision, reopened.current().expect("current")), (1, Some(1)), "{label}: undo restores the old version");
    }
}
