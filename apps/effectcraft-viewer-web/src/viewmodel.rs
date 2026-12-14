//! The portable viewer view model (D02): the viewer domain types turned into the rows a canvas or
//! DOM paints, the `[start, end)` time-range selection, and the letterbox fit. Portable — no DOM,
//! no I/O — so it is unit-tested natively and reused by the `wasm32` page ([`crate::glue`]).

use effectcraft_contracts::refs::{FrameRef, SelectionRef};
use effectcraft_viewer::pick::{Basis, Candidate, PickResult, WritableProp};
use effectcraft_viewer::playback::PlaybackState;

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
}
