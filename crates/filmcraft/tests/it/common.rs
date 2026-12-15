//! Shared fixtures for the D00-04 / D04 acceptance tests: real media files on disk, a real
//! worker subprocess, and the baseline coordinated workspace (project + imported media + the
//! assembled A/B/C rough cut).

use std::path::{Path, PathBuf};

use effectcraft_filmcraft::binding::Manifest;
use effectcraft_filmcraft::process::{WorkerClient, WorkerProcess};
use serde_json::{Value, json};

/// The real worker binary cargo built for this package.
pub fn worker_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_effectcraft-filmcraft-worker"))
}

/// A test workspace: one temp dir split into a read root and a write root.
pub struct Workspace {
    pub dir: tempfile::TempDir,
    pub read: PathBuf,
    pub write: PathBuf,
}

impl Workspace {
    pub fn new(label: &str) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let read = dir.path().join(format!("{label}-read"));
        let write = dir.path().join(format!("{label}-write"));
        std::fs::create_dir_all(&read).expect("read root");
        std::fs::create_dir_all(&write).expect("write root");
        Workspace { dir, read, write }
    }

    /// A path inside the write root (for project files, staging, exports).
    pub fn out(&self, name: &str) -> PathBuf {
        self.write.join(name)
    }

    /// A path inside the read root (for media the tests author).
    pub fn media(&self, name: &str) -> PathBuf {
        self.read.join("media").join(name)
    }
}

/// The coordinated timeline over a live worker snapshot: the vector roles injected from the
/// baseline, the media fingerprints from the snapshot's media list, the manifest from the
/// snapshot's bindings.
pub fn coordinated_timeline(client: &WorkerClient, baseline: &Baseline, joint_revision: u64) -> (effectcraft_filmcraft::timeline::CoordinatedTimeline, Value) {
    use std::collections::BTreeMap;
    let mut snapshot = client.call("snapshot", &json!({})).expect("snapshot");
    let mut roles = serde_json::Map::new();
    for (role, ids) in &baseline.clips {
        roles.insert(role.clone(), json!(ids.clip));
    }
    snapshot["roles"] = Value::Object(roles);
    let fingerprints: BTreeMap<String, String> = snapshot["media"]
        .as_array()
        .expect("media list")
        .iter()
        .map(|m| (m["item"].as_str().expect("item").to_string(), m["sha256"].as_str().expect("sha").to_string()))
        .collect();
    let manifest: Manifest = serde_json::from_value(snapshot["bindings"].clone()).expect("manifest");
    let timeline = effectcraft_filmcraft::timeline::CoordinatedTimeline::from_snapshot(&snapshot, &manifest, joint_revision, fingerprints).expect("timeline");
    (timeline, snapshot)
}

/// A deterministic 1920 × 1080 PNG: the base color plus a distinct corner block per variant so
/// pixel checks can tell sources apart.
/// A PNG of the given size (a plain colour with no corner marker).
pub fn write_png_sized(path: &Path, size: (u32, u32), rgb: [u8; 3]) {
    std::fs::create_dir_all(path.parent().expect("png parent")).expect("png parent");
    let img = image::RgbImage::from_pixel(size.0, size.1, image::Rgb(rgb));
    img.save(path).expect("png write");
}

pub fn write_png(path: &Path, rgb: [u8; 3], marker: [u8; 3]) {
    std::fs::create_dir_all(path.parent().expect("png parent")).expect("png parent");
    let mut img = image::RgbImage::from_pixel(1920, 1080, image::Rgb(rgb));
    for y in 0..120 {
        for x in 0..120 {
            img.put_pixel(x, y, image::Rgb(marker));
        }
    }
    img.save(path).expect("png write");
}

/// The A01 baseline dialogue WAV (the host fixture's exact bytes: 48 kHz stereo, 384 000 samples
/// per channel, three ±8192 markers).
pub fn write_a01_wav(path: &Path) {
    std::fs::create_dir_all(path.parent().expect("wav parent")).expect("wav parent");
    std::fs::write(path, effectcraft_host::fixtures::a01_wav_bytes()).expect("a01 wav write");
}

/// A silent 8-second 48 kHz stereo WAV (the independent-music bed: a real file on a real second
/// audio track that contributes nothing, so the mix equals the dialogue baseline exactly).
pub fn write_silent_wav(path: &Path, seconds: u32) {
    std::fs::create_dir_all(path.parent().expect("wav parent")).expect("wav parent");
    let rate = 48_000u32;
    let channels = 2u16;
    let samples = (rate * seconds) as usize * usize::from(channels);
    let data_len = (samples * 2) as u32;
    let mut out: Vec<u8> = Vec::with_capacity(44 + samples * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend(std::iter::repeat_n(0u8, samples * 2));
    std::fs::write(path, out).expect("silent wav write");
}

/// Connect a real worker subprocess over the workspace roots.
pub fn connect(ws: &Workspace) -> (WorkerProcess, WorkerClient) {
    WorkerProcess::connect(&worker_binary(), std::slice::from_ref(&ws.read), std::slice::from_ref(&ws.write))
        .unwrap_or_else(|e| panic!("the worker must connect: {e}"))
}

/// The ids the assembled baseline answers with.
#[derive(Debug, Clone)]
pub struct Baseline {
    pub sequence: String,
    /// role → {clip, item}
    pub clips: std::collections::BTreeMap<String, ClipIds>,
    pub audio_clips: Vec<Value>,
    pub items: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct ClipIds {
    pub clip: String,
    pub item: String,
}

/// Build the full baseline workspace: media on disk, a connected worker, the created project,
/// the four imported media items and the assembled A/B/C rough cut with its two audio beds.
pub fn build_baseline(ws: &Workspace) -> (WorkerProcess, WorkerClient, Baseline) {
    let (proc, client) = connect(ws);
    write_png(&ws.media("source.png"), [210, 160, 60], [255, 255, 255]);
    write_png(&ws.media("tail.png"), [60, 160, 210], [255, 255, 255]);
    write_a01_wav(&ws.media("dialogue.wav"));
    write_silent_wav(&ws.media("music.wav"), 8);
    let created = client
        .call(
            "create",
            &json!({
                "name": "D04 Baseline",
                "width": 1920, "height": 1080,
                "fps_num": 30, "fps_den": 1,
                "frames": 240,
                "video_tracks": 1,
                "audio_tracks": 2,
                "sample_rate": 48000,
            }),
        )
        .expect("create");
    let sequence = created["sequence"].as_str().expect("sequence id").to_string();
    let imported = client
        .call(
            "import_media",
            &json!({"items": [
                {"role": "source", "path": ws.media("source.png").to_string_lossy()},
                {"role": "tail", "path": ws.media("tail.png").to_string_lossy()},
                {"role": "dialogue", "path": ws.media("dialogue.wav").to_string_lossy()},
                {"role": "music", "path": ws.media("music.wav").to_string_lossy()}
            ]}),
        )
        .expect("import_media");
    let mut items = std::collections::BTreeMap::new();
    for role in ["source", "tail", "dialogue", "music"] {
        items.insert(role.to_string(), imported["items"][role]["item"].as_str().expect("item id").to_string());
    }
    let assembled = client
        .call(
            "assemble_baseline",
            &json!({
                "sequence": sequence,
                "items": {"source": items["source"], "tail": items["tail"], "dialogue": items["dialogue"], "music": items["music"]},
            }),
        )
        .expect("assemble_baseline");
    let mut clips = std::collections::BTreeMap::new();
    for role in ["A", "B", "C"] {
        clips.insert(
            role.to_string(),
            ClipIds {
                clip: assembled["clips"][role]["clip"].as_str().expect("clip id").to_string(),
                item: assembled["clips"][role]["item"].as_str().expect("clip item").to_string(),
            },
        );
    }
    (proc, client, Baseline { sequence, clips, audio_clips: assembled["audio"].as_array().cloned().unwrap_or_default(), items })
}

/// The master-spec halo pair of the B-shot baseline: the right halo carries the scale curve and
/// the follow-hand trajectory (the precise-write target), the left halo is the same-named other
/// at 50 % opacity (the semi-transparent region the alpha checks need).
pub fn master_halo_specs() -> (effectcraft_filmcraft::master::HaloSpec, effectcraft_filmcraft::master::HaloSpec) {
    let right = effectcraft_filmcraft::master::HaloSpec {
        name: "right",
        color: [1.00, 0.76, 0.30],
        position: [1300.0, 540.0, 0.0],
        size: (480, 480),
        opacity: 100.0,
        scale_keys: vec![(30, [80.0, 80.0, 100.0]), (70, [120.0, 110.0, 90.0]), (110, [95.0, 105.0, 100.0])],
        position_keys: vec![(20, [1200.0, 600.0, 0.0]), (60, [1300.0, 540.0, 0.0]), (100, [1380.0, 500.0, 0.0]), (130, [1420.0, 560.0, 0.0])],
    };
    let left = effectcraft_filmcraft::master::HaloSpec {
        name: "left",
        color: [0.30, 0.76, 1.00],
        position: [600.0, 540.0, 0.0],
        size: (480, 480),
        opacity: 50.0,
        scale_keys: vec![(30, [90.0, 90.0, 100.0]), (120, [110.0, 110.0, 100.0])],
        position_keys: Vec::new(),
    };
    (right, left)
}

/// The B-shot master spec: 144 frames, source window [18, 162), probe layer origin at 6.
pub fn master_spec(ws: &Workspace) -> effectcraft_filmcraft::master::MasterSpec {
    let (right, left) = master_halo_specs();
    effectcraft_filmcraft::master::MasterSpec {
        width: 1920,
        height: 1080,
        fps: [30, 1],
        frames: 144,
        comp_origin: 18,
        plate: ws.media("source.png").to_string_lossy().into_owned(),
        halos: vec![right, left],
        probe_offset_frames: 6,
        comp_name: "B-shot",
    }
}

/// A fresh EC session for the coordinator-side flows (media import + the real exporter wired).
pub fn ec_session() -> effectcraft_engine::Session {
    effectcraft_host::session()
}

/// `sha256:<hex>` of a file, through the crate's own hasher.
pub fn file_hash(path: &Path) -> String {
    effectcraft_filmcraft::sha256::file(path).expect("file hash")
}
