//! The five time domains and the reverse lookup (D04-04, requirements §3 "时间与空间").
//!
//! The five domains: **sequence** time (the FC timeline), **source sample** time (the media
//! frame actually sampled — `TrackItem::source_time_at`), **FC effect** time (the media time the
//! effects evaluate at — `TrackItem::effect_time_at`, which diverges from picture time under a
//! hold without Hold Filters), **EC comp** time (the bound composition's frames) and **EC layer**
//! time (a layer's own time, offset by its `start_time`).
//!
//! Everything crossing the web boundary travels as decimal strings
//! ([`effectcraft_contracts::codec`]); ids, versions and Ticks are parsed and range-checked on
//! the way back in. Stale proxies, ambiguous candidates and non-invertible mappings are reported
//! as typed [`MappingError`]s **before** any precise write — never guessed through.

use effectcraft_contracts::codec::{self, DecimalError};
use effectcraft_time::{FrameRate, Tick};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::binding::{BindingRecord, Manifest};
use crate::d04::D04Error;

/// The five domains at one sequence frame, all as exact values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeDomains {
    pub sequence_frame: i64,
    /// Source sample: the media frame the picture decodes from.
    pub source_sample_frame: i64,
    /// FC effect: the media frame the effects evaluate at (diverges under a bare hold).
    pub fc_effect_frame: i64,
    /// EC comp: the bound composition's frame.
    pub ec_comp_frame: i64,
    /// EC layer: the probe layer's own frame (comp frame − its time origin).
    pub ec_layer_frame: i64,
}

/// Why a mapping could not be completed safely.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum MappingError {
    /// The proxy's fingerprint is not the one the manifest records.
    StaleProxy { expected: String, actual: String },
    /// Several candidates claim the point; the caller lets the person choose.
    Ambiguous { candidates: Vec<String> },
    /// The mapping cannot be inverted (a stretched or time-remapped layer).
    NonInvertible { layer: String, reason: String },
    /// No binding claims the clip.
    UnknownBinding { clip: String },
}

impl std::fmt::Display for MappingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MappingError::StaleProxy { expected, actual } => write!(f, "stale proxy: expected {expected}, found {actual}"),
            MappingError::Ambiguous { candidates } => write!(f, "ambiguous mapping: candidates {}", candidates.join(", ")),
            MappingError::NonInvertible { layer, reason } => write!(f, "layer {layer} is not invertible: {reason}"),
            MappingError::UnknownBinding { clip } => write!(f, "clip {clip} has no binding"),
        }
    }
}

/// The decimal-string form of the five domains (the web-boundary encoding).
pub fn domains_to_json(d: &TimeDomains, joint_revision: &str) -> Value {
    json!({
        "jointRevision": joint_revision,
        "sequenceFrame": d.sequence_frame.to_string(),
        "sourceSampleFrame": d.source_sample_frame.to_string(),
        "fcEffectFrame": d.fc_effect_frame.to_string(),
        "ecCompFrame": d.ec_comp_frame.to_string(),
        "ecLayerFrame": d.ec_layer_frame.to_string(),
    })
}

fn parse_frame(v: &Value, key: &str) -> Result<i64, D04Error> {
    // Frame counts travel as plain integers; Ticks and ids travel as decimal strings. A
    // decimal-string frame is accepted too (both forms are exact), anything else is refused.
    match v.get(key) {
        Some(Value::Number(n)) => n.as_i64().ok_or_else(|| bad(key, "the frame is out of range")),
        Some(Value::String(s)) => codec::parse_i64(s).map_err(|_: DecimalError| bad(key, &format!("`{s}` is not a decimal integer"))),
        _ => Err(bad(key, "the frame is missing")),
    }
}

fn bad(key: &str, why: &str) -> D04Error {
    D04Error::Refused(crate::d04::D04Refusal::new("BAD_PARAMS", key, why.to_string()))
}

/// Read the five domains back from their decimal-string JSON, validating every value.
pub fn domains_from_json(v: &Value) -> Result<TimeDomains, D04Error> {
    Ok(TimeDomains {
        sequence_frame: parse_frame(v, "sequenceFrame")?,
        source_sample_frame: parse_frame(v, "sourceSampleFrame")?,
        fc_effect_frame: parse_frame(v, "fcEffectFrame")?,
        ec_comp_frame: parse_frame(v, "ecCompFrame")?,
        ec_layer_frame: parse_frame(v, "ecLayerFrame")?,
    })
}

/// Compose the five domains from the worker's `time_probe` answer (the three FC-side domains,
/// from the real `source_time_at`/`effect_time_at`), the binding's origins and the probe
/// layer's time origin.
pub fn domains_at(probe: &Value, binding: &BindingRecord, probe_layer_offset_frames: i64) -> Result<TimeDomains, D04Error> {
    let sequence_frame = parse_frame(probe, "sequence_frame")?;
    let source_frame = parse_frame(probe, "source_sample_frame")?;
    let effect_frame = parse_frame(probe, "fc_effect_frame")?;
    let comp_frame = binding
        .source_frame_at(sequence_frame)
        .and_then(|s| s.checked_sub(binding.ec.comp_origin))
        .ok_or_else(|| bad("ec_comp_frame", "the sequence frame does not map into the bound window"))?;
    // Cross-check: the binding arithmetic and the FC clip arithmetic must agree — a disagreement
    // means one side moved and the mapping is stale; it is refused, never guessed through.
    if comp_frame != source_frame.checked_sub(binding.ec.comp_origin).ok_or_else(|| bad("ec_comp_frame", "source frame underflow"))? {
        return Err(bad("ec_comp_frame", "the binding origins and the FC source time disagree"));
    }
    Ok(TimeDomains {
        sequence_frame,
        source_sample_frame: source_frame,
        fc_effect_frame: effect_frame,
        ec_comp_frame: comp_frame,
        ec_layer_frame: comp_frame - probe_layer_offset_frames,
    })
}

/// The reverse-lookup path: overlay clip → binding → EC comp instance path → property.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookupPath {
    pub binding_id: String,
    pub overlay_clip: String,
    /// The EC project the composition lives in.
    pub ec_project: String,
    /// The composition (decimal-string item id).
    pub comp: String,
    /// The instance path: one step per nested instance (the root comp for a flat binding).
    pub instance_path: Vec<String>,
    /// The property a precise write may touch, by uid path (`transform/scale`).
    pub property: String,
    pub property_uid: String,
}

/// Reverse lookup from an overlay clip id to its binding and composition target. Ambiguity
/// (several bindings claim the clip) is reported, never resolved by name or position.
pub fn reverse_lookup(overlay_clip: &str, manifest: &Manifest) -> Result<LookupPath, MappingError> {
    // The lookup starts at the *overlay instance*: the binding that claims this clip is either
    // the one it was placed from (an overlay binding) or the bound source clip itself.
    let owners: Vec<&BindingRecord> =
        manifest.bindings.iter().filter(|b| b.overlay.as_ref().is_some_and(|o| o.clip == overlay_clip) || b.source.clip == overlay_clip).collect();
    match owners.len() {
        0 => Err(MappingError::UnknownBinding { clip: overlay_clip.to_string() }),
        1 => {
            let b = owners[0];
            Ok(LookupPath {
                binding_id: b.binding_id.clone(),
                overlay_clip: overlay_clip.to_string(),
                ec_project: b.ec.project.clone(),
                comp: b.ec.comp.clone(),
                instance_path: vec![b.ec.comp.clone()],
                property: "transform/scale".into(),
                property_uid: String::new(), // filled by the caller from the EC project
            })
        }
        _many => Err(MappingError::Ambiguous { candidates: owners.iter().map(|b| b.binding_id.clone()).collect() }),
    }
}

/// A stretched or time-remapped layer makes the comp↔layer mapping non-invertible: precise
/// writes through it are refused, with the reason.
pub fn check_invertible(stretch: f64, has_time_remap: bool, layer: &str) -> Result<(), MappingError> {
    if has_time_remap {
        return Err(MappingError::NonInvertible { layer: layer.to_string(), reason: "the layer carries Time Remap".into() });
    }
    if (stretch - 100.0).abs() > 1e-9 {
        return Err(MappingError::NonInvertible { layer: layer.to_string(), reason: format!("the layer is stretched to {stretch}%") });
    }
    Ok(())
}

/// The stale-proxy check: the proxy's fingerprint must be the recorded one.
pub fn check_proxy_fresh(recorded: &str, actual: &str) -> Result<(), MappingError> {
    if recorded != actual {
        return Err(MappingError::StaleProxy { expected: recorded.to_string(), actual: actual.to_string() });
    }
    Ok(())
}

/// Back-project EC dirty spans (comp-time ticks) onto sequence frames through a binding.
/// `None` (unknown impact) widens to the whole bound shot — the requirements' "无法确定时扩大
/// 刷新范围". Returns (seq frame range, widened).
pub fn backproject_spans(spans: Option<Vec<(Tick, Tick)>>, binding: &BindingRecord) -> (Vec<(i64, i64)>, bool) {
    let rate = FrameRate::new(binding.ec.comp_fps[0], binding.ec.comp_fps[1]);
    let Some(spans) = spans else {
        // Unknown: widen to the whole bound window in sequence frames.
        let start = binding.source.source_range_frames[0] + binding.ec.seq_origin - binding.ec.comp_origin;
        let end = binding.source.source_range_frames[1] + binding.ec.seq_origin - binding.ec.comp_origin;
        return (vec![(start, end)], true);
    };
    let mapped: Vec<(i64, i64)> = spans
        .iter()
        .map(|(s, e)| {
            let cs = rate.frame_at(*s);
            let ce = rate.frame_at(*e).max(cs + 1);
            // The spans are comp-time: `seq_frame = comp_frame + seq_origin`.
            (cs + binding.ec.seq_origin, ce + binding.ec.seq_origin)
        })
        .collect();
    (mapped, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binding::{ClipRef, EcRef, MasterRef, OverlayRef};

    fn binding() -> BindingRecord {
        BindingRecord {
            binding_id: "1".into(),
            mode: "overlay".into(),
            source: ClipRef {
                sequence: "1".into(),
                track: "2".into(),
                clip: "3".into(),
                item: "4".into(),
                source_range_frames: [30, 150],
                speed_percent: 100,
                reverse: false,
            },
            ec: EcRef { project: "/w/b.ecproj".into(), comp: "9".into(), comp_frames: 144, comp_origin: 18, seq_origin: 78, comp_fps: [30, 1] },
            master: MasterRef { path: "/w/m.mov".into(), sha256: "sha256:00".into(), frames: 144, has_alpha: true, master_in_frames: 12 },
            overlay: Some(OverlayRef { item: "501".into(), track: "5".into(), clip: "502".into(), track_index: 0 }),
            handles: [12, 12],
            fc_generation: "1".into(),
            joint_revision: "1".into(),
        }
    }

    #[test]
    fn the_baseline_maps_sequence_126_to_source_66_effect_66_comp_48_layer_42() {
        // The vector's T04 probe row, composed from the worker's real time_probe answer shape.
        let probe = json!({
            "sequence_frame": 126,
            "source_sample_frame": 66,
            "fc_effect_frame": 66,
        });
        let d = domains_at(&probe, &binding(), 6).unwrap();
        assert_eq!(d, TimeDomains { sequence_frame: 126, source_sample_frame: 66, fc_effect_frame: 66, ec_comp_frame: 48, ec_layer_frame: 42 });
        // The decimal-string round trip keeps every value exact.
        let v = domains_to_json(&d, "7");
        assert_eq!(domains_from_json(&v).unwrap(), d);
        assert_eq!(v["jointRevision"], json!("7"));
        // A non-decimal frame is refused, never truncated.
        let mut bad_v = v.clone();
        bad_v["ecCompFrame"] = json!("48x");
        assert!(domains_from_json(&bad_v).is_err());
    }

    #[test]
    fn dirty_spans_backproject_and_widen_on_unknown() {
        let b = binding();
        let rate = FrameRate::new(30, 1);
        // A [42,102) comp edit maps to sequence [120,180).
        let (spans, widened) = backproject_spans(Some(vec![(rate.tick_of(42), rate.tick_of(102))]), &b);
        assert!(!widened);
        assert_eq!(spans, vec![(120, 180)]);
        // Unknown impact widens to the whole bound shot, in sequence frames.
        let (spans, widened) = backproject_spans(None, &b);
        assert!(widened);
        assert_eq!(spans, vec![(90, 210)]);
    }

    #[test]
    fn reverse_lookup_reports_ambiguity_and_missing_bindings() {
        let mut m = Manifest::new();
        m.upsert(binding());
        let path = reverse_lookup("3", &m).unwrap();
        assert_eq!(path.binding_id, "1");
        assert_eq!(path.comp, "9");
        assert!(matches!(reverse_lookup("999", &m), Err(MappingError::UnknownBinding { .. })));
        let mut two = Manifest::new();
        two.upsert(binding());
        let mut other = binding();
        other.binding_id = "2".into();
        two.upsert(other);
        match reverse_lookup("3", &two) {
            Err(MappingError::Ambiguous { candidates }) => assert_eq!(candidates, ["1", "2"]),
            other => panic!("expected ambiguity, got {other:?}"),
        }
        // Stale proxy and non-invertible mapping are typed refusals.
        assert!(check_proxy_fresh("sha256:aa", "sha256:bb").is_err());
        assert!(check_invertible(100.0, false, "l").is_ok());
        assert!(check_invertible(150.0, false, "l").is_err());
        assert!(check_invertible(100.0, true, "l").is_err());
    }
}
