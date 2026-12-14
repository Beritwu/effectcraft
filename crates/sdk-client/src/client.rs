//! [`ExternalSdkClient`]: the caller's handle on an [`SdkWireServer`](crate::server::SdkWireServer)
//! (D03-01). One connection is handshaked with the session token and then **reused across every
//! call**: each typed method is exactly one round trip, and a batch read is one round trip for all
//! its targets and frames — a per-frame loop never produces hidden calls (S07).
//!
//! The client enforces its own byte budgets before anything is sent and on what it accepts; a
//! refusal it raises locally is a typed [`SdkError`] with `nothing_published: true` (nothing was
//! sent). [`Counters`] records the round trips and bytes for the benchmark record.

use std::net::{SocketAddr, TcpStream};

use effectcraft_contracts::error::{ErrorCode, SdkError};
use effectcraft_contracts::ids::{ProjectEpoch, RequestId, Revision, SessionId};
use effectcraft_contracts::ops::{EditPlan, Target};
use effectcraft_contracts::receipt::EditReceipt;
use effectcraft_contracts::refs::{CapabilityTable, PlanRef, SelectionRef};
use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_engine::sdk::{EditBaseline, ExportReport, ExportRequest, ReopenReport, SaveReport, SelectionChange, plan_from_selection};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::server::{CachePurgeReport, FrameDiffReport, FrameRegion, LayerCacheStats, RenderedFrame};
use crate::wire::{ClientMsg, ServerMsg, WIRE_PROTOCOL, WireError, read_frame, write_frame};

/// The client's byte budgets: what it may send and what it will accept back.
#[derive(Clone, Debug)]
pub struct ClientBudgets {
    /// Largest request frame this client sends (checked before anything goes out; an over-budget
    /// call is refused locally with [`ErrorCode::BudgetExceeded`] and nothing is sent).
    pub max_payload_bytes: u64,
    /// Largest response frame this client accepts (a larger answer is a transport error; the
    /// reader never allocates past it).
    pub max_response_bytes: u64,
}

impl Default for ClientBudgets {
    fn default() -> Self {
        Self { max_payload_bytes: 16 * 1024 * 1024, max_response_bytes: 64 * 1024 * 1024 }
    }
}

/// What one connection has carried (the benchmark record: round trips and bytes per entry point).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Counters {
    /// Typed calls answered on this connection (one per round trip; the handshake is not a call).
    pub round_trips: u64,
    /// Framed bytes written to the server (handshake included).
    pub bytes_sent: u64,
    /// Framed bytes read from the server (handshake included).
    pub bytes_received: u64,
}

/// One target of a batch read: the property and the comp frames to sample it at.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapshotTarget {
    /// The property, by identity (never by name or list position).
    pub target: Target,
    /// The comp frames to read; at least one.
    pub frames: Vec<CompFrame>,
}

impl SnapshotTarget {
    /// One target at one frame.
    pub fn new(target: Target, frame: i64) -> Self {
        Self { target, frames: vec![CompFrame::new(frame)] }
    }
}

/// The answer of one batch read: every snapshot in request order, and the revision it was read at.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BatchSnapshot {
    /// The session revision the snapshots were read at.
    pub revision: Revision,
    /// One [`PropertySnapshot`](effectcraft_engine::sdk::PropertySnapshot) per (target, frame).
    pub snapshots: Vec<effectcraft_engine::sdk::PropertySnapshot>,
}

/// The external SDK client: one handshaked, reused loopback connection to one session.
pub struct ExternalSdkClient {
    stream: TcpStream,
    budgets: ClientBudgets,
    next_id: u64,
    counters: Counters,
    session: SessionId,
    epoch: ProjectEpoch,
    revision: Revision,
}

impl std::fmt::Debug for ExternalSdkClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExternalSdkClient")
            .field("session", &self.session)
            .field("epoch", &self.epoch)
            .field("revision", &self.revision)
            .field("counters", &self.counters)
            .finish_non_exhaustive()
    }
}

impl ExternalSdkClient {
    /// Connect to `addr`, prove `token` in the handshake and return the live client. The
    /// connection is reused by every method that follows.
    pub fn connect(addr: SocketAddr, token: &str, budgets: ClientBudgets) -> Result<Self, WireError> {
        let stream = TcpStream::connect(addr).map_err(|e| WireError::Transport(format!("cannot connect to {addr}: {e}")))?;
        stream.set_nodelay(true).ok();
        let mut client = Self {
            stream,
            budgets,
            next_id: 1,
            counters: Counters::default(),
            session: SessionId::default(),
            epoch: ProjectEpoch::default(),
            revision: Revision::default(),
        };
        client.hello(token)?;
        Ok(client)
    }

    /// The session identity the handshake answered.
    pub fn session_id(&self) -> &SessionId {
        &self.session
    }

    /// The project generation the handshake answered.
    pub fn project_epoch(&self) -> ProjectEpoch {
        self.epoch
    }

    /// The session revision as of the last answer (the handshake's, then each reply's).
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// The round trips and bytes this connection has carried.
    pub fn counters(&self) -> Counters {
        self.counters
    }

    /// The runtime's capability table: what this session can really do now, with the reason for
    /// everything it cannot (a missing capability is reported as such, never silently replaced by
    /// per-frame legacy commands).
    pub fn capabilities(&mut self) -> Result<CapabilityTable, WireError> {
        let value = self.call("capabilities", json!({}))?;
        from_value(value, "a CapabilityTable")
    }

    /// One batch read: every target at every frame in **one round trip** (S07: a per-frame loop
    /// produces no hidden calls).
    pub fn snapshot_properties(&mut self, targets: &[SnapshotTarget]) -> Result<BatchSnapshot, WireError> {
        if targets.is_empty() {
            return Err(WireError::Refused(SdkError::new(ErrorCode::InvalidValue, "the batch read names no targets")));
        }
        let value = self.call("snapshot_properties", json!({"targets": targets}))?;
        from_value(value, "a batch snapshot")
    }

    /// Dry-run one plan: the [`PlanPreview`] and the single-use [`PlanRef`] it stores. The
    /// committed project is untouched (the engine's preview semantics cross over unchanged).
    pub fn preview(&mut self, plan: &EditPlan) -> Result<effectcraft_contracts::ops::PlanPreview, WireError> {
        let value = self.call("preview", json!({"plan": plan}))?;
        from_value(value, "a PlanPreview")
    }

    /// Commit a previewed plan through its single-use reference: one request, one
    /// [`EditReceipt`]. A second commit, a stale baseline or another generation fails with the
    /// typed [`SdkError`] and publishes nothing.
    pub fn commit_preview(&mut self, plan_ref: &PlanRef) -> Result<EditReceipt, WireError> {
        let value = self.call("commit_preview", json!({"planRef": plan_ref}))?;
        from_value(value, "an EditReceipt")
    }

    /// Apply one plan as one native transaction: one request, one [`EditReceipt`], however many
    /// keys or frames it carries.
    pub fn apply_plan(&mut self, plan: &EditPlan) -> Result<EditReceipt, WireError> {
        let value = self.call("apply_plan", json!({"plan": plan}))?;
        from_value(value, "an EditReceipt")
    }

    /// Render one comp frame: its [`FrameRef`](effectcraft_contracts::refs::FrameRef) and its raw
    /// RGBA8 pixels (base64), in one round trip.
    pub fn render_frame(&mut self, comp: u64, frame: i64, max_side: u32) -> Result<RenderedFrame, WireError> {
        let value = self.call("render_frame", json!({"comp": comp, "frame": frame, "max_side": max_side}))?;
        from_value(value, "a rendered frame")
    }

    /// Undo one step (the whole plan it published, as one user undo).
    pub fn undo(&mut self) -> Result<Revision, WireError> {
        self.history_step("undo")
    }

    /// Redo one undone step.
    pub fn redo(&mut self) -> Result<Revision, WireError> {
        self.history_step("redo")
    }

    /// Cancel: refuse the named request (or, with `None`, the next call on this connection)
    /// before it is dispatched. A cancelled request publishes nothing.
    pub fn cancel(&mut self, request_id: Option<&str>) -> Result<(), WireError> {
        let params = match request_id {
            Some(id) => json!({"request_id": id}),
            None => json!({}),
        };
        self.call("cancel", params)?;
        Ok(())
    }

    /// Restore the server's baseline project (the benchmark harness's per-sample reset; a server
    /// bound without one refuses it). The project generation advances, like any replacement.
    pub fn reset(&mut self) -> Result<Revision, WireError> {
        let value = self.call("reset", json!({}))?;
        revision_of(value, "the reset answer")
    }

    /// Build the one [`EditPlan`] the Viewer numeric bar also builds (D03-02 / A04 parity): the
    /// same [`SelectionRef`], range, baseline and change through the shared builder
    /// ([`plan_from_selection`]) — the client completes plan construction locally (Code Mode: the
    /// runtime only ever receives the plan), and the same inputs build the same plan on both
    /// paths. The baseline is the connection's: the session and generation of the handshake, the
    /// revision of the last answer.
    pub fn selection_plan(
        &self,
        selection: &SelectionRef,
        target: &Target,
        range: Option<CompFrameRange>,
        change: &SelectionChange,
        request_id: RequestId,
    ) -> Result<EditPlan, WireError> {
        let baseline = EditBaseline { session: self.session.clone(), epoch: self.epoch, revision: self.revision };
        plan_from_selection(selection, target, range, change, request_id, &baseline).map_err(WireError::Refused)
    }

    /// Preview a selection edit (one round trip): the
    /// [`PlanPreview`](effectcraft_contracts::ops::PlanPreview) and the single-use [`PlanRef`] it
    /// stores. The committed project is untouched.
    pub fn preview_selection(
        &mut self,
        selection: &SelectionRef,
        target: &Target,
        range: Option<CompFrameRange>,
        change: &SelectionChange,
        request_id: RequestId,
    ) -> Result<effectcraft_contracts::ops::PlanPreview, WireError> {
        let plan = self.selection_plan(selection, target, range, change, request_id)?;
        self.preview(&plan)
    }

    /// Apply a previewed selection edit through its single-use reference (one round trip): one
    /// [`EditReceipt`]. A second commit, a stale baseline or another generation fails with the
    /// typed [`SdkError`] and publishes nothing.
    pub fn apply_selection(&mut self, plan_ref: &PlanRef) -> Result<EditReceipt, WireError> {
        self.commit_preview(plan_ref)
    }

    /// Save the open project (D03-02 `project.save`, one round trip): the server session's
    /// confinement decides whether the path may be written; a refusal is the typed
    /// [`SdkError`] and nothing is written.
    pub fn save_project(&mut self, path: Option<&str>) -> Result<SaveReport, WireError> {
        let value = self.call("save_project", json!({"path": path}))?;
        from_value(value, "a save report")
    }

    /// Reopen a saved project (D03-02 `project.reopen`, one round trip): the generation advances,
    /// so every reference of the earlier generation is refused from now on.
    pub fn reopen_project(&mut self, path: &str) -> Result<ReopenReport, WireError> {
        let value = self.call("reopen_project", json!({"path": path}))?;
        from_value(value, "a reopen report")
    }

    /// Export the composition (D03-02 `project.export`, one round trip): the server session's own
    /// encoder writes the movie; without one the typed refusal says so, never a fake success.
    pub fn export_project(&mut self, request: &ExportRequest) -> Result<ExportReport, WireError> {
        let value = self.call("export_project", json!({"request": request}))?;
        from_value(value, "an export report")
    }

    /// Fetch one frame's region (D03-03): cropped ROI bytes (`[x, y, w, h]` in delivered-picture
    /// coordinates; `None`: the whole frame) instead of the full picture — the compact binary
    /// feedback of the incremental render path.
    pub fn fetch_frame_region(&mut self, comp: u64, frame: i64, region: Option<[u32; 4]>, max_side: u32) -> Result<FrameRegion, WireError> {
        let value = self.call("fetch_frame_region", json!({"comp": comp, "frame": frame, "region": region, "max_side": max_side, "transparent": true}))?;
        from_value(value, "a frame region")
    }

    /// Fetch the compact diff report between two frames of one comp (D03-03): changed-pixel
    /// count, largest channel delta, dirty bounding box, latency and transferred bytes — never
    /// the full pictures; `diff_image` adds the diff image bytes.
    pub fn fetch_frame_diff(
        &mut self,
        comp: u64,
        frame_a: i64,
        frame_b: i64,
        region: Option<[u32; 4]>,
        diff_image: bool,
    ) -> Result<FrameDiffReport, WireError> {
        let value = self.call("fetch_frame_diff", json!({"comp": comp, "frame_a": frame_a, "frame_b": frame_b, "region": region, "diff_image": diff_image}))?;
        from_value(value, "a frame diff report")
    }

    /// The engine layer cache's report (D03-03): the SDK server's frame reuse — entries, bytes,
    /// hits and misses.
    pub fn cache_stats(&mut self) -> Result<LayerCacheStats, WireError> {
        let value = self.call("cache_stats", json!({}))?;
        from_value(value, "the layer cache stats")
    }

    /// Clear the engine layer cache and verify the release (D03-03): no entry and no byte
    /// remains after the purge.
    pub fn cache_purge(&mut self) -> Result<CachePurgeReport, WireError> {
        let value = self.call("cache_purge", json!({}))?;
        from_value(value, "the cache purge report")
    }

    fn history_step(&mut self, method: &'static str) -> Result<Revision, WireError> {
        let value = self.call(method, json!({}))?;
        revision_of(value, "the history answer")
    }

    /// The handshake: prove the token, take the session identity.
    fn hello(&mut self, token: &str) -> Result<(), WireError> {
        let payload = serde_json::to_vec(&ClientMsg::Hello { token: token.to_string(), protocol: WIRE_PROTOCOL })?;
        write_frame(&mut self.stream, &payload)?;
        self.counters.bytes_sent += 4 + payload.len() as u64;
        let frame = self.read()?;
        let ServerMsg::Hello { ok, session, epoch, revision, error } =
            serde_json::from_slice::<ServerMsg>(&frame).map_err(|e| WireError::Transport(format!("the handshake answer is not a valid message: {e}")))?
        else {
            return Err(WireError::Transport("the server answered the handshake with a call reply".into()));
        };
        if !ok {
            return Err(WireError::Transport(format!("the handshake was refused: {}", error.unwrap_or_else(|| "no reason given".into()))));
        }
        self.session = SessionId::new(session);
        self.epoch = ProjectEpoch::new(epoch);
        self.revision = Revision::new(revision);
        Ok(())
    }

    /// One call, one round trip: the budgets are enforced before sending and on the answer.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, WireError> {
        let id = self.next_id.checked_add(1).ok_or_else(|| WireError::Transport("the request id space is exhausted".into()))?;
        self.next_id = id;
        let payload = serde_json::to_vec(&ClientMsg::Call { id, method: method.to_string(), params })?;
        if u64::try_from(payload.len()).is_ok_and(|len| len > self.budgets.max_payload_bytes) {
            return Err(WireError::Refused(SdkError::new(
                ErrorCode::BudgetExceeded,
                format!("the request is {} bytes; over this client's {}-byte limit; nothing was sent", payload.len(), self.budgets.max_payload_bytes),
            )));
        }
        write_frame(&mut self.stream, &payload)?;
        self.counters.bytes_sent += 4 + payload.len() as u64;
        self.counters.round_trips += 1;
        let frame = self.read()?;
        let ServerMsg::Reply { id: answered, ok, err, epoch, revision } =
            serde_json::from_slice::<ServerMsg>(&frame).map_err(|e| WireError::Transport(format!("the server's answer is not a valid message: {e}")))?
        else {
            return Err(WireError::Transport("the server answered a call with a handshake".into()));
        };
        if answered != id {
            return Err(WireError::Transport(format!("the answer names request {answered}, not {id}")));
        }
        self.epoch = ProjectEpoch::new(epoch);
        self.revision = Revision::new(revision);
        match (ok, err) {
            (Some(value), None) => Ok(value),
            (None, Some(error)) => Err(WireError::Refused(error)),
            _ => Err(WireError::Transport("the answer carries both a result and an error".into())),
        }
    }

    /// Read one answer frame within the response budget.
    fn read(&mut self) -> Result<Vec<u8>, WireError> {
        let frame = read_frame(&mut self.stream, self.budgets.max_response_bytes)?
            .ok_or_else(|| WireError::Transport("the server closed the connection before answering".into()))?;
        self.counters.bytes_received += 4 + frame.len() as u64;
        Ok(frame)
    }
}

/// Deserialize a method's answer, naming what it should have been when it is not.
fn from_value<T: serde::de::DeserializeOwned>(value: Value, what: &str) -> Result<T, WireError> {
    serde_json::from_value(value).map_err(|e| WireError::Transport(format!("the answer is not {what}: {e}")))
}

/// The `revision` of an `undo`/`redo`/`reset` answer.
fn revision_of(value: Value, what: &str) -> Result<Revision, WireError> {
    value
        .get("revision")
        .cloned()
        .and_then(|v| serde_json::from_value::<Revision>(v).ok())
        .ok_or_else(|| WireError::Transport(format!("the answer carries no revision (expected {what})")))
}
