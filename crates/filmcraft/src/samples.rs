//! The sample generator for the optional FilmCraft integration (development node D00-03):
//! resolve the A/B/C roles of `docs/filmcraft-cases.v1.json` to the actual IDs of a generated
//! test project, exercising the four vector groups — same-source-different-instance
//! (`same-media-overlay`), reverse playback (`reverse-2x`), freeze frame (`hold-filters`) and
//! mixed frame rates with large `Tick` values (`mixed-rates`) — while preserving the vectors'
//! null (not-a-hit) entries.
//!
//! [`generate`] walks the vectors, allocates the generated project's numeric IDs and emits the
//! resolved sample document (roles → items, placements as exact rational `Tick`s, probe tables
//! with the vectors' nulls kept). The document is written for the worker and the acceptance
//! tests to consume; the IDs are stable, so re-running the generator over the same vectors
//! resolves to the same project.
//!
//! **Generating the vectors' expected values does not mean EffectCraft's engine supports the
//! corresponding mappings.** The vectors are requirements data (`"kind": "requirements-only"`):
//! reverse sampling one Tick back, the renderer's frame-rate alignment, freeze frames whose
//! effect time diverges from picture time, NTSC mixed rates and `Tick` values past 4 000 seconds
//! are FilmCraft behaviours the EC engine has not been shown to reproduce. See
//! `docs/filmcraft-samples.md`.

use std::collections::BTreeMap;

use effectcraft_time::{TICKS_PER_SECOND, Tick};
use serde::Deserialize;
use serde_json::{Value, json};

/// The vectors this generator resolves (`docs/filmcraft-cases.v1.json`).
pub const VECTORS: &str = include_str!("../../../docs/filmcraft-cases.v1.json");

/// The schema of the generated sample document.
pub const SAMPLE_SCHEMA: &str = "effectcraft-filmcraft-samples/v1";

/// The tick of sequence frame `f` at the rate `num/den`, in exact rational arithmetic (NTSC
/// rates included), so large frame numbers stay lossless.
pub fn frame_tick(f: i64, num: i64, den: i64) -> Tick {
    effectcraft_time::FrameRate::new(num, den).tick_of(f)
}

/// One resolved placement of the `same-media-overlay` case.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverlayClip {
    role: String,
    media: String,
    /// Zero-based sequence frame range, end exclusive.
    range: [i64; 2],
    source_in: i64,
}

/// A frame of the `reverse-2x` case: what the sequence frame decodes to. `null` in the vectors
/// means the sequence frame is outside the clip — a miss the generator must keep a miss.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReverseProbe {
    seq: i64,
    raw_source_tick: Option<String>,
    decoded_source_frame: Option<i64>,
}

/// Why the generator could not resolve the shipped vectors (they are checked in; this is a
/// repository defect, never a runtime condition).
#[derive(Debug, thiserror::Error)]
#[error("the vectors at {path} do not fit the generator: {what}")]
pub struct VectorError {
    pub path: &'static str,
    pub what: String,
}

impl VectorError {
    fn new(what: impl Into<String>) -> Self {
        VectorError { path: "docs/filmcraft-cases.v1.json", what: what.into() }
    }
}

pub type Result<T> = std::result::Result<T, VectorError>;

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value> {
    v.get(name).ok_or_else(|| VectorError::new(format!("missing field `{name}`")))
}

fn int(v: &Value, name: &str) -> Result<i64> {
    field(v, name)?.as_i64().ok_or_else(|| VectorError::new(format!("`{name}` is not an integer")))
}

fn pair(v: &Value, name: &str) -> Result<[i64; 2]> {
    serde_json::from_value(field(v, name)?.clone()).map_err(|e| VectorError::new(format!("`{name}` is not a pair: {e}")))
}

/// Generate the resolved sample document for every case in the vectors.
pub fn generate() -> Result<Value> {
    let v: Value = serde_json::from_str(VECTORS).map_err(|e| VectorError::new(format!("does not parse: {e}")))?;
    if v["schema"].as_str() != Some("filmcraft-editing-cases/v1") {
        return Err(VectorError::new("unexpected schema"));
    }
    if v["ticksPerSecond"].as_str().and_then(|s| s.parse::<i64>().ok()) != Some(TICKS_PER_SECOND) {
        return Err(VectorError::new("ticksPerSecond is not this build's tick rate"));
    }
    let mut cases = Vec::new();
    for case in field(&v, "cases")?.as_array().ok_or_else(|| VectorError::new("`cases` is not an array"))? {
        let id = case["id"].as_str().unwrap_or_default();
        let mut project = Project::default();
        let resolved = match id {
            "same-media-overlay" => overlay(case, &mut project)?,
            "reverse-2x" => reverse(case)?,
            "hold-filters" => hold(case),
            "mixed-rates" => mixed(case)?,
            // A vector this generator does not know is an error, never a silently unresolved
            // pass-through: the document claims every case resolved to real IDs.
            other => return Err(VectorError::new(format!("case `{other}` has no resolver in this build"))),
        };
        cases.push(json!({"id": id, "project": project.document(), "resolved": resolved}));
    }
    Ok(json!({"schema": SAMPLE_SCHEMA, "filmcraftRevision": crate::probe::FC_REVISION, "cases": cases}))
}

/// The generated project's allocated IDs and placements. IDs are allocated per case, starting
/// at 1, so every resolved document names actual IDs of a project generated in the same run.
struct Project {
    items: BTreeMap<String, u64>,
    next_item: u64,
    clips: Vec<Value>,
}

impl Default for Project {
    fn default() -> Self {
        Project { items: BTreeMap::new(), next_item: 1, clips: Vec::new() }
    }
}

impl Project {
    /// The item ID for a vector media name (`source`, `tail`, …): the same name always resolves
    /// to the same item — which is what makes A and B the same source in two placements.
    fn item(&mut self, media: &str) -> u64 {
        if let Some(id) = self.items.get(media) {
            return *id;
        }
        let id = self.next_item;
        self.next_item += 1;
        self.items.insert(media.to_owned(), id);
        id
    }

    fn document(&self) -> Value {
        json!({"items": self.items, "clips": self.clips})
    }
}

/// `same-media-overlay`: A and B place the same `source` media from source frame 30 (A over
/// [0,90), B over [90,210)); C places `tail` over [210,240). Sequence 240 frames at 30 fps.
fn overlay(case: &Value, project: &mut Project) -> Result<Value> {
    let fps = pair(case, "fps")?;
    let seq_frames = int(case, "sequenceFrames")?;
    let clips: Vec<OverlayClip> = serde_json::from_value(field(case, "clips")?.clone()).map_err(|e| VectorError::new(format!("`clips`: {e}")))?;
    if clips.len() != 3 {
        return Err(VectorError::new(format!("the baseline case places A, B and C, found {}", clips.len())));
    }
    let mut resolved_clips = Vec::new();
    for c in &clips {
        let item = project.item(&c.media);
        let start = frame_tick(c.range[0], fps[0], fps[1]);
        let duration = frame_tick(c.range[1] - c.range[0], fps[0], fps[1]);
        let source_in = frame_tick(c.source_in, fps[0], fps[1]);
        project.clips.push(json!({
            "role": c.role, "item": item, "media": c.media,
            "sequenceRange": c.range, "sourceIn": c.source_in,
            "time": start.0.to_string(), "duration": duration.0.to_string(), "sourceInTick": source_in.0.to_string(),
        }));
        resolved_clips.push(json!({"role": c.role, "item": item, "media": c.media, "range": c.range, "sourceIn": c.source_in}));
    }
    Ok(json!({"sequenceFrames": seq_frames, "fps": fps, "clips": resolved_clips}))
}

/// `reverse-2x`: one clip at 2× speed reversed. The probes name the raw source tick and decoded
/// source frame per sequence frame; frame 180 is past the clip and decodes to nothing — the
/// generator keeps that miss as `null` rather than inventing a hit.
fn reverse(case: &Value) -> Result<Value> {
    let probes: Vec<ReverseProbe> = serde_json::from_value(field(case, "probes")?.clone()).map_err(|e| VectorError::new(format!("`probes`: {e}")))?;
    let out: Vec<Value> = probes
        .iter()
        .map(|p| {
            json!({
                "seq": p.seq,
                "hit": p.decoded_source_frame.is_some(),
                "rawSourceTick": p.raw_source_tick.clone(),
                "decodedSourceFrame": p.decoded_source_frame,
            })
        })
        .collect();
    Ok(json!({
        "range": case["range"], "sourceIn": case["sourceIn"],
        "speedPercent": case["speedPercent"], "reverse": case["reverse"],
        "interpolation": case["interpolation"], "probes": out,
    }))
}

/// `hold-filters`: a freeze frame at source frame 45. The two probes differ only in whether the
/// hold freezes effect time with picture time: picture always decodes 45, effect follows the
/// sequence (50) or the held frame (45). Both are kept as stated.
fn hold(case: &Value) -> Value {
    json!({
        "range": case["range"], "sourceIn": case["sourceIn"],
        "speedPercent": case["speedPercent"], "holdSourceFrame": case["holdSourceFrame"],
        "probes": case["probes"],
    })
}

/// `mixed-rates`: a 24 fps source into a 30000/1001 sequence. The expected window and the large
/// frame tick are exact rational values; the generator re-derives them from the vectors' frames
/// and reports whether they agree, so a change to either side surfaces instead of silently
/// passing.
fn mixed(case: &Value) -> Result<Value> {
    let seq = pair(case, "fps")?;
    let src = pair(case, "sourceFps")?;
    let start = int(case, "sequenceStartFrame")?;
    let dur = int(case, "durationSequenceFrames")?;
    let large = int(case, "largeFrame")?;
    let time = frame_tick(start, seq[0], seq[1]);
    let duration = frame_tick(start + dur, seq[0], seq[1]).0 - time.0;
    let end = frame_tick(start + dur, seq[0], seq[1]);
    let source_in = frame_tick(int(case, "sourceInFrame")?, src[0], src[1]);
    let expected = &case["expected"];
    let agrees = |field_name: &str, got: i64| expected[field_name].as_str().and_then(|s| s.parse::<i64>().ok()) == Some(got);
    Ok(json!({
        "fps": case["fps"], "sourceFps": case["sourceFps"],
        "time": time.0.to_string(), "sourceIn": source_in.0.to_string(),
        "duration": duration.to_string(), "end": end.0.to_string(),
        "expectedAgrees": {
            "time": agrees("time", time.0),
            "sourceIn": agrees("sourceIn", source_in.0),
            "duration": agrees("duration", duration),
            "end": agrees("end", end.0),
        },
        "largeFrame": case["largeFrame"],
        "largeFrameTick": case["largeFrameTick"],
        "largeFrameTickAgrees": case["largeFrameTick"].as_str().and_then(|s| s.parse::<i64>().ok()) == Some(frame_tick(large, seq[0], seq[1]).0),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Value {
        generate().unwrap()
    }

    fn case<'a>(d: &'a Value, id: &str) -> &'a Value {
        d["cases"].as_array().unwrap().iter().find(|c| c["id"].as_str() == Some(id)).expect("case present")
    }

    #[test]
    fn roles_resolve_to_actual_project_ids_and_shared_media_shares_one() {
        let d = doc();
        let overlay = case(&d, "same-media-overlay");
        let clips = overlay["resolved"]["clips"].as_array().unwrap();
        let by_role = |r: &str| clips.iter().find(|c| c["role"].as_str() == Some(r)).expect("role placed");
        // A and B are the same source in two placements: one item ID, different ranges.
        assert_eq!(by_role("A")["item"], by_role("B")["item"]);
        assert_ne!(by_role("A")["item"], by_role("C")["item"], "tail is a different item");
        // Every placement names an item the generated project actually allocated.
        let items = overlay["project"]["items"].as_object().unwrap();
        for c in clips {
            assert!(items.values().any(|v| v.as_u64() == Some(c["item"].as_u64().unwrap())), "unallocated item {}", c["item"]);
        }
        // Placement timing (the resolved clips, as the project placed them): A starts at
        // sequence frame 0, B at 90 frames over 120, both 30 fps.
        let placed = |r: &str| project_clips(overlay).iter().find(|c| c["role"].as_str() == Some(r)).expect("placed").clone();
        assert_eq!(placed("A")["time"].as_str(), Some("0"));
        let tick = |f: i64| (f * TICKS_PER_SECOND / 30).to_string();
        assert_eq!(placed("B")["time"].as_str(), Some(tick(90).as_str()));
        assert_eq!(placed("B")["duration"].as_str(), Some(tick(120).as_str()));
    }

    fn project_clips(case: &Value) -> &[Value] {
        case["project"]["clips"].as_array().unwrap()
    }

    #[test]
    fn reverse_playback_keeps_hits_as_hits_and_misses_as_null() {
        let d = doc();
        let rev = case(&d, "reverse-2x");
        let probes = rev["resolved"]["probes"].as_array().unwrap();
        assert_eq!(probes.len(), 3);
        for p in &probes[..2] {
            assert!(p["hit"].as_bool().unwrap(), "{p}");
            assert!(p["decodedSourceFrame"].as_i64().is_some());
            assert!(p["rawSourceTick"].as_str().unwrap().parse::<i128>().is_ok());
        }
        // Sequence frame 180 is outside the clip: the vector's null stays a miss.
        let miss = &probes[2];
        assert_eq!(miss["hit"], Value::Bool(false));
        assert_eq!(miss["decodedSourceFrame"], Value::Null);
        assert_eq!(miss["rawSourceTick"], Value::Null);
    }

    #[test]
    fn freeze_frame_probes_keep_both_effect_times() {
        let d = doc();
        let hold = case(&d, "hold-filters");
        let probes = hold["resolved"]["probes"].as_array().unwrap();
        assert_eq!(probes.len(), 2);
        // Same sequence frame and picture frame; only the hold differs, and only effect time moves.
        assert_eq!(probes[0]["seq"], probes[1]["seq"]);
        assert_eq!(probes[0]["picture"], probes[1]["picture"]);
        assert_ne!(probes[0]["effect"], probes[1]["effect"]);
        assert_eq!(hold["resolved"]["holdSourceFrame"], 45);
    }

    #[test]
    fn mixed_rates_rederive_the_vectors_exact_ticks() {
        let d = doc();
        let m = case(&d, "mixed-rates")["resolved"]["expectedAgrees"].as_object().unwrap();
        for (k, v) in m {
            assert_eq!(v.as_bool(), Some(true), "expected {k} does not re-derive from the frames");
        }
        let m = &case(&d, "mixed-rates")["resolved"];
        assert_eq!(m["largeFrameTickAgrees"].as_bool(), Some(true));
        // The large tick is past 4 000 s but still an exact frame multiple of the 30000/1001 rate.
        let tick = m["largeFrameTick"].as_str().unwrap().parse::<i128>().unwrap();
        let per_frame = i128::from(TICKS_PER_SECOND) * 1001 / 30000;
        assert!(tick % per_frame == 0, "large tick is not on a sequence frame boundary");
    }

    #[test]
    fn generating_twice_resolves_the_same_ids() {
        let a = generate().unwrap().to_string();
        let b = generate().unwrap().to_string();
        assert_eq!(a, b, "the generator must be deterministic");
    }
}
