//! Typed edit plans executed natively: one plan in, one native transaction out
//! (docs/native-sdk.zh-CN.md §3–4).
//!
//! A plan names one property by identity (composition, layer and leaf uid — never by name or
//! list position) and a short list of operations. The whole plan is validated before anything is
//! written; [`apply`] runs on the caller's working copy, and the session publishes it as one
//! history step, one revision, one `ProjectChanged` and one journal entry. The SDK's preview and
//! the `sdk.edit` command share this module, so preview, apply, rendering, queries and export all
//! judge interval modifiers and key writes the same way.
//!
//! The typed contract surface (`effectcraft_contracts::ops`) converts into these native operations
//! (`impl From<effectcraft_contracts::ops::Operation> for PlanOp`), and every refusal carries the
//! contract's [`ErrorCode`](effectcraft_contracts::error::ErrorCode) next to its message, so the
//! JSON command layer and the typed SDK report the same failure the same way.

use effectcraft_contracts::error::ErrorCode;
use effectcraft_contracts::ops::{ChannelMask, KeyInterp};
use effectcraft_keyframe::{Interp, Keyframe, set_key};
use effectcraft_project::{Comp, IntervalModifier, ItemId, ItemKind, LayerId, Project, Property, Uid};
use effectcraft_time::{FrameRate, Tick};
use serde_json::{Value as Json, json};
use std::collections::BTreeSet;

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
    fn invalid(code: ErrorCode, operation: usize, message: impl Into<String>) -> PlanError {
        PlanError { code, operation, message: message.into() }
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
    Multiply { start_frame: i64, end_frame: i64, channels: ChannelMask, factor: f64, overwrite: bool },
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

/// The typed contract operation as the engine's native operation: both describe the same intent
/// (the contract is the typed/wire surface, [`PlanOp`] the native one), so a plan converts once
/// and every surface executes the same code.
impl From<effectcraft_contracts::ops::Operation> for PlanOp {
    fn from(op: effectcraft_contracts::ops::Operation) -> Self {
        match op {
            effectcraft_contracts::ops::Operation::Multiply { range, channels, factor, overwrite } => {
                PlanOp::Multiply { start_frame: range.start().0, end_frame: range.end().0, channels, factor, overwrite }
            }
            effectcraft_contracts::ops::Operation::WriteKeys { keys, overwrite } => {
                PlanOp::WriteKeys { keys: keys.into_iter().map(PlanKey::from).collect(), overwrite }
            }
        }
    }
}

impl From<effectcraft_contracts::ops::KeyWrite> for PlanKey {
    fn from(k: effectcraft_contracts::ops::KeyWrite) -> Self {
        PlanKey {
            time: k.time.0,
            value: k.value.to_json(),
            in_interp: k.in_interp.map(contract_interp),
            out_interp: k.out_interp.map(contract_interp),
            label: k.label,
        }
    }
}

/// The contract's key interpolation as the engine's (both are closed `Linear | Bezier | Hold`
/// sets; neither type is local, so this is a function, not an `impl From`).
fn contract_interp(k: KeyInterp) -> Interp {
    match k {
        KeyInterp::Linear => Interp::Linear,
        KeyInterp::Bezier => Interp::Bezier,
        KeyInterp::Hold => Interp::Hold,
    }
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
/// session, which discards the working copy. `code` is the typed contract error code: the JSON
/// command layer shows `message`, the typed SDK reports both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanError {
    pub code: ErrorCode,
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
    /// The comp-time pixel-impact spans this commit published (D03-03, docs/native-sdk.zh-CN.md
    /// §4.4): `None` = unknown (consumers recompute everything); `Some(spans)` = bounded, an
    /// empty list confirmed zero pixel impact. Persisted so an idempotent replay of the same
    /// request answers the exact same spans; a receipt committed before this field existed reads
    /// as `None` (unknown — the conservative answer).
    #[serde(default)]
    pub dirty_spans: Option<Vec<(Tick, Tick)>>,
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
            dirty_spans: None,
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
            "dirtySpans": self.dirty_spans,
        })
    }
}

/// The pixel-impact spans one published commit reached (D03-03, docs/native-sdk.zh-CN.md §4.4):
/// [`Project::dirty_spans`] of the pre-commit snapshot (`old`) and the published project (`new`)
/// for the target comp, with `heard` the union of both states (the audio and expression
/// reachability before and after the edit) and `outside` whether the edit reached anything but
/// the target comp's layers. `None` = unknown (consumers recompute everything); `Some(spans)` =
/// bounded — an empty list only when the impact is confirmed zero (a commit that changed nothing,
/// or an edit `Project::dirty_spans` proves reaches no pixels).
pub fn commit_dirty_spans(old: &Project, new: &Project, comp: ItemId) -> Option<Vec<(Tick, Tick)>> {
    let heard = old.heard_layers().union(&new.heard_layers());
    let outside = changed_outside_comp(old, new, comp);
    new.dirty_spans(old, comp, &heard, outside)
}

/// Whether the edit reached anything other than the target comp's layers: another item, the
/// project settings, or the target comp's own identity and settings outside its layers. With
/// expressions anywhere (which can read any item at any time), such a change reaches the layers
/// that have one, so [`Project::dirty_spans`] widens the impact (`outside`).
fn changed_outside_comp(old: &Project, new: &Project, comp: ItemId) -> bool {
    if old.settings != new.settings || old.items.len() != new.items.len() {
        return true;
    }
    for (id, item) in &old.items {
        let Some(other) = new.items.get(id) else { return true };
        if *id == comp {
            // Inside the target comp only its layers may differ (the plan edits one layer's
            // property); the item's identity and the comp's settings outside its layers count as
            // outside.
            if item.name != other.name || item.label != other.label || item.comment != other.comment || item.parent != other.parent || item.proxy != other.proxy
            {
                return true;
            }
            match (&item.kind, &other.kind) {
                (ItemKind::Comp(a), ItemKind::Comp(b)) => {
                    if !a.same_outside_layers(b) {
                        return true;
                    }
                }
                _ => {
                    if item.kind != other.kind {
                        return true;
                    }
                }
            }
        } else if item != other {
            return true;
        }
    }
    false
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
            prop.modifiers.iter().any(|m| m.start == start && m.end == end && m.channels == channels.0 && m.factor == *factor)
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
                out.push(PlanOp::Multiply { start_frame, end_frame, channels: ChannelMask(channels as u8), factor, overwrite });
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
pub(crate) fn frame_count(comp: &Comp) -> i64 {
    let last = comp.frame_rate.frame_at(comp.duration - comp.frame_duration()).max(0);
    last.saturating_add(1)
}

/// Validate the whole plan against `project` without changing it.
pub fn validate(project: &Project, target: &PlanTarget, ops: &[PlanOp]) -> Result<(), PlanError> {
    let comp = project
        .comp(target.comp)
        .ok_or_else(|| PlanTarget::invalid(ErrorCode::UnknownTarget, 0, format!("no composition {} in this project", target.comp.0)))?;
    let layer = comp
        .layer(target.layer)
        .ok_or_else(|| PlanTarget::invalid(ErrorCode::UnknownTarget, 0, format!("no layer {} in composition {}", target.layer.0, target.comp.0)))?;
    let prop = layer
        .props
        .find(target.property)
        .ok_or_else(|| PlanTarget::invalid(ErrorCode::UnknownTarget, 0, format!("no property uid {} on layer {}", target.property, target.layer.0)))?;
    validate_property(prop, target, layer)?;
    // An operation on a separated Position would never reach the picture (the renderer reads
    // PositionX/Y/Z, not the combined property): refuse it instead of writing a silent no-op.
    if separated_position(layer, target.property) && ops.iter().any(|op| matches!(op, PlanOp::Multiply { .. } | PlanOp::WriteKeys { .. })) {
        return Err(PlanTarget::invalid(
            ErrorCode::NotWritable,
            0,
            format!("layer {} has Separate Dimensions on Position; edit positionX, positionY or positionZ instead", target.layer.0),
        ));
    }
    let frames = frame_count(comp);
    // What the property already carries plus what earlier operations of this same plan write,
    // so a later operation is judged against both: a preview (`validate` alone) must refuse
    // exactly what the commit (`apply`, which sees earlier operations' writes as it goes)
    // refuses.
    let mut shadow = PlanShadow::from_property(prop);
    for (i, op) in ops.iter().enumerate() {
        validate_op(comp.frame_rate, frames, prop, op, i)?;
        shadow.conflicts(comp.frame_rate, op, i)?;
        shadow.record(comp.frame_rate, op);
    }
    Ok(())
}

/// What the property already carries plus what the earlier operations of one plan wrote, in plan
/// order. A later operation is judged against this, so `validate` refuses a conflict with stored
/// state or with an earlier operation under the later operation's own overwrite policy exactly
/// when `apply` would meet it mid-plan (`apply`'s defensive checks mirror this).
struct PlanShadow {
    /// Layer times a key was written at (stored or by an earlier operation).
    keys: BTreeSet<Tick>,
    /// `(start, end, channels, factor)` of every modifier in effect (stored or written by an
    /// earlier operation). A factor of one writes nothing, so it never enters the shadow.
    modifiers: Vec<(Tick, Tick, u8, f64)>,
    /// The property's stored keys and modifiers the shadow was seeded with, so a conflict can
    /// name its source: stored state reads like `apply`'s own refusal, an in-plan clash like an
    /// earlier operation's.
    stored_keys: BTreeSet<Tick>,
    stored_modifiers: Vec<(Tick, Tick, u8, f64)>,
}

impl PlanShadow {
    /// Seed the shadow from the property's stored state.
    fn from_property(prop: &Property) -> Self {
        let keys: BTreeSet<Tick> = prop.keys.iter().map(|k| k.time).collect();
        let modifiers: Vec<(Tick, Tick, u8, f64)> = prop.modifiers.iter().map(|m| (m.start, m.end, m.channels, m.factor)).collect();
        PlanShadow { keys: keys.clone(), modifiers: modifiers.clone(), stored_keys: keys, stored_modifiers: modifiers }
    }

    /// Note what `op` writes, in plan order.
    fn record(&mut self, frame_rate: FrameRate, op: &PlanOp) {
        match op {
            PlanOp::Multiply { start_frame, end_frame, channels, factor, .. } => {
                if *factor != 1.0 {
                    let start = frame_rate.tick_of(*start_frame);
                    let end = frame_rate.tick_of(*end_frame);
                    match self.modifiers.iter().position(|(s, e, c, _)| *s == start && *e == end && *c == channels.0) {
                        // An overwrite of the same range and channels replaces that entry's
                        // factor in place, mirroring `apply`: the shadow holds exactly the
                        // modifier in effect afterwards, never both the old and the new one.
                        Some(at) => self.modifiers[at].3 = *factor,
                        None => self.modifiers.push((start, end, channels.0, *factor)),
                    }
                }
            }
            PlanOp::WriteKeys { keys, .. } => self.keys.extend(keys.iter().map(|k| k.time)),
        }
    }

    /// Refuse `op` when, under its own overwrite policy, the property or an earlier operation of
    /// the same plan already carries what it would replace: a key at the same layer time, or a
    /// different modifier on the same range and channels. An identical modifier is not a
    /// conflict: apply treats it as a no-op, never a second multiplication.
    fn conflicts(&self, frame_rate: FrameRate, op: &PlanOp, i: usize) -> Result<(), PlanError> {
        match op {
            PlanOp::Multiply { start_frame, end_frame, channels, factor, overwrite } => {
                if *factor == 1.0 || *overwrite {
                    return Ok(());
                }
                let start = frame_rate.tick_of(*start_frame);
                let end = frame_rate.tick_of(*end_frame);
                if self.modifiers.iter().any(|(s, e, c, f)| *s == start && *e == end && *c == channels.0 && *f != *factor) {
                    let stored = self.stored_modifiers.iter().any(|(s, e, c, f)| *s == start && *e == end && *c == channels.0 && *f != *factor);
                    return Err(PlanTarget::invalid(
                        ErrorCode::NotWritable,
                        i,
                        if stored {
                            format!(
                                "a different modifier already multiplies this exact range on channels {:#06b}; pass overwrite: true to replace it",
                                channels.0
                            )
                        } else {
                            format!(
                                "an earlier operation in this plan already multiplies the range [{start_frame}, {end_frame}) on channels {:#06b} with a different factor; pass overwrite: true to replace it",
                                channels.0
                            )
                        },
                    ));
                }
                Ok(())
            }
            PlanOp::WriteKeys { keys, overwrite } => {
                if *overwrite {
                    return Ok(());
                }
                match keys.iter().find(|k| self.keys.contains(&k.time)) {
                    Some(k) => {
                        let stored = self.stored_keys.contains(&k.time);
                        Err(PlanTarget::invalid(
                            ErrorCode::DuplicateKeyTime,
                            i,
                            if stored {
                                format!("the property already has a key at layer time {}; pass overwrite: true to replace it", k.time.0)
                            } else {
                                format!("an earlier operation in this plan already writes a key at layer time {}; pass overwrite: true to replace it", k.time.0)
                            },
                        ))
                    }
                    None => Ok(()),
                }
            }
        }
    }
}

fn validate_property(prop: &Property, target: &PlanTarget, layer: &effectcraft_project::Layer) -> Result<(), PlanError> {
    if prop.static_only {
        return Err(PlanTarget::invalid(ErrorCode::NotWritable, 0, format!("property {} cannot be edited (it is static)", target.property)));
    }
    // The layer's lock switch protects its properties like any other UI protection: the command
    // layer refuses locked layers, and the native path must not be the way around it.
    if layer.switches.locked {
        return Err(PlanTarget::invalid(ErrorCode::NotWritable, 0, format!("layer {} is locked; unlock it to edit its properties", target.layer.0)));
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
                return Err(PlanTarget::invalid(ErrorCode::InvalidRange, i, format!("multiply range [{start_frame}, {end_frame}) is empty or negative")));
            }
            if *end_frame > frames {
                return Err(PlanTarget::invalid(
                    ErrorCode::InvalidRange,
                    i,
                    format!("multiply range ends at frame {end_frame}, past the composition's {frames} frames"),
                ));
            }
            if end_frame - start_frame > MAX_INTERVAL_FRAMES {
                return Err(PlanTarget::invalid(
                    ErrorCode::InvalidRange,
                    i,
                    format!("multiply range spans {:?} frames; the limit is {MAX_INTERVAL_FRAMES}", end_frame - start_frame),
                ));
            }
            if !factor.is_finite() {
                return Err(PlanTarget::invalid(ErrorCode::InvalidValue, i, "multiply factor must be finite"));
            }
            let dims = prop.value.dims();
            if dims == 0 || !prop.value.interpolates() {
                return Err(PlanTarget::invalid(
                    ErrorCode::UnsupportedValue,
                    i,
                    format!("property type {} cannot be scaled (numeric values only)", prop.value.kind_name()),
                ));
            }
            let allowed = (1u8 << dims.min(8)) - 1;
            if channels.is_empty() {
                return Err(PlanTarget::invalid(ErrorCode::InvalidValue, i, "channels are empty: choose x, y, z or w"));
            }
            if channels.0 & !allowed != 0 {
                return Err(PlanTarget::invalid(
                    ErrorCode::InvalidValue,
                    i,
                    format!("channels {:#06b} name a component this {} property does not have", channels.0, prop.value.kind_name()),
                ));
            }
            let _ = frame_rate;
            Ok(())
        }
        PlanOp::WriteKeys { keys, .. } => {
            let dims = prop.value.dims();
            if dims == 0 {
                return Err(PlanTarget::invalid(ErrorCode::UnsupportedValue, i, format!("property type {} does not take keyframes", prop.value.kind_name())));
            }
            if keys.len() > MAX_KEYS {
                return Err(PlanTarget::invalid(ErrorCode::BudgetExceeded, i, format!("{} keys exceed the limit of {MAX_KEYS}", keys.len())));
            }
            let mut times: Vec<Tick> = Vec::with_capacity(keys.len());
            for (k, key) in keys.iter().enumerate() {
                if key.time < Tick::MIN || key.time > Tick::MAX {
                    return Err(PlanTarget::invalid(ErrorCode::InvalidValue, i, format!("key {}: time {} is out of range", k + 1, key.time.0)));
                }
                if prop.value.coerce_json(&key.value).is_none() {
                    return Err(PlanTarget::invalid(
                        ErrorCode::InvalidValue,
                        i,
                        format!("key {}: value {} does not fit a {} property", k + 1, key.value, prop.value.kind_name()),
                    ));
                }
                times.push(key.time);
            }
            times.sort_unstable();
            for pair in times.windows(2) {
                if pair[0] == pair[1] {
                    return Err(PlanTarget::invalid(
                        ErrorCode::DuplicateKeyTime,
                        i,
                        format!("two keys share the layer time {}; merge them before writing", pair[0].0),
                    ));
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
    let frames = frame_count(project.comp(target.comp).ok_or_else(|| PlanTarget::invalid(ErrorCode::UnknownTarget, 0, "composition vanished"))?);
    let mut report = ApplyReport { operations: ops.len(), ..Default::default() };
    for (i, op) in ops.iter().enumerate() {
        match op {
            PlanOp::Multiply { start_frame, end_frame, channels, factor, overwrite } => {
                if *factor == 1.0 {
                    // Multiplying by one changes nothing; the transaction then reports NoOp.
                    continue;
                }
                let frame_rate =
                    project.comp(target.comp).map(|c| c.frame_rate).ok_or_else(|| PlanTarget::invalid(ErrorCode::UnknownTarget, i, "composition vanished"))?;
                let start = frame_rate.tick_of(*start_frame);
                let end = frame_rate.tick_of(*end_frame);
                let comp = project.comp_mut(target.comp).ok_or_else(|| PlanTarget::invalid(ErrorCode::UnknownTarget, i, "composition vanished"))?;
                let layer = comp.layer_mut(target.layer).ok_or_else(|| PlanTarget::invalid(ErrorCode::UnknownTarget, i, "layer vanished"))?;
                let prop = layer.props.find_mut(target.property).ok_or_else(|| PlanTarget::invalid(ErrorCode::UnknownTarget, i, "property vanished"))?;
                let _ = frames;
                if let Some(existing) = prop.modifiers.iter().position(|m| m.start == start && m.end == end && m.channels == channels.0) {
                    if prop.modifiers[existing].factor == *factor {
                        // An identical modifier is already in effect: the request is a no-op,
                        // not a second multiplication (a repeated preview/apply must never
                        // accumulate 1.2²).
                        continue;
                    }
                    // A different factor on this exact range and channels was refused by
                    // validation unless the operation says `overwrite`; enforce it here too, so
                    // apply can never diverge from validate, and `overwrite` replaces it.
                    if !*overwrite {
                        return Err(PlanTarget::invalid(
                            ErrorCode::NotWritable,
                            i,
                            format!(
                                "a different modifier already multiplies this exact range on channels {:#06b}; pass overwrite: true to replace it",
                                channels.0
                            ),
                        ));
                    }
                    prop.modifiers.remove(existing);
                }
                prop.modifiers.push(IntervalModifier { start, end, channels: channels.0, factor: *factor });
                report.modifiers_added += 1;
                report.changed_operations += 1;
            }
            PlanOp::WriteKeys { keys, overwrite } => {
                let comp = project.comp_mut(target.comp).ok_or_else(|| PlanTarget::invalid(ErrorCode::UnknownTarget, i, "composition vanished"))?;
                let layer = comp.layer_mut(target.layer).ok_or_else(|| PlanTarget::invalid(ErrorCode::UnknownTarget, i, "layer vanished"))?;
                let prop = layer.props.find_mut(target.property).ok_or_else(|| PlanTarget::invalid(ErrorCode::UnknownTarget, i, "property vanished"))?;
                // Enforce the overwrite policy here too, so apply can never diverge from
                // validate: a key the property already carries at the same layer time is only
                // replaced when the operation says `overwrite`.
                if !*overwrite && let Some(k) = keys.iter().find(|k| prop.keys.iter().any(|f| f.time == k.time)) {
                    return Err(PlanTarget::invalid(
                        ErrorCode::DuplicateKeyTime,
                        i,
                        format!("the property already has a key at layer time {}; pass overwrite: true to replace it", k.time.0),
                    ));
                }
                let hold_only = prop.hold_only;
                let spatial = prop.spatial;
                let base = prop.value.clone();
                // Validate every value against the property before writing any key.
                let mut typed = Vec::with_capacity(keys.len());
                for (k, key) in keys.iter().enumerate() {
                    let value = base
                        .coerce_json(&key.value)
                        .ok_or_else(|| PlanTarget::invalid(ErrorCode::InvalidValue, i, format!("key {}: value does not fit the property", k + 1)))?;
                    typed.push((key, value));
                }
                // Sort by time; duplicates were refused by validation. A key the property
                // already carries at the same time was refused by validation unless the
                // operation says `overwrite`; `set_key` then replaces the value and keeps the
                // replaced key's easing, tangents, roving, mute and label.
                typed.sort_by_key(|(k, _)| k.time);
                // Did any key of this operation actually change? One operation counts as changed
                // at most once, so `changed_operations <= operations` always holds.
                let mut changed = false;
                for (key, value) in typed {
                    // The replaced key, if any, is compared afterwards: writing exactly what is
                    // already there (same value, same metadata) is not a change.
                    let replaced = prop.keys.binary_search_by(|k| k.time.cmp(&key.time)).ok().map(|at| prop.keys[at].clone());
                    let mut frame = Keyframe::new(key.time, value);
                    if hold_only {
                        frame = frame.hold();
                    }
                    let _ = spatial;
                    let idx = set_key(&mut prop.keys, frame);
                    // `set_key` keeps the replaced key's easing, tangents, roving, mute and
                    // label; only what this operation names explicitly is applied on top.
                    // Omitted fields (`None` / `0`) stay as the replaced key had them.
                    if !hold_only {
                        if let Some(interp) = key.in_interp {
                            prop.keys[idx].in_interp = interp;
                        }
                        if let Some(interp) = key.out_interp {
                            prop.keys[idx].out_interp = interp;
                        }
                    }
                    // A hold-only property keeps Interp::Hold, but an explicit colour label is
                    // still honoured on insert and on overwrite: the label is not an easing.
                    if key.label != 0 {
                        prop.keys[idx].label = key.label;
                    }
                    changed |= match &replaced {
                        None => true,
                        Some(old) => *old != prop.keys[idx],
                    };
                    report.keys_written += 1;
                }
                if changed {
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

    /// `p`'s target property.
    fn prop_of(p: &Project, target: PlanTarget) -> &Property {
        p.comp(target.comp).and_then(|c| c.layer(target.layer)).and_then(|l| l.props.find(target.property)).expect("prop")
    }

    #[test]
    fn multiply_pushes_one_modifier_and_is_idempotent() {
        let (mut p, target) = project_with_scale();
        let op = PlanOp::Multiply { start_frame: 120, end_frame: 180, channels: ChannelMask::XY, factor: 1.2, overwrite: false };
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
        let op = PlanOp::Multiply { start_frame: 120, end_frame: 180, channels: ChannelMask::XY, factor: 1.0, overwrite: false };
        let report = apply(&mut p, &target, &[op]).expect("apply");
        assert!(!report.changed());
        assert_eq!(p.comp(target.comp).and_then(|c| c.layer(target.layer)).and_then(|l| l.props.find(target.property)).expect("prop").modifiers.len(), 0);
    }

    #[test]
    fn range_past_the_comp_is_refused() {
        let (mut p, target) = project_with_scale();
        let op = PlanOp::Multiply { start_frame: 220, end_frame: 260, channels: ChannelMask::XY, factor: 1.2, overwrite: false };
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
        let op = PlanOp::Multiply { start_frame: 0, end_frame: 10, channels: ChannelMask::W, factor: 1.2, overwrite: false };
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
        let first = PlanOp::Multiply { start_frame: 120, end_frame: 180, channels: ChannelMask::XY, factor: 1.2, overwrite: false };
        apply(&mut p, &target, std::slice::from_ref(&first)).expect("first multiply");
        let second = PlanOp::Multiply { start_frame: 120, end_frame: 180, channels: ChannelMask::XY, factor: 1.5, overwrite: false };
        assert!(validate(&p, &target, std::slice::from_ref(&second)).is_err(), "validate refuses what apply refuses");
        let err = apply(&mut p, &target, &[second]).expect_err("refused");
        assert!(err.message.contains("overwrite"), "{err}");
        let replaced = PlanOp::Multiply { start_frame: 120, end_frame: 180, channels: ChannelMask::XY, factor: 1.5, overwrite: true };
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
        let op = PlanOp::Multiply { start_frame: 0, end_frame: 10, channels: ChannelMask::XY, factor: 1.2, overwrite: false };
        let err = apply(&mut p, &target, &[op]).expect_err("refused");
        assert!(err.message.contains("locked"), "{err}");
    }

    /// `still_applies` answers whether a committed plan's effect is still in the project: an
    /// undo of a multiply or of an overwrite (which restores the old value at the same time)
    /// reads as not applied; an edit of something else leaves it applied.
    #[test]
    fn still_applies_tracks_undo_of_multiplies_and_overwrites() {
        let (mut p, target) = project_with_scale();
        let mul = PlanOp::Multiply { start_frame: 120, end_frame: 180, channels: ChannelMask::XY, factor: 1.2, overwrite: false };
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

    /// One grouped write is one operation: however many keys it carries, it counts as changed at
    /// most once (`changed_operations <= operations` always holds), and rewriting exactly the
    /// keys already there changes nothing even with `overwrite: true`.
    #[test]
    fn grouped_write_counts_one_changed_operation() {
        let (mut p, target) = project_with_scale();
        let keys = vec![
            PlanKey { time: Tick(10), value: serde_json::json!([100.0, 100.0, 100.0]), in_interp: None, out_interp: None, label: 0 },
            PlanKey { time: Tick(20), value: serde_json::json!([110.0, 110.0, 100.0]), in_interp: None, out_interp: None, label: 0 },
        ];
        let report = apply(&mut p, &target, &[PlanOp::WriteKeys { keys, overwrite: false }]).expect("apply");
        assert_eq!(report.operations, 1);
        assert_eq!(report.changed_operations, 1, "one operation changes at most once, not once per key");
        assert_eq!(report.keys_written, 2);
        // Rewriting the identical keys is a no-op even with `overwrite: true`.
        let same = vec![
            PlanKey { time: Tick(10), value: serde_json::json!([100.0, 100.0, 100.0]), in_interp: None, out_interp: None, label: 0 },
            PlanKey { time: Tick(20), value: serde_json::json!([110.0, 110.0, 100.0]), in_interp: None, out_interp: None, label: 0 },
        ];
        let report = apply(&mut p, &target, &[PlanOp::WriteKeys { keys: same, overwrite: true }]).expect("rewrite");
        assert_eq!(report.operations, 1);
        assert_eq!(report.changed_operations, 0, "identical keys change nothing");
        assert_eq!(report.keys_written, 2, "the keys were still written");
    }

    /// An overwrite keeps what `set_key` preserves: an omitted field (`None` / `0`) leaves the
    /// replaced key's easing, tangents, roving, mute and label untouched, while a field the
    /// operation names explicitly is applied on top.
    #[test]
    fn overwrite_preserves_omitted_metadata_and_applies_explicit_fields() {
        let (mut p, target) = project_with_scale();
        // Seed a key with non-default metadata (the plan itself cannot set roving, mute or
        // tangents): easing, tangents, roving, mute and a label.
        {
            let comp = p.comp_mut(target.comp).expect("comp");
            let layer = comp.layer_mut(target.layer).expect("layer");
            let prop = layer.props.find_mut(target.property).expect("prop");
            let mut k = Keyframe::new(Tick(10), effectcraft_keyframe::Value::Vec3([100.0, 100.0, 100.0]));
            k.in_interp = Interp::Bezier;
            k.out_interp = Interp::Bezier;
            k.spatial_in = [1.0, 2.0, 0.0];
            k.spatial_out = [3.0, 4.0, 0.0];
            k.roving = true;
            k.muted = true;
            k.label = 5;
            prop.keys.push(k);
        }
        // Omitted fields: only the value changes; the replaced key's metadata is kept.
        let omitted = PlanOp::WriteKeys {
            keys: vec![PlanKey { time: Tick(10), value: serde_json::json!([200.0, 200.0, 100.0]), in_interp: None, out_interp: None, label: 0 }],
            overwrite: true,
        };
        apply(&mut p, &target, std::slice::from_ref(&omitted)).expect("overwrite");
        let key = &prop_of(&p, target).keys[0];
        assert_eq!(key.value, effectcraft_keyframe::Value::Vec3([200.0, 200.0, 100.0]));
        assert_eq!(key.in_interp, Interp::Bezier, "an omitted in_interp keeps the replaced key's easing");
        assert_eq!(key.out_interp, Interp::Bezier, "an omitted out_interp keeps the replaced key's easing");
        assert_eq!(key.spatial_in, [1.0, 2.0, 0.0], "tangents are kept");
        assert_eq!(key.spatial_out, [3.0, 4.0, 0.0], "tangents are kept");
        assert!(key.roving, "roving is kept");
        assert!(key.muted, "mute is kept");
        assert_eq!(key.label, 5, "an omitted label keeps the replaced key's");
        // Explicit fields: the named ones update, the rest stay as they were.
        let explicit = PlanOp::WriteKeys {
            keys: vec![PlanKey {
                time: Tick(10),
                value: serde_json::json!([300.0, 300.0, 100.0]),
                in_interp: Some(Interp::Linear),
                out_interp: Some(Interp::Hold),
                label: 7,
            }],
            overwrite: true,
        };
        apply(&mut p, &target, std::slice::from_ref(&explicit)).expect("explicit overwrite");
        let key = &prop_of(&p, target).keys[0];
        assert_eq!(key.value, effectcraft_keyframe::Value::Vec3([300.0, 300.0, 100.0]));
        assert_eq!(key.in_interp, Interp::Linear, "the named in_interp is applied");
        assert_eq!(key.out_interp, Interp::Hold, "the named out_interp is applied");
        assert_eq!(key.label, 7, "the named label is applied");
        assert_eq!(key.spatial_in, [1.0, 2.0, 0.0], "the unnamed tangents are still kept");
        assert_eq!(key.spatial_out, [3.0, 4.0, 0.0], "the unnamed tangents are still kept");
        assert!(key.roving && key.muted, "the unnamed roving and mute are still kept");
    }

    /// Two operations of one plan must not fight: a later `overwrite: false` operation that
    /// conflicts with an earlier operation of the same plan is refused by `validate` (a preview)
    /// and by `apply` alike, and the refused plan writes nothing; `overwrite: true` on the later
    /// operation replaces and succeeds.
    #[test]
    fn multi_op_conflicts_are_refused_by_validate_and_apply() {
        let (mut p, target) = project_with_scale();
        let key_op = |t: i64, v: f64, overwrite: bool| PlanOp::WriteKeys {
            keys: vec![PlanKey { time: Tick(t), value: serde_json::json!([v, v, 100.0]), in_interp: None, out_interp: None, label: 0 }],
            overwrite,
        };
        // Keys: two writes at the same layer time, neither overwriting.
        let clash = [key_op(10, 100.0, false), key_op(10, 110.0, false)];
        assert!(validate(&p, &target, &clash).is_err(), "validate refuses the in-plan key clash");
        assert!(apply(&mut p, &target, &clash).is_err(), "apply refuses the in-plan key clash");
        assert!(prop_of(&p, target).keys.is_empty(), "the refused plan wrote no key");
        // The second operation with `overwrite: true` replaces the first and succeeds.
        let replaced = [key_op(10, 100.0, false), key_op(10, 110.0, true)];
        let report = apply(&mut p, &target, &replaced).expect("in-plan overwrite");
        assert_eq!(report.operations, 2);
        assert_eq!(report.changed_operations, 2);
        assert_eq!(prop_of(&p, target).keys.len(), 1, "the key was replaced, not stacked");
        assert_eq!(prop_of(&p, target).keys[0].value, effectcraft_keyframe::Value::Vec3([110.0, 110.0, 100.0]));

        // Modifiers: two different factors on the same range and channels, neither overwriting.
        let mul = |factor: f64, overwrite: bool| PlanOp::Multiply { start_frame: 0, end_frame: 10, channels: ChannelMask(3), factor, overwrite };
        let clash = [mul(1.2, false), mul(1.5, false)];
        assert!(validate(&p, &target, &clash).is_err(), "validate refuses the in-plan modifier clash");
        assert!(apply(&mut p, &target, &clash).is_err(), "apply refuses the in-plan modifier clash");
        assert!(prop_of(&p, target).modifiers.is_empty(), "the refused plan added no modifier");
        let replaced = [mul(1.2, false), mul(1.5, true)];
        apply(&mut p, &target, &replaced).expect("in-plan modifier overwrite");
        assert_eq!(prop_of(&p, target).modifiers.len(), 1, "the modifier was replaced, not stacked");
        assert_eq!(prop_of(&p, target).modifiers[0].factor, 1.5);
    }

    /// A layer with Separate Dimensions on Position: the renderer reads PositionX/Y/Z, never the
    /// combined property, so a plan on `position` is refused by `validate` and `apply` alike for
    /// both operations, while an axis property edits fine.
    #[test]
    fn separated_position_refuses_the_combined_property_but_axes_edit() {
        let (mut p, target) = project_with_scale();
        // Split the Position the way `prop.separateDimensions` does: scalar X/Y/Z beside the
        // combined Vec3 property.
        let mut next = p.next_id;
        {
            let comp = p.comp_mut(target.comp).expect("comp");
            let layer = comp.layer_mut(target.layer).expect("layer");
            let tr = layer.props.sub_mut("transform").expect("transform");
            let comps = tr.get("position").expect("position").value.components();
            for (d, (m, name)) in [("positionX", "X Position"), ("positionY", "Y Position"), ("positionZ", "Z Position")].into_iter().enumerate() {
                let mut pr = effectcraft_project::Property::new(next, m, name, effectcraft_project::Value::Scalar(comps.get(d).copied().unwrap_or(0.0)));
                next += 1;
                pr.three_d_only = d == 2;
                tr.children.push(effectcraft_project::Node::Prop(pr));
            }
        }
        p.next_id = next;
        let uid_of = |p: &Project, m: &str| {
            p.comp(target.comp).and_then(|c| c.layer(target.layer)).and_then(|l| l.props.sub("transform")).and_then(|tr| tr.get(m)).expect("prop").uid
        };
        let pos_target = PlanTarget { comp: target.comp, layer: target.layer, property: uid_of(&p, "position") };
        // The combined property is refused by both entry points, for both operations.
        let mul = PlanOp::Multiply { start_frame: 0, end_frame: 10, channels: ChannelMask::XY, factor: 1.2, overwrite: false };
        let write = PlanOp::WriteKeys {
            keys: vec![PlanKey { time: Tick(10), value: serde_json::json!([10.0, 20.0, 0.0]), in_interp: None, out_interp: None, label: 0 }],
            overwrite: false,
        };
        for op in [&mul, &write] {
            let err = validate(&p, &pos_target, std::slice::from_ref(op)).expect_err("validate refuses");
            assert!(err.message.contains("Separate Dimensions"), "{err}");
            let err = apply(&mut p, &pos_target, std::slice::from_ref(op)).expect_err("apply refuses");
            assert!(err.message.contains("Separate Dimensions"), "{err}");
        }
        // The refused plans left nothing behind on the Position.
        let pos = p.comp(target.comp).and_then(|c| c.layer(target.layer)).and_then(|l| l.props.find(pos_target.property)).expect("prop");
        assert!(pos.keys.is_empty() && pos.modifiers.is_empty());
        // An axis edits fine.
        let x_target = PlanTarget { comp: target.comp, layer: target.layer, property: uid_of(&p, "positionX") };
        let axis = PlanOp::WriteKeys {
            keys: vec![PlanKey { time: Tick(10), value: serde_json::json!(50.0), in_interp: None, out_interp: None, label: 0 }],
            overwrite: false,
        };
        apply(&mut p, &x_target, std::slice::from_ref(&axis)).expect("the axis edits");
        let prop = p.comp(target.comp).and_then(|c| c.layer(target.layer)).and_then(|l| l.props.find(x_target.property)).expect("prop");
        assert_eq!(prop.keys[0].value, effectcraft_keyframe::Value::Scalar(50.0));
    }

    /// The shadow tracks the modifier actually in effect: an in-plan `overwrite: true` replaces
    /// the earlier entry's factor in place, so a later identical non-overwriting multiply is the
    /// idempotent no-op it is in `apply` — `validate` and `apply` both accept the plan and exactly
    /// one modifier (the last factor) ends up on the property.
    #[test]
    fn in_plan_overwrite_replaces_the_shadowed_factor() {
        let (mut p, target) = project_with_scale();
        let mul = |factor: f64, overwrite: bool| PlanOp::Multiply { start_frame: 0, end_frame: 10, channels: ChannelMask(3), factor, overwrite };
        let plan = [mul(1.2, false), mul(1.5, true), mul(1.5, false)];
        validate(&p, &target, &plan).expect("the identical trailing multiply is not a conflict");
        let report = apply(&mut p, &target, &plan).expect("apply accepts what validate accepts");
        let prop = prop_of(&p, target);
        assert_eq!(prop.modifiers.len(), 1, "the modifier was replaced, not stacked");
        assert_eq!(prop.modifiers[0].factor, 1.5, "the last overwrite wins; the trailing op is a no-op");
        assert_eq!(report.modifiers_added, 2, "the insert and the overwrite each added one");
    }

    /// A modifier stored on the property enters the shadow: an in-plan `overwrite: true` replaces
    /// the stored entry, so a later identical non-overwriting multiply passes `validate` (which
    /// previously compared it against the still-stored factor and refused what `apply` accepts).
    #[test]
    fn stored_modifier_is_replaced_in_the_shadow_by_an_overwrite() {
        let (mut p, target) = project_with_scale();
        let mul = |factor: f64, overwrite: bool| PlanOp::Multiply { start_frame: 0, end_frame: 10, channels: ChannelMask(3), factor, overwrite };
        apply(&mut p, &target, std::slice::from_ref(&mul(1.2, false))).expect("seed modifier");
        let plan = [mul(1.5, true), mul(1.5, false)];
        validate(&p, &target, &plan).expect("validate sees the overwrite, not the stale stored factor");
        apply(&mut p, &target, &plan).expect("apply accepts what validate accepts");
        let prop = prop_of(&p, target);
        assert_eq!(prop.modifiers.len(), 1, "the modifier was replaced, not stacked");
        assert_eq!(prop.modifiers[0].factor, 1.5);
    }

    /// A hold-only property keeps Interp::Hold whatever the operation names, but an explicit
    /// colour label is written on insert and updated on overwrite; an omitted label (0) keeps the
    /// replaced key's.
    #[test]
    fn hold_only_property_keeps_explicit_labels_and_hold_interp() {
        let (mut p, target) = project_with_scale();
        p.comp_mut(target.comp).expect("comp").layer_mut(target.layer).expect("layer").props.find_mut(target.property).expect("prop").hold_only = true;
        let write = |time: i64, v: f64, label: u8, overwrite: bool| PlanOp::WriteKeys {
            keys: vec![PlanKey {
                time: Tick(time),
                value: serde_json::json!([v, v, 100.0]),
                in_interp: Some(Interp::Linear),
                out_interp: Some(Interp::Bezier),
                label,
            }],
            overwrite,
        };
        // Insert with an explicit label: the label lands, the easing stays Hold.
        apply(&mut p, &target, &[write(10, 100.0, 4, false)]).expect("insert");
        let key = &prop_of(&p, target).keys[0];
        assert_eq!(key.label, 4, "the explicit label is written on insert");
        assert_eq!(key.in_interp, Interp::Hold, "hold-only stays Hold despite the named Linear");
        assert_eq!(key.out_interp, Interp::Hold, "hold-only stays Hold despite the named Bezier");
        // Overwrite with an explicit label: the label updates, the easing stays Hold.
        apply(&mut p, &target, &[write(10, 200.0, 6, true)]).expect("overwrite");
        let key = &prop_of(&p, target).keys[0];
        assert_eq!(key.label, 6, "the explicit label is updated on overwrite");
        assert_eq!(key.value, effectcraft_keyframe::Value::Vec3([200.0, 200.0, 100.0]));
        assert_eq!(key.in_interp, Interp::Hold);
        assert_eq!(key.out_interp, Interp::Hold);
        // Overwrite with an omitted label (0): the existing label is preserved.
        apply(&mut p, &target, &[write(10, 300.0, 0, true)]).expect("overwrite");
        let key = &prop_of(&p, target).keys[0];
        assert_eq!(key.label, 6, "an omitted label keeps the replaced key's");
        assert_eq!(key.in_interp, Interp::Hold);
        assert_eq!(key.out_interp, Interp::Hold);
    }

    /// The typed contract operations convert one-to-one into the native operations (D01-03): the
    /// same intent arrives through the typed SDK and through the JSON command layer, and both run
    /// the same code.
    #[test]
    fn contract_operations_convert_one_to_one() {
        use effectcraft_contracts::ops::{KeyInterp, KeyWrite, Operation};
        use effectcraft_contracts::time::{CompFrameRange, LayerTick};
        let range = CompFrameRange::new(120, 180).expect("range");
        let op: PlanOp = Operation::Multiply { range, channels: ChannelMask::XY, factor: 1.2, overwrite: true }.into();
        assert_eq!(op, PlanOp::Multiply { start_frame: 120, end_frame: 180, channels: ChannelMask::XY, factor: 1.2, overwrite: true });
        let key = KeyWrite {
            time: LayerTick(Tick(508_032_000_000)),
            value: effectcraft_keyframe::Value::Vec3([100.0, 100.0, 100.0]),
            in_interp: Some(KeyInterp::Hold),
            out_interp: None,
            label: 2,
        };
        let op: PlanOp = Operation::WriteKeys { keys: vec![key], overwrite: false }.into();
        match op {
            PlanOp::WriteKeys { keys, overwrite } => {
                assert!(!overwrite);
                assert_eq!(keys.len(), 1);
                assert_eq!(keys[0].time, Tick(508_032_000_000));
                assert_eq!(keys[0].value, serde_json::json!([100.0, 100.0, 100.0]));
                assert_eq!(keys[0].in_interp, Some(Interp::Hold), "the contract interpolation maps onto the engine's");
                assert_eq!(keys[0].out_interp, None);
                assert_eq!(keys[0].label, 2);
            }
            other => panic!("expected WriteKeys, got {other:?}"),
        }
    }
}
