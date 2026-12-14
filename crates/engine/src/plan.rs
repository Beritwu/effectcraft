//! Typed edit plans executed natively: one plan in, one native transaction out
//! (docs/native-sdk.zh-CN.md §3–4).
//!
//! A plan names one property by identity (composition, layer and leaf uid — never by name or
//! list position) and a short list of operations. The whole plan is validated before anything is
//! written; [`apply`] runs on the caller's working copy, and the session publishes it as one
//! history step, one revision, one `ProjectChanged` and one journal entry. The SDK's preview and
//! the `sdk.edit` command share this module, so preview, apply, rendering, queries and export all
//! judge interval modifiers and key writes the same way.

use effectcraft_keyframe::{Interp, Keyframe, set_key};
use effectcraft_project::{Comp, IntervalModifier, ItemId, LayerId, Project, Property, Uid};
use effectcraft_time::{FrameRate, Tick};
use serde_json::{Value as Json, json};

/// Most operations one plan may carry.
pub const MAX_OPERATIONS: usize = 4096;
/// Most keys one grouped write may carry.
pub const MAX_KEYS: usize = 100_000;
/// Composition frames one interval modifier may span.
pub const MAX_INTERVAL_FRAMES: i64 = 1_000_000;

/// The one property a plan edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanTarget {
    pub comp: ItemId,
    pub layer: LayerId,
    pub property: Uid,
}

impl PlanTarget {
    fn invalid(operation: usize, message: impl Into<String>) -> PlanError {
        PlanError { operation, message: message.into() }
    }
}

/// One native operation.
#[derive(Clone, Debug, PartialEq)]
pub enum PlanOp {
    /// Scale `channels` of the property by `factor` inside the composition frame range
    /// `[start_frame, end_frame)`. Applied after expression evaluation and before geometry
    /// transforms; the original keys and expression stay. `overwrite` replaces an existing
    /// modifier on the same range and channels instead of stacking a second one (the default
    /// refuses the range as ambiguous).
    Multiply { start_frame: i64, end_frame: i64, channels: u8, factor: f64, overwrite: bool },
    /// Write the given layer-time keys in one operation. `overwrite` replaces existing keys at
    /// the same layer times instead of refusing them (the default refuses: an overwrite is only
    /// ever explicit).
    WriteKeys { keys: Vec<PlanKey>, overwrite: bool },
}

/// One key of a grouped write.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanKey {
    /// Layer time (the domain keyframes are stored in).
    pub time: Tick,
    pub value: Json,
    pub in_interp: Option<Interp>,
    pub out_interp: Option<Interp>,
    pub label: u8,
}

/// What applying a plan did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApplyReport {
    /// Operations that ran (including no-ops).
    pub operations: usize,
    /// Operations that actually changed something.
    pub changed_operations: usize,
    pub keys_written: usize,
    pub modifiers_added: usize,
}

impl ApplyReport {
    pub fn changed(&self) -> bool {
        self.changed_operations > 0
    }
}

/// A refusal, naming the operation (0-based) where one applies. Nothing is published by the
/// session, which discards the working copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanError {
    pub operation: usize,
    pub message: String,
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "operation {}: {}", self.operation + 1, self.message)
    }
}

impl std::error::Error for PlanError {}

/// What applying a plan did, as committed and stored for retry (docs/native-sdk.zh-CN.md §4.1):
/// one committed request returns its original receipt for every retry, even after an undo — a
/// retry never re-applies and never redoes. `null` before/after mean the receipt was committed
/// before revision numbers were available to it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Receipt {
    /// The request number the caller gave (echoed back verbatim).
    pub request: String,
    /// Whether this request changed the project at all.
    pub changed: bool,
    pub before: u64,
    pub after: u64,
    pub operations: usize,
    pub changed_operations: usize,
    pub keys_written: usize,
    pub modifiers_added: usize,
    /// The session revision when the receipt was read back (a retry reports the current one,
    /// not the one at commit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<u64>,
    /// Whether the change this receipt recorded is still in effect (`false` after an undo).
    #[serde(default = "default_true")]
    pub applied: bool,
    /// Stable digest of the plan's intent, kept with the receipt: the same request number with
    /// the same plan returns it, a different plan is refused (§4.1).
    pub fingerprint: String,
}

impl Receipt {
    /// Build the committed receipt from an apply report.
    pub fn new(request: &str, changed: bool, before: u64, after: u64, report: &ApplyReport) -> Receipt {
        Receipt {
            request: request.to_owned(),
            changed,
            before,
            after,
            operations: report.operations,
            changed_operations: report.changed_operations,
            keys_written: report.keys_written,
            modifiers_added: report.modifiers_added,
            current: Some(after),
            applied: changed,
            fingerprint: String::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

impl Receipt {
    /// The receipt in the JSON form commands and adapters return.
    pub fn json(&self) -> Json {
        json!({
            "request": self.request,
            "changed": self.changed,
            "before": self.before,
            "after": self.after,
            "operations": self.operations,
            "changedOperations": self.changed_operations,
            "keysWritten": self.keys_written,
            "modifiersAdded": self.modifiers_added,
            "current": self.current,
            "applied": self.applied,
        })
    }
}

/// Whether `target`'s property still carries every effect `ops` wrote: the receipt's `applied`
/// answer. Each multiply's identical modifier must be present; each grouped write's keys must
/// still be on the property at their times **with the values written** (an overwrite followed by
/// an undo restores the old value at the same time, which must read as not applied). An undo
/// makes this false; an edit of something else leaves it true.
pub fn still_applies(project: &Project, target: &PlanTarget, ops: &[PlanOp]) -> bool {
    let Some(comp) = project.comp(target.comp) else { return false };
    let Some(layer) = comp.layer(target.layer) else { return false };
    let Some(prop) = layer.props.find(target.property) else { return false };
    ops.iter().all(|op| match op {
        PlanOp::Multiply { start_frame, end_frame, channels, factor, .. } => {
            if *factor == 1.0 {
                return true;
            }
            let start = comp.frame_rate.tick_of(*start_frame);
            let end = comp.frame_rate.tick_of(*end_frame);
            prop.modifiers.iter().any(|m| m.start == start && m.end == end && m.channels == *channels && m.factor == *factor)
        }
        PlanOp::WriteKeys { keys, .. } => {
            keys.iter().all(|k| prop.keys.iter().any(|frame| frame.time == k.time && prop.value.coerce_json(&k.value).is_some_and(|want| frame.value == want)))
        }
    })
}

/// A stable digest of a plan's intent: the same plan under the same request number returns the
/// original receipt; a different plan under it is refused. Order matters (operations apply in
/// order), so two plans with the same ops in a different order fingerprint differently.
pub fn fingerprint(target: &PlanTarget, ops: &[PlanOp]) -> String {
    let text = format!("{:?}|{:#?}", target, ops);
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Parse the JSON form the SDK and adapters submit:
///
/// ```json
/// {"comp": 7, "layer": 23, "prop": 81, "ops": [
///   {"multiply": {"startFrame": 120, "endFrame": 180, "channels": 3, "factor": 1.2}},
///   {"writeKeys": {"keys": [{"time": 508032000000, "value": [100, 100, 100]}]}}
/// ]}
/// ```
///
/// Ids are required: the plan path never falls back to the active composition, a name or a list
/// position. 64-bit times accept JSON numbers or decimal strings (the web boundary sends strings).
pub fn parse(params: &Json) -> Result<(PlanTarget, Vec<PlanOp>), String> {
    let comp = id_p(params.get("comp")).ok_or("missing or invalid `comp` (a composition id)")?;
    let layer = id_p(params.get("layer")).ok_or("missing or invalid `layer` (a layer id)")?;
    let property = id_p(params.get("prop")).ok_or("missing or invalid `prop` (a property uid)")?;
    let target = PlanTarget { comp: ItemId(comp), layer: LayerId(layer), property };
    let ops = params.get("ops").and_then(Json::as_array).ok_or("missing `ops` (an array of operations)")?;
    if ops.is_empty() {
        return Err("`ops` is empty: a plan must name at least one operation".into());
    }
    if ops.len() > MAX_OPERATIONS {
        return Err(format!("`ops` has {} operations; the limit is {MAX_OPERATIONS}", ops.len()));
    }
    let mut out = Vec::with_capacity(ops.len());
    for (i, op) in ops.iter().enumerate() {
        let object = op.as_object().filter(|o| o.len() == 1).ok_or_else(|| format!("operation {}: expected one of `multiply` or `writeKeys`", i + 1))?;
        let (name, body) = object.iter().next().ok_or_else(|| format!("operation {}: empty", i + 1))?;
        match name.as_str() {
            "multiply" => {
                let start_frame = int_p(body.get("startFrame")).ok_or_else(|| format!("operation {}: `startFrame` must be an integer", i + 1))?;
                let end_frame = int_p(body.get("endFrame")).ok_or_else(|| format!("operation {}: `endFrame` must be an integer", i + 1))?;
                let channels = int_p(body.get("channels")).ok_or_else(|| format!("operation {}: `channels` must be an integer bit mask", i + 1))?;
                if !(0..=0b1111).contains(&channels) {
                    return Err(format!("operation {}: `channels` must be a 4-bit mask (x=1, y=2, z=4, w=8)", i + 1));
                }
                let factor = body.get("factor").and_then(Json::as_f64).ok_or_else(|| format!("operation {}: `factor` must be a number", i + 1))?;
                let overwrite = b_p(body.get("overwrite")).ok_or_else(|| format!("operation {}: `overwrite` must be a boolean", i + 1))?;
                out.push(PlanOp::Multiply { start_frame, end_frame, channels: channels as u8, factor, overwrite });
            }
            "writeKeys" => {
                let keys = body.get("keys").and_then(Json::as_array).ok_or_else(|| format!("operation {}: `writeKeys.keys` must be an array", i + 1))?;
                if keys.is_empty() {
                    return Err(format!("operation {}: `writeKeys.keys` is empty", i + 1));
                }
                if keys.len() > MAX_KEYS {
                    return Err(format!("operation {}: {} keys exceed the limit of {MAX_KEYS}", i + 1, keys.len()));
                }
                let mut parsed = Vec::with_capacity(keys.len());
                for (k, key) in keys.iter().enumerate() {
                    let time =
                        int_p(key.get("time")).ok_or_else(|| format!("operation {}: key {}: `time` must be an integer or decimal string", i + 1, k + 1))?;
                    let value = key.get("value").cloned().ok_or_else(|| format!("operation {}: key {}: missing `value`", i + 1, k + 1))?;
                    let in_interp = interp_p(key.get("in"))?;
                    let out_interp = interp_p(key.get("out"))?;
                    let label = int_p(key.get("label")).unwrap_or(0).clamp(0, 16) as u8;
                    parsed.push(PlanKey { time: Tick(time), value, in_interp, out_interp, label });
                }
                let overwrite = b_p(body.get("overwrite")).ok_or_else(|| format!("operation {}: `overwrite` must be a boolean", i + 1))?;
                out.push(PlanOp::WriteKeys { keys: parsed, overwrite });
            }
            other => return Err(format!("operation {}: unknown operation `{other}` (multiply|writeKeys)", i + 1)),
        }
    }
    Ok((target, out))
}

fn id_p(v: Option<&Json>) -> Option<u64> {
    match v? {
        Json::Number(n) => n.as_u64(),
        Json::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn int_p(v: Option<&Json>) -> Option<i64> {
    match v? {
        Json::Number(n) => n.as_i64(),
        Json::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn b_p(v: Option<&Json>) -> Option<bool> {
    match v {
        // Absent means the default: refuse overwrites.
        None | Some(Json::Null) => Some(false),
        Some(Json::Bool(b)) => Some(*b),
        _ => None,
    }
}

fn interp_p(v: Option<&Json>) -> Result<Option<Interp>, String> {
    match v.and_then(Json::as_str) {
        None | Some("") => Ok(None),
        Some("linear") => Ok(Some(Interp::Linear)),
        Some("bezier") => Ok(Some(Interp::Bezier)),
        Some("hold") => Ok(Some(Interp::Hold)),
        Some(other) => Err(format!("unknown interpolation `{other}` (linear|bezier|hold)")),
    }
}

/// The last composition frame index + 1 for `comp` (its duration in whole frames).
fn frame_count(comp: &Comp) -> i64 {
    let last = comp.frame_rate.frame_at(comp.duration - comp.frame_duration()).max(0);
    last.saturating_add(1)
}

/// Validate the whole plan against `project` without changing it.
pub fn validate(project: &Project, target: &PlanTarget, ops: &[PlanOp]) -> Result<(), PlanError> {
    let comp = project.comp(target.comp).ok_or_else(|| PlanTarget::invalid(0, format!("no composition {} in this project", target.comp.0)))?;
    let layer = comp.layer(target.layer).ok_or_else(|| PlanTarget::invalid(0, format!("no layer {} in composition {}", target.layer.0, target.comp.0)))?;
    let prop =
        layer.props.find(target.property).ok_or_else(|| PlanTarget::invalid(0, format!("no property uid {} on layer {}", target.property, target.layer.0)))?;
    validate_property(prop, target, layer)?;
    // An operation on a separated Position would never reach the picture (the renderer reads
    // PositionX/Y/Z, not the combined property): refuse it instead of writing a silent no-op.
    if separated_position(layer, target.property) && ops.iter().any(|op| matches!(op, PlanOp::Multiply { .. } | PlanOp::WriteKeys { .. })) {
        return Err(PlanTarget::invalid(
            0,
            format!("layer {} has Separate Dimensions on Position; edit positionX, positionY or positionZ instead", target.layer.0),
        ));
    }
    let frames = frame_count(comp);
    for (i, op) in ops.iter().enumerate() {
        validate_op(comp.frame_rate, frames, prop, op, i)?;
        // Conflicts with what the property already carries are checked here too, so a preview
        // (`validate` alone) and a commit (`apply`) refuse the same plan.
        validate_conflicts(comp.frame_rate, prop, op, i)?;
    }
    Ok(())
}

/// Whether an operation conflicts with keys or modifiers the property already carries, under the
/// operation's own overwrite policy. An identical modifier is not a conflict: apply treats it as
/// a no-op, never a second multiplication.
fn validate_conflicts(frame_rate: FrameRate, prop: &Property, op: &PlanOp, i: usize) -> Result<(), PlanError> {
    match op {
        PlanOp::Multiply { start_frame, end_frame, channels, factor, overwrite } => {
            if *factor == 1.0 {
                return Ok(());
            }
            let start = frame_rate.tick_of(*start_frame);
            let end = frame_rate.tick_of(*end_frame);
            if !*overwrite && prop.modifiers.iter().any(|m| m.start == start && m.end == end && m.channels == *channels && m.factor != *factor) {
                return Err(PlanTarget::invalid(
                    i,
                    format!("a different modifier already multiplies this exact range on channels {channels:#06b}; pass overwrite: true to replace it"),
                ));
            }
            Ok(())
        }
        PlanOp::WriteKeys { keys, overwrite } => {
            if *overwrite {
                return Ok(());
            }
            match keys.iter().find(|k| prop.keys.iter().any(|f| f.time == k.time)) {
                Some(k) => {
                    Err(PlanTarget::invalid(i, format!("the property already has a key at layer time {}; pass overwrite: true to replace it", k.time.0)))
                }
                None => Ok(()),
            }
        }
    }
}

fn validate_property(prop: &Property, target: &PlanTarget, layer: &effectcraft_project::Layer) -> Result<(), PlanError> {
    if prop.static_only {
        return Err(PlanTarget::invalid(0, format!("property {} cannot be edited (it is static)", target.property)));
    }
    // The layer's lock switch protects its properties like any other UI protection: the command
    // layer refuses locked layers, and the native path must not be the way around it.
    if layer.switches.locked {
        return Err(PlanTarget::invalid(0, format!("layer {} is locked; unlock it to edit its properties", target.layer.0)));
    }
    Ok(())
}

/// Whether the layer's Position uses Separate Dimensions: then the renderer reads PositionX/Y/Z
/// and never the combined `position`, so a modifier on the combined property would silently do
/// nothing to the picture.
fn separated_position(layer: &effectcraft_project::Layer, property: Uid) -> bool {
    layer.transform().is_some_and(|tr| tr.get("position").is_some_and(|p| p.uid == property) && tr.get("positionX").is_some())
}

fn validate_op(frame_rate: FrameRate, frames: i64, prop: &Property, op: &PlanOp, i: usize) -> Result<(), PlanError> {
    match op {
        PlanOp::Multiply { start_frame, end_frame, channels, factor, .. } => {
            if *start_frame < 0 || end_frame <= start_frame {
                return Err(PlanTarget::invalid(i, format!("multiply range [{start_frame}, {end_frame}) is empty or negative")));
            }
            if *end_frame > frames {
                return Err(PlanTarget::invalid(i, format!("multiply range ends at frame {end_frame}, past the composition's {frames} frames")));
            }
            if end_frame - start_frame > MAX_INTERVAL_FRAMES {
                return Err(PlanTarget::invalid(i, format!("multiply range spans {:?} frames; the limit is {MAX_INTERVAL_FRAMES}", end_frame - start_frame)));
            }
            if !factor.is_finite() {
                return Err(PlanTarget::invalid(i, "multiply factor must be finite"));
            }
            let dims = prop.value.dims();
            if dims == 0 || !prop.value.interpolates() {
                return Err(PlanTarget::invalid(i, format!("property type {} cannot be scaled (numeric values only)", prop.value.kind_name())));
            }
            let allowed = (1u8 << dims.min(8)) - 1;
            if *channels == 0 {
                return Err(PlanTarget::invalid(i, "channels are empty: choose x, y, z or w"));
            }
            if channels & !allowed != 0 {
                return Err(PlanTarget::invalid(
                    i,
                    format!("channels {channels:#06b} name a component this {} property does not have", prop.value.kind_name()),
                ));
            }
            let _ = frame_rate;
            Ok(())
        }
        PlanOp::WriteKeys { keys, .. } => {
            let dims = prop.value.dims();
            if dims == 0 {
                return Err(PlanTarget::invalid(i, format!("property type {} does not take keyframes", prop.value.kind_name())));
            }
            if keys.len() > MAX_KEYS {
                return Err(PlanTarget::invalid(i, format!("{} keys exceed the limit of {MAX_KEYS}", keys.len())));
            }
            let mut times: Vec<Tick> = Vec::with_capacity(keys.len());
            for (k, key) in keys.iter().enumerate() {
                if key.time < Tick::MIN || key.time > Tick::MAX {
                    return Err(PlanTarget::invalid(i, format!("key {}: time {} is out of range", k + 1, key.time.0)));
                }
                if prop.value.coerce_json(&key.value).is_none() {
                    return Err(PlanTarget::invalid(i, format!("key {}: value {} does not fit a {} property", k + 1, key.value, prop.value.kind_name())));
                }
                times.push(key.time);
            }
            times.sort_unstable();
            for pair in times.windows(2) {
                if pair[0] == pair[1] {
                    return Err(PlanTarget::invalid(i, format!("two keys share the layer time {}; merge them before writing", pair[0].0)));
                }
            }
            Ok(())
        }
    }
}

/// Apply a validated plan to a working copy. On `Err` the caller must discard the copy (the
/// session's edit boundary does): no partial write is ever published.
pub fn apply(project: &mut Project, target: &PlanTarget, ops: &[PlanOp]) -> Result<ApplyReport, PlanError> {
    validate(project, target, ops)?;
    let frames = frame_count(project.comp(target.comp).ok_or_else(|| PlanTarget::invalid(0, "composition vanished"))?);
    let mut report = ApplyReport { operations: ops.len(), ..Default::default() };
    for (i, op) in ops.iter().enumerate() {
        match op {
            PlanOp::Multiply { start_frame, end_frame, channels, factor, overwrite: _ } => {
                if *factor == 1.0 {
                    // Multiplying by one changes nothing; the transaction then reports NoOp.
                    continue;
                }
                let frame_rate = project.comp(target.comp).map(|c| c.frame_rate).ok_or_else(|| PlanTarget::invalid(i, "composition vanished"))?;
                let start = frame_rate.tick_of(*start_frame);
                let end = frame_rate.tick_of(*end_frame);
                let comp = project.comp_mut(target.comp).ok_or_else(|| PlanTarget::invalid(i, "composition vanished"))?;
                let layer = comp.layer_mut(target.layer).ok_or_else(|| PlanTarget::invalid(i, "layer vanished"))?;
                let prop = layer.props.find_mut(target.property).ok_or_else(|| PlanTarget::invalid(i, "property vanished"))?;
                let _ = frames;
                if let Some(existing) = prop.modifiers.iter().position(|m| m.start == start && m.end == end && m.channels == *channels) {
                    if prop.modifiers[existing].factor == *factor {
                        // An identical modifier is already in effect: the request is a no-op,
                        // not a second multiplication (a repeated preview/apply must never
                        // accumulate 1.2²).
                        continue;
                    }
                    // A different factor on this exact range and channels was refused by
                    // validation unless the operation says `overwrite`; `overwrite` replaces it.
                    prop.modifiers.remove(existing);
                }
                prop.modifiers.push(IntervalModifier { start, end, channels: *channels, factor: *factor });
                report.modifiers_added += 1;
                report.changed_operations += 1;
            }
            PlanOp::WriteKeys { keys, overwrite: _ } => {
                let comp = project.comp_mut(target.comp).ok_or_else(|| PlanTarget::invalid(i, "composition vanished"))?;
                let layer = comp.layer_mut(target.layer).ok_or_else(|| PlanTarget::invalid(i, "layer vanished"))?;
                let prop = layer.props.find_mut(target.property).ok_or_else(|| PlanTarget::invalid(i, "property vanished"))?;
                let hold_only = prop.hold_only;
                let spatial = prop.spatial;
                let base = prop.value.clone();
                // Validate every value against the property before writing any key.
                let mut typed = Vec::with_capacity(keys.len());
                for (k, key) in keys.iter().enumerate() {
                    let value =
                        base.coerce_json(&key.value).ok_or_else(|| PlanTarget::invalid(i, format!("key {}: value does not fit the property", k + 1)))?;
                    typed.push((key, value));
                }
                // Sort by time; duplicates were refused by validation. A key the property
                // already carries at the same time was refused by validation unless the
                // operation says `overwrite`; `set_key` then replaces the value and keeps the
                // replaced key's easing, tangents, roving, mute and label.
                typed.sort_by_key(|(k, _)| k.time);
                for (key, value) in typed {
                    let mut frame = Keyframe::new(key.time, value);
                    if let Some(interp) = key.in_interp {
                        frame.in_interp = interp;
                    }
                    if let Some(interp) = key.out_interp {
                        frame.out_interp = interp;
                    }
                    if hold_only {
                        frame = frame.hold();
                    }
                    // A label the operation did not name (0) keeps the existing key's label;
                    // `set_key` copies the replaced key's easing, tangents, roving and mute.
                    if key.label != 0 {
                        frame.label = key.label;
                    }
                    let _ = spatial;
                    set_key(&mut prop.keys, frame);
                    report.keys_written += 1;
                    report.changed_operations += 1;
                }
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use effectcraft_project::{ItemKind, LayerSource, Solid, build};

    fn project_with_scale() -> (Project, PlanTarget) {
        let mut p = Project::default();
        let comp = Comp::new(1920, 1080, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(240));
        let cid = p.add_item("Main", effectcraft_color::Label::Sandstone, None, ItemKind::Comp(comp.clone().into()));
        let sid = p.add_item(
            "Red Solid",
            effectcraft_color::Label::Red,
            None,
            ItemKind::Solid(Solid { color: [1.0, 0.0, 0.0], width: 1920, height: 1080, pixel_aspect: 1.0 }),
        );
        let layer = build::layer(&mut p, &comp, "Halo", LayerSource::Solid { item: sid }, (1920, 1080), None);
        let lid = layer.id;
        let uid = layer.props.sub("transform").and_then(|g| g.get("scale")).expect("Transform/Scale").uid;
        p.comp_mut(cid).expect("comp").layers.push(layer);
        (p, PlanTarget { comp: cid, layer: lid, property: uid })
    }

    #[test]
    fn multiply_pushes_one_modifier_and_is_idempotent() {
        let (mut p, target) = project_with_scale();
        let op = PlanOp::Multiply { start_frame: 120, end_frame: 180, channels: 0b0011, factor: 1.2, overwrite: false };
        let report = apply(&mut p, &target, std::slice::from_ref(&op)).expect("apply");
        assert_eq!(report.modifiers_added, 1);
        let prop = p.comp(target.comp).and_then(|c| c.layer(target.layer)).and_then(|l| l.props.find(target.property)).expect("prop");
        assert_eq!(prop.modifiers.len(), 1);
        assert_eq!(prop.modifiers[0].start, FrameRate::FPS_30.tick_of(120));
        assert_eq!(prop.modifiers[0].end, FrameRate::FPS_30.tick_of(180));
        // Applying the same plan again is a no-op, never 1.44.
        let again = apply(&mut p, &target, &[op]).expect("apply again");
        assert_eq!(again.modifiers_added, 0);
        assert!(!again.changed());
    }

    #[test]
    fn multiply_by_one_changes_nothing() {
        let (mut p, target) = project_with_scale();
        let op = PlanOp::Multiply { start_frame: 120, end_frame: 180, channels: 0b0011, factor: 1.0, overwrite: false };
        let report = apply(&mut p, &target, &[op]).expect("apply");
        assert!(!report.changed());
        assert_eq!(p.comp(target.comp).and_then(|c| c.layer(target.layer)).and_then(|l| l.props.find(target.property)).expect("prop").modifiers.len(), 0);
    }

    #[test]
    fn range_past_the_comp_is_refused() {
        let (mut p, target) = project_with_scale();
        let op = PlanOp::Multiply { start_frame: 220, end_frame: 260, channels: 0b0011, factor: 1.2, overwrite: false };
        let err = apply(&mut p, &target, &[op]).expect_err("refused");
        assert!(err.message.contains("past the composition"), "{err}");
    }

    #[test]
    fn grouped_keys_write_sorted_and_refuse_duplicates() {
        let (mut p, target) = project_with_scale();
        let keys = vec![
            PlanKey { time: Tick(20), value: serde_json::json!([110.0, 110.0, 100.0]), in_interp: None, out_interp: None, label: 0 },
            PlanKey { time: Tick(10), value: serde_json::json!([100.0, 100.0, 100.0]), in_interp: Some(Interp::Hold), out_interp: None, label: 2 },
        ];
        let report = apply(&mut p, &target, &[PlanOp::WriteKeys { keys, overwrite: false }]).expect("apply");
        assert_eq!(report.keys_written, 2);
        let prop = p.comp(target.comp).and_then(|c| c.layer(target.layer)).and_then(|l| l.props.find(target.property)).expect("prop");
        assert_eq!(prop.keys[0].time, Tick(10));
        assert_eq!(prop.keys[1].time, Tick(20));
        assert_eq!(prop.keys[0].in_interp, Interp::Hold);
        assert_eq!(prop.keys[0].label, 2);

        let dup = vec![
            PlanKey { time: Tick(10), value: serde_json::json!([1.0, 1.0, 1.0]), in_interp: None, out_interp: None, label: 0 },
            PlanKey { time: Tick(10), value: serde_json::json!([2.0, 2.0, 2.0]), in_interp: None, out_interp: None, label: 0 },
        ];
        let err = apply(&mut p, &target, &[PlanOp::WriteKeys { keys: dup, overwrite: false }]).expect_err("duplicate time refused");
        assert!(err.message.contains("share the layer time"), "{err}");
        // The refused plan did not add a key.
        assert_eq!(p.comp(target.comp).and_then(|c| c.layer(target.layer)).and_then(|l| l.props.find(target.property)).expect("prop").keys.len(), 2);
    }

    #[test]
    fn wrong_component_channels_are_refused() {
        let (mut p, target) = project_with_scale();
        let op = PlanOp::Multiply { start_frame: 0, end_frame: 10, channels: 0b1000, factor: 1.2, overwrite: false };
        let err = apply(&mut p, &target, &[op]).expect_err("refused");
        assert!(err.message.contains("component"), "{err}");
    }

    /// A key the property already carries at the same layer time is refused by default and by
    /// `validate` alone (a preview must refuse what a commit refuses), and replaced — keeping the
    /// replaced key's easing and label — only with `overwrite: true`.
    #[test]
    fn existing_keys_are_refused_unless_overwrite() {
        let (mut p, target) = project_with_scale();
        let first =
            vec![PlanKey { time: Tick(10), value: serde_json::json!([100.0, 100.0, 100.0]), in_interp: Some(Interp::Hold), out_interp: None, label: 3 }];
        apply(&mut p, &target, &[PlanOp::WriteKeys { keys: first, overwrite: false }]).expect("first write");
        let clash = vec![PlanKey { time: Tick(10), value: serde_json::json!([200.0, 200.0, 100.0]), in_interp: None, out_interp: None, label: 0 }];
        let op = PlanOp::WriteKeys { keys: clash.clone(), overwrite: false };
        assert!(validate(&p, &target, std::slice::from_ref(&op)).is_err(), "validate refuses what apply refuses");
        let err = apply(&mut p, &target, &[op]).expect_err("refused");
        assert!(err.message.contains("already has a key"), "{err}");
        // With `overwrite` the value is replaced and the existing key's metadata kept.
        let op = PlanOp::WriteKeys { keys: clash, overwrite: true };
        apply(&mut p, &target, &[op]).expect("overwrite");
        let prop = p.comp(target.comp).and_then(|c| c.layer(target.layer)).and_then(|l| l.props.find(target.property)).expect("prop");
        assert_eq!(prop.keys.len(), 1, "the key was replaced, not stacked");
        assert_eq!(prop.keys[0].value, effectcraft_keyframe::Value::Vec3([200.0, 200.0, 100.0]));
        assert_eq!(prop.keys[0].in_interp, Interp::Hold, "the replaced key's easing is kept");
        assert_eq!(prop.keys[0].label, 3, "the replaced key's label is kept when the operation names none");
    }

    /// A second, different modifier on the same range and channels is refused by default and by
    /// `validate` alone; `overwrite: true` replaces it.
    #[test]
    fn a_different_modifier_on_the_same_range_is_refused_unless_overwrite() {
        let (mut p, target) = project_with_scale();
        let first = PlanOp::Multiply { start_frame: 120, end_frame: 180, channels: 0b0011, factor: 1.2, overwrite: false };
        apply(&mut p, &target, std::slice::from_ref(&first)).expect("first multiply");
        let second = PlanOp::Multiply { start_frame: 120, end_frame: 180, channels: 0b0011, factor: 1.5, overwrite: false };
        assert!(validate(&p, &target, std::slice::from_ref(&second)).is_err(), "validate refuses what apply refuses");
        let err = apply(&mut p, &target, &[second]).expect_err("refused");
        assert!(err.message.contains("overwrite"), "{err}");
        let replaced = PlanOp::Multiply { start_frame: 120, end_frame: 180, channels: 0b0011, factor: 1.5, overwrite: true };
        apply(&mut p, &target, &[replaced]).expect("overwrite");
        let prop = p.comp(target.comp).and_then(|c| c.layer(target.layer)).and_then(|l| l.props.find(target.property)).expect("prop");
        assert_eq!(prop.modifiers.len(), 1, "the modifier was replaced, not stacked");
        assert_eq!(prop.modifiers[0].factor, 1.5);
    }

    /// A locked layer is refused like the command layer refuses it.
    #[test]
    fn a_locked_layer_is_refused() {
        let (mut p, target) = project_with_scale();
        let cid = target.comp;
        let lid = target.layer;
        p.comp_mut(cid).expect("comp").layer_mut(lid).expect("layer").switches.locked = true;
        let op = PlanOp::Multiply { start_frame: 0, end_frame: 10, channels: 0b0011, factor: 1.2, overwrite: false };
        let err = apply(&mut p, &target, &[op]).expect_err("refused");
        assert!(err.message.contains("locked"), "{err}");
    }

    /// `still_applies` answers whether a committed plan's effect is still in the project: an
    /// undo of a multiply or of an overwrite (which restores the old value at the same time)
    /// reads as not applied; an edit of something else leaves it applied.
    #[test]
    fn still_applies_tracks_undo_of_multiplies_and_overwrites() {
        let (mut p, target) = project_with_scale();
        let mul = PlanOp::Multiply { start_frame: 120, end_frame: 180, channels: 0b0011, factor: 1.2, overwrite: false };
        apply(&mut p, &target, std::slice::from_ref(&mul)).expect("multiply");
        assert!(still_applies(&p, &target, std::slice::from_ref(&mul)), "the modifier is in the project");
        // Undo the multiply by removing it (the session's undo restores the earlier project).
        p.comp_mut(target.comp).expect("comp").layer_mut(target.layer).expect("layer").props.find_mut(target.property).expect("prop").modifiers.clear();
        assert!(!still_applies(&p, &target, std::slice::from_ref(&mul)), "an undo reads as not applied");

        // An overwrite followed by its undo: the old key is back at the same time, and a
        // time-only check would call that applied.
        let write = PlanOp::WriteKeys {
            keys: vec![PlanKey { time: Tick(10), value: serde_json::json!([100.0, 100.0, 100.0]), in_interp: None, out_interp: None, label: 0 }],
            overwrite: false,
        };
        apply(&mut p, &target, std::slice::from_ref(&write)).expect("first write");
        let overwrite = PlanOp::WriteKeys {
            keys: vec![PlanKey { time: Tick(10), value: serde_json::json!([200.0, 200.0, 100.0]), in_interp: None, out_interp: None, label: 0 }],
            overwrite: true,
        };
        apply(&mut p, &target, std::slice::from_ref(&overwrite)).expect("overwrite");
        assert!(still_applies(&p, &target, std::slice::from_ref(&overwrite)), "the overwritten value is in the project");
        // Restore the old key at the same time (what an undo does).
        p.comp_mut(target.comp).expect("comp").layer_mut(target.layer).expect("layer").props.find_mut(target.property).expect("prop").keys[0].value =
            effectcraft_keyframe::Value::Vec3([100.0, 100.0, 100.0]);
        assert!(!still_applies(&p, &target, &[overwrite]), "the undo restored the old value: not applied");
    }
}
