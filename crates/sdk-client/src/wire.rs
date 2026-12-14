//! The loopback wire protocol (D03-01): length-prefixed JSON over one reused TCP connection.
//!
//! Every message is `[u32 LE payload length][UTF-8 JSON payload]`. The first message on a
//! connection is a [`ClientMsg::Hello`] proving the session token; after that the connection carries
//! [`ClientMsg::Call`] requests and [`ServerMsg::Reply`] answers, as many as the caller needs — one
//! session, one connection, reused across calls (docs/native-sdk.zh-CN.md §1: out-of-process
//! callers reuse the connection per session).
//!
//! 64-bit ids, revisions and ticks stay JSON numbers inside this loopback protocol (the contract's
//! internal exact-integer form); the decimal-string web boundary ([`effectcraft_contracts::codec`])
//! is a separate concern and does not apply here.

use std::io::{self, Read, Write};

use effectcraft_contracts::error::SdkError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The protocol's version, answered in the handshake: a client and server that disagree on it
/// refuse each other instead of misreading frames.
pub const WIRE_PROTOCOL: u32 = 1;

/// Hard cap on one framed message (64 MiB): a length prefix above it is a protocol violation,
/// refused before any body is read.
pub const MAX_FRAME_BYTES: u64 = 64 * 1024 * 1024;

/// One message from the client.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClientMsg {
    /// The first message on a connection: proves the caller holds the session's token.
    Hello { token: String, protocol: u32 },
    /// One typed request: `method` and its `params` are the crate's documented call surface.
    Call { id: u64, method: String, params: Value },
}

/// One message from the server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServerMsg {
    /// The handshake answer: `ok` with the session identity, or the refusal (nothing ran).
    Hello { ok: bool, session: String, epoch: u64, revision: u64, error: Option<String> },
    /// The answer to one call: `ok` carries the method's result, `err` the typed refusal (nothing
    /// published), `epoch`/`revision` the session's generation and revision after the call.
    Reply { id: u64, ok: Option<Value>, err: Option<SdkError>, epoch: u64, revision: u64 },
}

/// A transport, protocol or byte-budget problem: the connection or the message, not the project.
/// A typed refusal of the request itself is [`WireError::Refused`], which carries the canonical
/// [`SdkError`] (`nothing_published` true for every refusal).
#[derive(Clone, Debug, PartialEq)]
pub enum WireError {
    /// The server refused the request with the canonical typed error (nothing was published), or
    /// the client refused it locally before anything was sent (validation or a budget).
    Refused(SdkError),
    /// A connection, framing, budget or decoding problem: what happened and, when known, whether
    /// anything was sent.
    Transport(String),
}

impl WireError {
    /// A typed refusal.
    pub fn refused(error: SdkError) -> Self {
        WireError::Refused(error)
    }
    /// The typed refusal, when this is one.
    pub fn sdk_error(&self) -> Option<&SdkError> {
        match self {
            WireError::Refused(e) => Some(e),
            WireError::Transport(_) => None,
        }
    }
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WireError::Refused(e) => write!(f, "{e}"),
            WireError::Transport(m) => write!(f, "sdk wire: {m}"),
        }
    }
}

impl std::error::Error for WireError {}

impl From<io::Error> for WireError {
    fn from(e: io::Error) -> Self {
        WireError::Transport(e.to_string())
    }
}

impl From<serde_json::Error> for WireError {
    fn from(e: serde_json::Error) -> Self {
        WireError::Transport(e.to_string())
    }
}

/// Write one framed message.
pub fn write_frame(w: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    let len = u32::try_from(payload.len()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a frame larger than 4 GiB cannot be sent"))?;
    w.write_all(&len.to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

/// Read one framed message, `None` on a clean end-of-stream at a frame boundary. A length prefix
/// above `limit` (or the hard [`MAX_FRAME_BYTES`]) is refused **before** the body is read, so a
/// hostile prefix cannot make the reader allocate.
pub fn read_frame(r: &mut impl Read, limit: u64) -> io::Result<Option<Vec<u8>>> {
    // The first byte tells a clean end-of-stream (None) from a truncated header (an error).
    let mut head = [0u8; 4];
    loop {
        match r.read(&mut head[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    r.read_exact(&mut head[1..])?;
    let len = u32::from_le_bytes(head) as u64;
    if len == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "an empty frame is a protocol violation"));
    }
    if len > limit.min(MAX_FRAME_BYTES) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("a frame of {len} bytes exceeds the {limit}-byte limit; the message was not read")));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

/// The standard base64 alphabet's encoding of `bytes` (the pixel channel of `render_frame`; no
/// third-party crate: the alphabet is fixed and the implementation is a table lookup).
pub fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { ALPHABET[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { ALPHABET[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Decode standard base64; `None` on a length or alphabet violation (padding optional between
/// whole triplets).
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some(u32::from(c - b'A')),
            b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let input: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !input.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    for chunk in input.chunks(4) {
        // The padding is a suffix of the chunk: only positions 2 and 3 may carry `=`, and one at
        // position 2 requires one at position 3 ("X=Y=" is a violation, "====" carries no data).
        let pad = usize::from(chunk[2] == b'=') + usize::from(chunk[3] == b'=');
        if chunk[2] == b'=' && chunk[3] != b'=' {
            return None;
        }
        let mut n = 0u32;
        for &c in &chunk[..4 - pad] {
            n = (n << 6) | value(c)?;
        }
        // `n` holds (4 − pad) sextets; the output bytes are its top `8 × (3 − pad)` bits.
        let mut shift = 16_i32 - 6 * pad as i32;
        for _ in 0..3 - pad {
            out.push((n >> shift) as u8);
            shift -= 8;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_the_limit_is_enforced_before_reading() {
        let mut buf = vec![];
        write_frame(&mut buf, b"{\"kind\":\"ping\"}").expect("write");
        let mut cursor = buf.as_slice();
        assert_eq!(read_frame(&mut cursor, 1024).expect("read").as_deref(), Some(&b"{\"kind\":\"ping\"}"[..]));
        // A clean end-of-stream at a frame boundary reads as `None`.
        assert_eq!(read_frame(&mut cursor, 1024).expect("read"), None);
        // An oversized prefix is refused without reading the body.
        let mut bad = vec![];
        write_frame(&mut bad, &[0u8; 8]).expect("write");
        bad[0..4].copy_from_slice(&10_000u32.to_le_bytes());
        let mut cursor = bad.as_slice();
        let err = read_frame(&mut cursor, 16).expect_err("oversized frame refused");
        assert!(err.to_string().contains("exceeds"), "{err}");
    }

    #[test]
    fn base64_round_trips_including_padding() {
        for len in 0..8usize {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let text = base64_encode(&bytes);
            assert_eq!(base64_decode(&text).as_deref(), Some(bytes.as_slice()), "len {len}");
        }
        // The canonical padding vectors (RFC 4648 §10).
        assert_eq!(base64_encode(b"M"), "TQ==");
        assert_eq!(base64_encode(b"Ma"), "TWE=");
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(base64_decode("!!!!"), None);
        assert_eq!(base64_decode("===="), None);
        assert_eq!(base64_decode("T=WE"), None, "padding must be a chunk suffix");
        assert_eq!(base64_decode("TWF"), None, "a triplet without padding is incomplete");
    }
}
