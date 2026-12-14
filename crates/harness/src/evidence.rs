//! Traceable evidence extraction without mutation (D05-03, H2).
//!
//! Framework §2 binds every piece of evidence to the project generation it was sampled from
//! (工程代次), a media fingerprint, the instance, a time domain, a coordinate domain, an analysis
//! source and a confidence — and separates **raw media**, **measured facts** and **model
//! inferences** ([`EvidenceKind`]). The D05-03 acceptance adds two hard rules:
//!
//! * **Read-only.** [`EvidenceCollector`] takes an immutable `&Session` borrow: sampling renders
//!   frames through the session's own renderer and reads the project's property tree, and never
//!   edits the accepted project, writes undo history or bumps the revision (采样和索引不得修改
//!   已接受工程或写入撤销历史). The integration tests assert exactly that.
//! * **Traceable and staleness-aware.** Every [`EvidenceItem`] carries a content-derived id and
//!   the full binding; [`check_freshness`] detects a stale reference after a media swap, an
//!   instance move or delete, or a project reopen/replace, and returns the typed
//!   [`StaleReason`] so the caller re-samples or reports insufficient evidence.
//!
//! The optional labeled multi-frame contact sheet ([`EvidenceCollector::contact_sheet`]) follows
//! the layout conventions of `crates/automation/src/sheet.rs` — implemented in [`crate::sheet`]
//! without depending on `crates/automation` — and renders through the same `Session` pixels a
//! user would see. Audio facts are measured from interleaved 16-bit samples (the D00-01/A01
//! fixture's PCM via `effectcraft_host::fixtures` in the tests); motion facts come from the
//! property tree: raw keys, interval modifiers and values sampled through `layer_time` and
//! `apply_modifiers`, the same evaluation the renderer uses.

use std::collections::BTreeMap;

use effectcraft_contracts::ids::{CompId, InstancePath, LayerId, ProjectEpoch, Revision};
use effectcraft_engine::Session;
use effectcraft_keyframe::{Interp, Value};
use effectcraft_project::{Comp, ItemId, LayerId as DocLayerId};
use effectcraft_time::Tick;
use image::RgbaImage;
use serde::{Deserialize, Serialize};

use crate::digest::content_digest_str;
use crate::sheet::{self, Layout, SheetError};

/// What kind of knowledge an evidence item carries (framework §2: 原始素材、事实测量与模型推断可区分).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    /// Raw media: what was observed (a footage item or file), before any measurement.
    #[default]
    RawMedia,
    /// A factual measurement: a deterministic number measured from pixels, samples or the project
    /// tree. Measured facts carry confidence 1.0 — they are what they measured.
    MeasuredFact,
    /// A model inference: the output of a model or heuristic, always labeled with its source and
    /// its confidence. An inference is never presented as a measurement.
    ModelInference,
}

/// The time domain an evidence item's timestamp lives in (the contracts' time domains; the three
/// this crate samples from). Frame and tick are both carried: the frame for humans, the tick for
/// exactness (254 016 000 000 per second).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeDomain {
    /// Composition time: an explicit comp frame and its exact tick.
    CompTime { frame: i64, tick: Tick },
    /// Layer time — the domain keyframes are stored in.
    LayerTime { tick: Tick },
    /// Source time — the footage's own time under remap or stretch.
    SourceTime { tick: Tick },
}

/// The coordinate domain measurements are expressed in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoordDomain {
    /// Composition pixels — the default domain of rendered frames and comp-space values.
    #[default]
    CompPx,
    /// Viewport pixels — what a viewer presented.
    ViewportPx,
    /// Normalized 0..1 coordinates.
    Normalized,
}

/// One rectangular region of a frame, named, in composition pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Region {
    pub name: String,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Measured statistics of one region: mean luma over the pixels that carry any alpha, and the
/// fraction of the region that is opaque (alpha ≥ 250).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegionStats {
    pub name: String,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub mean_luma: f64,
    pub opaque_coverage: f64,
}

/// One keyframe as measured: its layer time, value and both interpolations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeyFact {
    pub time: Tick,
    pub value: Value,
    pub in_interp: Interp,
    pub out_interp: Interp,
}

/// One sampled value of a trajectory: the effective value (keys plus interval modifiers) at an
/// exact comp tick.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TickSample {
    pub tick: Tick,
    pub value: Value,
}

/// The layer's visible timing at sample time, for instance-move staleness detection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceTiming {
    pub start: Tick,
    pub in_point: Tick,
    pub out_point: Tick,
}

/// The structured payload of an evidence item (framework §2: 素材元数据、关键画面及已有分析结果).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidencePayload {
    /// Raw media reference: what was observed, unmeasured.
    RawMedia { description: String },
    /// Measured frame pixel/region statistics from rendered pixels.
    FrameStats { width: u32, height: u32, mean_luma: f64, opaque_coverage: f64, regions: Vec<RegionStats> },
    /// Measured property/motion trajectory facts: the raw keys, the modifier count and the
    /// effective values sampled at the given comp frames.
    MotionTrajectory { property_uid: u64, property_path: String, key_count: usize, keys: Vec<KeyFact>, samples: Vec<TickSample>, modifier_count: usize },
    /// Measured audio facts: channels, sample rate, sample count, RMS and peak (samples are
    /// interleaved i16, normalized to 0..1 for the levels).
    AudioFacts { channels: u16, sample_rate: u32, samples: usize, rms: f64, peak: f64 },
    /// The optional labeled multi-frame contact sheet: the rendered pixels themselves,
    /// PNG-encoded, plus the times and layout the sheet was composed with.
    ContactSheet { width: u32, height: u32, times: Vec<f64>, labels: bool, png: Vec<u8> },
}

/// One traceable evidence item: the framework §2 binding — project generation, revision, media
/// fingerprint, instance, time domain, coordinate domain, source and confidence — plus the
/// structured payload. The `id` is content-derived (`ev-<sha256 prefix>`): the same binding and
/// payload always produce the same id, so a task record's `evidence_refs` re-finds the item and a
/// re-sample that changes nothing re-produces it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvidenceItem {
    /// The stable, content-derived id.
    pub id: String,
    /// Raw media / measured fact / model inference.
    pub kind: EvidenceKind,
    /// The project generation the evidence was sampled from; a reopen or replace changes it and
    /// invalidates the item ([`StaleReason::ProjectReplaced`]).
    pub project_epoch: ProjectEpoch,
    /// The session revision at sample time.
    pub project_revision: Revision,
    /// The media this evidence refers to (a footage item id or a path), when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_ref: Option<String>,
    /// `sha256:<hex>` of the media content at sample time; empty when the item has no media.
    pub media_fingerprint: String,
    /// The composition the evidence belongs to.
    pub comp_id: CompId,
    /// The layer instance the evidence binds to, when any (comp-level facts carry none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<LayerId>,
    /// The instance path as text (the root form is `"root"`; nested steps join with `/`).
    pub instance_path: String,
    /// The layer's start/in/out at sample time, for instance-move detection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_timing: Option<InstanceTiming>,
    /// Which time domain `time_domain`'s values live in, with the frame/tick.
    pub time_domain: TimeDomain,
    /// Which coordinate domain the payload's measurements use.
    pub coord_domain: CoordDomain,
    /// Where the evidence came from (the analysis source), for example `render:frame@126`,
    /// `project:props.motion` or `fixtures::a01_pcm_samples`.
    pub source: String,
    /// Confidence 0..1: measured facts carry 1.0, model inferences carry their model's.
    pub confidence: f64,
    /// The structured payload.
    pub payload: EvidencePayload,
}

/// A bundle of evidence for one task: the items a plan was compiled against, referenced by id
/// from the [`crate::plan::TaskRecord`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EvidenceBundle {
    pub items: Vec<EvidenceItem>,
}

impl EvidenceBundle {
    /// A bundle over `items`.
    pub fn new(items: Vec<EvidenceItem>) -> EvidenceBundle {
        EvidenceBundle { items }
    }

    /// The item with this id.
    pub fn get(&self, id: &str) -> Option<&EvidenceItem> {
        self.items.iter().find(|item| item.id == id)
    }

    /// Every item's freshness against the live session and the current media fingerprints: the
    /// first stale one, with its id and typed reason. `Ok(())` means the whole bundle is fresh.
    pub fn check_fresh(&self, session: &Session, current_media_fingerprints: &BTreeMap<String, String>) -> Result<(), StaleEvidence> {
        for item in &self.items {
            check_freshness(item, session, current_media_fingerprints).map_err(|reason| StaleEvidence { item_id: item.id.clone(), reason })?;
        }
        Ok(())
    }
}

/// A stale bundle entry: which item, and why.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("evidence `{item_id}` is stale: {reason}")]
pub struct StaleEvidence {
    pub item_id: String,
    pub reason: StaleReason,
}

/// Why an evidence item can no longer be trusted (D05-03 acceptance: 换素材、移动实例或重开工程后，
/// 识别过期引用). The typed reason tells the caller whether to re-sample (a swap or a move) or to
/// report insufficient evidence (a deleted instance or a replaced project).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum StaleReason {
    /// (a) Media swap: the media behind the item is no longer the media it was sampled from.
    #[error("media `{media_ref}` was swapped: sampled at {expected}, now {found}")]
    MediaSwapped { media_ref: String, expected: String, found: String },
    /// The media the item refers to is gone.
    #[error("media `{media_ref}` is gone")]
    MediaMissing { media_ref: String },
    /// (b) Instance move: the layer's start, in or out point shifted since sampling.
    #[error("layer {layer} moved: {field} was {expected:?}, now {found:?}")]
    InstanceMoved { layer: u64, field: String, expected: Tick, found: Tick },
    /// (b) Instance delete: the layer (or its composition) no longer exists.
    #[error("layer {layer} was deleted")]
    InstanceDeleted { layer: u64 },
    /// (c) Project reopen/replace: the generation changed, so every earlier reference is invalid.
    #[error("the project was reopened or replaced: epoch was {expected_epoch:?}, now {found_epoch:?}")]
    ProjectReplaced { expected_epoch: ProjectEpoch, found_epoch: ProjectEpoch },
}

/// Check one item against the live session and the current media fingerprints. Order: project
/// generation (a reopen invalidates everything, including items that would otherwise be fresh),
/// then media, then the instance. `Ok(())` means the item is still fresh.
pub fn check_freshness(item: &EvidenceItem, session: &Session, current_media_fingerprints: &BTreeMap<String, String>) -> Result<(), StaleReason> {
    if item.project_epoch != session.project_epoch {
        return Err(StaleReason::ProjectReplaced { expected_epoch: item.project_epoch, found_epoch: session.project_epoch });
    }
    if let Some(media_ref) = &item.media_ref {
        match current_media_fingerprints.get(media_ref) {
            None => return Err(StaleReason::MediaMissing { media_ref: media_ref.clone() }),
            Some(found) if *found != item.media_fingerprint => {
                return Err(StaleReason::MediaSwapped { media_ref: media_ref.clone(), expected: item.media_fingerprint.clone(), found: found.clone() });
            }
            Some(_) => {}
        }
    }
    if let (Some(layer), Some(recorded)) = (item.layer_id, item.instance_timing) {
        let Some(comp) = session.project.comp(ItemId(item.comp_id.get())) else {
            return Err(StaleReason::InstanceDeleted { layer: layer.get() });
        };
        let doc_layer = comp.layer(DocLayerId(layer.get())).ok_or(StaleReason::InstanceDeleted { layer: layer.get() })?;
        for (field, expected, found) in [
            ("start_time", recorded.start, doc_layer.start_time),
            ("in_point", recorded.in_point, doc_layer.in_point),
            ("out_point", recorded.out_point, doc_layer.out_point),
        ] {
            if expected != found {
                return Err(StaleReason::InstanceMoved { layer: layer.get(), field: field.to_string(), expected, found });
            }
        }
    }
    Ok(())
}

/// Why evidence could not be sampled.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum EvidenceError {
    /// The composition is not in the session's project.
    #[error("composition {0} is not in the project")]
    NoComp(u64),
    /// The layer is not in the composition.
    #[error("layer {0} is not in composition {1}")]
    NoLayer(u64, u64),
    /// The property is not on the layer.
    #[error("property {0} is not on layer {1}")]
    NoProperty(u64, u64),
    /// The frame is outside the composition's duration (comp frames are zero-based).
    #[error("frame {0} is outside the composition's duration")]
    FrameOutOfRange(i64),
    /// A contact sheet needs at least one frame.
    #[error("a contact sheet needs at least one frame")]
    NoFrames,
    /// A frame render failed.
    #[error("frame rendering failed: {0}")]
    Render(String),
    /// The audio samples do not describe the channels they claim.
    #[error("audio facts: {0}")]
    BadAudio(&'static str),
    /// The contact sheet could not be composed.
    #[error("contact sheet: {0}")]
    Sheet(#[from] SheetError),
}

/// The audio a fact was measured from: interleaved 16-bit samples and the media identity they
/// came from (the D00-01/A01 fixture's PCM via `effectcraft_host::fixtures`, or a decoded media
/// track). `fingerprint` is the `sha256:<hex>` digest of that media, so the measured item carries
/// the same media identity the freshness check compares against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioSamples<'a> {
    /// The media reference (a footage item id or a path).
    pub media_ref: &'a str,
    /// `sha256:<hex>` of the media content.
    pub fingerprint: &'a str,
    /// Channel count (interleaved samples).
    pub channels: u16,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// The interleaved i16 samples.
    pub samples: &'a [i16],
}

/// Read-only evidence sampling (framework §2, D05-03). Every method takes an immutable `&Session`
/// borrow and answers with one bound [`EvidenceItem`]: sampling never edits the project, never
/// writes undo history and never bumps the revision.
pub struct EvidenceCollector;

impl EvidenceCollector {
    /// Measured frame pixel/region statistics for one comp frame, rendered through the session's
    /// own renderer at full size with a transparent background (the real alpha, so the opaque
    /// coverage means something).
    pub fn frame_stats(session: &Session, comp: CompId, frame: i64, regions: &[Region], source: &str) -> Result<EvidenceItem, EvidenceError> {
        let doc = document_comp(session, comp)?;
        let tick = frame_tick(doc, frame)?;
        let (w, h, rgba) = session.render_rgba8_alpha(ItemId(comp.get()), tick, 0, true).map_err(|e| EvidenceError::Render(e.to_string()))?;
        let (mean_luma, opaque_coverage) = region_stats(&rgba, w, h, 0, 0, w, h);
        let mut region_facts = Vec::new();
        for region in regions {
            let x0 = region.x.min(w);
            let y0 = region.y.min(h);
            let x1 = (region.x.saturating_add(region.width)).min(w);
            let y1 = (region.y.saturating_add(region.height)).min(h);
            if x1 <= x0 || y1 <= y0 {
                region_facts.push(RegionStats { name: region.name.clone(), x: x0, y: y0, width: 0, height: 0, mean_luma: 0.0, opaque_coverage: 0.0 });
                continue;
            }
            let (mean, coverage) = region_stats(&rgba, w, h, x0, y0, x1, y1);
            region_facts.push(RegionStats {
                name: region.name.clone(),
                x: x0,
                y: y0,
                width: x1 - x0,
                height: y1 - y0,
                mean_luma: mean,
                opaque_coverage: coverage,
            });
        }
        Ok(bind_item(
            session,
            ItemSeed {
                kind: EvidenceKind::MeasuredFact,
                comp,
                layer: None,
                timing: None,
                media_ref: None,
                fingerprint: "",
                time_domain: TimeDomain::CompTime { frame, tick },
                coord_domain: CoordDomain::CompPx,
                source,
                confidence: 1.0,
                payload: EvidencePayload::FrameStats { width: w, height: h, mean_luma, opaque_coverage, regions: region_facts },
            },
        ))
    }

    /// Measured motion trajectory facts for one layer property: its raw keys (times, values,
    /// interpolations), the interval-modifier count, and the effective values (keys plus
    /// modifiers, the renderer's evaluation) sampled at the given comp frames through
    /// `layer_time`. Read straight from the project's property tree — no SDK mutation, no command
    /// dispatch.
    pub fn motion_trajectory(
        session: &Session,
        comp: CompId,
        layer: LayerId,
        property_uid: u64,
        sample_frames: &[i64],
        source: &str,
    ) -> Result<EvidenceItem, EvidenceError> {
        let doc = document_comp(session, comp)?;
        let doc_layer = doc.layer(DocLayerId(layer.get())).ok_or(EvidenceError::NoLayer(layer.get(), comp.get()))?;
        let prop = doc_layer.props.find(property_uid).ok_or(EvidenceError::NoProperty(property_uid, layer.get()))?;
        let path = doc_layer.props.path_of(property_uid).unwrap_or_else(|| format!("@{property_uid}"));
        let keys: Vec<KeyFact> =
            prop.keys.iter().map(|k| KeyFact { time: k.time, value: k.value.clone(), in_interp: k.in_interp, out_interp: k.out_interp }).collect();
        let mut samples = Vec::new();
        let mut first = TimeDomain::CompTime { frame: 0, tick: Tick::ZERO };
        for (i, &frame) in sample_frames.iter().enumerate() {
            let tick = frame_tick(doc, frame)?;
            let layer_t = doc_layer.layer_time(tick);
            let effective = prop.apply_modifiers(tick, prop.value_at(layer_t));
            samples.push(TickSample { tick, value: effective });
            if i == 0 {
                first = TimeDomain::CompTime { frame, tick };
            }
        }
        Ok(bind_item(
            session,
            ItemSeed {
                kind: EvidenceKind::MeasuredFact,
                comp,
                layer: Some(layer),
                timing: Some(InstanceTiming { start: doc_layer.start_time, in_point: doc_layer.in_point, out_point: doc_layer.out_point }),
                media_ref: None,
                fingerprint: "",
                time_domain: first,
                coord_domain: CoordDomain::CompPx,
                source,
                confidence: 1.0,
                payload: EvidencePayload::MotionTrajectory {
                    property_uid,
                    property_path: path,
                    key_count: keys.len(),
                    keys,
                    samples,
                    modifier_count: prop.modifiers.len(),
                },
            },
        ))
    }

    /// Measured audio facts from interleaved 16-bit samples — the D00-01/A01 fixture's PCM
    /// (`effectcraft_host::fixtures::a01_pcm_samples`) or a decoded media track: channels, sample
    /// rate, sample count, RMS and peak, levels normalized to 0..1.
    pub fn audio_facts(session: &Session, comp: CompId, audio: AudioSamples, source: &str) -> Result<EvidenceItem, EvidenceError> {
        if audio.channels == 0 {
            return Err(EvidenceError::BadAudio("zero channels"));
        }
        if !audio.samples.len().is_multiple_of(audio.channels as usize) {
            return Err(EvidenceError::BadAudio("the sample count does not divide evenly into the channels"));
        }
        let scale = 32768.0;
        let (rms, peak) = if audio.samples.is_empty() {
            (0.0, 0.0)
        } else {
            let acc: f64 = audio
                .samples
                .iter()
                .map(|s| {
                    let v = f64::from(*s) / scale;
                    v * v
                })
                .sum();
            let peak = audio.samples.iter().map(|s| f64::from(*s).abs()).fold(0.0, f64::max) / scale;
            ((acc / audio.samples.len() as f64).sqrt(), peak)
        };
        Ok(bind_item(
            session,
            ItemSeed {
                kind: EvidenceKind::MeasuredFact,
                comp,
                layer: None,
                timing: None,
                media_ref: Some(audio.media_ref),
                fingerprint: audio.fingerprint,
                time_domain: TimeDomain::CompTime { frame: 0, tick: Tick::ZERO },
                coord_domain: CoordDomain::CompPx,
                source,
                confidence: 1.0,
                payload: EvidencePayload::AudioFacts { channels: audio.channels, sample_rate: audio.sample_rate, samples: audio.samples.len(), rms, peak },
            },
        ))
    }

    /// The optional labeled multi-frame contact sheet (D05-03 优先复用多帧缩略图的已有能力): renders
    /// the given comp frames through the session's renderer and tiles them into one PNG, with the
    /// layout conventions of `crates/automation/src/sheet.rs` (near-square grid, at most
    /// [`sheet::MAX_CELLS`] cells, time labels in the effects' stroke font) implemented in
    /// [`crate::sheet`] — no `crates/automation` dependency. `cell` is the requested cell size;
    /// frames render at most `max(cell)` on the long side and the first frame's rendered size sets
    /// the cells (one comp renders every frame at one size).
    pub fn contact_sheet(
        session: &Session,
        comp: CompId,
        frames: &[i64],
        cell: (u32, u32),
        columns: Option<u32>,
        labels: bool,
        source: &str,
    ) -> Result<EvidenceItem, EvidenceError> {
        if frames.is_empty() {
            return Err(EvidenceError::NoFrames);
        }
        let doc = document_comp(session, comp)?;
        let max_side = cell.0.max(cell.1);
        let mut images: Vec<RgbaImage> = Vec::new();
        let mut times: Vec<f64> = Vec::new();
        let mut first_tick = Tick::ZERO;
        for (i, &frame) in frames.iter().enumerate() {
            let tick = frame_tick(doc, frame)?;
            let (w, h, rgba) = session.render_rgba8(ItemId(comp.get()), tick, max_side).map_err(|e| EvidenceError::Render(e.to_string()))?;
            images.push(RgbaImage::from_raw(w, h, rgba).ok_or_else(|| EvidenceError::Render("the renderer produced an inconsistent buffer".to_string()))?);
            times.push(tick.seconds());
            if i == 0 {
                first_tick = tick;
            }
        }
        let (cw, ch) = images[0].dimensions();
        let layout = Layout::new(images.len(), columns, (cw, ch))?;
        let mut sheet = sheet::Sheet::new(layout, false, labels);
        for (i, img) in images.iter().enumerate() {
            sheet.place(i, img, times[i]);
        }
        let out = sheet.into_image();
        let (w, h) = out.dimensions();
        let png = sheet::encode_png(&out)?;
        Ok(bind_item(
            session,
            ItemSeed {
                kind: EvidenceKind::MeasuredFact,
                comp,
                layer: None,
                timing: None,
                media_ref: None,
                fingerprint: "",
                time_domain: TimeDomain::CompTime { frame: frames[0], tick: first_tick },
                coord_domain: CoordDomain::CompPx,
                source,
                confidence: 1.0,
                payload: EvidencePayload::ContactSheet { width: w, height: h, times, labels, png },
            },
        ))
    }

    /// A raw-media item: the media binding itself (what was observed, unmeasured), sampled from
    /// the current generation. This is the [`EvidenceKind::RawMedia`] counterpart of the measured
    /// facts above: it records the media identity a later measurement or inference is about.
    pub fn raw_media(session: &Session, comp: CompId, media_ref: &str, fingerprint: &str, description: &str, source: &str) -> EvidenceItem {
        bind_item(
            session,
            ItemSeed {
                kind: EvidenceKind::RawMedia,
                comp,
                layer: None,
                timing: None,
                media_ref: Some(media_ref),
                fingerprint,
                time_domain: TimeDomain::CompTime { frame: 0, tick: Tick::ZERO },
                coord_domain: CoordDomain::CompPx,
                source,
                confidence: 1.0,
                payload: EvidencePayload::RawMedia { description: description.to_string() },
            },
        )
    }
}

/// The fields every sampled item shares; [`bind_item`] stamps the session binding (generation,
/// revision) and the content-derived id onto them.
struct ItemSeed<'a> {
    kind: EvidenceKind,
    comp: CompId,
    layer: Option<LayerId>,
    timing: Option<InstanceTiming>,
    media_ref: Option<&'a str>,
    fingerprint: &'a str,
    time_domain: TimeDomain,
    coord_domain: CoordDomain,
    source: &'a str,
    confidence: f64,
    payload: EvidencePayload,
}

fn bind_item(session: &Session, seed: ItemSeed) -> EvidenceItem {
    let mut item = EvidenceItem {
        id: String::new(),
        kind: seed.kind,
        project_epoch: session.project_epoch,
        project_revision: Revision::new(session.revision),
        media_ref: seed.media_ref.map(str::to_string),
        media_fingerprint: seed.fingerprint.to_string(),
        comp_id: seed.comp,
        layer_id: seed.layer,
        instance_path: instance_path_text(&InstancePath::root(seed.comp)),
        instance_timing: seed.timing,
        time_domain: seed.time_domain,
        coord_domain: seed.coord_domain,
        source: seed.source.to_string(),
        confidence: seed.confidence,
        payload: seed.payload,
    };
    item.id = item_id(&item);
    item
}

/// The content-derived id: `ev-` plus the first 16 hex characters of the `sha256` digest of the
/// item's own serialization (with the empty id placeholder, so the id never feeds itself).
/// Serialization of [`EvidenceItem`] is plain data and cannot fail; the fallback keeps the
/// no-panic rule, and a fallback id would be identical for every item — which the id-stability
/// tests would catch immediately.
fn item_id(item: &EvidenceItem) -> String {
    let json = serde_json::to_string(item).unwrap_or_default();
    let digest = content_digest_str(&json);
    let hex = digest.strip_prefix("sha256:").unwrap_or(digest.as_str());
    format!("ev-{}", &hex[..16.min(hex.len())])
}

/// The instance path as text: the root form is `"root"`, nested steps join with `/` as
/// `comp#layer`.
fn instance_path_text(path: &InstancePath) -> String {
    if path.is_root() { "root".to_string() } else { path.0.iter().map(|s| format!("{}#{}", s.comp.get(), s.layer.get())).collect::<Vec<_>>().join("/") }
}

/// The session's composition document, or [`EvidenceError::NoComp`].
fn document_comp(session: &Session, comp: CompId) -> Result<&Comp, EvidenceError> {
    session.project.comp(ItemId(comp.get())).ok_or(EvidenceError::NoComp(comp.get()))
}

/// The exact tick of a comp frame, refused when the frame is outside the duration.
fn frame_tick(doc: &Comp, frame: i64) -> Result<Tick, EvidenceError> {
    let tick = doc.frame_rate.tick_of(frame);
    if tick < Tick::ZERO || tick >= doc.duration {
        return Err(EvidenceError::FrameOutOfRange(frame));
    }
    Ok(tick)
}

/// Rec.709 luma (0..1) of one straight-alpha RGBA8 pixel.
fn pixel_luma(rgba: &[u8], i: usize) -> f64 {
    let r = f64::from(rgba[i]);
    let g = f64::from(rgba[i + 1]);
    let b = f64::from(rgba[i + 2]);
    (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0
}

/// Mean luma over the pixels that carry any alpha (≥ 128) and the opaque fraction (alpha ≥ 250)
/// of the rectangle `[x0, x1) × [y0, y1)` clipped to the buffer.
fn region_stats(rgba: &[u8], w: u32, h: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> (f64, f64) {
    let x1 = x1.min(w);
    let y1 = y1.min(h);
    let mut luma_sum = 0.0;
    let mut lit = 0usize;
    let mut opaque = 0usize;
    let mut total = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y as u64 * u64::from(w) + u64::from(x)) * 4) as usize;
            if i + 3 >= rgba.len() {
                continue;
            }
            total += 1;
            if rgba[i + 3] >= 128 {
                lit += 1;
                luma_sum += pixel_luma(rgba, i);
            }
            if rgba[i + 3] >= 250 {
                opaque += 1;
            }
        }
    }
    let mean = if lit > 0 { luma_sum / lit as f64 } else { 0.0 };
    let coverage = if total > 0 { opaque as f64 / total as f64 } else { 0.0 };
    (mean, coverage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_ids_are_content_derived_and_stable() {
        let session = Session::default();
        let seed = || ItemSeed {
            kind: EvidenceKind::MeasuredFact,
            comp: CompId::new(7),
            layer: None,
            timing: None,
            media_ref: None,
            fingerprint: "",
            time_domain: TimeDomain::CompTime { frame: 3, tick: Tick(123) },
            coord_domain: CoordDomain::CompPx,
            source: "test",
            confidence: 1.0,
            payload: EvidencePayload::RawMedia { description: "d".to_string() },
        };
        let a = bind_item(&session, seed());
        let b = bind_item(&session, seed());
        assert_eq!(a.id, b.id, "the same binding and payload produce the same id");
        assert!(a.id.starts_with("ev-") && a.id.len() == 19);
        let mut changed = seed();
        changed.source = "other";
        let c = bind_item(&session, changed);
        assert_ne!(a.id, c.id, "a different binding produces a different id");
    }

    #[test]
    fn region_stats_measure_luma_and_coverage() {
        // A 2x2 buffer: top-left opaque white, top-right transparent, bottom row opaque black.
        let rgba = vec![255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 0, 255];
        let (mean, coverage) = region_stats(&rgba, 2, 2, 0, 0, 2, 2);
        assert!((coverage - 0.75).abs() < 1e-9, "three of four pixels are opaque: {coverage}");
        // Mean luma over the lit pixels: white 1.0, black 0.0, black 0.0 -> 1/3.
        assert!((mean - 1.0 / 3.0).abs() < 1e-9, "got {mean}");
        let (mean, coverage) = region_stats(&rgba, 2, 2, 1, 0, 2, 1);
        assert_eq!((mean, coverage), (0.0, 0.0), "a fully transparent region measures nothing");
    }

    #[test]
    fn audio_levels_normalize_and_reject_bad_channel_counts() {
        let session = Session::default();
        // Stereo: one full-scale sample and silence.
        let samples = [i16::MAX, 0];
        let audio = AudioSamples { media_ref: "m", fingerprint: "sha256:x", channels: 2, sample_rate: 48_000, samples: &samples };
        let item = EvidenceCollector::audio_facts(&session, CompId::new(1), audio, "test").expect("valid audio");
        match item.payload {
            EvidencePayload::AudioFacts { rms, peak, samples: count, .. } => {
                assert!(peak > 0.99 && peak <= 1.0, "peak near full scale: {peak}");
                assert!(rms > 0.0 && rms < peak, "rms below peak: {rms}");
                assert_eq!(count, 2);
            }
            other => panic!("unexpected payload {other:?}"),
        }
        let bad = AudioSamples { media_ref: "m", fingerprint: "", channels: 2, sample_rate: 48_000, samples: &[1, 2, 3] };
        assert_eq!(
            EvidenceCollector::audio_facts(&session, CompId::new(1), bad, "test"),
            Err(EvidenceError::BadAudio("the sample count does not divide evenly into the channels"))
        );
        let none = AudioSamples { media_ref: "m", fingerprint: "", channels: 0, sample_rate: 48_000, samples: &[] };
        assert!(EvidenceCollector::audio_facts(&session, CompId::new(1), none, "test").is_err());
    }

    #[test]
    fn freshness_reports_the_typed_reason() {
        let session = Session::default();
        let mut fingerprints = BTreeMap::new();
        fingerprints.insert("media".to_string(), "sha256:old".to_string());
        let mut item = bind_item(
            &session,
            ItemSeed {
                kind: EvidenceKind::MeasuredFact,
                comp: CompId::new(1),
                layer: None,
                timing: None,
                media_ref: Some("media"),
                fingerprint: "sha256:old",
                time_domain: TimeDomain::CompTime { frame: 0, tick: Tick::ZERO },
                coord_domain: CoordDomain::CompPx,
                source: "test",
                confidence: 1.0,
                payload: EvidencePayload::RawMedia { description: String::new() },
            },
        );
        assert_eq!(check_freshness(&item, &session, &fingerprints), Ok(()));
        // (a) media swap.
        fingerprints.insert("media".to_string(), "sha256:new".to_string());
        assert_eq!(
            check_freshness(&item, &session, &fingerprints),
            Err(StaleReason::MediaSwapped { media_ref: "media".to_string(), expected: "sha256:old".to_string(), found: "sha256:new".to_string() })
        );
        // media gone.
        fingerprints.clear();
        assert_eq!(check_freshness(&item, &session, &fingerprints), Err(StaleReason::MediaMissing { media_ref: "media".to_string() }));
        // (c) project replaced: the generation moved on.
        item.project_epoch = ProjectEpoch::new(session.project_epoch.get() + 1);
        assert!(matches!(check_freshness(&item, &session, &fingerprints), Err(StaleReason::ProjectReplaced { .. })));
    }
}
