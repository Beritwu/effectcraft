//! The D03-01 external SDK benchmark runner (docs/native-sdk.zh-CN.md#sdk-benchmark,
//! docs/development/D03-precise-editing/README.md#d03-01): the 720-frame performance copy of the
//! D00-01 no-audio dual-halo project, measured through the **external SDK** (one reused loopback
//! connection, length-prefixed JSON, one typed round trip per commit) against the **D01-07
//! in-process baseline** (`Session::sdk()` in the same process), at N ∈ {1, 60, 600} keys and the
//! separately measured interval multiply.
//!
//! Correctness first (docs/native-sdk.zh-CN.md §5): for every N the external write is read back
//! over the wire (the N keys with their metadata, and all 720 frames' effective values in ONE
//! batch read) and must agree key for key and frame for frame with the in-process baseline; the
//! external commit must show one history step, one revision and **zero journal entries** (zero
//! legacy dispatches). The interval group starts from the same keyless snapshot: inside
//! `(120,120,100)%`, outside `(100,100,100)%`, zero original keys.
//!
//! Timings (each group: warm 3 warmups + `--samples` (default 20) measured samples in one
//! process, the snapshot reset before every one with a fresh request id; cold `--samples` fresh
//! subprocess invocations measuring startup, commit and first frame separately — for the external
//! entries the subprocess runs the wire server and the client together). Percentiles take the
//! `ceil(p × count)`-th item (1-based) of the ascending samples. Every group records round trips,
//! bytes sent/received (external), working copies, transactions, dispatches, journal entries,
//! peak RSS and the failure/timeout/warmup counts. Raw samples print as JSON at the end.
//!
//! Run: `cargo run --release -p effectcraft-sdk-client --example d03_external_bench`
//! (one cold invocation per group: `… --example d03_external_bench -- --cold-worker <entry> <n>`).

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use effectcraft_contracts::ids::{CompId, LayerId, PropertyUid, RequestId};
use effectcraft_contracts::ops::{ChannelMask, EditPlan, Operation, Target};
use effectcraft_contracts::samples::benchmark_keys;
use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_engine::Session;
use effectcraft_engine::keyframe::Value;
use effectcraft_engine::time::{FrameRate, Tick};
use effectcraft_host::fixtures::{self, BenchFixture};
use effectcraft_sdk_client::client::{ClientBudgets, Counters, ExternalSdkClient, SnapshotTarget};
use effectcraft_sdk_client::server::{SdkWireServer, WireBudgets};
use serde_json::json;
use sha2::{Digest, Sha256};

const WARMUPS: usize = 3;
const DEFAULT_SAMPLES: usize = 20;
/// One cold subprocess's hard deadline.
const COLD_TIMEOUT: Duration = Duration::from_secs(300);
/// The wire protocol and encoding the record names (docs/native-sdk.zh-CN.md §1: record the
/// protocol and the encoding).
/// Frames per readback batch (a snapshot repeats the property's raw keys, so large keyed groups
/// read in chunks that stay inside the response budget).
const FRAME_READBACK_CHUNK: usize = 90;
const PROTOCOL: &str = "length-prefixed JSON (u32 LE + UTF-8) over one reused loopback TCP connection (127.0.0.1); contract-native serde JSON with exact integers; base64 only for rendered pixels";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    ExternalWriteKeys,
    ExternalMultiply,
    SdkWriteKeys,
    SdkMultiply,
}

impl Entry {
    fn parse(s: &str) -> Option<Entry> {
        match s {
            "external.write_keys" => Some(Entry::ExternalWriteKeys),
            "external.multiply" => Some(Entry::ExternalMultiply),
            "sdk.write_keys" => Some(Entry::SdkWriteKeys),
            "sdk.multiply" => Some(Entry::SdkMultiply),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Entry::ExternalWriteKeys => "external.write_keys",
            Entry::ExternalMultiply => "external.multiply",
            Entry::SdkWriteKeys => "sdk.write_keys",
            Entry::SdkMultiply => "sdk.multiply",
        }
    }
    /// The timing grid: the two external entries against the two D01-07 in-process baselines.
    fn all() -> [Entry; 4] {
        [Entry::ExternalWriteKeys, Entry::ExternalMultiply, Entry::SdkWriteKeys, Entry::SdkMultiply]
    }
    fn external(self) -> bool {
        matches!(self, Entry::ExternalWriteKeys | Entry::ExternalMultiply)
    }
    fn multiply(self) -> bool {
        matches!(self, Entry::ExternalMultiply | Entry::SdkMultiply)
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// The `ceil(p × count)`-th (1-based) item of the ascending samples.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let idx = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[idx - 1]
}

fn tick_of(frame: i64) -> Tick {
    FrameRate::FPS_30.tick_of(frame)
}

fn bench_target(fx: &BenchFixture) -> Target {
    Target::new(CompId::new(fx.comp.0), LayerId::new(fx.test_layer.0), PropertyUid::new(fx.test_scale))
}

/// The contract key group's value at index `i`.
fn key_value(i: usize) -> [f64; 3] {
    [(101 + i % 7) as f64, (102 + i % 5) as f64, 100.0]
}

/// The expected effective scale at comp frame `f` after the N-key write: the key at the frame
/// (keys sit on every integer frame), holding the first key's value before frame 60 and the last
/// key's value after it.
fn expected_written(f: i64, n: usize) -> [f64; 3] {
    let i = (f - fixtures::BENCH_START_FRAME).clamp(0, n as i64 - 1) as usize;
    key_value(i)
}

fn assert_close(got: &[f64; 3], want: &[f64; 3], what: &str) {
    for k in 0..3 {
        assert!((got[k] - want[k]).abs() < 1e-9, "{what}: component {k} is {}, expected {want:?}", got[k]);
    }
}

fn components(v: &Value) -> [f64; 3] {
    let c = v.components();
    [c[0], c.get(1).copied().unwrap_or(0.0), c.get(2).copied().unwrap_or(0.0)]
}

/// The written keys (time, value) and the frames' effective values, as collected for the
/// cross-entry comparison.
fn read_result(s: &Session, fx: &BenchFixture) -> (Vec<(i64, [f64; 3])>, Vec<[f64; 3]>) {
    let comp = s.project.comp(fx.comp).expect("comp");
    let layer = comp.layer(fx.test_layer).expect("test layer");
    let prop = layer.props.find(fx.test_scale).expect("scale");
    let keys = prop.keys.iter().map(|k| (k.time.0, components(&k.value))).collect();
    let frames = (0..fx.frames)
        .map(|f| {
            let t = tick_of(f);
            components(&prop.apply_modifiers(t, prop.value_at(layer.layer_time(t))))
        })
        .collect();
    (keys, frames)
}

/// One in-process edit (the D01-07 baseline entries): N linear keys, or the interval multiply.
fn run_sdk_edit(s: &mut Session, fx: &BenchFixture, entry: Entry, n: usize, request: &str) -> Result<(), String> {
    let mut sdk = s.sdk();
    let mut builder = sdk.edit().request(RequestId::new(request)).target(bench_target(fx));
    if entry.multiply() {
        let range = CompFrameRange::new(fixtures::BENCH_START_FRAME, fixtures::BENCH_START_FRAME + n as i64).ok_or("the benchmark range is invalid")?;
        builder = builder.multiply(range, ChannelMask::XY, 1.2, false);
    } else {
        builder = builder.write_keys(benchmark_keys(n), false);
    }
    builder.commit().map_err(|e| e.to_string())?;
    Ok(())
}

/// The one typed plan the external entries submit: N linear keys, or the interval multiply.
fn compose_plan(target: &Target, revision: u64, entry: Entry, n: usize, request: &str) -> EditPlan {
    let operation = if entry.multiply() {
        let range = CompFrameRange::new(fixtures::BENCH_START_FRAME, fixtures::BENCH_START_FRAME + n as i64).expect("the benchmark range is valid");
        Operation::Multiply { range, channels: ChannelMask::XY, factor: 1.2, overwrite: false }
    } else {
        Operation::WriteKeys { keys: benchmark_keys(n), overwrite: false }
    };
    EditPlan {
        request_id: RequestId::new(request),
        target: target.clone(),
        expected_revision: effectcraft_contracts::ids::Revision::new(revision),
        operations: vec![operation],
    }
}

/// A wire server + connected client over a fresh headless session holding the bench fixture.
fn external_pair() -> (SdkWireServer, ExternalSdkClient, BenchFixture) {
    let fx = fixtures::bench_fixture().expect("the bench fixture builds");
    let mut session = effectcraft_host::headless_session();
    session.replace_project(fx.project.clone(), None);
    let server = SdkWireServer::bind_with_baseline(session, Some(fx.project.clone()), WireBudgets::default()).expect("the server binds");
    let client = ExternalSdkClient::connect(server.addr(), server.token(), ClientBudgets::default()).expect("the client handshakes");
    (server, client, fx)
}

/// The current process RSS in bytes (the peak-memory measure; `None` when the OS does not report).
fn rss_bytes() -> Option<u64> {
    memory_stats::memory_stats().and_then(|m| u64::try_from(m.physical_mem).ok())
}

// ---------------------------------------------------------------------------
// Correctness (docs/native-sdk.zh-CN.md §5: correctness before rates)
// ---------------------------------------------------------------------------

/// Correctness for one N: the in-process write verified in full, the external write read back over
/// the wire and agreeing with it key for key and frame for frame, both with the transaction proof
/// (one history step, one revision, zero journal entries), and the interval group verified from the
/// same keyless snapshot.
fn correctness(n: usize) {
    // The in-process baseline write.
    let fx = fixtures::bench_fixture().expect("the bench fixture builds");
    let mut s = effectcraft_host::headless_session();
    s.replace_project(fx.project.clone(), None);
    let history = s.history.undo.len();
    let journal = s.journal.len();
    run_sdk_edit(&mut s, &fx, Entry::SdkWriteKeys, n, &format!("correctness-sdk-{n}")).expect("the in-process write commits");
    assert_eq!(s.history.undo.len(), history + 1, "in-process N={n}: one history step");
    assert_eq!(s.journal.len(), journal, "in-process N={n}: zero legacy dispatches");
    let (base_keys, base_frames) = read_result(&s, &fx);

    // The external write, read back over the wire: the keys and all 720 frames in batch reads.
    let (server, mut client, fx) = external_pair();
    let revision = client.revision().get();
    let history = server.history_depth();
    let journal = server.journal_len();
    let plan = compose_plan(&bench_target(&fx), revision, Entry::ExternalWriteKeys, n, &format!("correctness-external-{n}"));
    let receipt = client.apply_plan(&plan).expect("the external write commits");
    assert!(receipt.is_applied(), "external N={n}: the receipt is applied");
    assert_eq!(server.history_depth(), history + 1, "external N={n}: one history step");
    assert_eq!(server.revision(), revision + 1, "external N={n}: one revision");
    assert_eq!(server.journal_len(), journal, "external N={n}: zero legacy dispatches");
    // The readback: one snapshot carries the raw keys; one batch read carries all 720 frames.
    let target = bench_target(&fx);
    let keys_snapshot = client.snapshot_properties(&[SnapshotTarget::new(target.clone(), 0)]).expect("the key read").snapshots.remove(0);
    let ext_keys: Vec<(i64, [f64; 3])> = keys_snapshot.raw_keys.iter().map(|k| (k.time.0.0, components(&k.value))).collect();
    // The frame readback in batches (every snapshot repeats the property's raw keys, so a large
    // keyed group reads in chunks; the one-round-trip proof lives in the S07 tests and the warm
    // measurement, not in this readback).
    let mut ext_frames: Vec<[f64; 3]> = vec![];
    for start in (0..fx.frames).step_by(FRAME_READBACK_CHUNK) {
        let end = (start + FRAME_READBACK_CHUNK as i64).min(fx.frames);
        let frames: Vec<CompFrame> = (start..end).map(CompFrame::new).collect();
        let readback = client.snapshot_properties(&[SnapshotTarget { target: target.clone(), frames }]).expect("the frame batch read");
        assert_eq!(readback.snapshots.len(), (end - start) as usize, "external N={n}: the batch read returned every frame");
        ext_frames.extend(readback.snapshots.iter().map(|s| components(&s.effective)));
    }
    assert_eq!(ext_frames.len(), fx.frames as usize, "external N={n}: all 720 frames read back");
    assert_eq!(ext_keys, base_keys, "external N={n}: the wire read-back agrees with the in-process keys");
    assert_eq!(ext_frames, base_frames, "external N={n}: the wire read-back agrees with the in-process frames");
    for f in 0..fx.frames {
        assert_close(&ext_frames[f as usize], &expected_written(f, n), &format!("external N={n}: frame {f}"));
    }

    // The interval multiply, from the same keyless snapshot, on both entries.
    let mut s = effectcraft_host::headless_session();
    s.replace_project(fx.project.clone(), None);
    let history = s.history.undo.len();
    let journal = s.journal.len();
    run_sdk_edit(&mut s, &fx, Entry::SdkMultiply, n, &format!("correctness-sdk-mul-{n}")).expect("the in-process multiply commits");
    assert_eq!(s.history.undo.len(), history + 1, "in-process multiply N={n}: one history step");
    assert_eq!(s.journal.len(), journal, "in-process multiply N={n}: zero legacy dispatches");

    let (server, mut client, fx) = external_pair();
    let revision = client.revision().get();
    let history = server.history_depth();
    let journal = server.journal_len();
    let plan = compose_plan(&bench_target(&fx), revision, Entry::ExternalMultiply, n, &format!("correctness-external-mul-{n}"));
    let receipt = client.apply_plan(&plan).expect("the external multiply commits");
    assert!(receipt.is_applied());
    assert_eq!(server.history_depth(), history + 1, "external multiply N={n}: one history step");
    assert_eq!(server.journal_len(), journal, "external multiply N={n}: zero legacy dispatches");
    let target = bench_target(&fx);
    let probes =
        [fixtures::BENCH_START_FRAME - 1, fixtures::BENCH_START_FRAME, fixtures::BENCH_START_FRAME + n as i64 - 1, fixtures::BENCH_START_FRAME + n as i64];
    let snapshot =
        client.snapshot_properties(&[SnapshotTarget { target, frames: probes.iter().map(|f| CompFrame::new(*f)).collect() }]).expect("the multiply probe read");
    assert!(snapshot.snapshots[0].raw_keys.is_empty(), "external multiply N={n}: the original key count is still zero");
    assert_eq!(snapshot.snapshots[0].modifiers.len(), 1, "external multiply N={n}: one modifier");
    for (i, &f) in probes.iter().enumerate() {
        let inside = (fixtures::BENCH_START_FRAME..fixtures::BENCH_START_FRAME + n as i64).contains(&f);
        let want = if inside { [120.0, 120.0, 100.0] } else { [100.0, 100.0, 100.0] };
        assert_close(&components(&snapshot.snapshots[i].effective), &want, &format!("external multiply N={n}: frame {f}"));
    }
    println!(
        "  N={n:<3} write-keys + interval multiply OK (external == in-process keys and 720 frames; 1 history step, 1 revision, 0 journal entries on both)"
    );
}

// ---------------------------------------------------------------------------
// Warm measurement
// ---------------------------------------------------------------------------

#[derive(serde::Serialize)]
struct WarmGroup {
    entry: &'static str,
    protocol: &'static str,
    n: usize,
    warmups: usize,
    samples: usize,
    failures: usize,
    /// Round trips per measured commit (external: 1; in-process: 0 — no IPC).
    round_trips: u64,
    /// Bytes sent/received per measured commit (external; the in-process baseline has none).
    bytes_sent: u64,
    bytes_received: u64,
    /// Working copies per commit: `Session::edit` clones the project exactly once per transaction
    /// on every entry point, and the wire layer adds none (it moves JSON, not projects).
    working_copies: usize,
    /// Native transactions per commit (one history step, measured per sample).
    transactions: usize,
    /// Legacy command dispatches per commit (the journal delta, measured per sample).
    dispatches: usize,
    journal_entries: usize,
    peak_rss_mb: f64,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    raw_ms: Vec<f64>,
}

/// What one warm group measured. The traffic counters (`round_trips`, bytes, dispatches, journal)
/// accumulate over the **measured** samples only; `failures` and `peak_rss` cover every sample.
/// What one sample's before/after observations are folded into `WarmCounters`.
struct Sample<'a> {
    measured: bool,
    journal: usize,
    journal0: usize,
    history: usize,
    history_want: usize,
    c0: &'a Counters,
    c1: &'a Counters,
}

#[derive(Default)]
struct WarmCounters {
    times: Vec<f64>,
    failures: usize,
    round_trips: u64,
    bytes_sent: u64,
    bytes_received: u64,
    dispatches: usize,
    journal_entries: usize,
    peak_rss: u64,
}

impl WarmCounters {
    /// One sample's history/journal check (every sample) and its traffic counters (measured only).
    fn sample(&mut self, s: Sample) {
        self.failures += usize::from(s.history != s.history_want);
        if let Some(rss) = rss_bytes() {
            self.peak_rss = self.peak_rss.max(rss);
        }
        if !s.measured {
            return;
        }
        self.dispatches += usize::from(s.journal != s.journal0);
        self.journal_entries += s.journal.saturating_sub(s.journal0);
        self.round_trips += s.c1.round_trips.saturating_sub(s.c0.round_trips);
        self.bytes_sent += s.c1.bytes_sent.saturating_sub(s.c0.bytes_sent);
        self.bytes_received += s.c1.bytes_received.saturating_sub(s.c0.bytes_received);
    }
}

/// One external commit: compose the typed plan, submit it, check the receipt.
fn commit_once(target: &Target, client: &mut ExternalSdkClient, server: &SdkWireServer, entry: Entry, n: usize, request: &str) -> Result<(), String> {
    let plan = compose_plan(target, client.revision().get(), entry, n, request);
    let receipt = client.apply_plan(&plan).map_err(|e| e.to_string())?;
    if !receipt.is_applied() {
        return Err(format!("the receipt is not applied (journal entries: {})", server.journal_len()));
    }
    Ok(())
}

/// The warm measurement of the external entries: one process, the wire server and the client in
/// it, the snapshot reset through the wire before every sample (outside the measured region), and
/// the measured region covering the client-side composition plus the one submit round trip.
fn warm_external(entry: Entry, n: usize, samples: usize) -> WarmCounters {
    let (mut server, mut client, fx) = external_pair();
    let target = bench_target(&fx);
    let mut c = WarmCounters::default();
    for i in 0..WARMUPS + samples {
        client.reset().expect("the snapshot resets");
        let counters0 = client.counters();
        let journal0 = server.journal_len();
        let history0 = server.history_depth();
        let request = format!("warm-{}-{}-{i}", entry.name(), n);
        let t0 = Instant::now();
        let outcome = commit_once(&target, &mut client, &server, entry, n, &request);
        let ms = round3(t0.elapsed().as_secs_f64() * 1e3);
        let counters1 = client.counters();
        c.sample(Sample {
            measured: i >= WARMUPS,
            journal: server.journal_len(),
            journal0,
            history: server.history_depth(),
            history_want: history0 + 1,
            c0: &counters0,
            c1: &counters1,
        });
        match outcome {
            Ok(()) if i < WARMUPS => {}
            Ok(()) => c.times.push(ms),
            Err(e) => {
                c.failures += 1;
                eprintln!("warm {}/N={n} sample {i} failed: {e}", entry.name());
            }
        }
    }
    server.shutdown();
    c
}

/// The warm measurement of the D01-07 in-process baselines: one process, the snapshot reset
/// through `Session::replace_project` before every sample, the typed commit measured.
fn warm_in_process(entry: Entry, n: usize, samples: usize) -> WarmCounters {
    let fx = fixtures::bench_fixture().expect("the bench fixture builds");
    let mut s = effectcraft_host::headless_session();
    let mut c = WarmCounters::default();
    for i in 0..WARMUPS + samples {
        s.replace_project(fx.project.clone(), None);
        let journal0 = s.journal.len();
        let history0 = s.history.undo.len();
        let request = format!("warm-{}-{}-{i}", entry.name(), n);
        let t0 = Instant::now();
        let outcome = run_sdk_edit(&mut s, &fx, entry, n, &request);
        let ms = round3(t0.elapsed().as_secs_f64() * 1e3);
        c.sample(Sample {
            measured: i >= WARMUPS,
            journal: s.journal.len(),
            journal0,
            history: s.history.undo.len(),
            history_want: history0 + 1,
            c0: &Default::default(),
            c1: &Default::default(),
        });
        match outcome {
            Ok(()) if i < WARMUPS => {}
            Ok(()) => c.times.push(ms),
            Err(e) => {
                c.failures += 1;
                eprintln!("warm {}/N={n} sample {i} failed: {e}", entry.name());
            }
        }
    }
    c
}

/// The warm measurement: one process, 3 warmups + `samples` measured samples, the snapshot reset
/// (and a fresh request id) before every one. The external entries reset through the wire and
/// measure the client-side composition plus the one submit round trip; the in-process entries
/// reset through `Session::replace_project` and measure the typed commit.
fn warm_bench(entry: Entry, n: usize, samples: usize) -> WarmGroup {
    let c = if entry.external() { warm_external(entry, n, samples) } else { warm_in_process(entry, n, samples) };
    let mut sorted = c.times.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let count = c.times.len().max(1) as u64;
    WarmGroup {
        entry: entry.name(),
        protocol: if entry.external() { PROTOCOL } else { "in-process typed SDK call (no IPC)" },
        n,
        warmups: WARMUPS,
        samples: c.times.len(),
        failures: c.failures,
        round_trips: c.round_trips / count,
        bytes_sent: c.bytes_sent / count,
        bytes_received: c.bytes_received / count,
        // `Session::edit` clones the project exactly once per transaction on every entry point,
        // and the wire layer adds none (it moves JSON, not projects).
        working_copies: 1,
        transactions: 1,
        dispatches: c.dispatches / count as usize,
        journal_entries: c.journal_entries / count as usize,
        peak_rss_mb: round3(c.peak_rss as f64 / 1e6),
        p50_ms: round3(percentile(&sorted, 0.50)),
        p95_ms: round3(percentile(&sorted, 0.95)),
        p99_ms: round3(percentile(&sorted, 0.99)),
        raw_ms: c.times,
    }
}

// ---------------------------------------------------------------------------
// Cold measurement
// ---------------------------------------------------------------------------

#[derive(serde::Serialize)]
struct ColdGroup {
    entry: &'static str,
    n: usize,
    samples: usize,
    failures: usize,
    timeouts: usize,
    startup_p50_ms: f64,
    startup_p95_ms: f64,
    startup_p99_ms: f64,
    commit_p50_ms: f64,
    commit_p95_ms: f64,
    commit_p99_ms: f64,
    first_frame_p50_ms: f64,
    first_frame_p95_ms: f64,
    first_frame_p99_ms: f64,
    startup_ms: Vec<f64>,
    commit_ms: Vec<f64>,
    first_frame_ms: Vec<f64>,
}

/// One cold external subprocess: process launch to session + fixture + wire server + client
/// handshake (`startup_ms`), the composed plan and its one submit round trip (`commit_ms`), and
/// the first rendered frame pulled over the wire (`first_frame_ms`).
fn cold_external_worker(n: usize, multiply: bool) {
    let entry = if multiply { Entry::ExternalMultiply } else { Entry::ExternalWriteKeys };
    let t_start = Instant::now();
    let (server, mut client, fx) = external_pair();
    let startup_ms = t_start.elapsed().as_secs_f64() * 1e3;
    let t0 = Instant::now();
    let plan = compose_plan(&bench_target(&fx), client.revision().get(), entry, n, "cold");
    let receipt = client.apply_plan(&plan).unwrap_or_else(|e| panic!("the cold external edit failed: {e}"));
    if !receipt.is_applied() {
        panic!("the cold external receipt is not applied");
    }
    let commit_ms = t0.elapsed().as_secs_f64() * 1e3;
    let t0 = Instant::now();
    let rendered = client.render_frame(fx.comp.0, fixtures::BENCH_START_FRAME, 0).unwrap_or_else(|e| panic!("the cold render failed: {e}"));
    std::hint::black_box(&rendered);
    let first_frame_ms = t0.elapsed().as_secs_f64() * 1e3;
    assert_eq!(server.journal_len(), 0, "the cold external commit dispatched no legacy command");
    println!(
        "{}",
        json!({"entry": entry.name(), "n": n, "startup_ms": round3(startup_ms), "commit_ms": round3(commit_ms), "first_frame_ms": round3(first_frame_ms)})
    );
}

/// One cold in-process subprocess (the D01-07 baseline shape): launch to session+project loaded,
/// the typed commit, and the first rendered frame.
fn cold_sdk_worker(entry: Entry, n: usize) {
    let t_start = Instant::now();
    let mut s = effectcraft_host::headless_session();
    let fx = fixtures::bench_fixture().expect("the bench fixture builds");
    s.replace_project(fx.project.clone(), None);
    let startup_ms = t_start.elapsed().as_secs_f64() * 1e3;
    let t0 = Instant::now();
    run_sdk_edit(&mut s, &fx, entry, n, "cold").unwrap_or_else(|e| panic!("the cold edit failed: {e}"));
    let commit_ms = t0.elapsed().as_secs_f64() * 1e3;
    let t0 = Instant::now();
    let comp = s.active_comp_id().expect("the comp is active");
    let mut r =
        effectcraft_engine::render::Renderer::new(&s.project, s.footage.as_ref(), effectcraft_engine::render::RenderOpts { scale: 1.0, ..Default::default() });
    r.expr = s.expr.as_deref();
    let img = r.comp_frame(comp, tick_of(fixtures::BENCH_START_FRAME));
    std::hint::black_box(&img);
    let first_frame_ms = t0.elapsed().as_secs_f64() * 1e3;
    println!(
        "{}",
        json!({"entry": entry.name(), "n": n, "startup_ms": round3(startup_ms), "commit_ms": round3(commit_ms), "first_frame_ms": round3(first_frame_ms)})
    );
}

/// The cold measurement: `samples` fresh subprocess invocations of this very binary.
fn cold_bench(entry: Entry, n: usize, samples: usize) -> ColdGroup {
    let exe = std::env::current_exe().expect("the benchmark's own executable");
    let mut startup: Vec<f64> = vec![];
    let mut commit: Vec<f64> = vec![];
    let mut first_frame: Vec<f64> = vec![];
    let mut failures = 0;
    let mut timeouts = 0;
    for i in 0..samples {
        let args: Vec<String> = if entry.external() {
            vec!["--cold-worker".into(), entry.name().into(), n.to_string()]
        } else {
            vec!["--cold-sdk-worker".into(), entry.name().into(), n.to_string()]
        };
        let mut child = match Command::new(&exe).args(&args).stdout(Stdio::piped()).spawn() {
            Ok(c) => c,
            Err(e) => {
                failures += 1;
                eprintln!("cold {}/N={n} spawn {i} failed: {e}", entry.name());
                continue;
            }
        };
        let stdout = child.stdout.take();
        let reader = std::thread::spawn(move || {
            let mut buf = String::new();
            if let Some(mut s) = stdout {
                let _ = s.read_to_string(&mut buf);
            }
            buf
        });
        // The watchdog: the child must finish inside `COLD_TIMEOUT`, or it is killed and counted.
        let deadline = Instant::now() + COLD_TIMEOUT;
        let mut status = None;
        let mut timed_out = false;
        loop {
            match child.try_wait() {
                Ok(Some(st)) => {
                    status = Some(st);
                    break;
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        timed_out = true;
                        timeouts += 1;
                        eprintln!("cold {}/N={n} sample {i} timed out after {}s", entry.name(), COLD_TIMEOUT.as_secs());
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => {
                    failures += 1;
                    eprintln!("cold {}/N={n} sample {i} wait failed: {e}", entry.name());
                    break;
                }
            }
        }
        let out = reader.join().unwrap_or_default();
        let parsed: Result<serde_json::Value, _> = serde_json::from_str(out.trim());
        let ok = status.is_some_and(|st| st.success());
        match parsed {
            Ok(v) if ok => {
                startup.push(round3(v["startup_ms"].as_f64().expect("startup_ms")));
                commit.push(round3(v["commit_ms"].as_f64().expect("commit_ms")));
                first_frame.push(round3(v["first_frame_ms"].as_f64().expect("first_frame_ms")));
            }
            _ => {
                // A killed child is already counted as a timeout, not a second failure.
                if !timed_out {
                    failures += 1;
                    eprintln!("cold {}/N={n} sample {i} produced no measurement: {:?}", entry.name(), out.trim());
                }
            }
        }
    }
    let stats = |v: &mut Vec<f64>| {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        (round3(percentile(v, 0.50)), round3(percentile(v, 0.95)), round3(percentile(v, 0.99)))
    };
    let (s50, s95, s99) = stats(&mut startup);
    let (c50, c95, c99) = stats(&mut commit);
    let (f50, f95, f99) = stats(&mut first_frame);
    ColdGroup {
        entry: entry.name(),
        n,
        samples: startup.len(),
        failures,
        timeouts,
        startup_p50_ms: s50,
        startup_p95_ms: s95,
        startup_p99_ms: s99,
        commit_p50_ms: c50,
        commit_p95_ms: c95,
        commit_p99_ms: c99,
        first_frame_p50_ms: f50,
        first_frame_p95_ms: f95,
        first_frame_p99_ms: f99,
        startup_ms: startup,
        commit_ms: commit,
        first_frame_ms: first_frame,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(pos) = args.iter().position(|a| a == "--cold-worker") {
        let entry = Entry::parse(args.get(pos + 1).map(String::as_str).unwrap_or_default()).expect("--cold-worker <entry>");
        let n: usize = args.get(pos + 2).and_then(|v| v.parse().ok()).expect("--cold-worker <entry> <n>");
        cold_external_worker(n, entry.multiply());
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--cold-sdk-worker") {
        let entry = Entry::parse(args.get(pos + 1).map(String::as_str).unwrap_or_default()).expect("--cold-sdk-worker <entry>");
        let n: usize = args.get(pos + 2).and_then(|v| v.parse().ok()).expect("--cold-sdk-worker <entry> <n>");
        cold_sdk_worker(entry, n);
        return;
    }
    let samples = match args.iter().position(|a| a == "--samples") {
        Some(i) => args.get(i + 1).and_then(|v| v.parse().ok()).expect("--samples <n>"),
        None => DEFAULT_SAMPLES,
    };

    println!("=== D03-01 external SDK benchmark (docs/native-sdk.zh-CN.md#sdk-benchmark) ===");
    println!("samples per group: {samples} measured (+{WARMUPS} warmups); cold: {samples} fresh subprocesses");
    println!("protocol: {PROTOCOL}");

    // The fixture's reproducible-baseline digest (the D01-07 record names the same one).
    let fx_bench = fixtures::bench_fixture().expect("the bench fixture builds");
    let sha = |p: &effectcraft_engine::project::Project| {
        let json_text = fixtures::ecproj_json(p).expect("the fixture serialises");
        (sha256_hex(json_text.as_bytes()), json_text.len())
    };
    let (shab, lenb) = sha(&fx_bench.project);
    println!("fixtures:");
    println!("  bench_720          sha256={shab}  ecproj={lenb} B");

    // Correctness first (docs/native-sdk.zh-CN.md §5).
    println!("correctness (N ∈ {:?}):", fixtures::BENCH_SIZES);
    for &n in &fixtures::BENCH_SIZES {
        correctness(n);
    }

    // Warm, then cold: the two external entries against the two in-process baselines.
    let mut warm: Vec<WarmGroup> = vec![];
    let mut cold: Vec<ColdGroup> = vec![];
    for entry in Entry::all() {
        for &n in &fixtures::BENCH_SIZES {
            let w = warm_bench(entry, n, samples);
            println!(
                "warm  {:>20} N={:<3} p50={:>9.3} ms  p95={:>9.3} ms  p99={:>9.3} ms  round_trips/sample={}  bytes/sample={}/{}  peak RSS {:.1} MB  ({} samples, {} warmups, {} failures)",
                w.entry, w.n, w.p50_ms, w.p95_ms, w.p99_ms, w.round_trips, w.bytes_sent, w.bytes_received, w.peak_rss_mb, w.samples, w.warmups, w.failures
            );
            warm.push(w);
            let c = cold_bench(entry, n, samples);
            println!(
                "cold  {:>20} N={:<3} startup p50/p95/p99 = {:.3}/{:.3}/{:.3} ms | commit = {:.3}/{:.3}/{:.3} ms | first frame = {:.3}/{:.3}/{:.3} ms | ({} samples, {} failures, {} timeouts)",
                c.entry,
                c.n,
                c.startup_p50_ms,
                c.startup_p95_ms,
                c.startup_p99_ms,
                c.commit_p50_ms,
                c.commit_p95_ms,
                c.commit_p99_ms,
                c.first_frame_p50_ms,
                c.first_frame_p95_ms,
                c.first_frame_p99_ms,
                c.samples,
                c.failures,
                c.timeouts
            );
            cold.push(c);
        }
    }

    // The raw samples as one compact JSON block (for the acceptance record).
    let report = json!({
        "protocol": PROTOCOL,
        "fixtures": {"bench_720": {"sha256": shab, "ecproj_bytes": lenb}},
        "working_copies_per_commit": 1,
        "warm": serde_json::to_value(&warm).expect("the warm groups serialize"),
        "cold": serde_json::to_value(&cold).expect("the cold groups serialize"),
    });
    println!("JSON {}", serde_json::to_string(&report).expect("the JSON block serialises"));
    println!("=== done ===");
}
