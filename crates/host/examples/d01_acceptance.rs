//! The D01-07 / SDK-scale benchmark runner (docs/native-sdk.zh-CN.md#sdk-benchmark,
//! docs/development/D01-native-sdk/README.md#d01-07): the 720-frame performance copy of the D00-01
//! no-audio dual-halo project, the three write-key entry points (`prop.addKey` one command per
//! key, `engine.batch` one command with N steps, the typed `SdkSession::edit`), and the interval
//! multiply measured separately on the typed SDK — the legacy entry points cannot apply an
//! interval modifier natively, and a per-frame `prop.set` rewrite would bake the curve into keys,
//! which S03 forbids (docs/native-sdk.zh-CN.md §3 A).
//!
//! Correctness first (docs/native-sdk.zh-CN.md §5: "先验证正确性，再报告实测速率"): for
//! N ∈ {1, 60, 600} every entry point writes the shared contract key group
//! (`benchmark_keys`: layer tick `(60+i) × 8 467 200 000`, value `(101+i%7, 102+i%5, 100)`), the
//! N keys, their interpolation and all 720 frames' effective values are verified (holds before
//! frame 60 and after the last key), and the three entry points must agree key for key and frame
//! for frame. The interval group starts from the same keyless snapshot: inside `(120,120,100)%`,
//! outside `(100,100,100)%`, zero original keys, ±1-tick boundary probes.
//!
//! Timings (each group: warm 3 warmups + `--samples` (default 20) measured samples in one
//! process, resetting the snapshot and using a fresh request id per sample; cold `--samples`
//! fresh subprocess invocations measuring startup, commit and first-frame separately). Percentiles
//! take the `ceil(p × count)`-th item (1-based) of the ascending samples. Failures, timeouts and
//! warmup counts are reported per group. Raw samples print as JSON at the end.
//!
//! Run: `cargo run --release -p effectcraft-host --example d01_acceptance`
//! (one cold invocation per group: `… --example d01_acceptance -- --cold-worker <entry> <n>`).

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use effectcraft_contracts::ids::{CompId, LayerId as CLayerId, PropertyUid, RequestId};
use effectcraft_contracts::ops::{ChannelMask, Target};
use effectcraft_contracts::samples::benchmark_keys;
use effectcraft_contracts::time::CompFrameRange;
use effectcraft_engine::Session;
use effectcraft_engine::keyframe::{Interp, Value};
use effectcraft_engine::time::{FrameRate, Tick};
use effectcraft_host::fixtures::{self, BenchFixture};
use serde_json::json;
use sha2::{Digest, Sha256};

const WARMUPS: usize = 3;
const DEFAULT_SAMPLES: usize = 20;
/// One cold subprocess's hard deadline.
const COLD_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    AddKeyLoop,
    EngineBatch,
    SdkWriteKeys,
    SdkMultiply,
}

impl Entry {
    fn parse(s: &str) -> Option<Entry> {
        match s {
            "prop.addKey" => Some(Entry::AddKeyLoop),
            "engine.batch" => Some(Entry::EngineBatch),
            "sdk.write_keys" => Some(Entry::SdkWriteKeys),
            "sdk.multiply" => Some(Entry::SdkMultiply),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Entry::AddKeyLoop => "prop.addKey",
            Entry::EngineBatch => "engine.batch",
            Entry::SdkWriteKeys => "sdk.write_keys",
            Entry::SdkMultiply => "sdk.multiply",
        }
    }
    /// The timing grid: the three write entry points, then the separately measured multiply.
    fn all() -> [Entry; 4] {
        [Entry::AddKeyLoop, Entry::EngineBatch, Entry::SdkWriteKeys, Entry::SdkMultiply]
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
    Target::new(CompId::new(fx.comp.0), CLayerId::new(fx.test_layer.0), PropertyUid::new(fx.test_scale))
}

/// One edit through one entry point: N linear keys on the bench test layer's scale
/// (`prop.addKey` per key, `engine.batch` over N steps, the typed SDK), or the interval multiply
/// `XY × 1.2` on `[60, 60+N)` (typed SDK only).
fn run_edit(s: &mut Session, fx: &BenchFixture, entry: Entry, n: usize, request: &str) -> Result<(), String> {
    match entry {
        Entry::AddKeyLoop => {
            for i in 0..n {
                s.execute_checked(
                    "prop.addKey",
                    json!({
                        "layer": fx.test_layer.0,
                        "path": "transform/scale",
                        "time": (fixtures::BENCH_START_FRAME + i as i64) as f64 / 30.0,
                        "value": [101 + i % 7, 102 + i % 5, 100],
                    }),
                )
                .map_err(|e| format!("prop.addKey {i}: {e}"))?;
            }
            Ok(())
        }
        Entry::EngineBatch => {
            let steps: Vec<serde_json::Value> = (0..n)
                .map(|i| {
                    json!({
                        "command": "prop.addKey",
                        "params": {
                            "layer": fx.test_layer.0,
                            "path": "transform/scale",
                            "time": (fixtures::BENCH_START_FRAME + i as i64) as f64 / 30.0,
                            "value": [101 + i % 7, 102 + i % 5, 100],
                        },
                    })
                })
                .collect();
            s.execute_checked("engine.batch", json!({"label": "Benchmark", "steps": steps})).map_err(|e| e.to_string())?;
            Ok(())
        }
        Entry::SdkWriteKeys => {
            s.sdk()
                .edit()
                .request(RequestId::new(request))
                .target(bench_target(fx))
                .write_keys(benchmark_keys(n), false)
                .commit()
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        Entry::SdkMultiply => {
            let range = CompFrameRange::new(fixtures::BENCH_START_FRAME, fixtures::BENCH_START_FRAME + n as i64).ok_or("the benchmark range is invalid")?;
            s.sdk()
                .edit()
                .request(RequestId::new(request))
                .target(bench_target(fx))
                .multiply(range, ChannelMask::XY, 1.2, false)
                .commit()
                .map_err(|e| e.to_string())?;
            Ok(())
        }
    }
}

/// The contract key group's value at index `i`.
fn key_value(i: usize) -> [f64; 3] {
    [(101 + i % 7) as f64, (102 + i % 5) as f64, 100.0]
}

/// The expected effective scale at comp frame `f` after the N-key write: the key at the frame
/// (keys sit on every integer frame), holding the first key's value before frame 60 and the last
/// key's value after it.
fn expected_written(f: i64, n: usize) -> [f64; 3] {
    let first = fixtures::BENCH_START_FRAME;
    let i = (f - first).clamp(0, n as i64 - 1) as usize;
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

/// The written keys and the 720 frames' effective values, as collected for the cross-entry
/// comparison.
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

/// Correctness for one N: the write verified on every entry point, the three agreeing, the SDK's
/// one-history-step/zero-dispatch proof, and the interval multiply verified separately.
fn correctness(n: usize) {
    let fx = fixtures::bench_fixture().expect("the bench fixture builds");
    let mut results: Vec<(Vec<(i64, [f64; 3])>, Vec<[f64; 3]>)> = vec![];
    for entry in [Entry::AddKeyLoop, Entry::EngineBatch, Entry::SdkWriteKeys] {
        let mut s = effectcraft_host::headless_session();
        s.replace_project(fx.project.clone(), None);
        let history = s.history.undo.len();
        let journal = s.journal.len();
        let t0 = Instant::now();
        run_edit(&mut s, &fx, entry, n, &format!("correctness-{}-{n}", entry.name())).expect("the edit commits");
        let elapsed = t0.elapsed();
        // The keys: N of them at the contract's times, values and linear interpolation.
        let comp = s.project.comp(fx.comp).expect("comp");
        let prop = comp.layer(fx.test_layer).expect("layer").props.find(fx.test_scale).expect("scale");
        assert_eq!(prop.keys.len(), n, "{} N={n}: key count", entry.name());
        for (i, k) in prop.keys.iter().enumerate() {
            assert_eq!(k.time, Tick((fixtures::BENCH_START_FRAME + i as i64) * fixtures::BENCH_FRAME_TICKS), "{} N={n}: key {i} time", entry.name());
            assert_eq!(k.value, Value::Vec3(key_value(i)), "{} N={n}: key {i} value", entry.name());
            assert_eq!((k.in_interp, k.out_interp), (Interp::Linear, Interp::Linear), "{} N={n}: key {i} interpolation", entry.name());
        }
        // All 720 frames: the key at the frame, holding outside the written range.
        for f in 0..fx.frames {
            let t = tick_of(f);
            let v = components(&prop.apply_modifiers(t, prop.value_at(comp.layer(fx.test_layer).expect("layer").layer_time(t))));
            assert_close(&v, &expected_written(f, n), &format!("{} N={n}: frame {f}", entry.name()));
        }
        // The ±1-tick probes around the written range.
        let last = fixtures::BENCH_START_FRAME + n as i64 - 1;
        let eff = |s: &Session, t: Tick| -> [f64; 3] {
            let comp = s.project.comp(fx.comp).expect("comp");
            let layer = comp.layer(fx.test_layer).expect("layer");
            let prop = layer.props.find(fx.test_scale).expect("scale");
            components(&prop.apply_modifiers(t, prop.value_at(layer.layer_time(t))))
        };
        assert_close(&eff(&s, Tick(tick_of(fixtures::BENCH_START_FRAME).0 - 1)), &key_value(0), &format!("{} N={n}: tick before", entry.name()));
        assert_close(&eff(&s, tick_of(fixtures::BENCH_START_FRAME)), &key_value(0), &format!("{} N={n}: first key", entry.name()));
        assert_close(&eff(&s, tick_of(last)), &key_value(n - 1), &format!("{} N={n}: last key", entry.name()));
        assert_close(&eff(&s, Tick(tick_of(last).0 + 1)), &key_value(n - 1), &format!("{} N={n}: tick after", entry.name()));
        // The typed SDK's transaction proof: one history step, zero legacy dispatches.
        if entry == Entry::SdkWriteKeys {
            assert_eq!(s.history.undo.len(), history + 1, "N={n}: one history step");
            assert_eq!(s.journal.len(), journal, "N={n}: zero legacy command dispatches");
        }
        results.push(read_result(&s, &fx));
        println!(
            "  write-keys {:>14} N={:<3} OK ({} keys, 720 frames, edits in {:.1} ms{})",
            entry.name(),
            n,
            n,
            elapsed.as_secs_f64() * 1e3,
            if entry == Entry::SdkWriteKeys { ", 1 history step, 0 journal entries" } else { "" }
        );
    }
    // The three entry points agree key for key and frame for frame (the same effective output).
    for (a, b) in [(0, 1), (0, 2), (1, 2)] {
        assert_eq!(results[a].0, results[b].0, "entries {a}/{b} wrote different keys at N={n}");
        assert_eq!(results[a].1, results[b].1, "entries {a}/{b} render different frames at N={n}");
    }
    // The interval multiply, from the same keyless snapshot: inside (120,120,100)%, outside
    // (100,100,100)%, zero original keys, ±1-tick boundaries.
    let mut s = effectcraft_host::headless_session();
    s.replace_project(fx.project.clone(), None);
    let history = s.history.undo.len();
    let journal = s.journal.len();
    let t0 = Instant::now();
    run_edit(&mut s, &fx, Entry::SdkMultiply, n, &format!("correctness-multiply-{n}")).expect("the multiply commits");
    let elapsed = t0.elapsed();
    let comp = s.project.comp(fx.comp).expect("comp");
    let layer = comp.layer(fx.test_layer).expect("layer");
    let prop = layer.props.find(fx.test_scale).expect("scale");
    assert!(prop.keys.is_empty(), "N={n}: the original key count is still zero");
    assert_eq!(prop.modifiers.len(), 1, "N={n}: one modifier");
    let eff = |t: Tick| components(&prop.apply_modifiers(t, prop.value_at(layer.layer_time(t))));
    for f in 0..fx.frames {
        let v = eff(tick_of(f));
        let want =
            if (fixtures::BENCH_START_FRAME..fixtures::BENCH_START_FRAME + n as i64).contains(&f) { [120.0, 120.0, 100.0] } else { [100.0, 100.0, 100.0] };
        assert_close(&v, &want, &format!("multiply N={n}: frame {f}"));
    }
    let start = tick_of(fixtures::BENCH_START_FRAME);
    let end = tick_of(fixtures::BENCH_START_FRAME + n as i64);
    assert_close(&eff(Tick(start.0 - 1)), &[100.0, 100.0, 100.0], &format!("multiply N={n}: tick before"));
    assert_close(&eff(start), &[120.0, 120.0, 100.0], &format!("multiply N={n}: first tick inside"));
    assert_close(&eff(Tick(end.0 - 1)), &[120.0, 120.0, 100.0], &format!("multiply N={n}: last tick inside"));
    assert_close(&eff(end), &[100.0, 100.0, 100.0], &format!("multiply N={n}: tick past the end"));
    assert_eq!(s.history.undo.len(), history + 1, "N={n}: one history step");
    assert_eq!(s.journal.len(), journal, "N={n}: zero legacy command dispatches");
    println!("  interval multiply  N={:<3} OK (inside (120,120,100)%, outside (100,100,100)%, 0 keys, ±1-tick, {:.1} ms)", n, elapsed.as_secs_f64() * 1e3);
}

#[derive(serde::Serialize)]
struct WarmGroup {
    entry: &'static str,
    n: usize,
    warmups: usize,
    samples: usize,
    failures: usize,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    raw_ms: Vec<f64>,
}

/// The warm measurement: one process, 3 warmups + `samples` measured samples, the snapshot reset
/// (and a fresh request id) before every one.
fn warm_bench(entry: Entry, n: usize, samples: usize) -> WarmGroup {
    let fx = fixtures::bench_fixture().expect("the bench fixture builds");
    let mut s = effectcraft_host::headless_session();
    let mut times: Vec<f64> = vec![];
    let mut failures = 0;
    for i in 0..WARMUPS + samples {
        s.replace_project(fx.project.clone(), None);
        s.journal.clear();
        s.drain_events();
        let request = format!("warm-{}-{}-{i}", entry.name(), n);
        let t0 = Instant::now();
        let outcome = run_edit(&mut s, &fx, entry, n, &request);
        let ms = round3(t0.elapsed().as_secs_f64() * 1e3);
        match outcome {
            Ok(()) if i < WARMUPS => {}
            Ok(()) => times.push(ms),
            Err(e) => {
                failures += 1;
                eprintln!("warm {}/N={n} sample {i} failed: {e}", entry.name());
            }
        }
    }
    let mut sorted = times.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    WarmGroup {
        entry: entry.name(),
        n,
        warmups: WARMUPS,
        samples: times.len(),
        failures,
        p50_ms: round3(percentile(&sorted, 0.50)),
        p95_ms: round3(percentile(&sorted, 0.95)),
        p99_ms: round3(percentile(&sorted, 0.99)),
        raw_ms: times,
    }
}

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

/// One cold subprocess: process launch to session+project loaded (`startup_ms`), the edit
/// (`commit_ms`), and the first rendered frame after the edit (`first_frame_ms`).
fn cold_worker(entry: Entry, n: usize) {
    let t_start = Instant::now();
    let mut s = effectcraft_host::headless_session();
    let fx = fixtures::bench_fixture().expect("the bench fixture builds");
    s.replace_project(fx.project.clone(), None);
    let startup_ms = t_start.elapsed().as_secs_f64() * 1e3;
    let t0 = Instant::now();
    run_edit(&mut s, &fx, entry, n, "cold").unwrap_or_else(|e| panic!("the cold edit failed: {e}"));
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
        let mut child = match Command::new(&exe).args(["--cold-worker", entry.name(), &n.to_string()]).stdout(Stdio::piped()).spawn() {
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
        cold_worker(entry, n);
        return;
    }
    let samples = match args.iter().position(|a| a == "--samples") {
        Some(i) => args.get(i + 1).and_then(|v| v.parse().ok()).expect("--samples <n>"),
        None => DEFAULT_SAMPLES,
    };

    println!("=== D01-07 / SDK scale benchmark (docs/native-sdk.zh-CN.md#sdk-benchmark) ===");
    println!("samples per group: {samples} measured (+{WARMUPS} warmups); cold: {samples} fresh subprocesses");

    // The fixtures' reproducible-baseline digests.
    let fx_no_audio = fixtures::halo_fixture(false).expect("the no-audio fixture builds");
    let fx_audio = fixtures::halo_fixture(true).expect("the audio fixture builds");
    let fx_bench = fixtures::bench_fixture().expect("the bench fixture builds");
    let sha = |p: &effectcraft_engine::project::Project| {
        let json = fixtures::ecproj_json(p).expect("the fixture serialises");
        (sha256_hex(json.as_bytes()), json.len())
    };
    let (sha240, len240) = sha(&fx_no_audio.project);
    let (sha240a, len240a) = sha(&fx_audio.project);
    let (shab, lenb) = sha(&fx_bench.project);
    let wav = fixtures::a01_wav_bytes();
    println!("fixtures:");
    println!("  halo_240_no_audio  sha256={sha240}  ecproj={len240} B");
    println!("  halo_240_a01_audio sha256={sha240a}  ecproj={len240a} B");
    println!("  bench_720          sha256={shab}  ecproj={lenb} B");
    println!("  a01_markers.wav    sha256={}  {} B", sha256_hex(&wav), wav.len());

    // Correctness first (docs/native-sdk.zh-CN.md §5).
    println!("correctness (N ∈ {:?}):", fixtures::BENCH_SIZES);
    for &n in &fixtures::BENCH_SIZES {
        correctness(n);
    }
    println!(
        "interval multiply: measured on the typed SDK only — the legacy entry points cannot apply an interval modifier natively; a per-frame prop.set/engine.batch rewrite would bake the curve into keys, which S03 forbids (docs/native-sdk.zh-CN.md §3 A)."
    );

    // Warm, then cold: the three write entry points, then the separately measured multiply.
    let mut warm: Vec<WarmGroup> = vec![];
    let mut cold: Vec<ColdGroup> = vec![];
    for entry in Entry::all() {
        for &n in &fixtures::BENCH_SIZES {
            let w = warm_bench(entry, n, samples);
            println!(
                "warm  {:>14} N={:<3} p50={:>9.3} ms  p95={:>9.3} ms  p99={:>9.3} ms  ({} samples, {} warmups, {} failures)",
                w.entry, w.n, w.p50_ms, w.p95_ms, w.p99_ms, w.samples, w.warmups, w.failures
            );
            warm.push(w);
            let c = cold_bench(entry, n, samples);
            println!(
                "cold  {:>14} N={:<3} startup p50/p95/p99 = {:.3}/{:.3}/{:.3} ms | commit = {:.3}/{:.3}/{:.3} ms | first frame = {:.3}/{:.3}/{:.3} ms | ({} samples, {} failures, {} timeouts)",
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
        "fixtures": {
            "halo_240_no_audio": {"sha256": sha240, "ecproj_bytes": len240},
            "halo_240_a01_audio": {"sha256": sha240a, "ecproj_bytes": len240a},
            "bench_720": {"sha256": shab, "ecproj_bytes": lenb},
            "a01_markers_wav": {"sha256": sha256_hex(&wav), "bytes": wav.len()},
        },
        "warm": serde_json::to_value(&warm).expect("the warm groups serialize"),
        "cold": serde_json::to_value(&cold).expect("the cold groups serialize"),
    });
    println!("JSON {}", serde_json::to_string(&report).expect("the JSON block serialises"));
    println!("=== done ===");
}
