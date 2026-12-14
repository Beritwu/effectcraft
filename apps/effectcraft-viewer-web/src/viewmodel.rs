//! The portable viewer view model (D02): the viewer domain types turned into the rows a canvas or
//! DOM paints, the `[start, end)` time-range selection, and the letterbox fit. Portable — no DOM,
//! no I/O — so it is unit-tested natively and reused by the `wasm32` page ([`crate::glue`]).

use effectcraft_contracts::error::{ErrorCode, SdkError};
use effectcraft_contracts::ids::{CompId, InstancePath, LayerId, PropertyUid, RequestId};
use effectcraft_contracts::ops::{ChannelMask, EditPlan, Target};
use effectcraft_contracts::refs::{FrameRef, SelectionRef};
use effectcraft_contracts::time::CompFrameRange;
use effectcraft_keyframe::Value;
use effectcraft_viewer::edit::{EditBaseline, NumericPreview, SelectionChange, plan_from_selection};
use effectcraft_viewer::pick::{Basis, Candidate, PickResult, WritableProp};
use effectcraft_viewer::playback::PlaybackState;

pub use effectcraft_viewer::edit::{StatusBoard, StatusSlot, StatusState};

/// A `[start, end)` time range the user drags on the playback bar (left-closed, right-open, as the
/// contract requires). An empty or inverted range is refused, never treated as a whole clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeRange {
    start: i64,
    end: i64,
}

impl TimeRange {
    /// A range; `None` for an empty (`start >= end`) or negative range.
    pub fn new(start: i64, end: i64) -> Option<Self> {
        if start < 0 || end <= start {
            return None;
        }
        Some(Self { start, end })
    }
    pub fn start(self) -> i64 {
        self.start
    }
    pub fn end(self) -> i64 {
        self.end
    }
    pub fn contains(self, frame: i64) -> bool {
        self.start <= frame && frame < self.end
    }
    /// The number of frames in the span.
    pub fn frame_count(self) -> i64 {
        self.end - self.start
    }
    /// The inclusive last frame, for APIs like `PreviewPlan` whose end is the last frame shown.
    pub fn inclusive_end(self) -> i64 {
        self.end - 1
    }
    /// A frame clamped into the range.
    pub fn clamp(self, frame: i64) -> i64 {
        frame.clamp(self.start, self.end - 1)
    }
}

/// The playback bar's display state.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackBar {
    pub playing: bool,
    pub frame: i64,
    pub loop_start: i64,
    pub loop_end: i64,
    pub zoom: f64,
    pub proxy_scale: f64,
    pub target_fps: f64,
    pub actual_fps: f64,
    pub below_realtime: bool,
    /// The frame actually presented (distinct from the requested one while a fetch is in flight).
    pub presented_frame: Option<i64>,
}

impl PlaybackBar {
    pub fn from_state(s: &PlaybackState) -> Self {
        let range = s.loop_range();
        PlaybackBar {
            playing: s.is_playing(),
            frame: s.frame().0,
            loop_start: range.start().0,
            loop_end: range.end().0,
            zoom: s.zoom(),
            proxy_scale: s.proxy_scale(),
            target_fps: s.target_fps(),
            actual_fps: s.actual_fps(),
            below_realtime: s.below_realtime(),
            presented_frame: s.presented_frame().map(|f| f.0),
        }
    }

    /// The rate disclosure (A02: "速率不足显示实际状态"): the actual rate when it is below the
    /// target, else the target.
    pub fn rate_label(&self) -> String {
        if self.below_realtime {
            format!("{:.1} fps (actual, of {:.1} target)", self.actual_fps, self.target_fps)
        } else {
            format!("{:.1} fps", self.target_fps)
        }
    }

    /// The proxy sampling-ratio disclosure (A02: "代理播放需标明采样比例").
    pub fn proxy_label(&self) -> String {
        if (self.proxy_scale - 1.0).abs() < 1e-6 { "full resolution".to_string() } else { format!("{:.0}% proxy", self.proxy_scale * 100.0) }
    }
}

/// The presented frame's display info (what the page labels the picture with).
#[derive(Clone, Debug, PartialEq)]
pub struct FrameInfo {
    pub frame: i64,
    pub requested_frame: i64,
    pub width: u32,
    pub height: u32,
    pub display_width: u32,
    pub display_height: u32,
    pub fps_num: i64,
    pub fps_den: i64,
    pub proxy_scale: f64,
    /// Whether a request is still in flight (the shown frame lags the requested one).
    pub in_flight: bool,
}

impl FrameInfo {
    pub fn from_ref(f: &FrameRef) -> Self {
        FrameInfo {
            frame: f.frame.0,
            requested_frame: f.requested_frame.0,
            width: f.width,
            height: f.height,
            display_width: f.display_width,
            display_height: f.display_height,
            fps_num: f.fps_num,
            fps_den: f.fps_den,
            proxy_scale: f.proxy_scale,
            in_flight: f.requested_frame != f.frame,
        }
    }

    /// The size label: source × display and the proxy ratio.
    pub fn size_label(&self) -> String {
        if (self.proxy_scale - 1.0).abs() < 1e-6 {
            format!("{} × {}", self.width, self.height)
        } else {
            format!("{} × {} ({} × {} proxy)", self.width, self.height, self.display_width, self.display_height)
        }
    }

    /// The exact rational frame rate label.
    pub fn fps_label(&self) -> String {
        format!("{}/{} fps", self.fps_num, self.fps_den)
    }
}

/// One candidate row in the pick list.
#[derive(Clone, Debug, PartialEq)]
pub struct CandidateRow {
    pub layer: String,
    pub name: String,
    pub basis: String,
    pub locked: bool,
    pub writable: bool,
    pub depth: usize,
    pub bbox: [f64; 4],
    /// Footage-internal pixels: a track/mask seed only, never directly writable.
    pub seed_only: bool,
}

/// The pick list's display state (D02-04: count, ambiguity, ordered candidates, highlight).
#[derive(Clone, Debug, PartialEq)]
pub struct CandidateList {
    pub count: usize,
    pub ambiguous: bool,
    pub rows: Vec<CandidateRow>,
    pub highlighted: Option<usize>,
}

impl CandidateList {
    pub fn from_pick(r: &PickResult) -> Self {
        let rows = r.candidates.iter().map(candidate_row).collect();
        CandidateList { count: r.count, ambiguous: r.ambiguous, rows, highlighted: r.highlighted.as_ref().map(|h| h.depth) }
    }

    /// The candidate-count label (A03: "列出数量").
    pub fn count_label(&self) -> String {
        match self.count {
            0 => "no objects under the point".to_string(),
            1 => "1 object".to_string(),
            n => format!("{n} objects"),
        }
    }
}

/// One candidate as a display row.
fn candidate_row(c: &Candidate) -> CandidateRow {
    CandidateRow {
        layer: c.layer.0.to_string(),
        name: c.name.clone(),
        basis: basis_name(c.basis).to_string(),
        locked: c.locked,
        writable: c.writable,
        depth: c.depth,
        bbox: c.bbox,
        seed_only: c.footage_seed_only,
    }
}

/// The hit basis in the page's words (D02-04 distinguishes them).
fn basis_name(b: Basis) -> &'static str {
    match b {
        Basis::Bounds => "bounding region",
        Basis::Shape => "shape fill",
        Basis::Mask => "mask coverage",
        Basis::AlphaHole => "transparent hole (falls through)",
        Basis::EffectSpread => "effect spread",
    }
}

/// One leaf property in the on-demand inspector (D02-04).
#[derive(Clone, Debug, PartialEq)]
pub struct PropertyRow {
    pub property: String,
    pub match_id: String,
    pub kind: String,
    pub path: String,
    pub writable: bool,
}

/// The leaf properties of a selected object, as inspector rows.
pub fn property_rows(props: &[WritableProp]) -> Vec<PropertyRow> {
    props
        .iter()
        .map(|p| PropertyRow {
            property: p.property.0.to_string(),
            match_id: p.match_id.clone(),
            kind: p.kind.clone(),
            path: p.path.clone(),
            writable: p.writable,
        })
        .collect()
}

/// One selected object row.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectRow {
    pub layer: String,
    pub property: Option<String>,
    pub basis: String,
    /// "isolated" (the root comp) or "shared-source" (reached through nested instances).
    pub sharing: &'static str,
}

/// A shared selection's display state (D02-05).
#[derive(Clone, Debug, PartialEq)]
pub struct SelectionInfo {
    pub id: String,
    pub frame: i64,
    pub range_start: i64,
    pub range_end: i64,
    pub objects: Vec<ObjectRow>,
}

impl SelectionInfo {
    pub fn from_ref(s: &SelectionRef) -> Self {
        let objects = s
            .objects
            .iter()
            .map(|o| ObjectRow {
                layer: o.layer.0.to_string(),
                property: o.property.map(|p| p.0.to_string()),
                basis: o.basis.clone(),
                sharing: if o.instance.is_root() { "isolated" } else { "shared-source" },
            })
            .collect();
        SelectionInfo { id: s.id.clone(), frame: s.frame.0, range_start: s.range.start().0, range_end: s.range.end().0, objects }
    }

    /// The `[start, end)` scope label.
    pub fn range_label(&self) -> String {
        format!("[{}, {})", self.range_start, self.range_end)
    }
}

/// The letterbox destination `[x, y, w, h]` (canvas pixels) for drawing an `img_w × img_h` picture
/// into a `canvas_w × canvas_h` canvas, aspect preserved and centred. `None` when either has no
/// area. The selection/highlight overlays are drawn against this same rect and never enter the
/// exported frame (D02-04).
pub fn fit_rect(img_w: u32, img_h: u32, canvas_w: f64, canvas_h: f64) -> Option<[f64; 4]> {
    let (iw, ih) = (f64::from(img_w), f64::from(img_h));
    if !(iw > 0.0 && ih > 0.0 && canvas_w > 0.0 && canvas_h > 0.0) {
        return None;
    }
    let scale = (canvas_w / iw).min(canvas_h / ih);
    let w = iw * scale;
    let h = ih * scale;
    Some([(canvas_w - w) / 2.0, (canvas_h - h) / 2.0, w, h])
}

// ---------------------------------------------------------------------------
// D03-02: the numeric bar, the shared preview rows and the four status slots
// ---------------------------------------------------------------------------

/// One status slot as a display line: the slot's name, its state, its message and the revision
/// it refers to (D03-02: "分别显示修改、刷新、保存和导出结果" — the edit, refresh, save and
/// export results each show in their own line; one failing never overwrites another's).
pub struct StatusLine {
    pub slot: &'static str,
    pub state: String,
    pub message: String,
    pub revision: Option<String>,
}

/// The status board's four independent slots as display lines.
pub fn status_lines(board: &StatusBoard) -> Vec<StatusLine> {
    let line = |slot: &'static str, s: &StatusSlot| StatusLine {
        slot,
        state: format!("{:?}", s.state).to_lowercase(),
        message: s.message.clone(),
        revision: s.revision.map(|r| r.to_string()),
    };
    vec![line("edit", &board.edit_status), line("refresh", &board.refresh_status), line("save", &board.save_status), line("export", &board.export_status)]
}

/// The numeric bar's collected edit (D03-02): the confirmed selection, the leaf property, the
/// `[start, end)` range and the "× factor" change. The bar and the agent build the one
/// [`EditPlan`] from it through the shared builder — the same function over the same inputs
/// (A04 parity); the ids are decimal strings, the web boundary's exact-integer encoding.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NumericBar {
    /// The shared selection's id (`selection.share`'s answer).
    pub selection_id: Option<String>,
    /// The target's composition, layer and leaf property (decimal strings).
    pub comp: Option<String>,
    pub layer: Option<String>,
    pub property: Option<String>,
    /// The `[start, end)` range override; `None`: the selection's own confirmed scope.
    pub range: Option<TimeRange>,
    /// The multiply factor ("× 1.2") and its channel mask (bit 0 = x, 1 = y, 2 = z, 3 = w).
    pub factor: Option<f64>,
    pub channels: u8,
    /// Replace a different modifier on the same range and channels instead of refusing.
    pub overwrite: bool,
    /// The caller-chosen request id: the dedup key of the submission.
    pub request_id: Option<String>,
}

impl NumericBar {
    /// A bar multiplying the XY channels by `factor`.
    pub fn multiply(factor: f64) -> Self {
        Self { factor: Some(factor), channels: 0b0011, ..Default::default() }
    }

    /// Whether the bar names a finite factor and a complete target.
    pub fn is_complete(&self) -> bool {
        self.target().is_some() && self.change().is_some()
    }

    /// The contract target this bar names, or `None` while incomplete.
    pub fn target(&self) -> Option<Target> {
        Some(Target {
            comp: CompId::new(self.comp.as_deref()?.parse().ok()?),
            layer: LayerId::new(self.layer.as_deref()?.parse().ok()?),
            property: PropertyUid::new(self.property.as_deref()?.parse().ok()?),
            instance: InstancePath::default(),
        })
    }

    /// The change this bar collects, or `None` while incomplete.
    pub fn change(&self) -> Option<SelectionChange> {
        let factor = self.factor?;
        if !factor.is_finite() {
            return None;
        }
        Some(SelectionChange::Multiply { channels: ChannelMask(self.channels), factor, overwrite: self.overwrite })
    }

    /// The one `EditPlan` the agent path also builds (A04 parity): the shared builder over the
    /// bar's target, range, change, request id and baseline. Every stale, mismatched or invalid
    /// input is the typed refusal the runtime answers, never a silent retarget.
    pub fn plan(&self, selection: &SelectionRef, baseline: &EditBaseline) -> Result<EditPlan, SdkError> {
        let target = self
            .target()
            .ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "the numeric bar is incomplete: name the composition, the layer and the property"))?;
        let change = self.change().ok_or_else(|| SdkError::new(ErrorCode::InvalidValue, "the numeric bar names no finite factor"))?;
        let range = match self.range {
            Some(r) => Some(
                CompFrameRange::new(r.start(), r.end())
                    .ok_or_else(|| SdkError::new(ErrorCode::InvalidRange, format!("the bar's range [{}, {}) is empty or inverted", r.start(), r.end())))?,
            ),
            None => None,
        };
        let request_id = self.request_id.as_deref().map(RequestId::new).unwrap_or_default();
        plan_from_selection(selection, &target, range, &change, request_id, baseline)
    }

    /// The bar's label: "× 1.2 on [120, 180)" (the selection's own scope when no override).
    pub fn label(&self, selection: Option<&SelectionRef>) -> String {
        let range = match (self.range, selection) {
            (Some(r), _) => format!("[{}, {})", r.start(), r.end()),
            (None, Some(s)) => format!("[{}, {})", s.range.start().0, s.range.end().0),
            (None, None) => "[?, ?)".to_string(),
        };
        match self.factor {
            Some(f) if f.is_finite() => format!("× {f} on {range}"),
            _ => format!("no factor on {range}"),
        }
    }
}

/// One preview display row (the numeric bar's and the agent's shared preview, D03-02).
pub struct PreviewRow {
    pub label: String,
    pub value: String,
}

/// The shared preview as display rows: the target with its unit, the range, the affected
/// ranges, the boundary & in-range diffs (old → new), the plan reference and the warnings. No
/// frame pixels: the default preview reply never ships a full picture (D03-03).
pub fn preview_rows(p: &NumericPreview) -> Vec<PreviewRow> {
    let mut rows = vec![
        PreviewRow { label: "target".into(), value: format!("layer {} · {} ({} {})", p.target.layer, p.target.path, p.target.kind, p.target.unit) },
        PreviewRow { label: "property".into(), value: format!("@{} · {}", p.target.property, p.target.name) },
        PreviewRow { label: "range".into(), value: format!("[{}, {})", p.range.start().0, p.range.end().0) },
        PreviewRow {
            label: "affected".into(),
            value: match &p.affected {
                None => "unknown — recompute everything".into(),
                Some(ranges) if ranges.is_empty() => "none".into(),
                Some(ranges) => ranges.iter().map(|r| format!("[{}, {})", r.start().0, r.end().0)).collect::<Vec<_>>().join(", "),
            },
        },
        PreviewRow { label: "plan".into(), value: format!("planRef {} (baseline {})", p.plan.id.0, p.baseline.0) },
    ];
    for d in &p.diffs {
        let position = serde_json::to_value(d.position).map_or_else(|_| "diff".into(), |v| v.as_str().unwrap_or("diff").to_string());
        rows.push(PreviewRow {
            label: format!("diff @{} ({position})", d.frame),
            value: format!("{} → {}", value_text(d.before.as_ref()), value_text(d.after.as_ref())),
        });
    }
    for w in &p.warnings {
        rows.push(PreviewRow { label: "warning".into(), value: w.clone() });
    }
    rows
}

/// A contract value in the page's words.
pub fn value_text(v: Option<&Value>) -> String {
    match v {
        None => "—".into(),
        Some(Value::Scalar(x)) => format!("{x}"),
        Some(Value::Vec2(c)) => format!("({}, {})", c[0], c[1]),
        Some(Value::Vec3(c)) => format!("({}, {}, {})", c[0], c[1], c[2]),
        Some(Value::Color(c)) => format!("({}, {}, {}, {})", c[0], c[1], c[2], c[3]),
        Some(Value::Bool(b)) => format!("{b}"),
        Some(Value::Enum(i)) => format!("enum #{i}"),
        Some(Value::Layer(Some(id))) => format!("layer {id}"),
        Some(Value::Layer(None)) => "layer —".into(),
        Some(Value::Str(s)) => s.clone(),
        // Path, Text and Gradient: the debug form names the kind and its content.
        Some(other) => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use effectcraft_contracts::ids::{CompId, LayerId, ProjectEpoch, PropertyUid, Revision, SessionId};
    use effectcraft_contracts::refs::SelectedObject;
    use effectcraft_contracts::time::{CompFrame, CompFrameRange};

    #[test]
    fn a_time_range_is_half_open_and_refuses_empty() {
        assert!(TimeRange::new(120, 120).is_none());
        assert!(TimeRange::new(180, 120).is_none());
        assert!(TimeRange::new(-1, 10).is_none());
        let r = TimeRange::new(120, 180).expect("valid");
        assert_eq!((r.start(), r.end(), r.frame_count(), r.inclusive_end()), (120, 180, 60, 179));
        assert!(r.contains(120) && r.contains(179) && !r.contains(180));
        assert_eq!(r.clamp(500), 179);
        assert_eq!(r.clamp(10), 120);
    }

    #[test]
    fn the_letterbox_fit_preserves_aspect_and_centres() {
        // A 16:9 picture in a 4:3 canvas: letterboxed top/bottom, full width.
        let r = fit_rect(1920, 1080, 800.0, 900.0).expect("fit");
        assert!((r[2] - 800.0).abs() < 1e-9, "fills the width");
        assert!((r[3] - 450.0).abs() < 1e-9, "16:9 of 800 wide is 450 tall");
        assert!((r[1] - 225.0).abs() < 1e-9, "centred vertically");
        assert!(fit_rect(0, 10, 100.0, 100.0).is_none());
        assert!(fit_rect(10, 10, 0.0, 100.0).is_none());
    }

    #[test]
    fn the_playback_bar_discloses_proxy_and_rate() {
        let mut s = PlaybackState::new(30.0, 0, 240).expect("valid");
        s.set_proxy_scale(0.5);
        s.play();
        s.disclose_rate(12.0, 1.0);
        let bar = PlaybackBar::from_state(&s);
        assert_eq!(bar.proxy_label(), "50% proxy");
        assert!(bar.below_realtime);
        assert!(bar.rate_label().contains("actual"));
    }

    #[test]
    fn the_frame_info_separates_requested_from_shown() {
        let f = FrameRef {
            frame: CompFrame::new(126),
            requested_frame: CompFrame::new(130),
            width: 1920,
            height: 1080,
            display_width: 960,
            display_height: 540,
            fps_num: 30,
            fps_den: 1,
            proxy_scale: 0.5,
            ..Default::default()
        };
        let info = FrameInfo::from_ref(&f);
        assert!(info.in_flight, "a requested frame ahead of the shown one is in flight");
        assert_eq!(info.frame, 126);
        assert!(info.size_label().contains("proxy"));
        assert_eq!(info.fps_label(), "30/1 fps");
    }

    #[test]
    fn the_candidate_list_labels_count_and_basis() {
        let cand = Candidate {
            layer: LayerId::new(7),
            name: "Halo".into(),
            bbox: [0.0, 0.0, 10.0, 10.0],
            basis: Basis::Shape,
            locked: false,
            writable: true,
            depth: 0,
            ambiguous: true,
            footage_seed_only: false,
        };
        let pick = PickResult { candidates: vec![cand.clone(), cand.clone()], count: 2, highlighted: Some(cand.clone()), ambiguous: true };
        let list = CandidateList::from_pick(&pick);
        assert_eq!(list.count_label(), "2 objects");
        assert!(list.ambiguous);
        assert_eq!(list.rows[0].basis, "shape fill");
        assert_eq!(list.rows[0].layer, "7");
    }

    #[test]
    fn the_selection_discloses_isolated_vs_shared() {
        let sel = SelectionRef {
            id: "selection-1".into(),
            session: SessionId::new("s1"),
            epoch: ProjectEpoch::new(1),
            revision: Revision::new(1),
            comp: CompId::new(1),
            frame: CompFrame::new(126),
            range: CompFrameRange::new(120, 180).expect("valid"),
            objects: vec![
                SelectedObject { layer: LayerId::new(7), basis: "shape fill".into(), ..Default::default() },
                SelectedObject {
                    layer: LayerId::new(8),
                    property: Some(PropertyUid::new(3)),
                    instance: effectcraft_contracts::ids::InstancePath(vec![
                        effectcraft_contracts::ids::InstanceStep { comp: CompId::new(1), layer: LayerId::default() },
                        effectcraft_contracts::ids::InstanceStep { comp: CompId::new(7), layer: LayerId::new(3) },
                    ]),
                    basis: "mask coverage".into(),
                    ..Default::default()
                },
            ],
        };
        let info = SelectionInfo::from_ref(&sel);
        assert_eq!(info.range_label(), "[120, 180)");
        assert_eq!(info.objects[0].sharing, "isolated");
        assert_eq!(info.objects[1].sharing, "shared-source");
        assert_eq!(info.objects[1].property.as_deref(), Some("3"));
    }
    /// A04 parity, page side: the numeric bar and the agent build the one plan through the
    /// shared builder — the same selection, target, range, change and baseline give the same
    /// plan from both directions.
    #[test]
    fn the_numeric_bar_builds_the_one_plan_the_agent_also_builds() {
        let selection = SelectionRef {
            id: "selection-1".into(),
            session: SessionId::new("s1"),
            epoch: ProjectEpoch::new(1),
            revision: Revision::new(42),
            comp: CompId::new(7),
            frame: CompFrame::new(126),
            range: CompFrameRange::new(120, 180).expect("valid"),
            objects: vec![SelectedObject { layer: LayerId::new(9), basis: "shape fill".into(), ..Default::default() }],
        };
        let baseline = EditBaseline { session: SessionId::new("s1"), epoch: ProjectEpoch::new(1), revision: Revision::new(42) };
        let bar = NumericBar {
            selection_id: Some("selection-1".into()),
            comp: Some("7".into()),
            layer: Some("9".into()),
            property: Some("81".into()),
            range: Some(TimeRange::new(120, 180).expect("valid")),
            factor: Some(1.2),
            channels: 0b0011,
            overwrite: false,
            request_id: Some("edit-27".into()),
        };
        assert!(bar.is_complete());
        let plan = bar.plan(&selection, &baseline).expect("the plan builds");
        let agent = plan_from_selection(
            &selection,
            &bar.target().expect("target"),
            Some(CompFrameRange::new(120, 180).expect("valid")),
            &bar.change().expect("change"),
            RequestId::new("edit-27"),
            &baseline,
        )
        .expect("the agent's plan builds");
        assert_eq!(plan, agent, "the bar and the agent build the same plan");
        assert_eq!(plan.expected_revision, Revision::new(42));
        assert_eq!(bar.label(Some(&selection)), "× 1.2 on [120, 180)");
        // No range override: the selection's own confirmed scope is used.
        let bare = NumericBar {
            factor: Some(1.2),
            channels: 0b0011,
            comp: Some("7".into()),
            layer: Some("9".into()),
            property: Some("81".into()),
            ..Default::default()
        };
        let plan = bare.plan(&selection, &baseline).expect("the plan builds");
        assert_eq!(
            plan.operations[0],
            effectcraft_contracts::ops::Operation::Multiply { range: selection.range, channels: ChannelMask::XY, factor: 1.2, overwrite: false }
        );
    }

    /// Every incomplete, non-finite, stale or mismatched input is the typed refusal the runtime
    /// answers, never a silent retarget.
    #[test]
    fn the_numeric_bar_refuses_incomplete_and_invalid_inputs() {
        let selection = SelectionRef {
            id: "selection-1".into(),
            session: SessionId::new("s1"),
            epoch: ProjectEpoch::new(1),
            revision: Revision::new(42),
            comp: CompId::new(7),
            frame: CompFrame::new(126),
            range: CompFrameRange::new(120, 180).expect("valid"),
            objects: vec![SelectedObject { layer: LayerId::new(9), basis: "shape fill".into(), ..Default::default() }],
        };
        let baseline = EditBaseline { session: SessionId::new("s1"), epoch: ProjectEpoch::new(1), revision: Revision::new(42) };
        let mut bar = NumericBar { comp: Some("7".into()), layer: Some("9".into()), property: Some("81".into()), ..Default::default() };
        // No factor yet: incomplete.
        assert!(!bar.is_complete());
        let err = bar.plan(&selection, &baseline).expect_err("no factor");
        assert_eq!(err.code, ErrorCode::InvalidValue);
        // A non-finite factor is not a change.
        bar.factor = Some(f64::NAN);
        assert!(bar.change().is_none());
        bar.factor = Some(1.2);
        // A target outside the selection's composition.
        bar.comp = Some("8".into());
        let err = bar.plan(&selection, &baseline).expect_err("wrong comp");
        assert_eq!(err.code, ErrorCode::UnknownTarget);
        // A layer the selection does not confirm.
        bar.comp = Some("7".into());
        bar.layer = Some("99".into());
        let err = bar.plan(&selection, &baseline).expect_err("unconfirmed layer");
        assert_eq!(err.code, ErrorCode::StaleSelection);
        // A baseline from another generation.
        bar.layer = Some("9".into());
        let other = EditBaseline { session: SessionId::new("s1"), epoch: ProjectEpoch::new(2), revision: Revision::new(42) };
        let err = bar.plan(&selection, &other).expect_err("wrong epoch");
        assert_eq!(err.code, ErrorCode::WrongEpoch);
        // (An empty or inverted range cannot even be represented: `TimeRange::new` refuses it
        // at construction, and `plan`'s range check is the runtime's backstop for the same
        // rule — the wire boundary's `edit.preview` answers the typed `InvalidRange` refusal.)
        assert!(TimeRange::new(120, 120).is_none());
        assert!(TimeRange::new(180, 120).is_none());
    }

    /// The four status slots show independently: one failing never overwrites another's result.
    #[test]
    fn the_status_lines_show_the_four_slots_independently() {
        let board = StatusBoard {
            edit_status: StatusSlot::ok("applied; revision 43", Some(43)),
            refresh_status: StatusSlot::pending("the dirty frames re-render", Some(43)),
            save_status: StatusSlot::default(),
            export_status: StatusSlot::refused(&SdkError::new(ErrorCode::InsufficientResources, "no export encoder")),
        };
        let lines = status_lines(&board);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].slot, "edit");
        assert_eq!(lines[0].state, "ok");
        assert_eq!(lines[0].revision.as_deref(), Some("43"));
        assert_eq!(lines[1].state, "pending");
        assert_eq!(lines[2].slot, "save");
        assert_eq!(lines[2].state, "idle", "the save slot is untouched by the other results");
        assert_eq!(lines[3].slot, "export");
        assert_eq!(lines[3].state, "refused");
    }

    /// The preview rows name the target with its unit, the range, the affected ranges, the
    /// boundary diffs (old → new) and the warnings — and never a frame's pixels.
    #[test]
    fn preview_rows_label_target_unit_diffs_and_warnings() {
        use effectcraft_contracts::ids::PlanId;
        use effectcraft_contracts::refs::PlanRef;
        use effectcraft_viewer::edit::{DiffPosition, EditTargetInfo, NumericPreview, ValueDiff};
        let preview = NumericPreview {
            plan: PlanRef {
                id: PlanId::new(3),
                fingerprint: "fp".into(),
                session: SessionId::new("s1"),
                epoch: ProjectEpoch::new(1),
                baseline: Revision::new(42),
            },
            selection: SelectionRef::default(),
            baseline: Revision::new(42),
            range: CompFrameRange::new(120, 180).expect("valid"),
            target: EditTargetInfo {
                comp: 7,
                layer: 9,
                property: 81,
                path: "transform/scale".into(),
                name: "Scale".into(),
                match_id: "scale".into(),
                kind: "vec3".into(),
                unit: "%".into(),
            },
            affected: Some(vec![CompFrameRange::new(120, 180).expect("valid")]),
            diffs: vec![
                ValueDiff {
                    frame: 119,
                    position: DiffPosition::StartMinus1,
                    before: Some(Value::Vec3([105.0, 107.0, 95.0])),
                    after: Some(Value::Vec3([105.0, 107.0, 95.0])),
                },
                ValueDiff {
                    frame: 126,
                    position: DiffPosition::InRange,
                    before: Some(Value::Vec3([105.0, 107.0, 95.0])),
                    after: Some(Value::Vec3([126.0, 128.4, 95.0])),
                },
            ],
            changes: vec![],
            warnings: vec!["cross-frame-effects: spread one frame past".into()],
        };
        let rows = preview_rows(&preview);
        let text = rows.iter().map(|r| format!("{}: {}", r.label, r.value)).collect::<Vec<_>>().join("\n");
        assert!(text.contains("layer 9 · transform/scale (vec3 %)"), "{text}");
        assert!(text.contains("[120, 180)"), "{text}");
        assert!(text.contains("diff @119 (start_minus1)"), "{text}");
        assert!(text.contains("(105, 107, 95) → (126, 128.4, 95)"), "{text}");
        assert!(text.contains("planRef 3 (baseline 42)"), "{text}");
        assert!(text.contains("warning"), "{text}");
        // The rows never carry pixels.
        assert!(rows.iter().all(|r| !r.value.contains("rgba")), "{text}");
    }
}
