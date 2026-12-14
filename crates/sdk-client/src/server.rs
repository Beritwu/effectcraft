//! [`SdkWireServer`]: the loopback server side of the external SDK (D03-01). It binds
//! `127.0.0.1:0`, hands out a session-scoped token and serves typed requests by dispatching them
//! **directly through [`effectcraft_engine::Session::sdk`]** — the one execution path
//! (docs/native-sdk.zh-CN.md §1). No legacy command is ever serialized or dispatched, so the
//! session's journal stays empty for the whole path.
//!
//! # Threading
//!
//! The server owns its [`Session`] behind one mutex; an accept thread spawns one short-lived
//! connection thread per client, and each connection locks the session per request (requests from
//! different connections interleave; one connection's requests are served in order).
//! [`SdkWireServer::shutdown`] (also run by `Drop`) stops accepting and joins the accept thread;
//! idle connection threads end when their client goes away.
//!
//! # Budgets, cancellation and what is checked where (§1)
//!
//! [`WireBudgets`] limits operations, time, memory and return size. The operation count, the
//! per-request wall time and the cancelled-request store are checked **before the session is
//! touched**, so a refused request publishes nothing. The response byte budget is checked on the
//! serialized reply: a read over budget becomes a typed [`ErrorCode::BudgetExceeded`] refusal; an
//! edit reply over budget is reported honestly (`nothing_published: false` — the commit happened
//! and nothing can un-publish it; in practice receipts and previews are a few hundred bytes).
//! Cancellation refuses the named request (or the next one on its connection) before dispatch; it
//! never interrupts a transaction the engine already started (it publishes atomically or not at
//! all).
//!
//! Memory bounds: the request/response frame limits cap the buffers both sides allocate, the
//! cancelled-request store is bounded (oldest ids evicted first), and the engine bounds its own
//! prepared-plan store ([`effectcraft_engine::sdk::MAX_PREPARED_PLANS`]).

use std::io::{self, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use effectcraft_contracts::error::{ErrorCode, SdkError};
use effectcraft_contracts::ids::{CompId, Revision};
use effectcraft_contracts::ops::{EditPlan, Operation, Target};
use effectcraft_contracts::receipt::EditReceipt;
use effectcraft_contracts::refs::{FrameRef, PlanRef};
use effectcraft_contracts::time::CompFrame;
use effectcraft_engine::Session;
use effectcraft_engine::project::{ItemId, Project};
use effectcraft_engine::sdk::ExportRequest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::wire::{ClientMsg, ServerMsg, WIRE_PROTOCOL, base64_encode, read_frame, write_frame};

/// The server's per-request budgets: operations, time, memory and return size are limited
/// (docs/native-sdk.zh-CN.md §1), and cancellation is supported.
#[derive(Clone, Debug)]
pub struct WireBudgets {
    /// Most operations one plan may carry. The engine's own cap is 4096; a server may set a lower
    /// one. Checked before dispatch: an over-budget plan publishes nothing.
    pub max_operations: usize,
    /// Per-request wall budget in milliseconds, checked before dispatch, between batch-read items
    /// and before rendering; `None` is unlimited. A request past it is refused with
    /// [`ErrorCode::BudgetExceeded`] before anything is published.
    pub max_duration_ms: Option<u64>,
    /// Largest request frame accepted (bytes). A larger prefix is refused before its body is read.
    pub max_payload_bytes: u64,
    /// Largest serialized reply sent (bytes); a larger read result is replaced by a typed
    /// [`ErrorCode::BudgetExceeded`] refusal.
    pub max_response_bytes: u64,
    /// Most cancelled request ids remembered (the oldest are evicted first): the bound on the
    /// memory cancellation can occupy.
    pub max_cancelled: usize,
}

impl Default for WireBudgets {
    fn default() -> Self {
        Self {
            max_operations: effectcraft_engine::plan::MAX_OPERATIONS,
            max_duration_ms: None,
            max_payload_bytes: 16 * 1024 * 1024,
            max_response_bytes: 64 * 1024 * 1024,
            max_cancelled: 256,
        }
    }
}

/// One rendered frame: its [`FrameRef`] and its raw RGBA8 pixels (straight alpha), base64.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RenderedFrame {
    /// The frame's identity: session, generation, revision, time, size, format and stride.
    pub frame: FrameRef,
    /// `width × height × 4` bytes of RGBA8 (`frame.stride` is the row width), base64.
    pub pixels_base64: String,
}

/// One frame region's bytes (D03-03): the caller opts into a cropped ROI instead of the full
/// picture — the default edit/preview replies never ship full RGBA frames.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameRegion {
    /// The frame's identity.
    pub frame: FrameRef,
    /// The cropped ROI's RGBA8 bytes (`width × height × 4`, `stride` the row width), base64.
    pub pixels_base64: String,
    /// The cropped picture's size in pixels.
    pub width: u32,
    pub height: u32,
    /// The cropped picture's row stride in bytes.
    pub stride: u64,
    /// The ROI `[x, y, w, h]` in delivered-picture coordinates; `None`: the whole frame.
    pub region: Option<[u32; 4]>,
    /// How long the fetch took, in microseconds.
    pub latency_us: u64,
    /// Bytes the answer carries (the JSON report included).
    pub transferred_bytes: u64,
}

/// The compact diff report between two frames of one comp (D03-03): never the full pictures.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameDiffReport {
    /// Pixels whose any channel differs.
    pub changed_pixels: u64,
    /// The largest single-channel delta.
    pub max_channel_delta: u8,
    /// The bounding box `[x, y, w, h]` of the changed pixels; `None`: the pictures are identical.
    pub dirty_bbox: Option<[u32; 4]>,
    /// The two frames compared.
    pub affected_frames: [i64; 2],
    /// The compared picture's size and row stride.
    pub width: u32,
    pub height: u32,
    pub stride: u64,
    /// How long the diff took, in microseconds.
    pub latency_us: u64,
    /// Bytes the answer carries.
    pub transferred_bytes: u64,
    /// The diff image (changed pixels opaque magenta, unchanged transparent), base64; `None`
    /// unless asked for.
    pub diff_image_base64: Option<String>,
    /// The two frames' identities.
    pub frame_a: FrameRef,
    pub frame_b: FrameRef,
}

/// The engine layer cache's report (D03-03): the SDK server's frame reuse is the session's
/// content-keyed [`effectcraft_engine::render::LayerCache`] — unchanged layers are never
/// re-rendered and a cached layer is never stale; `cache_purge` clears it and verifies the
/// release. (The viewer adds the revision/dirty-span frame cache on top of this one.)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerCacheStats {
    pub entries: usize,
    pub bytes: usize,
    pub hits: u64,
    pub misses: u64,
}

/// What [`cache_purge`](the `cache_purge` wire method) released, verified.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachePurgeReport {
    /// Whether the cache was cleared.
    pub cleared: bool,
    /// The stats before the clear.
    pub before: LayerCacheStats,
    /// The stats after the clear.
    pub after: LayerCacheStats,
    /// Whether the release is verified: no entry and no byte remains.
    pub released: bool,
}

/// What a server has served so far (read with [`SdkWireServer::stats`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ServerStats {
    /// Handshakes completed on this server.
    pub connections: u64,
    /// Typed calls answered (the handshake is not a call).
    pub calls: u64,
    /// Calls answered with a typed refusal; none of them published anything.
    pub refused: u64,
}

/// The server's shared state: the session, the benchmark baseline, the budgets, the
/// cancelled-request store, the stats and the shutdown flag.
struct State {
    session: Mutex<Session>,
    /// The project `reset` restores (the benchmark/test affordance); `None`: no reset.
    baseline: Option<Project>,
    budgets: WireBudgets,
    /// Cancelled request ids, oldest first, bounded by [`WireBudgets::max_cancelled`].
    cancelled: Mutex<Vec<String>>,
    stats: Mutex<ServerStats>,
    shutdown: AtomicBool,
    /// FrameRef id counter.
    next_frame: AtomicU64,
}

/// The loopback wire server over one [`Session`] (D03-01). Build it with [`SdkWireServer::bind`],
/// connect [`ExternalSdkClient`](crate::client::ExternalSdkClient)s to [`SdkWireServer::addr`] with
/// [`SdkWireServer::token`], and shut it down (or drop it) when done.
pub struct SdkWireServer {
    addr: SocketAddr,
    token: String,
    state: Arc<State>,
    accept: Option<std::thread::JoinHandle<()>>,
}

impl SdkWireServer {
    /// Bind `127.0.0.1:0` and start serving `session` on a background thread. The session is moved
    /// into the server; the returned token is what a client must present.
    pub fn bind(session: Session, budgets: WireBudgets) -> io::Result<Self> {
        Self::bind_with_baseline(session, None, budgets)
    }

    /// [`SdkWireServer::bind`] with a baseline project that `reset` restores (the benchmark
    /// harness resets the snapshot between samples; a server without a baseline refuses `reset`).
    pub fn bind_with_baseline(session: Session, baseline: Option<Project>, budgets: WireBudgets) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let token = session_token();
        let state = Arc::new(State {
            session: Mutex::new(session),
            baseline,
            budgets,
            cancelled: Mutex::new(Vec::new()),
            stats: Mutex::new(ServerStats::default()),
            shutdown: AtomicBool::new(false),
            next_frame: AtomicU64::new(1),
        });
        let thread_state = Arc::clone(&state);
        let thread_token = token.clone();
        let accept = std::thread::Builder::new()
            .name("sdk-wire-accept".into())
            .spawn(move || accept_loop(listener, thread_state, thread_token))
            .map_err(|e| io::Error::other(format!("the sdk wire server thread could not start: {e}")))?;
        Ok(Self { addr, token, state, accept: Some(accept) })
    }

    /// The loopback address clients connect to.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The session-scoped token a client must present in its handshake.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// What the server has served so far.
    pub fn stats(&self) -> ServerStats {
        *lock(&self.state.stats)
    }

    /// The session's journal length: the zero-legacy-dispatch proof (the typed SDK never
    /// dispatches a command, so it stays whatever it was before the server started).
    pub fn journal_len(&self) -> usize {
        lock(&self.state.session).journal.len()
    }

    /// The session's current revision.
    pub fn revision(&self) -> u64 {
        lock(&self.state.session).revision
    }

    /// The undo stack depth.
    pub fn history_depth(&self) -> usize {
        lock(&self.state.session).history.undo.len()
    }

    /// How many committed receipts the session holds.
    pub fn receipt_count(&self) -> usize {
        lock(&self.state.session).sdk_receipts.len()
    }

    /// Stop accepting, join the accept thread and let idle connection threads end with their
    /// clients. Run by [`Drop`] too.
    pub fn shutdown(&mut self) {
        self.state.shutdown.store(true, Ordering::SeqCst);
        // One connection unblocks the accept loop; it fails the handshake and closes.
        if let Ok(stream) = TcpStream::connect(self.addr) {
            drop(stream);
        }
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

impl Drop for SdkWireServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The accept loop: one short-lived thread per connection.
fn accept_loop(listener: TcpListener, state: Arc<State>, token: String) {
    for stream in listener.incoming() {
        if state.shutdown.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else { continue };
        let conn_state = Arc::clone(&state);
        let conn_token = token.clone();
        let _ = std::thread::Builder::new().name("sdk-wire-conn".into()).spawn(move || {
            // A transport problem ends this connection; the session is untouched by it.
            let _ = serve_connection(stream, conn_state, conn_token);
        });
    }
}

/// Serve one connection: the handshake, then as many calls as the caller needs on it.
fn serve_connection(mut stream: TcpStream, state: Arc<State>, token: String) -> io::Result<()> {
    stream.set_nodelay(true).ok();
    if !handshake(&mut stream, &state, &token)? {
        return Ok(());
    }
    let mut cancel_next = false;
    while !state.shutdown.load(Ordering::SeqCst) {
        let started = Instant::now();
        let Some(frame) = read_frame(&mut stream, state.budgets.max_payload_bytes)? else { break };
        let Ok(ClientMsg::Call { id, method, params }) = serde_json::from_slice::<ClientMsg>(&frame) else {
            // A second `hello` or a malformed message: a protocol violation ends the connection.
            return Ok(());
        };
        {
            let mut s = lock(&state.stats);
            s.calls += 1;
        }
        if method == "cancel" {
            // Cancellation never touches the session: it arms the refusal of a future request.
            match params.get("request_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                Some(request_id) => record_cancelled(&state, request_id),
                None => cancel_next = true,
            }
            let session = lock(&state.session);
            let reply = ServerMsg::Reply { id, ok: Some(json!({})), err: None, epoch: session.project_epoch.0, revision: session.revision };
            write_frame(&mut stream, &serde_json::to_vec(&reply)?)?;
            continue;
        }
        // Cancellation and the budgets are checked before the session is touched: a refused
        // request publishes nothing.
        let reads_only =
            matches!(method.as_str(), "capabilities" | "snapshot_properties" | "render_frame" | "fetch_frame_region" | "fetch_frame_diff" | "cache_stats");
        let (ok, err, epoch, revision) = match pre_dispatch(&state, &method, &params, started, &mut cancel_next) {
            Some((error, epoch, revision)) => (None, Some(error), epoch, revision),
            None => dispatch_call(&state, &method, &params, started),
        };
        if err.is_some() {
            let mut s = lock(&state.stats);
            s.refused += 1;
        }
        let payload = bounded_reply(&state, &ServerMsg::Reply { id, ok, err, epoch, revision }, reads_only)?;
        write_frame(&mut stream, &payload)?;
    }
    Ok(())
}

/// The handshake: the first message must be a `hello` proving the token. `false` when the
/// connection ends without serving (a clean EOF, or a refusal that was answered).
fn handshake(stream: &mut TcpStream, state: &State, token: &str) -> io::Result<bool> {
    let Some(frame) = read_frame(stream, state.budgets.max_payload_bytes)? else { return Ok(false) };
    let Ok(ClientMsg::Hello { token: got, protocol }) = serde_json::from_slice::<ClientMsg>(&frame) else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "the first message on a connection must be `hello`"));
    };
    let shutting_down = state.shutdown.load(Ordering::SeqCst);
    if protocol != WIRE_PROTOCOL || got != token || shutting_down {
        let error = if protocol != WIRE_PROTOCOL {
            format!("the client speaks protocol {protocol}; this server speaks {WIRE_PROTOCOL}")
        } else if shutting_down {
            "this server is shutting down".to_string()
        } else {
            "the token does not name this session".to_string()
        };
        write_frame(stream, &serde_json::to_vec(&ServerMsg::Hello { ok: false, session: String::new(), epoch: 0, revision: 0, error: Some(error) })?)?;
        return Ok(false);
    }
    let session = lock(&state.session);
    let hello = ServerMsg::Hello { ok: true, session: session.session_id.0.clone(), epoch: session.project_epoch.0, revision: session.revision, error: None };
    drop(session);
    write_frame(stream, &serde_json::to_vec(&hello)?)?;
    let mut s = lock(&state.stats);
    s.connections += 1;
    Ok(true)
}

/// The checks that run before the session is touched: cancellation, then the wall and operation
/// budgets. `Some((error, revision))` is a typed refusal (nothing published); `None` serves the
/// call.
fn pre_dispatch(state: &State, method: &str, params: &Value, started: Instant, cancel_next: &mut bool) -> Option<(SdkError, u64, u64)> {
    let session = lock(&state.session);
    let (epoch, revision) = (session.project_epoch.0, session.revision);
    if *cancel_next {
        *cancel_next = false;
        return Some((SdkError::new(ErrorCode::Cancelled, "this connection's request was cancelled; nothing was dispatched"), epoch, revision));
    }
    if let Some(request_id) = plan_request_id(method, params)
        && take_cancelled(state, request_id)
    {
        return Some((
            SdkError::new(ErrorCode::Cancelled, format!("request `{request_id}` was cancelled before it was dispatched; nothing was published")),
            epoch,
            revision,
        ));
    }
    if let Some(ms) = state.budgets.max_duration_ms
        && started.elapsed() > Duration::from_millis(ms)
    {
        return Some((
            SdkError::new(ErrorCode::BudgetExceeded, format!("the request is past its {ms} ms budget before it was dispatched; nothing was published")),
            epoch,
            revision,
        ));
    }
    if matches!(method, "preview" | "apply_plan") {
        let count = params.get("plan").and_then(|p| p.get("operations")).and_then(Value::as_array).map_or(0, |ops| ops.len());
        if count > state.budgets.max_operations {
            return Some((
                SdkError::new(
                    ErrorCode::BudgetExceeded,
                    format!("the plan carries {count} operations; the server's limit is {}", state.budgets.max_operations),
                ),
                epoch,
                revision,
            ));
        }
    }
    None
}

/// Dispatch one call through the typed SDK: `(result, refusal, epoch, revision after the call)`.
fn dispatch_call(state: &State, method: &str, params: &Value, started: Instant) -> (Option<Value>, Option<SdkError>, u64, u64) {
    let mut session = lock(&state.session);
    let outcome = dispatch(&mut session, state, method, params, started);
    let (epoch, revision) = (session.project_epoch.0, session.revision);
    match outcome {
        Ok(value) => (Some(value), None, epoch, revision),
        Err(error) => (None, Some(error), epoch, revision),
    }
}

/// The reply frame within [`WireBudgets::max_response_bytes`]: a read over budget becomes a typed
/// refusal (a read publishes nothing whatever happens); a mutating reply over budget says honestly
/// that the operation completed (`nothing_published: false`) — in practice receipts and previews
/// are a few hundred bytes and this never triggers.
fn bounded_reply(state: &State, msg: &ServerMsg, reads_only: bool) -> io::Result<Vec<u8>> {
    let payload = serde_json::to_vec(msg)?;
    if u64::try_from(payload.len()).is_ok_and(|len| len <= state.budgets.max_response_bytes) {
        return Ok(payload);
    }
    let ServerMsg::Reply { id, ok, err, epoch, revision } = msg else { return Ok(payload) };
    let mut error = SdkError::new(
        ErrorCode::BudgetExceeded,
        format!("the reply exceeds the server's {}-byte response budget; it was not sent", state.budgets.max_response_bytes),
    );
    if ok.is_some() && err.is_none() && !reads_only {
        error.nothing_published = false;
        error.message = format!("{}; the operation completed and its result was dropped — re-read the session", error.message);
    }
    Ok(serde_json::to_vec(&ServerMsg::Reply { id: *id, ok: None, err: Some(error), epoch: *epoch, revision: *revision })?)
}

/// The wire methods: every one dispatches through [`Session::sdk`] (or the session's own typed
/// surface), and none of them dispatches a legacy command.
fn dispatch(session: &mut Session, state: &State, method: &str, params: &Value, started: Instant) -> Result<Value, SdkError> {
    match method {
        "capabilities" => {
            let table = session.sdk().capabilities();
            to_value(&table)
        }
        "snapshot_properties" => batch_snapshot(session, params, state.budgets.max_duration_ms, started),
        "preview" => {
            let plan = plan_of(params)?;
            let preview = session.sdk().preview(&plan)?;
            to_value(&preview)
        }
        "commit_preview" => {
            let plan_ref = plan_ref_of(params)?;
            let receipt = session.sdk().commit_preview(&plan_ref)?;
            to_value(&receipt)
        }
        "apply_plan" => {
            let plan = plan_of(params)?;
            let receipt = apply_plan(session, &plan)?;
            to_value(&receipt)
        }
        "render_frame" => render_frame(session, state, params, state.budgets.max_duration_ms, started),
        "save_project" => {
            let path = params.get("path").and_then(Value::as_str).map(str::to_string);
            let report = session.sdk().save(path.as_deref())?;
            to_value(&report)
        }
        "reopen_project" => {
            let path = params
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "`params` must carry a `path` (the project file to reopen)"))?;
            let report = session.sdk().reopen(path)?;
            to_value(&report)
        }
        "export_project" => {
            let request: ExportRequest = serde_json::from_value(
                params.get("request").cloned().ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "`params` must carry a `request` (an `ExportRequest`)"))?,
            )
            .map_err(|e| SdkError::new(ErrorCode::InvalidValue, format!("`request` is not a valid ExportRequest: {e}")))?;
            let report = session.sdk().export(&request)?;
            to_value(&report)
        }
        "fetch_frame_region" => fetch_frame_region(session, state, params, state.budgets.max_duration_ms, started),
        "fetch_frame_diff" => fetch_frame_diff(session, state, params, started),
        "cache_stats" => to_value(&layer_cache_stats(session)),
        "cache_purge" => {
            let before = layer_cache_stats(session);
            session.layer_cache.clear();
            let after = layer_cache_stats(session);
            // The release is verified: no entry and no byte remains.
            let released = after.entries == 0 && after.bytes == 0;
            to_value(&CachePurgeReport { cleared: true, before, after, released })
        }
        "undo" => {
            let revision = session.sdk().undo()?;
            Ok(json!({"revision": revision}))
        }
        "redo" => {
            let revision = session.sdk().redo()?;
            Ok(json!({"revision": revision}))
        }
        "reset" => {
            let Some(baseline) = state.baseline.clone() else {
                return Err(SdkError::new(
                    ErrorCode::InvalidValue,
                    "this server was bound without a baseline project: `reset` restores the benchmark/test baseline (a project replacement), and this server has none",
                ));
            };
            session.replace_project(baseline, None);
            Ok(json!({"revision": session.revision}))
        }
        other => Err(SdkError::new(
            ErrorCode::InvalidValue,
            format!(
                "unknown wire method `{other}` (capabilities | snapshot_properties | preview | commit_preview | apply_plan | render_frame | fetch_frame_region | fetch_frame_diff | cache_stats | cache_purge | save_project | reopen_project | export_project | undo | redo | cancel | reset)"
            ),
        )),
    }
}

/// The engine layer cache's report (D03-03): the SDK server's frame reuse.
fn layer_cache_stats(session: &Session) -> LayerCacheStats {
    let s = session.layer_cache.stats();
    LayerCacheStats { entries: s.entries, bytes: s.bytes, hits: s.hits, misses: s.misses }
}

/// Render one comp frame and bind it to a fresh [`FrameRef`] — the shared render path of
/// `render_frame` and `fetch_frame_region`.
fn render_with_ref(session: &mut Session, state: &State, comp: u64, frame: i64, max_side: u32, transparent: bool) -> Result<(FrameRef, Vec<u8>), SdkError> {
    let comp_id = ItemId(comp);
    let comp_item = session.project.comp(comp_id).ok_or_else(|| {
        SdkError::new(ErrorCode::UnknownTarget, format!("no composition {comp} in this project")).at_revision(Revision::new(session.revision))
    })?;
    let tick = comp_item.frame_rate.tick_of(frame);
    let (w, h, rgba) =
        session.render_rgba8_alpha(comp_id, tick, max_side, transparent).map_err(|e| SdkError::new(ErrorCode::Internal, format!("the render failed: {e}")))?;
    let frame_ref = FrameRef {
        id: format!("frame-{}", state.next_frame.fetch_add(1, Ordering::SeqCst)),
        session: session.session_id.clone(),
        epoch: session.project_epoch,
        revision: Revision::new(session.revision),
        comp: CompId::new(comp_id.0),
        requested_frame: CompFrame::new(frame),
        frame: CompFrame::new(frame),
        tick: tick.0,
        fps_num: comp_item.frame_rate.num,
        fps_den: comp_item.frame_rate.den,
        width: w,
        height: h,
        display_width: w,
        display_height: h,
        proxy_scale: 1.0,
        pixel_format: "rgba8-srgb".to_string(),
        stride: u64::from(w) * 4,
        color_space: "srgb".to_string(),
        alpha: "straight".to_string(),
        render_fingerprint: format!("cpu-rgba8/comp-{}/frame-{frame}/max-side-{max_side}", comp_id.0),
    };
    Ok((frame_ref, rgba))
}

/// The ROI `[x, y, w, h]` param of a region/diff request, in delivered-picture coordinates.
fn region_of(params: &Value) -> Result<Option<[u32; 4]>, SdkError> {
    match params.get("region") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let a = v
                .as_array()
                .filter(|a| a.len() == 4)
                .ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "`region` must be [x, y, w, h] in delivered pixels"))?;
            let mut out = [0u32; 4];
            for (slot, x) in out.iter_mut().zip(a) {
                *slot = x
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "`region` entries must be non-negative pixel counts"))?;
            }
            if out[2] == 0 || out[3] == 0 {
                return Err(SdkError::new(ErrorCode::InvalidValue, "`region` must have a non-zero width and height"));
            }
            Ok(Some(out))
        }
    }
}

/// Crop delivered-picture pixels to an ROI (clamped into the picture; packed RGBA8).
fn crop_rgba(rgba: &[u8], width: u32, height: u32, region: Option<[u32; 4]>) -> (Vec<u8>, u32, u32, u64) {
    let Some([rx, ry, rw, rh]) = region else {
        return (rgba.to_vec(), width, height, u64::from(width) * 4);
    };
    let x = rx.min(width);
    let y = ry.min(height);
    let w = rw.min(width - x);
    let h = rh.min(height - y);
    let stride = u64::from(w) * 4;
    let mut out = vec![0u8; w as usize * h as usize * 4];
    for row in 0..h {
        let src = (y + row) as usize * width as usize * 4 + x as usize * 4;
        let dst = row as usize * stride as usize;
        let len = w as usize * 4;
        out[dst..dst + len].copy_from_slice(&rgba[src..src + len]);
    }
    (out, w, h, stride)
}

/// The pixel diff of two same-sized pictures over an ROI: the changed-pixel count, the largest
/// single-channel delta, the dirty bounding box and the diff image (changed pixels opaque
/// magenta, unchanged transparent).
fn diff_rgba(a: &[u8], b: &[u8], width: u32, height: u32, region: Option<[u32; 4]>) -> (u64, u8, Option<[u32; 4]>, Vec<u8>, u32, u32) {
    let (x0, y0, w, h) = match region {
        None => (0u32, 0u32, width, height),
        Some([rx, ry, rw, rh]) => {
            let x = rx.min(width);
            let y = ry.min(height);
            (x, y, rw.min(width - x), rh.min(height - y))
        }
    };
    let mut changed_pixels = 0u64;
    let mut max_delta = 0u8;
    let mut bbox: Option<[u32; 4]> = None;
    let mut image = vec![0u8; w as usize * h as usize * 4];
    for row in 0..h {
        for col in 0..w {
            let px = x0 + col;
            let py = y0 + row;
            let at = py as usize * width as usize + px as usize * 4;
            let mut delta = 0u8;
            for c in 0..4 {
                delta = delta.max(a[at + c].abs_diff(b[at + c]));
            }
            let img_at = (row as usize * w as usize + col as usize) * 4;
            if delta != 0 {
                changed_pixels += 1;
                max_delta = max_delta.max(delta);
                image[img_at..img_at + 4].copy_from_slice(&[255, 0, 255, 255]);
                bbox = Some(match bbox {
                    None => [px, py, 1, 1],
                    Some([bx, by, bw, bh]) => {
                        let x1 = bx.min(px);
                        let y1 = by.min(py);
                        let x2 = (bx + bw - 1).max(px);
                        let y2 = (by + bh - 1).max(py);
                        [x1, y1, x2 - x1 + 1, y2 - y1 + 1]
                    }
                });
            }
        }
    }
    (changed_pixels, max_delta, bbox, image, w, h)
}

/// `fetch_frame_region` (D03-03): one frame's cropped ROI bytes — the caller opts into the region
/// instead of the full picture; the report carries the latency and the transferred bytes.
fn fetch_frame_region(session: &mut Session, state: &State, params: &Value, max_duration_ms: Option<u64>, started: Instant) -> Result<Value, SdkError> {
    let comp = params.get("comp").and_then(Value::as_u64).ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "`comp` must be a composition id"))?;
    let frame = params.get("frame").and_then(Value::as_i64).ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "`frame` must be a comp frame number"))?;
    if frame < 0 {
        return Err(SdkError::new(ErrorCode::InvalidRange, format!("comp frame {frame} is negative")));
    }
    let max_side = params.get("max_side").and_then(Value::as_u64).map_or(0, |m| u32::try_from(m).unwrap_or(u32::MAX));
    let transparent = params.get("transparent").and_then(Value::as_bool).unwrap_or(true);
    let region = region_of(params)?;
    if let Some(ms) = max_duration_ms
        && started.elapsed() > Duration::from_millis(ms)
    {
        return Err(SdkError::new(ErrorCode::BudgetExceeded, format!("the render is past its {ms} ms budget before it started")));
    }
    let (frame_ref, rgba) = render_with_ref(session, state, comp, frame, max_side, transparent)?;
    let (pixels, w, h, stride) = crop_rgba(&rgba, frame_ref.display_width, frame_ref.display_height, region);
    let mut report = FrameRegion {
        frame: frame_ref,
        pixels_base64: base64_encode(&pixels),
        width: w,
        height: h,
        stride,
        region,
        latency_us: u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
        // The serialized answer's length, measured once the pixels are in it.
        transferred_bytes: 0,
    };
    let bytes = serde_json::to_vec(&report).map_err(|e| SdkError::new(ErrorCode::Internal, format!("the report does not serialize: {e}")))?;
    report.transferred_bytes = bytes.len() as u64;
    to_value(&report)
}

/// `fetch_frame_diff` (D03-03): the compact diff report between two frames of one comp — never
/// the full pictures; `diff_image` adds the diff image (changed pixels opaque magenta).
fn fetch_frame_diff(session: &mut Session, state: &State, params: &Value, started: Instant) -> Result<Value, SdkError> {
    let comp = params.get("comp").and_then(Value::as_u64).ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "`comp` must be a composition id"))?;
    let frame_a =
        params.get("frame_a").and_then(Value::as_i64).ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "`frame_a` must be a comp frame number"))?;
    let frame_b =
        params.get("frame_b").and_then(Value::as_i64).ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "`frame_b` must be a comp frame number"))?;
    if frame_a < 0 || frame_b < 0 {
        return Err(SdkError::new(ErrorCode::InvalidRange, "comp frames must not be negative"));
    }
    let region = region_of(params)?;
    let diff_image = params.get("diff_image").and_then(Value::as_bool).unwrap_or(false);
    let (ref_a, rgba_a) = render_with_ref(session, state, comp, frame_a, 0, true)?;
    let (ref_b, rgba_b) = render_with_ref(session, state, comp, frame_b, 0, true)?;
    if (ref_a.width, ref_a.height) != (ref_b.width, ref_b.height) {
        return Err(SdkError::new(ErrorCode::InvalidValue, "the two frames differ in size; the diff needs one picture size"));
    }
    let (changed, max_delta, bbox, image, w, h) = diff_rgba(&rgba_a, &rgba_b, ref_a.width, ref_a.height, region);
    let mut report = FrameDiffReport {
        changed_pixels: changed,
        max_channel_delta: max_delta,
        dirty_bbox: bbox,
        affected_frames: [frame_a, frame_b],
        width: w,
        height: h,
        stride: u64::from(w) * 4,
        latency_us: u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
        transferred_bytes: 0,
        diff_image_base64: diff_image.then(|| base64_encode(&image)),
        frame_a: ref_a,
        frame_b: ref_b,
    };
    let bytes = serde_json::to_vec(&report).map_err(|e| SdkError::new(ErrorCode::Internal, format!("the report does not serialize: {e}")))?;
    report.transferred_bytes = bytes.len() as u64;
    to_value(&report)
}

/// One batch read in one call: every target at every frame, sampled in the engine's evaluation
/// order. The wall budget is checked between items, so an over-budget batch stops before reading
/// everything (a read publishes nothing whatever happens).
fn batch_snapshot(session: &mut Session, params: &Value, max_duration_ms: Option<u64>, started: Instant) -> Result<Value, SdkError> {
    #[derive(Deserialize)]
    struct BatchTarget {
        target: Target,
        frames: Vec<CompFrame>,
    }
    #[derive(Deserialize)]
    struct Batch {
        targets: Vec<BatchTarget>,
    }
    let batch: Batch = serde_json::from_value(params.clone())
        .map_err(|e| SdkError::new(ErrorCode::InvalidValue, format!("`params` must be {{\"targets\": [{{\"target\": …, \"frames\": […]}}]}}: {e}")))?;
    if batch.targets.is_empty() {
        return Err(SdkError::new(ErrorCode::InvalidValue, "the batch read names no targets"));
    }
    let mut snapshots = vec![];
    for entry in &batch.targets {
        if entry.frames.is_empty() {
            return Err(SdkError::new(ErrorCode::InvalidValue, format!("the target on layer {} names no frames", entry.target.layer)));
        }
        for frame in &entry.frames {
            if frame.0 < 0 {
                return Err(SdkError::new(ErrorCode::InvalidRange, format!("comp frame {} is negative", frame.0)));
            }
            if let Some(ms) = max_duration_ms
                && started.elapsed() > Duration::from_millis(ms)
            {
                return Err(SdkError::new(
                    ErrorCode::BudgetExceeded,
                    format!("the batch read is past its {ms} ms budget after {} snapshots; nothing was published", snapshots.len()),
                ));
            }
            snapshots.push(session.sdk().snapshot_property(&entry.target, *frame)?);
        }
    }
    Ok(json!({"revision": session.revision, "snapshots": snapshots}))
}

/// Render one comp frame through the session and answer it as a [`FrameRef`] plus its raw RGBA8
/// pixels. The wall budget is checked before the render (the expensive step).
fn render_frame(session: &mut Session, state: &State, params: &Value, max_duration_ms: Option<u64>, started: Instant) -> Result<Value, SdkError> {
    let comp = params.get("comp").and_then(Value::as_u64).ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "`comp` must be a composition id"))?;
    let frame = params.get("frame").and_then(Value::as_i64).ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "`frame` must be a comp frame number"))?;
    let max_side = params.get("max_side").and_then(Value::as_u64).map_or(0, |m| u32::try_from(m).unwrap_or(u32::MAX));
    if frame < 0 {
        return Err(SdkError::new(ErrorCode::InvalidRange, format!("comp frame {frame} is negative")));
    }
    if let Some(ms) = max_duration_ms
        && started.elapsed() > Duration::from_millis(ms)
    {
        return Err(SdkError::new(ErrorCode::BudgetExceeded, format!("the render is past its {ms} ms budget before it started")));
    }
    let (frame_ref, rgba) = render_with_ref(session, state, comp, frame, max_side, true)?;
    Ok(json!({"frame": frame_ref, "pixels_base64": base64_encode(&rgba)}))
}

/// One plan as one native transaction through the typed SDK's edit builder: the request id, the
/// baseline and every operation cross over unchanged, so the commit keeps the engine's dedup,
/// baseline and single-transaction semantics (one history step, one revision, one receipt).
fn apply_plan(session: &mut Session, plan: &EditPlan) -> Result<EditReceipt, SdkError> {
    let mut sdk = session.sdk();
    let mut builder = sdk.edit();
    if !plan.request_id.0.is_empty() {
        builder = builder.request(plan.request_id.clone());
    }
    builder = builder.baseline(plan.expected_revision).target(plan.target.clone());
    for op in &plan.operations {
        builder = match op {
            Operation::Multiply { range, channels, factor, overwrite } => builder.multiply(*range, *channels, *factor, *overwrite),
            Operation::WriteKeys { keys, overwrite } => builder.write_keys(keys.clone(), *overwrite),
        };
    }
    builder.commit()
}

/// The `plan` of a `preview`/`apply_plan` params object, as the canonical [`EditPlan`].
fn plan_of(params: &Value) -> Result<EditPlan, SdkError> {
    let value = params
        .get("plan")
        .cloned()
        .ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "`params` must carry a `plan` (an `EditPlan` as canonical contract JSON)"))?;
    serde_json::from_value(value).map_err(|e| SdkError::new(ErrorCode::InvalidValue, format!("`plan` is not a valid EditPlan: {e}")))
}

/// The `planRef` of a `commit_preview` params object, as the canonical [`PlanRef`].
fn plan_ref_of(params: &Value) -> Result<PlanRef, SdkError> {
    let value = params
        .get("planRef")
        .cloned()
        .ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "`params` must carry a `planRef` (a `PlanRef` as canonical contract JSON)"))?;
    serde_json::from_value(value).map_err(|e| SdkError::new(ErrorCode::InvalidValue, format!("`planRef` is not a valid PlanRef: {e}")))
}

/// The request id a plan-carrying method names, when it names one.
fn plan_request_id<'a>(method: &str, params: &'a Value) -> Option<&'a str> {
    if !matches!(method, "preview" | "apply_plan") {
        return None;
    }
    params.get("plan").and_then(|p| p.get("request_id")).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// Remember a cancelled request id, evicting the oldest when the store is full.
fn record_cancelled(state: &State, request_id: &str) {
    let mut cancelled = lock(&state.cancelled);
    if !cancelled.iter().any(|id| id == request_id) {
        cancelled.push(request_id.to_string());
    }
    while cancelled.len() > state.budgets.max_cancelled {
        cancelled.remove(0);
    }
}

/// Whether `request_id` was cancelled: the entry is consumed with the refusal (a resubmission is a
/// new intent, answered by the engine's own dedup).
fn take_cancelled(state: &State, request_id: &str) -> bool {
    let mut cancelled = lock(&state.cancelled);
    let at = cancelled.iter().position(|id| id == request_id);
    at.is_some_and(|at| {
        cancelled.remove(at);
        true
    })
}

fn to_value<T: Serialize>(value: &T) -> Result<Value, SdkError> {
    serde_json::to_value(value).map_err(|e| SdkError::new(ErrorCode::Internal, format!("the result does not serialize: {e}")))
}

/// The session token: 32 random bytes from the OS when available, otherwise the process id, the
/// clock and a counter hashed together. It proves the caller was handed it by this server; it is
/// not a defense against another process that can read this process's memory.
fn session_token() -> String {
    #[cfg(unix)]
    {
        if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
            let mut bytes = [0u8; 32];
            if file.read_exact(&mut bytes).is_ok() {
                return bytes.iter().map(|b| format!("{b:02x}")).collect();
            }
        }
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| u64::try_from(d.as_nanos()).unwrap_or(0)).unwrap_or(0);
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in nanos.to_le_bytes().into_iter().chain(std::process::id().to_le_bytes()).chain(count.to_le_bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}{count:016x}")
}
