//! Review, pinpointed local rework, human baseline refresh and restart recovery (D05-05, H3).
//!
//! Framework §4 (审片) and the D05-05 acceptance split review into two strictly separated halves:
//!
//! * **Deterministic [`AutomatedCheck`]s** read real rendered pixels, real audio samples and the
//!   real structural `.ecproj` diff. Six checks cover the acceptance list: duration & frame-rate /
//!   timebase match, A01 audio/video sync & marker alignment, out-of-bounds / clipped target
//!   framing, target position & scale accuracy at control frames, authorized-scope compliance
//!   (zero edits outside the allowed comps/layers, matching structural diff), and export
//!   completeness (real rendered output files, decoded frame count & dimensions). The pixel
//!   helpers ([`centroid`], [`coverage`], [`pixel_luma`], [`mean_diff`], [`bounding_box`]) follow
//!   the verification methods of `crates/automation/tests/it/harness.rs` and `kinetic.rs` —
//!   implemented here without depending on `crates/automation`.
//! * **[`SubjectiveNote`]s** carry the creative judgment (pacing, narrative, intent match). A
//!   note is never a check result and a check never carries a note; both live in the
//!   [`ReviewReport`], and an open subjective issue keeps an outcome from auto-passing.
//!
//! Every [`ReviewIssue`] pinpoints its location — composition (shot), frame, object/layer,
//! property, severity, evidence reference and origin ([`IssueOrigin`]: Automated or Subjective) —
//! and an issue at one location keeps one stable id across rework rounds, so a repair is
//! verifiably the repair of *that* issue.
//!
//! [`run_rework_loop`] repairs blocking automated issues **within a [`ReworkBudget`]**, through
//! the *same* typed SDK path as the original edit: [`crate::plan::compile_plans`] (skill lock,
//! task scope, fresh evidence) then [`crate::plan::execute_plans`] (`preview` → `commit_preview`,
//! request dedup, one native transaction each). It never promotes a skill from one success or a
//! self-review (framework §2 经验沉淀), never repairs a subjective issue, and its stopping states
//! are explicit: [`ReviewOutcome::Passed`], [`ReviewOutcome::PendingHumanSignoff`],
//! [`ReviewOutcome::StoppedBudgetExhausted`] (every open issue, the progress and the evidence
//! preserved for human review, zero further mutations) and [`ReviewOutcome::StoppedAmbiguous`]
//! (an unclear or low-confidence judgment stops cleanly and hands off with pending items
//! preserved).
//!
//! A human editing the session out-of-band (the revision advanced under the task) is detected at
//! the loop's start: fresh evidence is re-sampled and the plan baseline is refreshed against the
//! live revision, so the loop proceeds **without overwriting the human's edits** — the snapshot
//! the scope check diffs against is taken after the refresh, and nothing is ever undone or
//! replaced.
//!
//! [`ReviewSessionRecord`] persists everything a restart needs — the task record, the skill
//! lock, the issues, the notes, the rounds, the committed request ids, the outcome, the sign-off,
//! the evidence refs, the spec and the [`HostReviewMatrix`] — as Confinement-checked JSON inside
//! the authorized write roots. [`resume_review`] rebuilds the task **from the record alone, with
//! no chat history**: it verifies the live session's identity and generation, resolves the
//! originally pinned skill content from Git history (never an upgraded working tree), skips every
//! committed request (zero double-edit, zero revision or undo bump), re-runs the final checks
//! and records the human sign-off. The matrix follows `docs/business-requirements.zh-CN.md#b6-review`:
//! only host combinations actually exercised are ever marked [`CellStatus::Passed`]; the rest
//! stay [`CellStatus::Untested`], with manual confirmation, automated detection, automated local
//! rework and restart recovery as separate columns.

use std::path::{Path, PathBuf};
use std::time::Instant;

use effectcraft_contracts::ids::{CompId, LayerId, ProjectEpoch, Revision, SessionId};
use effectcraft_contracts::ops::Target;
use effectcraft_contracts::receipt::EditReceipt;
use effectcraft_engine::Session;
use effectcraft_engine::confine::{Access, Confinement};
use effectcraft_engine::remote::{Op, Step};
use effectcraft_project::ItemId;
use effectcraft_time::{FrameRate, Tick};
use image::ImageEncoder as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::digest::{content_digest, content_digest_str};
use crate::evidence::{AudioSamples, EvidenceBundle, EvidenceCollector, EvidenceItem, EvidencePayload, TimeDomain};
use crate::plan::{CreativeTask, ExecutionPolicy, PlanOperation, PlanRequest, PlanSource, SkillRef, TaskRecord, TaskScope, compile_plans, execute_plans};
use crate::resolve::SkillLockfile;

/// Why a review operation refused. Every variant is a refusal the caller reports; nothing here
/// panics, and a refusal never leaves a half-written state behind (the checks and the loop are
/// read-only up to the single `execute_plans` call, which enforces its own atomicity).
#[derive(Clone, Debug, thiserror::Error)]
pub enum ReviewError {
    /// The composition is not in the session's project.
    #[error("composition {0} is not in the project")]
    CompMissing(u64),
    /// The layer is not in the composition.
    #[error("layer {0} is not in composition {1}")]
    NoLayer(u64, u64),
    /// The property is not on the layer.
    #[error("property {0} is not on layer {1}")]
    NoProperty(u64, u64),
    /// The frame is outside the composition's duration (comp frames are zero-based).
    #[error("frame {0} is outside the composition's duration")]
    FrameOutOfRange(i64),
    /// A frame render failed.
    #[error("frame rendering failed: {0}")]
    Render(String),
    /// The audio samples do not describe the channels they claim.
    #[error("audio samples: {0}")]
    BadAudio(&'static str),
    /// The serialized project could not be read or written.
    #[error("the project does not serialise: {0}")]
    ProjectJson(String),
    /// A pixel buffer and the dimensions given for it disagree.
    #[error("pixel buffer holds {left} bytes, expected {right} (w×h×4)")]
    BufferMismatch { left: usize, right: usize },
    /// Evidence sampling refused.
    #[error("evidence sampling: {0}")]
    Evidence(#[from] crate::evidence::EvidenceError),
    /// Plan compilation refused (skill lock, scope, evidence or budget gates).
    #[error("plan compilation refused: {0}")]
    Plan(#[from] crate::plan::PlanError),
    /// Plan execution refused by the runtime policy (capabilities, dedup, baseline, budgets).
    #[error("plan execution refused: {0}")]
    Execution(#[from] crate::plan::ExecutionError),
    /// A file output path is outside the authorized write roots.
    #[error("write path `{path}` is outside the authorized write roots")]
    WriteOutsideRoots { path: String },
    /// The review record could not be written or read.
    #[error("review record: {0}")]
    Record(String),
    /// The session's project generation went backwards relative to the record: not a refresh
    /// case — the live session cannot be the recorded task's project.
    #[error("the session's project generation regressed: recorded {recorded:?}, live {live:?}")]
    EpochRegression { recorded: ProjectEpoch, live: ProjectEpoch },
    /// The session's project generation differs from the loop baseline: the project was replaced
    /// (not edited), every reference of the earlier generation is invalid, and the loop refuses
    /// instead of editing a project the task never saw.
    #[error("the project was replaced under the task: baseline epoch {expected:?}, live {found:?}")]
    EpochMismatch { expected: ProjectEpoch, found: ProjectEpoch },
    /// A locked skill's pin could not be resolved or verified. The payload is boxed: the
    /// resolver's error carries several conflict payloads, and the record type stays small.
    #[error("skill pin: {0}")]
    Resolve(Box<crate::resolve::ResolveError>),
    /// An image could not be decoded or encoded.
    #[error("image: {0}")]
    Image(String),
}

impl From<crate::resolve::ResolveError> for ReviewError {
    fn from(err: crate::resolve::ResolveError) -> ReviewError {
        ReviewError::Resolve(Box::new(err))
    }
}

// ---------------------------------------------------------------------------
// Pixel analysis helpers (D05-05: the automation QA methods, harness-local)
// ---------------------------------------------------------------------------

/// A rectangle of pixels, **inclusive** of `x1`/`y1` (the last matched pixel, not one past it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundingBox {
    pub x0: u32,
    pub y0: u32,
    /// The last matched column (inclusive).
    pub x1: u32,
    /// The last matched row (inclusive).
    pub y1: u32,
}

impl BoundingBox {
    /// The full-frame box `[0, w) × [0, h)`, expressed inclusively.
    pub fn frame(w: u32, h: u32) -> BoundingBox {
        BoundingBox { x0: 0, y0: 0, x1: w.saturating_sub(1), y1: h.saturating_sub(1) }
    }
    /// The box's width in pixels.
    pub fn width(&self) -> f64 {
        f64::from(self.x1.saturating_sub(self.x0) + 1)
    }
    /// The box's height in pixels.
    pub fn height(&self) -> f64 {
        f64::from(self.y1.saturating_sub(self.y0) + 1)
    }
    /// Whether every pixel of this box is also a pixel of `bounds`.
    pub fn inside(&self, bounds: &BoundingBox) -> bool {
        self.x0 >= bounds.x0 && self.y0 >= bounds.y0 && self.x1 <= bounds.x1 && self.y1 <= bounds.y1
    }
    /// Whether the box reaches a frame edge (a rendered target touching an edge is clipped by
    /// it: what the frame cannot show, the review cannot see).
    pub fn touches_frame_edge(&self, w: u32, h: u32) -> bool {
        self.x0 == 0 || self.y0 == 0 || self.x1 + 1 >= w || self.y1 + 1 >= h
    }
}

/// How a target's pixels are recognized in a rendered frame: an RGB key with a per-channel
/// tolerance (anti-aliased edges blend toward what is behind them, so an exact match would
/// erode the box) and a minimum alpha (a pixel below it is not "the target" — it is too
/// transparent to measure).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorKey {
    /// The key colour, as the renderer writes it (the fixture solids render at their stored
    /// sRGB values, e.g. halo A at `(255, 194, 77)`).
    pub rgb: [u8; 3],
    /// Per-channel tolerance of the nearest-colour match.
    pub tolerance: u8,
    /// Minimum alpha of a matched pixel.
    pub min_alpha: u8,
}

impl ColorKey {
    /// A key with the default minimum alpha (128: a pixel under half opaque).
    pub fn new(rgb: [u8; 3], tolerance: u8) -> ColorKey {
        ColorKey { rgb, tolerance, min_alpha: 128 }
    }
    /// Whether one straight-alpha RGBA8 pixel is the target's.
    pub fn matches(&self, r: u8, g: u8, b: u8, a: u8) -> bool {
        if a < self.min_alpha {
            return false;
        }
        let dist = |x: u8, y: u8| u16::from(x).abs_diff(u16::from(y));
        dist(r, self.rgb[0]) <= u16::from(self.tolerance)
            && dist(g, self.rgb[1]) <= u16::from(self.tolerance)
            && dist(b, self.rgb[2]) <= u16::from(self.tolerance)
    }
    /// The pixel predicate the helpers take, for this key.
    pub fn matcher(&self) -> impl Fn(u8, u8, u8, u8) -> bool + '_ {
        |r, g, b, a| self.matches(r, g, b, a)
    }
}

/// Rec.709 luma (0..1) of one straight-alpha RGBA8 pixel at byte offset `i`.
pub fn pixel_luma(rgba: &[u8], i: usize) -> f64 {
    let r = f64::from(rgba[i]);
    let g = f64::from(rgba[i + 1]);
    let b = f64::from(rgba[i + 2]);
    (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0
}

/// Centroid (x, y) of the pixels matching `f`, or `None` when nothing matches (the automation
/// QA helper's convention: no target, no centroid — never a guessed zero).
pub fn centroid(rgba: &[u8], w: u32, h: u32, f: impl Fn(u8, u8, u8, u8) -> bool) -> Option<(f64, f64)> {
    let (mut sx, mut sy, mut n) = (0.0f64, 0.0f64, 0.0f64);
    let total = (u64::from(w) * u64::from(h)).min(rgba.len() as u64 / 4);
    for i in 0..total as usize {
        let px = &rgba[i * 4..i * 4 + 4];
        if f(px[0], px[1], px[2], px[3]) {
            sx += (i as u32 % w) as f64;
            sy += (i as u32 / w) as f64;
            n += 1.0;
        }
    }
    (n > 0.0).then(|| (sx / n, sy / n))
}

/// Fraction of the frame's pixels matching `f` (0..1) — the opaque coverage of a target when
/// `f` is its colour key.
pub fn coverage(rgba: &[u8], w: u32, h: u32, f: impl Fn(u8, u8, u8, u8) -> bool) -> f64 {
    let total = (u64::from(w) * u64::from(h)).max(1);
    let mut n = 0u64;
    let seen = total.min(rgba.len() as u64 / 4);
    for i in 0..seen as usize {
        let px = &rgba[i * 4..i * 4 + 4];
        if f(px[0], px[1], px[2], px[3]) {
            n += 1;
        }
    }
    n as f64 / total as f64
}

/// The inclusive bounding box of the pixels matching `f`, or `None` when nothing matches.
pub fn bounding_box(rgba: &[u8], w: u32, h: u32, f: impl Fn(u8, u8, u8, u8) -> bool) -> Option<BoundingBox> {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0u32, 0u32);
    let mut found = false;
    let total = (u64::from(w) * u64::from(h)).min(rgba.len() as u64 / 4);
    for i in 0..total as usize {
        let px = &rgba[i * 4..i * 4 + 4];
        if f(px[0], px[1], px[2], px[3]) {
            found = true;
            let (x, y) = (i as u32 % w, i as u32 / w);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    found.then_some(BoundingBox { x0, y0, x1, y1 })
}

/// Mean Rec.709 luma (0..1) of the pixels matching `f`, or `None` when nothing matches.
pub fn mean_luma_of(rgba: &[u8], w: u32, h: u32, f: impl Fn(u8, u8, u8, u8) -> bool) -> Option<f64> {
    let (mut sum, mut n) = (0.0f64, 0u64);
    let total = (u64::from(w) * u64::from(h)).min(rgba.len() as u64 / 4);
    for i in 0..total as usize {
        let px = &rgba[i * 4..i * 4 + 4];
        if f(px[0], px[1], px[2], px[3]) {
            sum += pixel_luma(rgba, i * 4);
            n += 1;
        }
    }
    (n > 0).then(|| sum / n as f64)
}

/// Mean absolute per-channel difference (0..255) of two same-size RGBA8 buffers — the automation
/// QA helper's frame-to-frame change measure. Differently sized buffers refuse instead of
/// comparing garbage.
pub fn mean_diff(a: &[u8], b: &[u8]) -> Result<f64, ReviewError> {
    if a.len() != b.len() {
        return Err(ReviewError::BufferMismatch { left: a.len(), right: b.len() });
    }
    if a.is_empty() {
        return Ok(0.0);
    }
    let sum: u64 = a.iter().zip(b).map(|(x, y)| u64::from(x.abs_diff(*y))).sum();
    Ok(sum as f64 / a.len() as f64)
}

/// The three-way judgment one measured deviation earns (framework §4: 无法确认结果时保留问题
/// 交给用户判断 — an unclear measurement never passes and never silently fails).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    /// The deviation is within tolerance: the measurement confirms the expectation.
    WithinTolerance,
    /// The deviation is between the tolerance and `tolerance × ambiguity_factor`: the judgment
    /// is not confident enough to pass or to fail — it is handed to a human.
    Ambiguous,
    /// The deviation clearly exceeds the ambiguity band: the expectation is refuted.
    OutsideTolerance,
}

/// Judge one absolute deviation: `≤ tolerance` passes; `≤ tolerance × max(factor, 1)` is
/// ambiguous; anything beyond is refuted. A factor below 1 collapses the band (tolerance only),
/// never inverts it.
pub fn judge(deviation: f64, tolerance: f64, ambiguity_factor: f64) -> Verdict {
    if deviation <= tolerance {
        Verdict::WithinTolerance
    } else if deviation <= tolerance * ambiguity_factor.max(1.0) {
        Verdict::Ambiguous
    } else {
        Verdict::OutsideTolerance
    }
}
// ---------------------------------------------------------------------------
// Review issues, subjective notes and automated checks
// ---------------------------------------------------------------------------

/// Where a review issue comes from (framework §4: deterministic checks vs creative judgment).
/// A check never files a Subjective issue and a human never files an Automated one; the rework
/// loop only ever repairs Automated issues, and only with a repair request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueOrigin {
    /// Filed by a deterministic [`AutomatedCheck`] from measured evidence.
    #[default]
    Automated,
    /// Filed by a person or an external agent's judgment (never by a check).
    Subjective,
}

/// How much an issue blocks acceptance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Recorded for the report; blocks nothing.
    Info,
    /// Should be looked at; does not block an automated pass on its own.
    Warning,
    /// Blocks acceptance until fixed, repaired or explicitly handed to a human.
    #[default]
    Blocking,
}

/// An issue's lifecycle through the review and the rework loop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueStatus {
    /// Open: present in the latest review, not yet resolved.
    #[default]
    Open,
    /// Fixed: a later review no longer finds this location.
    Fixed,
    /// Handed to a human: the loop stopped (budget or ambiguity) with this issue open; it is
    /// preserved with its evidence for human review.
    HandedToHuman,
}

/// One pinpointed review problem (D05-05: 把问题定位到镜头、帧、对象和属性). The `id` is derived
/// from the *location* — check origin, composition, frame, layer and property — so the same
/// defect found again after a rework round is the same issue, never a duplicate; the description
/// and measurements may update, the identity does not.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewIssue {
    /// The stable, location-derived id (`iss-<sha256 prefix 12>`).
    pub id: String,
    /// Automated (a check measured it) or Subjective (a person/agent judged it).
    pub origin: IssueOrigin,
    /// How much it blocks acceptance.
    pub severity: Severity,
    /// Its lifecycle state.
    pub status: IssueStatus,
    /// The composition (shot) the issue is in.
    pub comp: CompId,
    /// The frame it was measured at, or `-1` for a comp-level issue that is not frame-specific.
    pub frame: i64,
    /// The layer (object) it pinpoints, when it is about one layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<LayerId>,
    /// The object's readable name/id, for the human reviewer.
    pub object: String,
    /// The property the issue is about (`transform/scale`, `framing`, `audio/sync`, …; empty
    /// for comp-level issues).
    pub property: String,
    /// What was measured and why it is an issue (the latest measurement, in words).
    pub description: String,
    /// The evidence item id this issue is traceable to (a bundle item, or the export files).
    pub evidence_ref: String,
}

impl ReviewIssue {
    /// File one automated issue: the id is derived from its location, the status starts Open.
    pub fn automated(
        comp: CompId,
        frame: i64,
        layer: Option<LayerId>,
        object: String,
        property: String,
        description: String,
        evidence_ref: String,
    ) -> ReviewIssue {
        let mut issue = ReviewIssue {
            id: String::new(),
            origin: IssueOrigin::Automated,
            severity: Severity::Blocking,
            status: IssueStatus::Open,
            comp,
            frame,
            layer,
            object,
            property,
            description,
            evidence_ref,
        };
        issue.id = location_id(issue.origin, comp, frame, layer.as_ref(), &issue.property);
        issue
    }

    /// File one subjective issue (a person's or agent's judgment): the id is derived from its
    /// location and author text like an automated one, but the origin says Subjective and no
    /// check ever produces it.
    pub fn subjective(
        comp: CompId,
        frame: i64,
        layer: Option<LayerId>,
        object: String,
        property: String,
        description: String,
        severity: Severity,
    ) -> ReviewIssue {
        let mut issue = ReviewIssue {
            id: String::new(),
            origin: IssueOrigin::Subjective,
            severity,
            status: IssueStatus::Open,
            comp,
            frame,
            layer,
            object,
            property,
            description,
            evidence_ref: String::new(),
        };
        issue.id = location_id(issue.origin, comp, frame, layer.as_ref(), &issue.property);
        issue
    }

    /// Whether this issue blocks acceptance while it is open.
    pub fn is_open_blocking(&self) -> bool {
        self.status == IssueStatus::Open && self.severity == Severity::Blocking
    }
}

/// The stable id of one issue location: `iss-` plus the first 12 hex characters of the digest
/// of the location tuple (origin, comp, frame, layer, property). Two findings at one location
/// are one issue; findings at different locations never collide.
fn location_id(origin: IssueOrigin, comp: CompId, frame: i64, layer: Option<&LayerId>, property: &str) -> String {
    let tuple = json!({
        "origin": origin,
        "comp": comp.get(),
        "frame": frame,
        "layer": layer.map(|l| l.get()),
        "property": property,
    });
    let digest = content_digest_str(&tuple.to_string());
    let hex = digest.strip_prefix("sha256:").unwrap_or(digest.as_str());
    format!("iss-{}", &hex[..12.min(hex.len())])
}

/// What a subjective note is about (framework §4: 节奏、叙事、画面与意图匹配).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectiveTopic {
    /// The pacing of the piece.
    Pacing,
    /// The narrative.
    Narrative,
    /// Whether the picture matches the creative intent.
    IntentMatch,
    /// Anything else a person judged.
    #[default]
    Other,
}

/// One creative-judgment note (审片意见). Notes are **never** check results: they carry no pass,
/// no measurement and no automation — the author says who judged, and an open note (or a
/// subjective blocking issue filed from it) keeps an outcome from auto-passing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubjectiveNote {
    /// The stable id, derived from the note's content.
    pub id: String,
    /// What the note is about.
    pub topic: SubjectiveTopic,
    /// The composition (shot) it is about.
    pub comp: CompId,
    /// The frame it is about, when frame-specific.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<i64>,
    /// The judgment, verbatim.
    pub note: String,
    /// Who made the judgment (a person's name or an agent's identity) — never "automated".
    pub author: String,
}

impl SubjectiveNote {
    /// One note; the id is derived from its content (topic, comp, frame, text, author).
    pub fn new(topic: SubjectiveTopic, comp: CompId, frame: Option<i64>, note: String, author: String) -> SubjectiveNote {
        let tuple = json!({ "topic": topic, "comp": comp.get(), "frame": frame, "note": note, "author": author });
        let digest = content_digest_str(&tuple.to_string());
        let hex = digest.strip_prefix("sha256:").unwrap_or(digest.as_str());
        SubjectiveNote { id: format!("note-{}", &hex[..12.min(hex.len())]), topic, comp, frame, note, author }
    }
}

/// The six deterministic checks of the D05-05 acceptance list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckId {
    /// Duration & frame-rate/timebase match (1).
    DurationTimebase,
    /// A01 audio/video sync & marker alignment (2).
    AudioVideoSync,
    /// Out-of-bounds / clipped target framing (3).
    FramingBounds,
    /// Target position/scale accuracy at control frames (4).
    TargetAccuracy,
    /// Authorized scope compliance (5).
    ScopeCompliance,
    /// Export completeness (6).
    ExportCompleteness,
}

impl CheckId {
    /// All six check ids, in the acceptance list's order (the report's fixed order).
    pub const ALL: [CheckId; 6] = [
        CheckId::DurationTimebase,
        CheckId::AudioVideoSync,
        CheckId::FramingBounds,
        CheckId::TargetAccuracy,
        CheckId::ScopeCompliance,
        CheckId::ExportCompleteness,
    ];
    /// The short display name.
    pub fn label(self) -> &'static str {
        match self {
            CheckId::DurationTimebase => "duration & timebase",
            CheckId::AudioVideoSync => "audio/video sync & markers",
            CheckId::FramingBounds => "framing bounds",
            CheckId::TargetAccuracy => "target position/scale accuracy",
            CheckId::ScopeCompliance => "authorized scope compliance",
            CheckId::ExportCompleteness => "export completeness",
        }
    }
}

/// One deterministic check's outcome. `NotRun` is honest reporting, never a pass: a check whose
/// inputs were not provided says so, and an outcome that relies on it cannot auto-pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    /// Every expectation this check measures held.
    Passed,
    /// At least one expectation was refuted; see the issues.
    Failed,
    /// A judgment was not confident enough to pass or fail (the ambiguity band); it is handed
    /// to a human.
    Inconclusive,
    /// The inputs to run this check were not provided; `detail` says which.
    NotRun,
}

/// One measured fact of a check: a name and a plain JSON value (the measurement, never a
/// judgment — the judgment is the check's status and issues).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    pub name: String,
    pub value: Value,
}

impl Measurement {
    /// One measurement.
    pub fn new(name: impl Into<String>, value: Value) -> Measurement {
        Measurement { name: name.into(), value }
    }
}

/// One deterministic check result (framework §4: 客观验证). Strictly separate from
/// [`SubjectiveNote`]: a check carries measurements and issues it measured, never a creative
/// judgment, and its status is derived only from measured deviations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutomatedCheck {
    /// Which of the six checks this is.
    pub id: CheckId,
    /// The outcome.
    pub status: CheckStatus,
    /// What was measured and judged, in one readable sentence.
    pub detail: String,
    /// The measurements (plain data; the numbers a human re-checks).
    pub measurements: Vec<Measurement>,
    /// The pinpointed issues this check filed (all [`IssueOrigin::Automated`]).
    pub issues: Vec<ReviewIssue>,
    /// The evidence item ids this check's judgments trace to.
    pub evidence_refs: Vec<String>,
}

impl AutomatedCheck {
    /// A check result: the status follows from the issues and the verdicts the caller measured.
    pub fn new(
        id: CheckId,
        status: CheckStatus,
        detail: impl Into<String>,
        measurements: Vec<Measurement>,
        issues: Vec<ReviewIssue>,
        evidence_refs: Vec<String>,
    ) -> AutomatedCheck {
        AutomatedCheck { id, status, detail: detail.into(), measurements, issues, evidence_refs }
    }
}

/// One review pass's full result: the six check outcomes, the subjective notes carried through,
/// every issue (automated + subjective, with statuses) and the session state it was made at.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewReport {
    /// The session revision the report was made at.
    pub revision: u64,
    /// The project generation.
    pub epoch: ProjectEpoch,
    /// The six checks, in [`CheckId::ALL`] order.
    pub checks: Vec<AutomatedCheck>,
    /// The subjective notes carried into this review (never check results).
    pub notes: Vec<SubjectiveNote>,
    /// Every issue: the checks' findings plus the subjective issues filed by the host, with
    /// their current statuses.
    pub issues: Vec<ReviewIssue>,
    /// Every evidence item id the bundle held when the review ran.
    pub evidence_refs: Vec<String>,
}

impl ReviewReport {
    /// The open blocking issues, ordered by id (deterministic).
    pub fn open_blocking(&self) -> Vec<&ReviewIssue> {
        let mut open: Vec<&ReviewIssue> = self.issues.iter().filter(|i| i.is_open_blocking()).collect();
        open.sort_by(|a, b| a.id.cmp(&b.id));
        open
    }
    /// Whether any check is [`CheckStatus::Inconclusive`] — an unclear judgment that must be
    /// handed to a human rather than acted on.
    pub fn has_inconclusive(&self) -> bool {
        self.checks.iter().any(|c| c.status == CheckStatus::Inconclusive)
    }
    /// Whether any check is [`CheckStatus::NotRun`] — an honest gap a human must confirm or
    /// fill with inputs before an automated pass.
    pub fn has_not_run(&self) -> bool {
        self.checks.iter().any(|c| c.status == CheckStatus::NotRun)
    }
    /// Whether every check passed. Only a fully run, fully passed report can support an
    /// automated [`ReviewOutcome::Passed`].
    pub fn all_passed(&self) -> bool {
        self.checks.iter().all(|c| c.status == CheckStatus::Passed)
    }
    /// The check with this id.
    pub fn check(&self, id: CheckId) -> Option<&AutomatedCheck> {
        self.checks.iter().find(|c| c.id == id)
    }
}

// ---------------------------------------------------------------------------
// The review specification: what the deliverable promises, measured against
// ---------------------------------------------------------------------------

/// What the composition's duration and timebase must be (check 1's expectation).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimingExpectation {
    /// The comp must hold exactly this many frames.
    pub frames: i64,
    /// The comp's frame rate, as an exact rational.
    pub frame_rate: FrameRate,
}

/// One audio marker the A01 contract places at a (frame, channel) (check 2's expectation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkerExpectation {
    /// The comp frame the marker starts on.
    pub frame: i64,
    /// The channel (0-based, interleaved order) the marker sounds on.
    pub channel: u8,
}

/// The audio/video sync expectation: the media's identity and geometry, the markers it must
/// carry, the amplitude a sample must reach to count as a marker, and how far the audio and
/// video durations may drift (in frames).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioSyncExpectation {
    /// The media reference (a footage item id or a path).
    pub media_ref: String,
    /// `sha256:<hex>` of the media the expectation was written against: input carrying any
    /// other fingerprint is a swapped media, and the check refuses it as stale.
    pub fingerprint: String,
    pub channels: u16,
    pub sample_rate: u32,
    /// The markers the media must carry, each on a frame boundary of its channel.
    pub markers: Vec<MarkerExpectation>,
    /// `|sample| >= threshold` counts as a marker sample.
    pub marker_threshold: i32,
    /// Audio and video durations may differ by at most this many frames.
    pub sync_tolerance_frames: i64,
}

/// The real audio samples a sync check measures: interleaved 16-bit samples with the media
/// identity they came from (the A01 fixture's PCM via `effectcraft_host::fixtures`, or a
/// decoded media track).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioInput {
    pub media_ref: String,
    pub fingerprint: String,
    pub channels: u16,
    pub sample_rate: u32,
    pub samples: Vec<i16>,
}

/// One marker run detected in real samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedMarker {
    /// The frame the run starts on (`start / samples_per_frame`, rounded).
    pub frame: i64,
    /// The channel (0-based) the run sounds on.
    pub channel: u8,
    /// The run's first per-channel sample index.
    pub start: u32,
    /// The run's length in per-channel samples.
    pub samples: u32,
    /// Whether the run starts on a frame boundary (within 0.01 of a frame).
    pub on_frame_boundary: bool,
}

/// The geometry model a target's pixels are judged against (check 3/4's expectation).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "anchor")]
pub enum TargetAnchor {
    /// A solid whose centre sits at its position: the matched box's centre-x tracks `position.x`,
    /// its top edge tracks `position.y − scaled_height/2`, and its width tracks
    /// `base_width × scale_x/100` (the bottom edge may be occluded by other layers and is
    /// therefore never judged).
    CenteredSolid {
        /// The solid's unscaled width in pixels.
        base_width: u32,
        /// The solid's unscaled height in pixels.
        base_height: u32,
    },
    /// Point text: the glyph box's centroid tracks `position + centroid_offset` (the offset is
    /// the renderer's baseline anchor for the text setup, measured once from the fixture and
    /// re-verified at every control frame).
    Text {
        /// The constant (x, y) offset between the measured glyph centroid and the layer position.
        centroid_offset: [f64; 2],
    },
}

/// What the target object must look like at the control frames (checks 3 and 4's expectation).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TargetExpectation {
    /// The layer (object) under review.
    pub layer: LayerId,
    /// The position property's uid (the expectation's source of truth).
    pub position_uid: u64,
    /// The scale property's uid, when scale is judged; `None` reviews position only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale_uid: Option<u64>,
    /// The geometry model.
    pub anchor: TargetAnchor,
    /// How the target's pixels are recognized.
    pub color: ColorKey,
    /// The control frames: where position/scale accuracy and framing are measured.
    pub frames: Vec<i64>,
    /// The region the target must stay inside (check 3); `None` = the full frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<BoundingBox>,
    /// The scale band (percent, XY) the task allows at every control frame; `None` = no band.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_scale_percent: Option<(f64, f64)>,
    /// The band the target's mean luma must stay inside (0..1); `None` = not judged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub luma_band: Option<(f64, f64)>,
    /// A frame pair `(a, b)` where the target's coverage must strictly grow (a fade-in the
    /// task promises); `None` = not judged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage_growth: Option<(i64, i64)>,
    /// Position tolerance in pixels (the verdict band's base).
    pub position_tolerance_px: f64,
    /// Rendered-width tolerance in pixels.
    pub scale_tolerance_px: f64,
    /// Frame-to-frame motion tolerance: the centroid delta must track the position delta within
    /// this many pixels.
    pub motion_tolerance_px: f64,
    /// The ambiguity factor: a deviation within `tolerance × factor` is not confident enough to
    /// pass or fail and is handed to a human (framework §4: 无法确认结果时保留问题).
    pub ambiguity_factor: f64,
}

/// The full review specification: one composition, its promised timing, its audio expectation
/// and its target. Plain serializable data — a record stores it, and a restart re-runs the
/// checks from it alone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewSpec {
    /// The composition (shot) under review.
    pub comp: CompId,
    /// The promised duration & timebase (check 1).
    pub timing: TimingExpectation,
    /// The audio/video sync expectation (check 2); `None` skips the check as `NotRun`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioSyncExpectation>,
    /// The target expectation (checks 3 and 4).
    pub target: TargetExpectation,
}

/// What an exported frame set must look like (check 6's expectation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportExpectation {
    /// The number of frame files the export must hold.
    pub frames: usize,
    /// Every decoded frame's width.
    pub width: u32,
    /// Every decoded frame's height.
    pub height: u32,
}

/// Everything one review pass runs against: the spec, the optional audio samples, the scope
/// snapshot the structural diff is taken against, the optional exported frame set, and the
/// subjective material carried through (notes and host-filed subjective issues).
#[derive(Clone, Copy)]
pub struct ReviewRun<'a> {
    /// The specification.
    pub spec: &'a ReviewSpec,
    /// The real audio samples for the sync check; `None` leaves the check `NotRun`.
    pub audio: Option<&'a AudioInput>,
    /// The serialized project the scope check diffs against; `None` leaves it `NotRun`. The
    /// rework loop takes the snapshot after any human-edit refresh, so human edits are never
    /// attributed to the harness.
    pub scope_before: Option<&'a Value>,
    /// The task scope the compliance check verifies edits against; `None` leaves it `NotRun`.
    pub allowed: Option<&'a TaskScope>,
    /// The exported frame set: (directory, expectation); `None` leaves the check `NotRun`.
    pub export: Option<(&'a Path, &'a ExportExpectation)>,
    /// The subjective notes carried into the report (never check results).
    pub notes: &'a [SubjectiveNote],
    /// Subjective issues filed by the host (origin Subjective); carried into the report with
    /// their statuses. The loop never repairs them.
    pub subjective_issues: &'a [ReviewIssue],
}

/// The session's composition document, or [`ReviewError::CompMissing`].
fn comp_doc(session: &Session, comp: CompId) -> Result<&effectcraft_project::Comp, ReviewError> {
    session.project.comp(ItemId(comp.get())).ok_or(ReviewError::CompMissing(comp.get()))
}

/// The session's serialized project as a JSON value.
fn project_value(session: &Session) -> Result<Value, ReviewError> {
    let text = session.project.to_file_json().map_err(|e| ReviewError::ProjectJson(e.to_string()))?;
    serde_json::from_str(&text).map_err(|e| ReviewError::ProjectJson(e.to_string()))
}

/// The readable object name of a layer (its document name plus id), for issue pinpointing.
fn layer_object(session: &Session, comp: CompId, layer: LayerId) -> String {
    let name = comp_doc(session, comp).ok().and_then(|doc| doc.layer(effectcraft_project::LayerId(layer.get())).map(|l| l.name.clone())).unwrap_or_default();
    if name.is_empty() { format!("layer {}", layer.get()) } else { format!("{name} (layer {})", layer.get()) }
}

/// Render one comp frame at full size with a transparent background (the real alpha, so the
/// colour key's minimum alpha means something), refusing frames outside the duration.
fn render_frame(session: &Session, comp: CompId, frame: i64) -> Result<(u32, u32, Vec<u8>, Tick), ReviewError> {
    let doc = comp_doc(session, comp)?;
    let tick = doc.frame_rate.tick_of(frame);
    if tick < Tick::ZERO || tick >= doc.duration {
        return Err(ReviewError::FrameOutOfRange(frame));
    }
    let (w, h, rgba) = session.render_rgba8_alpha(ItemId(comp.get()), tick, 0, true).map_err(|e| ReviewError::Render(e.to_string()))?;
    Ok((w, h, rgba, tick))
}

/// Sample the evidence a review pass runs against: frame statistics at every judged frame, the
/// target's position and scale trajectories (keys plus modifiers — the renderer's own
/// evaluation), and the audio facts when samples are given. Read-only, like every evidence
/// sample: the revision, the undo history and the journal stay untouched.
pub fn sample_evidence(session: &Session, spec: &ReviewSpec, audio: Option<&AudioInput>) -> Result<EvidenceBundle, ReviewError> {
    let comp = spec.comp;
    let target = &spec.target;
    let mut frames: Vec<i64> = Vec::new();
    for frame in &target.frames {
        if !frames.contains(frame) {
            frames.push(*frame);
        }
    }
    if let Some((a, b)) = target.coverage_growth {
        for frame in [a, b] {
            if !frames.contains(&frame) {
                frames.push(frame);
            }
        }
    }
    let mut items: Vec<EvidenceItem> = Vec::new();
    for frame in &frames {
        items.push(EvidenceCollector::frame_stats(session, comp, *frame, &[], &format!("render:frame@{frame}"))?);
    }
    items.push(EvidenceCollector::motion_trajectory(session, comp, target.layer, target.position_uid, &target.frames, "project:props.motion")?);
    if let Some(uid) = target.scale_uid {
        items.push(EvidenceCollector::motion_trajectory(session, comp, target.layer, uid, &target.frames, "project:props.motion")?);
    }
    if let Some(input) = audio {
        let samples = AudioSamples {
            media_ref: &input.media_ref,
            fingerprint: &input.fingerprint,
            channels: input.channels,
            sample_rate: input.sample_rate,
            samples: &input.samples,
        };
        items.push(EvidenceCollector::audio_facts(session, comp, samples, "review:audio-sync")?);
    }
    Ok(EvidenceBundle::new(items))
}

/// One review pass: sample the evidence, run the six deterministic checks against the live
/// session and the provided inputs, and carry the subjective material through. Read-only —
/// sampling and checks never edit the project, write undo history or dispatch a command.
pub fn run_review(session: &Session, run: &ReviewRun) -> Result<ReviewReport, ReviewError> {
    let bundle = sample_evidence(session, run.spec, run.audio)?;
    let evidence_refs: Vec<String> = bundle.items.iter().map(|item| item.id.clone()).collect();
    let after = project_value(session)?;

    let mut checks: Vec<AutomatedCheck> = Vec::with_capacity(6);
    checks.push(check_duration_timebase(session, run.spec, &bundle)?);
    checks.push(check_audio_video_sync(session, run.spec, run.audio, &bundle)?);
    checks.push(check_framing_bounds(session, run.spec, &bundle)?);
    checks.push(check_target_accuracy(session, run.spec, &bundle)?);
    checks.push(check_scope_compliance(run.scope_before, &after, run.allowed));
    match run.export {
        Some((dir, expected)) => checks.push(check_export_completeness(dir, expected, run.spec.comp)?),
        None => checks.push(AutomatedCheck::new(
            CheckId::ExportCompleteness,
            CheckStatus::NotRun,
            "no exported frame set was provided to verify",
            vec![],
            vec![],
            vec![],
        )),
    }

    let mut issues: Vec<ReviewIssue> = checks.iter().flat_map(|c| c.issues.iter().cloned()).collect();
    issues.extend(run.subjective_issues.iter().cloned());
    Ok(ReviewReport { revision: session.revision, epoch: session.project_epoch, checks, notes: run.notes.to_vec(), issues, evidence_refs })
}

// ---------------------------------------------------------------------------
// The six deterministic checks (framework §4: 客观验证)
// ---------------------------------------------------------------------------

use effectcraft_keyframe::Value as KeyValue;

/// One measured marker run in real audio samples (see [`detect_markers`]).
///
/// Find the marker runs in interleaved 16-bit samples: a run is a maximal stretch of consecutive
/// per-channel samples whose absolute value reaches `threshold`. Each run reports the frame it
/// starts on (`start / samples_per_frame`, rounded — a marker that does not start on a frame
/// boundary says so in `on_frame_boundary`), its channel and its length.
pub fn detect_markers(samples: &[i16], channels: u16, sample_rate: u32, frame_rate: FrameRate, threshold: i32) -> Vec<DetectedMarker> {
    if channels == 0 || frame_rate.num <= 0 {
        return Vec::new();
    }
    let per_channel = samples.len() / usize::from(channels);
    let samples_per_frame = f64::from(sample_rate) * (frame_rate.den as f64) / (frame_rate.num as f64);
    let mut found: Vec<DetectedMarker> = Vec::new();
    for ch in 0..usize::from(channels) {
        let mut i = 0usize;
        while i < per_channel {
            let at = |k: usize| i16::abs(samples[k * usize::from(channels) + ch]) as i32;
            if at(i) >= threshold {
                let start = i;
                while i < per_channel && at(i) >= threshold {
                    i += 1;
                }
                let exact = (start as f64) / samples_per_frame;
                let frame = exact.round() as i64;
                found.push(DetectedMarker {
                    frame,
                    channel: ch as u8,
                    start: start as u32,
                    samples: (i - start) as u32,
                    on_frame_boundary: (exact - (frame as f64)).abs() < 0.01,
                });
            } else {
                i += 1;
            }
        }
    }
    found.sort_by(|a, b| a.frame.cmp(&b.frame).then_with(|| a.channel.cmp(&b.channel)).then_with(|| a.start.cmp(&b.start)));
    found
}

/// Check 1 — duration & frame-rate/timebase match: the comp's real duration, frame count and
/// frame rate against what the deliverable promises.
pub fn check_duration_timebase(session: &Session, spec: &ReviewSpec, bundle: &EvidenceBundle) -> Result<AutomatedCheck, ReviewError> {
    let doc = comp_doc(session, spec.comp)?;
    let fps = doc.frame_rate;
    let frame_duration = fps.frame_duration();
    let whole = frame_duration.0 > 0;
    let frames = if whole { doc.duration.0 / frame_duration.0 } else { 0 };
    let remainder = if whole { doc.duration.0 % frame_duration.0 } else { doc.duration.0 };
    let seconds = doc.duration.seconds();
    let expected = spec.timing;
    let mut issues: Vec<ReviewIssue> = Vec::new();
    let mut ok = whole;
    let object = format!("comp {}", spec.comp.get());
    let mut issue = |property: &str, description: String| {
        issues.push(ReviewIssue::automated(spec.comp, -1, None, object.clone(), property.to_string(), description, String::new()));
    };
    if !whole {
        issue("composition/timebase", "the frame duration is not positive: the timebase cannot account the duration".to_string());
    }
    if frames != expected.frames {
        ok = false;
        issue("composition/duration", format!("the comp holds {frames} frames, the deliverable promises {}", expected.frames));
    }
    if whole && remainder != 0 {
        ok = false;
        issue("composition/timebase", format!("the duration is not a whole multiple of the frame duration ({remainder} ticks remain)"));
    }
    if fps != expected.frame_rate {
        ok = false;
        issue(
            "composition/frame_rate",
            format!("the comp runs at {}/{} fps, the deliverable promises {}/{}", fps.num, fps.den, expected.frame_rate.num, expected.frame_rate.den),
        );
    }
    let evidence_refs: Vec<String> = bundle
        .items
        .iter()
        .filter(|item| {
            item.comp_id == spec.comp && item.layer_id == Some(spec.target.layer) && matches!(item.payload, EvidencePayload::MotionTrajectory { .. })
        })
        .map(|item| item.id.clone())
        .collect();
    let measurements = vec![
        Measurement::new("duration_ticks", json!(doc.duration.0)),
        Measurement::new("duration_seconds", json!(seconds)),
        Measurement::new("frame_count", json!(frames)),
        Measurement::new("remainder_ticks", json!(remainder)),
        Measurement::new("frame_rate", json!({ "num": fps.num, "den": fps.den })),
        Measurement::new("expected", json!({ "frames": expected.frames, "frame_rate": { "num": expected.frame_rate.num, "den": expected.frame_rate.den } })),
    ];
    let detail = if ok {
        format!("{} frames at {}/{} fps = {seconds}s, exactly as promised", expected.frames, expected.frame_rate.num, expected.frame_rate.den)
    } else {
        format!("the comp's timing does not match the promise ({} issue(s))", issues.len())
    };
    Ok(AutomatedCheck::new(CheckId::DurationTimebase, if ok { CheckStatus::Passed } else { CheckStatus::Failed }, detail, measurements, issues, evidence_refs))
}

/// Check 2 — A01 audio/video sync & marker alignment: the real PCM's duration against the video
/// duration, and its marker runs against the markers the contract places. The media identity is
/// checked first: samples of any other fingerprint are a swapped media, and the check refuses
/// them as stale instead of measuring the wrong track.
pub fn check_audio_video_sync(
    session: &Session,
    spec: &ReviewSpec,
    audio: Option<&AudioInput>,
    bundle: &EvidenceBundle,
) -> Result<AutomatedCheck, ReviewError> {
    let Some(expectation) = &spec.audio else {
        return Ok(AutomatedCheck::new(CheckId::AudioVideoSync, CheckStatus::NotRun, "the spec carries no audio expectation", vec![], vec![], vec![]));
    };
    let Some(input) = audio else {
        return Ok(AutomatedCheck::new(
            CheckId::AudioVideoSync,
            CheckStatus::NotRun,
            "no audio samples were provided; the sync check cannot run without the real PCM",
            vec![],
            vec![],
            vec![],
        ));
    };
    if input.channels == 0 {
        return Err(ReviewError::BadAudio("zero channels"));
    }
    if !input.samples.len().is_multiple_of(usize::from(input.channels)) {
        return Err(ReviewError::BadAudio("the sample count does not divide evenly into the channels"));
    }
    let doc = comp_doc(session, spec.comp)?;
    let mut issues: Vec<ReviewIssue> = Vec::new();
    let mut issue = |property: &str, frame: i64, description: String| {
        issues.push(ReviewIssue::automated(spec.comp, frame, None, "audio track".to_string(), property.to_string(), description, String::new()));
    };
    // Media identity: a swapped or missing media is stale evidence, never a measurement.
    if input.media_ref != expectation.media_ref || input.fingerprint != expectation.fingerprint {
        issue(
            "audio/media",
            -1,
            format!(
                "the samples are not the expected media: expected {} at {}, found {} at {}",
                expectation.media_ref, expectation.fingerprint, input.media_ref, input.fingerprint
            ),
        );
    }
    if input.channels != expectation.channels || input.sample_rate != expectation.sample_rate {
        issue(
            "audio/geometry",
            -1,
            format!(
                "the sample geometry does not match the expectation: expected {} ch at {} Hz, found {} ch at {} Hz",
                expectation.channels, expectation.sample_rate, input.channels, input.sample_rate
            ),
        );
    }
    // Duration sync: audio seconds against video seconds, within the promised frame tolerance.
    let per_channel = input.samples.len() / usize::from(input.channels);
    let audio_seconds = per_channel as f64 / f64::from(input.sample_rate);
    let video_seconds = doc.duration.seconds();
    let frame_seconds = doc.frame_rate.frame_duration().seconds();
    let drift = (audio_seconds - video_seconds).abs();
    let tolerance_seconds = (expectation.sync_tolerance_frames as f64) * frame_seconds;
    if drift > tolerance_seconds {
        issue(
            "audio/sync",
            -1,
            format!(
                "the audio runs {audio_seconds:.6}s against the video's {video_seconds:.6}s (drift {drift:.6}s exceeds the {tolerance_seconds:.6}s tolerance)"
            ),
        );
    }
    // Marker alignment: the contract's markers, detected in the real samples.
    let detected = detect_markers(&input.samples, input.channels, input.sample_rate, doc.frame_rate, expectation.marker_threshold);
    for expected in &expectation.markers {
        match detected.iter().find(|d| d.frame == expected.frame && d.channel == expected.channel) {
            None => issue(
                "audio/markers",
                expected.frame,
                format!("the marker at frame {} channel {} was not detected in the samples", expected.frame, expected.channel),
            ),
            Some(run) if !run.on_frame_boundary => issue(
                "audio/markers",
                expected.frame,
                format!("the marker run near frame {} channel {} starts mid-frame (sample {})", expected.frame, expected.channel, run.start),
            ),
            Some(_) => {}
        }
    }
    for run in &detected {
        if !expectation.markers.iter().any(|m| m.frame == run.frame && m.channel == run.channel) {
            issue(
                "audio/markers",
                run.frame,
                format!("an unexpected marker run sounds at frame {} channel {} (samples {}..{})", run.frame, run.channel, run.start, run.start + run.samples),
            );
        }
    }
    let evidence_refs: Vec<String> =
        bundle.items.iter().filter(|item| matches!(item.payload, EvidencePayload::AudioFacts { .. })).map(|item| item.id.clone()).collect();
    let measurements = vec![
        Measurement::new("audio_seconds", json!(audio_seconds)),
        Measurement::new("video_seconds", json!(video_seconds)),
        Measurement::new("drift_seconds", json!(drift)),
        Measurement::new("tolerance_seconds", json!(tolerance_seconds)),
        Measurement::new("detected_markers", json!(detected)),
        Measurement::new("expected_markers", json!(expectation.markers)),
    ];
    let detail = if issues.is_empty() {
        format!("audio {audio_seconds:.3}s matches video {video_seconds:.3}s; all {} contract markers detected on frame boundaries", expectation.markers.len())
    } else {
        format!("{} audio/video discrepancy(ies) measured", issues.len())
    };
    Ok(AutomatedCheck::new(
        CheckId::AudioVideoSync,
        if issues.is_empty() { CheckStatus::Passed } else { CheckStatus::Failed },
        detail,
        measurements,
        issues,
        evidence_refs,
    ))
}

/// The frame statistics evidence item's id for one comp frame (the check's traceable reference).
fn frame_evidence_ref(bundle: &EvidenceBundle, comp: CompId, frame: i64) -> String {
    bundle
        .items
        .iter()
        .find(|item| {
            item.comp_id == comp
                && matches!(item.payload, EvidencePayload::FrameStats { .. })
                && matches!(&item.time_domain, TimeDomain::CompTime { frame: f, .. } if *f == frame)
        })
        .map_or_else(String::new, |item| item.id.clone())
}

/// One control frame's measured target facts.
#[derive(Clone)]
struct FrameMeasurements {
    frame: i64,
    width: u32,
    height: u32,
    centroid: Option<(f64, f64)>,
    bbox: Option<BoundingBox>,
    coverage: f64,
    luma: Option<f64>,
    evidence_ref: String,
}

/// Measure one frame's target pixels: centroid, box, coverage and mean luma through the spec's
/// colour key.
fn measure_target(session: &Session, spec: &ReviewSpec, bundle: &EvidenceBundle, frame: i64) -> Result<FrameMeasurements, ReviewError> {
    let (w, h, rgba, _) = render_frame(session, spec.comp, frame)?;
    let key = spec.target.color;
    Ok(FrameMeasurements {
        frame,
        width: w,
        height: h,
        centroid: centroid(&rgba, w, h, |r, g, b, a| key.matches(r, g, b, a)),
        bbox: bounding_box(&rgba, w, h, |r, g, b, a| key.matches(r, g, b, a)),
        coverage: coverage(&rgba, w, h, |r, g, b, a| key.matches(r, g, b, a)),
        luma: mean_luma_of(&rgba, w, h, |r, g, b, a| key.matches(r, g, b, a)),
        evidence_ref: frame_evidence_ref(bundle, spec.comp, frame),
    })
}

/// Check 3 — out-of-bounds / clipped target framing: at every control frame the target's real
/// rendered box must sit inside the promised region and must not touch a frame edge (a target
/// the frame clips is a target the review cannot fully see).
pub fn check_framing_bounds(session: &Session, spec: &ReviewSpec, bundle: &EvidenceBundle) -> Result<AutomatedCheck, ReviewError> {
    let target = &spec.target;
    let object = layer_object(session, spec.comp, target.layer);
    let mut issues: Vec<ReviewIssue> = Vec::new();
    let mut measurements: Vec<Measurement> = Vec::new();
    let mut evidence_refs: Vec<String> = Vec::new();
    for frame in &target.frames {
        let measured = measure_target(session, spec, bundle, *frame)?;
        let (w, h) = (measured.width, measured.height);
        let bounds = target.bounds.unwrap_or_else(|| BoundingBox::frame(w, h));
        if !measured.evidence_ref.is_empty() {
            evidence_refs.push(measured.evidence_ref.clone());
        }
        match measured.bbox {
            None => issues.push(ReviewIssue::automated(
                spec.comp,
                *frame,
                Some(target.layer),
                object.clone(),
                "framing".to_string(),
                format!("the target's pixels are not present at frame {frame}"),
                measured.evidence_ref.clone(),
            )),
            Some(bbox) => {
                measurements.push(Measurement::new(format!("frame_{frame}"), json!({ "bbox": bbox, "coverage": measured.coverage, "bounds": bounds })));
                if !bbox.inside(&bounds) {
                    issues.push(ReviewIssue::automated(
                        spec.comp,
                        *frame,
                        Some(target.layer),
                        object.clone(),
                        "framing".to_string(),
                        format!("the target's box ({},{})-({},{}) leaves the promised region at frame {frame}", bbox.x0, bbox.y0, bbox.x1, bbox.y1),
                        measured.evidence_ref.clone(),
                    ));
                } else if bbox.touches_frame_edge(w, h) {
                    issues.push(ReviewIssue::automated(
                        spec.comp,
                        *frame,
                        Some(target.layer),
                        object.clone(),
                        "framing".to_string(),
                        format!("the target touches a frame edge at frame {frame}: it is clipped by the frame"),
                        measured.evidence_ref.clone(),
                    ));
                }
            }
        }
    }
    let detail = if issues.is_empty() {
        format!("the target stays inside the promised region at all {} control frames", target.frames.len())
    } else {
        format!("{} framing violation(s) measured", issues.len())
    };
    Ok(AutomatedCheck::new(
        CheckId::FramingBounds,
        if issues.is_empty() { CheckStatus::Passed } else { CheckStatus::Failed },
        detail,
        measurements,
        issues,
        evidence_refs,
    ))
}

/// The effective (keys + modifiers) value of one property at one frame, read from the motion
/// trajectory evidence item sampled for it.
fn sample_vec3(bundle: &EvidenceBundle, comp: CompId, layer: LayerId, uid: u64, frame: i64, fps: FrameRate) -> Option<[f64; 3]> {
    let tick = fps.tick_of(frame);
    bundle.items.iter().find_map(|item| {
        if item.comp_id != comp || item.layer_id != Some(layer) {
            return None;
        }
        match &item.payload {
            EvidencePayload::MotionTrajectory { property_uid, samples, .. } if *property_uid == uid => {
                samples.iter().find(|s| s.tick == tick).and_then(|s| match &s.value {
                    KeyValue::Vec3(v) => Some(*v),
                    _ => None,
                })
            }
            _ => None,
        }
    })
}

/// Where check 4 files its verdicts: refuted expectations and low-confidence judgments, kept
/// apart until the check's status is settled (Failed outranks Inconclusive, which outranks
/// Passed).
struct Verdicts {
    failed: Vec<ReviewIssue>,
    ambiguous: Vec<ReviewIssue>,
}

impl Verdicts {
    /// File one verdict's issue: `Outside` refutes the expectation (Failed), `Ambiguous` is not
    /// confident enough to judge (Inconclusive, handed to a human), `Within` files nothing.
    fn verdict(&mut self, spec: &ReviewSpec, measured: &FrameMeasurements, object: &str, property: &str, description: String, v: Verdict) {
        match v {
            Verdict::WithinTolerance => {}
            Verdict::Ambiguous => self.ambiguous.push(ReviewIssue::automated(
                spec.comp,
                measured.frame,
                Some(spec.target.layer),
                object.to_string(),
                property.to_string(),
                description,
                measured.evidence_ref.clone(),
            )),
            Verdict::OutsideTolerance => self.failed.push(ReviewIssue::automated(
                spec.comp,
                measured.frame,
                Some(spec.target.layer),
                object.to_string(),
                property.to_string(),
                description,
                measured.evidence_ref.clone(),
            )),
        }
    }
}

/// Check 4 — target position/scale accuracy at control frames: the real rendered centroid, box
/// and luma against the property tree's effective values (keys plus modifiers — the renderer's
/// own evaluation) and the task's promised scale band, with the three-way verdict
/// ([`judge`]): within tolerance passes, the ambiguity band is inconclusive, beyond it fails.
/// Frame-to-frame motion (the centroid delta tracking the position delta) and the promised
/// coverage growth are measured on the same pass.
pub fn check_target_accuracy(session: &Session, spec: &ReviewSpec, bundle: &EvidenceBundle) -> Result<AutomatedCheck, ReviewError> {
    let doc = comp_doc(session, spec.comp)?;
    let fps = doc.frame_rate;
    let target = &spec.target;
    let object = layer_object(session, spec.comp, target.layer);
    let mut verdicts = Verdicts { failed: Vec::new(), ambiguous: Vec::new() };
    let mut measurements: Vec<Measurement> = Vec::new();
    let mut evidence_refs: Vec<String> = Vec::new();
    for item in &bundle.items {
        if item.comp_id == spec.comp && item.layer_id == Some(target.layer) && matches!(item.payload, EvidencePayload::MotionTrajectory { .. }) {
            evidence_refs.push(item.id.clone());
        }
    }

    // Measure every control frame once; judge each against the property tree's expectation.
    let mut measured_frames: Vec<(FrameMeasurements, Option<[f64; 3]>, Option<[f64; 3]>)> = Vec::new();
    for frame in &target.frames {
        let measured = measure_target(session, spec, bundle, *frame)?;
        let position = sample_vec3(bundle, spec.comp, target.layer, target.position_uid, *frame, fps);
        let scale = target.scale_uid.and_then(|uid| sample_vec3(bundle, spec.comp, target.layer, uid, *frame, fps));
        if !measured.evidence_ref.is_empty() && !evidence_refs.contains(&measured.evidence_ref) {
            evidence_refs.push(measured.evidence_ref.clone());
        }
        measurements.push(Measurement::new(
            format!("frame_{frame}"),
            json!({
                "centroid": measured.centroid,
                "bbox": measured.bbox,
                "coverage": measured.coverage,
                "luma": measured.luma,
                "expected_position": position,
                "expected_scale": scale,
            }),
        ));
        measured_frames.push((measured, position, scale));
    }
    for (measured, position, scale) in &measured_frames {
        let Some(position) = position else {
            verdicts.ambiguous.push(ReviewIssue::automated(
                spec.comp,
                measured.frame,
                Some(target.layer),
                object.clone(),
                "transform/position".to_string(),
                format!("the position trajectory has no sample at frame {}: the expectation cannot be measured", measured.frame),
                measured.evidence_ref.clone(),
            ));
            continue;
        };
        // Position: the anchor model's relation between the measured pixels and the position.
        match target.anchor {
            TargetAnchor::CenteredSolid { base_width, base_height } => {
                match (measured.centroid, scale) {
                    (Some((cx, _)), _) => {
                        let deviation = (cx - position[0]).abs();
                        verdicts.verdict(
                            spec,
                            measured,
                            &object,
                            "transform/position",
                            format!("the rendered centroid x is {cx:.2}, the position says {:.2} (deviation {deviation:.2}px)", position[0]),
                            judge(deviation, target.position_tolerance_px, target.ambiguity_factor),
                        );
                    }
                    (None, _) => verdicts.ambiguous.push(ReviewIssue::automated(
                        spec.comp,
                        measured.frame,
                        Some(target.layer),
                        object.clone(),
                        "transform/position".to_string(),
                        format!("the target's pixels are not present at frame {}", measured.frame),
                        measured.evidence_ref.clone(),
                    )),
                }
                if let (Some(bbox), Some(scale)) = (measured.bbox, scale) {
                    let expected_top = position[1] - f64::from(base_height) * scale[1] / 100.0 / 2.0;
                    let top_deviation = (f64::from(bbox.y0) - expected_top).abs();
                    verdicts.verdict(
                        spec,
                        measured,
                        &object,
                        "transform/position",
                        format!("the box's top edge is at y={}, the position and scale say {expected_top:.2} (deviation {top_deviation:.2}px)", bbox.y0),
                        judge(top_deviation, target.position_tolerance_px, target.ambiguity_factor),
                    );
                    let expected_width = f64::from(base_width) * scale[0] / 100.0;
                    let width_deviation = (bbox.width() - expected_width).abs();
                    verdicts.verdict(
                        spec,
                        measured,
                        &object,
                        "transform/scale.rendered",
                        format!("the rendered box is {:.1}px wide, the scale says {expected_width:.2}px (deviation {width_deviation:.2}px)", bbox.width()),
                        judge(width_deviation, target.scale_tolerance_px, target.ambiguity_factor),
                    );
                }
            }
            TargetAnchor::Text { centroid_offset } => match measured.centroid {
                Some((cx, cy)) => {
                    let dx = (cx - position[0] - centroid_offset[0]).abs();
                    let dy = (cy - position[1] - centroid_offset[1]).abs();
                    verdicts.verdict(
                        spec,
                        measured,
                        &object,
                        "transform/position",
                        format!("the glyph centroid ({cx:.2},{cy:.2}) deviates ({dx:.2},{dy:.2}) from the position plus its anchor offset"),
                        judge(dx.max(dy), target.position_tolerance_px, target.ambiguity_factor),
                    );
                }
                None => verdicts.ambiguous.push(ReviewIssue::automated(
                    spec.comp,
                    measured.frame,
                    Some(target.layer),
                    object.clone(),
                    "transform/position".to_string(),
                    format!("the target's pixels are not present at frame {}", measured.frame),
                    measured.evidence_ref.clone(),
                )),
            },
        }
        // The promised scale band, on the property tree's effective values.
        if let Some((min, max)) = target.allowed_scale_percent {
            match scale {
                Some(scale) if scale[0] >= min && scale[0] <= max && scale[1] >= min && scale[1] <= max => {}
                Some(scale) => verdicts.failed.push(ReviewIssue::automated(
                    spec.comp,
                    measured.frame,
                    Some(target.layer),
                    object.clone(),
                    "transform/scale".to_string(),
                    format!("the scale ({:.2},{:.2}) leaves the allowed band [{min},{max}] at frame {}", scale[0], scale[1], measured.frame),
                    measured.evidence_ref.clone(),
                )),
                None => verdicts.ambiguous.push(ReviewIssue::automated(
                    spec.comp,
                    measured.frame,
                    Some(target.layer),
                    object.clone(),
                    "transform/scale".to_string(),
                    format!("the scale trajectory has no sample at frame {}: the band cannot be checked", measured.frame),
                    measured.evidence_ref.clone(),
                )),
            }
        }
        // The promised luma band, on the target's real pixels.
        if let Some((lo, hi)) = target.luma_band {
            match measured.luma {
                Some(luma) if (lo..=hi).contains(&luma) => {}
                Some(luma) => verdicts.failed.push(ReviewIssue::automated(
                    spec.comp,
                    measured.frame,
                    Some(target.layer),
                    object.clone(),
                    "render/luma".to_string(),
                    format!("the target's mean luma {luma:.3} leaves the promised band [{lo},{hi}] at frame {}", measured.frame),
                    measured.evidence_ref.clone(),
                )),
                None => verdicts.ambiguous.push(ReviewIssue::automated(
                    spec.comp,
                    measured.frame,
                    Some(target.layer),
                    object.clone(),
                    "render/luma".to_string(),
                    format!("the target's pixels are not present at frame {}: the luma cannot be measured", measured.frame),
                    measured.evidence_ref.clone(),
                )),
            }
        }
    }

    // Frame-to-frame motion: the centroid delta must track the position delta.
    for pair in measured_frames.windows(2) {
        let (a, pa, _) = &pair[0];
        let (b, pb, _) = &pair[1];
        if let (Some((cax, _)), Some((cbx, _)), Some(pxa), Some(pxb)) = (a.centroid, b.centroid, pa, pb) {
            let delta_position = pxb[0] - pxa[0];
            let delta_centroid = cbx - cax;
            let deviation = (delta_centroid - delta_position).abs();
            verdicts.verdict(
                spec,
                b,
                &object,
                "transform/position.motion",
                format!(
                    "between frames {} and {} the centroid moved {delta_centroid:.2}px while the position moved {delta_position:.2}px (deviation {deviation:.2}px)",
                    a.frame, b.frame
                ),
                judge(deviation, target.motion_tolerance_px, target.ambiguity_factor),
            );
        }
    }

    // The promised coverage growth (a fade-in the task promises).
    if let Some((from, to)) = target.coverage_growth {
        let find = |frame: i64| measured_frames.iter().find(|(m, _, _)| m.frame == frame).map(|(m, _, _)| (*m).clone());
        let a = match find(from) {
            Some(m) => m,
            None => measure_target(session, spec, bundle, from)?,
        };
        let b = match find(to) {
            Some(m) => m,
            None => measure_target(session, spec, bundle, to)?,
        };
        measurements.push(Measurement::new("coverage_growth", json!({ "from": from, "to": to, "from_coverage": a.coverage, "to_coverage": b.coverage })));
        if b.coverage <= a.coverage {
            verdicts.failed.push(ReviewIssue::automated(
                spec.comp,
                to,
                Some(target.layer),
                object.clone(),
                "render/coverage".to_string(),
                format!("the coverage promised to grow from frame {from} to {to} did not ({:.4} to {:.4})", a.coverage, b.coverage),
                b.evidence_ref.clone(),
            ));
        }
    }

    let (status, detail) = if !verdicts.failed.is_empty() {
        (CheckStatus::Failed, format!("{} refuted expectation(s) at the control frames", verdicts.failed.len()))
    } else if !verdicts.ambiguous.is_empty() {
        (
            CheckStatus::Inconclusive,
            format!("{} low-confidence judgment(s): the measurements sit in the ambiguity band and are handed to a human", verdicts.ambiguous.len()),
        )
    } else {
        (CheckStatus::Passed, format!("position, scale and luma hold at all {} control frames within tolerance", target.frames.len()))
    };
    let mut issues = verdicts.failed;
    issues.extend(verdicts.ambiguous);
    Ok(AutomatedCheck::new(CheckId::TargetAccuracy, status, detail, measurements, issues, evidence_refs))
}

// ---------------------------------------------------------------------------
// Check 5 — authorized scope compliance (structural `.ecproj` diff)
// ---------------------------------------------------------------------------

/// Whether `path` descends into (or lands exactly on) `prefix`.
fn path_under(path: &[Step], prefix: &[Step]) -> bool {
    path.len() >= prefix.len() && prefix.iter().zip(path).all(|(a, b)| a == b)
}

/// One diff path as readable text (`items/1/kind/layers/#2/props/...`).
fn step_text(steps: &[Step]) -> String {
    steps
        .iter()
        .map(|s| match s {
            Step::Key(k) => k.clone(),
            Step::Index(i) => format!("#{i}"),
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// The JSON path prefixes of every authorized layer, taken from the **before** document: the
/// structural diff's scope test. A change is inside the authorized surface exactly when its path
/// descends into (or replaces) one of these layer subtrees; anything else — another composition,
/// another layer, a composition-level setting, the layers array itself — is unauthorized.
fn allowed_layer_prefixes(before: &Value, allowed: &TaskScope) -> Vec<Vec<Step>> {
    let mut prefixes = Vec::new();
    let Some(items) = before.get("items").and_then(|i| i.as_object()) else { return prefixes };
    for comp in &allowed.allowed_comps {
        let Some(item) = items.get(&comp.get().to_string()) else { continue };
        let Some(layers) = item.get("kind").and_then(|k| k.get("layers")).and_then(|l| l.as_array()) else { continue };
        for layer in &allowed.allowed_layers {
            if let Some(index) = layers.iter().position(|l| l.get("id").and_then(|v| v.as_u64()) == Some(layer.get())) {
                prefixes.push(vec![
                    Step::Key("items".to_string()),
                    Step::Key(comp.get().to_string()),
                    Step::Key("kind".to_string()),
                    Step::Key("layers".to_string()),
                    Step::Index(index),
                ]);
            }
        }
    }
    prefixes
}

/// Where one diff path lands: the composition it names (when it names one) and the layer index
/// it descends into (when it descends into `layers`), resolved against the before document.
fn op_location(before: &Value, path: &[Step]) -> (Option<CompId>, Option<LayerId>) {
    let comp = match path.first() {
        Some(Step::Key(k)) if k == "items" => path.get(1).and_then(|s| match s {
            Step::Key(id) => id.parse::<u64>().ok().map(CompId::new),
            _ => None,
        }),
        _ => None,
    };
    let mut layer = None;
    let mut in_layers = false;
    for step in path {
        match step {
            Step::Key(k) => in_layers = k == "layers",
            Step::Index(i) if in_layers => {
                if let Some(found) = comp.and_then(|c| layer_at_index(before, c, *i)) {
                    layer = Some(found);
                }
                in_layers = false;
            }
            Step::Index(_) => {}
        }
    }
    (comp, layer)
}

/// The layer id at one index of one composition's `layers` array in the before document.
fn layer_at_index(before: &Value, comp: CompId, index: usize) -> Option<LayerId> {
    let layers = before.get("items")?.get(comp.get().to_string())?.get("kind")?.get("layers")?.as_array()?;
    let id = layers.get(index)?.get("id")?.as_u64()?;
    Some(LayerId::new(id))
}

/// Check 5 — authorized scope compliance: the real structural diff of the serialized `.ecproj`
/// before and after, verified to touch **nothing** outside the task's allowed comps/layers. An
/// empty diff passes trivially (nothing was edited); every op outside an authorized layer
/// subtree is a pinpointed violation.
pub fn check_scope_compliance(before: Option<&Value>, after: &Value, allowed: Option<&TaskScope>) -> AutomatedCheck {
    let (Some(before), Some(allowed)) = (before, allowed) else {
        return AutomatedCheck::new(
            CheckId::ScopeCompliance,
            CheckStatus::NotRun,
            "no scope snapshot or no task scope was provided; the structural diff cannot be attributed",
            vec![],
            vec![],
            vec![],
        );
    };
    let ops: Vec<Op> = effectcraft_engine::remote::diff(before, after);
    let prefixes = allowed_layer_prefixes(before, allowed);
    let violations: Vec<&Op> = ops.iter().filter(|op| !prefixes.iter().any(|p| path_under(&op.path, p))).collect();
    let mut issues: Vec<ReviewIssue> = Vec::new();
    for op in violations.iter().take(8) {
        let (comp, layer) = op_location(before, &op.path);
        let text = step_text(&op.path);
        // A path that names no composition (a project-level setting, say) files under the
        // sentinel comp 0; the full path in the description is the pinpoint.
        issues.push(ReviewIssue::automated(
            comp.unwrap_or(CompId::new(0)),
            -1,
            layer,
            match layer {
                Some(l) => format!("layer {}", l.get()),
                None => "project".to_string(),
            },
            text.clone(),
            format!("the structural diff edits `{text}`, outside the authorized layer surface"),
            String::new(),
        ));
    }
    let measurements = vec![
        Measurement::new("diff_ops", json!(ops.len())),
        Measurement::new("violations", json!(violations.len())),
        Measurement::new("authorized_layer_prefixes", json!(prefixes.iter().map(|p| step_text(p)).collect::<Vec<_>>())),
        Measurement::new("allowed_comps", json!(allowed.allowed_comps.iter().map(|c| c.get()).collect::<Vec<_>>())),
        Measurement::new("allowed_layers", json!(allowed.allowed_layers.iter().map(|l| l.get()).collect::<Vec<_>>())),
    ];
    let detail = if violations.is_empty() {
        format!("all {} structural diff op(s) sit inside the authorized layer surface", ops.len())
    } else {
        format!("{} of {} structural diff op(s) edit outside the authorized layer surface", violations.len(), ops.len())
    };
    AutomatedCheck::new(
        CheckId::ScopeCompliance,
        if violations.is_empty() { CheckStatus::Passed } else { CheckStatus::Failed },
        detail,
        measurements,
        issues,
        vec![],
    )
}

// ---------------------------------------------------------------------------
// Check 6 — export completeness (real files, decoded count & dimensions)
// ---------------------------------------------------------------------------

/// One frame file [`write_frame_pngs`] wrote: the frame it holds, where it landed and how many
/// bytes it is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExportedFrame {
    pub frame: i64,
    pub path: PathBuf,
    pub bytes: usize,
}

/// The frame set [`write_frame_pngs`] wrote.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExportedFrames {
    pub frames: Vec<ExportedFrame>,
}

/// Write the given comp frames to `out_dir` as real PNG files (`frame_NNNN.png`), rendering each
/// through the session's own renderer at full size. Every path is verified against the
/// policy's write roots by the engine's [`Confinement`] **before** it is written, so an
/// unauthorized output writes nothing. This is the harness's own frame-export path, for hosts
/// without a Render Queue encoder; the engine's export pipeline is verified the same way
/// (see [`verify_export_dir`]).
pub fn write_frame_pngs(session: &Session, comp: CompId, frames: &[i64], out_dir: &Path, policy: &ExecutionPolicy) -> Result<ExportedFrames, ReviewError> {
    let outside = || ReviewError::WriteOutsideRoots { path: out_dir.display().to_string() };
    if policy.write_roots.is_empty() {
        return Err(outside());
    }
    let dir_str = out_dir.to_str().ok_or_else(outside)?;
    let confinement = Confinement::new(&[], &policy.write_roots).map_err(|_| outside())?;
    confinement.check(dir_str, Access::Write).map_err(|_| ReviewError::WriteOutsideRoots { path: dir_str.to_string() })?;
    std::fs::create_dir_all(out_dir).map_err(|e| ReviewError::Record(format!("{}: {e}", out_dir.display())))?;
    let mut written = Vec::with_capacity(frames.len());
    for &frame in frames {
        let (w, h, rgba, _) = render_frame(session, comp, frame)?;
        let mut buf = std::io::Cursor::new(Vec::new());
        image::codecs::png::PngEncoder::new(&mut buf)
            .write_image(&rgba, w, h, image::ExtendedColorType::Rgba8)
            .map_err(|e| ReviewError::Image(e.to_string()))?;
        let bytes = buf.into_inner();
        let path = out_dir.join(format!("frame_{frame:04}.png"));
        let path_str = path.to_str().ok_or_else(|| ReviewError::WriteOutsideRoots { path: path.display().to_string() })?;
        confinement.check(path_str, Access::Write).map_err(|_| ReviewError::WriteOutsideRoots { path: path_str.to_string() })?;
        std::fs::write(&path, &bytes).map_err(|e| ReviewError::Record(format!("{}: {e}", path.display())))?;
        written.push(ExportedFrame { frame, path, bytes: bytes.len() });
    }
    Ok(ExportedFrames { frames: written })
}

/// One decoded frame file of an export.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecodedFile {
    pub name: String,
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
}

/// What [`verify_export_dir`] read back: every PNG file decoded (with its dimensions) and every
/// file that could not be read or decoded, each with its reason.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExportVerification {
    pub files: Vec<DecodedFile>,
    pub unreadable: Vec<(String, String)>,
}

/// Read an exported frame directory back: every `*.png` file (sorted by name) must exist, be
/// non-empty and decode; each decoded file reports its real dimensions. This verifies the
/// export's completeness the way a consumer meets it — from the files on disk, not from the
/// report the writer produced.
pub fn verify_export_dir(dir: &Path) -> Result<ExportVerification, ReviewError> {
    let entries = std::fs::read_dir(dir).map_err(|e| ReviewError::Record(format!("{}: {e}", dir.display())))?;
    let mut pngs: Vec<PathBuf> =
        entries.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "png")).collect();
    pngs.sort();
    let mut verification = ExportVerification::default();
    for path in &pngs {
        let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        match std::fs::metadata(path) {
            Err(e) => verification.unreadable.push((name, e.to_string())),
            Ok(meta) if meta.len() == 0 => verification.unreadable.push((name, "the file is empty".to_string())),
            Ok(meta) => match image::ImageReader::open(path) {
                Err(e) => verification.unreadable.push((name, e.to_string())),
                Ok(reader) => match reader.decode() {
                    Err(e) => verification.unreadable.push((name, e.to_string())),
                    Ok(img) => verification.files.push(DecodedFile { name, bytes: meta.len(), width: img.width(), height: img.height() }),
                },
            },
        }
    }
    Ok(verification)
}

/// Check 6 — export completeness: the real rendered output files on disk, verified by reading
/// them back and decoding every frame — the count must match the promise and every decoded
/// frame must carry the promised dimensions. A missing, empty, undecodable or wrongly sized
/// file is a pinpointed failure, never a silent pass.
pub fn check_export_completeness(dir: &Path, expected: &ExportExpectation, comp: CompId) -> Result<AutomatedCheck, ReviewError> {
    let verification = verify_export_dir(dir)?;
    let object = format!("export {}", dir.display());
    let mut issues: Vec<ReviewIssue> = Vec::new();
    let total = verification.files.len() + verification.unreadable.len();
    if total != expected.frames {
        issues.push(ReviewIssue::automated(
            comp,
            -1,
            None,
            object.clone(),
            "export/completeness".to_string(),
            format!(
                "the export holds {total} frame file(s) ({} decoded, {} unreadable), the deliverable promises {}",
                verification.files.len(),
                verification.unreadable.len(),
                expected.frames
            ),
            dir.display().to_string(),
        ));
    }
    for (name, why) in verification.unreadable.iter().take(8) {
        issues.push(ReviewIssue::automated(
            comp,
            -1,
            None,
            object.clone(),
            "export/decodable".to_string(),
            format!("{name} could not be decoded: {why}"),
            name.clone(),
        ));
    }
    for file in verification.files.iter().filter(|f| f.width != expected.width || f.height != expected.height).take(8) {
        issues.push(ReviewIssue::automated(
            comp,
            -1,
            None,
            object.clone(),
            "export/dimensions".to_string(),
            format!("{} decoded to {}x{}, the deliverable promises {}x{}", file.name, file.width, file.height, expected.width, expected.height),
            file.name.clone(),
        ));
    }
    let total_bytes: u64 = verification.files.iter().map(|f| f.bytes).sum();
    let measurements = vec![
        Measurement::new("files_expected", json!(expected.frames)),
        Measurement::new("files_decoded", json!(verification.files.len())),
        Measurement::new("files_unreadable", json!(verification.unreadable.len())),
        Measurement::new("total_bytes", json!(total_bytes)),
        Measurement::new("expected_dimensions", json!({ "width": expected.width, "height": expected.height })),
    ];
    let detail = if issues.is_empty() {
        format!("all {} exported frames decoded at {}x{} from real files", expected.frames, expected.width, expected.height)
    } else {
        format!("{} export completeness violation(s)", issues.len())
    };
    Ok(AutomatedCheck::new(
        CheckId::ExportCompleteness,
        if issues.is_empty() { CheckStatus::Passed } else { CheckStatus::Failed },
        detail,
        measurements,
        issues,
        verification.files.iter().map(|f| f.name.clone()).collect(),
    ))
}

// ---------------------------------------------------------------------------
// Bounded local rework through the same SDK (D05-05, framework §4: 局部返修)
// ---------------------------------------------------------------------------

/// The budget a rework loop is held to (framework §4: 允许 Agent 在明确预算内自动局部返修，禁止无限重试).
/// Every guard runs **before** any session call: when the budget is exhausted the loop stops
/// with zero further mutations, preserving every open issue, the progress and the evidence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReworkBudget {
    /// At most this many rework rounds.
    pub max_rounds: usize,
    /// At most this many typed operations across all rounds.
    pub max_operations: usize,
    /// At most this many wall-clock milliseconds for the whole loop.
    pub max_elapsed_ms: u64,
}

/// One proposed repair: the open blocking issue it answers, and the typed request that compiles
/// and executes through the **same** SDK gates as the original edit (locked skill, declared
/// output, task scope, fresh evidence, request dedup, one native transaction per plan).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RepairRequest {
    /// The id of the open blocking issue this request repairs.
    pub issue_id: String,
    /// The locked skill this request runs under.
    pub skill: SkillRef,
    /// The skill's declared output token.
    pub output: String,
    /// The request id: the dedup key of one submission, stable across retries.
    pub request_id: String,
    /// The typed target (comp / layer / property).
    pub target: Target,
    /// The typed operation.
    pub operation: PlanOperation,
}

/// The loop's stopping state (D05-05: explicit stopping states).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewOutcome {
    /// Every check passed and no human sign-off was required: the automated acceptance is
    /// complete. (One render success is never a creative acceptance — subjective notes and the
    /// sign-off requirement keep this honest.)
    #[default]
    Passed,
    /// The automated review is complete but a human must confirm: sign-off was required,
    /// subjective material is open, or a check could not run.
    PendingHumanSignoff,
    /// The budget ran out with blocking issues open: every open issue, the progress and the
    /// evidence are preserved for human review, and nothing further was mutated.
    StoppedBudgetExhausted,
    /// A judgment was unclear or low-confidence (an inconclusive check, a blocking issue with no
    /// available repair, or a round whose repairs did not take): the loop stopped cleanly and
    /// handed off with pending items preserved.
    StoppedAmbiguous,
}

/// What one rework round did: its requests, its receipts, the fresh review after them and the
/// wall-clock cost.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewRound {
    /// The round number (1-based).
    pub round: usize,
    /// The request ids this round submitted.
    pub request_ids: Vec<String>,
    /// The receipts the runtime answered (including replays).
    pub receipts: Vec<EditReceipt>,
    /// The review re-run after the round's edits (fresh evidence, refreshed baseline).
    pub report: ReviewReport,
    pub elapsed_ms: u64,
}

/// The human out-of-band edit detection and the baseline refresh (D05-05: 人工修改后刷新计划基线).
/// The revision advanced under the task between the baseline and the loop: fresh evidence was
/// re-sampled and the plans compile against the live revision. The human's edits are preserved —
/// nothing is undone or replaced, and the scope snapshot is taken after the refresh, so the
/// human's changes are never attributed to the harness.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineRefresh {
    /// The revision the task's baseline expected.
    pub expected_revision: u64,
    /// The revision the live session actually holds.
    pub found_revision: u64,
    /// How many evidence items the refresh re-sampled.
    pub resampled_evidence_items: usize,
}

/// What one rework-loop run produced: the outcome, the refresh (when a human edited out-of-band),
/// the initial and final reviews, every round, the reconciled issue ledger, the committed request
/// ids and the repairs that never ran.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewLoopReport {
    pub outcome: ReviewOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_refresh: Option<BaselineRefresh>,
    /// The review before any round ran.
    pub initial: ReviewReport,
    /// The review after the last round (or the initial one when no round ran).
    pub final_report: ReviewReport,
    pub rounds: Vec<ReviewRound>,
    /// The reconciled issue ledger: every issue ever found, with its current status (Open,
    /// Fixed, or HandedToHuman when the loop stopped with it open).
    pub issues: Vec<ReviewIssue>,
    /// The request ids this loop committed (replays included).
    pub committed_request_ids: Vec<String>,
    /// The repair request ids that never ran (no matching open issue, or superseded).
    pub unused_repairs: Vec<String>,
    pub elapsed_ms: u64,
}

/// Everything the rework loop needs beyond the session and the repairs.
pub struct ReworkContext<'a> {
    /// The task (scope, budgets and the record's fixed fields).
    pub task: &'a CreativeTask,
    /// The execution policy checked before every plan.
    pub policy: &'a ExecutionPolicy,
    /// The skill lock the repairs compile under.
    pub lock: &'a SkillLockfile,
    /// The review run (spec, audio, export, subjective material). The loop takes its own scope
    /// snapshot after any refresh and re-samples fresh evidence at every review point.
    pub run: ReviewRun<'a>,
    /// The budget the loop is held to.
    pub budget: ReworkBudget,
    /// The project generation the baseline was taken on; a different live generation means the
    /// project was replaced, and the loop refuses instead of editing a project the task never
    /// saw.
    pub baseline_epoch: ProjectEpoch,
    /// The revision the baseline was taken on; a different live revision is the human
    /// out-of-band edit that triggers the refresh.
    pub baseline_revision: Revision,
    /// Whether the task requires a human sign-off even when every automated check passes.
    pub requires_human_signoff: bool,
}

/// Fold one fresh report into the ledger: issues open now update (or reopen a Fixed issue that
/// came back — a regression), issues that were open and are not anymore are Fixed.
fn reconcile(ledger: &mut Vec<ReviewIssue>, report: &ReviewReport) {
    let open: Vec<&ReviewIssue> = report.issues.iter().filter(|i| i.status == IssueStatus::Open).collect();
    for issue in &open {
        match ledger.iter_mut().find(|l| l.id == issue.id) {
            Some(entry) => {
                *entry = (*issue).clone();
                entry.status = IssueStatus::Open;
            }
            None => ledger.push((*issue).clone()),
        }
    }
    for entry in ledger.iter_mut() {
        if entry.status == IssueStatus::Open && !open.iter().any(|o| o.id == entry.id) {
            entry.status = IssueStatus::Fixed;
        }
    }
}

/// The bounded rework loop (D05-05). It reviews, repairs blocking **automated** issues within
/// the budget through the same typed SDK path (`compile_plans` → `execute_plans`: preview →
/// commit_preview, request dedup, one native transaction each), re-reviews with fresh evidence
/// and stops explicitly. It never repairs a subjective issue, never promotes a skill, never
/// mutates once the budget is exhausted, and hands an unclear judgment to a human with every
/// pending item preserved.
pub fn run_rework_loop(session: &mut Session, ctx: &ReworkContext, repairs: &[RepairRequest]) -> Result<ReviewLoopReport, ReviewError> {
    let start = Instant::now();
    // The generation guard: a replaced project is not a refresh case.
    if session.project_epoch != ctx.baseline_epoch {
        return Err(ReviewError::EpochMismatch { expected: ctx.baseline_epoch, found: session.project_epoch });
    }
    // The human out-of-band edit: the revision advanced under the task. Fresh evidence is
    // re-sampled inside every review (run_review samples), and the plans compile against the
    // live revision, so the loop proceeds without overwriting the human's edits.
    let human_edited = session.revision != ctx.baseline_revision.get();
    // The scope snapshot is taken now — after the refresh — so human edits are never diffed
    // against the harness's own edits. The run is rebuilt over the local snapshot (the caller's
    // `scope_before`, if any, is replaced: the loop's snapshot is the loop's own baseline).
    let scope_snapshot = project_value(session)?;
    let run = ReviewRun {
        spec: ctx.run.spec,
        audio: ctx.run.audio,
        scope_before: Some(&scope_snapshot),
        allowed: ctx.run.allowed,
        export: ctx.run.export,
        notes: ctx.run.notes,
        subjective_issues: ctx.run.subjective_issues,
    };

    // The initial review: fresh evidence, the live baseline, the human's edits included.
    let initial = run_review(session, &run)?;
    let baseline_refresh = human_edited.then(|| BaselineRefresh {
        expected_revision: ctx.baseline_revision.get(),
        found_revision: session.revision,
        resampled_evidence_items: initial.evidence_refs.len(),
    });
    let mut ledger = initial.issues.clone();
    let mut rounds: Vec<ReviewRound> = Vec::new();
    let mut committed: Vec<String> = Vec::new();
    let mut used_request_ids: Vec<String> = Vec::new();
    let mut ops_used = 0usize;
    let mut current = initial.clone();
    let mut stop: Option<ReviewOutcome> = None;

    if current.has_inconclusive() {
        // An unclear judgment from the start: stop cleanly, zero mutations, hand off.
        stop = Some(ReviewOutcome::StoppedAmbiguous);
    }
    while stop.is_none() {
        let blocking = current.open_blocking();
        let auto_blocking: Vec<&ReviewIssue> = blocking.iter().copied().filter(|i| i.origin == IssueOrigin::Automated).collect();
        let subj_blocking: Vec<&&ReviewIssue> = blocking.iter().filter(|i| i.origin == IssueOrigin::Subjective).collect();
        if auto_blocking.is_empty() {
            if !subj_blocking.is_empty() {
                // A subjective blocking issue: the loop never repairs judgment — the human decides.
                stop = Some(ReviewOutcome::PendingHumanSignoff);
            }
            break;
        }
        // The round-count guard comes first: a consumed `max_rounds` is a budget stop, never an
        // ambiguity. Every guard runs before any session call — exhausted means zero further
        // mutations.
        if rounds.len() >= ctx.budget.max_rounds {
            stop = Some(ReviewOutcome::StoppedBudgetExhausted);
            break;
        }
        // Match the open blocking issues to their repairs; one request may answer several issues
        // (a single edit can fix several frames), and a request id runs at most once.
        let mut round_repairs: Vec<&RepairRequest> = Vec::new();
        for issue in &auto_blocking {
            if let Some(request) = repairs.iter().find(|r| r.issue_id == issue.id && !used_request_ids.contains(&r.request_id))
                && !round_repairs.iter().any(|x| x.request_id == request.request_id)
            {
                round_repairs.push(request);
            }
        }
        if round_repairs.is_empty() {
            // Blocking issues with no available repair: the loop cannot decide — hand off.
            stop = Some(ReviewOutcome::StoppedAmbiguous);
            break;
        }
        if ops_used + round_repairs.len() > ctx.budget.max_operations {
            stop = Some(ReviewOutcome::StoppedBudgetExhausted);
            break;
        }
        if start.elapsed().as_millis() > u128::from(ctx.budget.max_elapsed_ms) {
            stop = Some(ReviewOutcome::StoppedBudgetExhausted);
            break;
        }
        // Compile and execute through the same SDK path, against the live (possibly refreshed)
        // baseline: skill lock, scope, evidence, dedup, preview → commit, one transaction each.
        let requests: Vec<PlanRequest> = round_repairs
            .iter()
            .map(|r| PlanRequest {
                skill: r.skill.clone(),
                output: r.output.clone(),
                request_id: r.request_id.clone(),
                target: r.target.clone(),
                operation: r.operation.clone(),
            })
            .collect();
        let bundle = sample_evidence(session, run.spec, run.audio)?;
        let plans = compile_plans(ctx.task, &bundle, &PlanSource::SkillBound(ctx.lock), &requests, Revision::new(session.revision))?;
        let summary = execute_plans(session, ctx.task, ctx.policy, &bundle, &plans)?;
        for request in &round_repairs {
            used_request_ids.push(request.request_id.clone());
        }
        for receipt in &summary.receipts {
            if !committed.contains(&receipt.request_id.0) {
                committed.push(receipt.request_id.0.clone());
            }
        }
        ops_used += plans.iter().map(|p| p.operations.len()).sum::<usize>();
        // The fresh review after the round: new evidence, refreshed baseline, reconciled ledger.
        let report = run_review(session, &run)?;
        reconcile(&mut ledger, &report);
        let elapsed_ms = start.elapsed().as_millis() as u64;
        rounds.push(ReviewRound {
            round: rounds.len() + 1,
            request_ids: requests.iter().map(|r| r.request_id.clone()).collect(),
            receipts: summary.receipts.clone(),
            report: report.clone(),
            elapsed_ms,
        });
        current = report;
        if current.has_inconclusive() {
            stop = Some(ReviewOutcome::StoppedAmbiguous);
            break;
        }
        if !summary.receipts.iter().any(|r| r.is_applied()) && !current.open_blocking().is_empty() {
            // The round's repairs did not take (nothing applied) and blocking issues remain:
            // the loop cannot confirm a result — hand off instead of retrying blindly.
            stop = Some(ReviewOutcome::StoppedAmbiguous);
            break;
        }
    }

    // The outcome.
    let outcome = match stop {
        Some(outcome) => outcome,
        None => {
            let open_any = ledger.iter().any(|i| i.status == IssueStatus::Open);
            if ctx.requires_human_signoff || open_any || current.has_not_run() { ReviewOutcome::PendingHumanSignoff } else { ReviewOutcome::Passed }
        }
    };
    // A stopped loop hands its open blocking issues to a human, evidence and all.
    if matches!(outcome, ReviewOutcome::StoppedBudgetExhausted | ReviewOutcome::StoppedAmbiguous) {
        for issue in &mut ledger {
            if issue.status == IssueStatus::Open && issue.severity == Severity::Blocking {
                issue.status = IssueStatus::HandedToHuman;
            }
        }
    }
    let unused_repairs: Vec<String> = repairs.iter().map(|r| r.request_id.clone()).filter(|id| !used_request_ids.contains(id)).collect();
    Ok(ReviewLoopReport {
        outcome,
        baseline_refresh,
        initial,
        final_report: current,
        rounds,
        issues: ledger,
        committed_request_ids: committed,
        unused_repairs,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

// ---------------------------------------------------------------------------
// The B6 release-gate host matrix (docs/business-requirements.zh-CN.md#b6-review)
// ---------------------------------------------------------------------------

/// A host combination the review path can run on. Only combinations actually exercised may ever
/// carry [`CellStatus::Passed`] (B6: 只记录实测过的宿主组合).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewHost {
    /// The in-process Rust SDK (`Session::sdk()`), the path this crate's tests run.
    InProcessRustSdk,
    /// An external agent over MCP.
    ExternalAgentMcp,
    /// The browser viewer.
    BrowserViewer,
    /// The Windows host.
    WindowsHost,
}

/// One of the four separate review capabilities B6 tracks per host (人工确认、自动检测、自动返修
/// 和恢复 are验收'd separately, never blended into one status).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewCapability {
    /// Manual confirmation (human sign-off).
    ManualConfirmation,
    /// Automated detection (the deterministic checks).
    AutomatedDetection,
    /// Automated local rework (the bounded loop).
    AutomatedLocalRework,
    /// Restart recovery (resume from the record without chat history).
    RestartRecovery,
}

/// One cell's status (B6: 区分未测、失败和通过 — three separate states, never two).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellStatus {
    /// Not exercised: no evidence exists, and none may be claimed.
    #[default]
    Untested,
    /// Exercised and failed.
    Failed,
    /// Exercised and passed, with the evidence named.
    Passed,
}

/// One (host, capability) cell with its status and its evidence reference.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatrixCell {
    pub host: ReviewHost,
    pub capability: ReviewCapability,
    pub status: CellStatus,
    /// Where the evidence for a non-Untested status lives (a test name, a record, a report);
    /// empty while Untested.
    pub evidence: String,
}

/// The B6 release-gate matrix: all 4×4 combinations in a fixed order, every cell explicitly
/// `Untested` until a run actually exercises it. A cell is marked `Passed` only with the run
/// that proves it; marking an untested host as passed is exactly what B6 forbids (宣称超出实测
/// 范围).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostReviewMatrix {
    cells: Vec<MatrixCell>,
}

impl Default for HostReviewMatrix {
    fn default() -> Self {
        HostReviewMatrix::all_untested()
    }
}

impl HostReviewMatrix {
    /// The four hosts, in the B6 order.
    pub const HOSTS: [ReviewHost; 4] = [ReviewHost::InProcessRustSdk, ReviewHost::ExternalAgentMcp, ReviewHost::BrowserViewer, ReviewHost::WindowsHost];
    /// The four capabilities, in the B6 order.
    pub const CAPABILITIES: [ReviewCapability; 4] =
        [ReviewCapability::ManualConfirmation, ReviewCapability::AutomatedDetection, ReviewCapability::AutomatedLocalRework, ReviewCapability::RestartRecovery];

    /// The matrix with every combination `Untested` (the honest starting point).
    pub fn all_untested() -> HostReviewMatrix {
        let mut cells = Vec::new();
        for host in HostReviewMatrix::HOSTS {
            for capability in HostReviewMatrix::CAPABILITIES {
                cells.push(MatrixCell { host, capability, status: CellStatus::Untested, evidence: String::new() });
            }
        }
        HostReviewMatrix { cells }
    }

    /// Mark one combination with the status a real run earned, naming its evidence. Marking a
    /// cell `Passed` is a claim that the run happened; the caller makes it from the run's own
    /// report, never from an intention.
    pub fn mark(&mut self, host: ReviewHost, capability: ReviewCapability, status: CellStatus, evidence: impl Into<String>) {
        if let Some(cell) = self.cells.iter_mut().find(|c| c.host == host && c.capability == capability) {
            cell.status = status;
            cell.evidence = if status == CellStatus::Untested { String::new() } else { evidence.into() };
        }
    }

    /// The status of one combination (`Untested` when the matrix has no cell for it).
    pub fn status_of(&self, host: ReviewHost, capability: ReviewCapability) -> CellStatus {
        self.cells.iter().find(|c| c.host == host && c.capability == capability).map_or(CellStatus::Untested, |c| c.status)
    }

    /// The evidence reference of one combination.
    pub fn evidence_of(&self, host: ReviewHost, capability: ReviewCapability) -> &str {
        self.cells.iter().find(|c| c.host == host && c.capability == capability).map_or("", |c| c.evidence.as_str())
    }

    /// Every cell, in the fixed (host, capability) order.
    pub fn cells(&self) -> &[MatrixCell] {
        &self.cells
    }
}

// ---------------------------------------------------------------------------
// The review session record and restart recovery (D05-05, framework §4: 恢复)
// ---------------------------------------------------------------------------

/// A human's confirmation of a reviewed deliverable (B6: 人工确认). The sign-off names who
/// confirmed, at which revision and generation of the live session — it binds the confirmation
/// to the state that was verified, and it is recorded separately from every automated status.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HumanSignoff {
    /// Who confirmed (a person's name or identity).
    pub signed_by: String,
    /// The confirmation, verbatim.
    pub note: String,
    /// The session revision the sign-off was given at.
    pub revision: Revision,
    /// The project generation the sign-off was given on.
    pub epoch: ProjectEpoch,
}

/// The persistent review session record (D05-05): everything a restart needs to resume the task
/// **without chat history** — the task record, the skill lock, the spec the checks run from, the
/// issues and notes, the rounds, the committed request ids, the outcome, the sign-off, the
/// evidence refs, the B6 host matrix and the session identity/generation/digest it was closed
/// at. Plain serializable data: Confinement-checked JSON inside the authorized write roots.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewSessionRecord {
    /// The record format version.
    pub schema: u32,
    /// The task's stable id (the key across restarts).
    pub task_id: String,
    /// The execution task record (plans, previews, receipts, costs — D05-04).
    pub task: TaskRecord,
    /// The skill lock the task ran under: the pins a restart re-resolves from Git history.
    pub skill_lock: SkillLockfile,
    /// The review specification the final checks re-run from.
    pub spec: ReviewSpec,
    /// The reconciled issue ledger.
    pub issues: Vec<ReviewIssue>,
    /// The subjective notes carried through (never check results).
    pub subjective_notes: Vec<SubjectiveNote>,
    /// The rework rounds.
    pub rounds: Vec<ReviewRound>,
    /// The request ids already committed: a restart skips every one of them, never resubmitting.
    pub committed_request_ids: Vec<String>,
    /// The outcome the loop stopped at.
    pub outcome: ReviewOutcome,
    /// The human sign-off, when given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_signoff: Option<HumanSignoff>,
    /// Every evidence item id the reviews referenced.
    pub evidence_refs: Vec<String>,
    /// The B6 host matrix: only exercised combinations marked.
    pub host_matrix: HostReviewMatrix,
    /// The session that closed the record (a restart runs on a new session identity).
    pub session_id: SessionId,
    /// The project generation at record time.
    pub project_epoch: ProjectEpoch,
    /// The session revision at record time.
    pub revision: Revision,
    /// `sha256:<hex>` of the canonical project JSON at record time: the content identity a
    /// restart verifies **without re-running anything**.
    pub project_digest: String,
}

impl ReviewSessionRecord {
    /// The record format version this crate writes.
    pub const SCHEMA: u32 = 1;

    /// The session's content identity: `sha256:<hex>` of its canonical project JSON.
    pub fn digest_of(session: &Session) -> Result<String, ReviewError> {
        let text = session.project.to_file_json().map_err(|e| ReviewError::ProjectJson(e.to_string()))?;
        Ok(content_digest(text.as_bytes()))
    }

    /// The record as pretty JSON (the form a host stores or reviews).
    pub fn to_json(&self) -> Result<String, ReviewError> {
        serde_json::to_string_pretty(self).map_err(|e| ReviewError::Record(e.to_string()))
    }

    /// Write the record as JSON to `path`.
    pub fn save_json(&self, path: &Path) -> Result<(), ReviewError> {
        let text = self.to_json()?;
        std::fs::write(path, text).map_err(|e| ReviewError::Record(format!("{}: {e}", path.display())))
    }

    /// Read a record back (the restart path).
    pub fn load_json(path: &Path) -> Result<ReviewSessionRecord, ReviewError> {
        let text = std::fs::read_to_string(path).map_err(|e| ReviewError::Record(format!("{}: {e}", path.display())))?;
        serde_json::from_str(&text).map_err(|e| ReviewError::Record(format!("{}: {e}", path.display())))
    }

    /// Write the record only inside the policy's write roots: the engine's own [`Confinement`]
    /// decides (every symlink on the write path must resolve inside the roots), and a path
    /// outside every root — or no roots at all — writes nothing.
    pub fn save_checked(&self, path: &Path, policy: &ExecutionPolicy) -> Result<(), ReviewError> {
        let outside = || ReviewError::WriteOutsideRoots { path: path.display().to_string() };
        if policy.write_roots.is_empty() {
            return Err(outside());
        }
        let Some(path_str) = path.to_str() else { return Err(outside()) };
        let confinement = Confinement::new(&[], &policy.write_roots).map_err(|_| outside())?;
        confinement.check(path_str, Access::Write).map_err(|_| outside())?;
        self.save_json(path)
    }

    /// The record's open blocking issues.
    pub fn open_blocking(&self) -> Vec<&ReviewIssue> {
        let mut open: Vec<&ReviewIssue> = self.issues.iter().filter(|i| i.is_open_blocking()).collect();
        open.sort_by(|a, b| a.id.cmp(&b.id));
        open
    }

    /// Record the human sign-off and settle the outcome from it: a `PendingHumanSignoff` or
    /// `StoppedAmbiguous` record with no open blocking issue becomes [`ReviewOutcome::Passed`]
    /// **because a human confirmed it** — the automated states stay as they were (a budget
    /// exhaustion is a process fact a sign-off does not erase; the human takes the task over
    /// with every item preserved).
    pub fn finalize_with_signoff(&mut self, signoff: HumanSignoff) -> ReviewOutcome {
        self.human_signoff = Some(signoff);
        if matches!(self.outcome, ReviewOutcome::PendingHumanSignoff | ReviewOutcome::StoppedAmbiguous) && self.open_blocking().is_empty() {
            self.outcome = ReviewOutcome::Passed;
        }
        self.outcome
    }
}

/// What a restart may add: subjective material carried through and the human sign-off to record
/// (completing the sign-off path cleanly).
pub struct ResumeOptions<'a> {
    /// Subjective notes the human added since the record (carried, never auto-repaired).
    pub notes: &'a [SubjectiveNote],
    /// Subjective issues filed since the record.
    pub subjective_issues: &'a [ReviewIssue],
    /// The human sign-off to record now.
    pub signoff: Option<HumanSignoff>,
    /// An exported frame set to re-verify (the files persist across the restart); `None` leaves
    /// the export check `NotRun`.
    pub export: Option<(&'a Path, &'a ExportExpectation)>,
}

/// The generation and identity comparison a restart reports (D05-05: 核对实际会话).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EpochReport {
    /// The generation the record was closed on.
    pub recorded: ProjectEpoch,
    /// The session that closed the record.
    pub recorded_session: SessionId,
    /// The live session's generation (advanced by every reopen/replacement since).
    pub live: ProjectEpoch,
    /// The live session's identity (a restart always runs on a new one).
    pub live_session: SessionId,
    /// Whether the generation moved on since the record (a reopen happened; the content digest
    /// is the identity check that matters).
    pub transitioned: bool,
}

/// One skill pin resolved from its recorded location, with the version and digest it verified
/// to: the originally locked content, never an upgraded working tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PinnedCheck {
    pub namespace: String,
    pub id: String,
    /// The version the pin resolved to (the lock's version — [`SkillLockfile::load_locked_content`]
    /// refuses anything else).
    pub version: String,
    /// Where it resolved from: `git <rev>` or `file`.
    pub pin: String,
    /// The verified `sha256:<hex>` of the resolved bytes.
    pub content_digest: String,
}

/// What one resume did (D05-05: 脱离聊天历史恢复原任务).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResumeReport {
    /// The identity and generation comparison.
    pub epoch: EpochReport,
    /// Whether the live project's content digest equals the record's: the recorded edits are
    /// present without anything being re-run.
    pub content_matches_record: bool,
    /// Every locked skill's pin, resolved and digest-verified from its recorded location.
    pub pinned: Vec<PinnedCheck>,
    /// The committed request ids the resume skipped: none is resubmitted (zero double-edit).
    pub skipped_committed_requests: Vec<String>,
    /// Requests the resume resubmitted — **0 by construction**: the resume never calls an edit
    /// path, and the tests assert the session state is untouched across it.
    pub resubmitted_requests: usize,
    /// The final checks re-run from the record's spec alone.
    pub checks: Vec<AutomatedCheck>,
    /// The subjective notes carried through.
    pub notes: Vec<SubjectiveNote>,
    /// The subjective issues carried through.
    pub subjective_issues: Vec<ReviewIssue>,
    /// Whether the sign-off was recorded and settled the outcome.
    pub signoff_recorded: bool,
    /// The outcome after the resume (and the sign-off, when given).
    pub outcome: ReviewOutcome,
}

/// Resume a task from its record alone, with **no chat history** (D05-05: 升级技能并重启，脱离
/// 聊天历史恢复原任务). The resume is read-only — it takes an immutable session borrow, so it
/// cannot mutate by construction:
///
/// 1. **Identity & generation**: the recorded generation must not regress; a transition (a
///    reopen since the record) is reported, and the content digest is the identity check.
/// 2. **Content identity**: the live project's canonical-JSON digest must equal the record's —
///    the recorded edits (req-1, req-2, …) are present without anything being re-run.
/// 3. **Original pins**: every locked skill's content resolves from its recorded location (the
///    Git revision the lock pinned), digest- and version-verified — an upgraded working tree
///    never answers for the locked version.
/// 4. **Committed requests**: every committed request id is skipped; the resume resubmits
///    nothing (zero double-edit, zero revision or undo-history bump).
/// 5. **Final checks**: the deterministic checks re-run from the record's spec (the audio and
///    export checks run when their inputs are provided; otherwise they stay honestly `NotRun`).
/// 6. **Sign-off**: the human sign-off, when given, settles a `PendingHumanSignoff` or
///    `StoppedAmbiguous` record with no open blocking issue into [`ReviewOutcome::Passed`].
pub fn resume_review(session: &Session, record: &ReviewSessionRecord, opts: &ResumeOptions) -> Result<ResumeReport, ReviewError> {
    // 1. Identity & generation.
    if session.project_epoch.get() < record.project_epoch.get() {
        return Err(ReviewError::EpochRegression { recorded: record.project_epoch, live: session.project_epoch });
    }
    let transitioned = session.project_epoch != record.project_epoch;
    // 2. Content identity.
    let digest = ReviewSessionRecord::digest_of(session)?;
    let content_matches = digest == record.project_digest;
    // 3. The original pins, resolved and verified from the recorded locations.
    let mut pinned = Vec::new();
    for locked in &record.skill_lock.locked {
        let content = record.skill_lock.load_locked_content(locked)?;
        let pin = match &locked.pin {
            crate::resolve::ContentPin::Git { rev, .. } => format!("git {rev}"),
            crate::resolve::ContentPin::File { .. } => "file".to_string(),
        };
        pinned.push(PinnedCheck {
            namespace: locked.namespace.clone(),
            id: locked.id.clone(),
            version: content.skill.meta.version,
            pin,
            content_digest: content.content_digest,
        });
    }
    // 4. The committed requests: skipped by the record, never resubmitted.
    let skipped_committed_requests = record.committed_request_ids.clone();
    // 5. The final checks, re-run from the record's spec alone.
    let bundle = sample_evidence(session, &record.spec, None)?;
    let mut checks = vec![
        check_duration_timebase(session, &record.spec, &bundle)?,
        check_audio_video_sync(session, &record.spec, None, &bundle)?,
        check_framing_bounds(session, &record.spec, &bundle)?,
        check_target_accuracy(session, &record.spec, &bundle)?,
    ];
    checks.push(if content_matches {
        AutomatedCheck::new(
            CheckId::ScopeCompliance,
            CheckStatus::Passed,
            format!("the project content is byte-identical to the record (digest {digest}): zero edits since the record, and every recorded plan was scope-gated when it committed"),
            vec![
                Measurement::new("project_digest", json!(digest)),
                Measurement::new("matches_record", json!(true)),
            ],
            vec![],
            vec![],
        )
    } else {
        AutomatedCheck::new(
            CheckId::ScopeCompliance,
            CheckStatus::NotRun,
            "the project content diverged from the record: the baseline must be refreshed (human edits since the record?) before the scope can be attributed",
            vec![
                Measurement::new("recorded_digest", json!(record.project_digest)),
                Measurement::new("live_digest", json!(digest)),
            ],
            vec![],
            vec![],
        )
    });
    match opts.export {
        Some((dir, expected)) => checks.push(check_export_completeness(dir, expected, record.spec.comp)?),
        None => checks.push(AutomatedCheck::new(
            CheckId::ExportCompleteness,
            CheckStatus::NotRun,
            "no exported frame set was provided to re-verify",
            vec![],
            vec![],
            vec![],
        )),
    }
    // 6. The sign-off settles the outcome when the automated side allows it.
    let open_blocking = record.open_blocking();
    let mut outcome = record.outcome;
    let mut signoff_recorded = false;
    if let Some(signoff) = &opts.signoff
        && matches!(outcome, ReviewOutcome::PendingHumanSignoff | ReviewOutcome::StoppedAmbiguous)
        && open_blocking.is_empty()
        && content_matches
    {
        let mut settled = record.clone();
        outcome = settled.finalize_with_signoff(signoff.clone());
        signoff_recorded = outcome == ReviewOutcome::Passed;
    }
    Ok(ResumeReport {
        epoch: EpochReport {
            recorded: record.project_epoch,
            recorded_session: record.session_id.clone(),
            live: session.project_epoch,
            live_session: session.session_id.clone(),
            transitioned,
        },
        content_matches_record: content_matches,
        pinned,
        skipped_committed_requests,
        resubmitted_requests: 0,
        checks,
        notes: opts.notes.to_vec(),
        subjective_issues: opts.subjective_issues.to_vec(),
        signoff_recorded,
        outcome,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{CostMetrics, TaskBudgets};

    /// The pixel helpers measure what they claim on a synthetic buffer: the centroid, coverage,
    /// box, luma and frame difference of known pixels (the automation QA methods, harness-local).
    #[test]
    fn pixel_helpers_measure_synthetic_buffers() {
        // A 4x2 frame: white opaque, key-orange opaque, transparent, key-orange at alpha 100
        // (below the key's minimum), then key-orange and black. The matched pixels are (1,0)
        // and (0,1).
        let key = ColorKey::new([255, 165, 0], 40);
        let mut rgba = vec![0u8; 4 * 4 * 2];
        let put = |rgba: &mut Vec<u8>, i: usize, r: u8, g: u8, b: u8, a: u8| {
            rgba[i * 4..i * 4 + 4].copy_from_slice(&[r, g, b, a]);
        };
        put(&mut rgba, 0, 255, 255, 255, 255);
        put(&mut rgba, 1, 255, 165, 0, 255);
        put(&mut rgba, 2, 0, 0, 0, 0);
        put(&mut rgba, 3, 255, 165, 0, 100);
        put(&mut rgba, 4, 255, 165, 0, 255);
        let matcher = |r: u8, g: u8, b: u8, a: u8| key.matches(r, g, b, a);
        assert_eq!(centroid(&rgba, 4, 2, matcher), Some((0.5, 0.5)), "the matched pixels are (1,0) and (0,1)");
        assert!((coverage(&rgba, 4, 2, matcher) - 0.25).abs() < 1e-12, "two of eight pixels match");
        let box_ = bounding_box(&rgba, 4, 2, matcher).expect("something matches");
        assert_eq!(box_, BoundingBox { x0: 0, y0: 0, x1: 1, y1: 1 });
        assert!(box_.inside(&BoundingBox::frame(4, 2)));
        assert!(box_.touches_frame_edge(4, 2), "the box reaches the bottom edge (row 1 of 2)");
        assert!(!BoundingBox { x0: 2, y0: 0, x1: 3, y1: 1 }.inside(&BoundingBox::frame(2, 2)), "a box past the frame is outside");
        assert!((pixel_luma(&rgba, 0) - 1.0).abs() < 1e-12, "white is full luma");
        assert_eq!(pixel_luma(&rgba, 8 * 4 - 4), 0.0, "black is zero luma");
        let luma = mean_luma_of(&rgba, 4, 2, matcher).expect("matched pixels exist");
        let key_luma = (0.2126 * 255.0 + 0.7152 * 165.0 + 0.0722 * 0.0) / 255.0;
        assert!((luma - key_luma).abs() < 1e-12, "every matched pixel is the same colour: {luma}");
        assert_eq!(mean_diff(&rgba, &rgba).expect("same size"), 0.0);
        assert!(matches!(mean_diff(&rgba, &rgba[..rgba.len() - 4]), Err(ReviewError::BufferMismatch { left: 32, right: 28 })));
        // The key refuses what it must refuse: the other halo's cyan, the dark background, and
        // any pixel under the minimum alpha.
        assert!(key.matches(255, 165, 0, 255));
        assert!(key.matches(250, 160, 5, 200), "within the per-channel tolerance");
        assert!(!key.matches(77, 194, 255, 255), "cyan is not orange");
        assert!(!key.matches(89, 97, 111, 255), "the background is not orange");
        assert!(!key.matches(255, 165, 0, 100), "alpha below the minimum is not the target");
    }

    /// The three-way verdict bands: within tolerance passes, the ambiguity band is inconclusive,
    /// beyond it refutes — and a factor below 1 collapses the band instead of inverting it.
    #[test]
    fn judge_bands_the_three_way_verdict() {
        assert_eq!(judge(0.0, 2.0, 3.0), Verdict::WithinTolerance);
        assert_eq!(judge(2.0, 2.0, 3.0), Verdict::WithinTolerance, "the tolerance itself is within");
        assert_eq!(judge(2.5, 2.0, 3.0), Verdict::Ambiguous, "between tolerance and the band edge");
        assert_eq!(judge(6.0, 2.0, 3.0), Verdict::Ambiguous, "the band edge is still ambiguous");
        assert_eq!(judge(6.5, 2.0, 3.0), Verdict::OutsideTolerance, "beyond the band");
        assert_eq!(judge(3.0, 2.0, 0.5), Verdict::OutsideTolerance, "a factor below 1 never inverts the band");
        assert_eq!(judge(1.0, 2.0, 0.5), Verdict::WithinTolerance);
    }

    /// Issue ids are location-derived and stable: one location is one issue across rounds, and
    /// origin, frame, layer or property always separate issues.
    #[test]
    fn issue_ids_are_location_derived_and_stable() {
        let comp = CompId::new(7);
        let layer = LayerId::new(12);
        let a = ReviewIssue::automated(comp, 126, Some(layer), "Halo".into(), "transform/scale".into(), "first wording".into(), "ev-1".into());
        let b = ReviewIssue::automated(comp, 126, Some(layer), "Halo".into(), "transform/scale".into(), "later wording".into(), "ev-2".into());
        assert_eq!(a.id, b.id, "the same location keeps one id whatever the wording");
        assert!(a.id.starts_with("iss-") && a.id.len() == 16);
        assert_eq!(a.severity, Severity::Blocking);
        assert_eq!(a.status, IssueStatus::Open);
        assert_eq!(a.origin, IssueOrigin::Automated);
        let other_frame = ReviewIssue::automated(comp, 150, Some(layer), "Halo".into(), "transform/scale".into(), String::new(), String::new());
        let other_layer = ReviewIssue::automated(comp, 126, Some(LayerId::new(13)), "Halo".into(), "transform/scale".into(), String::new(), String::new());
        let other_property = ReviewIssue::automated(comp, 126, Some(layer), "Halo".into(), "transform/position".into(), String::new(), String::new());
        let comp_level = ReviewIssue::automated(comp, -1, None, "comp".into(), "composition/duration".into(), String::new(), String::new());
        assert_ne!(a.id, other_frame.id);
        assert_ne!(a.id, other_layer.id);
        assert_ne!(a.id, other_property.id);
        assert_ne!(a.id, comp_level.id);
        // A subjective issue at the same location is a different issue: the origin is part of the key.
        let subjective =
            ReviewIssue::subjective(comp, 126, Some(layer), "Halo".into(), "transform/scale".into(), "the scale feels wrong".into(), Severity::Warning);
        assert_ne!(a.id, subjective.id);
        assert_eq!(subjective.origin, IssueOrigin::Subjective);
        assert_eq!(subjective.severity, Severity::Warning);
        assert!(!subjective.is_open_blocking(), "a Warning does not block");
        // Notes are content-derived and stable, and the author is part of the identity.
        let note = SubjectiveNote::new(SubjectiveTopic::Pacing, comp, Some(30), "too slow".into(), "ana".into());
        let again = SubjectiveNote::new(SubjectiveTopic::Pacing, comp, Some(30), "too slow".into(), "ana".into());
        assert_eq!(note.id, again.id);
        assert_ne!(note.id, SubjectiveNote::new(SubjectiveTopic::Pacing, comp, Some(30), "too slow".into(), "bo".into()).id);
        assert!(note.id.starts_with("note-"));
    }

    /// Marker detection finds the real runs in synthetic PCM: on-frame-boundary markers on their
    /// frames and channels, a mid-frame run flagged, and a quieter run below the threshold ignored.
    #[test]
    fn detect_markers_finds_synthetic_runs() {
        // Stereo, 48 kHz, 30 fps -> 1600 samples per frame; four frames of samples.
        let spf = 1600usize;
        let mut pcm = vec![0i16; spf * 4 * 2];
        let put = |pcm: &mut Vec<i16>, ch: usize, at: usize, value: i16| pcm[at * 2 + ch] = value;
        for k in 0..960usize {
            let value = if k < 480 { 8192 } else { -8192 };
            put(&mut pcm, 0, spf + k, value); // the frame-1 marker on channel 0.
            put(&mut pcm, 1, spf * 3 + k, value); // the frame-3 marker on channel 1.
            if k < 100 {
                put(&mut pcm, 0, 2700 + k, 8500); // a mid-frame run on channel 0.
            }
        }
        for k in 0..50 {
            put(&mut pcm, 1, 100 + k, 4000); // below the threshold: not a marker.
        }
        let found = detect_markers(&pcm, 2, 48_000, FrameRate::FPS_30, 8000);
        assert_eq!(
            found.iter().map(|m| (m.frame, m.channel, m.on_frame_boundary, m.samples)).collect::<Vec<_>>(),
            [(1, 0, true, 960), (2, 0, false, 100), (3, 1, true, 960)],
            "the runs, sorted by frame"
        );
        // A threshold above every amplitude finds nothing; a zero-channel count finds nothing.
        assert!(detect_markers(&pcm, 2, 48_000, FrameRate::FPS_30, 9000).is_empty());
        assert!(detect_markers(&pcm, 0, 48_000, FrameRate::FPS_30, 8000).is_empty());
    }

    /// The scope check maps diff ops onto the authorized layer subtrees: an edit inside passes,
    /// an edit to another layer, another composition or a composition-level setting is a
    /// pinpointed violation, and missing inputs leave the check honestly `NotRun`.
    #[test]
    fn scope_compliance_maps_diff_ops_to_authorized_layers() {
        let doc = |layer_12_name: &str, duration: i64, layer_21: &str| {
            json!({
                "items": {
                    "1": { "id": 1, "kind": { "type": "Comp", "duration": duration, "layers": [ { "id": 11, "name": "other" }, { "id": 12, "name": layer_12_name } ] } },
                    "2": { "id": 2, "kind": { "type": "Comp", "layers": [ { "id": 21, "name": layer_21 } ] } }
                }
            })
        };
        let before = doc("halo", 240, "bg");
        let allowed = TaskScope { allowed_comps: vec![CompId::new(1)], allowed_layers: vec![LayerId::new(12)], ..Default::default() };
        // An edit inside the authorized layer passes.
        let after = doc("halo reworked", 240, "bg");
        let check = check_scope_compliance(Some(&before), &after, Some(&allowed));
        assert_eq!(check.status, CheckStatus::Passed, "{}", check.detail);
        assert!(check.issues.is_empty());
        // No edits at all passes trivially.
        assert_eq!(check_scope_compliance(Some(&before), &before, Some(&allowed)).status, CheckStatus::Passed);
        // An edit to the other layer of the same composition is a violation.
        let after = doc("halo", 240, "bg").clone();
        let after = doc_with(&after, |v| {
            v["items"]["1"]["kind"]["layers"][0]["name"] = json!("moved");
        });
        let check = check_scope_compliance(Some(&before), &after, Some(&allowed));
        assert_eq!(check.status, CheckStatus::Failed);
        assert_eq!(check.issues.len(), 1);
        assert_eq!(check.issues[0].layer, Some(LayerId::new(11)), "the violation names the layer");
        assert_eq!(check.issues[0].comp, CompId::new(1));
        // A composition-level setting is a violation too.
        let after = doc_with(&before, |v| {
            v["items"]["1"]["kind"]["duration"] = json!(200);
        });
        let check = check_scope_compliance(Some(&before), &after, Some(&allowed));
        assert_eq!(check.status, CheckStatus::Failed);
        assert_eq!(check.issues[0].comp, CompId::new(1));
        // Another composition is a violation.
        let after = doc_with(&before, |v| {
            v["items"]["2"]["kind"]["layers"][0]["name"] = json!("elsewhere");
        });
        let check = check_scope_compliance(Some(&before), &after, Some(&allowed));
        assert_eq!(check.status, CheckStatus::Failed);
        assert_eq!(check.issues[0].layer, Some(LayerId::new(21)));
        // Missing inputs leave the check NotRun, never a silent pass.
        assert_eq!(check_scope_compliance(None, &before, Some(&allowed)).status, CheckStatus::NotRun);
        assert_eq!(check_scope_compliance(Some(&before), &before, None).status, CheckStatus::NotRun);
    }

    /// Apply a mutation to a JSON value (the test helper for building "after" documents).
    fn doc_with(value: &Value, f: impl FnOnce(&mut Value)) -> Value {
        let mut cloned = value.clone();
        f(&mut cloned);
        cloned
    }

    /// The B6 matrix: every combination starts `Untested`; only marked combinations carry a
    /// status and its evidence; the record survives JSON unchanged.
    #[test]
    fn host_matrix_marks_only_exercised_combinations() {
        let matrix = HostReviewMatrix::all_untested();
        assert_eq!(matrix.cells().len(), 16, "4 hosts x 4 capabilities");
        for cell in matrix.cells() {
            assert_eq!(cell.status, CellStatus::Untested);
            assert!(cell.evidence.is_empty());
        }
        let mut matrix = matrix;
        matrix.mark(ReviewHost::InProcessRustSdk, ReviewCapability::AutomatedDetection, CellStatus::Passed, "d05_05 tests");
        assert_eq!(matrix.status_of(ReviewHost::InProcessRustSdk, ReviewCapability::AutomatedDetection), CellStatus::Passed);
        assert_eq!(matrix.evidence_of(ReviewHost::InProcessRustSdk, ReviewCapability::AutomatedDetection), "d05_05 tests");
        // The untested hosts stay Untested — a fresh matrix never claims a pass it did not run.
        for host in [ReviewHost::ExternalAgentMcp, ReviewHost::BrowserViewer, ReviewHost::WindowsHost] {
            for capability in HostReviewMatrix::CAPABILITIES {
                assert_eq!(matrix.status_of(host, capability), CellStatus::Untested, "{host:?}/{capability:?}");
            }
        }
        matrix.mark(ReviewHost::WindowsHost, ReviewCapability::RestartRecovery, CellStatus::Failed, "the run crashed");
        assert_eq!(matrix.status_of(ReviewHost::WindowsHost, ReviewCapability::RestartRecovery), CellStatus::Failed);
        let text = serde_json::to_string(&matrix).expect("serialises");
        let back: HostReviewMatrix = serde_json::from_str(&text).expect("round-trips");
        assert_eq!(back, matrix);
    }

    /// The review record round-trips through JSON and saves only inside the authorized write
    /// roots: outside (or with no roots) nothing is written.
    #[test]
    fn the_record_round_trips_and_saves_only_inside_roots() {
        let dir = tempfile::tempdir().expect("tempdir");
        let other = tempfile::tempdir().expect("other dir");
        let record = ReviewSessionRecord {
            schema: ReviewSessionRecord::SCHEMA,
            task_id: "t1".to_string(),
            task: TaskRecord {
                task_id: "t1".to_string(),
                goal: "g".to_string(),
                target: "tg".to_string(),
                scope: TaskScope::default(),
                constraints: vec![],
                budgets: TaskBudgets::default(),
                media_versions: vec![],
                project_epoch: ProjectEpoch::new(2),
                before_revision: Revision::new(1),
                after_revision: Revision::new(3),
                skill_lock: SkillLockfile::default(),
                plans: vec![],
                previews: vec![],
                receipts: vec![],
                evidence_refs: vec!["ev-1".to_string()],
                cost_metrics: CostMetrics::default(),
            },
            skill_lock: SkillLockfile::default(),
            spec: ReviewSpec {
                comp: CompId::new(1),
                timing: TimingExpectation { frames: 240, frame_rate: FrameRate::FPS_30 },
                audio: None,
                target: TargetExpectation {
                    layer: LayerId::new(12),
                    position_uid: 3,
                    scale_uid: Some(4),
                    anchor: TargetAnchor::CenteredSolid { base_width: 480, base_height: 480 },
                    color: ColorKey::new([255, 194, 77], 40),
                    frames: vec![126, 150],
                    bounds: None,
                    allowed_scale_percent: Some((80.0, 110.0)),
                    luma_band: None,
                    coverage_growth: None,
                    position_tolerance_px: 3.0,
                    scale_tolerance_px: 4.0,
                    motion_tolerance_px: 4.0,
                    ambiguity_factor: 3.0,
                },
            },
            issues: vec![ReviewIssue::automated(
                CompId::new(1),
                150,
                Some(LayerId::new(12)),
                "Halo".into(),
                "transform/scale".into(),
                "out of band".into(),
                "ev-1".into(),
            )],
            subjective_notes: vec![],
            rounds: vec![],
            committed_request_ids: vec!["req-1".to_string(), "req-2".to_string()],
            outcome: ReviewOutcome::PendingHumanSignoff,
            human_signoff: None,
            evidence_refs: vec!["ev-1".to_string()],
            host_matrix: HostReviewMatrix::default(),
            session_id: SessionId::new("session-a"),
            project_epoch: ProjectEpoch::new(2),
            revision: Revision::new(3),
            project_digest: "sha256:abc".to_string(),
        };
        let json = record.to_json().expect("serialises");
        let back: ReviewSessionRecord = serde_json::from_str(&json).expect("round-trips");
        assert_eq!(back, record, "the record survives JSON unchanged");
        assert_eq!(back.open_blocking().len(), 1);

        let policy = ExecutionPolicy { write_roots: vec![dir.path().to_path_buf()], ..Default::default() };
        let inside = dir.path().join("record.json");
        record.save_checked(&inside, &policy).expect("inside the root");
        assert!(inside.is_file());
        let outside = other.path().join("record.json");
        let err = record.save_checked(&outside, &policy).expect_err("outside every root");
        assert!(matches!(err, ReviewError::WriteOutsideRoots { .. }), "got {err:?}");
        assert!(!outside.exists(), "nothing was written outside the roots");
        let err = record.save_checked(&inside, &ExecutionPolicy::default()).expect_err("no roots refuse everything");
        assert!(matches!(err, ReviewError::WriteOutsideRoots { .. }));

        // The sign-off settles a pending record with nothing open into Passed; an open blocking
        // issue keeps it pending, and a budget exhaustion is left alone (a process fact a
        // sign-off does not erase).
        let mut pending = back.clone();
        let outcome = pending.finalize_with_signoff(HumanSignoff {
            signed_by: "ana".to_string(),
            note: "reviewed".to_string(),
            revision: Revision::new(3),
            epoch: ProjectEpoch::new(2),
        });
        assert_eq!(outcome, ReviewOutcome::PendingHumanSignoff, "the open issue still blocks");
        let mut settled = pending.clone();
        settled.issues[0].status = IssueStatus::Fixed;
        let outcome = settled.finalize_with_signoff(HumanSignoff {
            signed_by: "ana".to_string(),
            note: "reviewed".to_string(),
            revision: Revision::new(3),
            epoch: ProjectEpoch::new(2),
        });
        assert_eq!(outcome, ReviewOutcome::Passed);
        assert!(settled.human_signoff.is_some());
        let mut stopped = back;
        stopped.outcome = ReviewOutcome::StoppedBudgetExhausted;
        let outcome = stopped.finalize_with_signoff(HumanSignoff {
            signed_by: "ana".to_string(),
            note: "n".into(),
            revision: Revision::new(3),
            epoch: ProjectEpoch::new(2),
        });
        assert_eq!(outcome, ReviewOutcome::StoppedBudgetExhausted);
    }
}
