//! The safety gate (development node D04-08, requirements §7 T10–T12): operations the first
//! release cannot prove synchronous are **refused before preview or publish**, with a typed
//! refusal naming the target, the reason, the recoverable revision and the allowed actions.
//!
//! The gate is pure: it classifies a requested operation against clip and sequence facts read
//! from the real `filmcraft_project` state (the worker builds those facts — speed, reverse,
//! frame hold, hold filters, time interpolation, pixel aspect, transitions, nesting, multicam,
//! available source handles, effect-time availability). Nothing here writes; a refusal must
//! leave both projects, the media and the history byte-identical, and the acceptance tests
//! assert exactly that.
//!
//! **These are C3 refusals, not C4 passes.** The positive behaviours (reverse sampling proving
//! frames 149/31/miss, hold effect-time evaluation, mixed-rate alignment) are FilmCraft render
//! behaviours this build has not been shown to reproduce; see `docs/filmcraft-samples.md`.

use serde::{Deserialize, Serialize};

use crate::d04::D04Refusal;

/// The operation a precise write or edit was requested for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum SafetyOp {
    /// A precise EC write through a binding (interval multiply, key write).
    PreciseEcWrite { clip: String },
    /// An FC cut-following edit on the bound clip (trim, move, split, delete, lift, ripple).
    BoundEdit { clip: String },
    /// Extending a clip's source window (needs handles).
    Extend { clip: String, frames: i64 },
    /// Whole-shot replacement (`clip.replaceFromBin`-class operation).
    WholeShotReplace { clip: String },
    /// Ripple-class delete over a range.
    Ripple { in_frame: i64, out_frame_inclusive: i64 },
}

/// The clip/sequence facts the gate classifies against — every field read from the real project
/// by the worker (`safety_facts` operation), never invented.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipFacts {
    /// Decimal-string clip id.
    pub clip: String,
    /// Playback speed percent (200 for 2×) and direction.
    pub speed_percent: u32,
    pub reverse: bool,
    /// Frame hold (media time frozen), as a decimal-string Tick, when set.
    pub frame_hold_tick: Option<String>,
    /// Hold Filters on/off (picture and effect time diverge when off during a hold).
    pub hold_filters: bool,
    /// Time interpolation mode name: `FrameSampling` (default), `FrameBlending`, `OpticalFlow`.
    pub time_interpolation: String,
    /// Sequence and media pixel aspect ratios as `(num, den)`; square is `(1, 1)`.
    pub sequence_par: [u32; 2],
    pub media_par: [u32; 2],
    /// Source and sequence frame rates as `(num, den)`.
    pub source_fps: [u32; 2],
    pub sequence_fps: [u32; 2],
    /// The source media is a **still**: its nominal rate (the pinned stack's default placement
    /// preference, not a real stream rate) carries no frame-alignment concern — a single-frame
    /// source has nothing to align temporally, so the mixed-rate rule does not apply.
    pub source_is_still: bool,
    /// Transitions on the clip's track overlapping its range.
    pub transitions_overlapping: usize,
    /// The clip's media item is a nested sequence.
    pub nested_sequence: bool,
    /// Multi-camera enabled on the clip.
    pub multicam: bool,
    /// Frames of source available beyond the clip's current window (the handles), and the
    /// frames the requested extension would need.
    pub handles_available: i64,
    /// The clip's effect time is provable at the frames a precise write touches (a hold with
    /// Hold Filters off makes picture and effect time diverge: the effect-time domain the EC
    /// mapping needs is missing).
    pub effect_time_provable: bool,
    /// The time domain the request carries: `fc_effect` (required for precise writes) or
    /// `source_sample` (misuse when the write needs effect time).
    pub requested_time_domain: String,
    /// The recoverable revision (decimal string) named in every refusal.
    pub recoverable_revision: String,
}

impl ClipFacts {
    /// Classify `op` against these facts: `Ok(())` when the first release may proceed, `Err`
    /// with the typed refusal otherwise.
    pub fn check(&self, op: &SafetyOp) -> Result<(), D04Refusal> {
        // Whole-shot replacement is a C4 behaviour: refused outright in the first release.
        if matches!(op, SafetyOp::WholeShotReplace { .. }) {
            return Err(self.refuse(
                "UNSUPPORTED_MAPPING",
                "whole-shot replacement recomputes motion, speed and colour per instance and cannot be proven synchronous in the first release",
            ));
        }
        // Reversed or over-speed playback: frame sampling and the reverse one-Tick offset are
        // FC render behaviours this build has not been shown to reproduce.
        if self.reverse || self.speed_percent != 100 {
            return Err(self.refuse(
                "UNSUPPORTED_MAPPING",
                &format!(
                    "clip plays at {}%{} — reverse/variable-speed sampling cannot be proven frame-exact for a bound precise write",
                    self.speed_percent,
                    if self.reverse { " reversed" } else { "" }
                ),
            ));
        }
        // Frame holds: picture and effect time diverge unless Hold Filters is on.
        if self.frame_hold_tick.is_some() && !self.hold_filters {
            return Err(self.refuse("MISSING_FC_EFFECT_TIME", "the clip is held with Hold Filters off: picture time freezes while effect time keeps animating, so the EC mapping's effect-time domain is missing"));
        }
        if !self.effect_time_provable {
            return Err(self.refuse("MISSING_FC_EFFECT_TIME", "the FC effect time is not provable at the frames this write touches"));
        }
        // Interpolated timing reads neighbouring frames: the sample sources must be reportable.
        if self.time_interpolation != "FrameSampling" {
            return Err(self.refuse(
                "UNSUPPORTED_MAPPING",
                &format!("time interpolation `{}` reads frames beyond exact sampling; the actual sample sources cannot be reported", self.time_interpolation),
            ));
        }
        // Mixed frame rates: the renderer's frame-rate alignment is unproven here. A still source
        // is exempt — its nominal default rate is a placement preference, and a single frame has
        // no temporal alignment to prove.
        if !self.source_is_still && self.source_fps != self.sequence_fps {
            return Err(self.refuse(
                "UNSUPPORTED_MAPPING",
                &format!(
                    "source {} fps into sequence {} fps: frame alignment is a FilmCraft render behaviour this build has not been shown to reproduce",
                    fps(&self.source_fps),
                    fps(&self.sequence_fps)
                ),
            ));
        }
        // Non-square pixels: the spatial inverse (screen → comp → layer) is unproven.
        if self.sequence_par != [1, 1] || self.media_par != [1, 1] {
            return Err(self.refuse(
                "UNSUPPORTED_MAPPING",
                &format!(
                    "non-square pixel aspect (sequence {:?}, media {:?}): the spatial inverse cannot be proven reversible",
                    self.sequence_par, self.media_par
                ),
            ));
        }
        // Transitions sample across the cut: the affected range is not the clip's window.
        if self.transitions_overlapping > 0 {
            return Err(self.refuse(
                "IMPACT_OUT_OF_SCOPE",
                &format!(
                    "{} transition(s) overlap the clip: they sample media outside the clip window and their sources must be listed before any write",
                    self.transitions_overlapping
                ),
            ));
        }
        // Nested sequences and multicam: instance paths and angle switches are C4/C6 scope.
        if self.nested_sequence {
            return Err(self.refuse("UNSUPPORTED_MAPPING", "the clip is a nested sequence: instance paths and per-angle state are outside the first release"));
        }
        if self.multicam {
            return Err(self.refuse("UNSUPPORTED_MAPPING", "the clip is a multi-camera source: angle switching cannot be preserved across a coordinated edit"));
        }
        // Time-domain misuse: a precise write carrying source-sample time where effect time is
        // required is refused, not silently reinterpreted.
        if matches!(op, SafetyOp::PreciseEcWrite { .. }) && self.requested_time_domain == "source_sample" {
            return Err(self.refuse("SOURCE_SAMPLE_TIME_MISUSE", "the request carries source-sample time where the FC effect time is required; precise writes are refused, the source clip, versions and history stay untouched"));
        }
        // Insufficient handles: report the exact missing frame count.
        if let SafetyOp::Extend { frames, .. } = op
            && *frames > self.handles_available
        {
            let missing = frames - self.handles_available;
            return Err(D04Refusal::new(
                "INSUFFICIENT_HANDLES",
                self.clip.clone(),
                format!("the extension needs {frames} frames and only {} handles are available: {missing} frame(s) missing", self.handles_available),
            )
            .with_revision(self.recoverable_revision.clone())
            .with_actions(&["re_render_master_with_more_handles", "cancel", "trim_instead"]));
        }
        Ok(())
    }

    fn refuse(&self, code: &str, reason: &str) -> D04Refusal {
        D04Refusal::new(code, self.clip.clone(), reason).with_revision(self.recoverable_revision.clone()).with_actions(&[
            "unbind",
            "rebind_with_explicit_time_domain",
            "cancel",
            "choose_candidate",
        ])
    }
}

fn fps(v: &[u32; 2]) -> String {
    if v[1] == 0 { format!("{}/?", v[0]) } else { format!("{}⁄{}", v[0], v[1]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> ClipFacts {
        ClipFacts {
            clip: "7".into(),
            speed_percent: 100,
            reverse: false,
            frame_hold_tick: None,
            hold_filters: false,
            time_interpolation: "FrameSampling".into(),
            sequence_par: [1, 1],
            media_par: [1, 1],
            source_fps: [30, 1],
            sequence_fps: [30, 1],
            source_is_still: false,
            transitions_overlapping: 0,
            nested_sequence: false,
            multicam: false,
            handles_available: 12,
            effect_time_provable: true,
            requested_time_domain: "fc_effect".into(),
            recoverable_revision: "4".into(),
        }
    }

    #[test]
    fn a_plain_forward_clip_passes_every_op() {
        let f = facts();
        assert!(f.check(&SafetyOp::PreciseEcWrite { clip: "7".into() }).is_ok());
        assert!(f.check(&SafetyOp::BoundEdit { clip: "7".into() }).is_ok());
        assert!(f.check(&SafetyOp::Extend { clip: "7".into(), frames: 12 }).is_ok());
        assert!(f.check(&SafetyOp::Ripple { in_frame: 120, out_frame_inclusive: 179 }).is_ok());
    }

    #[test]
    fn every_unsupported_case_is_refused_with_target_reason_revision_and_actions() {
        // The three shipped vectors plus the supplemental cases.
        let mut f = facts();
        // reverse-2x
        f.speed_percent = 200;
        f.reverse = true;
        let e = f.check(&SafetyOp::PreciseEcWrite { clip: "7".into() }).unwrap_err();
        assert_eq!(e.code, "UNSUPPORTED_MAPPING");
        assert_eq!(e.target, "7");
        assert_eq!(e.recoverable_revision.as_deref(), Some("4"));
        assert!(!e.allowed_actions.is_empty());
        // hold-filters (hold on, filters off)
        let mut f = facts();
        f.frame_hold_tick = Some("381024000000".into());
        f.hold_filters = false;
        assert_eq!(f.check(&SafetyOp::PreciseEcWrite { clip: "7".into() }).unwrap_err().code, "MISSING_FC_EFFECT_TIME");
        // mixed-rates (24 into 30000/1001)
        let mut f = facts();
        f.source_fps = [24, 1];
        f.sequence_fps = [30000, 1001];
        assert_eq!(f.check(&SafetyOp::PreciseEcWrite { clip: "7".into() }).unwrap_err().code, "UNSUPPORTED_MAPPING");
        // frame interpolation
        let mut f = facts();
        f.time_interpolation = "OpticalFlow".into();
        assert_eq!(f.check(&SafetyOp::BoundEdit { clip: "7".into() }).unwrap_err().code, "UNSUPPORTED_MAPPING");
        // non-square PAR (T11: 4:3)
        let mut f = facts();
        f.sequence_par = [4, 3];
        assert_eq!(f.check(&SafetyOp::PreciseEcWrite { clip: "7".into() }).unwrap_err().code, "UNSUPPORTED_MAPPING");
        // transitions
        let mut f = facts();
        f.transitions_overlapping = 1;
        assert_eq!(f.check(&SafetyOp::BoundEdit { clip: "7".into() }).unwrap_err().code, "IMPACT_OUT_OF_SCOPE");
        // nested sequences
        let mut f = facts();
        f.nested_sequence = true;
        assert_eq!(f.check(&SafetyOp::PreciseEcWrite { clip: "7".into() }).unwrap_err().code, "UNSUPPORTED_MAPPING");
        // whole-shot replacement (T12)
        let f = facts();
        assert_eq!(f.check(&SafetyOp::WholeShotReplace { clip: "7".into() }).unwrap_err().code, "UNSUPPORTED_MAPPING");
        // multicam
        let mut f = facts();
        f.multicam = true;
        assert_eq!(f.check(&SafetyOp::BoundEdit { clip: "7".into() }).unwrap_err().code, "UNSUPPORTED_MAPPING");
        // source-sample time misuse
        let mut f = facts();
        f.requested_time_domain = "source_sample".into();
        assert_eq!(f.check(&SafetyOp::PreciseEcWrite { clip: "7".into() }).unwrap_err().code, "SOURCE_SAMPLE_TIME_MISUSE");
        // insufficient handles: the exact missing count is named
        let f = facts();
        let e = f.check(&SafetyOp::Extend { clip: "7".into(), frames: 20 }).unwrap_err();
        assert_eq!(e.code, "INSUFFICIENT_HANDLES");
        assert!(e.reason.contains("8 frame(s) missing"), "{}", e.reason);
    }
}
