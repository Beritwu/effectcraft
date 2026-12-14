//! The viewer's incremental frame cache (D03-03, docs/development/D03-precise-editing/README.md#d03-03):
//! presented frames reused across the revision an edit bumps, decided by the edit's
//! `dirty_spans` — never by the revision alone.
//!
//! The write revision and the frame-cache reuse are separate decisions, as in the desktop RAM
//! preview ([`effectcraft_ui_egui`]'s frame cache, which this is modelled after): an entry
//! records the revision it was rendered at, and a hit is allowed across any revision bump while
//! nothing dirty reached it. [`FrameCache::invalidate`] applies one published commit's spans:
//!
//! - `None` (unknown impact): **every** cached frame of the comp is dropped — the conservative
//!   answer, a full recompute (docs/native-sdk.zh-CN.md §4: `dirty_spans=None` 扩大重算).
//! - `Some([])`: every frame is **kept** — the runtime confirmed zero pixel impact.
//! - `Some(spans)`: only the frames whose comp-time window overlaps a span are dropped; the
//!   frame at a span's exclusive end is not among them when the shutter is 0.
//!
//! The cache is bounded (entries and bytes, least-recently-used eviction) and every drop is
//! accounted: [`CacheCounters`] records hits, misses, evictions, invalidations, purges and the
//! bytes released, so `viewer.cache_stats` / `cache_purge` can verify the release (A09/S08).
//!
//! Portable: no `std::net`, no threads of its own (the server's render workers call it under the
//! session lock, in the fixed session → cache order).

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::frame::PresentedFrame;

/// Most frames the cache holds by default (a 4K RGBA8 frame is ~33 MB; the byte bound below is
/// the real cap for big pictures, this one for many small ones).
pub const DEFAULT_MAX_ENTRIES: usize = 32;
/// Most frame bytes the cache holds by default (512 MiB).
pub const DEFAULT_MAX_BYTES: usize = 512 * 1024 * 1024;

/// The render scale as the cache's series key: thousandths, like the desktop preview's frame key
/// (a series rebuilt from the key has the same options as `1/3 = 0.333…`).
pub fn scale_millis(proxy: f64) -> u32 {
    let proxy = if proxy.is_finite() && proxy > 0.0 { proxy } else { 1.0 };
    (proxy * 1000.0).round().max(0.0) as u32
}

/// One cached frame's identity: the comp, the shown frame and the render series. The revision is
/// **not** part of the identity — reuse across revisions is the dirty-span decision below.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    comp: u64,
    frame: i64,
    scale: u32,
}

impl CacheKey {
    fn of(pf: &PresentedFrame) -> Self {
        Self { comp: pf.frame_ref.comp.0, frame: pf.frame_ref.frame.0, scale: scale_millis(pf.frame_ref.proxy_scale) }
    }
}

#[derive(Debug)]
struct Entry {
    pf: PresentedFrame,
    /// The session revision the frame was rendered at (bookkeeping and the per-comp summaries;
    /// reuse is decided by invalidation, not by this number).
    revision: u64,
}

/// What the cache has done so far: the counters `viewer.cache_stats` reports, including the
/// bytes every drop released (verified resource release on purge/evict).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheCounters {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub invalidations: u64,
    pub purges: u64,
    /// Bytes released by evictions, invalidations and purges.
    pub released_bytes: u64,
}

/// One comp's share of the cache (the per-comp summary `viewer.cache_stats` reports).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompSummary {
    pub comp: u64,
    pub entries: usize,
    pub bytes: u64,
    /// The revisions the comp's entries were rendered at (oldest and newest): the write revisions
    /// the cache spans, kept separate from the reuse decision.
    pub oldest_revision: u64,
    pub newest_revision: u64,
}

/// The cache's full report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheStatsView {
    pub entries: usize,
    pub bytes: u64,
    pub max_entries: usize,
    pub max_bytes: u64,
    pub counters: CacheCounters,
    pub comps: Vec<CompSummary>,
}

/// What one [`FrameCache::invalidate`] dropped and kept.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invalidation {
    pub dropped: usize,
    pub kept: usize,
    pub freed_bytes: u64,
}

/// What one purge released.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurgeReport {
    pub purged_entries: usize,
    pub freed_bytes: u64,
    /// Whether the release was verified: no entry of the purged scope remains and the cache's
    /// byte count dropped by exactly the released bytes.
    pub released: bool,
}

/// Whether a frame covering `[tick, tick + frame_duration)` (half-open) overlaps the inclusive
/// comp-time span `(s, e)`: the windows share at least one tick. Saturating arithmetic keeps an
/// extreme tick from overflowing.
pub fn frame_overlaps_span(tick: i64, frame_duration: i64, s: i64, e: i64) -> bool {
    tick <= e && tick.saturating_add(frame_duration) > s
}

#[derive(Debug)]
struct Inner {
    entries: HashMap<CacheKey, Entry>,
    /// Least-recently-used order, front = oldest.
    order: VecDeque<CacheKey>,
    bytes: usize,
    counters: CacheCounters,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A bounded incremental frame cache over presented frames (D03-03). The server renders through
/// the session (whose own content-keyed `LayerCache` reuses unchanged layers); this cache sits
/// above it and skips the whole-comp render while nothing dirty reached the frame.
#[derive(Debug)]
pub struct FrameCache {
    inner: Mutex<Inner>,
    max_entries: usize,
    max_bytes: usize,
}

impl Default for FrameCache {
    fn default() -> Self {
        Self::with_limits(DEFAULT_MAX_ENTRIES, DEFAULT_MAX_BYTES)
    }
}

impl FrameCache {
    /// A cache bounded to `max_entries` frames and `max_bytes` bytes.
    pub fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(Inner { entries: HashMap::new(), order: VecDeque::new(), bytes: 0, counters: CacheCounters::default() }),
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
        }
    }

    /// The cached frame for one comp frame at one proxy scale, or `None` on a miss. A hit moves
    /// the entry to the front of the reuse order; both count.
    pub fn get(&self, comp: u64, frame: i64, proxy: f64) -> Option<PresentedFrame> {
        let mut inner = lock(&self.inner);
        let key = CacheKey { comp, frame, scale: scale_millis(proxy) };
        let hit = inner.entries.get(&key).map(|entry| entry.pf.clone());
        match hit {
            Some(pf) => {
                inner.counters.hits += 1;
                if let Some(at) = inner.order.iter().position(|k| *k == key) {
                    inner.order.remove(at);
                }
                inner.order.push_back(key);
                Some(pf)
            }
            None => {
                inner.counters.misses += 1;
                None
            }
        }
    }

    /// Store one rendered frame (the newest wins on a key clash), evicting least-recently-used
    /// entries until the cache fits its bounds. The entry records the revision it was rendered
    /// at; reuse across revisions is the invalidation decision, not this number.
    pub fn insert(&self, pf: &PresentedFrame) {
        let mut inner = lock(&self.inner);
        let key = CacheKey::of(pf);
        let bytes = pf.rgba.len();
        if let Some(old) = inner.entries.insert(key, Entry { pf: pf.clone(), revision: pf.frame_ref.revision.0 }) {
            inner.bytes = inner.bytes.saturating_sub(old.pf.rgba.len());
            inner.counters.released_bytes = inner.counters.released_bytes.saturating_add(old.pf.rgba.len() as u64);
        }
        match inner.order.iter().position(|k| *k == key) {
            Some(_) => {}
            None => inner.order.push_back(key),
        }
        inner.bytes += bytes;
        while inner.entries.len() > self.max_entries || inner.bytes > self.max_bytes {
            let Some(victim) = inner.order.pop_front() else { break };
            let Some(entry) = inner.entries.remove(&victim) else { continue };
            inner.bytes = inner.bytes.saturating_sub(entry.pf.rgba.len());
            inner.counters.evictions += 1;
            inner.counters.released_bytes = inner.counters.released_bytes.saturating_add(entry.pf.rgba.len() as u64);
        }
    }

    /// Align the cache with one published commit (the receipt's `dirty_spans`, D03-03):
    /// `None` drops every frame of `comp` (unknown impact — full recompute); `Some([])` keeps
    /// every frame (confirmed zero pixel impact); `Some(spans)` drops only the frames whose
    /// comp-time window `[tick, tick + frame_duration)` overlaps a span. The answer reports what
    /// was dropped and kept and the bytes released.
    pub fn invalidate(&self, comp: u64, frame_duration: i64, spans: Option<&[(i64, i64)]>) -> Invalidation {
        let mut inner = lock(&self.inner);
        inner.counters.invalidations += 1;
        let mut dropped = 0;
        let mut freed = 0u64;
        let doomed: Vec<CacheKey> = inner
            .entries
            .iter()
            .filter(|(k, _)| k.comp == comp)
            .filter(|(_, entry)| {
                // The three rules: unknown drops everything; a confirmed-empty list keeps
                // everything; bounded spans drop only the overlapping frames.
                match spans {
                    None => true,
                    Some(spans) => !spans.is_empty() && spans.iter().any(|&(s, e)| frame_overlaps_span(entry.pf.frame_ref.tick, frame_duration.max(1), s, e)),
                }
            })
            .map(|(k, _)| *k)
            .collect();
        for key in &doomed {
            if let Some(entry) = inner.entries.remove(key) {
                inner.order.retain(|k| k != key);
                inner.bytes = inner.bytes.saturating_sub(entry.pf.rgba.len());
                freed = freed.saturating_add(entry.pf.rgba.len() as u64);
                dropped += 1;
            }
        }
        let kept = inner.entries.iter().filter(|(k, _)| k.comp == comp).count();
        inner.counters.released_bytes = inner.counters.released_bytes.saturating_add(freed);
        Invalidation { dropped, kept, freed_bytes: freed }
    }

    /// Drop every cached frame (a project replacement: comp ids may collide across generations).
    pub fn purge(&self) -> PurgeReport {
        let mut inner = lock(&self.inner);
        inner.counters.purges += 1;
        let entries = inner.entries.len();
        let freed = inner.bytes as u64;
        inner.entries.clear();
        inner.order.clear();
        inner.bytes = 0;
        inner.counters.released_bytes = inner.counters.released_bytes.saturating_add(freed);
        PurgeReport { purged_entries: entries, freed_bytes: freed, released: inner.entries.is_empty() && inner.bytes == 0 }
    }

    /// Drop one comp's cached frames (or every frame when `comp` is `None`).
    pub fn purge_comp(&self, comp: Option<u64>) -> PurgeReport {
        match comp {
            None => self.purge(),
            Some(comp) => {
                let mut inner = lock(&self.inner);
                inner.counters.purges += 1;
                let doomed: Vec<CacheKey> = inner.entries.keys().filter(|k| k.comp == comp).copied().collect();
                let mut freed = 0u64;
                let mut entries = 0;
                for key in &doomed {
                    if let Some(entry) = inner.entries.remove(key) {
                        inner.order.retain(|k| k != key);
                        inner.bytes = inner.bytes.saturating_sub(entry.pf.rgba.len());
                        freed = freed.saturating_add(entry.pf.rgba.len() as u64);
                        entries += 1;
                    }
                }
                inner.counters.released_bytes = inner.counters.released_bytes.saturating_add(freed);
                // The release is verified: no entry of the comp remains.
                let released = !inner.entries.keys().any(|k| k.comp == comp);
                PurgeReport { purged_entries: entries, freed_bytes: freed, released }
            }
        }
    }

    /// The cache's full report: the entries, the bytes, the bounds, the counters and one summary
    /// per comp (its entries and the write revisions its frames span).
    pub fn stats(&self) -> CacheStatsView {
        let inner = lock(&self.inner);
        let mut comps: Vec<CompSummary> = Vec::new();
        for comp in inner.entries.values().map(|e| e.pf.frame_ref.comp.0).collect::<std::collections::BTreeSet<_>>() {
            let held: Vec<&Entry> = inner.entries.values().filter(|e| e.pf.frame_ref.comp.0 == comp).collect();
            let bytes: u64 = held.iter().map(|e| e.pf.rgba.len() as u64).sum();
            comps.push(CompSummary {
                comp,
                entries: held.len(),
                bytes,
                oldest_revision: held.iter().map(|e| e.revision).min().unwrap_or(0),
                newest_revision: held.iter().map(|e| e.revision).max().unwrap_or(0),
            });
        }
        CacheStatsView {
            entries: inner.entries.len(),
            bytes: inner.bytes as u64,
            max_entries: self.max_entries,
            max_bytes: self.max_bytes as u64,
            counters: inner.counters,
            comps,
        }
    }

    /// The counters alone (the cheap read the frame routes attach to their answers).
    pub fn counters(&self) -> CacheCounters {
        lock(&self.inner).counters
    }

    /// Every comp the cache currently holds frames for (the edit routes align the cache with a
    /// commit for exactly these comps — a nested edit's receipt spans name the inner comp, while
    /// the frames the viewer shows may belong to an outer one).
    pub fn cached_comps(&self) -> Vec<u64> {
        lock(&self.inner).entries.keys().map(|k| k.comp).collect::<std::collections::BTreeSet<_>>().into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use effectcraft_contracts::ids::{CompId, Revision, SessionId};
    use effectcraft_contracts::refs::FrameRef;
    use effectcraft_contracts::time::CompFrame;

    fn frame(comp: u64, frame: i64, tick: i64, revision: u64, bytes: usize) -> PresentedFrame {
        PresentedFrame {
            frame_ref: FrameRef {
                id: format!("view-{comp}-{frame}-{revision}"),
                session: SessionId::new("s1"),
                epoch: Default::default(),
                revision: Revision::new(revision),
                comp: CompId::new(comp),
                requested_frame: CompFrame::new(frame),
                frame: CompFrame::new(frame),
                tick,
                fps_num: 30,
                fps_den: 1,
                width: 2,
                height: 2,
                display_width: 2,
                display_height: 2,
                proxy_scale: 1.0,
                pixel_format: "rgba8-srgb".into(),
                stride: 8,
                color_space: "srgb".into(),
                alpha: "straight".into(),
                render_fingerprint: "fp".into(),
            },
            rgba: vec![7; bytes],
            width: 2,
            height: 2,
            stride: 8,
        }
    }

    #[test]
    fn hits_and_misses_are_counted_and_lru_evicts() {
        let cache = FrameCache::with_limits(2, 1024);
        cache.insert(&frame(1, 10, 100, 1, 8));
        assert!(cache.get(1, 10, 1.0).is_some(), "the stored frame is a hit");
        assert!(cache.get(1, 11, 1.0).is_none(), "an absent frame is a miss");
        cache.insert(&frame(1, 11, 110, 1, 8));
        cache.insert(&frame(1, 12, 120, 1, 8));
        let stats = cache.stats();
        assert_eq!(stats.counters.hits, 1);
        assert_eq!(stats.counters.misses, 1);
        assert_eq!(stats.counters.evictions, 1, "the least-recently-used frame went");
        assert!(cache.get(1, 10, 1.0).is_none(), "frame 10 (the least recently used) was evicted");
        assert!(cache.get(1, 12, 1.0).is_some());
        assert_eq!(stats.bytes, 16, "two frames remain");
    }

    #[test]
    fn the_byte_bound_evicts_and_releases() {
        let cache = FrameCache::with_limits(8, 12);
        cache.insert(&frame(1, 10, 100, 1, 8));
        cache.insert(&frame(1, 11, 110, 1, 8));
        let stats = cache.stats();
        assert_eq!(stats.bytes, 8, "one frame over the byte bound was evicted");
        assert_eq!(stats.counters.evictions, 1);
        assert_eq!(stats.counters.released_bytes, 8, "the release is accounted");
    }

    #[test]
    fn invalidation_follows_the_three_dirty_span_rules() {
        let cache = FrameCache::default();
        let fd = 100;
        // Frames at ticks 0, 500, 1000 (each covering [tick, tick+100)).
        for (i, tick) in [0, 500, 1000].into_iter().enumerate() {
            cache.insert(&frame(1, i as i64, tick, 1 + i as u64, 8));
        }
        // Unknown impact: every frame of the comp goes.
        let r = cache.invalidate(1, fd, None);
        assert_eq!((r.dropped, r.kept, r.freed_bytes), (3, 0, 24));
        for (i, tick) in [0, 500, 1000].into_iter().enumerate() {
            cache.insert(&frame(1, i as i64, tick, 9, 8));
        }
        // Confirmed zero impact: every frame stays.
        let r = cache.invalidate(1, fd, Some(&[]));
        assert_eq!((r.dropped, r.kept), (0, 3));
        // Bounded spans: only the overlapping frames go — and the frame at a span's exclusive
        // end is not among them when the shutter is 0.
        let r = cache.invalidate(1, fd, Some(&[(450, 599)]));
        assert_eq!((r.dropped, r.kept), (1, 2), "the frame covering [500,600) overlapped [450,599]");
        assert!(cache.get(1, 0, 1.0).is_some(), "the frame at tick 0 stayed");
        assert!(cache.get(1, 2, 1.0).is_some(), "the frame at tick 1000 stayed");
        // Re-seed all three frames, then: a span ending just before a frame's first tick does
        // not drop that frame ([0,499] hits the frame at tick 0 ([0,100)) only).
        for (i, tick) in [0, 500, 1000].into_iter().enumerate() {
            cache.insert(&frame(1, i as i64, tick, 10, 8));
        }
        let r = cache.invalidate(1, fd, Some(&[(0, 499)]));
        assert_eq!((r.dropped, r.kept), (1, 2), "only the frame at tick 0 was hit");
        // Another comp is untouched.
        cache.insert(&frame(2, 0, 0, 10, 8));
        let r = cache.invalidate(1, fd, None);
        assert_eq!(r.dropped, 2);
        assert!(cache.get(2, 0, 1.0).is_some(), "the other comp's frames stay");
    }

    #[test]
    fn purge_releases_everything_and_verifies() {
        let cache = FrameCache::default();
        cache.insert(&frame(1, 0, 0, 1, 8));
        cache.insert(&frame(2, 0, 0, 1, 8));
        let all = cache.purge();
        assert_eq!((all.purged_entries, all.freed_bytes, all.released), (2, 16, true));
        assert!(cache.get(1, 0, 1.0).is_none());
        cache.insert(&frame(1, 0, 0, 2, 8));
        cache.insert(&frame(2, 0, 0, 2, 8));
        let one = cache.purge_comp(Some(1));
        assert_eq!((one.purged_entries, one.released), (1, true));
        assert!(cache.get(2, 0, 1.0).is_some(), "the other comp stays");
        let stats = cache.stats();
        assert_eq!(stats.comps.len(), 1);
        assert_eq!(stats.comps[0].comp, 2);
    }

    #[test]
    fn the_series_key_separates_proxy_scales() {
        assert_eq!(scale_millis(1.0), 1000);
        assert_eq!(scale_millis(0.5), 500);
        assert_eq!(scale_millis(0.3333333333), 333);
        assert_eq!(scale_millis(0.0), 1000, "a non-positive scale renders at full resolution");
        assert_eq!(scale_millis(f64::NAN), 1000);
        let cache = FrameCache::default();
        let mut half = frame(1, 10, 100, 1, 8);
        half.frame_ref.proxy_scale = 0.5;
        cache.insert(&half);
        assert!(cache.get(1, 10, 0.5).is_some(), "the proxy series hits itself");
        assert!(cache.get(1, 10, 1.0).is_none(), "the full-resolution series is a miss");
    }
}
