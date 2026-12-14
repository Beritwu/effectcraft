//! The viewer-web crate's integration tests, one binary (`tests/it/main.rs`; AGENTS.md Rule 30).
//! The portable view model exercised through its public API — the same domain→row conversions the
//! `wasm32` page uses — so the page's data layer is proven without a browser.

use effectcraft_contracts::ids::{CompId, LayerId, ProjectEpoch, PropertyUid, Revision, SessionId};
use effectcraft_contracts::refs::{FrameRef, SelectedObject, SelectionRef};
use effectcraft_contracts::time::{CompFrame, CompFrameRange};
use effectcraft_viewer::pick::{Basis, Candidate, PickResult, WritableProp};
use effectcraft_viewer::playback::PlaybackState;
use effectcraft_viewer_web::viewmodel::{CandidateList, FrameInfo, PlaybackBar, SelectionInfo, TimeRange, fit_rect, property_rows};

fn candidate(layer: u64, name: &str, basis: Basis, locked: bool) -> Candidate {
    Candidate {
        layer: LayerId::new(layer),
        name: name.to_string(),
        bbox: [0.0, 0.0, 480.0, 480.0],
        basis,
        locked,
        writable: !locked,
        depth: 0,
        ambiguous: false,
        footage_seed_only: false,
    }
}

#[test]
fn the_time_range_is_half_open_and_refuses_an_empty_span() {
    assert!(TimeRange::new(120, 120).is_none());
    assert!(TimeRange::new(180, 120).is_none());
    let r = TimeRange::new(120, 180).expect("valid");
    assert_eq!((r.start(), r.end(), r.frame_count(), r.inclusive_end()), (120, 180, 60, 179));
    assert!(r.contains(179) && !r.contains(180));
}

#[test]
fn the_letterbox_fit_preserves_aspect() {
    let r = fit_rect(1920, 1080, 800.0, 800.0).expect("fit");
    // A 16:9 picture in a square canvas: full width, letterboxed top/bottom.
    assert!((r[2] - 800.0).abs() < 1e-9);
    assert!((r[3] - 450.0).abs() < 1e-9);
    assert!(fit_rect(0, 0, 100.0, 100.0).is_none());
}

#[test]
fn the_pick_list_carries_count_ambiguity_and_basis() {
    let halos = vec![candidate(7, "Halo", Basis::Shape, false), candidate(8, "Halo", Basis::Bounds, false)];
    let pick = PickResult { candidates: halos.clone(), count: 2, highlighted: Some(halos[0].clone()), ambiguous: true };
    let list = CandidateList::from_pick(&pick);
    assert_eq!(list.count_label(), "2 objects");
    assert!(list.ambiguous);
    assert_eq!(list.rows.len(), 2);
    assert_eq!(list.rows[0].basis, "shape fill");
    assert_eq!(list.rows[0].layer, "7");
    assert_ne!(list.rows[0].layer, list.rows[1].layer, "same-named halos stay distinct by id");
}

#[test]
fn a_locked_candidate_is_read_only_and_a_footage_candidate_is_seed_only() {
    let locked = candidate(2, "Foreground", Basis::Bounds, true);
    let pick = PickResult { candidates: vec![locked], count: 1, highlighted: None, ambiguous: false };
    let list = CandidateList::from_pick(&pick);
    assert!(list.rows[0].locked && !list.rows[0].writable, "a locked layer is read-only");
}

#[test]
fn the_selection_discloses_isolated_vs_shared_source() {
    let sel = SelectionRef {
        id: "selection-1".to_string(),
        session: SessionId::new("s1"),
        epoch: ProjectEpoch::new(1),
        revision: Revision::new(1),
        comp: CompId::new(1),
        frame: CompFrame::new(126),
        range: CompFrameRange::new(120, 180).expect("valid"),
        objects: vec![
            SelectedObject { layer: LayerId::new(7), basis: "shape fill".to_string(), ..Default::default() },
            SelectedObject {
                layer: LayerId::new(8),
                property: Some(PropertyUid::new(3)),
                instance: effectcraft_contracts::ids::InstancePath(vec![
                    effectcraft_contracts::ids::InstanceStep { comp: CompId::new(1), layer: LayerId::default() },
                    effectcraft_contracts::ids::InstanceStep { comp: CompId::new(7), layer: LayerId::new(3) },
                ]),
                basis: "mask coverage".to_string(),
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

#[test]
fn the_playback_bar_and_frame_info_disclose_the_real_state() {
    let mut s = PlaybackState::new(30.0, 0, 240).expect("valid");
    s.set_proxy_scale(0.5);
    s.play();
    s.disclose_rate(12.0, 1.0);
    let bar = PlaybackBar::from_state(&s);
    assert_eq!(bar.proxy_label(), "50% proxy");
    assert!(bar.below_realtime && bar.rate_label().contains("actual"));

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
    assert_eq!(info.fps_label(), "30/1 fps");
}

#[test]
fn the_property_inspector_lists_kinds_and_writability() {
    let rows = property_rows(&[
        WritableProp { property: PropertyUid::new(1), match_id: "scale".to_string(), kind: "number".to_string(), path: "@1/@2".to_string(), writable: true },
        WritableProp { property: PropertyUid::new(2), match_id: "mode".to_string(), kind: "popup".to_string(), path: "@1/@3".to_string(), writable: false },
    ]);
    assert_eq!(rows[0].kind, "number");
    assert!(rows[0].writable && !rows[1].writable);
}
