//! The coordinator-side IPC client for the confined FilmCraft worker subprocess (D00-04).
//!
//! Transport: the worker is a real OS process (`effectcraft-filmcraft-worker`) spoken to over
//! piped stdio with the length-prefixed JSON framing of [`crate::wire`]. A reader thread
//! drains stdout into a channel; every call serialises behind an IO mutex (the worker is
//! strictly sequential, so responses arrive in request order).
//!
//! Background tasks: [`WorkerClient::spawn_task`] returns a handle immediately; the task runs
//! on a worker thread and outlives **any** client. Client handles are cheap and droppable — a
//! frontend that "disconnects" ([`WorkerClient::detach`]) never aborts in-flight work, and a
//! reconnected client ([`WorkerProcess::client`]) reads the same task by id.
//!
//! Subprocess discipline: `Drop` (and [`WorkerProcess::shutdown`]) closes the stdin pipe
//! cleanly, the worker sees EOF and exits, and the parent then blocks in `wait()` — reaping
//! the child. There is no `try_wait` polling loop anywhere and no zombie is left behind.

use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::d04::{D04Error, D04Refusal};
use crate::wire::{self, WireRequest, WireResponse};

/// Why the worker could not be connected.
#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    /// The worker binary does not exist at the configured path.
    #[error("the FilmCraft worker binary was not found at {path}")]
    BinaryNotFound { path: String },
    /// The process could not be started.
    #[error("the FilmCraft worker could not be started: {message}")]
    Io { message: String },
    /// The worker refused to start (roots missing/unavailable, bad args).
    #[error("the FilmCraft worker refused to start: {0}")]
    Refused(D04Refusal),
    /// The worker started but its probe answer did not match what the coordinator pins.
    #[error("the FilmCraft worker failed the identity probe: {0}")]
    ProbeMismatch(String),
    /// The worker died before answering (crash, EOF).
    #[error("the FilmCraft worker is not running: {0}")]
    WorkerGone(String),
}

/// A task handle's observable state (mirrors the worker's `TaskView`).
#[derive(Debug, Clone, PartialEq)]
pub enum TaskState {
    Running,
    Done(Value),
    /// The **full** typed refusal the worker's task failed with (target, reason, recoverable
    /// revision, allowed actions — never a flattened message).
    Failed {
        refusal: D04Refusal,
    },
}

/// The shared IO core: pipes, reader-thread channel, stderr capture.
struct Inner {
    stdin: Mutex<Option<std::process::ChildStdin>>,
    io: Mutex<()>,
    responses: Mutex<mpsc::Receiver<std::result::Result<WireResponse, String>>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    pid: u32,
}

impl Inner {
    /// One synchronous round trip: write the request, read the (ordered) response.
    fn round_trip(&self, req: &WireRequest) -> Result<WireResponse, D04Error> {
        let _guard = self.io.lock().unwrap_or_else(|e| e.into_inner());
        let bytes = wire::encode_request(req).map_err(|e| D04Error::Malformed(e.to_string()))?;
        let mut slot = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
        let Some(stdin) = slot.as_mut() else {
            return Err(D04Error::WorkerGone("the worker's stdin is closed".into()));
        };
        wire::write_frame(stdin, &bytes).map_err(|e| D04Error::Transport(e.to_string()))?;
        drop(slot);
        let received = self.responses.lock().unwrap_or_else(|e| e.into_inner()).recv();
        match received {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(why)) => Err(D04Error::Transport(why)),
            Err(_) => Err(D04Error::WorkerGone("the worker closed the connection".into())),
        }
    }

    /// Close the stdin pipe (the worker then sees EOF and exits).
    fn close_stdin(&self) {
        let mut slot = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
        *slot = None;
    }
}

/// The spawned worker process. Owns the child; dropping it shuts the worker down and reaps it.
pub struct WorkerProcess {
    inner: Arc<Inner>,
    child: Mutex<Child>,
    binary: PathBuf,
    /// Client-side spawn→probe latency (the recorded resource delta).
    startup: Duration,
    probe: Value,
}

/// A cheap, cloneable, droppable client handle. Dropping every client never aborts worker
/// tasks; [`WorkerProcess::client`] mints a new one (reconnect).
#[derive(Clone)]
pub struct WorkerClient {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for WorkerProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerProcess").field("pid", &self.inner.pid).field("binary", &self.binary).finish_non_exhaustive()
    }
}

impl std::fmt::Debug for WorkerClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerClient").field("pid", &self.inner.pid).finish_non_exhaustive()
    }
}

impl WorkerProcess {
    /// Spawn the worker with the given roots, run the identity probe and check it against what
    /// the coordinator pins ([`crate::probe::expected`]).
    pub fn connect(binary: &Path, read_roots: &[PathBuf], write_roots: &[PathBuf]) -> Result<(WorkerProcess, WorkerClient), SpawnError> {
        let started = Instant::now();
        if !binary.exists() {
            return Err(SpawnError::BinaryNotFound { path: binary.to_string_lossy().into_owned() });
        }
        let mut cmd = Command::new(binary);
        for r in read_roots {
            cmd.arg("--read-root").arg(r);
        }
        for r in write_roots {
            cmd.arg("--write-root").arg(r);
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SpawnError::BinaryNotFound { path: binary.to_string_lossy().into_owned() }
            } else {
                SpawnError::Io { message: e.to_string() }
            }
        })?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stderr = Arc::new(Mutex::new(Vec::new()));
        // Drain stderr on its own thread so a chatty worker can never deadlock the pipes. The
        // join handle is kept so a start refusal can join it *before* reading the log (the child
        // can exit while the drain thread still holds unflushed bytes).
        let mut stderr_join = None;
        if let Some(mut err) = stderr_pipe {
            let sink = stderr.clone();
            stderr_join = std::thread::Builder::new()
                .name("fc-worker-stderr".into())
                .spawn(move || {
                    let mut buf = Vec::new();
                    use std::io::Read;
                    let _ = err.read_to_end(&mut buf);
                    if let Ok(mut slot) = sink.lock() {
                        slot.extend_from_slice(&buf);
                    }
                })
                .ok();
        }
        let (tx, rx) = mpsc::channel();
        if let Some(mut out) = stdout {
            let _ = std::thread::Builder::new().name("fc-worker-reader".into()).spawn(move || {
                let mut input = BufReader::new(&mut out);
                loop {
                    match wire::read_frame(&mut input) {
                        Ok(Some(frame)) => {
                            let parsed = serde_json::from_slice::<WireResponse>(&frame).map_err(|e| format!("a reply does not parse: {e}"));
                            if tx.send(parsed).is_err() {
                                break;
                            }
                        }
                        Ok(None) => break, // clean EOF: the worker exited
                        Err(e) => {
                            let _ = tx.send(Err(format!("the worker's stream broke: {e}")));
                            break;
                        }
                    }
                }
            });
        }
        let inner = Arc::new(Inner { stdin: Mutex::new(stdin), io: Mutex::new(()), responses: Mutex::new(rx), stderr, pid });
        let client = WorkerClient { inner: inner.clone() };
        // Identity probe: protocol, revision, capabilities — checked, never assumed.
        let probe = match client.raw_call(&WireRequest::Probe) {
            Ok(WireResponse::Result { result, .. }) => result,
            Ok(other) => return Err(SpawnError::ProbeMismatch(format!("the probe answered `{}`", other_kind(&other)))),
            Err(e) => {
                let status = child.wait().ok();
                if let Some(h) = stderr_join.take() {
                    let _ = h.join();
                }
                let log = String::from_utf8_lossy(&inner.stderr.lock().map(|g| g.clone()).unwrap_or_default()).trim().to_string();
                return Err(map_death(e, status, log));
            }
        };
        if let Err(why) = check_probe(&probe) {
            let _ = child.wait();
            if let Some(h) = stderr_join {
                let _ = h.join();
            }
            return Err(SpawnError::ProbeMismatch(why));
        }
        let startup = started.elapsed();
        let proc = WorkerProcess { inner, child: Mutex::new(child), binary: binary.to_path_buf(), startup, probe };
        let client = proc.client();
        Ok((proc, client))
    }

    /// A fresh client handle (also the reconnect entry point after a detach).
    pub fn client(&self) -> WorkerClient {
        WorkerClient { inner: self.inner.clone() }
    }

    /// The worker's own pid (it reports the same number in its probe answer).
    pub fn pid(&self) -> u32 {
        self.inner.pid
    }

    /// The probe answer (protocol, revision, capabilities, worker pid, worker startup ms).
    pub fn probe(&self) -> &Value {
        &self.probe
    }

    /// The client-side spawn→probe latency, as recorded for the resource delta.
    pub fn startup(&self) -> Duration {
        self.startup
    }

    /// The binary this process was spawned from.
    pub fn binary(&self) -> &Path {
        &self.binary
    }

    /// Captured stderr (refusal reasons, crash logs).
    pub fn stderr_log(&self) -> String {
        self.inner.stderr.lock().map(|g| String::from_utf8_lossy(&g).into_owned()).unwrap_or_default()
    }

    /// Clean shutdown: ask, close stdin, block on `wait` (reap). Idempotent.
    pub fn shutdown(&self) {
        let _ = self.inner.round_trip(&WireRequest::Shutdown);
        self.reap();
    }

    /// Close stdin and block until the child exits (reap). Called by `Drop`.
    fn reap(&self) {
        self.inner.close_stdin();
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = child.wait();
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        // Close the stdin pipe cleanly, then block in wait(): the worker sees EOF and exits,
        // and the child is reaped here. No try_wait polling, no zombie.
        self.reap();
    }
}

impl WorkerClient {
    /// One D04 operation, synchronous.
    pub fn call(&self, op: &str, params: &Value) -> Result<Value, D04Error> {
        let request_id = format!("call-{}-{}", self.inner.pid, next_id());
        match self.raw_call(&WireRequest::Call { request_id, op: op.to_string(), params: params.clone() })? {
            WireResponse::Result { result, .. } => Ok(result),
            WireResponse::Refused { refusal, .. } => Err(D04Error::Refused(parse_refusal(&refusal))),
            WireResponse::Error { message, .. } => Err(D04Error::Transport(message)),
            WireResponse::Task { task_id, .. } => Err(D04Error::Malformed(format!("`{op}` answered with task handle {task_id}"))),
        }
    }

    /// Start a background task; returns its handle immediately.
    pub fn spawn_task(&self, op: &str, params: &Value) -> Result<String, D04Error> {
        let request_id = format!("spawn-{}-{}", self.inner.pid, next_id());
        match self.raw_call(&WireRequest::Spawn { request_id, op: op.to_string(), params: params.clone() })? {
            WireResponse::Task { task_id, .. } => Ok(task_id),
            WireResponse::Refused { refusal, .. } => Err(D04Error::Refused(parse_refusal(&refusal))),
            WireResponse::Error { message, .. } => Err(D04Error::Transport(message)),
            WireResponse::Result { .. } => Err(D04Error::Malformed(format!("`{op}` did not return a task handle"))),
        }
    }

    /// Poll a task handle, blocking up to `wait_ms` for a state change (worker-side condvar).
    pub fn task_state(&self, task_id: &str, wait_ms: Option<u64>) -> Result<TaskState, D04Error> {
        let request_id = format!("poll-{}-{}", self.inner.pid, next_id());
        match self.raw_call(&WireRequest::TaskState { request_id, task_id: task_id.to_string(), wait_ms })? {
            WireResponse::Result { result, .. } => Ok(parse_task_state(&result)),
            WireResponse::Error { message, .. } => Err(D04Error::Transport(message)),
            other => Err(D04Error::Malformed(format!("unexpected task answer: {}", other_kind(&other)))),
        }
    }

    /// Block (in bounded worker-side condvar waits, never a client sleep loop) until the task
    /// reaches a terminal state or `budget` elapses.
    pub fn wait_task(&self, task_id: &str, budget: Duration) -> Result<Value, D04Error> {
        let deadline = Instant::now() + budget;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(D04Error::Transport(format!("task {task_id} did not finish within the budget")));
            }
            let wait = left.min(Duration::from_secs(5)).as_millis().max(1) as u64;
            match self.task_state(task_id, Some(wait))? {
                TaskState::Running => continue,
                TaskState::Done(v) => return Ok(v),
                TaskState::Failed { refusal } => return Err(D04Error::Refused(refusal)),
            }
        }
    }

    /// The D00-03 legacy transport bridge: an owned closure the frozen [`crate::worker::Worker`]
    /// accepts, now driving the **real** subprocess instead of a mock.
    pub fn legacy_transport(&self) -> impl FnMut(crate::worker::Request) -> Result<Value, crate::worker::Error> + 'static {
        let client = self.clone();
        move |req| client.legacy_call(&req)
    }

    fn legacy_call(&self, req: &crate::worker::Request) -> Result<Value, crate::worker::Error> {
        use crate::worker::{Error, Refusal};
        let wire = match req {
            crate::worker::Request::Probe => WireRequest::Probe,
            crate::worker::Request::SubPlan { request_id, plan } => WireRequest::SubPlan { request_id: request_id.clone(), plan: plan.clone() },
        };
        match self.raw_call(&wire) {
            // The frozen `Worker::decode_reply` expects the full envelope shape.
            Ok(WireResponse::Result { result, .. }) => Ok(serde_json::json!({"kind": "result", "result": result})),
            Ok(WireResponse::Refused { refusal, .. }) => {
                let d04 = parse_refusal(&refusal);
                // Map the typed refusal onto the frozen legacy enum; the code and reason travel
                // in the message so nothing is lost.
                Err(Error::Refused(match d04.code.as_str() {
                    "NO_AUTHORIZED_ROOTS" => Refusal::NoAuthorizedRoots,
                    "OUTSIDE_AUTHORIZED_ROOTS" => Refusal::OutsideAuthorizedRoots { path: d04.target },
                    "UNSUPPORTED_SUB_PLAN" => Refusal::UnsupportedSubPlan { op: d04.target },
                    other => Refusal::Media(format!("{other}: {}", d04.reason)),
                }))
            }
            Ok(_other) => Err(Error::UnknownResponse),
            Err(e) => Err(Error::Malformed(format!("worker transport: {e}"))),
        }
    }

    fn raw_call(&self, req: &WireRequest) -> Result<WireResponse, D04Error> {
        self.inner.round_trip(req)
    }

    /// Mark this client detached (a frontend disconnect): the handle stops answering calls,
    /// but the worker process and its tasks are untouched.
    pub fn detach(self) -> DetachedClient {
        DetachedClient { pid: self.inner.pid }
    }
}

/// Proof that a client was detached while the worker (and its tasks) kept running.
#[derive(Debug, Clone)]
pub struct DetachedClient {
    pid: u32,
}

impl DetachedClient {
    /// The worker pid that kept serving.
    pub fn worker_pid(&self) -> u32 {
        self.pid
    }
}

fn next_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    COUNTER.fetch_add(1, Ordering::SeqCst)
}

fn parse_refusal(v: &Value) -> D04Refusal {
    serde_json::from_value(v.clone()).unwrap_or_else(|_| D04Refusal::new("MALFORMED_REFUSAL", "worker", format!("the refusal does not parse: {v}")))
}

fn parse_task_state(v: &Value) -> TaskState {
    match v.get("state").and_then(Value::as_str) {
        Some("done") => TaskState::Done(v.get("result").cloned().unwrap_or(Value::Null)),
        Some("failed") => {
            // The worker carries the full refusal; the code/message pair is the readability
            // fallback for an answer from an older worker shape.
            match v.get("refusal") {
                Some(r) if r.is_object() => TaskState::Failed { refusal: parse_refusal(r) },
                _ => TaskState::Failed {
                    refusal: D04Refusal::new(
                        v.get("code").and_then(Value::as_str).unwrap_or("EXPORT_FAILED").to_string(),
                        "task",
                        v.get("message").and_then(Value::as_str).unwrap_or_default().to_string(),
                    ),
                },
            }
        }
        _ => TaskState::Running,
    }
}

fn other_kind(resp: &WireResponse) -> &'static str {
    match resp {
        WireResponse::Result { .. } => "result",
        WireResponse::Refused { .. } => "refused",
        WireResponse::Task { .. } => "task",
        WireResponse::Error { .. } => "error",
    }
}

/// Check a probe answer against the pinned identity.
fn check_probe(probe: &Value) -> Result<(), String> {
    let expected = crate::probe::expected();
    let protocol = probe.get("protocol").and_then(Value::as_u64).ok_or("the probe names no protocol")?;
    if protocol != u64::from(expected.protocol) {
        return Err(format!("protocol {protocol}, expected {}", expected.protocol));
    }
    let revision = probe.get("filmcraftRevision").and_then(Value::as_str).ok_or("the probe names no FilmCraft revision")?;
    if revision != expected.filmcraft_revision {
        return Err(format!("FilmCraft revision {revision}, pinned {}", expected.filmcraft_revision));
    }
    let caps: Vec<String> =
        probe.get("capabilities").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let missing: Vec<&str> = expected.capabilities.iter().copied().filter(|c| !caps.iter().any(|have| have == c)).collect();
    if !missing.is_empty() {
        return Err(format!("the worker is missing capabilities: {}", missing.join(", ")));
    }
    Ok(())
}

fn map_death(e: D04Error, status: Option<std::process::ExitStatus>, log: String) -> SpawnError {
    if status.is_some_and(|s| s.code() == Some(i32::from(crate::worker_main::REFUSAL_EXIT_CODE))) {
        // The worker refused its start: its stderr carries the typed refusal.
        let first = log.lines().next().unwrap_or_default();
        if let Ok(r) = serde_json::from_str::<D04Refusal>(first) {
            return SpawnError::Refused(r);
        }
        return SpawnError::Refused(D04Refusal::new("REFUSED", "worker", if log.is_empty() { e.to_string() } else { log }));
    }
    if !log.is_empty() {
        return SpawnError::WorkerGone(log);
    }
    SpawnError::WorkerGone(e.to_string())
}
