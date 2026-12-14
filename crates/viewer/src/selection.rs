//! Stable selection references (D02-05): the credential-free `SelectionRef` the user explicitly
//! shares, its decimal-string web codec, and its invalidation on deletion or project replacement.
//!
//! A selection is built from confirmed pick candidates at a frame and a `[start, end)` scope. It
//! carries no access token (the loopback server's bearer credential never enters it), it is never
//! retargeted by cursor movement, and browsing, picking, highlighting, copying and clearing it
//! are pure reads that produce **zero** undo-history steps (A03, D02-05). At the web boundary the
//! 64-bit ids, revisions and ticks are decimal strings, so a JavaScript client's
//! `Number.MAX_SAFE_INTEGER` never truncates them (docs/development/CONTRACTS.md).

use effectcraft_contracts::error::ErrorCode;
use effectcraft_contracts::ids::{CompId, LayerId, ProjectEpoch, PropertyUid, Revision, SessionId};
use effectcraft_contracts::refs::{FrameRef, SelectedObject, SelectionRef};
use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_engine::Session;
use serde_json::{Value, json};

use crate::pick::{Basis, Candidate};

/// A store of the selections a user has explicitly shared in one session. It owns no project
/// state: `share`, `get`, `clear` and `validate` are pure, so nothing here ever bumps the session
/// revision or pushes an undo step (D02-05: "浏览、复制、退出选区全程不生成工程历史").
#[derive(Clone, Debug, Default)]
pub struct SelectionStore {
    next_id: u64,
    stored: Vec<SelectionRef>,
}

impl SelectionStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Share a selection: assign it a short reference id, store it and hand it back. The caller
    /// builds the `SelectionRef` from the confirmed candidates (this never edits the project).
    pub fn share(&mut self, mut sel: SelectionRef) -> SelectionRef {
        self.next_id += 1;
        sel.id = format!("selection-{}", self.next_id);
        self.stored.push(sel.clone());
        sel
    }

    /// A stored selection by id, or `None` when no such reference was shared.
    pub fn get(&self, id: &str) -> Option<&SelectionRef> {
        self.stored.iter().find(|s| s.id == id)
    }

    /// Drop every stored selection (the user cleared or replaced their selection). Pure: no
    /// project state changes.
    pub fn clear(&mut self) {
        self.stored.clear();
    }

    pub fn len(&self) -> usize {
        self.stored.len()
    }
    pub fn is_empty(&self) -> bool {
        self.stored.is_empty()
    }

    /// Whether `sel` is still valid against the live `session`: the same session and project
    /// generation, and every selected layer (and property, when the selection is a property) still
    /// exists. A replaced project or session is [`ErrorCode::WrongEpoch`]; a deleted layer or
    /// property is [`ErrorCode::StaleSelection`]. A revision bump from an unrelated edit does not
    /// invalidate a selection (the objects are still there); deletion or replacement does.
    pub fn validate(sel: &SelectionRef, session: &Session) -> Result<(), ErrorCode> {
        if sel.session != session.session_id || sel.epoch != session.project_epoch {
            return Err(ErrorCode::WrongEpoch);
        }
        let Some(comp) = session.project.comp(effectcraft_project::ItemId(sel.comp.0)) else {
            return Err(ErrorCode::WrongEpoch);
        };
        for obj in &sel.objects {
            let Some(layer) = comp.layer(effectcraft_project::LayerId(obj.layer.0)) else {
                return Err(ErrorCode::StaleSelection);
            };
            if let Some(prop) = obj.property
                && layer.props.find(prop.0).is_none()
            {
                return Err(ErrorCode::StaleSelection);
            }
        }
        Ok(())
    }
}

/// Build the selected objects a confirmed pick produced, each bound to the comp point it came
/// from and the basis the person confirmed. Only candidates that claim the point become objects
/// (alpha holes and effect spread fall through). Footage-internal pixels stay seed-only: the
/// caller marks them read-only, they cannot be edited without an editable object.
pub fn objects_from_candidates(cands: &[Candidate], coords: Option<[f64; 2]>) -> Vec<SelectedObject> {
    cands
        .iter()
        .filter(|c| c.basis.claims())
        .map(|c| SelectedObject {
            layer: c.layer,
            property: None,
            instance: effectcraft_contracts::ids::InstancePath::default(),
            coords,
            bbox: Some(c.bbox),
            basis: basis_name(c.basis),
        })
        .collect()
}

/// The human name of a hit basis (what the selection records as why an object is listed).
fn basis_name(b: Basis) -> String {
    match b {
        Basis::Bounds => "bounding region".to_string(),
        Basis::Shape => "shape fill".to_string(),
        Basis::Mask => "mask coverage".to_string(),
        Basis::AlphaHole => "transparent hole".to_string(),
        Basis::EffectSpread => "effect spread".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Web boundary codec: 64-bit ids, revisions and ticks as decimal strings
// ---------------------------------------------------------------------------

/// A [`SelectionRef`] as the web boundary carries it: every 64-bit id, revision and tick is a
/// decimal **string** (never a JSON number), so a JavaScript client keeps full precision. It
/// carries no credential.
pub fn selection_to_wire(sel: &SelectionRef) -> Value {
    let objects: Vec<Value> = sel.objects.iter().map(object_to_wire).collect();
    json!({
        "id": sel.id,
        "session": sel.session.0,
        "epoch": dec(sel.epoch.0),
        "revision": dec(sel.revision.0),
        "comp": dec(sel.comp.0),
        "frame": dec(sel.frame.0),
        "range": { "start": dec(sel.range.start().0), "end": dec(sel.range.end().0) },
        "objects": objects,
    })
}

/// One selected object on the wire, with its instance path and a sharing disclosure (isolated in
/// the root comp, or a shared source reached through nested instances).
fn object_to_wire(o: &SelectedObject) -> Value {
    let instance: Vec<Value> = o.instance.0.iter().map(|s| json!({ "comp": dec(s.comp.0), "layer": dec(s.layer.0) })).collect();
    let shared = !o.instance.is_root();
    json!({
        "layer": dec(o.layer.0),
        "property": o.property.map(|p| dec(p.0)),
        "instancePath": instance,
        "sharing": if shared { "shared-source" } else { "isolated" },
        "coords": o.coords.map(|c| json!([c[0], c[1]])),
        "bbox": o.bbox.map(|b| json!([b[0], b[1], b[2], b[3]])),
        "basis": o.basis,
    })
}

/// A [`FrameRef`] on the wire: the 64-bit revision, the tick and the frame numbers as decimal
/// strings, the rest as-is. No credential.
pub fn frame_to_wire(f: &FrameRef) -> Value {
    json!({
        "id": f.id,
        "session": f.session.0,
        "epoch": dec(f.epoch.0),
        "revision": dec(f.revision.0),
        "comp": dec(f.comp.0),
        "requestedFrame": dec(f.requested_frame.0),
        "frame": dec(f.frame.0),
        "tick": dec(f.tick),
        "fps": [dec(f.fps_num), dec(f.fps_den)],
        "width": f.width,
        "height": f.height,
        "displayWidth": f.display_width,
        "displayHeight": f.display_height,
        "proxyScale": f.proxy_scale,
        "pixelFormat": f.pixel_format,
        "stride": dec(f.stride),
        "colorSpace": f.color_space,
        "alpha": f.alpha,
        "renderFingerprint": f.render_fingerprint,
    })
}

/// A `u64`/`i64` as a decimal string (the web boundary's exact-integer encoding).
fn dec(v: impl std::fmt::Display) -> String {
    v.to_string()
}

/// Parse a wire selection back into a [`SelectionRef`], strictly: every decimal string must be a
/// valid integer, and the range must be well-formed. Returns `None` on any malformed field (the
/// boundary refuses rather than guessing, AGENTS.md Rule 15).
pub fn wire_to_selection(v: &Value) -> Option<SelectionRef> {
    let u = |key: &str| parse_u64(v.get(key)?);
    let i = |key: &str| parse_i64(v.get(key)?);
    let session = v.get("session")?.as_str()?.to_string();
    let epoch = ProjectEpoch::new(u("epoch")?);
    let revision = Revision::new(u("revision")?);
    let comp = CompId::new(u("comp")?);
    let frame = CompFrame::new(i("frame")?);
    let range = v.get("range")?;
    let start = parse_i64(range.get("start")?)?;
    let end = parse_i64(range.get("end")?)?;
    let range = CompFrameRange::new(start, end)?;
    let objects = v.get("objects")?.as_array()?.iter().filter_map(object_from_wire).collect();
    Some(SelectionRef { id: v.get("id")?.as_str()?.to_string(), session: SessionId::new(session), epoch, revision, comp, frame, range, objects })
}

/// Parse one wire object back, strictly.
fn object_from_wire(v: &Value) -> Option<SelectedObject> {
    let layer = LayerId::new(parse_u64(v.get("layer")?)?);
    let property = match v.get("property")? {
        Value::Null => None,
        p => Some(PropertyUid::new(parse_u64(p)?)),
    };
    let instance = match v.get("instancePath").and_then(Value::as_array) {
        Some(steps) => {
            let mut path = Vec::with_capacity(steps.len());
            for s in steps {
                path.push(effectcraft_contracts::ids::InstanceStep {
                    comp: CompId::new(parse_u64(s.get("comp")?)?),
                    layer: LayerId::new(parse_u64(s.get("layer")?)?),
                });
            }
            effectcraft_contracts::ids::InstancePath(path)
        }
        None => effectcraft_contracts::ids::InstancePath::default(),
    };
    let coords = v.get("coords").and_then(Value::as_array).and_then(|c| if c.len() >= 2 { Some([c[0].as_f64()?, c[1].as_f64()?]) } else { None });
    let bbox = v
        .get("bbox")
        .and_then(Value::as_array)
        .and_then(|b| if b.len() >= 4 { Some([b[0].as_f64()?, b[1].as_f64()?, b[2].as_f64()?, b[3].as_f64()?]) } else { None });
    Some(SelectedObject { layer, property, instance, coords, bbox, basis: v.get("basis")?.as_str()?.to_string() })
}

fn parse_u64(v: &Value) -> Option<u64> {
    effectcraft_contracts::codec::parse_u64(v.as_str()?).ok()
}
fn parse_i64(v: &Value) -> Option<i64> {
    effectcraft_contracts::codec::parse_i64(v.as_str()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A selection with 64-bit-max ids survives the web boundary as decimal strings, not numbers.
    #[test]
    fn the_wire_codec_keeps_64_bit_ids_exact() {
        let sel = SelectionRef {
            id: "selection-1".into(),
            session: SessionId::new("s1"),
            epoch: ProjectEpoch::new(u64::MAX),
            revision: Revision::new(u64::MAX),
            comp: CompId::new(u64::MAX),
            frame: CompFrame::new(126),
            range: CompFrameRange::new(120, 180).expect("valid"),
            objects: vec![SelectedObject {
                layer: LayerId::new(u64::MAX),
                property: Some(PropertyUid::new(u64::MAX)),
                instance: effectcraft_contracts::ids::InstancePath::default(),
                coords: Some([1.0, 2.0]),
                bbox: Some([0.0, 0.0, 10.0, 10.0]),
                basis: "shape fill".into(),
            }],
        };
        let wire = selection_to_wire(&sel);
        // The wire form is decimal strings, never JSON numbers above 2^53.
        assert_eq!(wire["epoch"], Value::from(u64::MAX.to_string()));
        assert_eq!(wire["objects"][0]["layer"], Value::from(u64::MAX.to_string()));
        let back = wire_to_selection(&wire).expect("round-trips");
        assert_eq!(back, sel);
    }

    #[test]
    fn a_malformed_wire_selection_is_refused() {
        let mut wire = selection_to_wire(&SelectionRef::default());
        // A non-decimal epoch is refused rather than guessed.
        wire["epoch"] = Value::from("not-a-number");
        assert!(wire_to_selection(&wire).is_none());
        // An inverted range is refused.
        let mut wire2 = selection_to_wire(&SelectionRef::default());
        wire2["range"] = json!({ "start": "180", "end": "120" });
        assert!(wire_to_selection(&wire2).is_none());
    }

    #[test]
    fn a_frame_ref_goes_on_the_wire_as_decimal_strings() {
        let f = FrameRef {
            id: "view-1".into(),
            session: SessionId::new("s1"),
            epoch: ProjectEpoch::new(3),
            revision: Revision::new(42),
            comp: CompId::new(1),
            requested_frame: CompFrame::new(126),
            frame: CompFrame::new(126),
            tick: 126 * 8_467_200_000,
            fps_num: 30,
            fps_den: 1,
            width: 1920,
            height: 1080,
            display_width: 1920,
            display_height: 1080,
            proxy_scale: 1.0,
            pixel_format: "rgba8-srgb".into(),
            stride: 7680,
            color_space: "srgb".into(),
            alpha: "straight".into(),
            render_fingerprint: "fp".into(),
        };
        let wire = frame_to_wire(&f);
        assert_eq!(wire["revision"], Value::from("42"));
        assert_eq!(wire["tick"], Value::from((126i64 * 8_467_200_000).to_string()));
        assert_eq!(wire["stride"], Value::from("7680"));
    }

    #[test]
    fn sharing_is_disclosed_isolated_vs_shared_source() {
        let isolated = SelectedObject { layer: LayerId::new(1), ..Default::default() };
        let wire = object_to_wire(&isolated);
        assert_eq!(wire["sharing"], Value::from("isolated"));
        let nested = SelectedObject {
            layer: LayerId::new(1),
            instance: effectcraft_contracts::ids::InstancePath(vec![
                effectcraft_contracts::ids::InstanceStep { comp: CompId::new(1), layer: LayerId::default() },
                effectcraft_contracts::ids::InstanceStep { comp: CompId::new(7), layer: LayerId::new(3) },
            ]),
            ..Default::default()
        };
        assert_eq!(object_to_wire(&nested)["sharing"], Value::from("shared-source"));
    }
}
