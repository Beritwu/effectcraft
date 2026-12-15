//! The worker-side full-sequence export (D04-05). The FC project is the truth; the export
//! **really decodes** every referenced file with the pinned FilmCraft media stack (stills, WAV
//! and — through the codec openers — the ProRes 4444 official master), composites the sequence
//! frame by frame in premultiplied linear light (FilmCraft's compositor format, so a straight
//! alpha source is premultiplied exactly once), mixes the audio beds sample-exactly and writes a
//! decodable delivery: a PNG frame sequence, the mixed WAV (the pre-encode PCM track) and an
//! export receipt with hashes.
//!
//! Delivery discipline: everything lands in a staging directory inside the (write-confined)
//! output dir; only a complete, successful export is moved into place. A failure — including an
//! offline master — leaves the previous export byte-identical.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::binding::Manifest;
use crate::d04::{D04Error, D04Refusal};
use crate::fcstate::{MediaEntry, TICKS_PER_SECOND, fc_codecs, fm};
use crate::sha256;

/// The FC project crate, abbreviated inside this module.
use filmcraft_project as fp;

fn refuse(code: &str, target: impl Into<String>, reason: impl Into<String>) -> D04Error {
    D04Error::Refused(D04Refusal::new(code, target, reason))
}

/// Everything the export thread needs, cloned off the worker state at spawn time (the live
/// project is never touched, so an in-flight export survives any client disconnect).
pub struct ExportJob<'a> {
    media: &'a BTreeMap<String, MediaEntry>,
    sources: &'a BTreeMap<String, Arc<dyn fm::MediaSource>>,
    sequence: fp::ItemId,
    width: u32,
    height: u32,
    rate: filmcraft_time::FrameRate,
    first: i64,
    last: i64,
    generation: String,
    sample_rate: u32,
}

/// Run the export delivery gate and, when it passes, composite + write the delivery.
pub fn run_export(
    project: &fp::Project,
    media: &BTreeMap<String, MediaEntry>,
    manifest: &Manifest,
    sequence: fp::ItemId,
    output_dir: &Path,
    range: Option<(i64, i64)>,
    generation: &str,
) -> Result<Value, D04Error> {
    let seq = project.sequence(sequence).ok_or_else(|| refuse("NOT_FOUND", sequence.0.to_string(), "no such sequence"))?;
    seq.check().map_err(|e| refuse("SEQUENCE_CHECK", sequence.0.to_string(), e))?;
    let rate = seq.settings.frame_rate;
    let total_frames = crate::fcstate::tick_to_frames(seq.duration().0, rate);
    let (first, last) = match range {
        Some((s, e)) => (s.max(0), e.min(total_frames)),
        None => (0, total_frames),
    };
    if last <= first {
        return Err(refuse("RANGE", "export", "the frame range is empty"));
    }
    // Delivery gate 1: open every referenced media file for real; offline media blocks delivery.
    let mut offline = Vec::new();
    let mut sources: BTreeMap<String, Arc<dyn fm::MediaSource>> = BTreeMap::new();
    for track in seq.video_tracks.iter().chain(seq.audio_tracks.iter()) {
        for ti in &track.items {
            let key = ti.item.0.to_string();
            if sources.contains_key(&key) || offline.iter().any(|o: &Value| o["item"].as_str() == Some(key.as_str())) {
                continue;
            }
            let Some(entry) = media.get(&key) else { continue };
            if !entry.path.exists() {
                offline.push(json!({"item": key, "path": entry.path.to_string_lossy(), "reason": if entry.path.is_symlink() { "dangling symlink" } else { "missing file" } }));
                continue;
            }
            match fm::open_path(&entry.path, &fc_codecs::openers()) {
                Ok(source) => {
                    sources.insert(key, source);
                }
                Err(e) => offline.push(json!({"item": key, "path": entry.path.to_string_lossy(), "reason": format!("does not decode: {e}")})),
            }
        }
    }
    // Delivery gate 2: the bound overlay master is delivery-critical — an offline master blocks
    // it by name, and the previous export stays intact.
    for binding in &manifest.bindings {
        if binding.overlay.is_some() && !Path::new(&binding.master.path).exists() {
            return Err(D04Error::Refused(
                D04Refusal::new(
                    "MASTER_OFFLINE",
                    &binding.master.path,
                    "the official master is offline: delivery is blocked and the previous export stays intact",
                )
                .with_revision(generation.to_string())
                .with_actions(&["restore_the_master", "cancel"]),
            ));
        }
    }
    if !offline.is_empty() {
        return Err(refuse("OFFLINE_MEDIA", "export", format!("{} media file(s) are offline: {}", offline.len(), offline[0])));
    }
    // Staging inside the (already write-confined) output dir; delivery moves it into place.
    let staging = output_dir.join(format!(".staging-{}", std::process::id()));
    let frames_dir = staging.join("frames");
    std::fs::create_dir_all(&frames_dir).map_err(|e| refuse("IO", staging.to_string_lossy().as_ref(), format!("cannot stage: {e}")))?;
    let job = ExportJob {
        media,
        sources: &sources,
        sequence,
        width: seq.settings.width,
        height: seq.settings.height,
        rate,
        first,
        last,
        generation: generation.to_string(),
        sample_rate: seq.settings.sample_rate,
    };
    match composite_and_write(&job, seq, &staging, &frames_dir) {
        Ok(report) => {
            deliver(&staging, output_dir)?;
            Ok(report)
        }
        Err(e) => {
            // Failure: the staging dir goes away; the previous export was never touched.
            let _ = std::fs::remove_dir_all(&staging);
            Err(e)
        }
    }
}

/// Composite every frame and the audio mix; write PNG frames, the WAV and the receipt into the
/// staging dir; return the delivery report.
fn composite_and_write(job: &ExportJob<'_>, seq: &fp::Sequence, staging: &Path, frames_dir: &Path) -> Result<Value, D04Error> {
    let (w, h, rate) = (job.width, job.height, job.rate);
    let mut canvas = vec![0f32; (w as usize) * (h as usize) * 4];
    let mut still_cache: BTreeMap<String, Arc<LinearPicture>> = BTreeMap::new();
    let mut warnings = Vec::new();
    let samples_per_frame = ((job.sample_rate as i64 * rate.frame_duration().0) / TICKS_PER_SECOND).max(0) as usize;
    let mut pcm: Vec<Vec<f32>> = vec![Vec::new(); 2];
    for frame in job.first..job.last {
        let t = rate.tick_of(frame);
        // Picture: video tracks in list order (later tracks composite over earlier ones).
        canvas = vec![0f32; canvas.len()];
        for track in &seq.video_tracks {
            if !track.enabled {
                continue;
            }
            let Some(ti) = track.item_at(t) else { continue };
            if !ti.enabled {
                continue;
            }
            let picture = picture_for(job, ti, t, &mut still_cache, &mut warnings)?;
            over_premul_linear(&mut canvas, &picture);
        }
        let mut rgba = vec![0u8; canvas.len()];
        filmcraft_frame::linear_premul_to_srgb8(&canvas, &mut rgba);
        write_png(&frames_dir.join(format!("frame_{frame:05}.png")), w, h, &rgba)?;
        // Sound: every audible bed's window for this frame is mixed **into this frame's samples**
        // (sum, never concatenation), then appended once — so N beds over F frames yield exactly
        // F·samples_per_frame samples per channel.
        let mut frame_mix = vec![0.0f32; 2 * samples_per_frame];
        for track in &seq.audio_tracks {
            let gain = if track.muted { 0.0 } else { db_gain(track.volume_db) };
            if gain == 0.0 {
                continue;
            }
            let Some(ti) = track.item_at(t) else { continue };
            if !ti.enabled {
                continue;
            }
            let key = ti.item.0.to_string();
            let Some(source) = job.sources.get(&key) else { continue };
            let media_tick = ti.source_time_at(t);
            let start_samples = crate::fcstate::tick_to_samples(media_tick.0, job.sample_rate);
            let buffer = source
                .audio(start_samples, samples_per_frame, job.sample_rate)
                .map_err(|e| refuse("MEDIA", &key, format!("the audio bed does not decode at {start_samples}: {e}")))?;
            let clip_gain = (gain * db_gain(ti.gain_db)) as f32;
            for c in 0..2 {
                let chan = buffer.channels.get(c.min(buffer.channels.len().saturating_sub(1))).map(Vec::as_slice).unwrap_or(&[]);
                for i in 0..samples_per_frame {
                    frame_mix[c * samples_per_frame + i] += chan.get(i).copied().unwrap_or(0.0) * clip_gain;
                }
            }
        }
        pcm[0].extend_from_slice(&frame_mix[..samples_per_frame]);
        pcm[1].extend_from_slice(&frame_mix[samples_per_frame..]);
    }
    // The pre-encode PCM track: interleaved samples at the sequence's sample rate, written by
    // FilmCraft's own WAV writer (craft_audio's `write_wav16`, re-exported by filmcraft-media).
    let samples_per_channel = pcm[0].len();
    let interleaved: Vec<f32> = pcm[0].iter().zip(pcm[1].iter()).flat_map(|(l, r)| [*l, *r]).collect();
    let wav_path = staging.join("audio_mix.wav");
    std::fs::write(&wav_path, fm::wav::write_wav16(&interleaved, 2, job.sample_rate))
        .map_err(|e| refuse("IO", wav_path.to_string_lossy().as_ref(), format!("cannot write: {e}")))?;
    let wav_hash = sha256::file(&wav_path).map_err(|e| refuse("IO", wav_path.to_string_lossy().as_ref(), e.to_string()))?;
    let receipt = json!({
        "schema": "effectcraft-filmcraft-export/v1",
        "state": "done",
        "generation": job.generation,
        "sequence": job.sequence.0.to_string(),
        "frames": {"first": job.first, "last_exclusive": job.last, "count": job.last - job.first, "dir": "frames"},
        "audio": {"path": "audio_mix.wav", "sample_rate": job.sample_rate, "channels": 2, "samples_per_channel": samples_per_channel, "sha256": wav_hash},
        "warnings": warnings,
        "offline_media": [],
    });
    let receipt_path = staging.join("export_receipt.json");
    std::fs::write(&receipt_path, serde_json::to_string_pretty(&receipt).map_err(|e| refuse("IO", "receipt", e.to_string()))?)
        .map_err(|e| refuse("IO", receipt_path.to_string_lossy().as_ref(), e.to_string()))?;
    Ok(receipt)
}

fn db_gain(db: f64) -> f64 {
    if db == 0.0 { 1.0 } else { 10f64.powf(db / 20.0) }
}

/// One decoded picture, ready to composite: premultiplied linear RGBA f32.
struct LinearPicture {
    data: Vec<f32>,
}

/// Decode one clip's picture at sequence time `t` (stills are decoded once and cached).
fn picture_for(
    job: &ExportJob<'_>,
    ti: &fp::TrackItem,
    t: filmcraft_time::Tick,
    cache: &mut BTreeMap<String, Arc<LinearPicture>>,
    warnings: &mut Vec<Value>,
) -> Result<Arc<LinearPicture>, D04Error> {
    let key = ti.item.0.to_string();
    let entry = job.media.get(&key).ok_or_else(|| refuse("MEDIA", &key, "the clip's media is not in the worker's index"))?;
    let source = job.sources.get(&key).ok_or_else(|| refuse("MEDIA", &key, "the clip's media is offline"))?;
    let is_still = entry.info.kind == fm::MediaKind::Still;
    if is_still && let Some(p) = cache.get(&key) {
        return Ok(p.clone());
    }

    let source_tick = ti.source_time_at(t);
    let frame = source
        .video_frame(fm::FrameRequest { time: source_tick, scale: 1.0 })
        .map_err(|e| refuse("MEDIA", &key, format!("the frame at {} does not decode: {e}", source_tick.0)))?;
    if (frame.width, frame.height) != (job.width, job.height) {
        return Err(refuse("MEDIA_SIZE", &key, format!("the media is {}×{}, the sequence is {}×{}", frame.width, frame.height, job.width, job.height)));
    }
    let picture = Arc::new(LinearPicture { data: frame.to_linear_f32() });
    if is_still {
        cache.insert(key.clone(), picture.clone());
    }
    if ti.frame_hold.is_some() {
        warnings.push(json!({"clip": ti.id.0.to_string(), "reason": "a frame hold contributes a held picture"}));
    }
    Ok(picture)
}

/// Straight-over composite of one premultiplied-linear picture onto the canvas (same format):
/// `dst = src + dst·(1 − src.a)` per channel, alpha included — a straight alpha source is
/// premultiplied exactly once, here and nowhere else.
fn over_premul_linear(canvas: &mut [f32], picture: &LinearPicture) {
    for i in (0..canvas.len()).step_by(4) {
        let sa = picture.data[i + 3];
        if sa <= 0.0 {
            continue;
        }
        if sa >= 1.0 {
            canvas[i] = picture.data[i];
            canvas[i + 1] = picture.data[i + 1];
            canvas[i + 2] = picture.data[i + 2];
            canvas[i + 3] = 1.0;
            continue;
        }
        let inv = 1.0 - sa;
        canvas[i] = picture.data[i] + canvas[i] * inv;
        canvas[i + 1] = picture.data[i + 1] + canvas[i + 1] * inv;
        canvas[i + 2] = picture.data[i + 2] + canvas[i + 2] * inv;
        canvas[i + 3] = sa + canvas[i + 3] * inv;
    }
}

fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), D04Error> {
    use image::ImageEncoder;
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    let file = std::fs::File::create(path).map_err(|e| refuse("IO", path.to_string_lossy().as_ref(), format!("cannot write: {e}")))?;
    let encoder = PngEncoder::new_with_quality(file, CompressionType::Fast, FilterType::NoFilter);
    encoder
        .write_image(rgba, w, h, image::ExtendedColorType::Rgba8)
        .map_err(|e| refuse("IO", path.to_string_lossy().as_ref(), format!("PNG encode failed: {e}")))?;
    Ok(())
}

/// Move the staged delivery into place; a previous export is kept aside, never overwritten in
/// place (a failed export never reaches here at all).
fn deliver(staging: &Path, output_dir: &Path) -> Result<(), D04Error> {
    std::fs::create_dir_all(output_dir).map_err(|e| refuse("IO", output_dir.to_string_lossy().as_ref(), format!("cannot create: {e}")))?;
    for name in ["frames", "audio_mix.wav", "export_receipt.json"] {
        let from = staging.join(name);
        if !from.exists() {
            continue;
        }
        let to = output_dir.join(name);
        if to.exists() {
            let aside = output_dir.join(format!(".superseded-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&aside);
            std::fs::rename(&to, &aside).map_err(|e| refuse("IO", to.to_string_lossy().as_ref(), format!("cannot set aside: {e}")))?;
        }
        std::fs::rename(&from, &to).map_err(|e| refuse("IO", to.to_string_lossy().as_ref(), format!("cannot deliver: {e}")))?;
    }
    let _ = std::fs::remove_dir_all(staging);
    Ok(())
}
