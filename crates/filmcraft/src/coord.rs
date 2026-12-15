//! The coordinator (D00-04, requirements §2/§7): the side that owns the joint revision, the
//! binding manifest and the two startup modes.
//!
//! **Standalone mode** — no FilmCraft worker is started (editing off, or the worker binary is
//! missing/unusable). The EC SDK and the viewer stay fully usable; every FilmCraft capability
//! reports *unavailable with an explicit reason* — never a silent downgrade, never a panic.
//!
//! **Coordinated mode** — the confined worker subprocess runs behind [`crate::process`]; the
//! coordinator records the capability table and the resource delta (spawn→probe latency, the
//! worker's own pid and its liveness) for both modes, and drives every FC operation through
//! typed sub-plans over the confined IPC.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use effectcraft_engine::Session;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::binding::Manifest;
use crate::d04::D04Error;
use crate::process::{SpawnError, WorkerClient, WorkerProcess};

/// What the FilmCraft side reports for one mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum FcAvailability {
    /// The coordinated worker answered the identity probe.
    Available {
        protocol: u32,
        filmcraft_revision: String,
        capabilities: Vec<String>,
        /// The worker process's own pid (it reports it; the coordinator verifies liveness).
        worker_pid: u32,
        /// Client-side spawn→probe latency, milliseconds (the recorded resource delta).
        startup_ms: u128,
        /// The subprocess is present: the pid resolves to a live process.
        subprocess_present: bool,
    },
    /// Editing is off, or the worker could not start — with the explicit reason.
    Unavailable { reason: String },
}

/// The EC side is always available (it is this process); recorded so both modes' capability
/// tables can be compared side by side (T01).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EcSide {
    pub sdk_api_version: u32,
    pub session_id: String,
    pub viewer_model: bool,
}

/// The recorded capability table for one startup mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapabilityTable {
    pub ec: EcSide,
    pub filmcraft: FcAvailability,
}

/// Whether a pid belongs to a live process (Linux: `/proc`; elsewhere: pid inequality only).
fn subprocess_present(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        pid != std::process::id() && pid > 0
    }
}

/// The coordinator: EC session + optional worker subprocess + manifest + joint revision.
pub struct Coordinator {
    proc: Option<WorkerProcess>,
    client: Option<WorkerClient>,
    standalone_reason: Option<String>,
    session: Session,
    manifest: Manifest,
    joint_revision: u64,
}

impl Coordinator {
    /// Open in the best mode the environment allows — **never fails**: a missing binary, an
    /// unusable root set or a refused start all fall back to standalone with the explicit
    /// reason recorded (T01: 独立 EC 仍可用，受影响的能力明确报告原因).
    pub fn open(binary: Option<&Path>, read_roots: &[PathBuf], write_roots: &[PathBuf]) -> Self {
        let Some(binary) = binary else {
            return Self::standalone("editing mode is off: no FilmCraft worker is configured");
        };
        match Self::coordinated(binary, read_roots, write_roots) {
            Ok(c) => c,
            Err(e) => Self::standalone(&e.to_string()),
        }
    }

    /// The coordinated mode: spawn, probe, record.
    pub fn coordinated(binary: &Path, read_roots: &[PathBuf], write_roots: &[PathBuf]) -> Result<Self, SpawnError> {
        let (proc, client) = WorkerProcess::connect(binary, read_roots, write_roots)?;
        Ok(Coordinator { proc: Some(proc), client: Some(client), standalone_reason: None, session: ec_session(), manifest: Manifest::new(), joint_revision: 0 })
    }

    /// The standalone mode: no worker, explicit reason, EC side untouched.
    pub fn standalone(reason: &str) -> Self {
        Coordinator {
            proc: None,
            client: None,
            standalone_reason: Some(reason.to_string()),
            session: ec_session(),
            manifest: Manifest::new(),
            joint_revision: 0,
        }
    }

    /// The capability table for this mode.
    pub fn capabilities(&self) -> CapabilityTable {
        CapabilityTable {
            ec: EcSide { sdk_api_version: effectcraft_engine::sdk::SDK_API_VERSION, session_id: self.session.session_id.0.to_string(), viewer_model: true },
            filmcraft: self.availability(),
        }
    }

    /// The FilmCraft side of the capability table.
    pub fn availability(&self) -> FcAvailability {
        match (&self.proc, &self.standalone_reason) {
            (Some(proc), None) => {
                let probe = proc.probe();
                FcAvailability::Available {
                    protocol: probe.get("protocol").and_then(Value::as_u64).unwrap_or(0) as u32,
                    filmcraft_revision: probe.get("filmcraftRevision").and_then(Value::as_str).unwrap_or_default().to_string(),
                    capabilities: probe
                        .get("capabilities")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                        .unwrap_or_default(),
                    worker_pid: proc.pid(),
                    startup_ms: proc.startup().as_millis(),
                    subprocess_present: subprocess_present(proc.pid()),
                }
            }
            (_, Some(reason)) => FcAvailability::Unavailable { reason: reason.clone() },
            _ => FcAvailability::Unavailable { reason: "the worker is not connected".into() },
        }
    }

    /// The worker client when coordinated.
    pub fn client(&self) -> Option<&WorkerClient> {
        self.client.as_ref()
    }

    /// The worker process (for shutdown/reap control and the stderr log).
    pub fn process(&self) -> Option<&WorkerProcess> {
        self.proc.as_ref()
    }

    /// The EC session (always present, in both modes).
    pub fn ec(&self) -> &Session {
        &self.session
    }

    /// The EC session, mutably.
    pub fn ec_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    /// Run a closure against the EC session.
    pub fn with_ec<T>(&mut self, f: impl FnOnce(&mut Session) -> T) -> T {
        f(&mut self.session)
    }

    /// The binding manifest (synced from the worker's snapshot).
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The current joint revision (decimal string at the boundary).
    pub fn joint_revision(&self) -> String {
        self.joint_revision.to_string()
    }

    /// Bump the joint revision (one coordinated operation = one revision).
    pub fn bump_joint(&mut self) -> String {
        self.joint_revision += 1;
        self.joint_revision.to_string()
    }

    /// Pull the worker's snapshot and adopt its binding manifest + generation.
    pub fn sync_from_worker(&mut self) -> Result<Value, D04Error> {
        let Some(client) = self.client.as_ref() else {
            return Err(D04Error::WorkerGone("standalone mode: no FilmCraft worker".into()));
        };
        let snapshot = client.call("snapshot", &json!({}))?;
        if let Some(bindings) = snapshot.get("bindings")
            && let Ok(m) = serde_json::from_value::<Manifest>(bindings.clone())
        {
            self.manifest = m;
        }

        Ok(snapshot)
    }

    /// One D04 call through the coordinated worker.
    pub fn call(&self, op: &str, params: &Value) -> Result<Value, D04Error> {
        let Some(client) = self.client.as_ref() else {
            return Err(D04Error::WorkerGone("standalone mode: no FilmCraft worker".into()));
        };
        client.call(op, params)
    }

    /// One background task through the coordinated worker.
    pub fn spawn_task(&self, op: &str, params: &Value) -> Result<String, D04Error> {
        let Some(client) = self.client.as_ref() else {
            return Err(D04Error::WorkerGone("standalone mode: no FilmCraft worker".into()));
        };
        client.spawn_task(op, params)
    }

    /// Wait for a task to a terminal state.
    pub fn wait_task(&self, task_id: &str, budget: Duration) -> Result<Value, D04Error> {
        let Some(client) = self.client.as_ref() else {
            return Err(D04Error::WorkerGone("standalone mode: no FilmCraft worker".into()));
        };
        client.wait_task(task_id, budget)
    }

    /// The B2-facing evidence document for a delivered export (see [`export_evidence`]).
    pub fn export_evidence(&self, receipt: &Value, artifact_sha256: &BTreeMap<String, String>) -> Value {
        export_evidence(&self.joint_revision(), receipt, artifact_sha256)
    }
}

/// The EC session both modes share: media import + the real exporter wired (the render queue
/// can encode), scripting/plugins off — this is the headless coordinated host.
fn ec_session() -> Session {
    let config = effectcraft_host::HeadlessConfig {
        media_import: true,
        expressions: false,
        scripting: false,
        wasm_plugins: false,
        external_helpers: false,
        export: true,
    };
    effectcraft_host::headless_session_with(config).0
}

/// The B2-facing export evidence hook: a clean status+evidence document built from the worker's
/// export receipt and the real hashes of the delivered artifacts. No billing logic lives here,
/// in the coordinator or in the engine — B2 only ever reads this document (Rule 15: the receipt
/// states exactly what was delivered, warnings included).
pub fn export_evidence(joint_revision: &str, receipt: &Value, artifact_sha256: &BTreeMap<String, String>) -> Value {
    json!({
        "schema": "effectcraft-filmcraft-export-evidence/v1",
        "export_status": receipt.get("state").cloned().unwrap_or(Value::Null),
        "joint_revision": joint_revision,
        "sequence": receipt.get("sequence").cloned().unwrap_or(Value::Null),
        "frames": receipt.get("frames").cloned().unwrap_or(Value::Null),
        "audio": receipt.get("audio").cloned().unwrap_or(Value::Null),
        "warnings": receipt.get("warnings").cloned().unwrap_or_else(|| json!([])),
        "offline_media": receipt.get("offline_media").cloned().unwrap_or_else(|| json!([])),
        "artifact_sha256": artifact_sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_reports_every_filmcraft_capability_unavailable_with_a_reason() {
        let c = Coordinator::standalone("editing mode is off");
        match c.availability() {
            FcAvailability::Unavailable { reason } => assert!(reason.contains("editing mode is off"), "{reason}"),
            other => panic!("standalone must report unavailable, got {other:?}"),
        }
        // The EC side stays fully available in standalone mode.
        let table = c.capabilities();
        assert_eq!(table.ec.sdk_api_version, effectcraft_engine::sdk::SDK_API_VERSION);
        // A call through the coordinator is a typed unavailability, never a panic.
        let err = c.call("snapshot", &json!({})).unwrap_err();
        assert!(matches!(err, D04Error::WorkerGone(_)), "{err}");
    }

    #[test]
    fn open_with_a_missing_binary_falls_back_to_standalone_naming_the_path() {
        let missing = PathBuf::from("/nonexistent/effectcraft-filmcraft-worker-d04");
        let c = Coordinator::open(Some(&missing), &[], &[]);
        match c.availability() {
            FcAvailability::Unavailable { reason } => {
                assert!(reason.contains("not found") || reason.contains("missing"), "{reason}");
            }
            other => panic!("a missing binary must not coordinate, got {other:?}"),
        }
        // The EC session still works.
        let mut c = c;
        c.with_ec(|s| {
            let r = s.execute("comp.new", json!({"name": "Standalone", "width": 64, "height": 36, "frameRate": 30, "duration": 1}));
            assert!(r.is_ok(), "{r:?}");
        });
    }
}
