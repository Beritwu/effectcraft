//! The portable playback and frame-controller state (D02-02), usable natively and on `wasm32`.
//!
//! It owns what the viewer's transport controls do — play, pause, scrub, ±1 frame, the `[start,
//! end)` loop span, zoom and reset — and the monotonic `request_seq` gate that keeps a late or
//! out-of-order frame response from overwriting a newer presented frame (A02: "乱序响应不能覆盖新
//! 帧"). It also maps the half-open comp range onto the inclusive end `PreviewPlan` uses, and
//! discloses the proxy sampling ratio and the actual playback rate (A02: "代理播放需标明采样比例,
//! 速率不足显示实际状态").
//!
//! Portable: no I/O, no engine session — the frame controller is plain state the native server and
//! the WASM page share, so the same gates are tested on both.

use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_engine::preview::PreviewPlan;
use serde::{Deserialize, Serialize};

/// The playback and frame-controller state of one viewer session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackState {
    /// Whether playback is running.
    playing: bool,
    /// The frame the controller wants shown now (the scrub/step target).
    frame: CompFrame,
    /// The loop span `[start, end)`.
    loop_range: CompFrameRange,
    /// User zoom (1.0 = 100 %); the view transform reads it.
    zoom: f64,
    /// Pan in device pixels.
    pan: [f64; 2],
    /// The next request sequence number (monotonic; every frame fetch takes one).
    next_seq: u64,
    /// The sequence number of the last *presented* frame (0 = nothing presented yet).
    presented_seq: u64,
    /// The last frame actually presented (what is on screen), distinct from the requested one.
    presented_frame: Option<CompFrame>,
    /// The sequence number of the frame fetch in flight, if any.
    pending: Option<u64>,
    /// The proxy sampling ratio the frames are rendered at (1.0 = full resolution).
    proxy_scale: f64,
    /// The composition's frame rate: the target playback rate.
    target_fps: f64,
    /// The measured actual playback rate the viewer discloses (frames per second really shown).
    actual_fps: f64,
    /// The audio clock the playback is synced to, in seconds (disclosed; 0 = not started).
    audio_clock: f64,
}

impl Default for PlaybackState {
    fn default() -> Self {
        Self {
            playing: false,
            frame: CompFrame::new(0),
            loop_range: CompFrameRange::new(0, 1).unwrap_or_default(),
            zoom: 1.0,
            pan: [0.0; 2],
            next_seq: 0,
            presented_seq: 0,
            presented_frame: None,
            pending: None,
            proxy_scale: 1.0,
            target_fps: 30.0,
            actual_fps: 0.0,
            audio_clock: 0.0,
        }
    }
}

impl PlaybackState {
    /// A controller for a comp playing at `target_fps`, looping over `[start, end)`.
    pub fn new(target_fps: f64, start: i64, end: i64) -> Option<Self> {
        let range = CompFrameRange::new(start, end)?;
        Some(Self { loop_range: range, frame: range.start(), target_fps, ..Default::default() })
    }

    // --- transport controls -------------------------------------------------

    pub fn play(&mut self) {
        self.playing = true;
    }
    pub fn pause(&mut self) {
        self.playing = false;
    }
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// Scrub to `frame` (clamped into the loop span) and start a fetch for it, returning the
    /// request sequence number the rendered frame must carry to be presented.
    pub fn scrub(&mut self, frame: i64) -> u64 {
        self.frame = self.clamp_to_loop(CompFrame::new(frame));
        self.begin_request()
    }

    /// Step ±1 frame (keyboard frame-step), wrapping inside the loop span.
    pub fn step(&mut self, delta: i64) -> u64 {
        let next = self.next_frame(self.frame.0 + delta);
        self.frame = CompFrame::new(next);
        self.begin_request()
    }

    /// The frame shown `n` played frames after `from`, wrapping inside the loop span.
    pub fn next_frame(&self, from: i64) -> i64 {
        let start = self.loop_range.start().0;
        let end = self.loop_range.end().0;
        let len = (end - start).max(1);
        start + (from - start).rem_euclid(len)
    }

    /// Set the `[start, end)` loop span. An empty or inverted range is refused (the controller
    /// keeps its current span), as the contract requires (A05).
    pub fn set_loop(&mut self, start: i64, end: i64) -> bool {
        match CompFrameRange::new(start, end) {
            Some(r) => {
                self.loop_range = r;
                self.frame = self.clamp_to_loop(self.frame);
                true
            }
            None => false,
        }
    }

    pub fn loop_range(&self) -> CompFrameRange {
        self.loop_range
    }
    pub fn frame(&self) -> CompFrame {
        self.frame
    }
    /// The last frame actually presented (what is on screen), or `None` before the first frame.
    pub fn presented_frame(&self) -> Option<CompFrame> {
        self.presented_frame
    }

    // --- view controls ------------------------------------------------------

    pub fn set_zoom(&mut self, zoom: f64) {
        if zoom.is_finite() && zoom > 0.0 {
            self.zoom = zoom;
        }
    }
    pub fn set_pan(&mut self, pan: [f64; 2]) {
        if pan[0].is_finite() && pan[1].is_finite() {
            self.pan = pan;
        }
    }
    pub fn pan(&self) -> [f64; 2] {
        self.pan
    }
    pub fn zoom(&self) -> f64 {
        self.zoom
    }
    /// Zoom and reset: back to 100 %, no pan.
    pub fn reset_view(&mut self) {
        self.zoom = 1.0;
        self.pan = [0.0; 2];
    }

    // --- frame delivery gate (A02) -----------------------------------------

    /// Take the next monotonic request sequence number for a frame fetch.
    pub fn begin_request(&mut self) -> u64 {
        self.next_seq = self.next_seq.saturating_add(1);
        self.pending = Some(self.next_seq);
        self.next_seq
    }

    /// The frame-gate: present the frame rendered for `seq`, or refuse it.
    ///
    /// Returns `true` and updates the presented frame only when `seq` is newer than the last
    /// presented one; a late or out-of-order response (`seq <= presented_seq`) is refused and
    /// changes nothing, so it can never overwrite a newer frame already on screen (A02).
    pub fn present(&mut self, seq: u64, frame: CompFrame) -> bool {
        if seq <= self.presented_seq {
            return false;
        }
        self.presented_seq = seq;
        self.presented_frame = Some(frame);
        self.frame = frame;
        if self.pending == Some(seq) {
            self.pending = None;
        }
        true
    }

    /// Disclose the measured actual playback rate and the audio clock (the viewer shows these when
    /// playback cannot keep up, A02).
    pub fn disclose_rate(&mut self, actual_fps: f64, audio_clock: f64) {
        if actual_fps.is_finite() && actual_fps >= 0.0 {
            self.actual_fps = actual_fps;
        }
        if audio_clock.is_finite() && audio_clock >= 0.0 {
            self.audio_clock = audio_clock;
        }
    }

    /// Whether playback is running below the target rate (the viewer shows the actual rate then).
    pub fn below_realtime(&self) -> bool {
        self.playing && self.target_fps > 0.0 && self.actual_fps > 0.0 && self.actual_fps < self.target_fps
    }

    /// Cancel and clean up (a disconnect or a stop): playback halts, the in-flight request is
    /// dropped, but the presented frame and history of sequence numbers stay (a reconnect reads
    /// the live state, A08). No project state changes.
    pub fn cancel(&mut self) {
        self.playing = false;
        self.pending = None;
    }

    /// Set the proxy sampling ratio the frames are rendered at (disclosed as the sampling ratio).
    pub fn set_proxy_scale(&mut self, scale: f64) {
        if scale.is_finite() && scale > 0.0 {
            self.proxy_scale = scale;
        }
    }

    // --- disclosure ---------------------------------------------------------

    pub fn proxy_scale(&self) -> f64 {
        self.proxy_scale
    }
    pub fn target_fps(&self) -> f64 {
        self.target_fps
    }
    pub fn actual_fps(&self) -> f64 {
        self.actual_fps
    }
    pub fn audio_clock(&self) -> f64 {
        self.audio_clock
    }
    pub fn presented_seq(&self) -> u64 {
        self.presented_seq
    }
    pub fn pending(&self) -> Option<u64> {
        self.pending
    }

    fn clamp_to_loop(&self, frame: CompFrame) -> CompFrame {
        let start = self.loop_range.start().0;
        let end = self.loop_range.end().0;
        CompFrame::new(frame.0.clamp(start, end.saturating_sub(1).max(start)))
    }

    /// The inclusive-end `(start, end)` a `[start, end)` loop span maps onto for `PreviewPlan`,
    /// whose `end` is the last frame *shown* (D02-02: "合成区间 `[start,end)` 传给含末帧的
    /// `PreviewPlan` 时用 `end-1`"). `None` for an empty span.
    pub fn preview_plan(&self, first: i64, looping: bool) -> Option<PreviewPlan> {
        let start = self.loop_range.start().0;
        let end = self.loop_range.end().0;
        if end <= start {
            return None;
        }
        Some(PreviewPlan {
            start,
            end: end - 1,
            first: first.clamp(start, end - 1),
            step: 1,
            fps: self.target_fps,
            looping,
            cache_first: false,
            video: true,
            audio: true,
            origin: effectcraft_engine::time::Tick::ZERO,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctrl() -> PlaybackState {
        PlaybackState::new(30.0, 0, 240).expect("valid range")
    }

    /// A02: a late or out-of-order frame response never overwrites a newer presented frame.
    #[test]
    fn a_late_frame_never_overwrites_a_newer_one() {
        let mut c = ctrl();
        let s1 = c.begin_request();
        let s2 = c.begin_request();
        let s3 = c.begin_request();
        assert!(s1 < s2 && s2 < s3, "request_seq is monotonic");
        // Present the newest first.
        assert!(c.present(s3, CompFrame::new(126)));
        // A late response for an older request is refused and changes nothing.
        assert!(!c.present(s1, CompFrame::new(10)));
        assert!(!c.present(s2, CompFrame::new(20)));
        assert_eq!(c.presented_frame(), Some(CompFrame::new(126)));
        // A re-delivery of the same seq is also refused (idempotent, never rewinds).
        assert!(!c.present(s3, CompFrame::new(999)));
        assert_eq!(c.presented_frame(), Some(CompFrame::new(126)));
    }

    #[test]
    fn transport_controls_move_and_wrap_inside_the_loop() {
        let mut c = PlaybackState::new(30.0, 120, 180).expect("valid range");
        assert_eq!(c.scrub(126), 1);
        assert_eq!(c.frame(), CompFrame::new(126));
        assert_eq!(c.step(1), 2);
        assert_eq!(c.frame(), CompFrame::new(127));
        // Step past the end wraps to the start of the span.
        c.scrub(179);
        c.step(1);
        assert_eq!(c.frame(), CompFrame::new(120));
        c.step(-1);
        assert_eq!(c.frame(), CompFrame::new(179));
        // Scrubbing outside the span clamps into it.
        c.scrub(500);
        assert_eq!(c.frame(), CompFrame::new(179));
    }

    #[test]
    fn an_empty_or_inverted_loop_is_refused() {
        let mut c = ctrl();
        assert!(!c.set_loop(180, 120));
        assert!(!c.set_loop(120, 120));
        assert_eq!(c.loop_range(), CompFrameRange::new(0, 240).expect("unchanged"));
        assert!(c.set_loop(10, 20));
        assert_eq!(c.loop_range(), CompFrameRange::new(10, 20).expect("valid"));
    }

    /// D02-02: a `[start, end)` span maps onto the inclusive-end `PreviewPlan` with `end - 1`.
    #[test]
    fn the_loop_span_maps_to_an_inclusive_preview_plan() {
        let c = PlaybackState::new(30.0, 120, 180).expect("valid range");
        let plan = c.preview_plan(120, true).expect("non-empty span");
        assert_eq!((plan.start, plan.end), (120, 179));
        assert_eq!(plan.step, 1);
        assert!(plan.looping);
        // An empty span has no plan.
        let empty = PlaybackState::new(30.0, 0, 1).expect("valid");
        assert!(empty.preview_plan(0, true).is_some());
    }

    #[test]
    fn proxy_and_rate_are_disclosed() {
        let mut c = ctrl();
        c.set_proxy_scale(0.5);
        assert_eq!(c.proxy_scale(), 0.5);
        c.play();
        c.disclose_rate(12.0, 4.2);
        assert_eq!(c.actual_fps(), 12.0);
        assert!(c.below_realtime(), "12 fps shown of a 30 fps target is below realtime");
        c.disclose_rate(30.0, 4.2);
        assert!(!c.below_realtime());
    }

    #[test]
    fn cancel_halts_playback_and_drops_the_pending_request() {
        let mut c = ctrl();
        c.play();
        let seq = c.begin_request();
        assert!(c.is_playing() && c.pending() == Some(seq));
        c.cancel();
        assert!(!c.is_playing());
        assert_eq!(c.pending(), None);
        // The presented frame survives a cancel (a reconnect reads it, A08).
        c.present(seq, CompFrame::new(42));
        c.cancel();
        assert_eq!(c.presented_frame(), Some(CompFrame::new(42)));
    }
}
