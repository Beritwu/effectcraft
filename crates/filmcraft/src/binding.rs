//! The coordination binding manifest (requirements §3): one record per bound shot, joining the
//! FC source clip, the EC composition and the placed overlay. Every id and Tick crosses the web
//! boundary as a decimal string ([`crate::d04::boundary`]); the manifest persists as JSON beside
//! the projects and is part of every joint revision ([`crate::joint`]).

use serde::{Deserialize, Serialize};

use crate::d04::boundary;
use serde_json::Value;

/// Where a clip lives in the FC sequence: `sequenceId → trackId → clipId → itemId`, plus the
/// source window and playback state that a binding's time origins are computed from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipRef {
    /// Decimal-string ids.
    pub sequence: String,
    pub track: String,
    pub clip: String,
    pub item: String,
    /// Half-open source window in frames `[start, end)`, the clip's own media time.
    pub source_range_frames: [i64; 2],
    /// Speed percent and direction as placed (200 + reverse for the `reverse-2x` vector).
    pub speed_percent: u32,
    pub reverse: bool,
}

/// The EC side of a binding: which project, which composition, and the time origins that map
/// between the three clocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcRef {
    /// Path of the `.ecproj` this binding's composition lives in (absolute, confined).
    pub project: String,
    /// Decimal-string composition item id.
    pub comp: String,
    /// The composition's frame count (144 for the B-shot baseline).
    pub comp_frames: i64,
    /// Frame origin mapping: `source_frame = comp_frame + comp_origin` and
    /// `seq_frame = comp_frame + seq_origin` (B-shot: comp_origin 18, seq_origin 78 ⇒
    /// seq = source + 60, comp = source − 18).
    pub comp_origin: i64,
    pub seq_origin: i64,
    /// The composition's frame rate `(num, den)` — the dirty-span back-projection converts
    /// comp-time ticks to frames with it.
    pub comp_fps: [i64; 2],
}

/// The official master file a binding was rendered from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasterRef {
    /// Absolute path inside the write root (staging or delivery location).
    pub path: String,
    /// `sha256:<hex>` of the file at bind time — a stale master is one whose hash moved.
    pub sha256: String,
    /// Frame count verified by decoding the real file (144).
    pub frames: i64,
    /// Straight alpha verified by decode (the overlay is transparency, never a keyed background).
    pub has_alpha: bool,
    /// The master's in-point on the sequence timeline, in frames (12 for the B-shot baseline).
    pub master_in_frames: i64,
}

/// The placed overlay clip (an independent `itemId/trackId/clipId` — never the source's).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayRef {
    pub item: String,
    pub track: String,
    pub clip: String,
    /// Exact insertion position of the dedicated overlay video track (index in the sequence's
    /// video-track list), recorded when occlusion required a specific slot.
    pub track_index: i64,
}

/// One binding record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindingRecord {
    /// Decimal-string binding id, stable across rebinds.
    pub binding_id: String,
    /// `overlay` (transparent overlay on a dedicated track) or `whole_shot` (full-frame
    /// replacement; refused in the first release — see [`crate::safety`]).
    pub mode: String,
    /// The source clip this binding follows through cuts.
    pub source: ClipRef,
    /// The EC composition.
    pub ec: EcRef,
    /// The official master.
    pub master: MasterRef,
    /// The placed overlay (absent until the master is placed).
    pub overlay: Option<OverlayRef>,
    /// Handles kept around the visible source window, frames `[pre, post]` (B-shot: `[12, 12]`).
    pub handles: [i64; 2],
    /// FC session generation the record was written at (decimal string): a record whose
    /// generation is behind the worker's current generation is stale.
    pub fc_generation: String,
    /// Joint revision that committed this record (decimal string).
    pub joint_revision: String,
}

impl BindingRecord {
    /// The source frame shown at sequence frame `seq_frame` (forward, speed 1 baseline; the
    /// general form honours speed and direction from [`ClipRef`]).
    pub fn source_frame_at(&self, seq_frame: i64) -> Option<i64> {
        let start = self.source.source_range_frames[0];
        let speed = f64::from(self.source.speed_percent) / 100.0;
        let rel = (seq_frame - self.seq_start_frame()) as f64 * speed;
        if self.source.reverse {
            let span = (self.source.source_range_frames[1] - start) as f64;
            Some((start as f64 + span - rel - 1.0).floor() as i64)
        } else {
            Some((start as f64 + rel).floor() as i64)
        }
    }

    /// The composition frame shown at sequence frame `seq_frame`, via the binding origins.
    pub fn comp_frame_at(&self, seq_frame: i64) -> Option<i64> {
        self.source_frame_at(seq_frame).map(|s| s - self.ec.comp_origin)
    }

    /// The sequence frame the clip starts at: the source-window start shifted by the binding's
    /// seq/comp origins (B-shot: 30 + (78 − 18) = 90).
    pub fn seq_start_frame(&self) -> i64 {
        self.source.source_range_frames[0] + self.ec.seq_origin - self.ec.comp_origin
    }
}

/// The whole manifest: schema, joint revision and every binding record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// `effectcraft-filmcraft-bindings/v1`.
    pub schema: String,
    /// Joint revision this manifest was committed at (decimal string).
    pub joint_revision: String,
    pub bindings: Vec<BindingRecord>,
}

impl Manifest {
    /// An empty manifest at joint revision 0.
    pub fn new() -> Self {
        Manifest { schema: "effectcraft-filmcraft-bindings/v1".into(), joint_revision: "0".into(), bindings: Vec::new() }
    }

    /// Insert or replace the record with the same `binding_id`.
    pub fn upsert(&mut self, record: BindingRecord) {
        match self.bindings.iter_mut().find(|b| b.binding_id == record.binding_id) {
            Some(slot) => *slot = record,
            None => self.bindings.push(record),
        }
    }

    /// Remove a binding by id; returns whether it was there.
    pub fn remove(&mut self, binding_id: &str) -> bool {
        let before = self.bindings.len();
        self.bindings.retain(|b| b.binding_id != binding_id);
        self.bindings.len() != before
    }

    /// The record for an overlay clip id, when one exists (the reverse-lookup entry point).
    pub fn by_overlay_clip(&self, clip: &str) -> Option<&BindingRecord> {
        self.bindings.iter().find(|b| b.overlay.as_ref().is_some_and(|o| o.clip == clip))
    }

    /// The record whose source clip is `clip`.
    pub fn by_source_clip(&self, clip: &str) -> Option<&BindingRecord> {
        self.bindings.iter().find(|b| b.source.clip == clip)
    }

    /// Parse a manifest from JSON text.
    pub fn from_json(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| format!("the binding manifest does not parse: {e}"))
    }

    /// Serialise (pretty, stable field order for hash comparisons).
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|e| e.to_string())
    }
}

impl Default for Manifest {
    fn default() -> Self {
        Self::new()
    }
}

/// Build the decimal-string JSON form of a clip reference (what the snapshot and receipts carry).
pub fn clip_ref_json(c: &ClipRef) -> Value {
    serde_json::to_value(c).unwrap_or(Value::Null)
}

/// Read a clip reference back from its JSON form, validating every id as a decimal string.
pub fn clip_ref_from_json(v: &Value) -> Result<ClipRef, String> {
    Ok(ClipRef {
        sequence: boundary::parse_id(v.get("sequence").ok_or("no sequence")?)?.to_string(),
        track: boundary::parse_id(v.get("track").ok_or("no track")?)?.to_string(),
        clip: boundary::parse_id(v.get("clip").ok_or("no clip")?)?.to_string(),
        item: boundary::parse_id(v.get("item").ok_or("no item")?)?.to_string(),
        source_range_frames: serde_json::from_value(v.get("source_range_frames").cloned().unwrap_or(Value::Null))
            .map_err(|e| format!("source_range_frames: {e}"))?,
        speed_percent: serde_json::from_value(v.get("speed_percent").cloned().unwrap_or(Value::Null)).map_err(|e| format!("speed_percent: {e}"))?,
        reverse: v.get("reverse").and_then(Value::as_bool).unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baseline_record() -> BindingRecord {
        BindingRecord {
            binding_id: boundary::id_to_string(1),
            mode: "overlay".into(),
            source: ClipRef {
                sequence: boundary::id_to_string(1),
                track: boundary::id_to_string(2),
                clip: boundary::id_to_string(3),
                item: boundary::id_to_string(4),
                source_range_frames: [30, 150],
                speed_percent: 100,
                reverse: false,
            },
            ec: EcRef {
                project: "/roots/work/b.ecproj".into(),
                comp: boundary::id_to_string(9),
                comp_frames: 144,
                comp_origin: 18,
                seq_origin: 78,
                comp_fps: [30, 1],
            },
            master: MasterRef { path: "/roots/work/stage/b-001.mov".into(), sha256: "sha256:00".into(), frames: 144, has_alpha: true, master_in_frames: 12 },
            overlay: None,
            handles: [12, 12],
            fc_generation: "1".into(),
            joint_revision: "1".into(),
        }
    }

    #[test]
    fn the_baseline_maps_sequence_126_to_source_66_and_comp_48() {
        let r = baseline_record();
        // The vector's probe: seq 126 → source 66 → comp 48 (and the half-open window edges).
        assert_eq!(r.source_frame_at(126), Some(66));
        assert_eq!(r.comp_frame_at(126), Some(48));
        assert_eq!(r.source_frame_at(90), Some(30));
        assert_eq!(r.comp_frame_at(180), Some(102));
        // Manifest lookup by ids round-trips through JSON.
        let mut m = Manifest::new();
        m.upsert(r.clone());
        let text = m.to_json().unwrap();
        let back = Manifest::from_json(&text).unwrap();
        assert_eq!(back, m);
        assert_eq!(back.by_source_clip(&boundary::id_to_string(3)).unwrap().binding_id, "1");
        let mut placed = r;
        placed.overlay =
            Some(OverlayRef { item: boundary::id_to_string(501), track: boundary::id_to_string(5), clip: boundary::id_to_string(502), track_index: 0 });
        let mut m2 = Manifest::new();
        m2.upsert(placed);
        assert_eq!(m2.by_overlay_clip(&boundary::id_to_string(502)).unwrap().binding_id, "1");
        assert!(m2.remove(&boundary::id_to_string(1)));
        assert!(!m2.remove(&boundary::id_to_string(1)));
    }

    #[test]
    fn clip_refs_validate_ids_on_the_way_back() {
        let c = baseline_record().source;
        let v = clip_ref_json(&c);
        assert_eq!(clip_ref_from_json(&v).unwrap(), c);
        let mut bad = v.clone();
        bad["clip"] = serde_json::json!("3x");
        assert!(clip_ref_from_json(&bad).is_err(), "a non-decimal id must be refused");
    }
}
