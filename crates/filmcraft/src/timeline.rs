//! The coordinated timeline viewer model (D04-02): one previewer for the whole film and the
//! bound composition, built on the shared [`effectcraft_viewer`] state (`ViewTransform`,
//! `PlaybackState`) — shot boundaries, in/out points, track candidates and the Whole-Film /
//! Comp mode toggle live here; the presented frame binds to the joint revision, the sequence
//! Tick, the clip instance and the media fingerprint.
//!
//! Keyboard and Agent share one plan type: [`TimelinePlan`]. Both entry points
//! ([`CoordinatedTimeline::plan_from_keyboard`], [`CoordinatedTimeline::plan_from_agent`])
//! produce the *same* value for the same intent, so replaying either on clean twin copies yields
//! identical cuts (T02/T07). [`CoordinatedTimeline::preview`] lists the real per-track changes,
//! markers and linked groups before anything is applied, and refuses up front what the worker
//! would refuse (locked tracks, locked linked partners).

use std::collections::BTreeMap;

use effectcraft_viewer::{PlaybackState, ViewTransform};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::binding::{BindingRecord, Manifest};
use crate::d04::{D04Refusal, boundary};

/// One shot of the rough cut: the sequence range a clip occupies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shot {
    /// The vector role when the clip came from one (`A`, `B`, `C`), else the clip id.
    pub role: String,
    pub start_frame: i64,
    pub end_frame: i64,
    pub clip: String,
    pub track: String,
}

/// A track the timeline can place work on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackCandidate {
    pub id: String,
    pub kind: String,
    pub locked: bool,
    pub enabled: bool,
    /// The track's occupied range, frames.
    pub in_frame: i64,
    pub out_frame: i64,
}

/// Which clip a resolved frame belongs to (all ids decimal strings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipInstance {
    pub sequence: String,
    pub track: String,
    pub clip: String,
    pub item: String,
}

/// What the timeline resolves one sequence frame to — **data only**: zoom, proxy scale and
/// device pixel ratio never enter this computation (T02: they change the view, not the cut).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedFrame {
    pub frame: i64,
    pub clip: Option<ClipInstance>,
    pub role: Option<String>,
    pub source_frame: Option<i64>,
    /// The bound composition's frame, when the clip carries a binding.
    pub comp_frame: Option<i64>,
}

/// The presented-frame binding (requirements §3): joint revision + sequence Tick + clip
/// instance + media fingerprint, all decimal strings at the boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresentedFrame {
    pub joint_revision: String,
    pub sequence_tick: String,
    pub frame: i64,
    pub clip: Option<ClipInstance>,
    pub media_fingerprint: Option<String>,
}

/// A timeline plan — the one type keyboard and Agent produce.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum TimelinePlan {
    /// Cut a clip at a sequence frame.
    Split { clip: String, frame: i64 },
    /// Trim a clip's head/tail by a frame count.
    Trim { clip: String, edge: String, frames: i64 },
    /// Move a clip to a frame.
    Move { clip: String, frame: i64 },
    /// Lift (gap delete) an inclusive frame range.
    Lift { in_frame: i64, out_frame_inclusive: i64 },
    /// Ripple delete (gap close) an inclusive frame range.
    RippleDelete { in_frame: i64, out_frame_inclusive: i64 },
}

/// The structured preview: the real per-track changes, markers and linked groups a plan would
/// cause, plus any up-front refusal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructuredPreview {
    pub plan: TimelinePlan,
    pub affected_tracks: Vec<TrackRef>,
    pub markers: Vec<MarkerRef>,
    pub linked_groups: Vec<LinkGroupRef>,
    pub changes: Vec<Value>,
    pub refusal: Option<D04Refusal>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackRef {
    pub id: String,
    pub kind: String,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkerRef {
    pub id: String,
    pub start_frame: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkGroupRef {
    pub key: String,
    pub members: Vec<String>,
    pub locked: bool,
}

/// One clip as the timeline sees it (from the worker snapshot).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ClipRecord {
    instance: ClipInstance,
    role: Option<String>,
    track_id: String,
    track_kind: String,
    track_locked: bool,
    start_frame: i64,
    duration_frames: i64,
    source_in_frame: i64,
    speed: f64,
    reverse: bool,
    link: Option<String>,
    group: Option<String>,
}

/// The coordinated timeline: shared viewer state + the FC snapshot facts + the bindings.
pub struct CoordinatedTimeline {
    playback: PlaybackState,
    view: ViewTransform,
    mode: Mode,
    joint_revision: u64,
    fps: [i64; 2],
    clips: Vec<ClipRecord>,
    markers: Vec<(String, i64, String)>,
    tracks: Vec<TrackCandidate>,
    shots: Vec<Shot>,
    bindings: Vec<BindingRecord>,
    media_fingerprints: BTreeMap<String, String>,
}

/// The presentation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// The whole film: clips resolve through the FC sequence.
    WholeFilm,
    /// The bound composition: frames resolve through the binding into EC comp frames.
    Comp,
}

impl CoordinatedTimeline {
    /// Build from the worker snapshot + manifest + fingerprints (item id → `sha256:`).
    pub fn from_snapshot(snapshot: &Value, manifest: &Manifest, joint_revision: u64, media_fingerprints: BTreeMap<String, String>) -> Result<Self, String> {
        let sequence = snapshot["sequences"].as_array().and_then(|a| a.first().cloned()).ok_or_else(|| "the snapshot carries no sequence".to_string())?;
        let fps = [sequence["settings"]["fps"][0].as_i64().unwrap_or(30), sequence["settings"]["fps"][1].as_i64().unwrap_or(1)];
        let total_frames = sequence["frames"].as_i64().unwrap_or(0);
        let tick_per_frame = 254_016_000_000i128 * fps[1] as i128 / fps[0] as i128;
        let to_frame = |tick: &Value| tick.as_str().and_then(|s| s.parse::<i128>().ok()).map(|t| (t / tick_per_frame) as i64).unwrap_or(0);
        let mut clips = Vec::new();
        let mut tracks = Vec::new();
        let mut shots = Vec::new();
        for kind in ["video_tracks", "audio_tracks"] {
            let Some(list) = sequence[kind].as_array() else { continue };
            for track in list {
                let track_id = track["id"].as_str().unwrap_or_default().to_string();
                let items = track["items"].as_array().cloned().unwrap_or_default();
                let in_frame = items.iter().map(|i| to_frame(&i["start"])).min().unwrap_or(0);
                let out_frame = items.iter().map(|i| to_frame(&i["start"]) + to_frame(&i["duration"])).max().unwrap_or(0);
                tracks.push(TrackCandidate {
                    id: track_id.clone(),
                    kind: track["kind"].as_str().unwrap_or_default().to_string(),
                    locked: track["locked"].as_bool().unwrap_or(false),
                    enabled: track["enabled"].as_bool().unwrap_or(true),
                    in_frame,
                    out_frame,
                });
                for item in &items {
                    let start = to_frame(&item["start"]);
                    let duration = to_frame(&item["duration"]);
                    let rec = ClipRecord {
                        instance: ClipInstance {
                            sequence: sequence["id"].as_str().unwrap_or_default().to_string(),
                            track: track_id.clone(),
                            clip: item["id"].as_str().unwrap_or_default().to_string(),
                            item: item["item"].as_str().unwrap_or_default().to_string(),
                        },
                        role: None,
                        track_id: track_id.clone(),
                        track_kind: track["kind"].as_str().unwrap_or_default().to_string(),
                        track_locked: track["locked"].as_bool().unwrap_or(false),
                        start_frame: start,
                        duration_frames: duration,
                        source_in_frame: to_frame(&item["source_in"]),
                        speed: item["speed"].as_f64().unwrap_or(1.0),
                        reverse: item["reverse"].as_bool().unwrap_or(false),
                        link: item["link"].as_str().map(str::to_string),
                        group: item["group"].as_str().map(str::to_string),
                    };
                    if kind == "video_tracks" {
                        shots.push(Shot {
                            role: format!("clip-{}", rec.instance.clip),
                            start_frame: start,
                            end_frame: start + duration,
                            clip: rec.instance.clip.clone(),
                            track: track_id.clone(),
                        });
                    }
                    clips.push(rec);
                }
            }
        }
        // Resolve the vector roles (A/B/C) from the assembly answer when present.
        if let Some(obj) = snapshot.get("roles").and_then(Value::as_object) {
            for (role, clip) in obj {
                let Some(clip_id) = clip.as_str() else { continue };
                if let Some(rec) = clips.iter_mut().find(|c| c.instance.clip == clip_id) {
                    rec.role = Some(role.clone());
                }
                if let Some(shot) = shots.iter_mut().find(|s| s.clip == clip_id) {
                    shot.role = role.clone();
                }
            }
        }
        shots.sort_by_key(|s| s.start_frame);
        let markers = sequence["markers"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|m| (m["id"].as_str().unwrap_or_default().to_string(), to_frame(&m["start"]), m["name"].as_str().unwrap_or_default().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let playback = PlaybackState::new(fps[0] as f64, 0, total_frames.max(1)).ok_or_else(|| "the playback state cannot be built".to_string())?;
        Ok(CoordinatedTimeline {
            playback,
            view: ViewTransform::default(),
            mode: Mode::WholeFilm,
            joint_revision,
            fps,
            clips,
            markers,
            tracks,
            shots,
            bindings: manifest.bindings.clone(),
            media_fingerprints,
        })
    }

    /// The shared viewer state (read access for the presentation layer).
    pub fn playback(&self) -> &PlaybackState {
        &self.playback
    }

    pub fn playback_mut(&mut self) -> &mut PlaybackState {
        &mut self.playback
    }

    pub fn view(&self) -> &ViewTransform {
        &self.view
    }

    pub fn view_mut(&mut self) -> &mut ViewTransform {
        &mut self.view
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Toggle Whole-Film ↔ Comp.
    pub fn toggle_mode(&mut self) -> Mode {
        self.mode = match self.mode {
            Mode::WholeFilm => Mode::Comp,
            Mode::Comp => Mode::WholeFilm,
        };
        self.mode
    }

    pub fn set_joint_revision(&mut self, revision: u64) {
        self.joint_revision = revision;
    }

    pub fn joint_revision(&self) -> String {
        self.joint_revision.to_string()
    }

    pub fn fps(&self) -> [i64; 2] {
        self.fps
    }

    /// The shot boundaries (cut list) of the rough cut.
    pub fn shots(&self) -> &[Shot] {
        &self.shots
    }

    /// The track candidates with their occupied ranges.
    pub fn tracks(&self) -> &[TrackCandidate] {
        &self.tracks
    }

    /// Resolve one sequence frame to its clip, source frame and (when bound) comp frame.
    /// View state never enters: zoom, proxy scale and DPR change the picture, not the cut.
    pub fn resolve(&self, frame: i64) -> ResolvedFrame {
        let clip = self.clips.iter().find(|c| c.track_kind == "video" && frame >= c.start_frame && frame < c.start_frame + c.duration_frames).cloned();
        let Some(clip) = clip else {
            return ResolvedFrame { frame, clip: None, role: None, source_frame: None, comp_frame: None };
        };
        let rel = (frame - clip.start_frame) as f64;
        let source_frame = if clip.reverse {
            (clip.source_in_frame as f64 + clip.duration_frames as f64 - rel * clip.speed.abs() - 1.0).floor() as i64
        } else {
            (clip.source_in_frame as f64 + rel * clip.speed.abs()).floor() as i64
        };
        let binding = self.bindings.iter().find(|b| b.source.clip == clip.instance.clip);
        let comp_frame = match (binding, self.mode) {
            (Some(b), _) => b.source_frame_at(frame).map(|s| s - b.ec.comp_origin),
            _ => None,
        };
        ResolvedFrame { frame, clip: Some(clip.instance), role: clip.role, source_frame: Some(source_frame), comp_frame }
    }

    /// Bind a presented frame to the joint revision, sequence Tick, clip instance and media
    /// fingerprint (the requirements §3 "实际显示帧" row).
    pub fn presented(&self, frame: i64) -> PresentedFrame {
        let resolved = self.resolve(frame);
        let tick = frame_tick(frame, self.fps);
        let fingerprint = resolved.clip.as_ref().and_then(|c| self.media_fingerprints.get(&c.item).cloned());
        PresentedFrame { joint_revision: self.joint_revision.to_string(), sequence_tick: tick, frame, clip: resolved.clip, media_fingerprint: fingerprint }
    }

    /// The keyboard entry point: a key action on the selected clip (lift and ripple delete
    /// carry the marked half-open range `[start, end)`, whose FC marks are inclusive: the out
    /// frame is `end − 1`).
    pub fn plan_from_keyboard(&self, key: KeyboardKey, clip: &str, frame: i64) -> TimelinePlan {
        match key {
            KeyboardKey::Split => TimelinePlan::Split { clip: clip.to_string(), frame },
            KeyboardKey::TrimIn(frames) => TimelinePlan::Trim { clip: clip.to_string(), edge: "in".into(), frames },
            KeyboardKey::TrimOut(frames) => TimelinePlan::Trim { clip: clip.to_string(), edge: "out".into(), frames },
            KeyboardKey::Move => TimelinePlan::Move { clip: clip.to_string(), frame },
            KeyboardKey::Lift(start, end) => TimelinePlan::Lift { in_frame: start, out_frame_inclusive: fc_out_inclusive(end) },
            KeyboardKey::RippleDelete(start, end) => TimelinePlan::RippleDelete { in_frame: start, out_frame_inclusive: fc_out_inclusive(end) },
        }
    }

    /// The Agent entry point: the same plans from a decimal-string JSON command. The two entry
    /// points produce identical values for identical intent (T02: 人机剪点相同).
    pub fn plan_from_agent(&self, command: &Value) -> Result<TimelinePlan, String> {
        let op = command["op"].as_str().ok_or_else(|| "the agent command names no op".to_string())?;
        let clip = command.get("clip").and_then(Value::as_str).unwrap_or_default().to_string();
        let frame = command.get("frame").and_then(Value::as_str).map(|s| s.parse::<i64>().map_err(|e| format!("frame: {e}"))).transpose()?.unwrap_or(0);
        let plan = match op {
            "split" => TimelinePlan::Split { clip, frame },
            "trim" => {
                let edge = command["edge"].as_str().ok_or_else(|| "the trim command names no edge".to_string())?;
                let frames =
                    command["frames"].as_str().and_then(|s| s.parse::<i64>().ok()).ok_or_else(|| "the trim command carries no frame count".to_string())?;
                TimelinePlan::Trim { clip, edge: edge.to_string(), frames }
            }
            "move" => TimelinePlan::Move { clip, frame },
            "lift" => {
                let (start, out_inclusive) = agent_range(command)?;
                TimelinePlan::Lift { in_frame: start, out_frame_inclusive: out_inclusive }
            }
            "rippleDelete" => {
                let (start, out_inclusive) = agent_range(command)?;
                TimelinePlan::RippleDelete { in_frame: start, out_frame_inclusive: out_inclusive }
            }
            other => return Err(format!("the agent command `{other}` is not a timeline op")),
        };
        Ok(plan)
    }

    /// The structured preview: real per-track changes, markers and linked groups, plus the
    /// up-front refusal when the worker would refuse (locked track / locked linked partner).
    pub fn preview(&self, plan: &TimelinePlan) -> StructuredPreview {
        let mut affected: Vec<TrackRef> = Vec::new();
        let mut changes: Vec<Value> = Vec::new();
        let mut refusal = None;
        let range = match plan {
            TimelinePlan::Split { clip, frame } => {
                changes.push(json!({"clip": clip, "action": "split", "at_frame": frame}));
                (*frame, *frame)
            }
            TimelinePlan::Trim { clip, edge, frames } => {
                changes.push(json!({"clip": clip, "action": "trim", "edge": edge, "frames": frames}));
                (0, 0)
            }
            TimelinePlan::Move { clip, frame } => {
                changes.push(json!({"clip": clip, "action": "move", "to_frame": frame}));
                (*frame, *frame)
            }
            TimelinePlan::Lift { in_frame, out_frame_inclusive } | TimelinePlan::RippleDelete { in_frame, out_frame_inclusive } => {
                let ripple = matches!(plan, TimelinePlan::RippleDelete { .. });
                changes.push(json!({"action": if ripple { "rippleDelete" } else { "lift" }, "in_frame": in_frame, "out_frame_inclusive": out_frame_inclusive}));
                (*in_frame, *out_frame_inclusive)
            }
        };
        // Affected tracks + up-front lock refusals.
        for track in &self.tracks {
            let touching = match plan {
                TimelinePlan::Split { clip, .. } | TimelinePlan::Trim { clip, .. } | TimelinePlan::Move { clip, .. } => {
                    self.clips.iter().any(|c| c.track_id == track.id && c.instance.clip == *clip)
                }
                TimelinePlan::Lift { .. } | TimelinePlan::RippleDelete { .. } => {
                    self.clips.iter().any(|c| c.track_id == track.id && c.start_frame < range.1 + 1 && range.0 < c.start_frame + c.duration_frames)
                }
            };
            if touching {
                affected.push(TrackRef { id: track.id.clone(), kind: track.kind.clone(), locked: track.locked });
                if track.locked && refusal.is_none() {
                    refusal = Some(
                        D04Refusal::new("LOCKED_TRACK", &track.id, "a locked track is touched by this plan: the whole operation would be refused")
                            .with_actions(&["unlock_the_track", "cancel"]),
                    );
                }
            }
        }
        // Linked groups whose members are touched, with their lock state.
        let touched_clips: Vec<&ClipRecord> = match plan {
            TimelinePlan::Split { clip, .. } | TimelinePlan::Trim { clip, .. } | TimelinePlan::Move { clip, .. } => {
                self.clips.iter().filter(|c| c.instance.clip == *clip).collect()
            }
            _ => self.clips.iter().filter(|c| c.start_frame < range.1 + 1 && range.0 < c.start_frame + c.duration_frames).collect(),
        };
        let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for c in &touched_clips {
            for key in [c.link.clone(), c.group.clone()].into_iter().flatten() {
                groups.entry(key).or_default().push(c.instance.clip.clone());
            }
        }
        let mut linked_groups = Vec::new();
        for (key, members) in &groups {
            let locked = self.clips.iter().any(|c| (c.link.as_deref() == Some(key.as_str()) || c.group.as_deref() == Some(key.as_str())) && c.track_locked);
            linked_groups.push(LinkGroupRef { key: key.clone(), members: members.clone(), locked });
            if locked && refusal.is_none() {
                refusal = Some(
                    D04Refusal::new("LOCKED_LINKED_TRACK", key, "a locked track holds a linked partner: the whole operation would be refused")
                        .with_actions(&["unlock_the_track", "cancel"]),
                );
            }
        }
        // Markers inside the touched range.
        let markers = self
            .markers
            .iter()
            .filter(|(_, start, _)| match plan {
                TimelinePlan::Lift { in_frame, out_frame_inclusive } | TimelinePlan::RippleDelete { in_frame, out_frame_inclusive } => {
                    *start >= *in_frame && *start <= *out_frame_inclusive
                }
                _ => true,
            })
            .map(|(id, start, name)| MarkerRef { id: id.clone(), start_frame: *start, name: name.clone() })
            .collect();
        StructuredPreview { plan: plan.clone(), affected_tracks: affected, markers, linked_groups, changes, refusal }
    }

    /// Translate a plan into the worker operations it applies as (op name + params).
    pub fn worker_ops(&self, plan: &TimelinePlan, sequence: &str, generation: &str) -> Vec<(String, Value)> {
        let params = match plan {
            TimelinePlan::Split { clip, frame } => {
                json!({"sequence": sequence, "clip": clip, "time": frame_tick(*frame, self.fps), "expect_generation": generation})
            }
            TimelinePlan::Trim { clip, edge, frames } => {
                json!({"sequence": sequence, "clip": clip, "edge": edge, "frames": frames, "expect_generation": generation})
            }
            TimelinePlan::Move { clip, frame } => json!({"sequence": sequence, "clip": clip, "frame": frame, "expect_generation": generation}),
            TimelinePlan::Lift { in_frame, out_frame_inclusive } => {
                json!({"sequence": sequence, "in_frame": in_frame, "out_frame_inclusive": out_frame_inclusive, "expect_generation": generation})
            }
            TimelinePlan::RippleDelete { in_frame, out_frame_inclusive } => {
                json!({"sequence": sequence, "in_frame": in_frame, "out_frame_inclusive": out_frame_inclusive, "expect_generation": generation})
            }
        };
        vec![(plan_op_name(plan).to_string(), params)]
    }
}

/// The keyboard's physical keys (the shared entry point's input).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum KeyboardKey {
    Split,
    TrimIn(i64),
    TrimOut(i64),
    Move,
    /// Lift (gap delete) over the marked half-open range.
    Lift(i64, i64),
    /// Ripple delete over the marked half-open range.
    RippleDelete(i64, i64),
}

/// The FC inclusive-tail mapping: a half-open external range `[start, end)` becomes FC marks
/// `in = start`, `out = end − 1` (the `in_out_range` +1-frame convention, §4.1): `[120,180)` →
/// in 120, out 179, 60 frames.
pub fn fc_out_inclusive(half_open_end: i64) -> i64 {
    half_open_end - 1
}

/// The half-open range an inclusive FC mark pair covers.
pub fn fc_range_frames(in_frame: i64, out_frame_inclusive: i64) -> i64 {
    out_frame_inclusive - in_frame + 1
}

/// The agent's marked range is half-open `[in_frame, out_frame)` like the keyboard's: the FC
/// marks it produces are inclusive (`out_frame − 1`), so both entry points yield identical plans.
fn agent_range(command: &Value) -> Result<(i64, i64), String> {
    let start = command["in_frame"].as_str().and_then(|s| s.parse::<i64>().ok()).ok_or_else(|| "the range command carries no in_frame".to_string())?;
    let end = command["out_frame"].as_str().and_then(|s| s.parse::<i64>().ok()).ok_or_else(|| "the range command carries no out_frame".to_string())?;
    if end <= start {
        return Err(format!("the range [{start}, {end}) is empty or inverted"));
    }
    Ok((start, fc_out_inclusive(end)))
}

fn plan_op_name(plan: &TimelinePlan) -> &'static str {
    match plan {
        TimelinePlan::Split { .. } => "razor",
        TimelinePlan::Trim { .. } => "trim",
        TimelinePlan::Move { .. } => "move_clip",
        TimelinePlan::Lift { .. } => "lift",
        TimelinePlan::RippleDelete { .. } => "extract",
    }
}

fn frame_tick(frame: i64, fps: [i64; 2]) -> String {
    (frame as i128 * 254_016_000_000i128 * fps[1] as i128 / fps[0] as i128).to_string()
}

/// The boundary id helper re-exported for tests building plans.
pub fn decimal_id(value: u64) -> String {
    boundary::id_to_string(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inclusive_tail_maps_the_half_open_range_exactly() {
        assert_eq!(fc_out_inclusive(180), 179);
        assert_eq!(fc_range_frames(120, 179), 60);
    }

    #[test]
    fn keyboard_and_agent_produce_identical_plans() {
        // The timeline needs a snapshot; build a minimal one inline.
        let snapshot = json!({
            "generation": "1",
            "sequences": [{
                "id": "1", "name": "Main", "frames": 240,
                "settings": {"fps": [30, 1]},
                "video_tracks": [{"id": "2", "kind": "video", "locked": false, "enabled": true, "items": [
                    {"id": "3", "item": "4", "start": "0", "duration": "762048000000", "source_in": "254016000000", "speed": 1.0, "reverse": false, "link": null, "group": null},
                    {"id": "5", "item": "4", "start": "762048000000", "duration": "1016064000000", "source_in": "254016000000", "speed": 1.0, "reverse": false, "link": "9", "group": null},
                    {"id": "6", "item": "7", "start": "1778112000000", "duration": "254016000000", "source_in": "0", "speed": 1.0, "reverse": false, "link": null, "group": null}
                ]}],
                "audio_tracks": [], "markers": [], "caption_tracks": []
            }]
        });
        let manifest = Manifest::new();
        let mut tl = CoordinatedTimeline::from_snapshot(&snapshot, &manifest, 3, BTreeMap::new()).unwrap();
        // Frames 36 and 126 both resolve to source 66 — distinct clips, same picture frame.
        let a = tl.resolve(36);
        let b = tl.resolve(126);
        assert_eq!(a.source_frame, Some(66));
        assert_eq!(b.source_frame, Some(66));
        assert_ne!(a.clip.as_ref().unwrap().clip, b.clip.as_ref().unwrap().clip);
        // View changes never move the resolution.
        tl.view_mut().zoom = 2.5;
        tl.view_mut().dpr = 3.0;
        tl.playback_mut().set_proxy_scale(0.25);
        assert_eq!(tl.resolve(36), a);
        assert_eq!(tl.resolve(126), b);
        // Keyboard and Agent agree on every plan shape.
        let kb = tl.plan_from_keyboard(KeyboardKey::Split, "5", 150);
        let agent = tl.plan_from_agent(&json!({"op": "split", "clip": "5", "frame": "150"})).unwrap();
        assert_eq!(kb, agent);
        let kb = tl.plan_from_keyboard(KeyboardKey::Lift(120, 180), "5", 0);
        let agent = tl.plan_from_agent(&json!({"op": "lift", "in_frame": "120", "out_frame": "180"})).unwrap();
        assert_eq!(kb, agent);
        assert_eq!(kb, TimelinePlan::Lift { in_frame: 120, out_frame_inclusive: 179 });
        // The presented frame binds revision + tick + instance + fingerprint.
        tl.set_joint_revision(9);
        let presented = tl.presented(126);
        assert_eq!(presented.joint_revision, "9");
        assert_eq!(presented.sequence_tick, "1066867200000");
        assert_eq!(presented.clip.as_ref().unwrap().clip, b.clip.as_ref().unwrap().clip);
    }

    #[test]
    fn preview_lists_tracks_markers_groups_and_refuses_locked_work() {
        let snapshot = json!({
            "generation": "1",
            "sequences": [{
                "id": "1", "name": "Main", "frames": 240,
                "settings": {"fps": [30, 1]},
                "video_tracks": [{"id": "2", "kind": "video", "locked": true, "enabled": true, "items": [
                    {"id": "3", "item": "4", "start": "0", "duration": "2032128000000", "source_in": "0", "speed": 1.0, "reverse": false, "link": "9", "group": null}
                ]}],
                "audio_tracks": [{"id": "8", "kind": "audio", "locked": false, "enabled": true, "items": [
                    {"id": "10", "item": "11", "start": "0", "duration": "2032128000000", "source_in": "0", "speed": 1.0, "reverse": false, "link": "9", "group": null}
                ]}],
                "markers": [{"id": "20", "start": "1016064000000", "name": "cut-1"}],
                "caption_tracks": []
            }]
        });
        let tl = CoordinatedTimeline::from_snapshot(&snapshot, &Manifest::new(), 1, BTreeMap::new()).unwrap();
        let plan = TimelinePlan::RippleDelete { in_frame: 120, out_frame_inclusive: 179 };
        let preview = tl.preview(&plan);
        assert_eq!(preview.affected_tracks.len(), 2);
        assert!(preview.affected_tracks.iter().any(|t| t.locked));
        assert_eq!(preview.markers.len(), 1);
        assert!(preview.linked_groups.iter().any(|g| g.key == "9" && g.locked));
        assert!(preview.refusal.is_some(), "the locked track must refuse up front");
        assert_eq!(preview.refusal.as_ref().unwrap().code, "LOCKED_TRACK");
    }
}
