//! Typed edit operations and plans: what a caller may ask the native runtime to do.
//!
//! A plan is data, not code: the runtime validates the whole plan, then publishes it as one
//! native transaction (one history step, one revision, one `ProjectChanged`, one receipt).

use effectcraft_keyframe::Value;
use effectcraft_time::Tick;
use serde::{Deserialize, Serialize};

use crate::ids::{CompId, InstancePath, LayerId, PropertyUid, RequestId, Revision};
use crate::time::{CompFrameRange, LayerTick};

/// A channel selection for interval operations; bit 0 = x, 1 = y, 2 = z, 3 = w.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChannelMask(pub u8);

impl ChannelMask {
    pub const X: ChannelMask = ChannelMask(0b0001);
    pub const Y: ChannelMask = ChannelMask(0b0010);
    pub const Z: ChannelMask = ChannelMask(0b0100);
    pub const W: ChannelMask = ChannelMask(0b1000);
    pub const XY: ChannelMask = ChannelMask(0b0011);
    pub const XYZ: ChannelMask = ChannelMask(0b0111);
    pub const ALL: ChannelMask = ChannelMask(0b1111);

    pub fn contains(self, component: usize) -> bool {
        component < 8 && self.0 & (1 << component) != 0
    }
    pub fn is_empty(self) -> bool {
        self.0 & 0b1111 == 0
    }
    /// The mask with at most `dims` components (bits above the value's dimensions cleared).
    pub fn within(self, dims: usize) -> Self {
        Self(self.0 & ((1u8 << dims.min(8)) - 1))
    }
}

/// The typed target of an edit: ids only, resolved strictly by identity. The runtime refuses a
/// target that no longer exists instead of falling back to a name, a list position or the
/// current selection.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Target {
    pub comp: CompId,
    pub layer: LayerId,
    pub property: PropertyUid,
    /// Empty or root for the opened composition; one step per nested instance.
    #[serde(default)]
    pub instance: InstancePath,
}

impl Target {
    pub fn new(comp: CompId, layer: LayerId, property: PropertyUid) -> Self {
        Self { comp, layer, property, instance: InstancePath::default() }
    }
}

/// One edit operation. The variants are closed: the runtime only accepts operations it can
/// execute natively; anything else is a typed error, never a silent fallback to per-frame
/// commands.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Operation {
    /// Multiply the selected numeric channels of the target by `factor` inside `range`
    /// (composition frames), leaving its original keys, expression and values outside the range
    /// untouched. The runtime applies the modifier once per instance after expression evaluation
    /// and before geometry transforms. `factor` must be finite. `overwrite` replaces an existing
    /// modifier on the same range and channels instead of stacking a second one; the default
    /// (`false`) refuses the range as ambiguous.
    Multiply {
        range: CompFrameRange,
        channels: ChannelMask,
        factor: f64,
        #[serde(default)]
        overwrite: bool,
    },
    /// Replace or add the given keys in one operation. Times are layer ticks: the SDK treats
    /// them exactly as stored and checks for collisions before publishing. `overwrite` replaces
    /// existing keys at the same layer times instead of refusing them; the default (`false`)
    /// refuses: an overwrite is only ever explicit.
    WriteKeys {
        keys: Vec<KeyWrite>,
        #[serde(default)]
        overwrite: bool,
    },
}

/// One typed key to write. `in_interp`/`out_interp` set the interpolation of a *new* key; an
/// existing key at the same time keeps its interpolation and metadata, as the engine's
/// keyframe semantics require.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeyWrite {
    pub time: LayerTick,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_interp: Option<KeyInterp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_interp: Option<KeyInterp>,
    /// Keyframe label index (0 = none).
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub label: u8,
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

/// The contract-level interpolation of a key side (the engine's `Interp`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyInterp {
    #[default]
    Linear,
    Bezier,
    Hold,
}

impl KeyWrite {
    pub fn linear(time: Tick, value: Value) -> Self {
        Self { time: LayerTick(time), value, in_interp: None, out_interp: None, label: 0 }
    }
}

/// A complete edit request: one target, one scope, one operation sequence, one request id and
/// the revision the caller believes is current.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditPlan {
    pub request_id: RequestId,
    pub target: Target,
    pub expected_revision: Revision,
    pub operations: Vec<Operation>,
}

/// What a preview produced: the plan reference (single-use), its baseline, the concrete
/// differences and the frames that may change. `affected = None` means the runtime could not
/// bound the impact and consumers must recompute everything.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanPreview {
    pub plan: crate::refs::PlanRef,
    pub target: Target,
    pub baseline: Revision,
    /// Frame ranges whose pixels may change (half-open; None = unknown/whole clip).
    pub affected: Option<Vec<CompFrameRange>>,
    /// Control frames the preview compared: (frame, before value, after value).
    pub control_frames: Vec<ControlFrame>,
    /// Differences: one entry per operation that actually changes anything.
    pub changes: Vec<PreviewChange>,
    /// Warnings that do not block the plan (e.g. neighbor interpolation will change).
    pub warnings: Vec<String>,
}

/// One frame sampled by a preview.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ControlFrame {
    pub frame: crate::time::CompFrame,
    pub before: Option<Value>,
    pub after: Option<Value>,
}

/// One operation's previewed effect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreviewChange {
    pub operation: usize,
    pub description: String,
    /// Samples of the values the operation changes (bounded; the full read is a separate call).
    pub samples: Vec<ControlFrame>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_masks_select_components() {
        assert!(ChannelMask::XY.contains(0));
        assert!(ChannelMask::XY.contains(1));
        assert!(!ChannelMask::XY.contains(2));
        assert!(ChannelMask::ALL.contains(3));
        assert_eq!(ChannelMask::ALL.within(2), ChannelMask::XY);
    }

    /// JSON written before the `overwrite` field still deserializes, as the default (refuse
    /// overwrites), and an explicit `overwrite` round-trips (D01-03: committed plan JSON on the
    /// wire keeps working).
    #[test]
    fn overwrite_defaults_to_refusing_and_round_trips() {
        let legacy = r#"{"Multiply": {"range": {"start": 120, "end": 180}, "channels": 3, "factor": 1.2}}"#;
        let op: Operation = serde_json::from_str(legacy).expect("legacy JSON");
        assert_eq!(op, Operation::Multiply { range: CompFrameRange::new(120, 180).expect("range"), channels: ChannelMask(3), factor: 1.2, overwrite: false });
        let legacy_keys = r#"{"WriteKeys": {"keys": [{"time": 508032000000, "value": {"t": "Vec3", "v": [100.0, 100.0, 100.0]}}]}}"#;
        let op: Operation = serde_json::from_str(legacy_keys).expect("legacy JSON");
        assert!(matches!(op, Operation::WriteKeys { overwrite: false, .. }), "{op:?}");
        let explicit = r#"{"Multiply": {"range": {"start": 120, "end": 180}, "channels": 3, "factor": 1.2, "overwrite": true}}"#;
        let op: Operation = serde_json::from_str(explicit).expect("explicit JSON");
        let json = serde_json::to_string(&op).expect("serialize");
        assert!(json.contains("\"overwrite\":true"), "{json}");
    }
}
