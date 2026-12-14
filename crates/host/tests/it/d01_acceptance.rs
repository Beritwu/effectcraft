//! D01-07 native acceptance (docs/development/D01-native-sdk/README.md#d01-07) on the D00-01
//! reproducible baseline fixtures (docs/development/D00-baseline/README.md#d00-01): the S01–S06
//! and A01 headless paths run with the UI, the CLI and MCP shut off — this test binary links
//! none of them, and every session comes from `effectcraft_host::headless_session_with`.
//!
//! Covered here:
//! - the dual-halo fixture's determinism and structure (D00-01), the A01 WAV generator and its
//!   strict verifier with the three negative controls (A01),
//! - S01's capability reports (`CapabilityTable`, `CapabilityStatus`),
//! - S02 at undo depth 8: both 60-frame operations (the `[120,180)` XY × 1.2 interval multiply
//!   and the 60-key grouped write) each prove one plan submission, one native write transaction,
//!   zero legacy command dispatches, a full undo/redo round trip, 240-frame probes, ±1-tick
//!   boundaries and out-of-range key preservation,
//! - S06 + A01: the audio lifecycle — export before the edit, after the SDK edit and after a
//!   `.ecproj` save/reopen, every movie decoded back to the exact 48 kHz 16-bit stereo PCM, with
//!   the no-audio variant carrying no track,
//! - the 720-frame performance copy's structure (its edit correctness and timings are measured by
//!   `examples/d01_acceptance.rs`, the benchmark runner).
//!
//! The movie decode runs through the Rust reader (`effectcraft_media`'s probe and pool) always,
//! and through `ffprobe`/`ffmpeg` when the tools are present (`EFFECTCRAFT_FFPROBE` /
//! `EFFECTCRAFT_FFMPEG` override, then `PATH`); without them the ffmpeg section is reported as
//! not run (AGENTS.md Rule 15), and `EFFECTCRAFT_FFMPEG_REQUIRED` turns that into a failure.

use std::path::{Path, PathBuf};
use std::process::Command;

use effectcraft_contracts::ids::{CompId, LayerId as CLayerId, PropertyUid, RequestId};
use effectcraft_contracts::ops::{ChannelMask, KeyInterp, Target};
use effectcraft_contracts::receipt::EditStatus;
use effectcraft_contracts::refs::CapabilityId;
use effectcraft_contracts::samples::{AUDIO_BASELINE, benchmark_keys};
use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_engine::keyframe::{Interp, Value};
use effectcraft_engine::project::render_queue::{AudioFormat, AudioOutput, OutputFormat, OutputModule, RenderLog, RenderSettings, TimeSpan};
use effectcraft_engine::project::{ColorSpace, ItemId, ItemKind, LayerId, LayerSource, Project, Uid};
use effectcraft_engine::render::{RenderOpts, Renderer};
use effectcraft_engine::time::{FrameRate, Tick};
use effectcraft_engine::{Event, KeyRef, Session};
use effectcraft_host::fixtures::{self, A01_WAV_NAME, HALO_LAYER_NAME};
use serde_json::json;
use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The fixture's `.ecproj` JSON and its SHA-256: the reproducible-baseline digest (D00-01).
fn ecproj_sha(project: &Project) -> (String, String) {
    let json = fixtures::ecproj_json(project).expect("the fixture serialises to .ecproj");
    let sha = sha256_hex(json.as_bytes());
    (json, sha)
}

/// A fully wired headless session (no UI, no CLI, no MCP).
fn wired_session() -> Session {
    effectcraft_host::headless_session_with(effectcraft_host::HeadlessConfig::default()).0
}

fn target_of(comp: ItemId, layer: LayerId, prop: Uid) -> Target {
    Target::new(CompId::new(comp.0), CLayerId::new(layer.0), PropertyUid::new(prop))
}

fn fps30() -> FrameRate {
    FrameRate::FPS_30
}

fn tick_of(frame: i64) -> Tick {
    fps30().tick_of(frame)
}

/// The rendered bits of one comp frame at full resolution (the deterministic renderer).
fn frame_bits(s: &Session, comp: ItemId, frame: i64) -> Vec<u32> {
    let mut r = Renderer::new(&s.project, s.footage.as_ref(), RenderOpts { scale: 1.0, ..Default::default() });
    r.expr = s.expr.as_deref();
    let img = r.comp_frame(comp, tick_of(frame));
    img.data.iter().flat_map(|px| px.iter().map(|c| c.to_bits())).collect()
}

/// The keyed value of one property at one comp frame (engine evaluation, no modifiers).
fn keyed_at(s: &Session, comp: ItemId, layer: LayerId, prop: Uid, frame: i64) -> Value {
    let c = s.project.comp(comp).expect("comp");
    let l = c.layer(layer).expect("layer");
    let p = l.props.find(prop).expect("property");
    p.value_at(l.layer_time(tick_of(frame)))
}

fn components(v: &Value) -> [f64; 3] {
    let c = v.components();
    [c[0], c.get(1).copied().unwrap_or(0.0), c.get(2).copied().unwrap_or(0.0)]
}

/// The expected value along a piecewise-linear (tick, xyz) key curve, holding outside the first
/// and last key — the temporal linear interpolation the keyframe evaluation performs.
fn expect_curve(keys: &[(Tick, [f64; 3])], t: Tick) -> [f64; 3] {
    let Some(first) = keys.first() else { return [100.0, 100.0, 100.0] };
    if t <= first.0 {
        return first.1;
    }
    let Some(last) = keys.last() else { return first.1 };
    if t >= last.0 {
        return last.1;
    }
    let i = (1..keys.len()).find(|&i| t < keys[i].0).expect("t inside the curve");
    let (t0, v0) = (keys[i - 1].0, keys[i - 1].1);
    let (t1, v1) = (keys[i].0, keys[i].1);
    let x = (t.0 as f64 - t0.0 as f64) / (t1.0 as f64 - t0.0 as f64);
    [v0[0] + (v1[0] - v0[0]) * x, v0[1] + (v1[1] - v0[1]) * x, v0[2] + (v1[2] - v0[2]) * x]
}

fn assert_close(got: &[f64; 3], want: &[f64; 3], what: &str) {
    for k in 0..3 {
        assert!((got[k] - want[k]).abs() < 1e-9, "{what}: component {k} is {}, expected {want:?}", got[k]);
    }
}

/// A tool's path: the `EFFECTCRAFT_FFPROBE`/`EFFECTCRAFT_FFMPEG` override, then `PATH`.
fn tool(binary: &str, env: &str) -> Option<PathBuf> {
    if let Ok(p) = std::env::var(env) {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(binary)).find(|p| p.is_file())
}

fn ffprobe() -> Option<PathBuf> {
    tool("ffprobe", "EFFECTCRAFT_FFPROBE")
}

fn ffmpeg() -> Option<PathBuf> {
    tool("ffmpeg", "EFFECTCRAFT_FFMPEG")
}

/// The headless lossless export: `OutputFormat::Uncompressed` MOV, 48 kHz 16-bit stereo PCM when
/// `audio`, no track otherwise, over the comp's whole length at full resolution.
fn export_uncompressed(s: &mut Session, dir: &Path, name: &str, audio: bool) -> effectcraft_export::Report {
    let settings = RenderSettings { time_span: TimeSpan::LengthOfComp, resolution: 1.0, motion_blur: false, ..Default::default() };
    let mut output = OutputModule::for_format(OutputFormat::Uncompressed);
    output.audio = if audio { AudioOutput::On } else { AudioOutput::Off };
    output.audio_sample_rate = 48_000;
    output.audio_channels = 2;
    output.audio_format = AudioFormat::S16;
    let path = dir.join(name);
    let path_str = path.to_string_lossy().into_owned();
    let job = effectcraft_export::Job {
        project: &s.project,
        footage: s.footage.as_ref(),
        expr: s.expr.as_deref(),
        accel: None,
        comp: s.active_comp_id().expect("the fixture's comp is active"),
        settings: &settings,
        output: &output,
        path: &path_str,
        sink: None,
        nested_switches: false,
        options: effectcraft_export::JobOptions { log: RenderLog::ErrorsOnly, label: format!("D01-07 {name}"), ..Default::default() },
    };
    effectcraft_export::export(&job, &mut |_| true).unwrap_or_else(|e| panic!("the {name} export failed: {e}"))
}

/// The movie's audio through the Rust reader: probe, then the media pool's sample-exact decode
/// re-quantised to i16 the way the movie encoder wrote it.
fn rust_reader_audio(mov: &Path) -> Vec<i16> {
    let probed = effectcraft_media::probe(mov.to_string_lossy().as_ref()).expect("the movie probes");
    let pool = effectcraft_media::MediaPool::new();
    let samples = pool.audio_samples(&probed, Tick::ZERO, AUDIO_BASELINE.samples_per_channel as usize, AUDIO_BASELINE.sample_rate);
    samples.iter().map(|v| (v * 32767.0).round() as i16).collect()
}

/// One exported movie's structure: the Rust reader always (probe, size, duration, rate, audio
/// presence, and for an audio track its exact samples), `ffprobe`/`ffmpeg` when the tools are
/// present (packet count, stream geometry, frame rate, and the decoded PCM).
fn verify_movie(mov: &Path, audio_expected: bool, index: usize) {
    let probed = effectcraft_media::probe(mov.to_string_lossy().as_ref()).unwrap_or_else(|e| panic!("movie {index}: probe failed: {e}"));
    assert_eq!((probed.width, probed.height), (AUDIO_BASELINE.width, AUDIO_BASELINE.height), "movie {index}");
    assert_eq!(probed.has_audio, audio_expected, "movie {index}: has_audio");
    assert!((probed.duration.seconds() - 8.0).abs() < 1e-6, "movie {index}: duration {:?}", probed.duration);
    assert_eq!(probed.frame_rate, fps30(), "movie {index}: frame rate");
    let pcm = rust_reader_audio(mov);
    if audio_expected {
        fixtures::verify_a01_pcm(&pcm).unwrap_or_else(|e| panic!("movie {index} rust reader: {e}"));
    } else {
        assert!(pcm.iter().all(|&s| s == 0), "movie {index}: the absent track decodes silent");
    }

    let Some(probe_bin) = ffprobe() else {
        eprintln!("ffprobe not found (set EFFECTCRAFT_FFPROBE): movie {index} container checks not run on this machine");
        if std::env::var_os("EFFECTCRAFT_FFMPEG_REQUIRED").is_some() {
            panic!("EFFECTCRAFT_FFMPEG_REQUIRED is set but ffprobe is missing");
        }
        return;
    };
    let out = Command::new(&probe_bin)
        .args(["-v", "error", "-count_packets", "-print_format", "json", "-show_streams", mov.to_string_lossy().as_ref()])
        .output()
        .unwrap_or_else(|e| panic!("ffprobe {index}: {e}"));
    assert!(out.status.success(), "ffprobe {index}: {}", String::from_utf8_lossy(&out.stderr));
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).expect("ffprobe json");
    let streams = info["streams"].as_array().expect("streams");
    let video = streams.iter().find(|s| s["codec_type"] == "video").expect("a video stream");
    assert_eq!(video["width"].as_u64(), Some(AUDIO_BASELINE.width.into()), "movie {index}");
    assert_eq!(video["height"].as_u64(), Some(AUDIO_BASELINE.height.into()), "movie {index}");
    assert_eq!(video["avg_frame_rate"].as_str(), Some("30/1"), "movie {index}: {}", video["avg_frame_rate"]);
    // ffprobe reports the packet count as a JSON string.
    let packets = video["nb_read_packets"].as_str().and_then(|s| s.parse::<u64>().ok()).or_else(|| video["nb_read_packets"].as_u64());
    assert_eq!(packets, Some(240), "movie {index}: {} packets", video["nb_read_packets"]);
    let audios: Vec<_> = streams.iter().filter(|s| s["codec_type"] == "audio").collect();
    if !audio_expected {
        assert!(audios.is_empty(), "movie {index}: the no-audio export invented {} audio track(s)", audios.len());
        return;
    }
    assert_eq!(audios.len(), 1, "movie {index}: one audio track");
    assert_eq!(audios[0]["sample_rate"].as_str(), Some("48000"), "movie {index}");
    assert_eq!(audios[0]["channels"].as_u64(), Some(2), "movie {index}");
    // ffmpeg: decode the track to raw s16le and verify every sample.
    let Some(ffmpeg_bin) = ffmpeg() else {
        eprintln!("ffmpeg not found (set EFFECTCRAFT_FFMPEG): movie {index} PCM decode not run on this machine");
        if std::env::var_os("EFFECTCRAFT_FFMPEG_REQUIRED").is_some() {
            panic!("EFFECTCRAFT_FFMPEG_REQUIRED is set but ffmpeg is missing");
        }
        return;
    };
    let raw = mov.with_extension("raw");
    let st = Command::new(&ffmpeg_bin)
        .args(["-v", "error", "-y", "-i", mov.to_string_lossy().as_ref(), "-map", "0:a:0", "-f", "s16le", "-acodec", "copy", raw.to_string_lossy().as_ref()])
        .status()
        .unwrap_or_else(|e| panic!("ffmpeg {index}: {e}"));
    assert!(st.success(), "ffmpeg {index}");
    let bytes = std::fs::read(&raw).expect("read the decoded PCM");
    std::fs::remove_file(&raw).ok();
    assert_eq!(bytes.len(), 384_000 * 2 * 2, "movie {index}: {} decoded bytes", bytes.len());
    let pcm: Vec<i16> = bytes.as_chunks::<2>().0.iter().map(|p| i16::from_le_bytes([p[0], p[1]])).collect();
    fixtures::verify_a01_pcm(&pcm).unwrap_or_else(|e| panic!("movie {index} ffmpeg decode: {e}"));
}

// ---------------------------------------------------------------------------
// D00-01: the dual-halo fixture
// ---------------------------------------------------------------------------

/// D00-01: the 240-frame dual-halo project regenerates byte-identically, carries every required
/// element (full-frame background, occluding foreground, two same-named halos with distinct ids,
/// the offset layer's scale curve and follow-hand trajectory), the two halos partially overlap at
/// comp frame 126, and the color settings are the fixed sRGB ones.
#[test]
fn d00_01_dual_halo_fixture_is_deterministic_and_complete() {
    let fx = fixtures::halo_fixture(false).expect("the no-audio fixture builds");
    let (json_a, sha_a) = ecproj_sha(&fx.project);
    let again = fixtures::halo_fixture(false).expect("the no-audio fixture builds again");
    let (json_b, sha_b) = ecproj_sha(&again.project);
    assert_eq!((&json_a, &sha_a), (&json_b, &sha_b), "the generator is deterministic: two builds differ");
    println!("D00-01 halo_240_no_audio ecproj sha256 = {sha_a} ({} bytes)", json_a.len());

    assert_comp_and_stack(&fx);
    assert_halo_curves(&fx);
    assert_frame_126_geometry(&fx);

    // The no-audio variant carries no audio layer and no footage.
    assert!(fx.audio_layer.is_none() && fx.audio_item.is_none());
    assert!(!fx.project.items.values().any(|i| matches!(i.kind, ItemKind::Footage(_))), "no footage in the no-audio variant");

    // The audio variant adds the A01 WAV as an audio-only layer: relative path, audible, never drawn.
    let au = fixtures::halo_fixture(true).expect("the audio fixture builds");
    let (_, sha_audio) = ecproj_sha(&au.project);
    println!("D00-01 halo_240_a01_audio ecproj sha256 = {sha_audio}");
    assert_ne!(sha_a, sha_audio, "the audio variant is a different project");
    let audio_layer = au.audio_layer.expect("the audio variant has the layer");
    let al = au.project.comp(au.comp).unwrap().layer(audio_layer).expect("audio layer");
    assert!(!al.switches.video, "the audio layer never draws");
    assert!(al.switches.audio, "the audio layer is audible");
    let item = au.project.item(au.audio_item.expect("the audio item")).expect("item");
    let ItemKind::Footage(f) = &item.kind else { panic!("footage item") };
    assert_eq!(f.path, A01_WAV_NAME, "the WAV path is the fixture-relative name");
    assert!(f.has_audio && !f.has_video && !f.missing);
    assert_eq!(f.duration, tick_of(AUDIO_BASELINE.frames));
}

/// The comp geometry, the fixed sRGB settings, the two same-named halos with distinct ids, the
/// stack order (Foreground, Halo A, Halo B, Background) and the full-frame background span.
fn assert_comp_and_stack(fx: &fixtures::HaloFixture) {
    let comp = fx.project.comp(fx.comp).expect("comp");
    assert_eq!((comp.width, comp.height), (AUDIO_BASELINE.width, AUDIO_BASELINE.height));
    assert_eq!(comp.frame_rate, fps30());
    assert_eq!(comp.duration, tick_of(AUDIO_BASELINE.frames), "240 frames at 30 fps");
    assert_eq!(fx.project.settings.working_space, Some(ColorSpace::Srgb), "fixed sRGB working space");
    assert_eq!(fx.project.settings.output_space, Some(ColorSpace::Srgb), "fixed sRGB output space");
    let halos: Vec<_> = comp.layers.iter().filter(|l| l.name == HALO_LAYER_NAME).collect();
    assert_eq!(halos.len(), 2, "exactly two layers named `{HALO_LAYER_NAME}`");
    assert_ne!(halos[0].id, halos[1].id, "the halos have distinct ids");
    assert_eq!(halos[0].id, fx.halo_a);
    assert_eq!(halos[1].id, fx.halo_b);
    let order: Vec<LayerId> = comp.layers.iter().map(|l| l.id).collect();
    let pos_of = |id: LayerId| order.iter().position(|&l| l == id).expect("layer in the stack");
    assert!(pos_of(fx.foreground) < pos_of(fx.halo_a), "the foreground occludes: above Halo A");
    assert!(pos_of(fx.halo_a) < pos_of(fx.halo_b) && pos_of(fx.halo_b) < pos_of(fx.background), "the stack is Foreground, Halo A, Halo B, Background");
    let bg = comp.layer(fx.background).expect("background");
    assert_eq!((bg.in_point, bg.out_point), (Tick::ZERO, comp.duration), "the background spans [0, 240)");
    let bg_rect = layer_rect(&fx.project, fx.background, 0);
    assert!(bg_rect.0 <= 0.0 && bg_rect.1 <= 0.0 && bg_rect.2 >= 1920.0 && bg_rect.3 >= 1080.0, "the background covers the frame: {bg_rect:?}");
}

/// Halo A's non-zero layer offset, scale keyframe curve and follow-hand trajectory; Halo B's
/// slower breathing curve and static position.
fn assert_halo_curves(fx: &fixtures::HaloFixture) {
    let comp = fx.project.comp(fx.comp).expect("comp");
    let a = comp.layer(fx.halo_a).expect("halo A");
    assert_eq!(a.start_time, tick_of(fixtures::HALO_A_OFFSET_FRAMES), "Halo A sits on a non-zero layer offset");
    assert_eq!(a.in_point, a.start_time);
    let a_scale = a.props.find(fx.halo_a_scale).expect("scale");
    let want_scale: Vec<(Tick, [f64; 3])> = fixtures::HALO_A_SCALE_KEYS.iter().map(|&(f, v)| (tick_of(f - fixtures::HALO_A_OFFSET_FRAMES), v)).collect();
    assert_eq!(a_scale.keys.len(), want_scale.len());
    for (k, (t, v)) in a_scale.keys.iter().zip(&want_scale) {
        assert_eq!(k.time, *t, "scale key time");
        assert_eq!(&components(&k.value), v, "scale key value");
        assert_eq!((k.in_interp, k.out_interp), (Interp::Linear, Interp::Linear));
    }
    let a_pos = a.props.find(fx.halo_a_position).expect("position");
    let want_pos: Vec<(Tick, [f64; 3])> = fixtures::HALO_A_POSITION_KEYS.iter().map(|&(f, v)| (tick_of(f - fixtures::HALO_A_OFFSET_FRAMES), v)).collect();
    assert_eq!(a_pos.keys.len(), want_pos.len(), "the follow-hand trajectory has its keys");
    for (k, (t, v)) in a_pos.keys.iter().zip(&want_pos) {
        assert_eq!(k.time, *t);
        assert_eq!(&components(&k.value), v);
    }
    let b = comp.layer(fx.halo_b).expect("halo B");
    assert_eq!(b.start_time, Tick::ZERO, "Halo B has no offset");
    let b_scale = b.props.find(fx.halo_b_scale).expect("scale");
    assert_eq!(b_scale.keys.len(), 2);
    assert_eq!(b_scale.keys[0].time, tick_of(30));
    assert_eq!(b_scale.keys[1].time, tick_of(200));
}

/// The two halos partially overlap at comp frame 126, and the foreground crosses the bottom of
/// both while the top of the frame stays visible.
fn assert_frame_126_geometry(fx: &fixtures::HaloFixture) {
    let ra = layer_rect(&fx.project, fx.halo_a, 126);
    let rb = layer_rect(&fx.project, fx.halo_b, 126);
    let ix = ra.2.min(rb.2) - ra.0.max(rb.0);
    let iy = ra.3.min(rb.3) - ra.1.max(rb.1);
    assert!(ix > 0.0 && iy > 0.0, "the halos overlap at frame 126: {ra:?} vs {rb:?}");
    assert!(!contains(ra, rb) && !contains(rb, ra), "the overlap is partial: {ra:?} vs {rb:?}");
    println!("D00-01 frame-126 halo rects: A {ra:?} B {rb:?} overlap {ix:.1}×{iy:.1} px");
    let rf = layer_rect(&fx.project, fx.foreground, 126);
    assert!(rf.1 < ra.3 && rf.3 > ra.1, "the foreground crosses Halo A: {rf:?} vs {ra:?}");
    assert!(rf.1 < rb.3 && rf.3 > rb.1, "the foreground crosses Halo B: {rf:?} vs {rb:?}");
    assert!(rf.1 > 0.0 && rf.3 < 1080.0, "the foreground occludes only part of the frame: {rf:?}");
}

/// A layer's drawn rectangle at one comp frame: its solid size around the evaluated position,
/// scaled by the evaluated (percent) scale about its center anchor.
fn layer_rect(project: &Project, layer: LayerId, frame: i64) -> (f64, f64, f64, f64) {
    let comp = project.comps().next().map(|(_, c)| c).expect("comp");
    let l = comp.layer(layer).expect("layer");
    let t = tick_of(frame);
    let pos = components(&l.props.prop("transform/position").expect("position").value_at(l.layer_time(t)));
    let scale = components(&l.props.prop("transform/scale").expect("scale").value_at(l.layer_time(t)));
    let (w, h) = match &l.source {
        LayerSource::Solid { item } => match project.item(*item).map(|i| &i.kind) {
            Some(ItemKind::Solid(solid)) => (solid.width as f64, solid.height as f64),
            _ => (0.0, 0.0),
        },
        _ => (0.0, 0.0),
    };
    let hw = w / 2.0 * scale[0] / 100.0;
    let hh = h / 2.0 * scale[1] / 100.0;
    (pos[0] - hw, pos[1] - hh, pos[0] + hw, pos[1] + hh)
}

fn contains(outer: (f64, f64, f64, f64), inner: (f64, f64, f64, f64)) -> bool {
    inner.0 >= outer.0 && inner.1 >= outer.1 && inner.2 <= outer.2 && inner.3 <= outer.3
}

// ---------------------------------------------------------------------------
// A01: the WAV generator, the verifier and the negative controls
// ---------------------------------------------------------------------------

/// A01: the generated WAV is exactly the contract's track — 48 kHz, 16-bit signed, stereo,
/// 384 000 samples per channel, three ±8192 markers on their own channels, silence elsewhere —
/// and the strict verifier accepts it.
#[test]
fn a01_wav_generator_matches_the_contract_and_verifies_sample_exact() {
    let bytes = fixtures::a01_wav_bytes();
    assert_eq!(bytes.len(), 44 + AUDIO_BASELINE.samples_per_channel as usize * 2 * 2, "the canonical 44-byte header over 1 536 000 data bytes");
    let report = fixtures::verify_a01_wav(&bytes).expect("the generated WAV verifies");
    assert_eq!(report, fixtures::A01WavReport { format: 1, channels: 2, sample_rate: 48_000, bits: 16, samples: 768_000, expected_samples: 768_000 });

    let pcm = fixtures::a01_pcm_samples();
    assert_eq!(pcm.len(), AUDIO_BASELINE.samples_per_channel as usize * 2, "384 000 samples per channel");
    // 1600 samples per 30 fps video frame; each marker starts on its frame boundary.
    for &(frame, channel, first, count) in &AUDIO_BASELINE.markers {
        assert_eq!(first, frame as u32 * AUDIO_BASELINE.samples_per_frame);
        assert_eq!(count, 480);
        let at = |s: u32| pcm[(first + s) as usize * 2 + channel as usize];
        let other = pcm[(first) as usize * 2 + (1 - channel) as usize];
        let side = if channel == 0 { "left" } else { "right" };
        assert_eq!(at(0), 8192, "marker at frame {frame}: first sample +8192 on the {side}");
        assert_eq!(at(239), 8192, "marker at frame {frame}: sample 239 +8192");
        assert_eq!(at(240), -8192, "marker at frame {frame}: sample 240 −8192");
        assert_eq!(at(479), -8192, "marker at frame {frame}: last sample −8192");
        assert_eq!(other, 0, "marker at frame {frame}: the other channel stays silent");
    }
    // Silence everywhere outside the three markers.
    for (i, &s) in pcm.iter().enumerate() {
        let per_channel = (i / 2) as u32;
        let channel = (i % 2) as u8;
        if fixtures::expected_sample(channel, per_channel) == 0 {
            assert_eq!(s, 0, "sample {i} outside the markers is silent");
        }
    }
    println!("A01 wav sha256 = {}", sha256_hex(&bytes));
}

/// A01's negative controls: a missing marker, a left/right swap and a one-frame (1600-sample)
/// global drift are each detected by the strict verifier.
#[test]
fn a01_negative_controls_are_refused_by_the_verifier() {
    let good = fixtures::a01_pcm_samples();
    fixtures::verify_a01_pcm(&good).expect("the contract track verifies");

    // 1. A missing marker: the frame-126 right marker zeroed out.
    let mut missing = good.clone();
    for k in 0..480u32 {
        missing[(201_600 + k) as usize * 2 + 1] = 0;
    }
    let e = fixtures::verify_a01_pcm(&missing).expect_err("a missing marker must fail");
    assert!(e.contains("expected 8192"), "{e}");

    // 2. A left/right swap: every sample moves to the other channel.
    let mut swapped = good.clone();
    for i in (0..swapped.len()).step_by(2) {
        swapped.swap(i, i + 1);
    }
    let e = fixtures::verify_a01_pcm(&swapped).expect_err("an L/R swap must fail");
    assert!(e.contains("channel left"), "{e}");

    // 3. A one-frame (1600 samples per channel) global drift: silence prepended, tail dropped.
    let shift = AUDIO_BASELINE.samples_per_frame as usize * 2;
    let mut drifted = vec![0i16; good.len()];
    drifted[shift..].copy_from_slice(&good[..good.len() - shift]);
    let e = fixtures::verify_a01_pcm(&drifted).expect_err("a one-frame drift must fail");
    assert!(e.contains("expected 8192"), "{e}");

    // The same mutations of the WAV file fail the file verifier too (count included).
    let mut missing_wav = fixtures::a01_wav_bytes();
    let data_at = 44 + (201_600usize * 2 + 1) * 2;
    missing_wav[data_at] = 0;
    missing_wav[data_at + 1] = 0;
    assert!(fixtures::verify_a01_wav(&missing_wav).is_err(), "the file verifier catches the missing marker");
    let mut short = fixtures::a01_wav_bytes();
    short.truncate(short.len() - 4);
    assert!(fixtures::verify_a01_wav(&short).is_err(), "the file verifier catches a wrong sample count");
}

// ---------------------------------------------------------------------------
// D01-07 S01: the capability reports
// ---------------------------------------------------------------------------

/// S01: with the UI, the CLI and the MCP shut off, the headless session reports what it really
/// has: `CapabilityStatus` for the host wiring, the typed `CapabilityTable` for the SDK — every
/// unavailable capability with its reason, never a silent fallback (AGENTS.md Rule 15).
#[test]
fn d01_07_s01_headless_capabilities_are_reported_truthfully() {
    assert_minimal_config_disabled();
    assert_default_wiring_and_sdk_table();
}

/// The minimal wiring: every capability disabled with a reason, and the session still renders.
fn assert_minimal_config_disabled() {
    let (mut s_min, status_min) = effectcraft_host::headless_session_with(effectcraft_host::HeadlessConfig::minimal());
    assert!(!status_min.is_full());
    assert_eq!(status_min.unavailable().len(), 6, "all six capabilities are reported unavailable");
    for (name, state) in status_min.all() {
        match state {
            effectcraft_host::CapabilityState::Disabled { reason } => assert!(!reason.is_empty(), "{name} has a reason"),
            other => panic!("{name} is not disabled under the minimal config: {other:?}"),
        }
    }
    // The session still runs: a comp and a render work without any optional capability.
    s_min.replace_project(fixtures::halo_fixture(false).expect("fixture").project, None);
    let bits = frame_bits(&s_min, s_min.active_comp_id().expect("comp"), 126);
    assert!(!bits.is_empty() && bits.iter().any(|&b| b != 0), "the minimal session renders");
}

/// The full wiring: the compiled-in capabilities are enabled; the machine-dependent ones are
/// enabled or missing — each state carries its reason. The typed SDK's capability table reports
/// the native operations available and everything else refused with a reason.
fn assert_default_wiring_and_sdk_table() {
    let (mut s, status) = effectcraft_host::headless_session_with(effectcraft_host::HeadlessConfig::default());
    for (name, state) in
        [("media_import", &status.media_import), ("expressions", &status.expressions), ("scripting", &status.scripting), ("export", &status.export)]
    {
        assert!(matches!(state, effectcraft_host::CapabilityState::Enabled), "{name} is wired: {state:?}");
    }
    for (name, state) in [("wasm_plugins", &status.wasm_plugins), ("external_helpers", &status.external_helpers)] {
        match state {
            effectcraft_host::CapabilityState::Enabled => {}
            effectcraft_host::CapabilityState::Missing { reason } => assert!(!reason.is_empty(), "{name} says why"),
            other => panic!("{name} is neither enabled nor missing: {other:?}"),
        }
    }
    // The session's own wiring reads the same.
    let from_fields = effectcraft_host::capability_status(&s);
    assert!(matches!(from_fields.media_import, effectcraft_host::CapabilityState::Enabled));
    assert!(matches!(from_fields.expressions, effectcraft_host::CapabilityState::Enabled));
    assert!(matches!(from_fields.scripting, effectcraft_host::CapabilityState::Enabled));
    assert!(matches!(from_fields.export, effectcraft_host::CapabilityState::Enabled));
    assert_native_capabilities(&mut s);
    assert!(!s.session_id.0.is_empty(), "the session has an identity");
    assert!(s.project_epoch.get() >= 1);
}

/// The typed SDK's capability table on a wired session: the native operations available; the
/// host-dependent ones report what the session really has; everything else refused with a reason.
fn assert_native_capabilities(s: &mut Session) {
    let table = s.sdk().capabilities();
    for id in
        [CapabilityId::BatchRead, CapabilityId::Preview, CapabilityId::Apply, CapabilityId::Undo, CapabilityId::IntervalModifier, CapabilityId::GroupedKeys]
    {
        assert!(table.is_available(id), "{id:?} is available on the headless session");
    }
    assert_eq!(table.is_available(CapabilityId::Expressions), s.expr.is_some(), "expressions report the linked host");
    assert_eq!(table.is_available(CapabilityId::FinalExport), s.exporter.is_some(), "export reports the wired encoder");
    assert_eq!(table.is_available(CapabilityId::GpuRender), s.accel.is_some(), "GPU reports the attached accelerator");
    for id in [
        CapabilityId::TimeRemap,
        CapabilityId::FrameDelivery,
        CapabilityId::Picking,
        CapabilityId::SelectionRefs,
        CapabilityId::CodeMode,
        CapabilityId::McpAdapter,
        CapabilityId::CliAdapter,
        CapabilityId::FcWorker,
        CapabilityId::Commercial,
    ] {
        let c = table.get(id).unwrap_or_else(|| panic!("{id:?} is reported"));
        assert!(!c.available, "{id:?} is unavailable");
        assert!(c.reason.as_ref().is_some_and(|r| !r.is_empty()), "{id:?} says why");
    }
}

// ---------------------------------------------------------------------------
// D01-07 S02: undo depth 8, both 60-frame operations
// ---------------------------------------------------------------------------

/// S02 operation A at undo depth 8: the `[120,180)` XY × 1.2 interval multiply on the first
/// halo's scale is one plan submission and one native write transaction — one revision bump, one
/// history step, one `ProjectChanged`, zero legacy command dispatches — with the playhead at 120
/// and out-of-range keys selected. All 240 frames probe to the keyed value times 1.2 inside the
/// range and the keyed value outside, the ±1-tick boundaries hold, the raw keys and their
/// metadata are untouched, and one undo/redo round trip restores each state exactly.
#[test]
fn d01_07_s02_undo_depth_eight_interval_multiply_round_trip() {
    let fx = fixtures::halo_fixture(false).expect("fixture");
    let mut s = wired_session();
    s.prefs.general.undo_levels = 8;
    s.replace_project(fx.project.clone(), None);
    assert!(s.journal.is_empty(), "the fixture load dispatches no command");
    let target = target_of(fx.comp, fx.halo_a, fx.halo_a_scale);
    select_out_of_range_keys(&mut s, &fx);
    let pre = multiply_pre_edit(&s, &fx);
    s.drain_events();
    let receipt = commit_multiply(&mut s, &target);
    assert_multiply_transaction(&s, &receipt, &pre);
    assert_multiply_probe(&mut s, &target, &pre);
    assert_multiply_tick_boundaries(&s, &fx);
    assert_multiply_undo_redo(&mut s, &target, &receipt, &pre);
}

/// The pre-edit state the multiply is checked against: every frame's keyed value and the raw
/// keys with their metadata.
struct MultiplyPre {
    keyed: Vec<[f64; 3]>,
    keys: Vec<(Tick, Value, Interp, Interp, bool, u8, bool)>,
    revision: u64,
    history: usize,
}

/// S03's setup: the playhead at frame 120, the out-of-range keys of the target selected.
fn select_out_of_range_keys(s: &mut Session, fx: &fixtures::HaloFixture) {
    s.state.times.insert(fx.comp, tick_of(120));
    let scale_keys: Vec<Tick> = {
        let l = s.project.comp(fx.comp).unwrap().layer(fx.halo_a).unwrap();
        l.props.find(fx.halo_a_scale).unwrap().keys.iter().map(|k| k.time).collect()
    };
    let inside = |t: Tick| t >= tick_of(120) && t < tick_of(180);
    s.state.selected_keys = scale_keys.iter().filter(|t| !inside(**t)).map(|&t| KeyRef { layer: fx.halo_a, prop: fx.halo_a_scale, time: t }).collect();
    assert!(!s.state.selected_keys.is_empty(), "out-of-range keys are selected");
}

fn multiply_pre_edit(s: &Session, fx: &fixtures::HaloFixture) -> MultiplyPre {
    let keyed: Vec<[f64; 3]> = (0..240).map(|f| components(&keyed_at(s, fx.comp, fx.halo_a, fx.halo_a_scale, f))).collect();
    let keys = {
        let l = s.project.comp(fx.comp).unwrap().layer(fx.halo_a).unwrap();
        let p = l.props.find(fx.halo_a_scale).unwrap();
        p.keys.iter().map(|k| (k.time, k.value.clone(), k.in_interp, k.out_interp, k.muted, k.label, k.roving)).collect()
    };
    MultiplyPre { keyed, keys, revision: s.revision, history: s.history.undo.len() }
}

/// One plan, one native transaction: the `[120,180)` XY × 1.2 multiply on the first halo's scale.
fn commit_multiply(s: &mut Session, target: &effectcraft_contracts::ops::Target) -> effectcraft_contracts::receipt::EditReceipt {
    s.sdk()
        .edit()
        .request(RequestId::new("d01-07-s02-a"))
        .target(target.clone())
        .multiply(CompFrameRange::new(120, 180).expect("range"), ChannelMask::XY, 1.2, false)
        .commit()
        .expect("the multiply commits")
}

/// The transaction proof: one revision bump, one history step, one `ProjectChanged`, zero legacy
/// command dispatches, and the receipt naming the published change.
fn assert_multiply_transaction(s: &Session, receipt: &effectcraft_contracts::receipt::EditReceipt, pre: &MultiplyPre) {
    assert_eq!(receipt.status, EditStatus::Applied);
    assert_eq!(receipt.request_id, RequestId::new("d01-07-s02-a"));
    assert_eq!((receipt.before.get(), receipt.after.get()), (pre.revision, pre.revision + 1), "one revision bump");
    assert_eq!(s.revision, pre.revision + 1);
    assert_eq!(s.history.undo.len(), pre.history + 1, "one history step");
    assert_eq!(s.history.undo.last().map(|(l, _)| l.as_str()), Some("SDK Edit"));
    assert!(s.journal.is_empty(), "zero legacy command dispatches");
    assert!(s.history.undo.len() <= 8, "the undo depth stays 8");
    let changed = s.events.iter().filter(|e| matches!(e, Event::ProjectChanged { revision } if *revision == s.revision)).count();
    assert_eq!(changed, 1, "one ProjectChanged");
    assert_eq!(receipt.changes.len(), 1);
    assert_eq!(receipt.changes[0].operations, 1);
    assert_eq!(receipt.undo.as_ref().expect("undo reference").label, "SDK Edit");
}

/// The 240-frame probe through the SDK snapshot: the effective value is the keyed value × 1.2
/// (XY) inside the range and the keyed value outside; the raw keys keep time, value,
/// interpolation, mute, label and roving (out-of-range key preservation); the modifier is the
/// one committed, on composition ticks, XY only.
fn assert_multiply_probe(s: &mut Session, target: &effectcraft_contracts::ops::Target, pre: &MultiplyPre) {
    for f in 0..240i64 {
        let snap = s.sdk().snapshot_property(target, CompFrame(f)).expect("snapshot");
        let k = pre.keyed[f as usize];
        let want = if (120..180).contains(&f) { [k[0] * 1.2, k[1] * 1.2, k[2]] } else { k };
        assert_eq!(&components(&snap.effective), &want, "frame {f}: effective {:?}, expected {want:?}", components(&snap.effective));
        assert_eq!(snap.raw_keys.len(), pre.keys.len(), "frame {f}: the key count is unchanged");
    }
    let snap = s.sdk().snapshot_property(target, CompFrame(150)).expect("snapshot");
    let keys_after: Vec<(Tick, Value, KeyInterp, KeyInterp, bool, u8, bool)> =
        snap.raw_keys.iter().map(|k| (k.time.0, k.value.clone(), k.in_interp, k.out_interp, k.muted, k.label, k.roving)).collect();
    let keys_before: Vec<(Tick, Value, KeyInterp, KeyInterp, bool, u8, bool)> =
        pre.keys.iter().map(|(t, v, i, o, m, l, r)| (*t, v.clone(), contract_interp(*i), contract_interp(*o), *m, *l, *r)).collect();
    assert_eq!(keys_after, keys_before, "the keys are untouched");
    assert_eq!(snap.modifiers.len(), 1, "one modifier");
    assert_eq!((snap.modifiers[0].start.0, snap.modifiers[0].end.0), (tick_of(120).0, tick_of(180).0));
    assert_eq!(snap.modifiers[0].channels, ChannelMask::XY);
    assert_eq!(snap.modifiers[0].factor, 1.2);
}

/// The ±1-tick boundaries: one tick before the range keeps the keyed value, the range's first and
/// last ticks carry the factor, one tick past the end keeps the keyed value.
fn assert_multiply_tick_boundaries(s: &Session, fx: &fixtures::HaloFixture) {
    let eff_tick = |t: Tick| -> [f64; 3] {
        let l = s.project.comp(fx.comp).unwrap().layer(fx.halo_a).unwrap();
        let p = l.props.find(fx.halo_a_scale).unwrap();
        components(&p.apply_modifiers(t, p.value_at(l.layer_time(t))))
    };
    let keyed_at_tick = |t: Tick| -> [f64; 3] {
        let l = s.project.comp(fx.comp).unwrap().layer(fx.halo_a).unwrap();
        let p = l.props.find(fx.halo_a_scale).unwrap();
        components(&p.value_at(l.layer_time(t)))
    };
    for &(frame, offset, scaled) in &[(120i64, -1i64, false), (120, 0, true), (179, 0, true), (180, -1, true), (180, 0, false)] {
        let t = Tick(tick_of(frame).0.checked_add(offset).expect("tick"));
        let got = eff_tick(t);
        let k = keyed_at_tick(t);
        let want = if scaled { [k[0] * 1.2, k[1] * 1.2, k[2]] } else { k };
        assert_eq!(got, want, "tick {} (frame {frame}{offset:+})", t.0);
    }
}

/// One undo restores the pre-edit state exactly; one redo restores the post-edit state.
fn assert_multiply_undo_redo(
    s: &mut Session,
    target: &effectcraft_contracts::ops::Target,
    receipt: &effectcraft_contracts::receipt::EditReceipt,
    pre: &MultiplyPre,
) {
    let undone = s.sdk().undo().expect("undo");
    assert_eq!(undone.get(), receipt.after.get() + 1, "the undo bumps the revision once");
    for f in [0i64, 30, 119, 120, 150, 179, 180, 239] {
        let snap = s.sdk().snapshot_property(target, CompFrame(f)).expect("snapshot after undo");
        assert_eq!(&components(&snap.effective), &pre.keyed[f as usize], "frame {f} after undo");
        assert!(snap.modifiers.is_empty(), "the modifier is gone after undo");
    }
    let redone = s.sdk().redo().expect("redo");
    assert!(redone.get() > undone.get());
    for f in [120i64, 150, 179] {
        let snap = s.sdk().snapshot_property(target, CompFrame(f)).expect("snapshot after redo");
        let k = pre.keyed[f as usize];
        assert_eq!(&components(&snap.effective), &[k[0] * 1.2, k[1] * 1.2, k[2]], "frame {f} after redo");
        assert_eq!(snap.modifiers.len(), 1, "the modifier is back after redo");
    }
}

fn contract_interp(i: Interp) -> KeyInterp {
    match i {
        Interp::Linear => KeyInterp::Linear,
        Interp::Bezier => KeyInterp::Bezier,
        Interp::Hold => KeyInterp::Hold,
    }
}

/// S02 operation B at undo depth 8: the 60-key grouped write on the second halo's scale is one
/// plan submission and one native write transaction (one revision, one history step, one
/// `ProjectChanged`, zero command dispatches). The 60 keys read back at their exact times and
/// values with linear interpolation, the two pre-existing out-of-range keys keep value and
/// metadata, all 240 frames probe to the piecewise-linear curve, the ±1-tick boundaries hold, and
/// one undo/redo round trip restores each state.
#[test]
fn d01_07_s02_undo_depth_eight_grouped_write_keys_round_trip() {
    let fx = fixtures::halo_fixture(false).expect("fixture");
    let mut s = wired_session();
    s.prefs.general.undo_levels = 8;
    s.replace_project(fx.project, None);
    assert!(s.journal.is_empty());
    let comp = fx.comp;
    let target = target_of(comp, fx.halo_b, fx.halo_b_scale);

    // The pre-edit state.
    let keyed: Vec<[f64; 3]> = (0..240).map(|f| components(&keyed_at(&s, comp, fx.halo_b, fx.halo_b_scale, f))).collect();
    let (revision, history_before) = (s.revision, s.history.undo.len());
    let out_of_range = {
        let l = s.project.comp(comp).unwrap().layer(fx.halo_b).unwrap();
        let p = l.props.find(fx.halo_b_scale).unwrap();
        assert_eq!(p.keys.len(), 2, "the fixture's two out-of-range keys");
        p.keys.clone()
    };
    s.drain_events();

    // The 60-key grouped write (the shared benchmark key group).
    let keys = benchmark_keys(60);
    assert_eq!(keys.len(), 60);
    let receipt =
        s.sdk().edit().request(RequestId::new("d01-07-s02-b")).target(target.clone()).write_keys(keys.clone(), false).commit().expect("the write commits");
    assert_eq!(receipt.status, EditStatus::Applied);
    assert_eq!((receipt.before.get(), receipt.after.get()), (revision, revision + 1));
    assert_eq!(s.revision, revision + 1, "one revision bump");
    assert_eq!(s.history.undo.len(), history_before + 1, "one history step");
    assert!(s.history.undo.len() <= 8);
    assert!(s.journal.is_empty(), "zero legacy command dispatches");
    let changed: Vec<Event> = s.drain_events().into_iter().filter(|e| matches!(e, Event::ProjectChanged { revision } if *revision == s.revision)).collect();
    assert_eq!(changed.len(), 1, "one ProjectChanged");
    assert_eq!(receipt.changes[0].keys_written, 60, "60 keys in one operation");
    assert_eq!(receipt.changes[0].operations, 1);
    assert!(receipt.warnings.iter().any(|w| w.code == "neighbor-interpolation"), "the receipt warns about neighbour interpolation");

    // The readback: 62 keys — the two preserved out-of-range keys and the 60 written ones.
    let snap = s.sdk().snapshot_property(&target, CompFrame(90)).expect("snapshot");
    assert_eq!(snap.raw_keys.len(), 62, "62 keys after the write");
    assert_eq!(snap.raw_keys[0].time.0, out_of_range[0].time);
    assert_eq!(snap.raw_keys[0].value, out_of_range[0].value, "the frame-30 key keeps its value");
    assert_eq!(snap.raw_keys[61].time.0, out_of_range[1].time);
    assert_eq!(snap.raw_keys[61].value, out_of_range[1].value, "the frame-200 key keeps its value");
    for (w, k) in snap.raw_keys[1..61].iter().zip(&keys) {
        assert_eq!(w.time.0, k.time.0, "key time");
        assert_eq!(&w.value.components(), &k.value.components(), "key value");
        assert_eq!((w.in_interp, w.out_interp), (KeyInterp::Linear, KeyInterp::Linear), "linear keys");
    }

    // The 240-frame probe: the piecewise-linear curve of the 62 keys (holds outside).
    let mut curve: Vec<(Tick, [f64; 3])> = out_of_range.iter().map(|k| (k.time, components(&k.value))).collect();
    for k in &keys {
        curve.push((k.time.0, components(&k.value)));
    }
    curve.sort_by_key(|(t, _)| *t);
    for f in 0..240i64 {
        let got = components(&s.sdk().snapshot_property(&target, CompFrame(f)).expect("snapshot").effective);
        let want = expect_curve(&curve, tick_of(f));
        assert_close(&got, &want, &format!("frame {f}"));
    }
    // The ±1-tick boundaries around the written range.
    let eff_tick = |s: &Session, t: Tick| -> [f64; 3] {
        let l = s.project.comp(comp).unwrap().layer(fx.halo_b).unwrap();
        let p = l.props.find(fx.halo_b_scale).unwrap();
        components(&p.apply_modifiers(t, p.value_at(l.layer_time(t))))
    };
    assert_close(&eff_tick(&s, Tick(tick_of(60).0 - 1)), &expect_curve(&curve, Tick(tick_of(60).0 - 1)), "one tick before the write");
    assert_close(&eff_tick(&s, tick_of(60)), &[101.0, 102.0, 100.0], "the first written key");
    assert_close(&eff_tick(&s, tick_of(119)), &[(101 + 59 % 7) as f64, (102 + 59 % 5) as f64, 100.0], "the last written key");
    assert_close(&eff_tick(&s, Tick(tick_of(120).0 - 1)), &expect_curve(&curve, Tick(tick_of(120).0 - 1)), "the last tick inside");
    assert_close(&eff_tick(&s, tick_of(120)), &expect_curve(&curve, tick_of(120)), "one tick past the write");

    // One undo restores the pre-edit curve exactly; one redo restores the written curve.
    let undone = s.sdk().undo().expect("undo");
    assert_eq!(undone.get(), receipt.after.get() + 1);
    for f in [0i64, 30, 59, 60, 90, 119, 120, 200, 239] {
        let snap = s.sdk().snapshot_property(&target, CompFrame(f)).expect("snapshot after undo");
        assert_close(&components(&snap.effective), &keyed[f as usize], &format!("frame {f} after undo"));
        assert_eq!(snap.raw_keys.len(), 2, "the two original keys are back");
    }
    let redone = s.sdk().redo().expect("redo");
    assert!(redone.get() > undone.get());
    let snap = s.sdk().snapshot_property(&target, CompFrame(90)).expect("snapshot after redo");
    assert_eq!(snap.raw_keys.len(), 62, "the 60 written keys are back");
    assert_close(&components(&snap.effective), &expect_curve(&curve, tick_of(90)), "frame 90 after redo");
}

// ---------------------------------------------------------------------------
// S06 + A01: the export lifecycle
// ---------------------------------------------------------------------------

/// S06 + A01: the audio lifecycle end to end through the headless session — open the fixture,
/// export before the edit, apply the `[120,180)` XY × 1.2 multiply, export after, save to
/// `.ecproj`, reopen in a fresh session and export again. Every movie carries 240 frames at
/// 1920×1080 and 30 fps, and its decoded audio is exactly the A01 track (the scale edit never
/// touches it); the reopened project renders bit-identically to the edited one, and the modifier
/// is in effect exactly once. The audio layer draws nothing: the audio variant's pixels match the
/// no-audio project's.
#[test]
fn d01_07_s06_and_a01_export_lifecycle_decodes_to_the_exact_pcm() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fx = fixtures::halo_fixture(true).expect("audio fixture");
    std::fs::write(dir.path().join(A01_WAV_NAME), fixtures::a01_wav_bytes()).expect("write the WAV");
    let (_, sha) = ecproj_sha(&fx.project);
    std::fs::write(dir.path().join("halo_a01.ecproj"), fixtures::ecproj_json(&fx.project).expect("json").as_bytes()).expect("write the ecproj");
    println!("D00-01 halo_240_a01_audio ecproj sha256 = {sha} (lifecycle)");

    // Open through the public surface: the relative WAV path resolves next to the project.
    let mut s = wired_session();
    let opened = s.execute("file.open", json!({"path": dir.path().join("halo_a01.ecproj").to_string_lossy()})).expect("file.open");
    assert_eq!(opened["repaired"], json!([]), "{opened}");
    let comp = s.active_comp_id().expect("the comp opened");
    let f = s.project.item(fx.audio_item.expect("audio item")).expect("item");
    let ItemKind::Footage(fo) = &f.kind else { panic!("footage") };
    assert!(fo.has_audio && !fo.missing, "the WAV is found and not missing");
    assert!(Path::new(&fo.path).is_absolute(), "the relative path resolved next to the project: {}", fo.path);

    // The frames around and inside the edit range, before it.
    let before_126 = frame_bits(&s, comp, 126);
    let before_30 = frame_bits(&s, comp, 30);

    // Export #1: before the edit.
    let rep1 = export_uncompressed(&mut s, dir.path(), "before.mov", true);
    assert_eq!((rep1.frames, rep1.width, rep1.height, rep1.audio), (240, 1920, 1080, true), "{rep1:?}");

    // The SDK edit: one transaction, zero dispatches (the open journaled once; the delta is 0).
    let target = target_of(comp, fx.halo_a, fx.halo_a_scale);
    let journal = s.journal.len();
    let revision = s.revision;
    let receipt = s
        .sdk()
        .edit()
        .request(RequestId::new("d01-07-a01-lifecycle"))
        .target(target.clone())
        .multiply(CompFrameRange::new(120, 180).expect("range"), ChannelMask::XY, 1.2, false)
        .commit()
        .expect("the multiply commits");
    assert_eq!(receipt.status, EditStatus::Applied);
    assert_eq!((receipt.before.get(), receipt.after.get()), (revision, revision + 1));
    assert_eq!(s.journal.len(), journal, "the SDK edit dispatches no legacy command");

    // The edit is real: frame 126 changed, frame 30 (outside the range) did not.
    let after_126 = frame_bits(&s, comp, 126);
    let after_30 = frame_bits(&s, comp, 30);
    assert_ne!(after_126, before_126, "the multiply changes frame 126");
    assert_eq!(after_30, before_30, "frame 30 outside the range is untouched");

    // Export #2: after the edit.
    let rep2 = export_uncompressed(&mut s, dir.path(), "after.mov", true);
    assert_eq!((rep2.frames, rep2.width, rep2.height, rep2.audio), (240, 1920, 1080, true), "{rep2:?}");

    // S06: save, reopen in a fresh session, re-render bit-identically, the modifier in effect once.
    let reopened = dir.path().join("reopened.ecproj");
    s.execute("file.saveAs", json!({"path": reopened.to_string_lossy()})).expect("file.saveAs");
    let mut s2 = wired_session();
    s2.execute("file.open", json!({"path": reopened.to_string_lossy()})).expect("reopen");
    let snap = s2.sdk().snapshot_property(&target, CompFrame(150)).expect("snapshot after reopen");
    assert_eq!(snap.raw_keys.len(), 4, "the scale curve survived");
    assert_eq!(snap.modifiers.len(), 1, "the modifier survived");
    assert_eq!((snap.modifiers[0].channels, snap.modifiers[0].factor), (ChannelMask::XY, 1.2));
    let keyed150 = components(&keyed_at(&s2, comp, fx.halo_a, fx.halo_a_scale, 150));
    assert_eq!(&components(&snap.effective), &[keyed150[0] * 1.2, keyed150[1] * 1.2, keyed150[2]], "the modifier is in effect exactly once after the reopen");
    assert_eq!(frame_bits(&s2, comp, 126), after_126, "frame 126 renders bit-identically after the reopen");
    assert_eq!(frame_bits(&s2, comp, 30), before_30, "frame 30 renders bit-identically after the reopen");

    // Export #3: after the reopen.
    let rep3 = export_uncompressed(&mut s2, dir.path(), "reopened.mov", true);
    assert_eq!((rep3.frames, rep3.width, rep3.height, rep3.audio), (240, 1920, 1080, true), "{rep3:?}");

    // The audio variant draws nothing extra: its frame 126 matches the no-audio project's.
    let mut no_audio = wired_session();
    no_audio.replace_project(fixtures::halo_fixture(false).expect("no-audio fixture").project, None);
    assert_eq!(frame_bits(&no_audio, no_audio.active_comp_id().expect("comp"), 126), before_126, "the audio layer never draws");

    // Decode every movie: the Rust reader always, ffprobe/ffmpeg when present. Each export's PCM
    // is exactly the A01 track (the edit never touches audio).
    for (i, name) in ["before.mov", "after.mov", "reopened.mov"].iter().enumerate() {
        let mov = dir.path().join(name);
        verify_movie(&mov, true, i);
        std::fs::remove_file(&mov).expect("remove the movie");
    }
    println!("D01-07 S06+A01 lifecycle: three exports decoded to the exact A01 PCM");
}

/// A01's control: the no-audio variant exports without a track — never inventing one — over the
/// comp's whole length.
#[test]
fn d01_07_a01_no_audio_export_carries_no_track() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fx = fixtures::halo_fixture(false).expect("fixture");
    let (json, sha) = ecproj_sha(&fx.project);
    println!("D00-01 halo_240_no_audio ecproj sha256 = {sha} ({} bytes)", json.len());
    let mut s = wired_session();
    s.replace_project(fx.project, None);
    let rep = export_uncompressed(&mut s, dir.path(), "no_audio.mov", false);
    assert_eq!((rep.frames, rep.width, rep.height, rep.audio), (240, 1920, 1080, false), "{rep:?}");
    verify_movie(&dir.path().join("no_audio.mov"), false, 0);
    std::fs::remove_file(dir.path().join("no_audio.mov")).ok();
}

// ---------------------------------------------------------------------------
// D00-01: the 720-frame performance copy
// ---------------------------------------------------------------------------

/// The 720-frame performance copy regenerates byte-identically and carries the benchmark's fixed
/// input: every layer stretched to 720 frames, and one full-length, visible, parentless,
/// expressionless, offsetless, unstretched 2D test layer with a static (100,100,100)% scale and
/// zero keys.
#[test]
fn d00_01_bench_720_fixture_is_deterministic_and_well_formed() {
    let fx = fixtures::bench_fixture().expect("the bench fixture builds");
    let (json_a, sha_a) = ecproj_sha(&fx.project);
    let again = fixtures::bench_fixture().expect("the bench fixture builds again");
    let (json_b, sha_b) = ecproj_sha(&again.project);
    assert_eq!((&json_a, &sha_a), (&json_b, &sha_b), "the bench fixture is deterministic");
    println!("D00-01 bench_720 ecproj sha256 = {sha_a} ({} bytes)", json_a.len());

    let comp = fx.project.comp(fx.comp).expect("comp");
    assert_eq!(comp.duration, tick_of(fx.frames), "720 frames");
    assert_eq!(comp.layers.len(), 5, "the four dual-halo layers plus the test layer");
    for l in comp.layers.iter() {
        assert_eq!(l.out_point, tick_of(fx.frames), "layer `{}` stretched to 720 frames", l.name);
    }
    let test = comp.layer(fx.test_layer).expect("the test layer");
    assert_eq!(test.name, "Bench Test");
    assert_eq!((test.start_time, test.in_point, test.out_point), (Tick::ZERO, Tick::ZERO, tick_of(fx.frames)), "full length, no offset");
    assert_eq!(test.stretch, 100.0);
    assert!(test.parent.is_none(), "no parent");
    assert!(test.switches.video, "visible");
    let scale = test.props.find(fx.test_scale).expect("scale");
    assert!(scale.keys.is_empty(), "zero keys");
    assert_eq!(&components(&scale.value), &[100.0, 100.0, 100.0], "the static scale");
    assert!(scale.expr.is_none(), "no expression");
    // The dual-halo layers kept their curves: the keyed tails hold their last value.
    let a = comp.layer(fx.halo_a).expect("halo A");
    assert_eq!(a.props.prop("transform/scale").expect("scale").keys.len(), 4, "Halo A kept its curve");
}
