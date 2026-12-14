//! References bound to real frames, selections, plans and capabilities: the only handles the
//! viewer, external SDK and adapters pass around. A reference names its session and project
//! generation; the runtime refuses it once either moves on.

use serde::{Deserialize, Serialize};

use crate::ids::{CompId, InstancePath, LayerId, PlanId, ProjectEpoch, PropertyUid, Revision, SessionId};
use crate::time::{CompFrame, CompFrameRange};

/// A prepared plan: single-use, valid only on the baseline revision it was made from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PlanRef {
    pub id: PlanId,
    /// Content fingerprint of the normalized intent (hex). Apply verifies it, so a plan cannot
    /// be swapped for another plan with the same id.
    pub fingerprint: String,
    pub session: SessionId,
    pub epoch: ProjectEpoch,
    /// The revision the preview compared against; a later revision expires the plan.
    pub baseline: Revision,
}

impl PlanRef {
    /// Whether the plan was made against `revision` and the session/epoch are still the same.
    pub fn is_current(&self, session: &SessionId, epoch: ProjectEpoch, revision: Revision) -> bool {
        self.session == *session && self.epoch == epoch && self.baseline == revision
    }
}

/// One actually presented frame, with everything needed to map a pointer back onto the
/// composition: the engine frame, its time, view and render options.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameRef {
    pub id: String,
    pub session: SessionId,
    pub epoch: ProjectEpoch,
    pub revision: Revision,
    pub comp: CompId,
    /// The frame the engine was asked for and the one actually shown (they differ while a
    /// request is still in flight).
    pub requested_frame: CompFrame,
    pub frame: CompFrame,
    /// The tick of `frame` in the comp's exact rational frame rate.
    pub tick: i64,
    pub fps_num: i64,
    pub fps_den: i64,
    /// Source picture size in pixels.
    pub width: u32,
    pub height: u32,
    /// Display size after proxy scaling (may differ from the source size).
    pub display_width: u32,
    pub display_height: u32,
    /// Proxy sampling ratio, 1.0 for full resolution.
    pub proxy_scale: f64,
    /// Pixel format of the delivered picture ("rgba8-srgb", "rgba16-linear", …).
    pub pixel_format: String,
    /// Row stride in bytes.
    pub stride: u64,
    pub color_space: String,
    /// Alpha convention of the delivered picture ("straight", "premultiplied").
    pub alpha: String,
    /// Opaque fingerprint of the camera and render settings this frame was drawn with.
    pub render_fingerprint: String,
}

/// One selected object, as the user confirmed it (composition coordinates at `frame`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SelectedObject {
    pub layer: LayerId,
    /// The leaf property, when the selection is a property (else the layer itself).
    pub property: Option<PropertyUid>,
    #[serde(default)]
    pub instance: InstancePath,
    /// Pointer position in composition coordinates, when the selection came from a click/drag.
    pub coords: Option<[f64; 2]>,
    /// Composition-space bounding box `[x, y, width, height]`, when a box was drawn.
    pub bbox: Option<[f64; 4]>,
    /// Why this object is listed (the candidate/ambiguity basis a person confirmed).
    pub basis: String,
}

/// A stable selection the user explicitly shared. Moving the pointer never retargets it; it
/// carries no credentials and only what the user shared.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SelectionRef {
    pub id: String,
    pub session: SessionId,
    pub epoch: ProjectEpoch,
    pub revision: Revision,
    pub comp: CompId,
    /// The frame the user selected at.
    pub frame: CompFrame,
    /// The confirmed time scope of the selection.
    pub range: CompFrameRange,
    pub objects: Vec<SelectedObject>,
}

/// One capability of the runtime or an adapter, with the reason when unavailable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capability {
    pub id: CapabilityId,
    /// The first contract/runtime version that provides it.
    pub since: u32,
    pub available: bool,
    /// Why it is unavailable (missing optional component, unsupported mapping, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Capability ids the contracts name. Adapters report the same table; a missing native capability
/// must be reported as such, never silently replaced by per-frame legacy commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityId {
    /// Read a full property snapshot (raw keys, overrides, expression, effective values).
    BatchRead,
    /// Preview a typed plan without publishing.
    Preview,
    /// Apply one plan as one native transaction.
    Apply,
    /// Undo/redo restores the whole plan in one step.
    Undo,
    /// Interval modifier with persisted, undoable semantics.
    IntervalModifier,
    /// Grouped key write in one transaction.
    GroupedKeys,
    /// Expression evaluation in snapshots.
    Expressions,
    /// Time remapping/nested comps in interval operations.
    TimeRemap,
    /// Frame delivery as limited binary references.
    FrameDelivery,
    /// Picking candidates from a presented frame.
    Picking,
    /// Stable selection references.
    SelectionRefs,
    /// Code Mode: batch read, client-side plan construction, single submit.
    CodeMode,
    /// MCP adapter to the same plans and receipts.
    McpAdapter,
    /// CLI adapter to the same plans and receipts.
    CliAdapter,
    /// FilmCraft worker (optional editing mode).
    FcWorker,
    /// GPU compositing.
    GpuRender,
    /// Final export with audio.
    FinalExport,
    /// Local commercial license checks and export quota.
    Commercial,
}

/// The runtime's full capability report.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilityTable(pub Vec<Capability>);

impl CapabilityTable {
    pub fn get(&self, id: CapabilityId) -> Option<&Capability> {
        self.0.iter().find(|c| c.id == id)
    }
    pub fn is_available(&self, id: CapabilityId) -> bool {
        self.get(id).is_some_and(|c| c.available)
    }
    /// Add or replace one capability.
    pub fn set(&mut self, capability: Capability) {
        match self.0.iter_mut().find(|c| c.id == capability.id) {
            Some(c) => *c = capability,
            None => self.0.push(capability),
        }
    }
    /// Mark a capability unavailable with `reason`, unless it was not listed before.
    pub fn unavailable(&mut self, id: CapabilityId, since: u32, reason: impl Into<String>) {
        self.set(Capability { id, since, available: false, reason: Some(reason.into()) });
    }
}
