//! The time domains the contracts keep apart (docs/native-sdk.zh-CN.md §3).
//!
//! Composition frames are zero-based and ranges are left-closed, right-open `[start, end)`.
//! Layer time moves with the layer's start time and stretch, sequence time belongs to a FilmCraft
//! sequence and source time samples the original media. A value read in one domain can never
//! stand in for another: converts only at explicit mapping points, with the exact rational frame
//! rate.

use effectcraft_time::{FrameRate, TICKS_PER_SECOND, Tick};
use serde::{Deserialize, Serialize};

/// A zero-based composition frame number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CompFrame(pub i64);

impl CompFrame {
    pub const fn new(frame: i64) -> Self {
        Self(frame)
    }
    /// The first tick of this frame at `fps`.
    pub fn tick(self, fps: FrameRate) -> Tick {
        fps.tick_of(self.0)
    }
}

/// A zero-based FilmCraft sequence frame number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SequenceFrame(pub i64);

impl SequenceFrame {
    pub const fn new(frame: i64) -> Self {
        Self(frame)
    }
    pub fn tick(self, fps: FrameRate) -> Tick {
        fps.tick_of(self.0)
    }
}

/// A time in layer time (`Layer.layer_time`), the domain keyframes are stored in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LayerTick(pub Tick);

/// A time in FilmCraft sequence time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SequenceTick(pub Tick);

/// A time in source-media time (a decoded source frame sample).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceTick(pub Tick);

/// A FilmCraft effect-evaluation time. It differs from the source sample in a hold and from the
/// sequence time under speed changes; see docs/filmcraft-editing.zh-CN.md#fc-effect-time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FcEffectTick(pub Tick);

/// A half-open composition frame range `[start, end)`, as external requests use it.
///
/// The fields are private: a range only ever comes from [`CompFrameRange::new`],
/// [`CompFrameRange::single`] or a validated deserialize, so `len` and `inclusive_end` can never
/// overflow on hostile input (a derived `Deserialize` on public fields would accept
/// `start = i64::MIN, end = i64::MAX` and panic on the subtraction).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub struct CompFrameRange {
    start: CompFrame,
    end: CompFrame,
}

impl<'de> serde::Deserialize<'de> for CompFrameRange {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        struct Raw {
            start: i64,
            end: i64,
        }
        let raw = Raw::deserialize(d)?;
        Self::new(raw.start, raw.end).ok_or_else(|| serde::de::Error::custom("a frame range must satisfy 0 <= start < end"))
    }
}

impl CompFrameRange {
    /// A range. Returns `None` for an empty (`start >= end`), inverted or negative range: the
    /// runtime refuses such a write rather than treating it as a whole-clip edit.
    pub fn new(start: i64, end: i64) -> Option<Self> {
        if start < 0 || end <= start {
            return None;
        }
        Some(Self { start: CompFrame(start), end: CompFrame(end) })
    }

    /// One frame: `[frame, frame + 1)`.
    pub fn single(frame: i64) -> Option<Self> {
        Self::new(frame, frame.checked_add(1)?)
    }

    /// The range's first frame.
    pub fn start(self) -> CompFrame {
        self.start
    }
    /// The range's first frame past its end.
    pub fn end(self) -> CompFrame {
        self.end
    }

    /// The number of frames in the range. Never overflows: a validated range has
    /// `0 <= start < end <= i64::MAX`, so the difference fits.
    pub fn len(self) -> i64 {
        self.end.0 - self.start.0
    }
    pub fn is_empty(self) -> bool {
        self.end.0 <= self.start.0
    }
    pub fn contains(self, frame: i64) -> bool {
        self.start.0 <= frame && frame < self.end.0
    }

    /// The half-open tick range at `fps`: `[tick_of(start), tick_of(end))`. The end tick is the
    /// first tick of the end frame, so every frame boundary and shutter sub-sample inside the
    /// range is included by `start_tick <= t < end_tick`.
    pub fn ticks(self, fps: FrameRate) -> (Tick, Tick) {
        (fps.tick_of(self.start.0), fps.tick_of(self.end.0))
    }

    /// The range including its last frame, for APIs like `PreviewPlan` whose end is inclusive.
    /// Never underflows: a validated range has `end >= 1`.
    pub fn inclusive_end(self) -> CompFrame {
        CompFrame(self.end.0 - 1)
    }
}

/// One consistent reading of the same instant in every domain (the five-time sample of
/// docs/filmcraft-editing.zh-CN.md#fc-effect-time). A domain the input does not reach stays
/// `None`; filling a missing domain with 0 or reusing another domain's value is forbidden.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TimeRecord {
    /// FilmCraft sequence frame.
    pub sequence: Option<SequenceFrame>,
    /// FilmCraft sequence time.
    pub sequence_tick: Option<SequenceTick>,
    /// Source picture sample.
    pub source: Option<SourceTick>,
    /// FilmCraft effect time (may run ahead of the picture in a hold).
    pub fc_effect: Option<FcEffectTick>,
    /// EffectCraft composition frame.
    pub comp: Option<CompFrame>,
    /// EffectCraft comp time.
    pub comp_tick: Option<Tick>,
    /// Layer time (the time keyframes are stored at).
    pub layer: Option<LayerTick>,
}

impl TimeRecord {
    /// Names the domains this record leaves empty (for diagnostics and previews).
    pub fn missing(&self) -> Vec<&'static str> {
        let mut out = vec![];
        if self.sequence.is_none() {
            out.push("sequence");
        }
        if self.sequence_tick.is_none() {
            out.push("sequenceTick");
        }
        if self.source.is_none() {
            out.push("source");
        }
        if self.fc_effect.is_none() {
            out.push("fcEffect");
        }
        if self.comp.is_none() {
            out.push("comp");
        }
        if self.comp_tick.is_none() {
            out.push("compTick");
        }
        if self.layer.is_none() {
            out.push("layer");
        }
        out
    }
}

/// Ticks in one second, for external callers that convert ticks themselves.
pub const TICKS_PER_SECOND_I64: i64 = TICKS_PER_SECOND;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_rejects_empty_and_inverted() {
        assert!(CompFrameRange::new(120, 120).is_none());
        assert!(CompFrameRange::new(180, 120).is_none());
        assert!(CompFrameRange::new(-1, 120).is_none());
        let r = CompFrameRange::new(120, 180).expect("valid range");
        assert_eq!(r.len(), 60);
        assert!(r.contains(120));
        assert!(r.contains(179));
        assert!(!r.contains(180));
        assert_eq!(r.inclusive_end(), CompFrame(179));
    }

    #[test]
    fn range_ticks_are_half_open() {
        let r = CompFrameRange::new(120, 180).expect("valid range");
        let (start, end) = r.ticks(FrameRate::FPS_30);
        assert_eq!(start.0, 120 * 8_467_200_000);
        assert_eq!(end.0, 180 * 8_467_200_000);
        // A shutter sub-sample one tick before the end belongs to the range.
        assert!(end - Tick(1) >= start);
    }
}
