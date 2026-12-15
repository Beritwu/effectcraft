//! The crate's integration tests, one binary (`tests/it/main.rs`): the D00-03 confinement policy
//! and capability probe over a JSON transport, the sample generator against the shipped vectors,
//! and the D00-04 / D04-01..D04-08 acceptance runs over the **real** confined worker subprocess
//! and the real EC stack (each node in its own submodule). The unit tests in `src/` cover the
//! same surfaces at module level; this binary pins the behaviour a plausible change could break
//! from outside the crate.

mod common;
mod d00_04;
mod d04_01;
mod d04_02;
mod d04_03;
mod d04_04;
mod d04_05;
mod d04_06;
mod d04_07;
mod d04_08;

mod generated_sample {
    use effectcraft_filmcraft::samples;

    fn case(id: &str) -> serde_json::Value {
        let d = samples::generate().expect("the shipped vectors fit the generator");
        d["cases"].as_array().unwrap().iter().find(|c| c["id"].as_str() == Some(id)).expect("the vectors contain the case").clone()
    }

    /// The A/B/C roles resolve to actual generated IDs, and the same-source case really shares
    /// one item between two placements while the tail case does not.
    #[test]
    fn roles_resolve_to_generated_ids_with_a_shared_source() {
        let overlay = case("same-media-overlay");
        let clips = overlay["resolved"]["clips"].as_array().unwrap().clone();
        let item = |role: &str| {
            let c = clips.iter().find(|c| c["role"].as_str() == Some(role)).expect("placed");
            c["item"].as_u64().unwrap()
        };
        assert_eq!(item("A"), item("B"), "A and B place the same source as two clips");
        assert_ne!(item("A"), item("C"));
        assert!(item("A") > 0 && item("C") > 0, "the generator allocates real IDs");
        // The whole document serialises: the worker receives it as JSON.
        let text = serde_json::to_string(&samples::generate().expect("the shipped vectors fit the generator")).unwrap();
        assert!(text.contains(samples::SAMPLE_SCHEMA));
    }

    /// Every timing the generator states is an exact frame multiple at the case's own rate —
    /// including the mixed-rate case's NTSC sequence rate.
    #[test]
    fn stated_timings_sit_on_frame_boundaries() {
        for (num, den) in [(30000i64, 1001i64), (30, 1)] {
            let per_frame = effectcraft_time::TICKS_PER_SECOND * den / num;
            let t = samples::frame_tick(1234, num, den);
            assert_eq!(t.0 % per_frame, 0, "frame 1234 at {num}/{den} is off the grid");
            assert_eq!(samples::frame_tick(0, num, den), effectcraft_time::Tick::ZERO);
        }
    }
}

mod worker_protocol {
    use std::path::PathBuf;

    use effectcraft_filmcraft::probe::{self, Capabilities};
    use effectcraft_filmcraft::worker::{Confinement, Error, PROTOCOL, Refusal, SubPlan, Worker};
    use serde_json::json;

    /// A worker that answers the probe with a stale FilmCraft revision: the coordinator must
    /// refuse before any sub-plan runs.
    #[test]
    fn a_probe_from_another_revision_is_refused_not_downgraded() {
        let mut worker = Worker::new(Confinement::empty(), |_| {
            Ok(json!({
                "kind": "result",
                "result": {
                    "protocol": PROTOCOL,
                    "filmcraftRevision": "deadbeef",
                    "capabilities": probe::EXPECTED_CAPABILITIES,
                }
            }))
        });
        let err = worker.capabilities().unwrap_err();
        match err.refusal() {
            Some(Refusal::RevisionMismatch { expected, actual }) => {
                assert_eq!(expected, probe::FC_REVISION);
                assert_eq!(actual, "deadbeef");
            }
            other => panic!("expected a revision mismatch, got {other:?}"),
        }
        // The answer parses as capabilities even when the identity check fails.
        let reply = json!({
            "protocol": PROTOCOL,
            "filmcraftRevision": probe::FC_REVISION,
            "capabilities": probe::EXPECTED_CAPABILITIES,
        });
        let caps = probe::parse_and_check(&reply).unwrap();
        assert_eq!(
            caps,
            Capabilities {
                protocol: PROTOCOL,
                filmcraft_revision: probe::FC_REVISION.into(),
                capabilities: probe::EXPECTED_CAPABILITIES.iter().map(|s| s.to_string()).collect(),
            }
        );
    }

    /// Sub-plans travel as typed JSON: every variant keeps its `op` tag and typed references,
    /// and an unknown op is a decode error the transport surfaces, never a silent no-op.
    #[test]
    fn sub_plans_round_trip_typed_and_unknown_ops_are_rejected() {
        let plans = [
            SubPlan::ProbeMedia { path: PathBuf::from("m/a.png") },
            SubPlan::PlaceClip {
                sequence: 1,
                item: 2,
                track: effectcraft_filmcraft::worker::TrackTarget::New,
                time: 1_016_064_000_000,
                source_in: 12 * effectcraft_time::TICKS_PER_SECOND / 30,
                duration: 120 * effectcraft_time::TICKS_PER_SECOND / 30,
                reverse: true,
            },
            SubPlan::Speed { sequence: 1, clip: 3, speed_percent: 200, reverse: true },
            SubPlan::Hold { sequence: 1, clip: 4, source_frame: 45 },
        ];
        for p in &plans {
            let v = serde_json::to_value(p).unwrap();
            assert!(v.get("op").is_some(), "{v}");
            let back: SubPlan = serde_json::from_value(v).unwrap();
            assert_eq!(&back, p);
        }
        assert!(serde_json::from_value::<SubPlan>(json!({"op": "runArbitraryFcCommand"})).is_err());
    }

    /// A refusal from the worker reaches the coordinator as the typed code it branches on.
    #[test]
    fn worker_refusals_arrive_as_typed_codes() {
        let dir = tempfile::tempdir().unwrap();
        let confined = Confinement::new(&[dir.path().to_path_buf()], &[dir.path().to_path_buf()]).unwrap();
        let mut worker = Worker::new(confined, |_| Ok(json!({"refusal": "UNSUPPORTED_SUB_PLAN", "op": "sub-plan.speed"})));
        let err = worker.submit("1", SubPlan::Speed { sequence: 1, clip: 2, speed_percent: 200, reverse: false }).unwrap_err();
        assert_eq!(err.refusal(), Some(&Refusal::UnsupportedSubPlan { op: "sub-plan.speed".into() }), "{err}");
        // An unrecognised reply kind is an error too, never an empty success.
        let mut worker = Worker::new(Confinement::new(&[dir.path().to_path_buf()], &[dir.path().to_path_buf()]).unwrap(), |_| Ok(json!({"kind": "nonsense"})));
        let err = worker.submit("2", SubPlan::InspectSequence { sequence: 1 }).unwrap_err();
        assert!(matches!(err, Error::UnknownResponse), "{err}");
        // With no authorized root at all, no sub-plan runs: the refusal comes before transport.
        let mut worker = Worker::new(Confinement::empty(), |_| Ok(json!({"kind": "result", "result": {}})));
        let err = worker.submit("3", SubPlan::InspectSequence { sequence: 1 }).unwrap_err();
        assert_eq!(err.refusal(), Some(&Refusal::NoAuthorizedRoots), "{err}");
    }
}
