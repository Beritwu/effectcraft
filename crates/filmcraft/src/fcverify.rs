//! FC-side verification of rendered media: the official master and its proxies are checked by
//! **really decoding them** with the pinned FilmCraft media stack (stills, WAV and — via the
//! codec openers — MP4/MOV incl. ProRes 4444 with alpha). Frame counts come from decoding every
//! frame of the file's declared duration — the pinned decoder clamps requests past the end to the
//! last frame instead of failing, so the walk is duration-bounded and each frame inside it is a
//! real decode; straight alpha is evidenced from decoded pixels; hashes cover the real file bytes.

use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::d04::{D04Error, D04Refusal};
use crate::fcstate::{FcState, fc_codecs, fm};
use crate::sha256;

fn refuse(code: &str, target: impl Into<String>, reason: impl Into<String>) -> D04Error {
    D04Error::Refused(D04Refusal::new(code, target, reason))
}

/// Open a real media file through the pinned stack (codec openers first, so ProRes/H.264
/// containers decode; stills and WAV fall through to the built-ins).
fn open_real(path: &Path) -> Result<Arc<dyn fm::MediaSource>, D04Error> {
    let text = path.to_string_lossy().into_owned();
    if !path.exists() {
        return Err(refuse("MEDIA", &text, "the media file does not exist (or is a dangling symlink)"));
    }
    fm::open_path(path, &fc_codecs::openers()).map_err(|e| refuse("MEDIA", &text, format!("the file does not decode: {e}")))
}

/// Count the frames of a real source by decoding them over the file's declared duration. A still
/// counts as the **one** frame its file decodes to — the pinned stack reports a still's default
/// 5-second *placement* duration (Premiere's preference), which is a timeline preference, not a
/// frame count of the file.
fn decode_frame_count(source: &Arc<dyn fm::MediaSource>) -> Result<(i64, fm::MediaInfo), D04Error> {
    let info = source.info().clone();
    let Some(video) = info.video.as_ref() else {
        return Ok((0, info));
    };
    let rate = video.frame_rate;
    if info.kind == fm::MediaKind::Still {
        return Ok((1, info));
    }
    let mut count = 0i64;
    let mut t = rate.tick_of(0);
    // The pinned decoder clamps requests past the end to the last frame instead of failing, so
    // the walk is bounded by the file's declared duration and every frame inside it is decoded
    // for real; a decode error inside the duration is a refusal, not a silent stop.
    let end = info.duration;
    while t < end {
        source
            .video_frame(fm::FrameRequest { time: t, scale: 1.0 })
            .map_err(|e| refuse("MEDIA", "decode", format!("the source does not decode at {t}: {e}")))?;
        count += 1;
        t += rate.frame_duration();
        if count > 100_000 {
            return Err(refuse("MEDIA", "decode", "the source claims more than 100 000 frames"));
        }
    }
    Ok((count, info))
}

/// Alpha census of one decoded frame: transparent / semi-transparent / opaque pixel counts and
/// the mean RGB of the semi-transparent and opaque populations. With **straight** alpha the
/// semi-transparent RGB stays at full intensity; a double premultiply would darken it by the
/// alpha, which the coordinator's tolerance check reads straight off these numbers.
fn alpha_census(frame: &filmcraft_frame::VideoFrame) -> Value {
    let rgba = frame.to_rgba8();
    let mut transparent = 0u64;
    let mut semi = 0u64;
    let mut opaque = 0u64;
    let mut semi_sum = [0f64; 3];
    let mut opaque_sum = [0f64; 3];
    for px in rgba.as_chunks::<4>().0 {
        match px[3] {
            0 => transparent += 1,
            255 => {
                opaque += 1;
                for c in 0..3 {
                    opaque_sum[c] += px[c] as f64;
                }
            }
            _ => {
                semi += 1;
                for c in 0..3 {
                    semi_sum[c] += px[c] as f64;
                }
            }
        }
    }
    let mean = |sum: [f64; 3], n: u64| -> Option<[f64; 3]> { (n > 0).then(|| [sum[0] / n as f64, sum[1] / n as f64, sum[2] / n as f64]) };
    json!({
        "width": frame.width,
        "height": frame.height,
        "transparent": transparent,
        "semi_transparent": semi,
        "opaque": opaque,
        "semi_mean_rgb": mean(semi_sum, semi),
        "opaque_mean_rgb": mean(opaque_sum, opaque),
    })
}

/// `verify_master {path, expect_frames}`: confine, hash, decode-count and alpha-census the real
/// file. The B-shot baseline master: 144 frames, straight alpha, no audio.
pub fn op_verify_master(state: &FcState, params: &Value) -> Result<Value, D04Error> {
    let path = params.get("path").and_then(Value::as_str).ok_or_else(|| refuse("BAD_PARAMS", "path", "name the master file"))?;
    let expect_frames = params.get("expect_frames").and_then(Value::as_i64);
    let confined = state.check_read(path)?;
    let source = open_real(&confined)?;
    let (frames, info) = decode_frame_count(&source)?;
    let hash = sha256::file(&confined).map_err(|e| refuse("MEDIA", path, format!("cannot hash: {e}")))?;
    let mut censuses = Vec::new();
    if let Some(video) = info.video.as_ref() {
        let rate = video.frame_rate;
        for f in [0i64, frames / 2, frames - 1].into_iter().filter(|f| (0..frames).contains(f)) {
            if let Ok(frame) = source.video_frame(fm::FrameRequest { time: rate.tick_of(f), scale: 1.0 }) {
                censuses.push(alpha_census(&frame));
            }
        }
    }
    let has_alpha = info.video.as_ref().is_some_and(|v| v.has_alpha);
    let no_audio = info.audio_streams.is_empty();
    let mut findings = Vec::new();
    if let Some(expect) = expect_frames
        && frames != expect
    {
        findings.push(json!({"code": "FRAME_COUNT", "expected": expect, "decoded": frames}));
    }
    let region = |key: &str| censuses.iter().any(|c| c[key].as_u64().unwrap_or(0) > 0);
    Ok(json!({
        "path": confined.to_string_lossy(),
        "sha256": hash,
        "frames": frames,
        "width": info.video.as_ref().map(|v| v.width),
        "height": info.video.as_ref().map(|v| v.height),
        "fps": info.video.as_ref().map(|v| [v.frame_rate.num, v.frame_rate.den]),
        "codec": info.video.as_ref().map(|v| v.codec.clone()),
        "has_alpha": has_alpha,
        "no_audio": no_audio,
        "alpha_regions": {"transparent": region("transparent"), "semi_transparent": region("semi_transparent"), "opaque": region("opaque")},
        "censuses": censuses,
        "findings": findings,
        "ok": findings.is_empty() && has_alpha && no_audio,
    }))
}

/// `proxy_check {proxy_path, expect_frames, expect_has_alpha, expect_sha256?}`: the FC proxy
/// rules on real files — a duration difference of at most one frame is tolerated (the locked
/// FilmCraft proxy check allows it; the finding reports it), a missing alpha channel or a
/// same-name-different-content proxy is an error finding.
pub fn op_proxy_check(state: &FcState, params: &Value) -> Result<Value, D04Error> {
    let path = params.get("proxy_path").and_then(Value::as_str).ok_or_else(|| refuse("BAD_PARAMS", "proxy_path", "name the proxy file"))?;
    let expect_frames = params.get("expect_frames").and_then(Value::as_i64).unwrap_or(0);
    let expect_alpha = params.get("expect_has_alpha").and_then(Value::as_bool).unwrap_or(false);
    let expect_hash = params.get("expect_sha256").and_then(Value::as_str).map(str::to_string);
    let confined = state.check_read(path)?;
    let source = open_real(&confined)?;
    let (frames, info) = decode_frame_count(&source)?;
    let has_alpha = info.video.as_ref().is_some_and(|v| v.has_alpha);
    let hash = sha256::file(&confined).map_err(|e| refuse("MEDIA", path, format!("cannot hash: {e}")))?;
    let mut findings = Vec::new();
    let mut ok = true;
    let delta = expect_frames - frames;
    if delta != 0 {
        let tolerated = delta.abs() <= 1;
        findings.push(json!({
            "code": if tolerated { "FRAME_DELTA_TOLERATED" } else { "MISSING_FRAMES" },
            "expected": expect_frames,
            "decoded": frames,
            "delta": delta,
            "within_fc_one_frame_tolerance": tolerated,
        }));
        ok &= tolerated;
    }
    if expect_alpha && !has_alpha {
        findings.push(json!({"code": "MISSING_ALPHA", "expected": true, "decoded": false}));
        ok = false;
    }
    if let Some(want) = &expect_hash
        && &hash != want
    {
        findings.push(json!({"code": "CONTENT_MISMATCH", "expected": want, "decoded": hash}));
        ok = false;
    }

    Ok(json!({"path": confined.to_string_lossy(), "sha256": hash, "frames": frames, "has_alpha": has_alpha, "findings": findings, "ok": ok}))
}

/// `offline_scan`: every imported media file that no longer resolves (missing, dangling symlink
/// or undecodable) — the export delivery gate reads this list.
pub fn op_offline_scan(state: &FcState) -> Result<Value, D04Error> {
    let mut offline = Vec::new();
    for (item, entry) in state.media() {
        let path = &entry.path;
        if !path.exists() {
            offline.push(json!({
                "item": item,
                "path": path.to_string_lossy(),
                "stored": entry.stored,
                "reason": if path.is_symlink() { "dangling symlink" } else { "missing file" },
            }));
            continue;
        }
        if fm::open_path(path, &fc_codecs::openers()).is_err() {
            offline.push(json!({"item": item, "path": path.to_string_lossy(), "stored": entry.stored, "reason": "the file does not decode"}));
        }
    }
    Ok(json!({"offline": offline, "warnings": Vec::<Value>::new()}))
}
