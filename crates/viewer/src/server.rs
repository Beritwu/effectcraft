//! The loopback session server (D02-01, D03-02/03): a pure-Rust `std::net` TCP server bound
//! strictly to `127.0.0.1:0` that exposes the viewer's route surface over the same [`Session`] the
//! desktop app, CLI and MCP drive:
//!
//! - **browse & select** (D02): `viewer.open`, `viewer.frame`, `viewer.pick`, `selection.get`,
//!   `selection.share`, `viewer.state`.
//! - **edit** (D03-02): `edit.preview`, `edit.apply`, `edit.undo`, `edit.redo`, `project.save`,
//!   `project.reopen`, `project.export` — the shared numeric-bar orchestration ([`crate::edit`])
//!   over strictly typed requests: zero arbitrary command execution, zero legacy command dispatch,
//!   every path confined by the session's read/write roots (S05).
//! - **binary feedback** (D03-03): `viewer.frame_region` (cropped ROI bytes), `viewer.frame_diff`
//!   (a compact diff report, optionally the diff image), `viewer.cache_stats`, `viewer.cache_purge`
//!   — the incremental frame cache ([`crate::cache`]) with its dirty-span invalidation. Edit and
//!   preview replies never ship full RGBA frames: callers opt into region bytes or diff reports.
//!
//! Security (A08, docs/agent-viewer.zh-CN.md §4.1): the server listens on loopback only; **every**
//! route validates the request `Origin` against an allowlist (loopback by default, configurable)
//! and — except `viewer.open`, which issues the credential — a per-session bearer token; a request
//! naming another session or project generation is refused with a wrong-session/wrong-epoch error.
//! The surface exposes **no** script execution, arbitrary engine command strings or general
//! filesystem access: `project.save`/`project.reopen`/`project.export` name one typed operation
//! each, and every path they touch is checked against the session's confinement. Headless render
//! continues after a client disconnects (a detached render worker fills the latest-frame slot),
//! and reconnecting reads the live revision, undo history and latest frame.
//!
//! The four result slots — `edit_status`, `refresh_status`, `save_status`, `export_status` — are
//! independent ([`crate::edit::StatusBoard`]) and ride on `viewer.state`: one failing never
//! overwrites another's result (D03-02).
//!
//! Native only: `std::net` and threads do not exist on `wasm32`, so the whole module is gated. The
//! portable view model the browser page reuses lives in [`crate::geom`], [`crate::playback`],
//! [`crate::pick`], [`crate::selection`] and [`crate::edit`].

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{BufReader, BufWriter, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Instant;

use effectcraft_contracts::error::{ErrorCode, SdkError};
use effectcraft_contracts::ids::{CompId, LayerId, PropertyUid, RequestId, Revision};
use effectcraft_contracts::ops::{ChannelMask, KeyInterp, KeyWrite, Target};
use effectcraft_contracts::refs::SelectionRef;
use effectcraft_contracts::time::{CompFrame, CompFrameRange, LayerTick};
use effectcraft_engine::Session;
use effectcraft_engine::project::ItemId;
use effectcraft_keyframe::Value as KeyValue;
use effectcraft_render::{EvalCtx, RenderOpts};
use effectcraft_time::Tick;
use serde_json::{Value, json};

use crate::cache::{CacheStatsView, FrameCache, Invalidation, PurgeReport};
use crate::edit::{self, ApplyRequest, NumericEditRequest, StatusBoard, StatusSlot};
use crate::error::ServerError;
use crate::frame::{PresentedFrame, isolated_layer_alpha, render_frame};
use crate::pick::{Candidate, PickRequest, PickResult, WritableProp, pick, writable_props};
use crate::playback::PlaybackState;
use crate::selection::{SelectionStore, frame_to_wire, objects_from_candidates, selection_to_wire, wire_to_selection};

/// The largest single message the server accepts or sends (a 4K RGBA8 frame is ~33 MB; this bounds
/// a hostile length prefix without capping real frames).
const MAX_MSG: usize = 256 * 1024 * 1024;

/// The cap on live bearer tokens: every `viewer.open` adds one and earlier ones stay valid (a
/// second viewer tab or a reconnect must not invalidate an already-open tab), the **oldest**
/// evicted past this cap so a reconnect storm cannot grow the set without bound.
const MAX_TOKENS: usize = 32;

/// Lock a mutex, recovering a poisoned guard rather than panicking (a panicking sibling thread must
/// not take the whole server down; AGENTS.md: non-test code never panics).
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A `u64`/`i64` as a decimal string (the web boundary's exact-integer encoding).
fn dec(v: impl std::fmt::Display) -> String {
    v.to_string()
}

/// Whether `origin` is on the allowlist (the explicit list when set, else the loopback defaults).
/// The loopback default parses the origin's host exactly, so `http://127.0.0.1.evil.example` is
/// **not** loopback (a bare `starts_with` prefix match would let it through).
fn origin_allowed(origin: &str, config: &ServerConfig) -> bool {
    if !config.allowed_origins.is_empty() {
        return config.allowed_origins.iter().any(|o| o == origin);
    }
    let rest = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://")).unwrap_or(origin);
    let host_port = rest.trim_end_matches('/');
    // An Origin is strictly `scheme://host[:port]`: a userinfo `@` or any path means it is not a
    // well-formed loopback origin, so it is never allowed (defence against `localhost:80@evil`).
    if host_port.contains('@') || host_port.contains('/') {
        return false;
    }
    let host = origin_host(host_port);
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

/// The host of a `host:port` / `host` / `[ipv6]:port` origin authority (no scheme, no path).
fn origin_host(authority: &str) -> &str {
    if authority.starts_with('[') {
        // An IPv6 literal: the host is up to and including the closing bracket.
        return match authority.find(']') {
            Some(i) => &authority[..=i],
            None => authority,
        };
    }
    match authority.rfind(':') {
        Some(i) => &authority[..i],
        None => authority,
    }
}

/// A capability token: a fresh, unguessable-looking string for the loopback bearer credential. No
/// randomness crate is linked, so it hashes the clock, a process counter and the pid (distinct per
/// open, never reused across a rotation).
fn gen_token() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut h = DefaultHasher::new();
    nanos.hash(&mut h);
    n.hash(&mut h);
    std::process::id().hash(&mut h);
    format!("tok-{:016x}", h.finish())
}

/// The server's configuration: the origin allowlist.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerConfig {
    /// Explicitly allowed origins. Empty means the loopback defaults (`http://127.0.0.1…`,
    /// `http://localhost…`, `http://[::1]…`).
    pub allowed_origins: Vec<String>,
}

/// The shared state every connection and the render worker see: the live session, the live token
/// set, the playback controller, the latest presented frame and the shared selections.
struct ServerState {
    session: Mutex<Session>,
    /// The live bearer tokens, oldest first: `viewer.open` issues a fresh one and keeps the
    /// earlier ones valid (a reopen — a second viewer tab or a reconnect — must not log out an
    /// already-open tab), evicting the oldest past [`MAX_TOKENS`].
    tokens: Mutex<Vec<String>>,
    config: ServerConfig,
    url: String,
    playback: Mutex<PlaybackState>,
    latest: Mutex<Option<PresentedFrame>>,
    selections: Mutex<SelectionStore>,
    /// The incremental frame cache (D03-03): presented frames reused across the revision an edit
    /// bumps, invalidated by the edit's `dirty_spans`. Locked only under the session lock (the
    /// fixed session → cache order; no path takes it the other way).
    frames: FrameCache,
    /// The four independent result slots (D03-02), reported by `viewer.state`.
    status: Mutex<StatusBoard>,
}

impl ServerState {
    fn new(session: Session, config: ServerConfig, url: String) -> Self {
        ServerState {
            session: Mutex::new(session),
            tokens: Mutex::new(vec![gen_token()]),
            config,
            url,
            playback: Mutex::new(PlaybackState::default()),
            latest: Mutex::new(None),
            selections: Mutex::new(SelectionStore::new()),
            frames: FrameCache::default(),
            status: Mutex::new(StatusBoard::default()),
        }
    }

    /// Issue a fresh token and add it to the live set: earlier tokens stay valid (D02-01 audit
    /// fix: a second `viewer.open` from another tab or a reconnect never invalidates an
    /// already-open tab's token), the oldest evicted past [`MAX_TOKENS`].
    fn issue_token(&self) -> String {
        let t = gen_token();
        let mut tokens = lock(&self.tokens);
        tokens.push(t.clone());
        let excess = tokens.len().saturating_sub(MAX_TOKENS);
        if excess > 0 {
            tokens.drain(..excess);
        }
        t
    }

    fn has_token(&self, t: &str) -> bool {
        !t.is_empty() && lock(&self.tokens).iter().any(|v| v == t)
    }

    fn url(&self) -> &str {
        &self.url
    }

    /// Render `comp`'s frame and store it as the latest presented frame (the sync and the detached
    /// background path both go through here, so a render that outlives its request still fills the
    /// slot a reconnect reads — A08). The incremental frame cache (D03-03) answers a frame nothing
    /// dirty reached without a re-render: the write revision and the frame reuse are separate
    /// decisions, and the edit routes invalidate exactly the frames a commit reached.
    fn render_and_store(&self, comp: Option<CompId>, frame: CompFrame, proxy: f64) -> Result<PresentedFrame, ServerError> {
        let g = lock(&self.session);
        let comp_id = comp.unwrap_or_else(|| g.active_comp_id().map_or_else(CompId::default, |i| CompId::new(i.0)));
        if let Some(pf) = self.frames.get(comp_id.0, frame.0, proxy) {
            drop(g);
            *lock(&self.latest) = Some(pf.clone());
            return Ok(pf);
        }
        let pf = render_frame(&g, comp_id, frame, proxy).map_err(|e| ServerError::Engine(e.to_string()))?;
        self.frames.insert(&pf);
        drop(g);
        *lock(&self.latest) = Some(pf.clone());
        Ok(pf)
    }
}

/// Detach a render worker: it renders into the latest-frame slot without touching any connection,
/// so the picture keeps coming up after the page closes (A08); its outcome lands in the
/// `refresh_status` slot like any other refresh.
fn spawn_render(state: Arc<ServerState>, comp: Option<CompId>, frame: CompFrame, proxy: f64) -> std::io::Result<()> {
    thread::Builder::new()
        .name("viewer-render".to_string())
        .spawn(move || {
            let outcome = state.render_and_store(comp, frame, proxy);
            let mut status = lock(&state.status);
            match outcome {
                Ok(pf) => {
                    status.refresh_status =
                        StatusSlot::ok(format!("frame {} is the latest presented frame", pf.frame_ref.frame.0), Some(pf.frame_ref.revision.0))
                }
                Err(e) => status.refresh_status = StatusSlot::failed(e.to_string()),
            }
        })
        .map(|_| ())
}

/// A bound, running viewer server: the accept loop and one thread per connection run in the
/// background; dropping the server shuts it down.
pub struct ViewerServer {
    addr: SocketAddr,
    url: String,
    state: Arc<ServerState>,
    shutdown: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl ViewerServer {
    /// Bind `127.0.0.1:0` (loopback only), wire `session` and start serving in the background.
    pub fn start(session: Session, config: ServerConfig) -> std::io::Result<ViewerServer> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let url = format!("http://{addr}");
        let state = Arc::new(ServerState::new(session, config, url.clone()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let sh = Arc::clone(&shutdown);
        let st = Arc::clone(&state);
        let handle = thread::spawn(move || accept_loop(listener, st, sh));
        Ok(ViewerServer { addr, url, state, shutdown, handle: Some(handle) })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }
    pub fn local_url(&self) -> &str {
        &self.url
    }

    /// Stop serving: unblock the accept loop (a self-connect wakes it) and let it exit.
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
    }

    // --- read-only inspection (tests assert through the TCP surface; these never mutate) -------

    pub fn revision(&self) -> u64 {
        lock(&self.state.session).revision
    }
    pub fn history_depth(&self) -> usize {
        lock(&self.state.session).history.undo.len()
    }
    pub fn latest_frame(&self) -> Option<PresentedFrame> {
        lock(&self.state.latest).clone()
    }
    pub fn session_id(&self) -> String {
        lock(&self.state.session).session_id.0.clone()
    }
    pub fn project_epoch(&self) -> u64 {
        lock(&self.state.session).project_epoch.0
    }
}

impl Drop for ViewerServer {
    fn drop(&mut self) {
        self.shutdown();
        let _ = self.handle.take();
    }
}

fn accept_loop(listener: TcpListener, state: Arc<ServerState>, shutdown: Arc<AtomicBool>) {
    for stream in listener.incoming() {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        match stream {
            Ok(s) => {
                let st = Arc::clone(&state);
                let _ = thread::spawn(move || handle_conn(s, st));
            }
            Err(_) => {
                if shutdown.load(Ordering::Relaxed) {
                    break;
                }
            }
        }
    }
}

/// One connection: read length-prefixed JSON requests, dispatch, write the response(s). A read or
/// write failure (the client disconnected) ends the connection cleanly; any render it started
/// continues in its own worker (A08).
fn handle_conn(stream: TcpStream, state: Arc<ServerState>) {
    let Ok(peer) = stream.try_clone() else { return };
    let mut reader = BufReader::new(peer);
    let mut writer = BufWriter::new(stream);
    while let Some(msg) = read_msg(&mut reader) {
        let req = serde_json::from_slice::<Value>(&msg);
        let out = match req {
            Ok(req) => dispatch(&req, &state),
            Err(_) => Err(ServerError::MalformedRequest),
        };
        let written = match out {
            Ok(HandlerOutput::Json(v)) => write_json(&mut writer, &v),
            Ok(HandlerOutput::Frame { header, pixels }) => write_json(&mut writer, &header).and_then(|()| write_msg(&mut writer, &pixels)),
            Err(e) => write_json(&mut writer, &err_value(&e)),
        };
        if written.is_err() || writer.flush().is_err() {
            break;
        }
    }
}

/// What a route hands back: a JSON response, or a frame (a JSON header followed by the raw pixels).
enum HandlerOutput {
    Json(Value),
    Frame { header: Value, pixels: Vec<u8> },
}

/// Authenticate (origin, then token) and dispatch one request to its route. The viewer surface is
/// closed: anything outside the known routes is [`ServerError::UnknownRoute`], and no route
/// forwards an arbitrary command, script or path to the session (D02-01). The D03-02 edit routes
/// take strictly typed requests over the shared orchestration ([`crate::edit`]) — one plan in,
/// one native transaction out, every path confined — and the D03-03 routes deliver cropped region
/// bytes or compact diff reports from the incremental frame cache.
fn dispatch(req: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let route = req.get("route").and_then(Value::as_str).ok_or(ServerError::MalformedRequest)?;
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
    let origin = req.get("origin").and_then(Value::as_str).ok_or(ServerError::UnauthorizedOrigin)?;
    if !origin_allowed(origin, &state.config) {
        return Err(ServerError::UnauthorizedOrigin);
    }
    if route != "viewer.open" {
        let token = req.get("token").and_then(Value::as_str).ok_or(ServerError::UnauthorizedToken)?;
        if !state.has_token(token) {
            return Err(ServerError::UnauthorizedToken);
        }
    }
    // A request that explicitly names another session is a cross-session reference: refuse it
    // rather than serving it from the live session (A08).
    if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
        let live = lock(&state.session).session_id.0.clone();
        if sid != live {
            return Err(ServerError::WrongSession);
        }
    }
    match route {
        "viewer.open" => route_open(&params, state),
        "viewer.frame" => route_frame(&params, state),
        "viewer.pick" => route_pick(&params, state),
        "selection.get" => route_selection_get(&params, state),
        "selection.share" => route_selection_share(&params, state),
        "viewer.state" => route_state(&params, state),
        "edit.preview" => route_edit_preview(&params, state),
        "edit.apply" => route_edit_apply(&params, state),
        "edit.undo" => route_edit_undo(&params, state),
        "edit.redo" => route_edit_redo(&params, state),
        "project.save" => route_project_save(&params, state),
        "project.reopen" => route_project_reopen(&params, state),
        "project.export" => route_project_export(&params, state),
        "viewer.frame_region" => route_frame_region(&params, state),
        "viewer.frame_diff" => route_frame_diff(&params, state),
        "viewer.cache_stats" => route_cache_stats(&params, state),
        "viewer.cache_purge" => route_cache_purge(&params, state),
        _ => Err(ServerError::UnknownRoute),
    }
}

fn route_open(_params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let token = state.issue_token();
    let g = lock(&state.session);
    Ok(HandlerOutput::Json(json!({
        "url": state.url(),
        "sessionId": g.session_id.0,
        "epoch": dec(g.project_epoch.0),
        "revision": dec(g.revision),
        "token": token,
    })))
}

fn route_frame(params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let comp = comp_from_params(params);
    let frame = frame_from_params(params, state);
    let proxy = proxy_from(params);
    if params.get("background").and_then(Value::as_bool).unwrap_or(false) {
        spawn_render(Arc::clone(state), comp, frame, proxy).map_err(|e| ServerError::Engine(e.to_string()))?;
        return Ok(HandlerOutput::Json(json!({ "status": "rendering", "frame": dec(frame.0) })));
    }
    let pf = state.render_and_store(comp, frame, proxy)?;
    let header = json!({
        "header": frame_to_wire(&pf.frame_ref),
        "pixelLength": pf.rgba.len(),
        "width": pf.width,
        "height": pf.height,
        "stride": dec(pf.stride),
    });
    Ok(HandlerOutput::Frame { header, pixels: pf.rgba })
}

fn route_pick(params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let req = pick_request_from(params)?;
    let frame = frame_from_params(params, state);
    let comp = comp_from_params(params);
    let g = lock(&state.session);
    let project: &effectcraft_project::Project = &g.project;
    let pid = effectcraft_project::ItemId(comp.unwrap_or_else(|| g.active_comp_id().map_or_else(CompId::default, |i| CompId::new(i.0))).0);
    let comp_ref = project.comp(pid).ok_or(ServerError::InvalidRequest)?;
    let tick = comp_ref.frame_rate.tick_of(frame.0);
    let ectx = EvalCtx::new(project, pid, comp_ref, tick);
    // Full-resolution pixels for transparent-hole detection: picking precision is never limited by
    // the playback proxy scale.
    let img = g.render(pid, tick, RenderOpts { scale: 1.0, backend: effectcraft_engine::render::Backend::Auto, ..Default::default() });
    // The per-layer isolated alpha probe (D02-04): a mask hole or transparent pixel on a front
    // layer is an alpha hole even when an opaque layer behind fills the composited picture in.
    let probe = |lid: effectcraft_project::LayerId, cpt: [f64; 2]| isolated_layer_alpha(&g, pid, tick, lid, cpt);
    let result = pick(&ectx, &req, Some(&img), Some(&probe));
    Ok(HandlerOutput::Json(pick_result_wire(&result, comp_ref)))
}

fn route_selection_get(params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let id = params.get("id").and_then(Value::as_str).ok_or(ServerError::InvalidRequest)?;
    let sel = { lock(&state.selections).get(id).cloned() }.ok_or(ServerError::WrongSession)?;
    let g = lock(&state.session);
    SelectionStore::validate(&sel, &g).map_err(server_from_code)?;
    Ok(HandlerOutput::Json(selection_to_wire(&sel)))
}

/// Share a selection (D02-05): pick at the requested point/box and frame, bind the confirmed
/// candidates to the `[start, end)` scope and the live session/epoch/revision, store the
/// credential-free `SelectionRef` and return it on the wire. A pure read of the project plus a
/// store insert: zero undo steps.
fn route_selection_share(params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let req = pick_request_from(params)?;
    let frame = frame_from_params(params, state);
    let comp = comp_from_params(params);
    let range = range_from_params(params)?;
    let g = lock(&state.session);
    let project: &effectcraft_project::Project = &g.project;
    let pid = effectcraft_project::ItemId(comp.unwrap_or_else(|| g.active_comp_id().map_or_else(CompId::default, |i| CompId::new(i.0))).0);
    let comp_ref = project.comp(pid).ok_or(ServerError::InvalidRequest)?;
    let tick = comp_ref.frame_rate.tick_of(frame.0);
    let ectx = EvalCtx::new(project, pid, comp_ref, tick);
    let img = g.render(pid, tick, RenderOpts { scale: 1.0, backend: effectcraft_engine::render::Backend::Auto, ..Default::default() });
    // The same per-layer isolated alpha probe as `viewer.pick`: the shared candidates resolve
    // holes on front layers over opaque backgrounds identically.
    let probe = |lid: effectcraft_project::LayerId, cpt: [f64; 2]| isolated_layer_alpha(&g, pid, tick, lid, cpt);
    let result = pick(&ectx, &req, Some(&img), Some(&probe));
    let objects = objects_from_candidates(&result.candidates, req.point);
    let sel = SelectionRef {
        id: String::new(),
        session: g.session_id.clone(),
        epoch: g.project_epoch,
        revision: Revision::new(g.revision),
        comp: CompId::new(pid.0),
        frame,
        range,
        objects,
    };
    drop(g);
    let shared = lock(&state.selections).share(sel);
    Ok(HandlerOutput::Json(selection_to_wire(&shared)))
}

fn route_state(_params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let g = lock(&state.session);
    let playback = lock(&state.playback);
    let latest = lock(&state.latest);
    let status = lock(&state.status);
    let frames = state.frames.counters();
    Ok(HandlerOutput::Json(json!({
        "sessionId": g.session_id.0,
        "epoch": dec(g.project_epoch.0),
        "revision": dec(g.revision),
        "historyDepth": g.history.undo.len(),
        "isDirty": g.is_dirty(),
        "playback": serde_json::to_value(&*playback).unwrap_or(Value::Null),
        "latestFrame": latest.as_ref().map(|pf| frame_to_wire(&pf.frame_ref)),
        // The four independent result slots (D03-02): edit, refresh, save and export each show
        // their own — one failing never overwrites another's.
        "editStatus": status.edit_status.to_wire(),
        "refreshStatus": status.refresh_status.to_wire(),
        "saveStatus": status.save_status.to_wire(),
        "exportStatus": status.export_status.to_wire(),
        "cache": { "hits": frames.hits, "misses": frames.misses, "evictions": frames.evictions, "invalidations": frames.invalidations, "purges": frames.purges },
    })))
}

// --- D03-02: the shared numeric bar & agent edit routes ----------------------

/// `edit.preview`: the structured preview of one typed edit request (D03-02). The selection comes
/// from the store by `selectionId` or rides on the request as `selection`; the target, the
/// optional range override, the change, the request id and the optional expected revision are
/// strictly typed. A preview publishes nothing: the session, the history and the frame cache are
/// untouched, and the answer carries no frame pixels.
fn route_edit_preview(params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let request = edit_request_from(params, state)?;
    let extra: Vec<CompFrame> = params
        .get("extraFrames")
        .and_then(Value::as_array)
        .map(|frames| frames.iter().filter_map(|f| i64_from(f).map(CompFrame::new)).collect())
        .unwrap_or_default();
    let mut g = lock(&state.session);
    // The caller's expected revision, when it names one, must be the live one: a stale claim is
    // a typed conflict before anything is previewed.
    if let Some(want) = params.get("expectedRevision").and_then(u64_from)
        && want != g.revision
    {
        return Err(ServerError::Sdk(
            SdkError::new(
                ErrorCode::VersionConflict,
                format!("the expected revision {want} does not match the current revision {}; re-read before previewing", g.revision),
            )
            .at_revision(Revision::new(g.revision))
            .suggest("re-read"),
        ));
    }
    let preview = edit::preview_numeric(&mut g, &request, &extra).map_err(ServerError::Sdk)?;
    Ok(HandlerOutput::Json(edit::preview_to_wire(&preview)))
}

/// Build the [`NumericEditRequest`] from the route params: the selection (store or wire), the
/// target, the optional range override, the change and the request id.
fn edit_request_from(params: &Value, state: &Arc<ServerState>) -> Result<NumericEditRequest, ServerError> {
    let selection = match params.get("selectionId").and_then(Value::as_str) {
        Some(id) => lock(&state.selections).get(id).cloned().ok_or(ServerError::WrongSession)?,
        None => match params.get("selection") {
            Some(v) => wire_to_selection(v).ok_or(ServerError::InvalidRequest)?,
            None => return Err(ServerError::InvalidRequest),
        },
    };
    let t = params.get("target").ok_or(ServerError::InvalidRequest)?;
    let target = Target {
        comp: CompId::new(u64_param(t.get("comp"))?),
        layer: LayerId::new(u64_param(t.get("layer"))?),
        property: PropertyUid::new(u64_param(t.get("property"))?),
        instance: Default::default(),
    };
    let range = match params.get("range") {
        None | Some(Value::Null) => None,
        Some(r) => {
            let start = i64_from(r.get("start").ok_or(ServerError::InvalidRequest)?).ok_or(ServerError::InvalidRequest)?;
            let end = i64_from(r.get("end").ok_or(ServerError::InvalidRequest)?).ok_or(ServerError::InvalidRequest)?;
            // An empty or inverted range is refused typed, never treated as a whole clip.
            Some(
                CompFrameRange::new(start, end)
                    .ok_or_else(|| ServerError::Sdk(SdkError::new(ErrorCode::InvalidRange, format!("the range [{start}, {end}) is empty or inverted"))))?,
            )
        }
    };
    let change = change_from(params.get("change").ok_or(ServerError::InvalidRequest)?)?;
    let request_id = params.get("requestId").and_then(Value::as_str).map(RequestId::new).unwrap_or_default();
    let baseline = {
        let g = lock(&state.session);
        edit::EditBaseline::of(&g)
    };
    Ok(NumericEditRequest { selection, target, range, change, request_id, baseline })
}

/// The change of an edit request: `{"multiply": {channels, factor, overwrite?}}` or
/// `{"writeKeys": {keys, overwrite?}}`, strictly typed.
fn change_from(v: &Value) -> Result<edit::SelectionChange, ServerError> {
    if let Some(m) = v.get("multiply") {
        let channels = u64_param(m.get("channels"))?;
        if channels > 0b1111 {
            return Err(ServerError::InvalidRequest);
        }
        let factor = m.get("factor").and_then(Value::as_f64).ok_or(ServerError::InvalidRequest)?;
        let overwrite = m.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
        return Ok(edit::SelectionChange::Multiply { channels: ChannelMask(channels as u8), factor, overwrite });
    }
    if let Some(w) = v.get("writeKeys") {
        let keys = w
            .get("keys")
            .and_then(Value::as_array)
            .ok_or(ServerError::InvalidRequest)?
            .iter()
            .map(key_write_from)
            .collect::<Option<Vec<KeyWrite>>>()
            .ok_or(ServerError::InvalidRequest)?;
        let overwrite = w.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
        return Ok(edit::SelectionChange::WriteKeys { keys, overwrite });
    }
    Err(ServerError::InvalidRequest)
}

/// One key of a grouped write: `{"time": <layer tick>, "value": <contract value>, "in"?, "out"?, "label"?}`.
/// An absent (or empty) `in`/`out` means "not named" — the replaced key keeps its easing; a
/// present but unknown interpolation refuses the whole request.
fn key_write_from(v: &Value) -> Option<KeyWrite> {
    let time = LayerTick(Tick(i64_from(v.get("time")?)?));
    let value: KeyValue = serde_json::from_value(v.get("value").cloned()?).ok()?;
    let interp = |key: &str| match v.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(x) => Some(parse_interp_side(x)?),
    };
    let label = v.get("label").and_then(Value::as_u64).unwrap_or(0) as u8;
    Some(KeyWrite { time, value, in_interp: interp("in"), out_interp: interp("out"), label })
}

fn parse_interp_side(v: &Value) -> Option<KeyInterp> {
    match v.as_str()? {
        "linear" | "Linear" => Some(KeyInterp::Linear),
        "bezier" | "Bezier" => Some(KeyInterp::Bezier),
        "hold" | "Hold" => Some(KeyInterp::Hold),
        _ => None,
    }
}

/// `edit.apply`: submit one previewed plan through its single-use [`PlanRef`](effectcraft_contracts::refs::PlanRef)
/// with the caller's request id and expected revision, then align the frame cache with the
/// commit's `dirty_spans` under the same session lock (no render interleaves). `refresh: true`
/// renders the new picture right away (D03-02: "显示实际变更、版本、撤销引用和新画面"); otherwise
/// the `refresh_status` slot says `pending` — the dirty frames re-render on the next
/// `viewer.frame`. A stale or expired reference answers the typed refusal
/// (`StalePlan`/`VersionConflict`/`WrongEpoch`, `nothing_published: true`) and the edit slot
/// records the refusal; nothing is ever double-applied.
fn route_edit_apply(params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let plan_ref = params.get("planRef").and_then(edit::plan_ref_from_wire).ok_or(ServerError::InvalidRequest)?;
    let request = ApplyRequest {
        plan_ref,
        request_id: params.get("requestId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(RequestId::new),
        expected_revision: params.get("expectedRevision").and_then(u64_from).map(Revision::new),
        comp: params.get("comp").and_then(u64_from).map(CompId::new),
    };
    let refresh = params.get("refresh").and_then(Value::as_bool).unwrap_or(false);
    let frame = frame_from_params(params, state);
    let proxy = proxy_from(params);

    // The one native transaction, then the cache alignment under the same session lock: every
    // comp the cache holds is aligned with the commit (D03-03). The receipt's own spans name the
    // target comp; a nested edit reaches the outer comps that show it through the precomp walk,
    // and a comp the edit did not reach confirms zero impact — so each cached comp is measured
    // against the pre-commit snapshot itself.
    let applied = {
        let mut g = lock(&state.session);
        let old_project = g.project.clone();
        match edit::apply_numeric(&mut g, &request) {
            Ok(outcome) => {
                let new_project = g.project.clone();
                let reports: Vec<(u64, Option<Invalidation>)> = state
                    .frames
                    .cached_comps()
                    .into_iter()
                    .map(|comp| {
                        let pid = ItemId(comp);
                        let spans = effectcraft_engine::plan::commit_dirty_spans(&old_project, &new_project, pid);
                        let raw: Option<Vec<(i64, i64)>> = spans.as_ref().map(|s| s.iter().map(|(a, b)| (a.0, b.0)).collect());
                        let invalidation = new_project.comp(pid).map(|c| state.frames.invalidate(comp, c.frame_rate.frame_duration().0, raw.as_deref()));
                        (comp, invalidation)
                    })
                    .collect();
                Ok((outcome, reports))
            }
            Err(e) => Err(e),
        }
    };
    let (outcome, invalidated) = match applied {
        Ok(pair) => pair,
        Err(e) => {
            lock(&state.status).edit_status = StatusSlot::refused(&e);
            return Err(ServerError::Sdk(e));
        }
    };
    // The optional refresh render (the session lock is free here).
    let refreshed = if refresh {
        match state.render_and_store(Some(outcome.frame_summary.comp), frame, proxy) {
            Ok(pf) => Ok(Some(pf.frame_ref.frame.0)),
            Err(e) => Err(e.to_string()),
        }
    } else {
        Ok(None)
    };
    let revision = outcome.receipt.after.0;
    let summary = match outcome.receipt.status {
        effectcraft_contracts::receipt::EditStatus::Applied => format!("applied; revision {revision}"),
        effectcraft_contracts::receipt::EditStatus::NoOp => format!("no change; the project stays at revision {revision}"),
        effectcraft_contracts::receipt::EditStatus::Rejected => "rejected".to_string(),
    };
    let refreshed_frame = match &refreshed {
        Ok(Some(f)) => Some(*f),
        _ => None,
    };
    {
        // The four slots are independent: the edit result never touches the save/export slots.
        let mut status = lock(&state.status);
        status.edit_status = StatusSlot::ok(summary, Some(revision));
        status.refresh_status = match refreshed {
            Ok(Some(f)) => StatusSlot::ok(format!("frame {f} re-rendered after the edit"), Some(revision)),
            Ok(None) => StatusSlot::pending("the dirty frames re-render on the next viewer.frame", Some(revision)),
            Err(e) => StatusSlot::failed(format!("the post-edit refresh render failed ({e}); the edit is committed — request the frame again")),
        };
    }
    Ok(HandlerOutput::Json(json!({
        "outcome": edit::outcome_to_wire(&outcome),
        "invalidated": invalidated
            .iter()
            .map(|(comp, inv)| json!({ "comp": dec(*comp), "invalidation": inv.as_ref().map(invalidation_to_wire) }))
            .collect::<Vec<_>>(),
        "refreshedFrame": refreshed_frame.map(dec),
    })))
}

/// `edit.undo` / `edit.redo`: one history step through the typed SDK (the whole plan it published,
/// as one user undo). An undo or redo can reach anywhere in the project, so the frame cache and
/// the latest-frame slot go with it: the next frame re-renders.
fn route_edit_undo(_params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    history_route(state, true)
}
fn route_edit_redo(_params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    history_route(state, false)
}

fn history_route(state: &Arc<ServerState>, undo: bool) -> Result<HandlerOutput, ServerError> {
    let step = {
        let mut g = lock(&state.session);
        if undo { edit::undo_numeric(&mut g) } else { edit::redo_numeric(&mut g) }
    };
    let revision = match step {
        Ok(r) => r,
        Err(e) => {
            lock(&state.status).edit_status = StatusSlot::refused(&e);
            return Err(ServerError::Sdk(e));
        }
    };
    let purged = state.frames.purge();
    *lock(&state.latest) = None;
    let depth = lock(&state.session).history.undo.len();
    {
        let mut status = lock(&state.status);
        let what = if undo { "undone" } else { "redone" };
        status.edit_status = StatusSlot::ok(format!("{what}; revision {revision}"), Some(revision.0));
        status.refresh_status = StatusSlot::pending("the frames re-render on the next viewer.frame", Some(revision.0));
    }
    Ok(HandlerOutput::Json(json!({
        "revision": dec(revision.0),
        "historyDepth": depth,
        "purged": purge_to_wire(&purged),
    })))
}

/// `project.save`: the typed, confined save ([`crate::edit::save_project`]) — the session's write
/// roots decide, no legacy command is dispatched and no revision moves.
fn route_project_save(params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let path = params.get("path").and_then(Value::as_str).map(str::to_string);
    let report = {
        let mut g = lock(&state.session);
        edit::save_project(&mut g, path.as_deref())
    };
    match report {
        Ok(r) => {
            lock(&state.status).save_status = StatusSlot::ok(format!("saved {}", r.path), Some(r.revision.0));
            Ok(HandlerOutput::Json(edit::save_to_wire(&r)))
        }
        Err(e) => {
            lock(&state.status).save_status = StatusSlot::refused(&e);
            Err(ServerError::Sdk(e))
        }
    }
}

/// `project.reopen`: the typed, confined reopen — the replacement advances the project generation,
/// so every earlier-generation reference (selections, plan refs, receipts) is refused from now on
/// (A07); the frame cache and the latest-frame slot go with it.
fn route_project_reopen(params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let path = params.get("path").and_then(Value::as_str).ok_or(ServerError::InvalidRequest)?;
    let report = {
        let mut g = lock(&state.session);
        edit::reopen_project(&mut g, path)
    };
    match report {
        Ok(r) => {
            let purged = state.frames.purge();
            *lock(&state.latest) = None;
            {
                let mut status = lock(&state.status);
                status.edit_status = StatusSlot::ok(format!("reopened {}; the project generation is {}", r.path, r.epoch.0), Some(r.revision.0));
                status.refresh_status = StatusSlot::pending("the new project's frames render on the next viewer.frame", Some(r.revision.0));
            }
            Ok(HandlerOutput::Json(json!({
                "reopen": edit::reopen_to_wire(&r),
                "purged": purge_to_wire(&purged),
            })))
        }
        Err(e) => Err(ServerError::Sdk(e)),
    }
}

/// `project.export`: the typed, confined export through the session's own encoder — without one
/// it answers [`ErrorCode::InsufficientResources`] with the reason, never a fake success
/// (AGENTS.md Rule 15). The project's render queue is not touched and no revision moves.
fn route_project_export(params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let path = params.get("path").and_then(Value::as_str).ok_or(ServerError::InvalidRequest)?;
    let request = edit::ExportRequest {
        path: path.to_string(),
        format: params.get("format").and_then(Value::as_str).unwrap_or("uncompressed").to_string(),
        audio: params.get("audio").and_then(Value::as_bool).unwrap_or(false),
        comp: params.get("comp").and_then(u64_from).map(CompId::new),
    };
    let report = {
        let mut g = lock(&state.session);
        edit::export_project(&mut g, &request)
    };
    match report {
        Ok(r) => {
            lock(&state.status).export_status = StatusSlot::ok(format!("exported {} frames to {}", r.frames, r.path), None);
            Ok(HandlerOutput::Json(edit::export_to_wire(&r)))
        }
        Err(e) => {
            lock(&state.status).export_status = StatusSlot::refused(&e);
            Err(ServerError::Sdk(e))
        }
    }
}

// --- D03-03: on-demand binary feedback (region bytes, diff reports, cache) ----

/// `viewer.frame_region`: one frame's pixels, cropped to the requested ROI (delivered-picture
/// coordinates, `[x, y, w, h]`) — the caller opts into region bytes instead of the full frame;
/// the report carries the cache decision, the latency and the transferred bytes.
fn route_frame_region(params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let comp = comp_from_params(params);
    let frame = frame_from_params(params, state);
    let proxy = proxy_from(params);
    let region = region_from_params(params)?;
    let started = Instant::now();
    let hits_before = state.frames.counters().hits;
    let pf = state.render_and_store(comp, frame, proxy)?;
    let counters = state.frames.counters();
    let (pixels, w, h, stride) = crop_region(&pf, region);
    let header = json!({
        "header": frame_to_wire(&pf.frame_ref),
        "region": region.map(|r| json!([r[0], r[1], r[2], r[3]])),
        "pixelLength": pixels.len(),
        "width": w,
        "height": h,
        "stride": dec(stride),
        "cached": counters.hits > hits_before,
        "latencyUs": started.elapsed().as_micros(),
        "transferredBytes": pixels.len(),
        "cacheHits": counters.hits,
        "cacheMisses": counters.misses,
    });
    Ok(HandlerOutput::Frame { header, pixels })
}

/// `viewer.frame_diff`: the compact diff report between two frames of one comp (same proxy):
/// `changedPixels`, `maxChannelDelta`, `dirtyBbox`, the affected frames, the cache decisions, the
/// latency and the transferred bytes — never the full pictures. `diffImage: true` additionally
/// delivers the diff image (changed pixels opaque magenta, unchanged transparent) as the binary
/// payload after the JSON header.
fn route_frame_diff(params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let comp = comp_from_params(params);
    let frame_a = required_frame(params, "frameA")?;
    let frame_b = required_frame(params, "frameB")?;
    let proxy = proxy_from(params);
    let region = region_from_params(params)?;
    let diff_image = params.get("diffImage").and_then(Value::as_bool).unwrap_or(false);
    let started = Instant::now();
    let (hits_before, misses_before) = {
        let c = state.frames.counters();
        (c.hits, c.misses)
    };
    let a = state.render_and_store(comp, frame_a, proxy)?;
    let b = state.render_and_store(comp, frame_b, proxy)?;
    if (a.width, a.height) != (b.width, b.height) {
        return Err(ServerError::InvalidRequest);
    }
    let counters = state.frames.counters();
    let report = diff_frames(&a, &b, region)?;
    let diff = json!({
        "changedPixels": report.changed_pixels,
        "maxChannelDelta": report.max_channel_delta,
        "dirtyBbox": report.dirty_bbox.map(|bb| json!([bb[0], bb[1], bb[2], bb[3]])),
        "affectedFrames": [dec(a.frame_ref.frame.0), dec(b.frame_ref.frame.0)],
        "region": region.map(|r| json!([r[0], r[1], r[2], r[3]])),
        "width": report.width,
        "height": report.height,
        "stride": dec(report.stride),
        "cacheHits": counters.hits - hits_before,
        "cacheMisses": counters.misses - misses_before,
        "latencyUs": started.elapsed().as_micros(),
        "headerA": frame_to_wire(&a.frame_ref),
        "headerB": frame_to_wire(&b.frame_ref),
    });
    let json_bytes = serde_json::to_vec(&diff).map_or(0, |v| v.len());
    if diff_image {
        let transferred = json_bytes + report.image.len();
        return Ok(HandlerOutput::Frame { header: json!({ "diff": diff, "transferredBytes": transferred }), pixels: report.image });
    }
    Ok(HandlerOutput::Json(json!({ "diff": diff, "transferredBytes": json_bytes })))
}

/// `viewer.cache_stats`: the incremental frame cache's full report — entries, bytes, bounds,
/// counters (hits, misses, evictions, invalidations, purges, released bytes) and one summary per
/// comp with the write revisions its frames span.
fn route_cache_stats(_params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    Ok(HandlerOutput::Json(cache_stats_to_wire(&state.frames.stats())))
}

/// `viewer.cache_purge`: release the cache (one comp, or every comp) and verify the release: the
/// report carries the purged entries, the freed bytes and whether the scope is verifiably empty.
fn route_cache_purge(params: &Value, state: &Arc<ServerState>) -> Result<HandlerOutput, ServerError> {
    let comp = params.get("comp").and_then(u64_from).map(CompId::new);
    let report = match comp {
        Some(c) => state.frames.purge_comp(Some(c.0)),
        None => state.frames.purge(),
    };
    Ok(HandlerOutput::Json(json!({
        "purge": purge_to_wire(&report),
        "stats": cache_stats_to_wire(&state.frames.stats()),
    })))
}

/// The ROI `[x, y, w, h]` of a frame request (delivered-picture coordinates); `None` when absent.
fn region_from_params(params: &Value) -> Result<Option<[u32; 4]>, ServerError> {
    match params.get("region") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let a = v.as_array().filter(|a| a.len() == 4).ok_or(ServerError::InvalidRequest)?;
            let mut out = [0u32; 4];
            for (slot, x) in out.iter_mut().zip(a) {
                *slot = x.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or(ServerError::InvalidRequest)?;
            }
            if out[2] == 0 || out[3] == 0 {
                return Err(ServerError::InvalidRequest);
            }
            Ok(Some(out))
        }
    }
}

/// A required frame number from the params (a decimal string or a number).
fn required_frame(params: &Value, key: &str) -> Result<CompFrame, ServerError> {
    i64_from(params.get(key).ok_or(ServerError::InvalidRequest)?).map(CompFrame::new).ok_or(ServerError::InvalidRequest)
}

/// The frame's pixels cropped to the ROI (delivered-picture coordinates, clamped into the
/// picture); `None` region: the whole frame.
fn crop_region(pf: &PresentedFrame, region: Option<[u32; 4]>) -> (Vec<u8>, u32, u32, u64) {
    let Some([rx, ry, rw, rh]) = region else {
        return (pf.rgba.clone(), pf.width, pf.height, pf.stride);
    };
    let x = rx.min(pf.width);
    let y = ry.min(pf.height);
    let w = rw.min(pf.width - x);
    let h = rh.min(pf.height - y);
    let stride = u64::from(w) * 4;
    let mut out = vec![0u8; w as usize * h as usize * 4];
    for row in 0..h {
        let src = (y + row) as usize * pf.stride as usize + x as usize * 4;
        let dst = row as usize * stride as usize;
        let len = w as usize * 4;
        out[dst..dst + len].copy_from_slice(&pf.rgba[src..src + len]);
    }
    (out, w, h, stride)
}

/// One frame pair's compact diff report.
struct DiffReport {
    changed_pixels: u64,
    max_channel_delta: u8,
    dirty_bbox: Option<[u32; 4]>,
    width: u32,
    height: u32,
    stride: u64,
    /// The diff image: changed pixels opaque magenta, unchanged transparent (`w × h × 4`).
    image: Vec<u8>,
}

/// The pixel diff of two same-sized pictures over the ROI: the changed-pixel count, the largest
/// single-channel delta, the dirty bounding box and the diff image.
fn diff_frames(a: &PresentedFrame, b: &PresentedFrame, region: Option<[u32; 4]>) -> Result<DiffReport, ServerError> {
    let (x0, y0, w, h) = match region {
        None => (0u32, 0u32, a.width, a.height),
        Some([rx, ry, rw, rh]) => {
            let x = rx.min(a.width);
            let y = ry.min(a.height);
            let w = rw.min(a.width - x);
            let h = rh.min(a.height - y);
            if w == 0 || h == 0 {
                return Err(ServerError::InvalidRequest);
            }
            (x, y, w, h)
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
            let ia = py as usize * a.stride as usize + px as usize * 4;
            let ib = py as usize * b.stride as usize + px as usize * 4;
            let mut delta = 0u8;
            for c in 0..4 {
                delta = delta.max(a.rgba[ia + c].abs_diff(b.rgba[ib + c]));
            }
            let at = (row as usize * w as usize + col as usize) * 4;
            if delta != 0 {
                changed_pixels += 1;
                max_delta = max_delta.max(delta);
                image[at..at + 4].copy_from_slice(&[255, 0, 255, 255]);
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
    Ok(DiffReport { changed_pixels, max_channel_delta: max_delta, dirty_bbox: bbox, width: w, height: h, stride: u64::from(w) * 4, image })
}

/// The frame cache's report on the wire (revisions as decimal strings, the web boundary).
fn cache_stats_to_wire(s: &CacheStatsView) -> Value {
    json!({
        "entries": s.entries,
        "bytes": s.bytes,
        "maxEntries": s.max_entries,
        "maxBytes": s.max_bytes,
        "hits": s.counters.hits,
        "misses": s.counters.misses,
        "evictions": s.counters.evictions,
        "invalidations": s.counters.invalidations,
        "purges": s.counters.purges,
        "releasedBytes": s.counters.released_bytes,
        "comps": s.comps.iter().map(|c| json!({
            "comp": dec(c.comp),
            "entries": c.entries,
            "bytes": c.bytes,
            "oldestRevision": dec(c.oldest_revision),
            "newestRevision": dec(c.newest_revision),
        })).collect::<Vec<_>>(),
    })
}

/// A purge report on the wire (the verified resource release).
fn purge_to_wire(p: &PurgeReport) -> Value {
    json!({ "purgedEntries": p.purged_entries, "freedBytes": p.freed_bytes, "released": p.released })
}

/// An invalidation report on the wire (what one commit's dirty spans dropped and kept).
fn invalidation_to_wire(i: &Invalidation) -> Value {
    json!({ "dropped": i.dropped, "kept": i.kept, "freedBytes": i.freed_bytes })
}

fn server_from_code(code: ErrorCode) -> ServerError {
    match code {
        ErrorCode::WrongEpoch | ErrorCode::StaleSelection | ErrorCode::UnknownTarget => ServerError::WrongSession,
        other => ServerError::Engine(format!("{other:?}")),
    }
}

// --- request parsing helpers ------------------------------------------------

fn u64_from(v: &Value) -> Option<u64> {
    match v {
        Value::String(s) => effectcraft_contracts::codec::parse_u64(s).ok(),
        Value::Number(n) => n.as_u64(),
        _ => None,
    }
}

/// A required u64 param: present and a valid decimal string or number, or the request is refused.
fn u64_param(v: Option<&Value>) -> Result<u64, ServerError> {
    u64_from(v.ok_or(ServerError::InvalidRequest)?).ok_or(ServerError::InvalidRequest)
}

fn i64_from(v: &Value) -> Option<i64> {
    match v {
        Value::String(s) => effectcraft_contracts::codec::parse_i64(s).ok(),
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}

fn comp_from_params(params: &Value) -> Option<CompId> {
    params.get("comp").and_then(u64_from).map(CompId::new)
}

fn frame_from_params(params: &Value, state: &Arc<ServerState>) -> CompFrame {
    params.get("frame").and_then(i64_from).map(CompFrame::new).unwrap_or_else(|| lock(&state.playback).frame())
}

fn proxy_from(params: &Value) -> f64 {
    params.get("proxyScale").and_then(Value::as_f64).filter(|p| p.is_finite() && *p > 0.0).unwrap_or(1.0)
}

/// The `[start, end)` scope of a `selection.share`, strictly: an empty or inverted range is
/// refused rather than treated as a whole clip.
fn range_from_params(params: &Value) -> Result<CompFrameRange, ServerError> {
    let r = params.get("range").ok_or(ServerError::InvalidRequest)?;
    let start = i64_from(r.get("start").ok_or(ServerError::InvalidRequest)?).ok_or(ServerError::InvalidRequest)?;
    let end = i64_from(r.get("end").ok_or(ServerError::InvalidRequest)?).ok_or(ServerError::InvalidRequest)?;
    CompFrameRange::new(start, end).ok_or(ServerError::InvalidRequest)
}

fn pick_request_from(params: &Value) -> Result<PickRequest, ServerError> {
    let point = params.get("point").and_then(Value::as_array).and_then(|p| if p.len() >= 2 { Some([p[0].as_f64()?, p[1].as_f64()?]) } else { None });
    let rect = params
        .get("rect")
        .and_then(Value::as_array)
        .and_then(|r| if r.len() >= 4 { Some([r[0].as_f64()?, r[1].as_f64()?, r[2].as_f64()?, r[3].as_f64()?]) } else { None });
    if point.is_none() && rect.is_none() {
        return Err(ServerError::InvalidRequest);
    }
    Ok(PickRequest { point, rect, cycle: params.get("cycle").and_then(Value::as_u64).unwrap_or(0) as usize })
}

fn pick_result_wire(result: &PickResult, comp: &effectcraft_project::Comp) -> Value {
    // Each candidate also carries its writable leaf properties (D02-04): the caller gets the
    // candidate count **and** every candidate's inspector leaves straight from `viewer.pick`.
    let props = |lid: u64| comp.layer(effectcraft_project::LayerId(lid)).map_or_else(Vec::new, |l| writable_props(l).iter().map(prop_wire).collect::<Vec<_>>());
    json!({
        "count": result.count,
        "ambiguous": result.ambiguous,
        "highlighted": result.highlighted.as_ref().map(|c| candidate_wire(c, &props(c.layer.0))),
        "candidates": result.candidates.iter().map(|c| candidate_wire(c, &props(c.layer.0))).collect::<Vec<_>>(),
    })
}

fn candidate_wire(c: &Candidate, leaves: &[Value]) -> Value {
    json!({
        "layer": dec(c.layer.0),
        "name": c.name,
        "bbox": c.bbox,
        "basis": serde_json::to_value(c.basis).unwrap_or(Value::Null),
        "locked": c.locked,
        "writable": c.writable,
        "writableProps": leaves,
        "depth": c.depth,
        "ambiguous": c.ambiguous,
        "footageSeedOnly": c.footage_seed_only,
    })
}

/// One writable leaf property on the wire: the property uid as a decimal string (the web
/// boundary's exact-integer encoding), the match id, the value kind, the uid path and whether the
/// leaf is editable (a locked layer's leaves are all `writable: false`, D02-04).
fn prop_wire(p: &WritableProp) -> Value {
    json!({
        "property": dec(p.property.0),
        "matchId": p.match_id,
        "kind": p.kind,
        "path": p.path,
        "writable": p.writable,
    })
}

// --- length-prefixed message framing ----------------------------------------

fn err_value(e: &ServerError) -> Value {
    let ev = serde_json::to_value(e).unwrap_or_else(|_| json!({ "kind": "ENGINE" }));
    json!({ "ok": false, "error": ev, "status": e.status() })
}

fn read_msg<R: Read>(r: &mut R) -> Option<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).ok()?;
    let n = u32::from_be_bytes(len) as usize;
    if n > MAX_MSG {
        return None;
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn write_msg<W: Write>(w: &mut W, bytes: &[u8]) -> std::io::Result<()> {
    let len = u32::try_from(bytes.len()).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "message too large"))?;
    w.write_all(&len.to_be_bytes())?;
    w.write_all(bytes)
}

fn write_json<W: Write>(w: &mut W, v: &Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(v).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_msg(w, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_origins_are_allowed_by_default() {
        let cfg = ServerConfig::default();
        assert!(origin_allowed("http://127.0.0.1:8080", &cfg));
        assert!(origin_allowed("http://localhost:3000", &cfg));
        assert!(origin_allowed("http://[::1]:9", &cfg));
        assert!(!origin_allowed("http://evil.example", &cfg));
        assert!(!origin_allowed("http://127.0.0.1.evil.example", &cfg));
        // A userinfo or path in the authority is never a well-formed loopback origin.
        assert!(!origin_allowed("http://localhost:80@evil.example", &cfg));
        assert!(!origin_allowed("http://127.0.0.1/path", &cfg));
        // An explicit allowlist replaces the defaults.
        let cfg2 = ServerConfig { allowed_origins: vec!["http://127.0.0.1:1".into()] };
        assert!(origin_allowed("http://127.0.0.1:1", &cfg2));
        assert!(!origin_allowed("http://localhost:1", &cfg2));
    }

    #[test]
    fn tokens_are_distinct_per_open() {
        let a = gen_token();
        let b = gen_token();
        assert_ne!(a, b);
        assert!(a.starts_with("tok-"));
    }

    #[test]
    fn messages_round_trip_through_the_framing() {
        let mut buf: Vec<u8> = vec![];
        write_json(&mut buf, &json!({ "route": "viewer.state" })).expect("write");
        write_msg(&mut buf, &[1, 2, 3, 4]).expect("write bytes");
        let mut cursor = &buf[..];
        let m1 = read_msg(&mut cursor).expect("json msg");
        let v1: Value = serde_json::from_slice(&m1).expect("json");
        assert_eq!(v1["route"], "viewer.state");
        let m2 = read_msg(&mut cursor).expect("bytes msg");
        assert_eq!(m2, vec![1, 2, 3, 4]);
        assert!(read_msg(&mut cursor).is_none());
    }

    #[test]
    fn u64_and_i64_come_from_either_a_decimal_string_or_a_number() {
        assert_eq!(u64_from(&json!("18446744073709551615")), Some(u64::MAX));
        assert_eq!(u64_from(&json!(42)), Some(42));
        assert_eq!(u64_from(&json!("nope")), None);
        assert_eq!(i64_from(&json!("-5")), Some(-5));
        assert_eq!(i64_from(&json!(7)), Some(7));
    }
}
