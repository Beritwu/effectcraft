//! The joint commit store (D04-07, requirements §5): copy verification separated from formal
//! publish, immutable per-revision snapshots of **both** projects plus the master, manifest,
//! parent revision and receipt, and a single current-version pointer swapped atomically with
//! `rename` on one filesystem.
//!
//! Layout under the store root:
//!
//! ```text
//! current                     the pointer (revision id, decimal text) — atomic rename swaps
//! journal.jsonl               one line per pointer move (commit/undo/redo), the history
//! receipts/<request>.json     one receipt per accepted request (retry idempotency)
//! revisions/<rev>/            immutable: fcproj, ecproj, master, manifest, receipt.json, parent
//! staging/<request>/          in-flight writes; recovery ignores (and reclaims) unreferenced ones
//! lock                        create_new lockfile; a competing writer sees it and is refused
//! ```
//!
//! Fault injection: [`FaultPoint`] aborts a commit at a named point so the tests can prove the
//! restart rule — after any fault the store serves only the complete **old** or the complete
//! **new** version, never a half-written one. A late render (stamped with an older revision) can
//! never publish over a newer version, and a retry of a committed request replays its original
//! receipt instead of editing again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::sha256;

/// Where a commit may be aborted for the fault-injection tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultPoint {
    /// Before anything is staged.
    BeforeStage,
    /// After staging, before verification.
    AfterStage,
    /// Verification fails (the staged copies do not check out).
    VerifyFail,
    /// The revision is fully persisted; the pointer has not moved.
    BeforePointerSwap,
    /// The pointer moved; the commit completes (success path through the fault enum).
    AfterPointerSwap,
    /// The commit completes and an external writer then tampers with a revision artifact.
    ExternalTamper,
    /// Cancelled mid-flight (same guarantee as `BeforeStage`: nothing observable moved).
    Cancel,
}

/// One commit request: the artifacts to persist, immutably, under a new revision.
#[derive(Debug, Clone)]
pub struct CommitRequest {
    /// The retry key: same id + same content hash replays the receipt; same id + different
    /// content is a conflict.
    pub request_id: String,
    /// `sha256:<hex>` over the canonical artifact set (the content identity of the retry).
    pub content_hash: String,
    /// The revision this commit expects to be current (None = the store may be empty).
    pub expected_current: Option<u64>,
    /// name → bytes: `fcproj`, `ecproj`, `master`, `manifest` (whatever the operation carries).
    pub artifacts: BTreeMap<String, Vec<u8>>,
    /// The revision a late render was stamped with; publishing it over a newer current is
    /// refused (a late render never overwrites a newer version).
    pub rendered_at: Option<u64>,
}

/// The receipt: the three statuses stay separate (commit / refresh / export).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub request_id: String,
    pub content_hash: String,
    pub revision: u64,
    pub parent: Option<u64>,
    pub commit_status: String,
    pub refresh_status: String,
    pub export_status: String,
    /// artifact name → `sha256:<hex>` of the persisted bytes.
    pub artifact_hashes: BTreeMap<String, String>,
    pub timestamp_ms: u128,
}

/// Why a joint operation was refused.
#[derive(Debug, thiserror::Error)]
pub enum JointError {
    /// Another writer holds the store lock.
    #[error("the joint store is locked by another writer")]
    Locked,
    /// The store moved on under this request.
    #[error("version conflict: expected {expected:?}, the store is at {current:?}")]
    VersionConflict { expected: Option<u64>, current: Option<u64> },
    /// The request id was already used with different content.
    #[error("request {request_id} was already committed with different content")]
    RequestConflict { request_id: String },
    /// A late render tried to publish over a newer version.
    #[error("late render stamped {stamp} cannot publish over revision {current}")]
    LateRender { stamp: u64, current: u64 },
    /// A persisted artifact no longer matches its receipt (external tamper).
    #[error("revision {revision} is tampered: {detail}")]
    Tampered { revision: u64, detail: String },
    /// The injected fault fired.
    #[error("the commit was aborted at {0:?}")]
    Fault(FaultPoint),
    /// Filesystem failure.
    #[error("joint store IO: {0}")]
    Io(String),
}

impl JointError {
    fn io(e: impl std::fmt::Display) -> Self {
        JointError::Io(e.to_string())
    }
}

/// The store handle.
#[derive(Debug)]
pub struct JointStore {
    root: PathBuf,
}

impl JointStore {
    /// Open (or create) a store; recovery makes unreadable/incomplete state explicit: the
    /// pointed-to revision is verified against its receipt, unreferenced staging dirs are
    /// reclaimed, and a tampered revision is refused rather than served.
    pub fn open(root: &Path) -> Result<Self, JointError> {
        std::fs::create_dir_all(root).map_err(JointError::io)?;
        for sub in ["revisions", "staging", "receipts"] {
            std::fs::create_dir_all(root.join(sub)).map_err(JointError::io)?;
        }
        let store = JointStore { root: root.to_path_buf() };
        // Recovery: verify the current revision, reclaim unreferenced staging.
        if let Some(current) = store.current()? {
            store.verify_revision(current)?;
        }
        store.reclaim_staging()?;
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The current revision, when one is published.
    pub fn current(&self) -> Result<Option<u64>, JointError> {
        let text = match std::fs::read_to_string(self.root.join("current")) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(JointError::io(e)),
        };
        text.trim().parse::<u64>().map(Some).map_err(|e| JointError::io(format!("the current pointer is corrupt: {e}")))
    }

    /// The highest persisted revision (may be ahead of `current` after a `BeforePointerSwap`
    /// fault — such a revision is inert until a commit points at it).
    fn highest_revision(&self) -> Result<u64, JointError> {
        let mut highest = 0u64;
        let entries = std::fs::read_dir(self.root.join("revisions")).map_err(JointError::io)?;
        for entry in entries.flatten() {
            if let Ok(name) = entry.file_name().into_string()
                && let Ok(rev) = name.parse::<u64>()
            {
                highest = highest.max(rev);
            }
        }
        Ok(highest)
    }

    fn verify_revision(&self, revision: u64) -> Result<(), JointError> {
        let dir = self.root.join("revisions").join(revision.to_string());
        let receipt: Receipt = serde_json::from_value(read_json(&dir.join("receipt.json"))?).map_err(|e| JointError::io(format!("receipt: {e}")))?;
        for (name, want) in &receipt.artifact_hashes {
            let path = dir.join(name);
            let got = sha256::file(&path).map_err(|e| JointError::Tampered { revision, detail: format!("{name}: {e}") })?;
            if &got != want {
                return Err(JointError::Tampered { revision, detail: format!("{name}: expected {want}, found {got}") });
            }
        }
        Ok(())
    }

    /// Remove staging dirs no receipt references (garbage is only cleaned after it is confirmed
    /// unreferenced — requirements §5.5).
    fn reclaim_staging(&self) -> Result<(), JointError> {
        let referenced: Vec<String> = std::fs::read_dir(self.root.join("receipts"))
            .map_err(JointError::io)?
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .map(|n| n.trim_end_matches(".json").to_string())
            .collect();
        for entry in std::fs::read_dir(self.root.join("staging")).map_err(JointError::io)?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !referenced.contains(&name) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        Ok(())
    }

    /// The receipt for a request id, when one exists (retry replay).
    pub fn receipt_for(&self, request_id: &str) -> Result<Option<Receipt>, JointError> {
        let path = self.root.join("receipts").join(format!("{request_id}.json"));
        match std::fs::read_to_string(&path) {
            Ok(t) => serde_json::from_str(&t).map(Some).map_err(|e| JointError::io(format!("receipt {request_id} is corrupt: {e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(JointError::io(e)),
        }
    }

    /// Commit one joint operation. `fault` aborts at the named point (tests only).
    pub fn commit(&self, req: &CommitRequest, fault: Option<FaultPoint>) -> Result<Receipt, JointError> {
        // Retry idempotency first: the same request replays its receipt, never edits again.
        if let Some(existing) = self.receipt_for(&req.request_id)? {
            if existing.content_hash == req.content_hash {
                return Ok(existing);
            }
            return Err(JointError::RequestConflict { request_id: req.request_id.clone() });
        }
        if matches!(fault, Some(FaultPoint::BeforeStage) | Some(FaultPoint::Cancel)) {
            return Err(JointError::Fault(fault.unwrap_or(FaultPoint::Cancel)));
        }
        // The write lock: a competing dual client is refused, so exactly one succeeds.
        let _lock = self.acquire_lock()?;
        let current = self.current()?;
        if current != req.expected_current {
            return Err(JointError::VersionConflict { expected: req.expected_current, current });
        }
        if let Some(stamp) = req.rendered_at
            && let Some(cur) = current
            && stamp != cur
        {
            return Err(JointError::LateRender { stamp, current: cur });
        }
        let revision = self.highest_revision()? + 1;
        // Stage: write every artifact into the staging dir, then verify it independently.
        let staging = self.root.join("staging").join(req.request_id.clone());
        std::fs::create_dir_all(&staging).map_err(JointError::io)?;
        let mut artifact_hashes = BTreeMap::new();
        for (name, bytes) in &req.artifacts {
            std::fs::write(staging.join(name), bytes).map_err(JointError::io)?;
            artifact_hashes.insert(name.clone(), sha256::hex(bytes));
        }
        if matches!(fault, Some(FaultPoint::AfterStage)) {
            return Err(JointError::Fault(FaultPoint::AfterStage));
        }
        if matches!(fault, Some(FaultPoint::VerifyFail)) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(JointError::Fault(FaultPoint::VerifyFail));
        }
        // Verify: re-read what was staged and re-hash it (copy verification, separate from
        // publish).
        for (name, want) in &artifact_hashes {
            let got = sha256::file(&staging.join(name)).map_err(JointError::io)?;
            if &got != want {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(JointError::io(format!("staged {name} does not match its hash")));
            }
        }
        // The revision is persisted immutably before the pointer moves.
        let rev_dir = self.root.join("revisions").join(revision.to_string());
        std::fs::rename(&staging, &rev_dir).map_err(JointError::io)?;
        let receipt = Receipt {
            request_id: req.request_id.clone(),
            content_hash: req.content_hash.clone(),
            revision,
            parent: current,
            commit_status: "committed".into(),
            refresh_status: "pending".into(),
            export_status: "not_requested".into(),
            artifact_hashes,
            timestamp_ms: now_ms(),
        };
        let receipt_value = serde_json::to_value(&receipt).map_err(JointError::io)?;
        write_json(&rev_dir.join("receipt.json"), &receipt_value)?;
        write_json(&rev_dir.join("parent"), &json!(current))?;
        write_json(&self.root.join("receipts").join(format!("{}.json", req.request_id)), &receipt_value)?;
        if matches!(fault, Some(FaultPoint::BeforePointerSwap)) {
            return Err(JointError::Fault(FaultPoint::BeforePointerSwap));
        }
        // The single pointer swap: write-then-rename on one filesystem.
        self.swap_pointer(revision)?;
        self.append_journal("commit", current, revision, &req.request_id)?;
        if matches!(fault, Some(FaultPoint::ExternalTamper)) {
            // Simulate an external writer damaging a persisted artifact after the commit.
            let victim = rev_dir.join(req.artifacts.keys().next().map(String::as_str).unwrap_or("manifest"));
            if victim.exists() {
                let _ = std::fs::write(&victim, b"tampered by an external writer");
            }
        }
        if matches!(fault, Some(FaultPoint::AfterPointerSwap)) {
            // The success path through the fault enum: everything is in place.
        }
        Ok(receipt)
    }

    /// Update the three separate statuses of a committed receipt (project commit, preview
    /// refresh, film export — reported and retried independently).
    pub fn set_statuses(&self, request_id: &str, refresh: Option<&str>, export: Option<&str>) -> Result<Receipt, JointError> {
        let mut receipt = self.receipt_for(request_id)?.ok_or_else(|| JointError::Io(format!("no receipt for {request_id}")))?;
        if let Some(r) = refresh {
            receipt.refresh_status = r.to_string();
        }
        if let Some(e) = export {
            receipt.export_status = e.to_string();
        }
        let receipt_value = serde_json::to_value(&receipt).map_err(JointError::io)?;
        write_json(&self.root.join("receipts").join(format!("{request_id}.json")), &receipt_value)?;
        Ok(receipt)
    }

    /// One joint undo: move the pointer back to the revision the last forward move came from.
    pub fn undo(&self) -> Result<Receipt, JointError> {
        let _lock = self.acquire_lock()?;
        let current = self.current()?.ok_or_else(|| JointError::Io("nothing to undo: the store is empty".into()))?;
        let target = self.last_forward_target(current)?;
        self.swap_pointer(target)?;
        self.append_journal("undo", Some(current), target, "undo")?;
        self.receipt_at(target)
    }

    /// One joint redo: re-apply the last undo.
    pub fn redo(&self) -> Result<Receipt, JointError> {
        let _lock = self.acquire_lock()?;
        let current = self.current()?.ok_or_else(|| JointError::Io("nothing to redo: the store is empty".into()))?;
        let target = self.last_undone_source(current)?;
        self.swap_pointer(target)?;
        self.append_journal("redo", Some(current), target, "redo")?;
        self.receipt_at(target)
    }

    fn receipt_at(&self, revision: u64) -> Result<Receipt, JointError> {
        let dir = self.root.join("revisions").join(revision.to_string());
        serde_json::from_value(read_json(&dir.join("receipt.json"))?).map_err(|e| JointError::io(format!("receipt: {e}")))
    }

    /// The most recent journal entry whose `to` is `current` and whose op moved forward.
    fn last_forward_target(&self, current: u64) -> Result<u64, JointError> {
        let entries = self.journal()?;
        for entry in entries.iter().rev() {
            if entry["to"] == json!(current) && entry["op"] == json!("commit") {
                return entry["from"].as_u64().ok_or_else(|| JointError::Io("a journal entry has no from".into()));
            }
        }
        // The revision's own parent is the fallback (first commit after an external journal loss).
        let parent = read_json(&self.root.join("revisions").join(current.to_string()).join("parent"))?;
        parent.as_u64().ok_or_else(|| JointError::Io("the parent pointer is not a revision".into()))
    }

    /// The most recent undo's `from` (the revision the undo left).
    fn last_undone_source(&self, current: u64) -> Result<u64, JointError> {
        let entries = self.journal()?;
        for entry in entries.iter().rev() {
            if entry["to"] == json!(current) && entry["op"] == json!("undo") {
                return entry["from"].as_u64().ok_or_else(|| JointError::Io("a journal entry has no from".into()));
            }
        }
        Err(JointError::Io("nothing to redo".into()))
    }

    fn journal(&self) -> Result<Vec<Value>, JointError> {
        let path = self.root.join("journal.jsonl");
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                text.lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(l).map_err(|e| JointError::io(format!("journal: {e}")))).collect()
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(JointError::io(e)),
        }
    }

    fn append_journal(&self, op: &str, from: Option<u64>, to: u64, request_id: &str) -> Result<(), JointError> {
        let line = json!({"op": op, "from": from, "to": to, "request_id": request_id});
        let mut text = std::fs::read_to_string(self.root.join("journal.jsonl")).unwrap_or_default();
        text.push_str(&serde_json::to_string(&line).map_err(JointError::io)?);
        text.push('\n');
        std::fs::write(self.root.join("journal.jsonl"), text).map_err(JointError::io)
    }

    fn swap_pointer(&self, revision: u64) -> Result<(), JointError> {
        let tmp = self.root.join("current.tmp");
        std::fs::write(&tmp, revision.to_string()).map_err(JointError::io)?;
        std::fs::rename(&tmp, self.root.join("current")).map_err(JointError::io)
    }

    fn acquire_lock(&self) -> Result<LockGuard, JointError> {
        match std::fs::OpenOptions::new().create_new(true).write(true).open(self.root.join("lock")) {
            Ok(_) => Ok(LockGuard { path: self.root.join("lock") }),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(JointError::Locked),
            Err(e) => Err(JointError::io(e)),
        }
    }
}

/// The lockfile guard: removed when the operation finishes (the store never leaks a lock).
struct LockGuard {
    path: PathBuf,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn read_json(path: &Path) -> Result<Value, JointError> {
    let text = std::fs::read_to_string(path).map_err(|e| JointError::io(format!("{}: {e}", path.to_string_lossy())))?;
    serde_json::from_str(&text).map_err(|e| JointError::io(format!("{} does not parse: {e}", path.to_string_lossy())))
}

fn write_json(path: &Path, value: &Value) -> Result<(), JointError> {
    std::fs::write(path, serde_json::to_string_pretty(value).map_err(JointError::io)?).map_err(JointError::io)
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: &str, rev: Option<u64>) -> CommitRequest {
        CommitRequest {
            request_id: id.into(),
            content_hash: format!("sha256:{id}"),
            expected_current: rev,
            artifacts: BTreeMap::from([("fcproj".to_string(), b"fc-bytes".to_vec()), ("manifest".to_string(), b"{}".to_vec())]),
            rendered_at: None,
        }
    }

    #[test]
    fn commit_retries_replay_and_conflicts_are_typed() {
        let dir = tempfile::tempdir().unwrap();
        let store = JointStore::open(dir.path()).unwrap();
        let receipt = store.commit(&request("r1", None), None).unwrap();
        assert_eq!(receipt.revision, 1);
        assert_eq!(receipt.commit_status, "committed");
        assert_eq!(receipt.refresh_status, "pending");
        assert_eq!(receipt.export_status, "not_requested");
        // Same request, same content: the original receipt replays, nothing is edited again.
        let replay = store.commit(&request("r1", None), None).unwrap();
        assert_eq!(replay, receipt);
        assert_eq!(store.current().unwrap(), Some(1));
        // Same id, different content: a conflict, never a silent overwrite.
        let mut different = request("r1", None);
        different.content_hash = "sha256:other".into();
        assert!(matches!(store.commit(&different, None), Err(JointError::RequestConflict { .. })));
        // A late render stamped older cannot publish over the newer version.
        let mut late = request("r2", Some(1));
        late.rendered_at = Some(0);
        assert!(matches!(store.commit(&late, None), Err(JointError::LateRender { .. })));
    }

    #[test]
    fn every_fault_leaves_only_a_complete_old_or_new_version() {
        for fault in [FaultPoint::BeforeStage, FaultPoint::AfterStage, FaultPoint::VerifyFail, FaultPoint::BeforePointerSwap, FaultPoint::Cancel] {
            let dir = tempfile::tempdir().unwrap();
            let store = JointStore::open(dir.path()).unwrap();
            let first = store.commit(&request("base", None), None).unwrap();
            assert_eq!(first.revision, 1);
            let err = store.commit(&request("next", Some(1)), Some(fault)).unwrap_err();
            assert!(matches!(err, JointError::Fault(_)), "{fault:?}: {err}");
            // Restart: the store serves the complete old version only.
            let reopened = JointStore::open(dir.path()).unwrap();
            assert_eq!(reopened.current().unwrap(), Some(1), "{fault:?} must leave the old version current");
            reopened.verify_revision(1).unwrap();
        }
        // AfterPointerSwap is the success path: the new version is complete and served.
        let dir = tempfile::tempdir().unwrap();
        let store = JointStore::open(dir.path()).unwrap();
        store.commit(&request("base", None), None).unwrap();
        let receipt = store.commit(&request("next", Some(1)), Some(FaultPoint::AfterPointerSwap)).unwrap();
        assert_eq!(receipt.revision, 2);
        let reopened = JointStore::open(dir.path()).unwrap();
        assert_eq!(reopened.current().unwrap(), Some(2));
        reopened.verify_revision(2).unwrap();
    }

    #[test]
    fn external_tamper_is_detected_on_reopen_and_undo_redo_restore_both_sides() {
        let dir = tempfile::tempdir().unwrap();
        let store = JointStore::open(dir.path()).unwrap();
        store.commit(&request("base", None), None).unwrap();
        store.commit(&request("next", Some(1)), Some(FaultPoint::ExternalTamper)).unwrap();
        // The tampered artifact is refused, never served.
        let err = JointStore::open(dir.path()).unwrap_err();
        assert!(matches!(err, JointError::Tampered { revision: 2, .. }), "{err}");
        // Undo/redo on a clean store move the pointer and restore the receipt.
        let dir2 = tempfile::tempdir().unwrap();
        let store = JointStore::open(dir2.path()).unwrap();
        store.commit(&request("a", None), None).unwrap();
        let second = store.commit(&request("b", Some(1)), None).unwrap();
        assert_eq!(second.parent, Some(1));
        let undone = store.undo().unwrap();
        assert_eq!(undone.revision, 1);
        assert_eq!(store.current().unwrap(), Some(1));
        let redone = store.redo().unwrap();
        assert_eq!(redone.revision, 2);
        assert_eq!(store.current().unwrap(), Some(2));
    }

    #[test]
    fn competing_writers_meet_the_lock_or_the_version_check() {
        let dir = tempfile::tempdir().unwrap();
        let store = JointStore::open(dir.path()).unwrap();
        store.commit(&request("a", None), None).unwrap();
        // A second writer holding a stale expectation is refused by the version check.
        let stale = request("b", Some(0));
        assert!(matches!(store.commit(&stale, None), Err(JointError::VersionConflict { .. })));
        // While a lock is held, every commit is refused.
        let lock = std::fs::OpenOptions::new().create_new(true).write(true).open(dir.path().join("lock"));
        assert!(lock.is_ok());
        assert!(matches!(store.commit(&request("c", Some(1)), None), Err(JointError::Locked)));
        // The competing writer finishes: the lockfile goes away and the commit succeeds.
        drop(lock);
        std::fs::remove_file(dir.path().join("lock")).ok();
        assert_eq!(store.commit(&request("c", Some(1)), None).unwrap().revision, 2);
    }
}
