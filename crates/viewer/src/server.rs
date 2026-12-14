//! The loopback session server (D02-01): a pure-Rust `std::net` TCP server bound strictly to
//! `127.0.0.1:0` that exposes the viewer's narrow route surface — `viewer.open`, `viewer.frame`,
//! `viewer.pick`, `selection.get` and `viewer.state` — over the same [`Session`] the desktop app,
//! CLI and MCP drive.
//!
//! Security (A08, docs/agent-viewer.zh-CN.md §4.1): the server listens on loopback only; **every**
//! route validates the request `Origin` against an allowlist (loopback by default, configurable)
//! and — except `viewer.open`, which issues the credential — a per-session bearer token; a request
//! naming another session or project generation is refused with a wrong-session/wrong-epoch error.
//! The surface exposes **no** script execution, arbitrary engine command strings or filesystem
//! read/write route: a request can render, pick and read a selection, and nothing else. Headless
//! render continues after a client disconnects (a detached render worker fills the latest-frame
//! slot), and reconnecting reads the live revision, undo history and latest frame.
//!
//! Native only: `std::net` and threads do not exist on `wasm32`, so the whole module is gated. The
//! portable view model the browser page reuses lives in [`crate::geom`], [`crate::playback`],
//! [`crate::pick`] and [`crate::selection`].

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{BufReader, BufWriter, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use effectcraft_contracts::error::ErrorCode;
use effectcraft_contracts::ids::{CompId, Revision};
use effectcraft_contracts::refs::SelectionRef;
use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_engine::Session;
use effectcraft_render::{EvalCtx, RenderOpts};
use serde_json::{Value, json};

use crate::error::ServerError;
use crate::frame::{PresentedFrame, isolated_layer_alpha, render_frame};
use crate::pick::{Candidate, PickRequest, PickResult, WritableProp, pick, writable_props};
use crate::playback::PlaybackState;
use crate::selection::{SelectionStore, frame_to_wire, objects_from_candidates, selection_to_wire};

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
    /// slot a reconnect reads — A08).
    fn render_and_store(&self, comp: Option<CompId>, frame: CompFrame, proxy: f64) -> Result<PresentedFrame, ServerError> {
        let g = lock(&self.session);
        let comp_id = comp.unwrap_or_else(|| g.active_comp_id().map_or_else(CompId::default, |i| CompId::new(i.0)));
        let pf = render_frame(&g, comp_id, frame, proxy).map_err(|e| ServerError::Engine(e.to_string()))?;
        *lock(&self.latest) = Some(pf.clone());
        Ok(pf)
    }
}

/// Detach a render worker: it renders into the latest-frame slot without touching any connection,
/// so the picture keeps coming up after the page closes (A08).
fn spawn_render(state: Arc<ServerState>, comp: Option<CompId>, frame: CompFrame, proxy: f64) -> std::io::Result<()> {
    thread::Builder::new()
        .name("viewer-render".to_string())
        .spawn(move || {
            let _ = state.render_and_store(comp, frame, proxy);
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
/// closed: anything outside the five routes is [`ServerError::UnknownRoute`], and no route forwards
/// an arbitrary command, script or path to the session (D02-01).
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
    Ok(HandlerOutput::Json(json!({
        "sessionId": g.session_id.0,
        "epoch": dec(g.project_epoch.0),
        "revision": dec(g.revision),
        "historyDepth": g.history.undo.len(),
        "isDirty": g.is_dirty(),
        "playback": serde_json::to_value(&*playback).unwrap_or(Value::Null),
        "latestFrame": latest.as_ref().map(|pf| frame_to_wire(&pf.frame_ref)),
    })))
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
