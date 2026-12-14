//! The confined, on-demand FilmCraft worker protocol (development node D00-03).
//!
//! The optional editing mode of EffectCraft starts a local FilmCraft worker only when the user
//! turns editing on; the standalone default build never does and never depends on the FC
//! application layer. This module holds the parts the coordinator owns:
//!
//! - [`SubPlan`]: the typed edit sub-plan the coordinator sends (its variants map to the FC
//!   command names documented in `docs/filmcraft-editing.zh-CN.md` §2 and §4; the worker
//!   executes them through FC's own session and edit library — the coordinator never re-implements
//!   editing, and the worker never accepts an arbitrary FC command).
//! - [`Capabilities`]: the worker's answer to the probe request; see [`crate::probe`].
//! - [`Confinement`]: the authorized-root directory check. Every path a sub-plan carries must
//!   resolve inside an authorized root **before** the worker starts, and the worker re-checks
//!   every path it is given. A missing or empty root set refuses the whole integration: no
//!   reading, no writing, no starting.
//!
//! This module does no process spawning: the transport (a constrained local IPC to the locked
//! FilmCraft build) is delivered with the worker itself. What lands here is the contract both
//! sides enforce and the policy tests that guard it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::probe::Capabilities;

/// The protocol version both sides must name on the probe.
pub const PROTOCOL: u32 = 1;

/// The message envelope over the constrained local IPC. The worker refuses any other `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Request {
    /// Ask what the worker is: its protocol version, FilmCraft revision and capabilities.
    Probe,
    /// Execute one typed sub-plan under the authorized roots.
    SubPlan {
        /// Correlates the reply with the caller; the worker never interprets it.
        #[serde(default)]
        request_id: String,
        plan: SubPlan,
    },
}

/// One typed editing sub-plan. Each variant carries only typed references (IDs allocated inside
/// the worker's session, Ticks, ranges); free paths are checked by [`Confinement`] first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum SubPlan {
    /// Probe the media at a path and report what the worker can read of it.
    ProbeMedia { path: PathBuf },
    /// Read a summary of one sequence.
    InspectSequence { sequence: u64 },
    /// Place a media item on a track at an exact Tick position (FC `timeline.place`).
    PlaceClip {
        sequence: u64,
        item: u64,
        track: TrackTarget,
        /// Sequence Tick of the placement.
        time: i64,
        /// Source Tick the clip starts at.
        source_in: i64,
        /// Duration in Ticks.
        duration: i64,
        reverse: bool,
    },
    /// Split the clip at a sequence Tick (FC `timeline.razor`).
    Razor { sequence: u64, clip: u64, time: i64 },
    /// Change a clip's speed and direction as a percentage (FC `clip.speedDuration`; 2× = 200).
    Speed { sequence: u64, clip: u64, speed_percent: u32, reverse: bool },
    /// Hold one source frame for the whole clip (freeze frame).
    Hold { sequence: u64, clip: u64, source_frame: u64 },
    /// Delete clips, optionally closing the gap (FC `timeline.delete`).
    Delete { sequence: u64, clips: Vec<u64>, ripple: bool },
    /// Save the working project copy under a new name inside an authorized root.
    SaveCopy { path: PathBuf },
}

/// Where a clip goes: onto an existing track or onto a new one above it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackTarget {
    Track(u64),
    New,
}

/// Why the worker refused a request. Distinct codes let the coordinator tell the user what to
/// do next (requirements §5): nothing here is a generic failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "refusal", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Refusal {
    /// The worker does not speak this protocol version.
    ProtocolMismatch { expected: u32, actual: u32 },
    /// The worker reports a FilmCraft revision the coordinator did not pin.
    RevisionMismatch { expected: String, actual: String },
    /// No authorized roots were configured: the integration refuses to start.
    NoAuthorizedRoots,
    /// A path is not inside any authorized root (the worker refuses it and reads nothing).
    OutsideAuthorizedRoots { path: String },
    /// The sub-plan names an operation or shape this worker does not implement.
    UnsupportedSubPlan { op: String },
    /// The worker could not read or decode what the plan asked for.
    Media(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::ProtocolMismatch { expected, actual } => {
                write!(f, "FilmCraft worker speaks protocol {actual}, coordinator expects {expected}")
            }
            Refusal::RevisionMismatch { expected, actual } => write!(f, "FilmCraft worker reports revision {actual}, coordinator pinned {expected}"),
            Refusal::NoAuthorizedRoots => write!(f, "editing mode is not authorized: no read or write root is configured"),
            Refusal::OutsideAuthorizedRoots { path } => write!(f, "path {path} is outside the authorized roots"),
            Refusal::UnsupportedSubPlan { op } => write!(f, "the FilmCraft worker does not support the sub-plan `{op}`"),
            Refusal::Media(what) => write!(f, "media problem: {what}"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Refusal(Refusal),
    #[error("the worker sent a reply this protocol does not define: {0}")]
    Malformed(String),
    #[error("the worker refused the request: {0}")]
    Refused(Refusal),
    #[error("the worker's response is not one of this protocol's kinds")]
    UnknownResponse,
}

impl Error {
    /// The refusal the worker signalled, when this error is one.
    pub fn refusal(&self) -> Option<&Refusal> {
        match self {
            Error::Refusal(r) | Error::Refused(r) => Some(r),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Paths the worker may read and write. Built from the roots the operator authorized for the
/// EffectCraft session; the worker applies the same policy to indirect references, proxies,
/// temporary files and export paths (requirements §2.2).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confinement {
    read: Vec<PathBuf>,
    write: Vec<PathBuf>,
}

impl Confinement {
    /// Collect the roots from directories, refusing (rather than silently skipping) any that is
    /// missing or is not a directory, so a typo cannot quietly shrink the authorized set.
    pub fn new(read: &[PathBuf], write: &[PathBuf]) -> std::result::Result<Self, Refusal> {
        let mut c = Confinement { read: Vec::new(), write: Vec::new() };
        for (set, roots) in [(&mut c.read, read), (&mut c.write, write)] {
            for r in roots {
                let meta = std::fs::metadata(r).map_err(|_| Refusal::OutsideAuthorizedRoots { path: r.to_string_lossy().into_owned() })?;
                if !meta.is_dir() {
                    return Err(Refusal::OutsideAuthorizedRoots { path: r.to_string_lossy().into_owned() });
                }
                set.push(normalize(r).map_err(|_| Refusal::OutsideAuthorizedRoots { path: r.to_string_lossy().into_owned() })?);
            }
        }
        if c.read.is_empty() && c.write.is_empty() {
            return Err(Refusal::NoAuthorizedRoots);
        }
        Ok(c)
    }

    /// A confinement with no roots: every check refuses. The worker starts nothing under this.
    pub fn empty() -> Self {
        Confinement::default()
    }

    pub fn read_roots(&self) -> &[PathBuf] {
        &self.read
    }

    pub fn write_roots(&self) -> &[PathBuf] {
        &self.write
    }

    /// Check one path for reading: it must resolve inside a read root. Relative paths resolve
    /// against a project directory the caller states; anything else is refused. A path inside a
    /// write root is readable too — the write root is delegated read access, so a plan that both
    /// reads and writes one path (SaveCopy) works when read and write roots are separate
    /// directories.
    pub fn check_read(&self, path: &Path, base: Option<&Path>) -> std::result::Result<PathBuf, Refusal> {
        if self.read.is_empty() && self.write.is_empty() {
            return Err(Refusal::NoAuthorizedRoots);
        }
        self.resolve(path, base).and_then(|abs| {
            if self.read.iter().any(|root| is_within(&abs, root)) || self.write.iter().any(|root| is_within(&abs, root)) {
                Ok(abs)
            } else {
                Err(Refusal::OutsideAuthorizedRoots { path: path.to_string_lossy().into_owned() })
            }
        })
    }

    /// Check one path for writing: it must resolve inside a write root.
    pub fn check_write(&self, path: &Path, base: Option<&Path>) -> std::result::Result<PathBuf, Refusal> {
        if self.write.is_empty() {
            return Err(Refusal::NoAuthorizedRoots);
        }
        self.resolve(path, base).and_then(|abs| {
            if self.write.iter().any(|root| is_within(&abs, root)) {
                Ok(abs)
            } else {
                Err(Refusal::OutsideAuthorizedRoots { path: path.to_string_lossy().into_owned() })
            }
        })
    }

    /// Every path a sub-plan carries must be readable (and, for `SaveCopy`, writable) before the
    /// sub-plan is sent; returns the first refusal.
    pub fn check_plan(&self, plan: &SubPlan) -> std::result::Result<(), Refusal> {
        match plan {
            SubPlan::ProbeMedia { path } => self.check_read(path, None).map(|_| ()),
            SubPlan::SaveCopy { path } => {
                self.check_read(path, None)?;
                self.check_write(path, None).map(|_| ())
            }
            _ => Ok(()),
        }
    }

    fn resolve(&self, path: &Path, base: Option<&Path>) -> std::result::Result<PathBuf, Refusal> {
        let joined = match (path.is_absolute(), base) {
            (true, _) => path.to_path_buf(),
            (false, Some(b)) => b.join(path),
            (false, None) => return Err(Refusal::OutsideAuthorizedRoots { path: path.to_string_lossy().into_owned() }),
        };
        normalize(&joined)
    }
}

/// `candidate` is `root` itself or sits inside it, comparing whole path components (the paths
/// come from files and plans, not yet canonicalised on disk: a symlink that escapes a root is
/// the worker's problem to refuse at open time, on the canonical path). The roots come from the
/// filesystem and may carry a trailing separator, which `components()` keeps as its own
/// component — drop a trailing separator from both sides first.
fn is_within(candidate: &Path, root: &Path) -> bool {
    let rc: Vec<_> = root.components().collect();
    let cc: Vec<_> = candidate.components().collect();
    if rc.len() > cc.len() {
        return false;
    }
    let mut i = 0;
    while i < rc.len() {
        if rc[i] != cc[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Collapse `.` and resolve `..` over the parts that precede it, without touching the disk and
/// without letting a `..` escape above the root of the path.
pub(crate) fn normalize(path: &Path) -> std::result::Result<PathBuf, Refusal> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    return Err(Refusal::OutsideAuthorizedRoots { path: path.to_string_lossy().into_owned() });
                }
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

/// The confined worker: owns the roots and the expected identity, and turns requests into
/// messages and worker answers back into results. The transport is a `FnMut` supplied by the
/// caller (the coordinator's constrained local IPC); keeping it out makes the policy testable.
pub struct Worker {
    roots: Confinement,
    transport: Box<dyn FnMut(Request) -> std::result::Result<Value, Error>>,
}

impl Worker {
    pub fn new<F>(roots: Confinement, transport: F) -> Self
    where
        F: FnMut(Request) -> std::result::Result<Value, Error> + 'static,
    {
        Worker { roots, transport: Box::new(transport) }
    }

    /// The probe: ask the worker what it is, then check the answer against what the coordinator
    /// pinned. A mismatch is a refusal, never a silent downgrade. The transport answers the
    /// envelope's `result`; anything else (including a refusal) surfaces as an error.
    pub fn capabilities(&mut self) -> std::result::Result<Capabilities, Error> {
        let reply = Self::decode_reply((self.transport)(Request::Probe)?)?;
        let caps: Capabilities = serde_json::from_value(reply).map_err(|e| Error::Malformed(e.to_string()))?;
        caps.check_against(&crate::probe::expected()).map_err(Error::Refusal)?;
        Ok(caps)
    }

    /// Send one sub-plan. Paths are checked against the roots **before** the transport runs,
    /// and so is the authorization itself: with no read or write root configured, no sub-plan
    /// runs at all (the probe is the one request that answers identity without roots).
    pub fn submit(&mut self, request_id: impl Into<String>, plan: SubPlan) -> std::result::Result<Value, Error> {
        if self.roots.read.is_empty() && self.roots.write.is_empty() {
            return Err(Error::Refusal(Refusal::NoAuthorizedRoots));
        }
        self.roots.check_plan(&plan).map_err(Error::Refusal)?;
        let reply = (self.transport)(Request::SubPlan { request_id: request_id.into(), plan })?;
        Self::decode_reply(reply)
    }

    fn decode_reply(reply: Value) -> std::result::Result<Value, Error> {
        // A refusal reply carries the `Refusal`'s own tag; every other reply is an envelope.
        if serde_json::from_value::<Refusal>(reply.clone()).is_ok() {
            return Err(Error::Refused(serde_json::from_value(reply).map_err(|e| Error::Malformed(e.to_string()))?));
        }
        match reply.get("kind").and_then(Value::as_str) {
            Some("result") => Ok(reply.get("result").cloned().unwrap_or(Value::Null)),
            _ => Err(Error::UnknownResponse),
        }
    }

    /// Serialize one sub-plan the way the IPC would (paths as strings); exposed for the worker
    /// side and tests.
    pub fn encode_request(request: &Request) -> std::result::Result<String, Error> {
        serde_json::to_string(request).map_err(|e| Error::Malformed(e.to_string()))
    }
}

/// Build the probe request as JSON (used by the worker side to log what it received).
pub fn probe_request() -> Value {
    json!({"kind": "probe", "protocol": PROTOCOL})
}

/// What a conforming worker answers to [`Request::Probe`].
pub fn probe_response(caps: &Capabilities) -> Value {
    json!({
        "kind": "result",
        "result": {
            "protocol": caps.protocol,
            "filmcraftRevision": caps.filmcraft_revision,
            "capabilities": caps.capabilities,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots(read: &Path, write: &Path) -> Confinement {
        Confinement::new(&[read.to_path_buf()], &[write.to_path_buf()]).expect("real temp dirs are directories")
    }

    #[test]
    fn empty_roots_refuse_to_start() {
        let c = Confinement::empty();
        assert_eq!(c.check_read(Path::new("x/y.png"), None), Err(Refusal::NoAuthorizedRoots));
        assert_eq!(c.check_write(Path::new("x/y.fcproj"), None), Err(Refusal::NoAuthorizedRoots));
        let e = Confinement::new(&[], &[]).unwrap_err();
        assert_eq!(e, Refusal::NoAuthorizedRoots);
    }

    #[test]
    fn paths_inside_the_roots_pass_and_outside_are_refused() {
        let r = tempfile::tempdir().unwrap();
        let w = tempfile::tempdir().unwrap();
        let c = roots(r.path(), w.path());
        let inside = r.path().join("media").join("a.png");
        assert!(c.check_read(&inside, None).is_ok());
        // A sibling directory that merely shares a name prefix is outside (component compare).
        let sibling = r.path().parent().unwrap().join(format!("{}-elsewhere", r.path().file_name().unwrap().to_string_lossy()));
        assert_eq!(
            c.check_read(&sibling.join("a.png"), None),
            Err(Refusal::OutsideAuthorizedRoots { path: sibling.join("a.png").to_string_lossy().into_owned() })
        );
        // `..` cannot walk out of the root.
        let escaped = r.path().join("sub").join("..").join("..").join("secret.png");
        assert!(matches!(c.check_read(&escaped, None), Err(Refusal::OutsideAuthorizedRoots { .. })));
        // The read root is not a write root and vice versa.
        assert!(matches!(c.check_write(&inside, None), Err(Refusal::OutsideAuthorizedRoots { .. })));
        assert!(c.check_write(&w.path().join("out").join("a.fcproj"), None).is_ok());
    }

    #[test]
    fn relative_paths_need_a_base_and_resolve_against_it() {
        let r = tempfile::tempdir().unwrap();
        let w = tempfile::tempdir().unwrap();
        let c = roots(r.path(), w.path());
        assert!(matches!(c.check_read(Path::new("media/a.png"), None), Err(Refusal::OutsideAuthorizedRoots { .. })));
        assert!(c.check_read(Path::new("media/a.png"), Some(r.path())).is_ok());
    }

    #[test]
    fn plans_carrying_unauthorized_paths_are_refused_before_the_transport_runs() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let r = tempfile::tempdir().unwrap();
        let w = tempfile::tempdir().unwrap();
        let sent = Arc::new(AtomicUsize::new(0));
        let counter = sent.clone();
        let mut worker = Worker::new(roots(r.path(), w.path()), move |req| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(match req {
                Request::Probe => serde_json::from_value(probe_response(&crate::probe::Capabilities {
                    protocol: PROTOCOL,
                    filmcraft_revision: crate::probe::FC_REVISION.into(),
                    capabilities: Vec::new(),
                }))
                .unwrap(),
                _ => json!({"kind": "result", "result": {"ok": true}}),
            })
        });
        // A read path outside the roots: refused, and the transport never saw it.
        let err = worker.submit("1", SubPlan::ProbeMedia { path: PathBuf::from("/nope/a.png") }).unwrap_err();
        assert!(matches!(err.refusal(), Some(Refusal::OutsideAuthorizedRoots { .. })), "{err}");
        assert_eq!(sent.load(Ordering::SeqCst), 0);
        // Inside: the transport ran.
        let ok = worker.submit("2", SubPlan::ProbeMedia { path: r.path().join("a.png") });
        assert_eq!(sent.load(Ordering::SeqCst), 1);
        assert_eq!(ok.unwrap(), json!({"ok": true}));
        // A worker refusal arrives as the typed refusal, not an opaque failure.
        let mut worker = Worker::new(roots(r.path(), w.path()), |_| Ok(json!({"refusal": "OUTSIDE_AUTHORIZED_ROOTS", "path": "z"})));
        let err = worker.submit("3", SubPlan::InspectSequence { sequence: 1 }).unwrap_err();
        assert!(err.refusal().is_some(), "{err}");
    }

    #[test]
    fn the_envelope_names_its_kinds_and_only_those() {
        let s = serde_json::to_value(Request::Probe).unwrap();
        assert_eq!(s, json!({"kind": "probe"}));
        let sub: Request = serde_json::from_value(json!({"kind": "sub_plan", "plan": {"op": "razor", "sequence": 3, "clip": 7, "time": 42}})).unwrap();
        match sub {
            Request::SubPlan { plan: SubPlan::Razor { sequence, clip, time }, .. } => {
                assert_eq!((sequence, clip, time), (3, 7, 42));
            }
            other => panic!("wrong envelope: {other:?}"),
        }
        assert!(serde_json::from_value::<Request>(json!({"kind": "arbitraryFcCommand", "cmd": "run"})).is_err());
    }
}
