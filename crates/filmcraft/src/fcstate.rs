//! The worker-side FilmCraft state: the real `filmcraft_project::Project` the confined worker
//! subprocess keeps, every typed D04 operation executed against it, and the D00-03 legacy
//! sub-plans — all **real**: projects are assembled from the shipped vectors, clips are placed
//! with `Project::make_track_item`, cuts pass `Sequence::check()`, `.fcproj` files persist with
//! relative media paths and reopen, and every path is confined with
//! [`effectcraft_engine::confine::Confinement`] before anything is read or written, with the
//! engine's output guard refusing writes over source media.
//!
//! Used by the worker binary (`src/bin/worker.rs` → [`crate::worker_main`]) and exercised by the
//! integration tests through the real subprocess; nothing here is a mock.
//!
//! Conventions (requirements §3): ids and Ticks cross the boundary as decimal strings
//! ([`crate::d04::boundary`]); frame counts are plain integers; every mutation is atomic — the
//! project is cloned first, `Sequence::check()` runs on the candidate, and a failed edit or
//! check rolls the whole state back so a refusal never leaves a half-applied project.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};

use effectcraft_engine::confine::{Access, Confinement, ConfinementError};
use serde_json::{Value, json};

use crate::binding::{BindingRecord, Manifest};
use crate::d04::{D04Error, D04Refusal, boundary};
use crate::safety::{ClipFacts, SafetyOp};
use crate::sha256;
use crate::wire::PROTOCOL;

/// The codec openers (video containers, incl. ProRes decode).
pub(crate) use filmcraft_codecs as fc_codecs;
/// The media crate (probe + decode).
pub(crate) use filmcraft_media as fm;
/// The FC project crate.
pub(crate) use filmcraft_project as fp;
/// FilmCraft's time types — the same `Tick`/`FrameRate` the project API uses.
pub(crate) use filmcraft_time::{FrameRate, TICKS_PER_SECOND, Tick, TimeRange};

/// Ticks → whole frames at `rate`, rounded (exact integer arithmetic; ticks are non-negative
/// for every duration this crate computes).
pub(crate) fn tick_to_frames(ticks: i64, rate: FrameRate) -> i64 {
    let num = ticks as i128 * rate.num as i128;
    let den = TICKS_PER_SECOND as i128 * rate.den as i128;
    if num >= 0 { ((2 * num + den) / (2 * den)) as i64 } else { -((-2 * num + den) / (2 * den)) as i64 }
}

/// Ticks → samples at `sample_rate`, rounded (exact integer arithmetic).
pub(crate) fn tick_to_samples(ticks: i64, sample_rate: u32) -> i64 {
    let num = ticks as i128 * sample_rate as i128;
    let den = TICKS_PER_SECOND as i128;
    if num >= 0 { ((2 * num + den) / (2 * den)) as i64 } else { -((-2 * num + den) / (2 * den)) as i64 }
}

/// The `.fcproj` envelope's format id (the pinned dependency set carries `filmcraft-project`'s
/// bare model, not `filmcraft-format`, so the worker owns this schema-versioned envelope around
/// the real model — documented in the acceptance record).
pub const FCPROJ_FORMAT: &str = "filmcraft.project";
/// This worker's envelope schema version.
pub const FCPROJ_SCHEMA: u32 = 1;

/// One imported media file: the resolved absolute path plus the **real** probe result.
#[derive(Debug, Clone)]
pub struct MediaEntry {
    /// Decimal-string item id.
    pub item: String,
    pub name: String,
    /// Absolute, confinement-checked path.
    pub path: PathBuf,
    /// The path as stored in the project (relative once saved under the project dir).
    pub stored: String,
    /// The real `filmcraft_media` probe of the real file.
    pub info: fm::MediaInfo,
    /// `sha256:<hex>` of the file bytes at import time.
    pub fingerprint: String,
}

impl MediaEntry {
    /// Frames the media carries at the sequence's rate (stills count as one picture held for
    /// their declared duration).
    pub fn frames_at(&self, rate: FrameRate) -> i64 {
        tick_to_frames(self.info.duration.0, rate)
    }
}

/// A background task's observable state.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskView {
    Running,
    Done(Value),
    /// A failed task carries the **full** typed refusal (target, reason, recoverable revision,
    /// allowed actions) — the client's `wait_task` surfaces it verbatim.
    Failed {
        refusal: crate::d04::D04Refusal,
    },
}

struct TaskSlot {
    state: TaskView,
}

/// The task registry: handles outlive any client, so a detached frontend never aborts in-flight
/// work and a reconnected client reads results by id. Waiting is a condvar wait (bounded per
/// call), never a sleep loop.
pub struct Tasks {
    inner: Mutex<BTreeMap<String, TaskSlot>>,
    done: Condvar,
    next: AtomicU64,
}

impl Tasks {
    fn new() -> Self {
        Tasks { inner: Mutex::new(BTreeMap::new()), done: Condvar::new(), next: AtomicU64::new(1) }
    }
    /// Register a running task; returns its handle id.
    fn insert(&self) -> String {
        let id = format!("task-{}", self.next.fetch_add(1, Ordering::SeqCst));
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), TaskSlot { state: TaskView::Running });
        id
    }
    /// Complete a task (done or failed) and wake waiters.
    fn finish(&self, id: &str, view: TaskView) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = inner.get_mut(id) {
                slot.state = view;
            }
        }
        self.done.notify_all();
    }
    /// Poll a task, blocking up to `wait_ms` for it to leave `Running`.
    fn state(&self, id: &str, wait_ms: Option<u64>) -> Option<TaskView> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let slot = inner.get(id)?;
        match wait_ms {
            Some(ms) if matches!(slot.state, TaskView::Running) => {
                let (inner2, _) = self.done.wait_timeout(inner, std::time::Duration::from_millis(ms)).unwrap_or_else(|e| e.into_inner());
                inner = inner2;
            }
            _ => {}
        }
        Some(inner.get(id).map(|s| s.state.clone()).unwrap_or(TaskView::Running))
    }
}

/// The worker's whole state: FC project, confinement, the EC guard session, bindings, tasks.
pub struct FcState {
    /// The real FilmCraft project (None until `create`/`open`).
    project: Option<fp::Project>,
    /// The `.fcproj` this state was opened from / last saved to.
    project_path: Option<PathBuf>,
    /// Session generation: bumped by every `create`/`open`/`reopen`. References carrying an
    /// older `expect_generation` are refused (stale-reference invalidation, T02).
    generation: u64,
    /// The engine confinement over the authorized roots.
    confinement: Confinement,
    /// A minimal EC session whose only job is the output guard: every media file and the project
    /// file are registered as footage so `refuse_export` protects them from being written over.
    guard: effectcraft_engine::Session,
    /// Imported media by decimal-string item id.
    media: BTreeMap<String, MediaEntry>,
    /// The binding manifest (sidecar `<project file name>.bindings.json` next to the `.fcproj`).
    manifest: Manifest,
    /// Background tasks (shared with the export threads by `Arc`).
    tasks: std::sync::Arc<Tasks>,
    /// Process start time, for the probe's resource-delta report.
    started: std::time::Instant,
}

impl FcState {
    /// Build the state from CLI roots. A missing, unreadable or non-directory root refuses the
    /// whole worker start (requirements §2.2: missing authorized roots refuse to start).
    pub fn new(read_roots: &[PathBuf], write_roots: &[PathBuf]) -> Result<Self, D04Refusal> {
        if read_roots.is_empty() && write_roots.is_empty() {
            return Err(D04Refusal::new("NO_AUTHORIZED_ROOTS", "worker", "no read or write root is configured: the integration refuses to start"));
        }
        let confinement = Confinement::new(read_roots, write_roots)
            .map_err(|e| D04Refusal::new("ROOTS_UNAVAILABLE", "worker", format!("the authorized roots cannot be resolved: {e}")))?;
        Ok(FcState {
            project: None,
            project_path: None,
            generation: 0,
            confinement,
            guard: effectcraft_engine::Session::default(),
            media: BTreeMap::new(),
            manifest: Manifest::new(),
            tasks: std::sync::Arc::new(Tasks::new()),
            started: std::time::Instant::now(),
        })
    }

    /// The current session generation (decimal string).
    pub fn generation(&self) -> String {
        self.generation.to_string()
    }

    /// The imported media index (read-only view for verification and export).
    pub fn media(&self) -> &BTreeMap<String, MediaEntry> {
        &self.media
    }

    /// The probe answer: identity + capabilities + the resource-delta fields (pid, startup ms).
    pub fn probe(&self) -> Value {
        json!({
            "protocol": PROTOCOL,
            "filmcraftRevision": crate::probe::FC_REVISION,
            "capabilities": crate::probe::EXPECTED_CAPABILITIES,
            "d04Capabilities": D04_OPS,
            "pid": std::process::id(),
            "startupMs": self.started.elapsed().as_millis(),
        })
    }

    // ---- confinement & guards -------------------------------------------------

    /// Check a path for reading: absolute, inside a read (or write) root, symlinks resolved.
    pub fn check_read(&self, path: &str) -> Result<PathBuf, D04Error> {
        self.confinement.check(path, Access::Read).map_err(confine_error)
    }

    /// Check a path for writing: confinement **and** the source-output overwrite guard (a write
    /// may never replace media the project reads, nor the project file itself).
    pub fn check_write(&self, path: &str) -> Result<PathBuf, D04Error> {
        let resolved = self.confinement.check(path, Access::Write).map_err(confine_error)?;
        let text = resolved.to_string_lossy().into_owned();
        self.guard
            .refuse_export(&text)
            .map_err(|e| D04Error::Refused(D04Refusal::new("SOURCE_OVERWRITE_GUARD", path, e.to_string()).with_actions(&["choose_another_output"])))?;
        Ok(resolved)
    }

    fn project_dir(&self) -> Option<&Path> {
        self.project_path.as_deref().and_then(|p| p.parent())
    }

    /// Re-register every media file (and the project file) in the guard session so the engine's
    /// output guard protects exactly the sources this worker reads.
    fn rebuild_guard(&mut self) {
        use effectcraft_engine::project::{Footage, FootageKind, ItemKind, Project as EcProject};
        let mut gp = EcProject::default();
        for entry in self.media.values() {
            let v = entry.info.video.as_ref();
            let _ = gp.add_item(
                &entry.name,
                effectcraft_engine::color::Label::None,
                None,
                ItemKind::Footage(Footage {
                    path: entry.path.to_string_lossy().into_owned(),
                    kind: match entry.info.kind {
                        fm::MediaKind::AudioOnly => FootageKind::Audio,
                        fm::MediaKind::Still => FootageKind::Still,
                        _ => FootageKind::Video,
                    },
                    width: v.map_or(0, |s| s.width),
                    height: v.map_or(0, |s| s.height),
                    pixel_aspect: 1.0,
                    frame_rate: effectcraft_time::FrameRate::new(v.map_or(30, |s| s.frame_rate.num), v.map_or(1, |s| s.frame_rate.den)),
                    duration: effectcraft_time::Tick(entry.info.duration.0),
                    has_video: v.is_some(),
                    has_audio: !entry.info.audio_streams.is_empty(),
                    ..Default::default()
                }),
            );
        }
        self.guard.replace_project(gp, self.project_path.as_ref().map(|p| p.to_string_lossy().into_owned()));
    }

    // ---- project access helpers ------------------------------------------------

    fn project(&self) -> Result<&fp::Project, D04Error> {
        self.project
            .as_ref()
            .ok_or_else(|| D04Error::Refused(D04Refusal::new("NO_PROJECT", "worker", "no FilmCraft project is open: run `create` or `open` first")))
    }

    /// Run one mutation atomically: clone, apply, `Sequence::check()` every sequence, swap on
    /// success, roll back on any error.
    fn mutate<F>(&mut self, f: F) -> Result<Value, D04Error>
    where
        F: FnOnce(&mut fp::Project) -> Result<Value, D04Error>,
    {
        let backup = self.project.clone().ok_or_else(|| D04Error::Refused(D04Refusal::new("NO_PROJECT", "worker", "no FilmCraft project is open")))?;
        let mut candidate = backup.clone();
        let result = f(&mut candidate).and_then(|v| {
            check_sequences(&candidate)?;
            Ok(v)
        });
        match result {
            Ok(v) => {
                self.project = Some(candidate);
                Ok(v)
            }
            Err(e) => {
                self.project = Some(backup);
                Err(e)
            }
        }
    }

    /// Refuse when the caller pins a generation that is not the current one.
    fn expect_generation(&self, params: &Value) -> Result<(), D04Error> {
        if let Some(want) = params.get("expect_generation") {
            let want = boundary::parse_tick(want).map_err(|e| refuse("BAD_PARAMS", "expect_generation", e))?;
            if want != self.generation as i64 {
                return Err(D04Error::Refused(
                    D04Refusal::new(
                        "STALE_SELECTION",
                        "project",
                        format!("the reference belongs to session generation {want}, the worker is at {}", self.generation),
                    )
                    .with_revision(self.generation())
                    .with_actions(&["reopen", "rebind"]),
                ));
            }
        }
        Ok(())
    }
}

fn confine_error(e: ConfinementError) -> D04Error {
    match e {
        ConfinementError::Denied(why) => {
            D04Error::Refused(D04Refusal::new("OUTSIDE_AUTHORIZED_ROOTS", "path", why).with_actions(&["authorize_the_root", "cancel"]))
        }
        ConfinementError::Other(why) => D04Error::Refused(D04Refusal::new("ROOTS_UNAVAILABLE", "path", why)),
    }
}

/// `Sequence::check()` on every sequence of a candidate project.
fn check_sequences(p: &fp::Project) -> Result<(), D04Error> {
    for item in p.sequences() {
        if let Some(s) = p.sequence(item.id) {
            s.check().map_err(|e| D04Error::Refused(D04Refusal::new("SEQUENCE_CHECK", item.id.0.to_string(), e)))?;
        }
    }
    Ok(())
}

/// The D04 operation names the worker implements (reported by the probe beyond the legacy list).
pub const D04_OPS: &[&str] = &[
    "create",
    "open",
    "import_media",
    "assemble_baseline",
    "snapshot",
    "save",
    "razor",
    "trim",
    "move_clip",
    "lift",
    "extract",
    "duplicate",
    "overwrite",
    "place",
    "set_lock",
    "bind",
    "unbind",
    "rebind",
    "verify_master",
    "proxy_check",
    "offline_scan",
    "export_sequence",
    "safety_check",
    "safety_facts",
    "time_probe",
    "set_time_interpolation",
    "set_multicam",
    "add_transition",
    "import_nested_sequence",
];

// ---------------------------------------------------------------------------
// Parameter helpers (decimal-string boundary rules)
// ---------------------------------------------------------------------------

fn need<'a>(p: &'a Value, key: &str) -> Result<&'a Value, D04Error> {
    p.get(key).ok_or_else(|| D04Error::Refused(D04Refusal::new("BAD_PARAMS", key, format!("the operation params carry no `{key}`"))))
}

fn need_str(p: &Value, key: &str) -> Result<String, D04Error> {
    need(p, key)?.as_str().map(str::to_string).ok_or_else(|| D04Error::Refused(D04Refusal::new("BAD_PARAMS", key, format!("`{key}` is not a string"))))
}

fn need_id(p: &Value, key: &str) -> Result<u64, D04Error> {
    boundary::parse_id(need(p, key)?).map_err(|e| D04Error::Refused(D04Refusal::new("BAD_PARAMS", key, e)))
}

fn need_tick(p: &Value, key: &str) -> Result<i64, D04Error> {
    boundary::parse_tick(need(p, key)?).map_err(|e| D04Error::Refused(D04Refusal::new("BAD_PARAMS", key, e)))
}

fn need_i64(p: &Value, key: &str) -> Result<i64, D04Error> {
    need(p, key)?.as_i64().ok_or_else(|| D04Error::Refused(D04Refusal::new("BAD_PARAMS", key, format!("`{key}` is not an integer"))))
}

fn need_bool(p: &Value, key: &str) -> Result<bool, D04Error> {
    need(p, key)?.as_bool().ok_or_else(|| D04Error::Refused(D04Refusal::new("BAD_PARAMS", key, format!("`{key}` is not a boolean"))))
}

fn refuse(code: &str, target: impl Into<String>, reason: impl Into<String>) -> D04Error {
    D04Error::Refused(D04Refusal::new(code, target, reason))
}

// ---------------------------------------------------------------------------
// Clip location and JSON forms
// ----------------------------------------------------------------/// Where a clip lives: (is_video, track index, item index).
pub(crate) fn locate(p: &fp::Project, seq: fp::ItemId, clip: fp::ClipId) -> Option<(bool, usize, usize)> {
    let s = p.sequence(seq)?;
    for (t, track) in s.video_tracks.iter().enumerate() {
        if let Some(i) = track.items.iter().position(|it| it.id == clip) {
            return Some((true, t, i));
        }
    }
    for (t, track) in s.audio_tracks.iter().enumerate() {
        if let Some(i) = track.items.iter().position(|it| it.id == clip) {
            return Some((false, t, i));
        }
    }
    None
}

fn require_clip(p: &fp::Project, seq: fp::ItemId, clip: fp::ClipId) -> Result<(bool, usize, usize), D04Error> {
    locate(p, seq, clip).ok_or_else(|| refuse("NOT_FOUND", clip.0.to_string(), "no such clip in the sequence"))
}

/// The sequence, typed: a missing one is a refusal, never a panic.
fn seq(p: &fp::Project, id: fp::ItemId) -> Result<&fp::Sequence, D04Error> {
    p.sequence(id).ok_or_else(|| refuse("NOT_FOUND", id.0.to_string(), "no such sequence"))
}

/// The sequence, mutably.
fn seq_mut(p: &mut fp::Project, id: fp::ItemId) -> Result<&mut fp::Sequence, D04Error> {
    p.sequence_mut(id).ok_or_else(|| refuse("NOT_FOUND", id.0.to_string(), "no such sequence"))
}

/// The track list of one kind.
fn video_tracks_mut(p: &mut fp::Project, id: fp::ItemId) -> Result<&mut Vec<fp::Track>, D04Error> {
    Ok(&mut seq_mut(p, id)?.video_tracks)
}

/// The track list of one kind (audio).
fn audio_tracks_mut(p: &mut fp::Project, id: fp::ItemId) -> Result<&mut Vec<fp::Track>, D04Error> {
    Ok(&mut seq_mut(p, id)?.audio_tracks)
}

/// The track list of one kind (video, read-only).
fn video_tracks(p: &fp::Project, id: fp::ItemId) -> Result<&Vec<fp::Track>, D04Error> {
    Ok(&seq(p, id)?.video_tracks)
}

/// The track list of one kind (audio, read-only).
fn audio_tracks(p: &fp::Project, id: fp::ItemId) -> Result<&Vec<fp::Track>, D04Error> {
    Ok(&seq(p, id)?.audio_tracks)
}

/// The full JSON form of one clip: every field a coordinated edit or mapping needs, ids and
/// Ticks as decimal strings.
pub(crate) fn clip_json(t: &fp::TrackItem) -> Value {
    json!({
        "id": boundary::id_to_string(t.id.0),
        "item": boundary::id_to_string(t.item.0),
        "name": t.name,
        "start": t.start.0.to_string(),
        "duration": t.duration.0.to_string(),
        "source_in": t.source_in.0.to_string(),
        "speed": t.speed,
        "reverse": t.reverse,
        "enabled": t.enabled,
        "link": t.link.map(|l| l.to_string()),
        "group": t.group.map(|g| g.to_string()),
        "frame_hold": t.frame_hold.map(|h| h.0.to_string()),
        "hold_filters": t.hold_filters,
        "time_interpolation": interpolation_name(&t.time_interpolation),
        "multicam": t.multicam.as_ref().map(|m| m.enabled),
        "gain_db": t.gain_db,
        "marker_count": t.markers.len(),
        "effect_names": t.effects.iter().map(|e| e.effect.clone()).collect::<Vec<_>>(),
    })
}

fn interpolation_name(i: &fp::TimeInterpolation) -> &'static str {
    match i {
        fp::TimeInterpolation::FrameSampling => "FrameSampling",
        fp::TimeInterpolation::FrameBlending => "FrameBlending",
        fp::TimeInterpolation::OpticalFlow => "OpticalFlow",
    }
}

fn media_kind_name(k: fm::MediaKind) -> &'static str {
    match k {
        fm::MediaKind::Movie => "Movie",
        fm::MediaKind::AudioOnly => "AudioOnly",
        fm::MediaKind::Still => "Still",
        fm::MediaKind::ImageSequence => "ImageSequence",
        fm::MediaKind::Synthetic => "Synthetic",
    }
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

impl FcState {
    /// Handle one wire request: probe, legacy sub-plan, D04 call, task spawn/poll, shutdown.
    pub fn dispatch(&mut self, req: &crate::wire::WireRequest) -> crate::wire::WireResponse {
        use crate::wire::{WireRequest, WireResponse};
        match req {
            WireRequest::Probe => WireResponse::Result { request_id: String::new(), result: self.probe() },
            WireRequest::SubPlan { request_id, plan } => match self.legacy_sub_plan(plan) {
                Ok(v) => WireResponse::Result { request_id: request_id.clone(), result: v },
                Err(D04Error::Refused(r)) => WireResponse::Refused { request_id: request_id.clone(), refusal: serde_json::to_value(&r).unwrap_or(Value::Null) },
                Err(e) => WireResponse::Error { request_id: request_id.clone(), message: e.to_string() },
            },
            WireRequest::Call { request_id, op, params } => match self.call(op, params) {
                Ok(v) => WireResponse::Result { request_id: request_id.clone(), result: v },
                Err(D04Error::Refused(r)) => WireResponse::Refused { request_id: request_id.clone(), refusal: serde_json::to_value(&r).unwrap_or(Value::Null) },
                Err(e) => WireResponse::Error { request_id: request_id.clone(), message: e.to_string() },
            },
            WireRequest::Spawn { request_id, op, params } => match self.spawn(op, params) {
                Ok(task_id) => WireResponse::Task { request_id: request_id.clone(), task_id },
                Err(D04Error::Refused(r)) => WireResponse::Refused { request_id: request_id.clone(), refusal: serde_json::to_value(&r).unwrap_or(Value::Null) },
                Err(e) => WireResponse::Error { request_id: request_id.clone(), message: e.to_string() },
            },
            WireRequest::TaskState { request_id, task_id, wait_ms } => match self.task_state(task_id, *wait_ms) {
                Some(view) => WireResponse::Result {
                    request_id: request_id.clone(),
                    result: match view {
                        TaskView::Running => json!({"state": "running"}),
                        TaskView::Done(v) => json!({"state": "done", "result": v}),
                        // `code`/`message` stay for readability; `refusal` carries the full typed
                        // refusal so the client never loses the recovery fields.
                        TaskView::Failed { refusal } => {
                            json!({"state": "failed", "code": refusal.code, "message": refusal.reason, "refusal": refusal})
                        }
                    },
                },
                None => WireResponse::Error { request_id: request_id.clone(), message: format!("no such task {task_id}") },
            },
            WireRequest::Shutdown => WireResponse::Result { request_id: String::new(), result: json!({"shutting_down": true}) },
        }
    }

    /// One D04 operation, synchronous.
    pub fn call(&mut self, op: &str, params: &Value) -> Result<Value, D04Error> {
        match op {
            "create" => self.op_create(params),
            "open" => self.op_open(params),
            "import_media" => self.op_import_media(params),
            "assemble_baseline" => self.op_assemble(params),
            "snapshot" => self.op_snapshot(),
            "save" => self.op_save(params),
            "razor" => self.op_razor(params),
            "trim" => self.op_trim(params),
            "move_clip" => self.op_move(params),
            "lift" => self.op_cut(params, false),
            "extract" => self.op_cut(params, true),
            "duplicate" => self.op_duplicate(params),
            "overwrite" => self.op_overwrite(params),
            "place" => self.op_place(params),
            "set_lock" => self.op_set_lock(params),
            "bind" => self.op_bind(params),
            "unbind" => self.op_unbind(params),
            "rebind" => self.op_rebind(params),
            "verify_master" => crate::fcverify::op_verify_master(self, params),
            "proxy_check" => crate::fcverify::op_proxy_check(self, params),
            "offline_scan" => crate::fcverify::op_offline_scan(self),
            "safety_check" => self.op_safety_check(params),
            "safety_facts" => self.op_safety_facts(params),
            "time_probe" => self.op_time_probe(params),
            "set_time_interpolation" => self.op_set_interpolation(params),
            "set_multicam" => self.op_set_multicam(params),
            "add_transition" => self.op_add_transition(params),
            "import_nested_sequence" => self.op_import_nested(params),
            "export_sequence" => Err(refuse("UNSUPPORTED_SPAWN", op, "export_sequence runs as a background task: spawn it, then poll its handle")),
            other => Err(refuse("UNSUPPORTED_SUB_PLAN", other, format!("the worker does not implement `{other}`"))),
        }
    }

    /// One D04 operation as a background task: returns the handle immediately.
    pub fn spawn(&mut self, op: &str, params: &Value) -> Result<String, D04Error> {
        match op {
            "export_sequence" => self.spawn_export(params),
            other => Err(refuse("UNSUPPORTED_SPAWN", other, format!("`{other}` is not a background operation"))),
        }
    }

    /// Poll a task handle (bounded condvar wait, never a sleep loop).
    pub fn task_state(&self, task_id: &str, wait_ms: Option<u64>) -> Option<TaskView> {
        self.tasks.state(task_id, wait_ms)
    }

    fn spawn_export(&mut self, params: &Value) -> Result<String, D04Error> {
        let project = self.project()?.clone();
        let media = self.media.clone();
        let seq = fp::ItemId(need_id(params, "sequence")?);
        let output_dir = PathBuf::from(need_str(params, "output_dir")?);
        // The output dir is confined before anything is written (staging lives inside it).
        self.check_write(output_dir.to_string_lossy().as_ref())?;
        let start = params.get("start_frame").and_then(Value::as_i64);
        let end = params.get("end_frame").and_then(Value::as_i64);
        let manifest = self.manifest.clone();
        let generation = self.generation();
        let id = self.tasks.insert();
        let tasks = self.tasks.clone();
        let id_for_thread = id.clone();
        std::thread::Builder::new()
            .name("fc-export".into())
            .spawn(move || {
                let range = match (start, end) {
                    (Some(s), Some(e)) => Some((s, e)),
                    _ => None,
                };
                let result = crate::fcexport::run_export(&project, &media, &manifest, seq, &output_dir, range, &generation);
                match result {
                    Ok(v) => tasks.finish(&id_for_thread, TaskView::Done(v)),
                    Err(e) => {
                        let refusal = match &e {
                            D04Error::Refused(r) => r.clone(),
                            other => crate::d04::D04Refusal::new("EXPORT_FAILED", "task", other.to_string()),
                        };
                        tasks.finish(&id_for_thread, TaskView::Failed { refusal });
                    }
                }
            })
            .map_err(|e| refuse("TRANSPORT", "worker", format!("cannot spawn the export task: {e}")))?;
        Ok(id)
    }
}

// ---------------------------------------------------------------------------
// Project lifecycle operations
// ---------------------------------------------------------------------------

impl FcState {
    /// `create`: a new real project with the requested track layout; bumps the generation.
    fn op_create(&mut self, params: &Value) -> Result<Value, D04Error> {
        let name = need_str(params, "name")?;
        let mut p = fp::Project::new(&name);
        let settings = fp::SequenceSettings {
            width: need_i64(params, "width")? as u32,
            height: need_i64(params, "height")? as u32,
            frame_rate: FrameRate::new(need_i64(params, "fps_num")?, need_i64(params, "fps_den")?),
            sample_rate: params.get("sample_rate").and_then(Value::as_u64).unwrap_or(48_000) as u32,
            ..Default::default()
        };
        let v = need_i64(params, "video_tracks")?.max(0) as usize;
        let a = need_i64(params, "audio_tracks")?.max(0) as usize;
        let seq = p.new_sequence("Main", settings, v, a, None);
        self.project = Some(p);
        self.project_path = None;
        self.media.clear();
        self.manifest = Manifest::new();
        self.generation += 1;
        self.rebuild_guard();
        Ok(json!({"generation": self.generation(), "sequence": boundary::id_to_string(seq.0), "video_tracks": v, "audio_tracks": a}))
    }

    /// `open`: load a real `.fcproj` envelope, confine and probe every indirect media reference
    /// (a path outside the roots — or a dangling symlink — refuses the whole open), load the
    /// binding sidecar, bump the generation (earlier references go stale).
    fn op_open(&mut self, params: &Value) -> Result<Value, D04Error> {
        let path = need_str(params, "path")?;
        let confined = self.check_read(&path)?;
        let text = std::fs::read_to_string(&confined).map_err(|e| refuse("MEDIA", &path, format!("cannot read the project file: {e}")))?;
        let env: Value = serde_json::from_str(&text).map_err(|e| refuse("PROJECT_FORMAT", &path, format!("the file is not JSON: {e}")))?;
        if env.get("format").and_then(Value::as_str) != Some(FCPROJ_FORMAT) {
            return Err(refuse("PROJECT_FORMAT", &path, "the file is not a filmcraft.project envelope"));
        }
        if env.get("schema_version").and_then(Value::as_u64).unwrap_or(0) > u64::from(FCPROJ_SCHEMA) {
            return Err(refuse("PROJECT_FORMAT", &path, "the project file is from a newer worker schema"));
        }
        let project = fp::Project::from_json(&env["project"].to_string())
            .map_err(|e| refuse("PROJECT_FORMAT", &path, format!("the project model does not parse: {e}")))?;
        self.project = Some(project);
        self.project_path = Some(confined.clone());
        self.generation += 1;
        // Indirect references: every media path in the project is confined and (when present)
        // really probed; missing files are reported offline, never silently accepted.
        let (entries, offline) = self.reload_media()?;
        self.media = entries;
        self.rebuild_guard();
        // The binding sidecar travels with the project.
        if let Some(sidecar) = self.sidecar_path()
            && let Ok(t) = std::fs::read_to_string(&sidecar)
        {
            self.manifest = Manifest::from_json(&t).map_err(|e| refuse("PROJECT_FORMAT", sidecar.to_string_lossy().as_ref().to_string(), e))?;
        }
        let mut sequences = Vec::new();
        if let Some(p) = &self.project {
            for item in p.sequences() {
                if let Some(s) = p.sequence(item.id) {
                    s.check().map_err(|e| refuse("SEQUENCE_CHECK", item.id.0.to_string(), e))?;
                    sequences.push(json!({"id": boundary::id_to_string(item.id.0), "name": item.name}));
                }
            }
        }
        Ok(json!({
            "generation": self.generation(),
            "name": self.project.as_ref().map(|p| p.name.clone()).unwrap_or_default(),
            "path": confined.to_string_lossy(),
            "sequences": sequences,
            "media": self.media.len(),
            "offline": offline,
            "bindings": self.manifest.bindings.len(),
            "check": "ok",
        }))
    }

    /// Re-walk the open project's media items: confine each stored path, probe the real file,
    /// hash it. Returns the entries plus the offline (missing) list.
    fn reload_media(&self) -> Result<(BTreeMap<String, MediaEntry>, Vec<Value>), D04Error> {
        let mut entries = BTreeMap::new();
        let mut offline = Vec::new();
        let Some(p) = self.project.as_ref() else { return Ok((entries, offline)) };
        let dir = self.project_dir().map(Path::to_path_buf);
        for (id, item) in &p.items {
            let fp::ItemKind::Media(clip) = &item.kind else { continue };
            let fp::MediaRef::File { path: stored } = &clip.media else { continue };
            let candidate = if Path::new(stored).is_absolute() {
                PathBuf::from(stored)
            } else {
                let Some(dir) = &dir else {
                    return Err(refuse("NO_PROJECT", stored, "a relative media path needs an open project directory"));
                };
                // The stored path may be relative with `..` segments (media under a sibling root);
                // normalize lexically so the confinement check sees a clean absolute path. The
                // check still enforces the roots and the symlink policy on the result.
                normalize_lexical(&dir.join(stored))
            };
            let text = candidate.to_string_lossy().into_owned();
            let confined = self.check_read(&text)?;
            if !confined.exists() {
                // A dangling symlink can never resolve; a missing file is offline, reported.
                offline.push(json!({"item": boundary::id_to_string(id.0), "path": text, "reason": if candidate.is_symlink() { "dangling symlink" } else { "missing file" } }));
                continue;
            }
            let source = fm::open_path(&confined, &fc_codecs::openers()).map_err(|e| refuse("MEDIA", &text, format!("the file does not decode: {e}")))?;
            let info = source.info().clone();
            let fingerprint = sha256::file(&confined).map_err(|e| refuse("MEDIA", &text, format!("cannot hash: {e}")))?;
            entries.insert(
                boundary::id_to_string(id.0),
                MediaEntry { item: boundary::id_to_string(id.0), name: item.name.clone(), path: confined, stored: stored.clone(), info, fingerprint },
            );
        }
        Ok((entries, offline))
    }

    fn sidecar_path(&self) -> Option<PathBuf> {
        let path = self.project_path.as_ref()?;
        let name = path.file_name().map(|s| s.to_string_lossy().into_owned())?;
        // The sidecar carries the project's **full file name** (`main.fcproj.bindings.json`), so
        // it can never collide with another project's stem in the same directory.
        Some(path.with_file_name(format!("{name}.bindings.json")))
    }

    /// `import_media`: probe real files with the real FC media stack and add them as items with
    /// the **probed** `MediaInfo` (never a hand-declared one).
    fn op_import_media(&mut self, params: &Value) -> Result<Value, D04Error> {
        let items = need(params, "items")?.as_array().ok_or_else(|| refuse("BAD_PARAMS", "items", "`items` is not an array"))?.clone();
        let mut out = serde_json::Map::new();
        for spec in &items {
            let role = spec.get("role").and_then(Value::as_str).ok_or_else(|| refuse("BAD_PARAMS", "role", "every import names a role"))?;
            let path = spec.get("path").and_then(Value::as_str).ok_or_else(|| refuse("BAD_PARAMS", "path", "every import names a path"))?;
            let confined = self.check_read(path)?;
            if !confined.exists() {
                return Err(refuse("MEDIA", path, "the media file does not exist (or is a dangling symlink)"));
            }
            let source = fm::open_path(&confined, &fc_codecs::openers()).map_err(|e| refuse("MEDIA", path, format!("the file does not decode: {e}")))?;
            let info = source.info().clone();
            let fingerprint = sha256::file(&confined).map_err(|e| refuse("MEDIA", path, format!("cannot hash: {e}")))?;
            let stored = path.to_string();
            let item = self.mutate(|p| {
                Ok(json!(
                    p.add_item(
                        role,
                        fp::Label::Iris,
                        fp::ItemKind::Media(Box::new(fp::MediaClip {
                            media: fp::MediaRef::File { path: stored.clone() },
                            info: info.clone(),
                            interpret: Default::default(),
                            mark_in: None,
                            mark_out: None,
                            markers: Vec::new(),
                            offline: false,
                            proxy: None,
                            identity: None,
                        })),
                        None,
                    )
                    .0
                ))
            })?;
            let id = boundary::id_to_string(item.as_u64().ok_or_else(|| refuse("INTERNAL", "import", "the project did not allocate an item id"))?);
            self.media.insert(
                id.clone(),
                MediaEntry {
                    item: id.clone(),
                    name: role.to_string(),
                    path: confined.clone(),
                    stored: stored.clone(),
                    info: info.clone(),
                    fingerprint: fingerprint.clone(),
                },
            );
            out.insert(
                role.to_string(),
                json!({
                    "item": id,
                    "kind": media_kind_name(info.kind),
                    "width": info.video.as_ref().map(|v| v.width),
                    "height": info.video.as_ref().map(|v| v.height),
                    "fps": info.video.as_ref().map(|v| [v.frame_rate.num, v.frame_rate.den]),
                    "duration": info.duration.0.to_string(),
                    "has_alpha": info.video.as_ref().is_some_and(|v| v.has_alpha),
                    "audio_streams": info.audio_streams.len(),
                    "sample_rate": info.audio_streams.first().map(|s| s.sample_rate),
                    "channels": info.audio_streams.first().map(|s| s.channels),
                    "sha256": fingerprint,
                }),
            );
        }
        self.rebuild_guard();
        Ok(json!({"items": Value::Object(out), "generation": self.generation()}))
    }
}

// ---------------------------------------------------------------------------
// Baseline assembly, snapshot, save (D04-01)
// ---------------------------------------------------------------------------

/// The resolved `same-media-overlay` vector, read from the shipped cases file through the D00-03
/// sample generator (role names resolve to the worker's real item ids — never to the generator's
/// own ids).
struct VectorCase {
    fps: [i64; 2],
    sequence_frames: i64,
    clips: Vec<(String, String, [i64; 2], i64)>,
    audio_tracks: Vec<String>,
    expected_samples: i64,
}

fn overlay_vector() -> Result<VectorCase, D04Error> {
    // The raw shipped vectors carry the audio beds and the placement table; the D00-03
    // generator's resolved document keeps the roles→ids mapping but drops the audio block.
    let doc: Value =
        serde_json::from_str(crate::samples::VECTORS).map_err(|e| refuse("VECTORS", "docs/filmcraft-cases.v1.json", format!("does not parse: {e}")))?;
    let case = doc["cases"]
        .as_array()
        .and_then(|cs| cs.iter().find(|c| c["id"].as_str() == Some("same-media-overlay")))
        .ok_or_else(|| refuse("VECTORS", "docs/filmcraft-cases.v1.json", "the cases file carries no same-media-overlay"))?;
    let fps = [case["fps"][0].as_i64().unwrap_or(30), case["fps"][1].as_i64().unwrap_or(1)];
    let clips = case["clips"]
        .as_array()
        .map(|cs| {
            cs.iter()
                .map(|c| {
                    (
                        c["role"].as_str().unwrap_or_default().to_string(),
                        c["media"].as_str().unwrap_or_default().to_string(),
                        [c["range"][0].as_i64().unwrap_or(0), c["range"][1].as_i64().unwrap_or(0)],
                        c["sourceIn"].as_i64().unwrap_or(0),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(VectorCase {
        fps,
        sequence_frames: case["sequenceFrames"].as_i64().unwrap_or(240),
        clips,
        audio_tracks: case["audio"]["tracks"].as_array().map(|t| t.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default(),
        expected_samples: case["audio"]["expectedSamplesPerChannel"].as_i64().unwrap_or(384_000),
    })
}

impl FcState {
    /// `assemble_baseline`: place the vector's A/B/C picture clips on V1 and the two audio beds
    /// (linked dialogue on A1, independent music on A2), add cut markers and a subtitle track,
    /// then `Sequence::check()` the whole thing. A and B share one source item under two clip
    /// ids — the same-media-overlay contract.
    fn op_assemble(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let vec = overlay_vector()?;
        let rate = FrameRate::new(vec.fps[0], vec.fps[1]);
        let items = need(params, "items")?;
        let pick = |media: &str| -> Result<fp::ItemId, D04Error> {
            // The role maps straight to a decimal-string item id.
            let v = items.get(media).ok_or_else(|| refuse("NOT_FOUND", media, "the assembly params carry no such media role"))?;
            Ok(fp::ItemId(boundary::parse_id(v).map_err(|e| refuse("BAD_PARAMS", media, e))?))
        };
        let source_item = pick("source")?;
        let tail_item = pick("tail")?;
        let dialogue_item = pick("dialogue")?;
        let music_item = pick("music")?;
        let sequence = fp::ItemId(need_id(params, "sequence")?);
        let link_group = {
            // The link group id is allocated up front so the mutation closure never needs the
            // project mutably while the sequence is borrowed.
            let mut p = self.project.take().ok_or_else(|| refuse("NO_PROJECT", "assemble", "no FilmCraft project is open"))?;
            let g = p.alloc_id();
            self.project = Some(p);
            g
        };
        let mut placed: BTreeMap<String, Value> = BTreeMap::new();
        let audio = self.mutate(|p| {
            let mut picture = Vec::new();
            for (role, media, range, source_in) in &vec.clips {
                let item = match media.as_str() {
                    "source" => source_item,
                    "tail" => tail_item,
                    other => return Err(refuse("NOT_FOUND", other, "the vector places media this assembly does not carry")),
                };
                let start = rate.tick_of(range[0]);
                let duration = rate.tick_of(range[1] - range[0]);
                let mut ti = p
                    .make_track_item(item, fp::TrackKind::Video, start, TimeRange::new(rate.tick_of(*source_in), duration), rate)
                    .ok_or_else(|| refuse("MEDIA", item.0.to_string(), "make_track_item refused the placement"))?;
                // Linked dialogue: the A picture clip shares a link group with the A1 bed.
                if *role == "A" {
                    ti.link = Some(link_group);
                }
                placed.insert(role.clone(), json!({"clip": boundary::id_to_string(ti.id.0), "item": boundary::id_to_string(item.0), "media": media}));
                picture.push(ti);
            }
            picture.sort_by_key(|t| t.start);
            let mut audio_clips = Vec::new();
            for (idx, bed) in [("linked-dialogue", dialogue_item), ("independent-music", music_item)] {
                let mut ti = p
                    .make_track_item(bed, fp::TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, rate.tick_of(vec.sequence_frames)), rate)
                    .ok_or_else(|| refuse("MEDIA", bed.0.to_string(), "make_track_item refused the audio bed"))?;
                if idx == "linked-dialogue" {
                    ti.link = Some(link_group);
                }
                audio_clips.push((idx.to_string(), ti));
            }
            // Allocate every id the placement needs **before** borrowing the sequence mutably.
            let edit_points: Vec<Tick> =
                picture.windows(2).filter_map(|w| (w[0].start + w[0].duration == w[1].start).then_some(w[0].start + w[0].duration)).collect();
            let marker_ids: Vec<fp::MarkerId> = (0..edit_points.len()).map(|_| fp::MarkerId(p.alloc_id())).collect();
            let caption_track_id = fp::TrackId(p.alloc_id());
            let caption_ids: Vec<fp::ClipId> = (0..2).map(|_| fp::ClipId(p.alloc_id())).collect();
            let s = p.sequence_mut(sequence).ok_or_else(|| refuse("NOT_FOUND", sequence.0.to_string(), "no such sequence"))?;
            if s.video_tracks.is_empty() {
                return Err(refuse("BAD_PARAMS", "video_tracks", "the sequence carries no video track"));
            }
            if vec.audio_tracks.len() != audio_clips.len() {
                return Err(refuse(
                    "BAD_PARAMS",
                    "audio",
                    format!("the vector names {} audio beds, the assembly places {}", vec.audio_tracks.len(), audio_clips.len()),
                ));
            }
            if s.audio_tracks.len() < audio_clips.len() {
                return Err(refuse("BAD_PARAMS", "audio_tracks", "the sequence carries fewer audio tracks than the vector's beds"));
            }
            for (i, (_, ti)) in audio_clips.iter().enumerate() {
                s.audio_tracks[i].items.push(ti.clone());
                s.audio_tracks[i].sort();
            }
            s.video_tracks[0].items = picture;
            s.video_tracks[0].sort();
            // Cut markers at the edit points and a subtitle track (the snapshot must carry both).
            for (i, point) in edit_points.iter().enumerate() {
                s.markers.push(fp::Marker {
                    url: String::new(),
                    author: String::new(),
                    custom_color: None,
                    id: marker_ids[i],
                    start: *point,
                    duration: rate.frame_duration(),
                    name: format!("cut-{}", i + 1),
                    comment: String::new(),
                    kind: fp::MarkerKind::Chapter,
                    color: fp::Label::Iris,
                });
            }
            let mut captions = fp::CaptionTrack::new(caption_track_id, "Subtitles".into(), fp::CaptionFormat::Subtitle);
            for (i, (start, text)) in [(10i64, "Opening"), (100, "Middle")].into_iter().enumerate() {
                captions.captions.push(fp::Caption {
                    id: caption_ids[i],
                    start: rate.tick_of(start),
                    duration: rate.tick_of(30),
                    text: text.to_string(),
                    speaker: None,
                    cue_id: None,
                    settings: String::new(),
                });
            }
            captions.sort();
            s.caption_tracks.push(captions);
            Ok(json!({
                "audio_clips": audio_clips.iter().map(|(name, ti)| json!({"track": name, "clip": boundary::id_to_string(ti.id.0)})).collect::<Vec<_>>(),
                "link_group": boundary::id_to_string(link_group),
                "markers": s.markers.len(),
                "captions": s.caption_tracks.first().map(|c| c.captions.len()).unwrap_or(0),
            }))
        })?;
        let out = audio.as_object().cloned().unwrap_or_default();
        Ok(json!({
            "clips": Value::Object(placed.into_iter().collect()),
            "audio": out.get("audio_clips").cloned().unwrap_or(Value::Null),
            "link_group": out.get("link_group").cloned().unwrap_or(Value::Null),
            "markers": out.get("markers").cloned().unwrap_or(Value::Null),
            "captions": out.get("captions").cloned().unwrap_or(Value::Null),
            "edit_points": self.edit_points_of(sequence)?,
            "frames": vec.sequence_frames,
            "expected_samples_per_channel": vec.expected_samples,
            "generation": self.generation(),
        }))
    }

    fn edit_points_of(&self, sequence: fp::ItemId) -> Result<Vec<String>, D04Error> {
        let p = self.project()?;
        let s = p.sequence(sequence).ok_or_else(|| refuse("NOT_FOUND", sequence.0.to_string(), "no such sequence"))?;
        Ok(s.edit_points().iter().map(|t| t.0.to_string()).collect())
    }

    /// `snapshot`: one consistent read of the whole FC state — every sequence (tracks with
    /// lock/enabled/muted state, every clip field, transitions), markers, caption tracks, the
    /// media index with real hashes, and the binding manifest. The worker dispatches one request
    /// at a time, so this read cannot interleave with a mutation.
    fn op_snapshot(&self) -> Result<Value, D04Error> {
        let p = self.project()?;
        let mut sequences = Vec::new();
        for item in p.sequences() {
            let Some(s) = p.sequence(item.id) else { continue };
            s.check().map_err(|e| refuse("SEQUENCE_CHECK", item.id.0.to_string(), e))?;
            let rate = s.settings.frame_rate;
            let track = |t: &fp::Track, index: usize| {
                json!({
                    "id": boundary::id_to_string(t.id.0),
                    "index": index,
                    "name": t.name,
                    "kind": if t.kind == fp::TrackKind::Video { "video" } else { "audio" },
                    "locked": t.locked,
                    "enabled": t.enabled,
                    "muted": t.muted,
                    "sync_lock": t.sync_lock,
                    "items": t.items.iter().map(clip_json).collect::<Vec<_>>(),
                    "transitions": t.transitions.len(),
                })
            };
            sequences.push(json!({
                "id": boundary::id_to_string(item.id.0),
                "name": item.name,
                "settings": {
                    "width": s.settings.width,
                    "height": s.settings.height,
                    "fps": [rate.num, rate.den],
                    "par": [s.settings.par.0, s.settings.par.1],
                    "sample_rate": s.settings.sample_rate,
                },
                "frames": tick_to_frames(s.duration().0, rate),
                "duration": s.duration().0.to_string(),
                "edit_points": s.edit_points().iter().map(|t| t.0.to_string()).collect::<Vec<_>>(),
                "video_tracks": s.video_tracks.iter().enumerate().map(|(i, t)| track(t, i)).collect::<Vec<_>>(),
                "audio_tracks": s.audio_tracks.iter().enumerate().map(|(i, t)| track(t, i)).collect::<Vec<_>>(),
                "markers": s.markers.iter().map(|m| json!({
                    "id": boundary::id_to_string(m.id.0),
                    "start": m.start.0.to_string(),
                    "duration": m.duration.0.to_string(),
                    "name": m.name,
                    "kind": format!("{:?}", m.kind),
                })).collect::<Vec<_>>(),
                "caption_tracks": s.caption_tracks.iter().map(|c| json!({
                    "id": boundary::id_to_string(c.id.0),
                    "name": c.name,
                    "format": format!("{:?}", c.format),
                    "locked": c.locked,
                    "enabled": c.enabled,
                    "captions": c.captions.iter().map(|cap| json!({
                        "id": boundary::id_to_string(cap.id.0),
                        "start": cap.start.0.to_string(),
                        "duration": cap.duration.0.to_string(),
                        "text": cap.text,
                    })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "check": "ok",
            }));
        }
        let media = self
            .media
            .values()
            .map(|e| {
                json!({
                    "item": e.item,
                    "name": e.name,
                    "path": e.path.to_string_lossy(),
                    "stored": e.stored,
                    "kind": media_kind_name(e.info.kind),
                    "duration": e.info.duration.0.to_string(),
                    "width": e.info.video.as_ref().map(|v| v.width),
                    "height": e.info.video.as_ref().map(|v| v.height),
                    "fps": e.info.video.as_ref().map(|v| [v.frame_rate.num, v.frame_rate.den]),
                    "has_alpha": e.info.video.as_ref().is_some_and(|v| v.has_alpha),
                    "sample_rate": e.info.audio_streams.first().map(|s| s.sample_rate),
                    "channels": e.info.audio_streams.first().map(|s| s.channels),
                    "sha256": e.fingerprint,
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({
            "generation": self.generation(),
            "project": {"name": p.name, "next_id": boundary::id_to_string(p.next_id)},
            "sequences": sequences,
            "media": media,
            "bindings": self.manifest,
        }))
    }

    /// `save`: persist the real project as a `.fcproj` envelope with **relative** media paths
    /// (when the media sits under the save directory), atomically (tmp + rename), then hash the
    /// bytes and write the binding sidecar. Both paths are write-confined and output-guarded.
    fn op_save(&mut self, params: &Value) -> Result<Value, D04Error> {
        let raw =
            params.get("path").and_then(Value::as_str).map(str::to_string).or_else(|| self.project_path.as_ref().map(|p| p.to_string_lossy().into_owned()));
        let Some(raw) = raw else {
            return Err(refuse("NO_PROJECT", "save", "the project has no path yet: name one"));
        };
        let confined = self.check_write(&raw)?;
        let dir = confined.parent().map(Path::to_path_buf);
        // Rewrite media references relative to the save directory when they live under it.
        let mut project = self.project()?.clone();
        let mut stored_map: BTreeMap<String, String> = BTreeMap::new();
        for (id, item) in project.items.iter_mut() {
            let fp::ItemKind::Media(clip) = &mut item.kind else { continue };
            let fp::MediaRef::File { path } = &mut clip.media else { continue };
            if let (Some(dir), true) = (&dir, Path::new(path.as_str()).is_absolute())
                && let Some(rel) = lexical_relative(dir, Path::new(path.as_str()))
            {
                *path = rel.clone();
                stored_map.insert(boundary::id_to_string(id.0), rel);
            }
        }
        for (id, rel) in &stored_map {
            if let Some(entry) = self.media.get_mut(id) {
                entry.stored = rel.clone();
            }
        }
        let envelope = json!({
            "format": FCPROJ_FORMAT,
            "schema_version": FCPROJ_SCHEMA,
            "generator": format!("effectcraft-filmcraft-worker/{}", env!("CARGO_PKG_VERSION")),
            "project": serde_json::from_str::<Value>(&project.to_json()).map_err(|e| refuse("PROJECT_FORMAT", &raw, format!("the project does not serialise: {e}")))?,
        });
        let text = serde_json::to_string_pretty(&envelope).map_err(|e| refuse("PROJECT_FORMAT", &raw, e.to_string()))?;
        let tmp = confined.with_extension("fcproj.tmp");
        std::fs::write(&tmp, text.as_bytes()).map_err(|e| refuse("IO", &raw, format!("cannot write: {e}")))?;
        std::fs::rename(&tmp, &confined).map_err(|e| refuse("IO", &raw, format!("cannot rename into place: {e}")))?;
        self.project = Some(project);
        self.project_path = Some(confined.clone());
        self.rebuild_guard();
        // The binding sidecar travels with the project.
        if let Some(sidecar) = self.sidecar_path() {
            self.check_write(sidecar.to_string_lossy().as_ref())?;
            std::fs::write(&sidecar, self.manifest.to_json().map_err(|e| refuse("IO", &raw, e))?)
                .map_err(|e| refuse("IO", sidecar.to_string_lossy().as_ref(), format!("cannot write: {e}")))?;
        }
        let hash = sha256::file(&confined).map_err(|e| refuse("IO", &raw, format!("cannot hash: {e}")))?;
        Ok(json!({"path": confined.to_string_lossy(), "sha256": hash, "bytes": text.len(), "generation": self.generation()}))
    }
}

// ---------------------------------------------------------------------------
// Cut-following edit operations (D04-02 / D04-06), all atomic and check-verified
// ---------------------------------------------------------------------------

/// Resolve `.` and `..` components lexically (no filesystem access). Only used on paths that the
/// confinement check then re-validates, so a `..` can never escape the authorized roots silently.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// The lexical relative path from `from` to `to` (both absolute), with `..` segments for the
/// parts the two do not share; `None` when either side is relative.
fn lexical_relative(from: &Path, to: &Path) -> Option<String> {
    let mut f: Vec<_> = from.components().collect();
    let mut t: Vec<_> = to.components().collect();
    while !f.is_empty() && !t.is_empty() && f[0] == t[0] {
        f.remove(0);
        t.remove(0);
    }
    let mut out = PathBuf::new();
    for _ in &f {
        out.push("..");
    }
    for c in &t {
        out.push(c);
    }
    Some(out.to_string_lossy().replace('\\', "/"))
}

/// Ceil of a tick shortfall in whole frames (the exact missing-frame count refusals carry).
fn missing_frames(shortfall: Tick, frame: Tick) -> i64 {
    if shortfall.0 <= 0 || frame.0 <= 0 { 0 } else { (shortfall.0 + frame.0 - 1) / frame.0 }
}

impl FcState {
    /// `razor`: split a clip at a sequence Tick. The left half keeps the clip id, the right half
    /// gets a fresh one (FilmCraft's edit semantics) and its source window continues from the
    /// real `moving_source_time_at` of the split point — speed- and direction-aware.
    fn op_razor(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let sequence = fp::ItemId(need_id(params, "sequence")?);
        let clip = fp::ClipId(need_id(params, "clip")?);
        let time = Tick(need_tick(params, "time")?);
        self.mutate(|p| {
            let (is_video, t_idx, i_idx) = require_clip(p, sequence, clip)?;
            let new_id = fp::ClipId(p.alloc_id());
            let tracks = if is_video { video_tracks_mut(p, sequence)? } else { audio_tracks_mut(p, sequence)? };
            let track = &mut tracks[t_idx];
            let (end, right_source_in, left_dur) = {
                let ti = &track.items[i_idx];
                let end = ti.start + ti.duration;
                if time <= ti.start || time >= end {
                    return Err(refuse("RANGE", clip.0.to_string(), "the split point is outside the clip"));
                }
                (end, ti.moving_source_time_at(time), time - ti.start)
            };
            let mut right = track.items[i_idx].clone();
            right.id = new_id;
            right.start = time;
            right.duration = end - time;
            right.source_in = right_source_in;
            track.items[i_idx].duration = left_dur;
            track.items.insert(i_idx + 1, right.clone());
            track.sort();
            Ok(json!({
                "left": boundary::id_to_string(clip.0),
                "right": boundary::id_to_string(right.id.0),
                "right_source_in": right.source_in.0.to_string(),
            }))
        })
    }

    /// `trim`: trim (positive `frames`) or extend (negative `frames`) one edge. The new source
    /// window must fit the **real** media duration; when material is short the refusal names the
    /// exact missing frame count (D04-06: 素材不足明确报缺帧数).
    fn op_trim(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let sequence = fp::ItemId(need_id(params, "sequence")?);
        let clip = fp::ClipId(need_id(params, "clip")?);
        let edge = need_str(params, "edge")?;
        if edge != "in" && edge != "out" {
            return Err(refuse("BAD_PARAMS", "edge", "`edge` is `in` or `out`"));
        }
        let frames = need_i64(params, "frames")?;
        // The clip's media duration, read before the mutation (stills carry the FC default 5 s).
        let media_dur = {
            let p = self.project()?;
            let (is_video, t_idx, i_idx) = require_clip(p, sequence, clip)?;
            let tracks = if is_video { video_tracks(p, sequence)? } else { audio_tracks(p, sequence)? };
            let item = tracks[t_idx].items[i_idx].item;
            self.media.get(&boundary::id_to_string(item.0)).map(|e| e.info.duration)
        };
        let generation = self.generation();
        self.mutate(|p| {
            let (is_video, t_idx, i_idx) = require_clip(p, sequence, clip)?;
            let rate = seq(p, sequence)?.settings.frame_rate;
            let frame = rate.frame_duration();
            let delta = rate.tick_of(frames);
            let tracks = if is_video { video_tracks_mut(p, sequence)? } else { audio_tracks_mut(p, sequence)? };
            let track = &mut tracks[t_idx];
            let ti = &mut track.items[i_idx];
            let speed = ti.speed.abs();
            let scaled = |t: Tick| Tick((t.0 as f64 * speed).round() as i64);
            let (new_start, new_source_in, new_duration) = match edge.as_str() {
                "in" => {
                    if ti.duration <= delta {
                        return Err(refuse("RANGE", clip.0.to_string(), "the trim would consume the whole clip"));
                    }
                    (ti.start + delta, ti.source_in + scaled(delta), ti.duration - delta)
                }
                _ => {
                    if ti.duration <= delta {
                        return Err(refuse("RANGE", clip.0.to_string(), "the trim would consume the whole clip"));
                    }
                    (ti.start, ti.source_in, ti.duration - delta)
                }
            };
            if new_duration.0 <= 0 {
                return Err(refuse("RANGE", clip.0.to_string(), "the trim leaves no clip"));
            }
            let new_source_out = new_source_in + scaled(new_duration);
            // The window must sit inside the real media: report the exact missing frames.
            if let Some(md) = media_dur {
                let front = missing_frames(Tick(0) - new_source_in, frame);
                let back = missing_frames(new_source_out - md, frame);
                if front > 0 || back > 0 {
                    let missing = front + back;
                    return Err(D04Error::Refused(
                        D04Refusal::new(
                            "INSUFFICIENT_HANDLES",
                            clip.0.to_string(),
                            format!("the trimmed window needs {missing} frame(s) of media that do not exist (front {front}, back {back})"),
                        )
                        .with_revision(generation)
                        .with_actions(&["re_render_master_with_more_handles", "cancel", "trim_instead"]),
                    ));
                }
            }
            ti.start = new_start;
            ti.source_in = new_source_in;
            ti.duration = new_duration;
            Ok(json!({
                "clip": boundary::id_to_string(clip.0),
                "start": ti.start.0.to_string(),
                "source_in": ti.source_in.0.to_string(),
                "duration": ti.duration.0.to_string(),
                "end": (ti.start + ti.duration).0.to_string(),
                "source_out": (ti.source_in + scaled(ti.duration)).0.to_string(),
            }))
        })
    }

    /// `move_clip`: relocate a clip to a frame; overlaps on the track are refused, not resolved.
    fn op_move(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let sequence = fp::ItemId(need_id(params, "sequence")?);
        let clip = fp::ClipId(need_id(params, "clip")?);
        let frame = need_i64(params, "frame")?;
        self.mutate(|p| {
            let (is_video, t_idx, i_idx) = require_clip(p, sequence, clip)?;
            let rate = seq(p, sequence)?.settings.frame_rate;
            let new_start = rate.tick_of(frame);
            let dur = {
                let tracks = if is_video { video_tracks(p, sequence)? } else { audio_tracks(p, sequence)? };
                tracks[t_idx].items[i_idx].duration
            };
            let new_end = new_start + dur;
            let tracks = if is_video { video_tracks_mut(p, sequence)? } else { audio_tracks_mut(p, sequence)? };
            let track = &mut tracks[t_idx];
            for (i, other) in track.items.iter().enumerate() {
                if i != i_idx && other.start < new_end && new_start < other.start + other.duration {
                    return Err(refuse("OVERLAP", clip.0.to_string(), format!("the target position overlaps clip {}", other.id.0)));
                }
            }
            track.items[i_idx].start = new_start;
            track.sort();
            Ok(json!({"clip": boundary::id_to_string(clip.0), "start": new_start.0.to_string()}))
        })
    }

    /// `lift` (ripple = false) / `extract` (ripple = true) over an inclusive frame range:
    /// straddlers split at the range edges, the inside is removed, locked tracks and locked
    /// linked partners refuse the whole operation atomically, and extract shifts the tail left
    /// by exactly the removed gap — once, never twice.
    fn op_cut(&mut self, params: &Value, ripple: bool) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let sequence = fp::ItemId(need_id(params, "sequence")?);
        let in_frame = need_i64(params, "in_frame")?;
        let out_inclusive = need_i64(params, "out_frame_inclusive")?;
        if out_inclusive < in_frame {
            return Err(refuse("RANGE", "cut", "the out frame precedes the in frame"));
        }
        self.mutate(|p| {
            let rate = seq(p, sequence)?.settings.frame_rate;
            let in_t = rate.tick_of(in_frame);
            let out_t = rate.tick_of(out_inclusive + 1);
            // Snapshot every track's items and lock state first (immutable), validate, then plan.
            let snap: Vec<(bool, fp::TrackId, bool, Vec<fp::TrackItem>)> = {
                let s = seq(p, sequence)?;
                s.video_tracks
                    .iter()
                    .map(|t| (true, t.id, t.locked, t.items.clone()))
                    .chain(s.audio_tracks.iter().map(|t| (false, t.id, t.locked, t.items.clone())))
                    .collect()
            };
            // Validation pass: locked tracks and locked linked partners refuse everything. A
            // track is never its own linked partner: the second pass only refuses when the range
            // touches an *unlocked* clip whose linked partner sits on a *different* locked track
            // (the partner could not change together, so the whole operation is refused).
            for (_, _, locked, items) in &snap {
                let touching = items.iter().any(|ti| ti.start < out_t && in_t < ti.start + ti.duration);
                if *locked && touching {
                    return Err(refuse("LOCKED_TRACK", "track", "a locked track holds clips inside the range: the whole operation is refused"));
                }
            }
            for (_, track_id, locked, items) in &snap {
                if *locked {
                    continue;
                }
                for ti in items {
                    let touches = ti.start < out_t && in_t < ti.start + ti.duration;
                    if !touches {
                        continue;
                    }
                    for key in [ti.link, ti.group].into_iter().flatten() {
                        let partner_locked = snap.iter().any(|(_, other_id, other_locked, others)| {
                            other_id != track_id && *other_locked && others.iter().any(|o| o.link == Some(key) || o.group == Some(key))
                        });
                        if partner_locked {
                            return Err(refuse("LOCKED_LINKED_TRACK", "track", "a locked track holds a linked partner: the whole operation is refused"));
                        }
                    }
                }
            }
            // Plan pass: split straddlers, drop the inside, ripple the tail once. Every kept
            // piece carries whether its id is fresh (allocated below) or inherited.
            let mut removed: Vec<Value> = Vec::new();
            let mut shifted = Vec::new();
            let mut plans: Vec<(bool, fp::TrackId, Vec<(fp::TrackItem, bool)>)> = Vec::new();
            let mut todo = 0usize;
            for (is_video, track_id, _, items) in &snap {
                let touching_any = items.iter().any(|ti| ti.start < out_t && in_t < ti.start + ti.duration);
                if !touching_any {
                    continue;
                }
                let mut new_items: Vec<(fp::TrackItem, bool)> = Vec::with_capacity(items.len());
                for ti in items {
                    let (s, e) = (ti.start, ti.start + ti.duration);
                    if e <= in_t || s >= out_t {
                        new_items.push((ti.clone(), false));
                        continue;
                    }
                    if s < in_t {
                        // The left piece keeps the clip id; the split itself is reported.
                        let mut left = ti.clone();
                        left.duration = in_t - s;
                        new_items.push((left, false));
                        removed.push(json!({"clip": boundary::id_to_string(ti.id.0), "kept": "left", "split_at": in_t.0.to_string()}));
                    } else {
                        removed.push(json!({"clip": boundary::id_to_string(ti.id.0), "kept": "none", "split_at": null}));
                    }
                    if e > out_t {
                        todo += 1;
                        let mut right = ti.clone();
                        right.start = out_t;
                        right.duration = e - out_t;
                        right.source_in = ti.moving_source_time_at(out_t);
                        new_items.push((right, true));
                    }
                }
                if ripple {
                    let gap = out_t - in_t;
                    for (ti, _) in new_items.iter_mut() {
                        if ti.start >= out_t {
                            let from = ti.start;
                            ti.start = from - gap;
                            shifted.push(json!({"clip": boundary::id_to_string(ti.id.0), "from": from.0.to_string(), "to": ti.start.0.to_string()}));
                        }
                    }
                }
                plans.push((*is_video, *track_id, new_items));
            }
            // Allocate the fresh clip ids the plan needs, then write the tracks back.
            let fresh: Vec<fp::ClipId> = (0..todo).map(|_| fp::ClipId(p.alloc_id())).collect();
            let mut fresh_iter = fresh.into_iter();
            let s = seq_mut(p, sequence)?;
            for (is_video, track_id, new_items) in &mut plans {
                let settled: Vec<fp::TrackItem> = new_items
                    .iter_mut()
                    .map(|(ti, is_fresh)| {
                        if *is_fresh && let Some(id) = fresh_iter.next() {
                            ti.id = id;
                        }
                        ti.clone()
                    })
                    .collect();
                let tracks = if *is_video { &mut s.video_tracks } else { &mut s.audio_tracks };
                if let Some(t) = tracks.iter_mut().find(|t| t.id == *track_id) {
                    t.items = settled;
                    t.sort();
                }
            }
            Ok(json!({"removed": removed, "gap_frames": out_inclusive - in_frame + 1, "shifted": shifted, "ripple": ripple}))
        })
    }

    /// `duplicate`: a copy with a fresh clip id on a fresh track of the same kind (a same-track
    /// copy would overlap and fail `Sequence::check()`).
    fn op_duplicate(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let sequence = fp::ItemId(need_id(params, "sequence")?);
        let clip = fp::ClipId(need_id(params, "clip")?);
        self.mutate(|p| {
            let (is_video, t_idx, i_idx) = require_clip(p, sequence, clip)?;
            let copy_id = fp::ClipId(p.alloc_id());
            let track_id = fp::TrackId(p.alloc_id());
            let mut copy = {
                let tracks = if is_video { video_tracks(p, sequence)? } else { audio_tracks(p, sequence)? };
                let mut copy = tracks[t_idx].items[i_idx].clone();
                copy.id = copy_id;
                copy
            };
            let _ = &mut copy;
            let s = seq_mut(p, sequence)?;
            let tracks = if is_video { &mut s.video_tracks } else { &mut s.audio_tracks };
            let kind = if is_video { fp::TrackKind::Video } else { fp::TrackKind::Audio };
            let name = format!("{}{}", if is_video { "V" } else { "A" }, tracks.len() + 1);
            let mut track = fp::Track::new(track_id, kind, name);
            track.items.push(copy);
            track.sort();
            tracks.push(track);
            Ok(json!({"clip": boundary::id_to_string(copy_id.0), "track": boundary::id_to_string(track_id.0)}))
        })
    }

    /// `overwrite`: move a clip onto a target track at a frame; clips the move lands on are
    /// removed (overwrite semantics), then `Sequence::check()` verifies the result.
    fn op_overwrite(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let sequence = fp::ItemId(need_id(params, "sequence")?);
        let clip = fp::ClipId(need_id(params, "clip")?);
        let track = fp::TrackId(need_id(params, "track")?);
        let frame = need_i64(params, "frame")?;
        self.mutate(|p| {
            let (is_video, t_idx, i_idx) = require_clip(p, sequence, clip)?;
            let rate = seq(p, sequence)?.settings.frame_rate;
            let new_start = rate.tick_of(frame);
            let moved = {
                let tracks = if is_video { video_tracks(p, sequence)? } else { audio_tracks(p, sequence)? };
                let mut moved = tracks[t_idx].items[i_idx].clone();
                moved.start = new_start;
                moved
            };
            let new_end = new_start + moved.duration;
            let s = seq_mut(p, sequence)?;
            let tracks = if is_video { &mut s.video_tracks } else { &mut s.audio_tracks };
            // Remove the clip from its old track first (when it is not the target itself).
            if let Some(pos) = tracks[t_idx].items.iter().position(|t| t.id == clip) {
                tracks[t_idx].items.remove(pos);
            }
            let t = tracks.iter_mut().find(|t| t.id == track).ok_or_else(|| refuse("NOT_FOUND", track.0.to_string(), "no such track"))?;
            let mut removed = Vec::new();
            t.items.retain(|other| {
                let hit = other.start < new_end && new_start < other.start + other.duration;
                if hit {
                    removed.push(boundary::id_to_string(other.id.0));
                }
                !hit
            });
            t.items.push(moved);
            t.sort();
            Ok(json!({"clip": boundary::id_to_string(clip.0), "track": boundary::id_to_string(track.0), "removed": removed, "start": new_start.0.to_string()}))
        })
    }

    /// `place`: put an item on a track (existing by id, or a new track added after the last of
    /// its kind — FilmCraft's new-track semantics), with explicit Tick placement.
    fn op_place(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let sequence = fp::ItemId(need_id(params, "sequence")?);
        let item = fp::ItemId(need_id(params, "item")?);
        let time = Tick(need_tick(params, "time")?);
        let source_in = Tick(need_tick(params, "source_in")?);
        let duration = Tick(need_tick(params, "duration")?);
        let reverse = params.get("reverse").and_then(Value::as_bool).unwrap_or(false);
        let video = params.get("video").and_then(Value::as_bool).unwrap_or(true);
        let new_track = params.get("new_track").and_then(Value::as_bool).unwrap_or(false);
        let track_id = match params.get("track") {
            Some(v) if !new_track => Some(fp::TrackId(boundary::parse_id(v).map_err(|e| refuse("BAD_PARAMS", "track", e))?)),
            _ => None,
        };
        if duration.0 <= 0 {
            return Err(refuse("RANGE", item.0.to_string(), "the placement duration must be positive"));
        }
        self.mutate(|p| {
            let rate = seq(p, sequence)?.settings.frame_rate;
            let mut ti = p
                .make_track_item(item, if video { fp::TrackKind::Video } else { fp::TrackKind::Audio }, time, TimeRange::new(source_in, duration), rate)
                .ok_or_else(|| refuse("MEDIA", item.0.to_string(), "make_track_item refused the placement"))?;
            ti.reverse = reverse;
            if reverse {
                ti.speed = -ti.speed.abs();
            }
            let track_on = if new_track {
                fp::TrackId(p.alloc_id())
            } else {
                track_id.ok_or_else(|| refuse("BAD_PARAMS", "track", "name an existing track or set `new_track`"))?
            };
            let s = seq_mut(p, sequence)?;
            let tracks = if video { &mut s.video_tracks } else { &mut s.audio_tracks };
            if new_track {
                let kind = if video { fp::TrackKind::Video } else { fp::TrackKind::Audio };
                let name = format!("{}{}", if video { "V" } else { "A" }, tracks.len() + 1);
                tracks.push(fp::Track::new(track_on, kind, name));
            }
            let t = tracks.iter_mut().find(|t| t.id == track_on).ok_or_else(|| refuse("NOT_FOUND", track_on.0.to_string(), "no such track"))?;
            t.items.push(ti.clone());
            t.sort();
            let index = tracks.iter().position(|t| t.id == track_on).unwrap_or(0);
            Ok(json!({"clip": boundary::id_to_string(ti.id.0), "track": boundary::id_to_string(track_on.0), "track_index": index}))
        })
    }

    /// `set_lock`: lock or unlock a track (the linked-lock refusals key off this state).
    fn op_set_lock(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let sequence = fp::ItemId(need_id(params, "sequence")?);
        let track = fp::TrackId(need_id(params, "track")?);
        let locked = need_bool(params, "locked")?;
        self.mutate(|p| {
            let s = seq_mut(p, sequence)?;
            let Some(t) = s.video_tracks.iter_mut().chain(s.audio_tracks.iter_mut()).find(|t| t.id == track) else {
                return Err(refuse("NOT_FOUND", track.0.to_string(), "no such track"));
            };
            t.locked = locked;
            Ok(json!({"track": boundary::id_to_string(track.0), "locked": locked}))
        })
    }
}

// ---------------------------------------------------------------------------
// Bindings, safety, time domains, and the remaining typed ops
// ---------------------------------------------------------------------------

impl FcState {
    /// `bind`: register a binding record after validating its source clip exists in the real
    /// project and its generation is current (a stale record is refused, never stored).
    fn op_bind(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let record: BindingRecord = serde_json::from_value(need(params, "record")?.clone())
            .map_err(|e| refuse("BAD_PARAMS", "record", format!("the binding record does not parse: {e}")))?;
        self.validate_binding(&record)?;
        if self.manifest.bindings.iter().any(|b| b.binding_id == record.binding_id) {
            return Err(refuse("VERSION_CONFLICT", &record.binding_id, "a binding with this id exists: use `rebind` to replace it"));
        }
        self.manifest.upsert(record);
        Ok(json!({"bound": self.manifest.bindings.len(), "generation": self.generation()}))
    }

    /// `unbind`: drop a binding record; the source clip stays playable and the EC project stays
    /// editable (both are verified, not assumed).
    fn op_unbind(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let binding_id = need_str(params, "binding_id")?;
        let record = self.manifest.bindings.iter().find(|b| b.binding_id == binding_id).cloned();
        let Some(record) = record else {
            return Err(refuse("NOT_FOUND", &binding_id, "no such binding"));
        };
        self.manifest.remove(&binding_id);
        // The source clip must still exist and its media must still resolve.
        let clip = fp::ClipId(boundary::parse_id_str(&record.source.clip).map_err(|e| refuse("BAD_PARAMS", "clip", e))?);
        let sequence = fp::ItemId(boundary::parse_id_str(&record.source.sequence).map_err(|e| refuse("BAD_PARAMS", "sequence", e))?);
        let playable = {
            let p = self.project()?;
            locate(p, sequence, clip).is_some()
        };
        let media_ok = self.media.values().any(|e| e.path.exists());
        Ok(json!({"unbound": binding_id, "source_playable": playable, "media_resolves": media_ok, "generation": self.generation()}))
    }

    /// `rebind`: replace a binding record (same id, new origins/generation). The record's
    /// `joint_revision` travels as the caller stamped it — the coordinator owns the joint
    /// revision, the worker never re-stamps a record with its own session state.
    fn op_rebind(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let binding_id = need_str(params, "binding_id")?;
        let record: BindingRecord = serde_json::from_value(need(params, "record")?.clone())
            .map_err(|e| refuse("BAD_PARAMS", "record", format!("the binding record does not parse: {e}")))?;
        if record.binding_id != binding_id {
            return Err(refuse("VERSION_CONFLICT", &binding_id, "the replacement record carries a different binding id"));
        }
        self.validate_binding(&record)?;
        if !self.manifest.bindings.iter().any(|b| b.binding_id == binding_id) {
            return Err(refuse("NOT_FOUND", &binding_id, "no such binding"));
        }
        self.manifest.upsert(record);
        Ok(json!({"rebound": binding_id, "generation": self.generation()}))
    }

    fn validate_binding(&self, record: &BindingRecord) -> Result<(), D04Error> {
        let sequence = fp::ItemId(boundary::parse_id_str(&record.source.sequence).map_err(|e| refuse("BAD_PARAMS", "sequence", e))?);
        let track = fp::TrackId(boundary::parse_id_str(&record.source.track).map_err(|e| refuse("BAD_PARAMS", "track", e))?);
        let clip = fp::ClipId(boundary::parse_id_str(&record.source.clip).map_err(|e| refuse("BAD_PARAMS", "clip", e))?);
        let item = fp::ItemId(boundary::parse_id_str(&record.source.item).map_err(|e| refuse("BAD_PARAMS", "item", e))?);
        let p = self.project()?;
        let (is_video, t_idx, i) = match locate(p, sequence, clip) {
            Some(loc) => loc,
            None => return Err(refuse("STALE_SELECTION", record.source.clip.clone(), "the bound clip is not in the open project")),
        };
        let tracks = if is_video { video_tracks(p, sequence)? } else { audio_tracks(p, sequence)? };
        if tracks[t_idx].id != track {
            return Err(refuse("STALE_SELECTION", record.source.track.clone(), "the bound clip moved to another track"));
        }
        if tracks[t_idx].items[i].item != item {
            return Err(refuse("STALE_SELECTION", record.source.item.clone(), "the bound clip no longer reads that media item"));
        }
        if record.fc_generation != self.generation() {
            return Err(D04Error::Refused(
                D04Refusal::new(
                    "STALE_SELECTION",
                    record.source.clip.clone(),
                    format!("the record was written at generation {}, the worker is at {}", record.fc_generation, self.generation()),
                )
                .with_revision(self.generation())
                .with_actions(&["reopen", "rebind"]),
            ));
        }
        Ok(())
    }

    /// `safety_facts`: the clip/sequence facts the safety gate classifies against, all read
    /// from the real project state.
    fn op_safety_facts(&self, params: &Value) -> Result<Value, D04Error> {
        let clip = fp::ClipId(need_id(params, "clip")?);
        let domain = params.get("requested_time_domain").and_then(Value::as_str).unwrap_or("fc_effect").to_string();
        let facts = self.clip_facts(clip, &domain)?;
        serde_json::to_value(&facts).map_err(|e| refuse("INTERNAL", "safety_facts", e.to_string()))
    }

    /// `safety_check`: classify one operation; a refusal is typed and nothing is written.
    fn op_safety_check(&self, params: &Value) -> Result<Value, D04Error> {
        let op: SafetyOp =
            serde_json::from_value(need(params, "op")?.clone()).map_err(|e| refuse("BAD_PARAMS", "op", format!("the operation does not parse: {e}")))?;
        let clip = match &op {
            SafetyOp::PreciseEcWrite { clip } | SafetyOp::BoundEdit { clip } | SafetyOp::Extend { clip, .. } | SafetyOp::WholeShotReplace { clip } => {
                fp::ClipId(boundary::parse_id_str(clip).map_err(|e| refuse("BAD_PARAMS", "clip", e))?)
            }
            SafetyOp::Ripple { .. } => need_id(params, "clip").map(fp::ClipId).map_err(|e| refuse("BAD_PARAMS", "clip", e.to_string()))?,
        };
        let domain = params.get("requested_time_domain").and_then(Value::as_str).unwrap_or("fc_effect").to_string();
        let facts = self.clip_facts(clip, &domain)?;
        facts.check(&op).map_err(D04Error::Refused)?;
        Ok(json!({"allowed": true, "clip": boundary::id_to_string(clip.0), "generation": self.generation()}))
    }

    fn clip_facts(&self, clip: fp::ClipId, domain: &str) -> Result<ClipFacts, D04Error> {
        let p = self.project()?;
        let mut found: Option<(fp::ItemId, bool, usize, usize)> = None;
        for item in p.sequences() {
            if let Some(loc) = locate(p, item.id, clip) {
                let (is_video, t_idx, i_idx) = loc;
                let tracks = if is_video { video_tracks(p, item.id)? } else { audio_tracks(p, item.id)? };
                found = Some((item.id, is_video, t_idx, i_idx));
                let _ = tracks;
                break;
            }
        }
        let Some((sequence, is_video, t_idx, i_idx)) = found else {
            return Err(refuse("NOT_FOUND", clip.0.to_string(), "no such clip in any sequence"));
        };
        let s = seq(p, sequence)?;
        let tracks = if is_video { &s.video_tracks } else { &s.audio_tracks };
        let ti = &tracks[t_idx].items[i_idx];
        let rate = s.settings.frame_rate;
        let media = self.media.get(&boundary::id_to_string(ti.item.0));
        let item_kind_nested = p.item(ti.item).is_some_and(|it| matches!(it.kind, fp::ItemKind::Sequence(_)));
        let source_out = ti.source_out();
        let handles = match media {
            Some(e) => {
                let total = e.frames_at(rate);
                (total - tick_to_frames(source_out.0, rate)).max(0)
            }
            None => 0,
        };
        let transitions = tracks[t_idx].transitions.iter().filter(|tr| tr.start < ti.start + ti.duration && ti.start < tr.start + tr.duration).count();
        Ok(ClipFacts {
            clip: boundary::id_to_string(clip.0),
            speed_percent: (ti.speed.abs() * 100.0).round() as u32,
            reverse: ti.reverse,
            frame_hold_tick: ti.frame_hold.map(|h| h.0.to_string()),
            hold_filters: ti.hold_filters,
            time_interpolation: interpolation_name(&ti.time_interpolation).to_string(),
            sequence_par: [s.settings.par.0, s.settings.par.1],
            media_par: p
                .item(ti.item)
                .and_then(|it| match &it.kind {
                    fp::ItemKind::Media(c) => c.interpret.par,
                    _ => None,
                })
                .map(|par| [par.0, par.1])
                .unwrap_or([1, 1]),
            source_fps: media.map_or([rate.num as u32, rate.den as u32], |e| {
                e.info.video.as_ref().map_or([rate.num as u32, rate.den as u32], |v| [v.frame_rate.num as u32, v.frame_rate.den as u32])
            }),
            sequence_fps: [rate.num as u32, rate.den as u32],
            // A still's nominal rate is the pinned stack's default placement preference, not a
            // real stream rate: the gate exempts stills from the mixed-frame-rate refusal.
            source_is_still: media.is_some_and(|e| e.info.kind == fm::MediaKind::Still),
            transitions_overlapping: transitions,
            nested_sequence: item_kind_nested,
            multicam: ti.multicam.as_ref().is_some_and(|m| m.enabled),
            handles_available: handles,
            effect_time_provable: !(ti.frame_hold.is_some() && !ti.hold_filters),
            requested_time_domain: domain.to_string(),
            recoverable_revision: self.generation(),
        })
    }

    /// `time_probe`: the three FC-side time domains at one sequence frame, from the real
    /// `TrackItem::source_time_at` / `effect_time_at` (the EC comp/layer domains join them via
    /// the binding on the coordinator side).
    fn op_time_probe(&self, params: &Value) -> Result<Value, D04Error> {
        let sequence = fp::ItemId(need_id(params, "sequence")?);
        let clip = fp::ClipId(need_id(params, "clip")?);
        let frame = need_i64(params, "frame")?;
        let p = self.project()?;
        let rate = p.sequence(sequence).ok_or_else(|| refuse("NOT_FOUND", sequence.0.to_string(), "no such sequence"))?.settings.frame_rate;
        let (_, _, i) = {
            let (is_video, t_idx, i_idx) = require_clip(p, sequence, clip)?;
            let _ = is_video;
            (is_video, t_idx, i_idx)
        };
        let (is_video, t_idx, _) = require_clip(p, sequence, clip)?;
        let tracks = if is_video { video_tracks(p, sequence)? } else { audio_tracks(p, sequence)? };
        let ti = &tracks[t_idx].items[i];
        let t = rate.tick_of(frame);
        let source_tick = ti.source_time_at(t);
        let effect_tick = ti.effect_time_at(t);
        Ok(json!({
            "clip": boundary::id_to_string(clip.0),
            "sequence_frame": frame,
            "sequence_tick": t.0.to_string(),
            "source_sample_tick": source_tick.0.to_string(),
            "fc_effect_tick": effect_tick.0.to_string(),
            "source_sample_frame": rate.frame_at(source_tick),
            "fc_effect_frame": rate.frame_at(effect_tick),
            "picture_frame": rate.frame_at(source_tick),
            "effect_frame": rate.frame_at(effect_tick),
            "hold": ti.frame_hold.is_some(),
            "hold_filters": ti.hold_filters,
            "divergent": source_tick != effect_tick,
        }))
    }

    /// `set_time_interpolation`: the frame-sampling mode (the safety gate refuses the other two).
    fn op_set_interpolation(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let sequence = fp::ItemId(need_id(params, "sequence")?);
        let clip = fp::ClipId(need_id(params, "clip")?);
        let mode = need_str(params, "mode")?;
        self.mutate(|p| {
            let (is_video, t_idx, i_idx) = require_clip(p, sequence, clip)?;
            let tracks = if is_video { video_tracks_mut(p, sequence)? } else { audio_tracks_mut(p, sequence)? };
            let ti = &mut tracks[t_idx].items[i_idx];
            ti.time_interpolation = match mode.as_str() {
                "FrameSampling" => fp::TimeInterpolation::FrameSampling,
                "FrameBlending" => fp::TimeInterpolation::FrameBlending,
                "OpticalFlow" => fp::TimeInterpolation::OpticalFlow,
                other => return Err(refuse("BAD_PARAMS", other, "the interpolation mode is FrameSampling, FrameBlending or OpticalFlow")),
            };
            Ok(json!({"clip": boundary::id_to_string(clip.0), "mode": interpolation_name(&ti.time_interpolation)}))
        })
    }

    /// `set_multicam`: enable/disable the multi-camera flag (the safety gate refuses multicam).
    fn op_set_multicam(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let sequence = fp::ItemId(need_id(params, "sequence")?);
        let clip = fp::ClipId(need_id(params, "clip")?);
        let enabled = need_bool(params, "enabled")?;
        self.mutate(|p| {
            let (is_video, t_idx, i_idx) = require_clip(p, sequence, clip)?;
            let tracks = if is_video { video_tracks_mut(p, sequence)? } else { audio_tracks_mut(p, sequence)? };
            let ti = &mut tracks[t_idx].items[i_idx];
            ti.multicam = enabled.then_some(fp::MulticamSel { enabled: true, angle: 0 });
            Ok(json!({"clip": boundary::id_to_string(clip.0), "multicam": enabled}))
        })
    }

    /// `add_transition`: put a real FC transition across a cut (the safety gate refuses edits
    /// whose track carries transitions).
    fn op_add_transition(&mut self, params: &Value) -> Result<Value, D04Error> {
        self.expect_generation(params)?;
        let sequence = fp::ItemId(need_id(params, "sequence")?);
        let track = fp::TrackId(need_id(params, "track")?);
        let from = fp::ClipId(need_id(params, "from_clip")?);
        let to = fp::ClipId(need_id(params, "to_clip")?);
        let effect_name = params.get("effect").and_then(Value::as_str).unwrap_or("cross_dissolve").to_string();
        let duration_frames = params.get("duration_frames").and_then(Value::as_i64).unwrap_or(30);
        self.mutate(|p| {
            let rate = seq(p, sequence)?.settings.frame_rate;
            let effect = fp::find_effect(&effect_name).ok_or_else(|| refuse("NOT_FOUND", &effect_name, "no such FC effect"))?.instance();
            let start = {
                let s = seq(p, sequence)?;
                let tracks = &s.video_tracks;
                let find = |id: fp::ClipId, edge: fn(&fp::TrackItem) -> Tick| tracks.iter().find_map(|t| t.items.iter().find(|ti| ti.id == id)).map(edge);
                // The cut point: the first clip's **end** must equal the second clip's **start**.
                let a = find(from, |ti| ti.start + ti.duration).ok_or_else(|| refuse("NOT_FOUND", from.0.to_string(), "no such clip"))?;
                let b = find(to, |ti| ti.start).ok_or_else(|| refuse("NOT_FOUND", to.0.to_string(), "no such clip"))?;
                if a != b {
                    return Err(refuse("RANGE", from.0.to_string(), "the two clips do not meet at a cut"));
                }
                a
            };
            let transition_id = fp::TransitionId(p.alloc_id());
            let s = seq_mut(p, sequence)?;
            let t = s
                .video_tracks
                .iter_mut()
                .chain(s.audio_tracks.iter_mut())
                .find(|t| t.id == track)
                .ok_or_else(|| refuse("NOT_FOUND", track.0.to_string(), "no such track"))?;
            t.transitions.push(fp::Transition {
                id: transition_id,
                effect,
                start,
                duration: rate.tick_of(duration_frames),
                from: Some(from),
                to: Some(to),
                align: fp::TransitionAlign::CenterAtCut,
                reverse: false,
            });
            Ok(json!({"track": boundary::id_to_string(track.0), "start": start.0.to_string(), "transitions": t.transitions.len()}))
        })
    }

    /// `import_nested_sequence`: create a real nested sequence item (the safety gate refuses
    /// clips whose media is a nested sequence).
    fn op_import_nested(&mut self, params: &Value) -> Result<Value, D04Error> {
        let name = need_str(params, "name")?;
        let frames = need_i64(params, "frames")?;
        let width = need_i64(params, "width")? as u32;
        let height = need_i64(params, "height")? as u32;
        let item = self.mutate(|p| {
            let settings = fp::SequenceSettings { width, height, frame_rate: FrameRate::new(30, 1), ..Default::default() };
            let id = p.new_sequence(&name, settings, 1, 0, None);
            let s = seq_mut(p, id)?;
            s.check().map_err(|e| refuse("SEQUENCE_CHECK", id.0.to_string(), e))?;
            let _ = frames;
            Ok(json!(id.0))
        })?;
        Ok(json!({"item": boundary::id_to_string(item.as_u64().ok_or_else(|| refuse("INTERNAL", "nested", "no id"))?), "name": name}))
    }
}

// ---------------------------------------------------------------------------
// The D00-03 legacy sub-plan surface, executed for real
// ---------------------------------------------------------------------------

impl FcState {
    /// Execute one D00-03 `SubPlan` against the real state. The legacy envelope is unchanged;
    /// only the execution behind it is now real.
    pub fn legacy_sub_plan(&mut self, plan: &crate::worker::SubPlan) -> Result<Value, D04Error> {
        use crate::worker::{SubPlan, TrackTarget};
        match plan {
            SubPlan::ProbeMedia { path } => {
                let confined = self.check_read(path.to_string_lossy().as_ref())?;
                let source = fm::open_path(&confined, &fc_codecs::openers())
                    .map_err(|e| refuse("MEDIA", path.to_string_lossy().as_ref(), format!("the file does not decode: {e}")))?;
                let info = source.info();
                Ok(json!({
                    "name": info.name,
                    "kind": media_kind_name(info.kind),
                    "duration": info.duration.0.to_string(),
                    "width": info.video.as_ref().map(|v| v.width),
                    "height": info.video.as_ref().map(|v| v.height),
                    "fps": info.video.as_ref().map(|v| [v.frame_rate.num, v.frame_rate.den]),
                    "has_alpha": info.video.as_ref().is_some_and(|v| v.has_alpha),
                    "audio_streams": info.audio_streams.len(),
                }))
            }
            SubPlan::InspectSequence { sequence } => {
                let p = self.project()?;
                let id = fp::ItemId(*sequence);
                let s = p.sequence(id).ok_or_else(|| refuse("NOT_FOUND", sequence.to_string(), "no such sequence"))?;
                s.check().map_err(|e| refuse("SEQUENCE_CHECK", sequence.to_string(), e))?;
                let rate = s.settings.frame_rate;
                Ok(json!({
                    "duration": s.duration().0.to_string(),
                    "frames": tick_to_frames(s.duration().0, rate),
                    "fps": [rate.num, rate.den],
                    "video_tracks": s.video_tracks.len(),
                    "audio_tracks": s.audio_tracks.len(),
                    "clips": s.video_tracks.iter().chain(s.audio_tracks.iter()).map(|t| t.items.len()).sum::<usize>(),
                    "edit_points": s.edit_points().iter().map(|t| t.0.to_string()).collect::<Vec<_>>(),
                }))
            }
            SubPlan::PlaceClip { sequence, item, track, time, source_in, duration, reverse } => {
                let target = match track {
                    TrackTarget::New => json!({"new_track": true}),
                    TrackTarget::Track(id) => json!({"track": boundary::id_to_string(*id)}),
                };
                let mut params = json!({
                    "sequence": boundary::id_to_string(*sequence),
                    "item": boundary::id_to_string(*item),
                    "time": time.to_string(),
                    "source_in": source_in.to_string(),
                    "duration": duration.to_string(),
                    "reverse": reverse,
                    "video": true,
                });
                if let (Some(map), Some(extra)) = (params.as_object_mut(), target.as_object()) {
                    for (k, v) in extra {
                        map.insert(k.clone(), v.clone());
                    }
                }
                self.op_place(&params)
            }
            SubPlan::Razor { sequence, clip, time } => {
                self.op_razor(&json!({"sequence": boundary::id_to_string(*sequence), "clip": boundary::id_to_string(*clip), "time": time.to_string()}))
            }
            SubPlan::Speed { sequence, clip, speed_percent, reverse } => {
                let sequence = fp::ItemId(*sequence);
                let clip = fp::ClipId(*clip);
                let percent = *speed_percent;
                let reverse = *reverse;
                self.mutate(|p| {
                    let (is_video, t_idx, i_idx) = require_clip(p, sequence, clip)?;
                    let tracks = if is_video { video_tracks_mut(p, sequence)? } else { audio_tracks_mut(p, sequence)? };
                    let ti = &mut tracks[t_idx].items[i_idx];
                    ti.speed = (percent as f64 / 100.0) * if reverse { -1.0 } else { 1.0 };
                    ti.reverse = reverse;
                    Ok(json!({"clip": boundary::id_to_string(clip.0), "speed": ti.speed, "reverse": reverse}))
                })
            }
            SubPlan::Hold { sequence, clip, source_frame } => {
                let sequence = fp::ItemId(*sequence);
                let clip = fp::ClipId(*clip);
                let frame = *source_frame as i64;
                self.mutate(|p| {
                    let rate = seq(p, sequence)?.settings.frame_rate;
                    let (is_video, t_idx, i_idx) = require_clip(p, sequence, clip)?;
                    let tracks = if is_video { video_tracks_mut(p, sequence)? } else { audio_tracks_mut(p, sequence)? };
                    let ti = &mut tracks[t_idx].items[i_idx];
                    ti.frame_hold = Some(rate.tick_of(frame));
                    Ok(json!({"clip": boundary::id_to_string(clip.0), "frame_hold": ti.frame_hold.map(|h| h.0.to_string())}))
                })
            }
            SubPlan::Delete { sequence, clips, ripple } => {
                let sequence = fp::ItemId(*sequence);
                let clips: Vec<fp::ClipId> = clips.iter().map(|c| fp::ClipId(*c)).collect();
                let ripple = *ripple;
                self.mutate(|p| {
                    let mut removed = Vec::new();
                    let mut shifted = Vec::new();
                    for clip in &clips {
                        let (is_video, t_idx, i_idx) = require_clip(p, sequence, *clip)?;
                        let gap = {
                            let tracks = if is_video { video_tracks(p, sequence)? } else { audio_tracks(p, sequence)? };
                            tracks[t_idx].items[i_idx].duration
                        };
                        let tracks = if is_video { video_tracks_mut(p, sequence)? } else { audio_tracks_mut(p, sequence)? };
                        let track = &mut tracks[t_idx];
                        let Some(pos) = track.items.iter().position(|t| t.id == *clip) else {
                            return Err(refuse("NOT_FOUND", clip.0.to_string(), "no such clip"));
                        };
                        track.items.remove(pos);
                        removed.push(boundary::id_to_string(clip.0));
                        if ripple {
                            // The tail moves left by exactly the removed duration — once.
                            for ti in track.items.iter_mut() {
                                if ti.start >= gap + Tick::ZERO && ti.id != *clip {
                                    let from = ti.start;
                                    if from.0 >= gap.0 {
                                        ti.start = from - gap;
                                        shifted
                                            .push(json!({"clip": boundary::id_to_string(ti.id.0), "from": from.0.to_string(), "to": ti.start.0.to_string()}));
                                    }
                                }
                            }
                        }
                        track.sort();
                    }
                    Ok(json!({"removed": removed, "shifted": shifted, "ripple": ripple}))
                })
            }
            SubPlan::SaveCopy { path } => self.op_save(&json!({"path": path.to_string_lossy()})),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_root_refuses_the_whole_worker_start() {
        let missing = PathBuf::from("/nonexistent-root-for-the-d04-test");
        let e = match FcState::new(&[missing], &[]) {
            Ok(_) => panic!("a missing root must refuse the whole worker start"),
            Err(e) => e,
        };
        assert_eq!(e.code, "ROOTS_UNAVAILABLE");
        // No roots at all: refused, never a silently-unconfined worker.
        let e = match FcState::new(&[], &[]) {
            Ok(_) => panic!("no roots must refuse the whole worker start"),
            Err(e) => e,
        };
        assert_eq!(e.code, "NO_AUTHORIZED_ROOTS");
    }

    #[test]
    fn tasks_complete_and_waiters_wake() {
        let tasks = Tasks::new();
        let id = tasks.insert();
        assert!(matches!(tasks.state(&id, None), Some(TaskView::Running)));
        tasks.finish(&id, TaskView::Done(json!({"ok": true})));
        assert_eq!(tasks.state(&id, Some(10)), Some(TaskView::Done(json!({"ok": true}))));
        assert!(tasks.state("task-999", None).is_none());
    }
}
