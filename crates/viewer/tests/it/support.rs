//! Shared helpers for the D02 acceptance tests: a headless session with the D00-01 dual-halo
//! fixture loaded (the reproducible baseline A02/A03/A08 target), the fixture's real ids, and a
//! minimal TCP client for the viewer's length-prefixed JSON protocol.

use std::io::{BufReader, BufWriter, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use effectcraft_engine::Session;
use effectcraft_host::fixtures::{self, HaloFixture};
use effectcraft_project::{ItemId, LayerId, Uid};
use serde_json::{Value, json};

/// The dual-halo fixture's real ids (read from the generator, never a name or a list position).
pub struct Halo {
    pub comp: ItemId,
    pub background: LayerId,
    pub foreground: LayerId,
    pub halo_a: LayerId,
    pub halo_b: LayerId,
    /// The target halo's `transform/scale` and `transform/opacity` leaf uids and the second
    /// halo's `transform/scale` (D03 acceptance: the edit targets and the unchanged-ness proofs
    /// read them by identity).
    pub halo_a_scale: Uid,
    pub halo_a_opacity: Uid,
    pub halo_b_scale: Uid,
}

/// A headless session (the engine alone — the fixture is solids, so no media/expr/scripting is
/// wired) with the D00-01 no-audio dual-halo project loaded. Renders run through the real CPU
/// renderer, so every frame the tests assert on is a real engine picture.
pub fn halo_session() -> (Session, Halo) {
    halo_session_with(effectcraft_host::HeadlessConfig::minimal())
}

/// [`halo_session`] with the given wiring (the export acceptance wires the encoder, the
/// expression-dependency cases wire the expression host).
pub fn halo_session_with(config: effectcraft_host::HeadlessConfig) -> (Session, Halo) {
    let mut s = effectcraft_host::headless_session_with(config).0;
    let fx: HaloFixture = fixtures::halo_fixture(false).expect("the dual-halo fixture builds");
    let opacity = fx
        .project
        .comp(fx.comp)
        .and_then(|c| c.layer(fx.halo_a))
        .and_then(|l| l.props.prop("transform/opacity"))
        .map(|p| p.uid)
        .expect("the halo carries an opacity leaf");
    let halo = Halo {
        comp: fx.comp,
        background: fx.background,
        foreground: fx.foreground,
        halo_a: fx.halo_a,
        halo_b: fx.halo_b,
        halo_a_scale: fx.halo_a_scale,
        halo_a_opacity: opacity,
        halo_b_scale: fx.halo_b_scale,
    };
    s.replace_project(fx.project, None);
    (s, halo)
}

/// A fresh temporary directory for the save/reopen/export acceptance runs (the caller removes it
/// when done).
pub fn temp_dir(tag: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("effectcraft-d03-{tag}-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("the temporary directory is created");
    dir
}

/// The fixture comp's frame rate is 30 fps; the tick of comp frame `f`.
pub fn tick_of(frame: i64) -> effectcraft_engine::time::Tick {
    effectcraft_engine::time::FrameRate::FPS_30.tick_of(frame)
}

/// A minimal TCP client for the viewer's protocol: `[u32 len][json]` messages. `viewer.frame`
/// answers with a JSON header then the raw pixel bytes as a second message.
pub struct ViewerClient {
    reader: BufReader<TcpStream>,
    writer: BufWriter<TcpStream>,
    token: Option<String>,
}

impl ViewerClient {
    pub fn connect(addr: SocketAddr) -> std::io::Result<ViewerClient> {
        let stream = TcpStream::connect(addr)?;
        stream.set_read_timeout(Some(Duration::from_secs(60)))?;
        let reader = BufReader::new(stream.try_clone()?);
        let writer = BufWriter::new(stream);
        Ok(ViewerClient { reader, writer, token: None })
    }

    pub fn set_token(&mut self, token: &str) {
        self.token = Some(token.to_string());
    }

    /// Send a request and read its JSON response.
    pub fn call(&mut self, route: &str, params: Value, origin: &str) -> std::io::Result<Value> {
        self.send(route, params, origin)?;
        self.read_json()
    }

    /// Send a request without reading its response (the background-render disconnect test drops the
    /// socket right after).
    pub fn send_only(&mut self, route: &str, params: Value, origin: &str) -> std::io::Result<()> {
        self.send(route, params, origin)
    }

    /// Read one JSON message.
    pub fn read_json(&mut self) -> std::io::Result<Value> {
        let msg = self.read_msg()?;
        serde_json::from_slice(&msg).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    /// Send `viewer.frame` and read the JSON header then the pixel bytes. On a refusal (no pixels)
    /// the bytes are empty.
    pub fn call_frame(&mut self, route: &str, params: Value, origin: &str) -> std::io::Result<(Value, Vec<u8>)> {
        self.send(route, params, origin)?;
        let header = self.read_json()?;
        if is_error(&header) {
            return Ok((header, vec![]));
        }
        let pixels = self.read_msg()?;
        Ok((header, pixels))
    }

    fn send(&mut self, route: &str, params: Value, origin: &str) -> std::io::Result<()> {
        let req = json!({ "route": route, "params": params, "origin": origin, "token": self.token });
        let bytes = serde_json::to_vec(&req).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        write_msg(&mut self.writer, &bytes)?;
        self.writer.flush()
    }

    fn read_msg(&mut self) -> std::io::Result<Vec<u8>> {
        let mut len = [0u8; 4];
        self.reader.read_exact(&mut len)?;
        let n = u32::from_be_bytes(len) as usize;
        let mut buf = vec![0u8; n];
        self.reader.read_exact(&mut buf)?;
        Ok(buf)
    }
}

fn write_msg<W: Write>(w: &mut W, bytes: &[u8]) -> std::io::Result<()> {
    w.write_all(&(bytes.len() as u32).to_be_bytes())?;
    w.write_all(bytes)
}

/// Whether a response is an error (`{"ok": false, …}`).
pub fn is_error(v: &Value) -> bool {
    v.get("ok").and_then(Value::as_bool) == Some(false)
}
