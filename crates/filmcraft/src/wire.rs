//! The length-prefixed JSON wire protocol shared by the coordinator-side IPC client
//! ([`crate::process`]) and the worker binary (`src/bin/worker.rs`).
//!
//! One frame = `[u32 LE payload length][UTF-8 JSON payload]`, in both directions — the same
//! transport-agnostic framing style as the SDK client's loopback wire, on stdio pipes instead of
//! TCP. A clean EOF at a frame boundary ends the stream; a truncated header or body is an error,
//! never a short read. Payloads are capped so a hostile or corrupt peer cannot make either side
//! allocate without bound.
//!
//! The envelope deliberately covers two surfaces:
//!
//! - the **D00-03 contract** (`Probe`, `SubPlan`) — byte-compatible with [`crate::worker::Request`],
//!   so the legacy policy `Worker` can now be driven by a real confined subprocess through the
//!   transport bridge in [`crate::process`];
//! - the **D04 typed operations** (`Call`, `Spawn`, `TaskState`, `Shutdown`) — one request id per
//!   round trip, background tasks by handle, so a detached frontend never aborts in-flight work.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::worker::SubPlan;

/// Protocol version both sides must name on the probe (D00-03's `PROTOCOL`, unchanged).
pub const PROTOCOL: u32 = crate::worker::PROTOCOL;

/// Largest accepted frame payload (64 MiB, mirroring the SDK client's cap).
pub const MAX_FRAME_BYTES: u64 = 64 * 1024 * 1024;

/// Write one `[u32 LE][payload]` frame and flush it.
pub fn write_frame(w: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    let len = u32::try_from(payload.len()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame exceeds u32"))?;
    w.write_all(&len.to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

/// Read one frame. `Ok(None)` is a clean EOF at a frame boundary; a partial header or body is
/// `Err` (the peer died mid-frame). The header is read byte by byte so the boundary EOF is
/// distinguishable from a truncation, and the length is capped before any allocation.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0u8; 4];
    let mut got = 0usize;
    while got < 4 {
        match r.read(&mut header[got..]) {
            Ok(0) => {
                if got == 0 {
                    return Ok(None);
                }
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated frame header"));
            }
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_le_bytes(header) as u64;
    if len == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "zero-length frame"));
    }
    if len > MAX_FRAME_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("frame of {len} bytes exceeds the {MAX_FRAME_BYTES}-byte cap")));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

/// One request, coordinator → worker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireRequest {
    /// D00-03 identity probe: protocol, FilmCraft revision, capabilities (+ worker pid and
    /// startup time as extra fields the legacy decoder ignores).
    Probe,
    /// D00-03 typed sub-plan, executed for real against the worker's `filmcraft_project` state.
    SubPlan {
        #[serde(default)]
        request_id: String,
        plan: SubPlan,
    },
    /// One D04 typed operation, synchronous.
    Call { request_id: String, op: String, params: Value },
    /// One D04 operation as a background task: the reply is the handle, immediately.
    Spawn { request_id: String, op: String, params: Value },
    /// Poll (and optionally block, up to `wait_ms`) on a background task by handle. Handles
    /// outlive any client: after a frontend detach the task keeps running and any reconnected
    /// client reads it by id.
    TaskState { request_id: String, task_id: String, wait_ms: Option<u64> },
    /// Clean exit after the current request.
    Shutdown,
}

/// One response, worker → coordinator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireResponse {
    /// Success; `result` is the operation's typed payload.
    Result { request_id: String, result: Value },
    /// A typed refusal (D00-03 `Refusal` or a D04 refusal object); the coordinator branches on
    /// the code, never on a generic failure.
    Refused { request_id: String, refusal: Value },
    /// Background task handle.
    Task { request_id: String, task_id: String },
    /// An internal worker failure (malformed request, IO); distinct from a refusal.
    Error { request_id: String, message: String },
}

impl WireResponse {
    /// The request id this response answers.
    pub fn request_id(&self) -> &str {
        match self {
            WireResponse::Result { request_id, .. } | WireResponse::Refused { request_id, .. } => request_id,
            WireResponse::Task { request_id, .. } => request_id,
            WireResponse::Error { request_id, .. } => request_id,
        }
    }
}

/// Encode a request as one frame's payload.
pub fn encode_request(req: &WireRequest) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(req)
}

/// Decode a response from one frame's payload.
pub fn decode_response(bytes: &[u8]) -> Result<WireResponse, serde_json::Error> {
    serde_json::from_slice(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_in_both_directions() {
        let mut buf = Vec::new();
        let req = WireRequest::Call { request_id: "r1".into(), op: "snapshot".into(), params: serde_json::json!({"a": 1}) };
        write_frame(&mut buf, &encode_request(&req).unwrap()).unwrap();
        write_frame(&mut buf, &encode_request(&WireRequest::Probe).unwrap()).unwrap();
        let mut cursor = buf.as_slice();
        let f1 = read_frame(&mut cursor).unwrap().unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&f1).unwrap()["kind"], serde_json::json!("call"));
        let back: WireRequest = serde_json::from_slice(&f1).unwrap();
        assert_eq!(back, req);
        let f2 = read_frame(&mut cursor).unwrap().unwrap();
        assert_eq!(serde_json::from_slice::<WireRequest>(&f2).unwrap(), WireRequest::Probe);
        // Clean EOF at the boundary.
        assert!(read_frame(&mut cursor).unwrap().is_none());
    }

    #[test]
    fn responses_round_trip() {
        let resp = WireResponse::Result { request_id: "r1".into(), result: serde_json::json!({"ok": true}) };
        let bytes = serde_json::to_vec(&resp).unwrap();
        assert_eq!(serde_json::from_slice::<WireResponse>(&bytes).unwrap(), resp);
        assert_eq!(resp.request_id(), "r1");
        let refused = WireResponse::Refused { request_id: "r2".into(), refusal: serde_json::json!({"code": "STALE_SELECTION"}) };
        let bytes = serde_json::to_vec(&refused).unwrap();
        assert_eq!(serde_json::from_slice::<WireResponse>(&bytes).unwrap(), refused);
        assert_eq!(refused.request_id(), "r2");
    }

    #[test]
    fn truncated_header_and_body_are_errors_not_short_reads() {
        let mut buf = Vec::new();
        write_frame(&mut buf, b"{\"kind\":\"probe\"}").unwrap();
        let mut truncated = buf.clone();
        truncated.pop();
        let mut cursor = truncated.as_slice();
        assert!(read_frame(&mut cursor).is_err(), "truncated body must error");
        let mut cursor = [0u8, 2].as_slice();
        assert!(read_frame(&mut cursor).is_err(), "truncated header must error");
        let mut empty = io::empty();
        assert!(read_frame(&mut empty).unwrap().is_none(), "clean EOF");
    }

    #[test]
    fn oversize_and_zero_lengths_are_refused_before_allocation() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0u32.to_le_bytes());
        let mut cursor = buf.as_slice();
        assert!(read_frame(&mut cursor).is_err(), "zero length refused");
        let mut buf = Vec::new();
        buf.extend_from_slice(&((MAX_FRAME_BYTES + 1) as u32).to_le_bytes());
        let mut cursor = buf.as_slice();
        assert!(read_frame(&mut cursor).is_err(), "oversize refused");
    }

    #[test]
    fn legacy_sub_plan_envelope_is_wire_compatible() {
        // The D00-03 `Request::SubPlan` shape must survive: kind tag, request_id, plan.
        let plan = SubPlan::Razor { sequence: 3, clip: 7, time: 42 };
        let v = serde_json::to_value(WireRequest::SubPlan { request_id: "x".into(), plan }).unwrap();
        assert_eq!(v["kind"], serde_json::json!("sub_plan"));
        assert_eq!(v["plan"]["op"], serde_json::json!("razor"));
        let legacy: crate::worker::Request = serde_json::from_value(v).unwrap();
        assert!(matches!(legacy, crate::worker::Request::SubPlan { .. }));
    }
}
