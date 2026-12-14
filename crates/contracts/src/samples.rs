//! The shared acceptance samples of D00-02 (docs/development/ACCEPTANCE.md#shared-cases): the
//! inputs every entry point must derive the same answer from, the protected items, and the
//! failure cases S02–S06 and A04–A07 re-run. Values are requirements, not evidence: a sample
//! existing here never means an entry has passed it.

use effectcraft_keyframe::Value;
use effectcraft_time::{FrameRate, Tick};
use serde::{Deserialize, Serialize};

use crate::ids::{CompId, LayerId, PropertyUid, Revision};
use crate::ops::{ChannelMask, KeyWrite, Target};
use crate::time::{CompFrame, CompFrameRange};

/// The reproducible 1920 × 1080, 30 fps, 240-frame dual-halo project A01 is measured on.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioBaseline {
    pub width: u32,
    pub height: u32,
    pub fps_num: i64,
    pub fps_den: i64,
    /// Composition frames.
    pub frames: i64,
    pub sample_rate: u32,
    /// Samples per frame per channel (48 kHz at 30 fps).
    pub samples_per_frame: u32,
    /// Samples per channel in the whole export (8 s at 48 kHz).
    pub samples_per_channel: u32,
    /// Markers: (comp frame, channel 0 = left / 1 = right, first sample, sample count).
    pub markers: [(i64, u8, u32, u32); 3],
    /// Samples at the start of each marker that are +8192; the rest of the marker is −8192.
    pub marker_amplitude: i16,
    pub marker_half: u32,
}

/// A01's audio contract (docs/agent-viewer.zh-CN.md#a01-audio): a lossless stereo PCM track with
/// three exact markers, and a second export with no track that must not invent one.
pub const AUDIO_BASELINE: AudioBaseline = AudioBaseline {
    width: 1920,
    height: 1080,
    fps_num: 30,
    fps_den: 1,
    frames: 240,
    sample_rate: 48_000,
    samples_per_frame: 1_600,
    samples_per_channel: 384_000,
    markers: [(30, 0, 48_000, 480), (126, 1, 201_600, 480), (210, 0, 336_000, 480)],
    marker_amplitude: 8_192,
    marker_half: 240,
};

/// The symbolic identities of the dual-halo project, as the contract examples name them; D00-03
/// resolves the roles to a real project's ids before any plan runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HaloIds {
    pub comp: CompId,
    pub right_halo: LayerId,
    pub left_halo: LayerId,
    pub right_halo_scale: PropertyUid,
    pub right_halo_brightness: PropertyUid,
    pub right_halo_track: PropertyUid,
}

/// The contract's canonical identities (the JSON sample in agent-viewer §4.3).
pub const HALO_IDS: HaloIds = HaloIds {
    comp: CompId(7),
    right_halo: LayerId(23),
    left_halo: LayerId(24),
    right_halo_scale: PropertyUid(81),
    right_halo_brightness: PropertyUid(82),
    right_halo_track: PropertyUid(83),
};

/// The interval sample A04 runs on the independent composition: select at comp frame 126, write
/// `[120, 180)` only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MultiplySample {
    pub id: &'static str,
    pub target: Target,
    pub selected_frame: CompFrame,
    pub range: CompFrameRange,
    pub channels: ChannelMask,
    pub factor: f64,
    /// Frames whose effective value must be the original × factor (half-open).
    pub changed: CompFrameRange,
    /// Boundary probes that must keep their original value (and every other out-of-range frame).
    pub protected_frames: Vec<i64>,
}

/// A04, independent composition.
pub fn a04_multiply() -> MultiplySample {
    // 120 < 180 and both are non-negative, so `new` cannot fail; the unreachable branch still
    // exists without `expect` (the crate denies it outside tests) and yields the default range.
    let range = CompFrameRange::new(120, 180).unwrap_or_default();
    MultiplySample {
        id: "A04-independent",
        target: Target::new(HALO_IDS.comp, HALO_IDS.right_halo, HALO_IDS.right_halo_scale),
        selected_frame: CompFrame(126),
        range,
        channels: ChannelMask::XY,
        factor: 1.2,
        changed: range,
        protected_frames: vec![119, 180],
    }
}

/// The five-time mapping sample T04: sequence 126 → source 66 → comp 48, and sequence
/// `[120, 180)` → source `[60, 120)` → comp `[42, 102)`. Sequence 36 also samples source 66 but
/// belongs to the earlier clip and must stay untouched.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FilmcraftMultiplySample {
    pub id: &'static str,
    /// The sequence frame the user selected.
    pub sequence_frame: i64,
    /// The source picture sample that frame decodes.
    pub source_frame: i64,
    /// The EffectCraft comp frame the binding maps it to.
    pub comp_frame: i64,
    /// The external, half-open sequence range.
    pub sequence_range: (i64, i64),
    /// The half-open source range it maps to.
    pub source_range: (i64, i64),
    /// The half-open comp range actually written.
    pub comp_range: (i64, i64),
    pub factor: f64,
    /// Changed comp frames (60).
    pub changed_frames: i64,
    /// Sequence frames outside the write, including the same-source frame of clip A.
    pub protected_sequence_frames: Vec<i64>,
}

/// T04, filmcraft clip B.
pub fn t04_multiply() -> FilmcraftMultiplySample {
    FilmcraftMultiplySample {
        id: "T04-filmcraft-B",
        sequence_frame: 126,
        source_frame: 66,
        comp_frame: 48,
        sequence_range: (120, 180),
        source_range: (60, 120),
        comp_range: (42, 102),
        factor: 1.2,
        changed_frames: 60,
        protected_sequence_frames: vec![36, 119, 180],
    }
}

/// The 60-key benchmark group (docs/native-sdk.zh-CN.md#sdk-benchmark): time
/// `(60 + i) × 8_467_200_000` layer ticks and XYZ percent `(101 + i % 7, 102 + i % 5, 100)`.
/// A `count` whose last tick would leave the tick range yields fewer keys than asked for; the
/// benchmark sizes stay far below it.
pub fn benchmark_keys(count: usize) -> Vec<KeyWrite> {
    (0..count)
        .filter_map(|i| {
            let t = (60 + i as i64).checked_mul(8_467_200_000).filter(|t| (Tick::MIN.0..=Tick::MAX.0).contains(t)).map(Tick)?;
            let v = Value::Vec3([(101 + i % 7) as f64, (102 + i % 5) as f64, 100.0]);
            Some(KeyWrite::linear(t, v))
        })
        .collect()
}

/// A failure case: which samples must be refused, with which code, and that nothing at all may
/// be published (no history, revision, event, id allocation, undo/redo change or success log).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureSample {
    pub id: &'static str,
    pub code: crate::error::ErrorCode,
    pub nothing_published: bool,
}

/// The failure samples D00-02 commits to; S04/S05 verify them at the runtime.
pub const FAILURE_SAMPLES: &[FailureSample] = &[
    FailureSample { id: "stale-selection", code: crate::error::ErrorCode::StaleSelection, nothing_published: true },
    FailureSample { id: "wrong-epoch", code: crate::error::ErrorCode::WrongEpoch, nothing_published: true },
    FailureSample { id: "same-request-retry", code: crate::error::ErrorCode::VersionConflict, nothing_published: true },
    FailureSample { id: "same-id-different-params", code: crate::error::ErrorCode::RequestConflict, nothing_published: true },
    FailureSample { id: "last-operation-fails", code: crate::error::ErrorCode::DuplicateKeyTime, nothing_published: true },
    FailureSample { id: "expired-plan", code: crate::error::ErrorCode::StalePlan, nothing_published: true },
    FailureSample { id: "out-of-policy", code: crate::error::ErrorCode::PolicyRefused, nothing_published: true },
];

/// An empty (no-op) request: a valid plan whose requested values already hold. The receipt is
/// `NoOp`; the revision does not move, no history is recorded, and an existing redo branch stays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoOpSample {
    /// A multiply by 1.0 on an in-range interval is the canonical no-op.
    pub factor: f64,
    pub revision_unchanged: bool,
    pub redo_branch_preserved: bool,
}

/// A request already applied: retrying it returns the original receipt and the current revision
/// instead of applying it again (the redo branch it created stays).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RetrySample {
    pub request_id: crate::ids::RequestId,
    pub original_receipt_revision: Revision,
    /// The revision after all retries (the edit is not re-applied, undone or redone).
    pub expected_revision_after_retry: Revision,
}

/// The layer time of a composition frame for a layer with no start offset or stretch.
pub fn layer_tick(frame: i64, fps: FrameRate) -> Tick {
    fps.tick_of(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::Operation;
    use crate::time::LayerTick;

    #[test]
    fn audio_baseline_arithmetic() {
        let total = AUDIO_BASELINE.samples_per_frame * AUDIO_BASELINE.frames as u32;
        assert_eq!(total, AUDIO_BASELINE.samples_per_channel);
        for (frame, _, first, count) in AUDIO_BASELINE.markers {
            // Markers start on a frame boundary and fit in the timeline.
            assert_eq!(first % AUDIO_BASELINE.samples_per_frame, 0);
            assert_eq!(first, frame as u32 * AUDIO_BASELINE.samples_per_frame);
            assert_eq!(count, 480);
            assert!(first + count <= AUDIO_BASELINE.samples_per_channel);
        }
        // Channels alternate left/right/left.
        assert_eq!(AUDIO_BASELINE.markers.iter().filter(|m| m.1 == 0).count(), 2);
        assert_eq!(AUDIO_BASELINE.markers.iter().filter(|m| m.1 == 1).count(), 1);
    }

    #[test]
    fn a04_range_is_sixty_frames() {
        let s = a04_multiply();
        assert_eq!(s.range.len(), 60);
        assert_eq!(s.changed.len(), 60);
        assert!(s.range.contains(s.selected_frame.0));
        assert!(!s.protected_frames.iter().any(|f| s.range.contains(*f)));
    }

    #[test]
    fn t04_mapping_is_consistent() {
        let s = t04_multiply();
        // Sequence 126 is 36 frames into clip B; B shows source from 30.
        assert_eq!(s.sequence_frame - 90 + 30, s.source_frame);
        // The comp adds the 12-frame head room.
        assert_eq!(s.sequence_frame - 90 + 12, s.comp_frame);
        // Both ranges shift by the same offsets and stay 60 frames long.
        let (sq, sc, cm) = (s.sequence_range, s.source_range, s.comp_range);
        assert_eq!(sq.1 - sq.0, 60);
        assert_eq!(sc.1 - sc.0, 60);
        assert_eq!(cm.1 - cm.0, 60);
        assert_eq!(sc.0 - sq.0, -60);
        assert_eq!(cm.0 - sq.0, -78);
        // The same-source frame of clip A is outside the write.
        assert!(s.protected_sequence_frames.contains(&36));
        assert!(!(sq.0..sq.1).contains(&36));
    }

    #[test]
    fn benchmark_keys_match_the_spec() {
        let keys = benchmark_keys(60);
        assert_eq!(keys.len(), 60);
        assert_eq!(keys[0].time, LayerTick(Tick(60 * 8_467_200_000)));
        assert_eq!(keys[59].time, LayerTick(Tick(119 * 8_467_200_000)));
        let Value::Vec3(v) = &keys[0].value else { panic!("vec3") };
        assert_eq!(*v, [101.0, 102.0, 100.0]);
        let Value::Vec3(v) = &keys[59].value else { panic!("vec3") };
        assert_eq!(*v, [(101 + 59 % 7) as f64, (102 + 59 % 5) as f64, 100.0]);
    }

    #[test]
    fn operations_are_typed() {
        let s = a04_multiply();
        let op = Operation::Multiply { range: s.range, channels: s.channels, factor: s.factor, overwrite: false };
        let json = serde_json::to_string(&op).unwrap_or_default();
        assert!(json.contains("\"Multiply\""));
    }
}
