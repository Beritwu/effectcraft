//! D05-03 (H2) acceptance: evidence sampled from the D00-01/A01 fixtures — real frame pixels,
//! measured motion trajectories and the 48 kHz stereo marker PCM — each bound to the project
//! generation, media fingerprint, instance, time domain, coordinate domain, source and confidence;
//! raw vs measured vs inferred kept distinguishable; the labeled multi-frame contact sheet; and
//! staleness detection on media swap, instance move/delete and project reopen. Sampling and
//! freshness checking never mutate the session (证据可回查).

use std::collections::BTreeMap;

use effectcraft_contracts::ids::{LayerId, Revision};
use effectcraft_contracts::samples::AUDIO_BASELINE;
use effectcraft_harness::digest::content_digest;
use effectcraft_harness::evidence::{
    AudioSamples, CoordDomain, EvidenceBundle, EvidenceCollector, EvidenceItem, EvidenceKind, EvidencePayload, InstanceTiming, Region, StaleReason, TimeDomain,
    check_freshness,
};
use effectcraft_host::fixtures;
use effectcraft_time::{FrameRate, Tick};

use crate::common::{comp_of, halo_session};

/// The session state a read-only operation must leave untouched (采样和索引不得修改已接受工程或写入撤销历史).
fn untouched(session: &effectcraft_engine::Session, rev: u64, undo: usize, redo: usize, journal: usize) {
    assert_eq!(session.revision, rev, "sampling never bumps the revision");
    assert_eq!(session.history.undo.len(), undo, "sampling never writes undo history");
    assert_eq!(session.history.redo.len(), redo, "sampling never writes redo history");
    assert_eq!(session.journal.len(), journal, "sampling never dispatches a legacy command");
}

fn state_of(session: &effectcraft_engine::Session) -> (u64, usize, usize, usize) {
    (session.revision, session.history.undo.len(), session.history.redo.len(), session.journal.len())
}

/// Frame statistics come from the real rendered pixels at frame 126 — the documented halo-overlap
/// frame — bound to the generation and revision, with the body of assertions on relations.
#[test]
fn frame_stats_sample_the_real_pixels_without_touching_the_session() {
    let (session, fx) = halo_session(false);
    let comp = comp_of(&fx);
    let (rev, undo, redo, journal) = state_of(&session);
    let regions = vec![
        Region { name: "centre".to_string(), x: 800, y: 300, width: 400, height: 300 },
        Region { name: "corner".to_string(), x: 0, y: 0, width: 64, height: 64 },
    ];
    let item = EvidenceCollector::frame_stats(&session, comp, 126, &regions, "render:frame@126").expect("frame 126 renders");

    // The binding: generation, revision, comp, instance, domain, source, confidence.
    assert_eq!(item.kind, EvidenceKind::MeasuredFact);
    assert_eq!(item.project_epoch, session.project_epoch);
    assert_eq!(item.project_revision.get(), rev);
    assert_eq!(item.comp_id, comp);
    assert_eq!(item.instance_path, "root");
    assert!(item.layer_id.is_none());
    assert!(item.media_ref.is_none());
    assert!(item.media_fingerprint.is_empty());
    assert_eq!(
        item.time_domain,
        TimeDomain::CompTime { frame: 126, tick: FrameRate::FPS_30.tick_of(126) },
        "the time domain carries the frame and its exact tick"
    );
    assert_eq!(item.coord_domain, CoordDomain::CompPx);
    assert_eq!(item.source, "render:frame@126");
    assert_eq!(item.confidence, 1.0);

    match &item.payload {
        EvidencePayload::FrameStats { width, height, mean_luma, opaque_coverage, regions: stats } => {
            // The fixture comp is 1920x1080 (D00-01's documented structure) at full resolution.
            assert_eq!((*width, *height), (1920, 1080));
            assert!(*opaque_coverage > 0.99, "the full-frame background solid covers every pixel: {opaque_coverage}");
            assert!((0.0..=1.0).contains(mean_luma));
            assert_eq!(stats.len(), 2);
            // Relation, not a chosen number: the bright halos at frame 126 read measurably
            // different from the dark background corner.
            let (centre, corner) = (&stats[0], &stats[1]);
            assert!(
                (centre.mean_luma - corner.mean_luma).abs() > 0.01,
                "the halo region reads differently from the background corner: {} vs {}",
                centre.mean_luma,
                corner.mean_luma
            );
            assert_eq!(centre.name, "centre");
            assert_eq!(corner.name, "corner");
        }
        other => panic!("unexpected payload {other:?}"),
    }
    untouched(&session, rev, undo, redo, journal);

    // The id is content-derived: the same binding and payload re-produce it (traceable).
    let again = EvidenceCollector::frame_stats(&session, comp, 126, &regions, "render:frame@126").expect("renders again");
    assert_eq!(again.id, item.id);
    assert!(item.id.starts_with("ev-"));

    // Frames outside the comp's duration are refused, not clamped silently.
    assert!(EvidenceCollector::frame_stats(&session, comp, 240, &[], "x").is_err());
    assert!(EvidenceCollector::frame_stats(&session, comp, -1, &[], "x").is_err());
    // An unknown comp is refused.
    let missing = effectcraft_contracts::ids::CompId::new(999_999);
    assert!(EvidenceCollector::frame_stats(&session, missing, 0, &[], "x").is_err());
}

/// The motion trajectory measures the fixture's documented 4-key halo A scale curve: key times
/// and values exactly as the fixture declares, the effective values at the sampled frames, and
/// zero mutation.
#[test]
fn motion_trajectory_measures_the_keys_and_the_sampled_values() {
    let (session, fx) = halo_session(false);
    let comp = comp_of(&fx);
    let (rev, undo, redo, journal) = state_of(&session);
    let frames = [40i64, 60, 126, 200];
    let item = EvidenceCollector::motion_trajectory(&session, comp, LayerId::new(fx.halo_a.0), fx.halo_a_scale, &frames, "project:props.motion")
        .expect("the trajectory reads");

    assert_eq!(item.kind, EvidenceKind::MeasuredFact);
    assert_eq!(item.layer_id, Some(LayerId::new(fx.halo_a.0)));
    assert_eq!(item.comp_id, comp);
    assert!(matches!(item.instance_timing, Some(InstanceTiming { .. })), "the instance timing is recorded for staleness");
    assert_eq!(item.project_revision.get(), rev);

    match &item.payload {
        EvidencePayload::MotionTrajectory { property_uid, property_path, key_count, keys, samples, modifier_count } => {
            assert_eq!(*property_uid, fx.halo_a_scale);
            assert!(!property_path.is_empty(), "the property path is recorded");
            // The documented fixture curve: 4 keys, layer time = comp frame − 30.
            assert_eq!(*key_count, fixtures::HALO_A_SCALE_KEYS.len());
            assert_eq!(keys.len(), *key_count);
            let fps = FrameRate::FPS_30;
            for (key, (frame, value)) in keys.iter().zip(fixtures::HALO_A_SCALE_KEYS) {
                assert_eq!(key.time, fps.tick_of(frame - fixtures::HALO_A_OFFSET_FRAMES), "key times are layer ticks");
                assert_eq!(key.value, effectcraft_keyframe::Value::Vec3(*value), "key values are the fixture's");
            }
            assert_eq!(*modifier_count, 0, "the fixture curve has no interval modifiers");
            // The samples land on the exact comp ticks, and on-key frames read the exact key values.
            assert_eq!(samples.len(), frames.len());
            assert_eq!(samples[0].tick, fps.tick_of(40));
            assert_eq!(samples[0].value, effectcraft_keyframe::Value::Vec3(fixtures::HALO_A_SCALE_KEYS[0].1));
            assert_eq!(samples[3].tick, fps.tick_of(200));
            assert_eq!(samples[3].value, effectcraft_keyframe::Value::Vec3(fixtures::HALO_A_SCALE_KEYS.last().expect("keys").1));
            // Between the keys the trajectory actually moves (a relation, not a chosen number).
            assert_ne!(samples[1].value, samples[2].value, "the sampled trajectory changes between frames 60 and 126");
        }
        other => panic!("unexpected payload {other:?}"),
    }
    untouched(&session, rev, undo, redo, journal);

    // An unknown layer or property is refused.
    assert!(EvidenceCollector::motion_trajectory(&session, comp, LayerId::new(fx.halo_b.0), 999_999, &[0], "x").is_err());
}

/// The audio facts measure the A01 fixture PCM against the A01 contract: 2 channels, 48 kHz,
/// 768 000 interleaved samples, peak exactly the marker amplitude, and the RMS the contract's
/// three ±8192 markers over the whole track imply.
#[test]
fn audio_facts_measure_the_a01_fixture_pcm() {
    let (session, fx) = halo_session(true);
    let (rev, undo, redo, journal) = state_of(&session);
    let wav = fixtures::a01_wav_bytes();
    let report = fixtures::verify_a01_wav(&wav).expect("the fixture WAV verifies against the contract");
    let pcm = fixtures::a01_pcm_samples();
    let fingerprint = content_digest(&wav);

    let audio = AudioSamples {
        media_ref: fixtures::A01_WAV_NAME,
        fingerprint: &fingerprint,
        channels: report.channels,
        sample_rate: report.sample_rate,
        samples: &pcm,
    };
    let item = EvidenceCollector::audio_facts(&session, comp_of(&fx), audio, "fixtures::a01_pcm_samples").expect("the audio measures");

    assert_eq!(item.kind, EvidenceKind::MeasuredFact);
    assert_eq!(item.media_ref.as_deref(), Some(fixtures::A01_WAV_NAME));
    assert_eq!(item.media_fingerprint, fingerprint, "the item carries the media's real content digest");
    assert_eq!(item.project_epoch, session.project_epoch);

    match &item.payload {
        EvidencePayload::AudioFacts { channels, sample_rate, samples, rms, peak } => {
            assert_eq!(*channels, report.channels, "channels come from the verified WAV header");
            assert_eq!(*sample_rate, report.sample_rate);
            assert_eq!(*samples, pcm.len());
            assert_eq!((*samples as u64), AUDIO_BASELINE.samples_per_channel as u64 * u64::from(report.channels));
            // The contract's marker amplitude at full scale — exact, derived, not chosen.
            let contract_peak = f64::from(AUDIO_BASELINE.marker_amplitude) / 32768.0;
            assert!((*peak - contract_peak).abs() < 1e-12, "peak is the marker amplitude: {peak}");
            // The RMS the contract implies: three 480-sample ±8192 markers over 768 000 samples.
            let expected_rms = ((3.0 * 480.0 * contract_peak * contract_peak) / pcm.len() as f64).sqrt();
            assert!((*rms - expected_rms).abs() < 1e-12, "rms {rms} vs the contract-derived {expected_rms}");
            assert!(*rms > 0.0 && *rms < *peak);
        }
        other => panic!("unexpected payload {other:?}"),
    }

    // The marker alignment ties the evidence to the A01 contract: comp frame 30, left channel,
    // per-channel sample 48 000 = interleaved index 96 000 carries the +8192 marker.
    assert_eq!(pcm[96000], fixtures::expected_sample(0, 48000));
    assert_eq!(i64::from(pcm[96000]), i64::from(AUDIO_BASELINE.marker_amplitude));

    untouched(&session, rev, undo, redo, journal);

    // Bad channel geometry is refused, not guessed.
    let bad = AudioSamples { media_ref: "m", fingerprint: "", channels: 2, sample_rate: 48_000, samples: &[1, 2, 3] };
    assert!(EvidenceCollector::audio_facts(&session, comp_of(&fx), bad, "x").is_err());
}

/// The contact sheet renders the requested frames through the session's renderer and tiles them
/// into one labeled PNG (the automation sheet's layout conventions, harness-local): the pixels
/// decode, the grid matches the near-square convention, and the animated cells differ.
#[test]
fn the_contact_sheet_renders_labeled_frames_into_one_image() {
    let (session, fx) = halo_session(false);
    let (rev, undo, redo, journal) = state_of(&session);
    let frames = [0i64, 126, 239];
    let item = EvidenceCollector::contact_sheet(&session, comp_of(&fx), &frames, (160, 90), None, true, "render:contact-sheet").expect("the sheet composes");

    assert_eq!(item.kind, EvidenceKind::MeasuredFact);
    assert_eq!(item.comp_id, comp_of(&fx));
    match &item.payload {
        EvidencePayload::ContactSheet { width, height, times, labels, png } => {
            assert_eq!(times.len(), 3, "every requested frame is labelled with its time");
            assert!(*labels);
            // Three cells, near-square grid: 2 columns x 2 rows of 160x90.
            assert_eq!((*width, *height), (320, 180));
            // The PNG decodes to exactly those pixels.
            let img = image::load_from_memory(png).expect("the sheet is a valid PNG").to_rgba8();
            assert_eq!(img.dimensions(), (*width, *height));
            // The animated halos make the first two cells differ (frame 0 vs frame 126).
            let mut diff = 0.0f64;
            for y in 0..90u32 {
                for x in 0..160u32 {
                    let p = img.get_pixel(x, y);
                    let q = img.get_pixel(x + 160, y);
                    diff += (p[0] as f64 - q[0] as f64).abs() + (p[1] as f64 - q[1] as f64).abs() + (p[2] as f64 - q[2] as f64).abs();
                }
            }
            let mean_diff = diff / (160.0 * 90.0 * 3.0);
            assert!(mean_diff > 1.0, "the cells show the halos at different places: mean diff {mean_diff}");
        }
        other => panic!("unexpected payload {other:?}"),
    }
    untouched(&session, rev, undo, redo, journal);

    // No frames, an unknown comp or an out-of-range frame are refused.
    assert!(EvidenceCollector::contact_sheet(&session, comp_of(&fx), &[], (160, 90), None, true, "x").is_err());
    assert!(EvidenceCollector::contact_sheet(&session, effectcraft_contracts::ids::CompId::new(999_999), &[0], (160, 90), None, true, "x").is_err());
    assert!(EvidenceCollector::contact_sheet(&session, comp_of(&fx), &[1000], (160, 90), None, true, "x").is_err());
}

/// Raw media, measured facts and model inferences stay distinguishable — in the enum, in the
/// serialization, and in the confidence they carry.
#[test]
fn raw_measured_and_inferred_evidence_are_distinguishable() {
    let (session, fx) = halo_session(false);
    let comp = comp_of(&fx);
    let raw = EvidenceCollector::raw_media(&session, comp, "media:halo-source", "sha256:abc123", "the footage as observed", "session:media");
    assert_eq!(raw.kind, EvidenceKind::RawMedia);
    assert!(matches!(raw.payload, EvidencePayload::RawMedia { .. }));
    assert_eq!(raw.media_fingerprint, "sha256:abc123");

    let measured = EvidenceCollector::frame_stats(&session, comp, 0, &[], "render:frame@0").expect("measured");
    assert_eq!(measured.kind, EvidenceKind::MeasuredFact);

    // A model inference is constructed by its caller and never passes as a measurement.
    let inferred = EvidenceItem {
        id: "ev-inference".to_string(),
        kind: EvidenceKind::ModelInference,
        project_epoch: session.project_epoch,
        project_revision: Revision::new(session.revision),
        media_ref: None,
        media_fingerprint: String::new(),
        comp_id: comp,
        layer_id: None,
        instance_path: "root".to_string(),
        instance_timing: None,
        time_domain: TimeDomain::CompTime { frame: 0, tick: Tick::ZERO },
        coord_domain: CoordDomain::Normalized,
        source: "model:heuristic-v0".to_string(),
        confidence: 0.7,
        payload: EvidencePayload::RawMedia { description: "an inferred reading of frame 0".to_string() },
    };
    assert_eq!(inferred.kind, EvidenceKind::ModelInference);
    assert!(inferred.confidence < 1.0, "an inference carries the model's confidence, not 1.0");

    // The three kinds serialize distinctly.
    let kinds: Vec<String> = [raw.kind, measured.kind, inferred.kind].iter().map(|k| serde_json::to_string(k).expect("serialises")).collect();
    assert_eq!(kinds, [r#""raw_media""#, r#""measured_fact""#, r#""model_inference""#]);
}

/// Staleness: a media swap, an instance move, an instance delete and a project reopen are each
/// detected with their typed reason — and `check_freshness` itself mutates nothing.
#[test]
fn staleness_detects_media_swap_instance_move_delete_and_reopen() {
    let no_media: BTreeMap<String, String> = BTreeMap::new();

    // (a) media swap — and the media-gone case.
    {
        let (session, fx) = halo_session(true);
        let wav = fixtures::a01_wav_bytes();
        let pcm = fixtures::a01_pcm_samples();
        let fingerprint = content_digest(&wav);
        let audio = AudioSamples { media_ref: fixtures::A01_WAV_NAME, fingerprint: &fingerprint, channels: 2, sample_rate: 48_000, samples: &pcm };
        let item = EvidenceCollector::audio_facts(&session, comp_of(&fx), audio, "fixtures").expect("measured");
        let mut fresh = BTreeMap::new();
        fresh.insert(fixtures::A01_WAV_NAME.to_string(), fingerprint.clone());
        let (rev, undo, redo, journal) = state_of(&session);
        assert_eq!(check_freshness(&item, &session, &fresh), Ok(()), "the same fingerprint is fresh");
        untouched(&session, rev, undo, redo, journal);
        fresh.insert(fixtures::A01_WAV_NAME.to_string(), content_digest(b"different media"));
        match check_freshness(&item, &session, &fresh) {
            Err(StaleReason::MediaSwapped { media_ref, expected, found }) => {
                assert_eq!(media_ref, fixtures::A01_WAV_NAME);
                assert_eq!(expected, fingerprint);
                assert_eq!(found, content_digest(b"different media"));
            }
            other => panic!("a swapped media must be detected, got {other:?}"),
        }
        assert_eq!(check_freshness(&item, &session, &BTreeMap::new()), Err(StaleReason::MediaMissing { media_ref: fixtures::A01_WAV_NAME.to_string() }));
    }

    // (b) instance move — the layer's in point shifts under an accepted edit.
    {
        let (mut session, fx) = halo_session(false);
        let motion = EvidenceCollector::motion_trajectory(&session, comp_of(&fx), LayerId::new(fx.halo_a.0), fx.halo_a_scale, &[60], "project:props.motion")
            .expect("measured");
        assert_eq!(check_freshness(&motion, &session, &no_media), Ok(()));
        let frame = FrameRate::FPS_30.frame_duration();
        session
            .edit("move-instance", None, |p, _| {
                if let Some(layer) = p.comp_mut(effectcraft_project::ItemId(fx.comp.0)).and_then(|comp| comp.layers.find_mut(|l| l.id == fx.halo_a)) {
                    layer.in_point += frame;
                }
                Ok(())
            })
            .expect("the test edit applies");
        match check_freshness(&motion, &session, &no_media) {
            Err(StaleReason::InstanceMoved { layer, field, expected, found }) => {
                assert_eq!(layer, fx.halo_a.0);
                assert_eq!(field, "in_point");
                assert_eq!(found, expected + frame, "the new in point is the moved one");
            }
            other => panic!("a moved instance must be detected, got {other:?}"),
        }
    }

    // (b') instance delete.
    {
        let (mut session, fx) = halo_session(false);
        let motion = EvidenceCollector::motion_trajectory(&session, comp_of(&fx), LayerId::new(fx.halo_a.0), fx.halo_a_scale, &[60], "project:props.motion")
            .expect("measured");
        session
            .edit("delete-instance", None, |p, _| {
                if let Some(comp) = p.comp_mut(effectcraft_project::ItemId(fx.comp.0)) {
                    comp.layers.retain(|l| l.id != fx.halo_a);
                }
                Ok(())
            })
            .expect("the test edit applies");
        assert!(matches!(check_freshness(&motion, &session, &no_media), Err(StaleReason::InstanceDeleted { .. })));
    }

    // (c) project reopen/replace — the generation moves on, invalidating everything.
    {
        let (mut session, fx) = halo_session(false);
        let stats = EvidenceCollector::frame_stats(&session, comp_of(&fx), 0, &[], "render:frame@0").expect("measured");
        let epoch = session.project_epoch;
        session.replace_project(fx.project.clone(), None);
        assert_ne!(session.project_epoch, epoch, "a reopen bumps the generation");
        match check_freshness(&stats, &session, &no_media) {
            Err(StaleReason::ProjectReplaced { expected_epoch, found_epoch }) => {
                assert_eq!(expected_epoch, epoch);
                assert_eq!(found_epoch, session.project_epoch);
            }
            other => panic!("a reopened project must be detected, got {other:?}"),
        }
    }
}

/// A bundle reports the first stale item with its id — the caller re-samples or reports
/// insufficient evidence per item.
#[test]
fn a_bundle_reports_the_first_stale_item_with_its_id() {
    let (session, fx) = halo_session(true);
    let wav = fixtures::a01_wav_bytes();
    let pcm = fixtures::a01_pcm_samples();
    let fingerprint = content_digest(&wav);
    let audio = AudioSamples { media_ref: fixtures::A01_WAV_NAME, fingerprint: &fingerprint, channels: 2, sample_rate: 48_000, samples: &pcm };
    let audio_item = EvidenceCollector::audio_facts(&session, comp_of(&fx), audio, "fixtures").expect("measured");
    let stats_item = EvidenceCollector::frame_stats(&session, comp_of(&fx), 0, &[], "render:frame@0").expect("measured");

    let mut fresh = BTreeMap::new();
    fresh.insert(fixtures::A01_WAV_NAME.to_string(), fingerprint.clone());
    let bundle = EvidenceBundle::new(vec![stats_item.clone(), audio_item.clone()]);
    bundle.check_fresh(&session, &fresh).expect("the fresh bundle passes");
    assert_eq!(bundle.get(&stats_item.id), Some(&stats_item));
    assert!(bundle.get("ev-nope").is_none());

    let mut swapped = BTreeMap::new();
    swapped.insert(fixtures::A01_WAV_NAME.to_string(), content_digest(b"swapped"));
    let stale = bundle.check_fresh(&session, &swapped).expect_err("the swapped media makes the bundle stale");
    assert_eq!(stale.item_id, audio_item.id, "the stale item is named");
    assert!(matches!(stale.reason, StaleReason::MediaSwapped { .. }));
}
