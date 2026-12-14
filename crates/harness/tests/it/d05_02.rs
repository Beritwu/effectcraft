//! D05-02 (H1) acceptance: the local Git/FS skill index with progressive loading, retrieval
//! priority and filtering, dependency resolution with all six refusal/degradation modes, version
//! locking with byte accounting, and a real local `git init` repository proving an upgrade and a
//! rollback keep an old task's pinned content resolvable (按需检索、解析依赖并锁定版本).

use std::path::Path;

use effectcraft_contracts::refs::CapabilityId;
use effectcraft_harness::digest::content_digest;
use effectcraft_harness::index::{SkillIndex, read_pinned};
use effectcraft_harness::resolve::{ContentPin, ResolveContext, ResolveError, RetrievalQuery, SkillLockfile, resolve_and_lock, retrieve_summaries};
use effectcraft_harness::{SkillKey, Status};

use crate::common::{NS, SkillSpec, git, git_commit, runtime_table, write_skill};

fn key(id: &str, source: &str, status: Status) -> SkillKey {
    SkillKey { namespace: NS.to_string(), id: id.to_string(), source: source.to_string(), status }
}

fn ctx<'a>(table: &'a effectcraft_contracts::refs::CapabilityTable, host_extensions: &'a [String]) -> ResolveContext<'a> {
    ResolveContext { capabilities: table, sdk_version: "0.26.0", host_extensions, provided_inputs: &[], confirmed_preconditions: &[] }
}

/// The index rebuilds from a plain directory: real content digests, exact byte accounting, the
/// body never held in an entry, assets recorded by path and size, and unlicensed files refused.
#[test]
fn the_index_rebuilds_from_a_directory_with_bodies_unloaded_and_bytes_accounted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let alpha = SkillSpec::new(NS, "alpha-skill", "1.0.0", "in-house:alpha");
    write_skill(root, "skills/alpha/SKILL.md", &alpha);
    std::fs::create_dir_all(root.join("skills/alpha/references")).expect("references dir");
    std::fs::write(root.join("skills/alpha/references/note.txt"), b"reference note bytes").expect("the asset is written");
    let mut beta = SkillSpec::new(NS, "beta-skill", "2.0.0", "in-house:beta");
    beta.extra = serde_json::json!({ "required_capabilities": [{ "id": "apply" }] });
    write_skill(root, "skills/beta/SKILL.md", &beta);
    // An unlicensed asset is a recorded rejection, never an import (D05-01's rule holds here).
    std::fs::create_dir_all(root.join("skills/bad")).expect("bad dir");
    std::fs::write(root.join("skills/bad/SKILL.md"), effectcraft_harness::samples::SKILL_WITHOUT_LICENSE).expect("write");

    let index = SkillIndex::rebuild_dir(root).expect("the rebuild runs");
    assert_eq!(index.len(), 2, "only the licensed skills are indexed");
    assert!(index.git_rev().is_none(), "a tempdir outside any repository indexes without provenance");
    assert_eq!(index.rejections().len(), 1, "the unlicensed file is refused with a reason");

    let entry = index.get(&key("alpha-skill", "in-house:alpha", Status::Candidate)).expect("the alpha entry");
    let bytes = std::fs::read(root.join("skills/alpha/SKILL.md")).expect("read the file");
    assert!(entry.content_digest.starts_with("sha256:"));
    assert_eq!(entry.content_digest, content_digest(&bytes), "the digest is the real content digest");

    // Byte accounting: the summary is exact JSON bytes; the body is counted, never held.
    let summary = entry.summary();
    let summary_json = serde_json::to_string(&summary).expect("the summary serialises");
    assert_eq!(entry.summary_bytes, summary_json.len());
    assert!(entry.body_bytes < bytes.len(), "the metadata block is not body");
    assert!(entry.body_bytes > 0);
    assert!(!summary_json.contains("BODY-alpha-skill"), "the body marker never enters a summary");
    assert!(!summary_json.contains("TEST SAMPLE body"));
    // The D05-01 fields the new metadata extends default cleanly for skills that never declared them.
    assert!(entry.meta.sdk_version.is_none());
    assert!(entry.meta.host_extensions.is_empty());
    assert!(entry.meta.inputs.is_empty());
    assert!(entry.meta.preconditions.is_empty());
    assert!(entry.meta.media_conditions.is_empty());

    // The asset is recorded by path and size — not loaded into the entry.
    assert_eq!(entry.assets.len(), 1);
    assert_eq!(entry.assets[0].bytes, "reference note bytes".len());
    assert!(entry.assets[0].path.ends_with("references/note.txt"));

    // The body loads on demand — exactly the indexed bytes.
    let body = index.load_body(entry).expect("the body loads on demand");
    assert_eq!(content_digest(body.as_bytes()), entry.content_digest);
    assert!(body.contains("BODY-alpha-skill"));
}

/// Stage 1: explicit selections come first, every filter records its reason, and no body text
/// enters the report at any point.
#[test]
fn retrieval_puts_explicit_selections_first_and_records_every_rejection_reason() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let mut title = SkillSpec::new(NS, "title-card", "1.0.0", "in-house:title");
    title.summary = "Fade in a title card.".to_string();
    write_skill(root, "skills/title/SKILL.md", &title);
    let mut stereo = SkillSpec::new(NS, "stereo-sync", "1.0.0", "in-house:stereo");
    stereo.extra = serde_json::json!({ "media_conditions": ["stereo"] });
    write_skill(root, "skills/stereo/SKILL.md", &stereo);
    let mut retired = SkillSpec::new(NS, "old-trick", "1.0.0", "in-house:old");
    retired.status = "retired".to_string();
    write_skill(root, "skills/retired/SKILL.md", &retired);
    let mut future_sdk = SkillSpec::new(NS, "sdk-skill", "1.0.0", "in-house:sdk");
    future_sdk.extra = serde_json::json!({ "sdk_version": ">=99.0.0" });
    write_skill(root, "skills/sdk/SKILL.md", &future_sdk);
    let mut cap_ok = SkillSpec::new(NS, "cap-ok", "1.0.0", "in-house:cap");
    cap_ok.summary = "Apply a title card effect under one capability.".to_string();
    cap_ok.extra = serde_json::json!({ "required_capabilities": [{ "id": "apply" }] });
    write_skill(root, "skills/cap-ok/SKILL.md", &cap_ok);
    let mut cap_bad = SkillSpec::new(NS, "cap-bad", "1.0.0", "in-house:cap");
    cap_bad.extra = serde_json::json!({ "required_capabilities": [{ "id": "not_a_real_capability" }] });
    write_skill(root, "skills/cap-bad/SKILL.md", &cap_bad);

    let index = SkillIndex::rebuild_dir(root).expect("rebuild");
    assert_eq!(index.len(), 6);
    let table = runtime_table();
    let explicit = vec![key("stereo-sync", "in-house:stereo", Status::Candidate)];
    let media = vec!["stereo".to_string()];
    let report = retrieve_summaries(
        &index,
        &RetrievalQuery { query: Some("title card"), media_conditions: &media, capabilities: &table, sdk_version: "0.26.0", explicit_ids: &explicit },
    );

    // Every candidate was scanned; the survivors are the explicit one first, then the matches.
    assert_eq!(report.candidates_scanned, 6);
    assert_eq!(report.summaries[0].id, "stereo-sync", "the explicit selection comes first");
    assert!(report.summaries.iter().any(|s| s.id == "title-card"), "the query matches title-card");
    assert!(report.summaries.iter().any(|s| s.id == "cap-ok"), "apply is available in the table");
    // Every filtered candidate is a recorded rejection with its reason.
    let reasons: std::collections::BTreeMap<&str, &str> = report.rejections.iter().map(|r| (r.key.id.as_str(), r.reason.as_str())).collect();
    assert!(reasons["old-trick"].contains("retired"), "retired: {}", reasons["old-trick"]);
    assert!(reasons["sdk-skill"].contains("SDK incompatible"), "sdk: {}", reasons["sdk-skill"]);
    assert!(reasons["cap-bad"].contains("not reported"), "capability: {}", reasons["cap-bad"]);
    assert!(!reasons.contains_key("title-card") && !reasons.contains_key("stereo-sync"), "survivors are not rejections");

    // Byte accounting: the report's summary_bytes is the exact serialized size of its summaries.
    let total: usize = report.summaries.iter().map(|s| serde_json::to_string(s).expect("serialises").len()).sum();
    assert_eq!(report.summary_bytes, total);
    // No body entered the context: the whole report carries no body marker.
    let json = serde_json::to_string(&report).expect("the report serialises");
    assert!(!json.contains("BODY-"), "no body marker appears anywhere in the retrieval report");
    assert!(!json.contains("TEST SAMPLE body"));

    // The same index with `apply` marked unavailable refuses cap-ok by reason, not silently.
    let mut off = runtime_table();
    off.unavailable(CapabilityId::Apply, 1, "the test turned it off");
    let report2 =
        retrieve_summaries(&index, &RetrievalQuery { query: None, media_conditions: &[], capabilities: &off, sdk_version: "0.26.0", explicit_ids: &[] });
    let cap_ok_rejected = report2.rejections.iter().any(|r| r.key.id == "cap-ok" && r.reason.contains("unavailable"));
    assert!(cap_ok_rejected, "an unavailable capability is a recorded rejection");
    assert!(report2.rejections.iter().any(|r| r.key.id == "cap-bad"));
}

/// Mode 1: a missing dependency is refused, naming it and who required it.
#[test]
fn a_missing_dependency_is_refused_naming_the_dependency() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut composite = SkillSpec::new(NS, "composite", "1.0.0", "in-house:composite");
    composite.extra = serde_json::json!({ "dependencies": [{ "namespace": NS, "id": "ghost", "version": "^1.0" }] });
    write_skill(dir.path(), "skills/composite/SKILL.md", &composite);
    let index = SkillIndex::rebuild_dir(dir.path()).expect("rebuild");
    let table = runtime_table();
    match resolve_and_lock(&index, &[key("composite", "in-house:composite", Status::Candidate)], &ctx(&table, &[])) {
        Err(ResolveError::MissingDependency { namespace, id, required_by }) => {
            assert_eq!(namespace, NS);
            assert_eq!(id, "ghost");
            assert_eq!(required_by, format!("{NS}/composite"), "the refusal names who required it");
        }
        other => panic!("a missing dependency must refuse, got {other:?}"),
    }
}

/// Mode 2: a cyclic dependency is refused, naming the cycle node by node.
#[test]
fn a_cyclic_dependency_is_refused_naming_the_cycle() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut a = SkillSpec::new(NS, "cycle-a", "1.0.0", "in-house:cycle");
    a.extra = serde_json::json!({ "dependencies": [{ "namespace": NS, "id": "cycle-b", "version": "^1.0" }] });
    write_skill(dir.path(), "skills/a/SKILL.md", &a);
    let mut b = SkillSpec::new(NS, "cycle-b", "1.0.0", "in-house:cycle");
    b.extra = serde_json::json!({ "dependencies": [{ "namespace": NS, "id": "cycle-a", "version": "^1.0" }] });
    write_skill(dir.path(), "skills/b/SKILL.md", &b);
    let index = SkillIndex::rebuild_dir(dir.path()).expect("rebuild");
    let table = runtime_table();
    match resolve_and_lock(&index, &[key("cycle-a", "in-house:cycle", Status::Candidate)], &ctx(&table, &[])) {
        Err(ResolveError::CyclicDependency { cycle }) => {
            assert_eq!(cycle, vec![format!("{NS}/cycle-a"), format!("{NS}/cycle-b"), format!("{NS}/cycle-a")], "the cycle is named end to end");
        }
        other => panic!("a cycle must refuse, got {other:?}"),
    }
}

/// Mode 3: two constraints on one skill that cannot both hold are refused, naming both ranges —
/// and a range that matches nothing lists what is available.
#[test]
fn a_version_conflict_names_both_ranges() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dep = SkillSpec::new(NS, "dep", "1.0.0", "in-house:dep");
    write_skill(dir.path(), "skills/dep/SKILL.md", &dep);
    let mut p1 = SkillSpec::new(NS, "p1", "1.0.0", "in-house:p");
    p1.extra = serde_json::json!({ "dependencies": [{ "namespace": NS, "id": "dep", "version": "^1.0" }] });
    write_skill(dir.path(), "skills/p1/SKILL.md", &p1);
    let mut p2 = SkillSpec::new(NS, "p2", "1.0.0", "in-house:p");
    p2.extra = serde_json::json!({ "dependencies": [{ "namespace": NS, "id": "dep", "version": "^2.0" }] });
    write_skill(dir.path(), "skills/p2/SKILL.md", &p2);
    let index = SkillIndex::rebuild_dir(dir.path()).expect("rebuild");
    let table = runtime_table();
    let selected = vec![key("p1", "in-house:p", Status::Candidate), key("p2", "in-house:p", Status::Candidate)];
    match resolve_and_lock(&index, &selected, &ctx(&table, &[])) {
        Err(ResolveError::VersionConflict { namespace, id, required, required_by, locked, locked_range, locked_by }) => {
            assert_eq!(namespace.as_ref(), NS);
            assert_eq!(id.as_ref(), "dep");
            assert_eq!(required.as_ref(), "^2.0");
            assert_eq!(required_by.as_ref(), format!("{NS}/p2"));
            assert_eq!(locked.as_ref(), "1.0.0");
            assert_eq!(locked_range.as_ref(), "^1.0");
            assert_eq!(locked_by.as_ref(), format!("{NS}/p1"), "both conflicting sides are named");
        }
        other => panic!("a version conflict must refuse, got {other:?}"),
    }

    // A range that matches nothing at all lists the available versions.
    let mut p3 = SkillSpec::new(NS, "p3", "1.0.0", "in-house:p");
    p3.extra = serde_json::json!({ "dependencies": [{ "namespace": NS, "id": "dep", "version": "^3.0" }] });
    write_skill(dir.path(), "skills/p3/SKILL.md", &p3);
    let index = SkillIndex::rebuild_dir(dir.path()).expect("rebuild");
    match resolve_and_lock(&index, &[key("p3", "in-house:p", Status::Candidate)], &ctx(&table, &[])) {
        Err(ResolveError::NoSatisfyingVersion { namespace, id, required, available }) => {
            assert_eq!(namespace, NS);
            assert_eq!(id, "dep");
            assert_eq!(required, "^3.0");
            assert_eq!(available, vec!["1.0.0".to_string()]);
        }
        other => panic!("an unsatisfiable range must refuse, got {other:?}"),
    }
}

/// Mode 5: a skill written against a future SDK is refused against this runtime.
#[test]
fn an_sdk_incompatible_skill_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut future = SkillSpec::new(NS, "future-skill", "1.0.0", "in-house:future");
    future.extra = serde_json::json!({ "sdk_version": ">=99.0.0" });
    write_skill(dir.path(), "skills/future/SKILL.md", &future);
    let index = SkillIndex::rebuild_dir(dir.path()).expect("rebuild");
    let table = runtime_table();
    match resolve_and_lock(&index, &[key("future-skill", "in-house:future", Status::Candidate)], &ctx(&table, &[])) {
        Err(ResolveError::SdkIncompatible { namespace, id, required, runtime, .. }) => {
            assert_eq!(namespace, NS);
            assert_eq!(id, "future-skill");
            assert_eq!(required, ">=99.0.0");
            assert_eq!(runtime, "0.26.0");
        }
        other => panic!("an incompatible SDK must refuse, got {other:?}"),
    }
}

/// Mode 6: a missing **required** host extension is refused; a missing **optional** one locks with
/// an explicit, non-silent degradation notice; a provided one degrades nothing.
#[test]
fn a_missing_required_host_extension_is_refused_and_an_optional_one_degrades_explicitly() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut required = SkillSpec::new(NS, "needs-markers", "1.0.0", "in-house:req");
    required.extra = serde_json::json!({ "host_extensions": ["timeline.markers"] });
    write_skill(dir.path(), "skills/req/SKILL.md", &required);
    let mut optional = SkillSpec::new(NS, "wants-spectrum", "1.0.0", "in-house:opt");
    optional.extra = serde_json::json!({ "host_extensions": ["?audio.spectrum"] });
    write_skill(dir.path(), "skills/opt/SKILL.md", &optional);
    let index = SkillIndex::rebuild_dir(dir.path()).expect("rebuild");
    let table = runtime_table();
    let empty: Vec<String> = vec![];

    match resolve_and_lock(&index, &[key("needs-markers", "in-house:req", Status::Candidate)], &ctx(&table, &empty)) {
        Err(ResolveError::MissingHostExtension { namespace, id, extension, .. }) => {
            assert_eq!(namespace, NS);
            assert_eq!(id, "needs-markers");
            assert_eq!(extension, "timeline.markers");
        }
        other => panic!("a missing required extension must refuse, got {other:?}"),
    }

    let lock = resolve_and_lock(&index, &[key("wants-spectrum", "in-house:opt", Status::Candidate)], &ctx(&table, &empty)).expect("optional degrades");
    assert_eq!(lock.degradations.len(), 1, "the degradation is explicit, never silent");
    assert_eq!(lock.degradations[0].extension, "audio.spectrum");
    assert!(lock.degradations[0].notice.contains("audio.spectrum"));
    assert!(lock.degradations[0].notice.contains("never silently substituted"));

    let provided = vec!["audio.spectrum".to_string(), "timeline.markers".to_string()];
    let lock2 = resolve_and_lock(&index, &[key("wants-spectrum", "in-house:opt", Status::Candidate)], &ctx(&table, &provided)).expect("locks");
    assert!(lock2.degradations.is_empty(), "a provided extension degrades nothing");
    let lock3 = resolve_and_lock(&index, &[key("needs-markers", "in-house:req", Status::Candidate)], &ctx(&table, &provided))
        .expect("the required one locks when provided");
    assert!(lock3.degradations.is_empty());
}

/// Preconditions, I/O compatibility and combined capability requirements gate the lock: an
/// unconfirmed precondition, an unproducible input or an unavailable capability all refuse, and a
/// dependency's output can produce another skill's input.
#[test]
fn preconditions_io_and_capabilities_gate_the_lock() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut base = SkillSpec::new(NS, "audio-base", "1.0.0", "in-house:base");
    base.extra = serde_json::json!({ "outputs": ["analysis.audio-facts"], "required_capabilities": [{ "id": "apply" }] });
    write_skill(dir.path(), "skills/base/SKILL.md", &base);
    let mut top = SkillSpec::new(NS, "top", "1.0.0", "in-house:top");
    top.extra = serde_json::json!({
        "inputs": ["analysis.audio-facts"],
        "preconditions": ["project.open"],
        "dependencies": [{ "namespace": NS, "id": "audio-base", "version": "^1.0" }],
    });
    write_skill(dir.path(), "skills/top/SKILL.md", &top);
    let index = SkillIndex::rebuild_dir(dir.path()).expect("rebuild");
    let table = runtime_table();
    let selected = vec![key("top", "in-house:top", Status::Candidate)];
    let open = vec!["project.open".to_string()];
    let audio_facts = vec!["analysis.audio-facts".to_string()];

    // The precondition is unconfirmed: refused.
    let bare = ResolveContext { capabilities: &table, sdk_version: "0.26.0", host_extensions: &[], provided_inputs: &[], confirmed_preconditions: &[] };
    match resolve_and_lock(&index, &selected, &bare) {
        Err(ResolveError::UnmetPrecondition { precondition, .. }) => assert_eq!(precondition, "project.open"),
        other => panic!("an unconfirmed precondition must refuse, got {other:?}"),
    }

    let confirmed = ResolveContext { confirmed_preconditions: &open, ..bare };

    // The dependency's output produces the input: the composition locks with both skills.
    let lock = resolve_and_lock(&index, &selected, &confirmed).expect("the composition locks");
    assert_eq!(lock.locked.len(), 2, "the selection and its dependency are both locked");
    let top_item = lock.locked.iter().find(|s| s.id == "top").expect("top locked");
    let base_item = lock.locked.iter().find(|s| s.id == "audio-base").expect("base locked");
    assert_eq!(top_item.role, effectcraft_harness::resolve::LockRole::Selected);
    assert_eq!(base_item.role, effectcraft_harness::resolve::LockRole::Dependency);

    // The task itself may provide the input: no dependency needed for the I/O check.
    let provided = ResolveContext { provided_inputs: &audio_facts, ..bare };
    let single = vec![key("audio-base", "in-house:base", Status::Candidate)];
    let lock2 = resolve_and_lock(&index, &single, &provided).expect("locks on its own");
    assert_eq!(lock2.locked.len(), 1);

    // An input produced by nobody — not the task, not any locked skill — is refused, naming it.
    let mut lonely = SkillSpec::new(NS, "lonely", "1.0.0", "in-house:lonely");
    lonely.extra = serde_json::json!({ "inputs": ["media.raw"] });
    write_skill(dir.path(), "skills/lonely/SKILL.md", &lonely);
    let index = SkillIndex::rebuild_dir(dir.path()).expect("rebuild");
    match resolve_and_lock(&index, &[key("lonely", "in-house:lonely", Status::Candidate)], &confirmed) {
        Err(ResolveError::UnproducibleInput { input, .. }) => assert_eq!(input, "media.raw"),
        other => panic!("an unproducible input must refuse, got {other:?}"),
    }
    let media_raw = vec!["media.raw".to_string()];
    let provided_raw = ResolveContext { provided_inputs: &media_raw, ..confirmed };
    let lock3 = resolve_and_lock(&index, &[key("lonely", "in-house:lonely", Status::Candidate)], &provided_raw).expect("the task provides the input");
    assert_eq!(lock3.locked.len(), 1);

    // A capability the table does not report available refuses, read-only, by name.
    let mut off = runtime_table();
    off.unavailable(CapabilityId::Apply, 1, "turned off for the test");
    let err = resolve_and_lock(&index, &single, &ResolveContext { capabilities: &off, ..confirmed }).expect_err("capability refused");
    assert!(matches!(err, ResolveError::CapabilityUnavailable { ref capability, .. } if capability == "apply"), "got {err:?}");

    // A capability version bound the runtime does not satisfy refuses too.
    let mut bounded = SkillSpec::new(NS, "bounded", "1.0.0", "in-house:bounded");
    bounded.extra = serde_json::json!({ "required_capabilities": [{ "id": "apply", "version": ">=99.0" }] });
    write_skill(dir.path(), "skills/bounded/SKILL.md", &bounded);
    let index = SkillIndex::rebuild_dir(dir.path()).expect("rebuild");
    let err = resolve_and_lock(&index, &[key("bounded", "in-house:bounded", Status::Candidate)], &confirmed).expect_err("bound refused");
    assert!(matches!(err, ResolveError::CapabilityVersionMismatch { ref capability, .. } if capability == "apply"), "got {err:?}");
}

/// Dependencies address `(namespace, id)`; among same-named sources the highest satisfying version
/// wins, deterministically, and exact / AND ranges select precisely.
#[test]
fn dependencies_pick_the_highest_satisfying_version_across_sources() {
    let dir = tempfile::tempdir().expect("tempdir");
    let v1 = SkillSpec::new(NS, "dep", "1.0.0", "in-house:dep-alpha");
    write_skill(dir.path(), "skills/dep-alpha/SKILL.md", &v1);
    let v2 = SkillSpec::new(NS, "dep", "2.0.0", "in-house:dep-beta");
    write_skill(dir.path(), "skills/dep-beta/SKILL.md", &v2);
    for (name, range) in [("c1", ">=1.0,<2.0"), ("c2", "^2.0"), ("c3", "*"), ("c4", "=1.0.0")] {
        let mut composite = SkillSpec::new(NS, name, "1.0.0", "in-house:comp");
        composite.extra = serde_json::json!({ "dependencies": [{ "namespace": NS, "id": "dep", "version": range }] });
        write_skill(dir.path(), &format!("skills/{name}/SKILL.md"), &composite);
    }
    let index = SkillIndex::rebuild_dir(dir.path()).expect("rebuild");
    let table = runtime_table();
    let cases = [
        ("c1", "1.0.0", "in-house:dep-alpha"),
        ("c2", "2.0.0", "in-house:dep-beta"),
        ("c3", "2.0.0", "in-house:dep-beta"),
        ("c4", "1.0.0", "in-house:dep-alpha"),
    ];
    for (name, version, source) in cases {
        let lock = resolve_and_lock(&index, &[key(name, "in-house:comp", Status::Candidate)], &ctx(&table, &[]))
            .unwrap_or_else(|err| panic!("{name} must lock, got {err:?}"));
        let dep = lock.locked.iter().find(|s| s.id == "dep").expect("the dependency is locked");
        assert_eq!(dep.version, version, "{name} (range case) picks {version} from {source}");
        assert_eq!(dep.source, source);
    }
}

/// The lockfile loads **only** the selected closure: byte accounting, roles, pins, the zero for
/// unselected bodies, the serialization round trip and pin re-resolution.
#[test]
fn the_lockfile_loads_only_the_selected_closure_and_pins_every_content_digest() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let mut selected = SkillSpec::new(NS, "selected", "1.0.0", "in-house:sel");
    selected.extra = serde_json::json!({ "dependencies": [{ "namespace": NS, "id": "helper", "version": "^1.0" }] });
    write_skill(root, "skills/selected/SKILL.md", &selected);
    std::fs::create_dir_all(root.join("skills/selected/references")).expect("refs dir");
    std::fs::write(root.join("skills/selected/references/guide.txt"), b"the guide bytes").expect("asset");
    let helper = SkillSpec::new(NS, "helper", "1.2.0", "in-house:helper");
    write_skill(root, "skills/helper/SKILL.md", &helper);
    let bystander = SkillSpec::new(NS, "bystander", "3.0.0", "in-house:by");
    write_skill(root, "skills/bystander/SKILL.md", &bystander);

    let index = SkillIndex::rebuild_dir(root).expect("rebuild");
    let table = runtime_table();
    let lock = resolve_and_lock(&index, &[key("selected", "in-house:sel", Status::Candidate)], &ctx(&table, &[])).expect("locks");

    // The closure: the selection and its dependency — never the bystander.
    assert_eq!(lock.locked.len(), 2);
    let sel_bytes = std::fs::read(root.join("skills/selected/SKILL.md")).expect("read").len();
    let help_bytes = std::fs::read(root.join("skills/helper/SKILL.md")).expect("read").len();
    let by_bytes = std::fs::read(root.join("skills/bystander/SKILL.md")).expect("read").len();
    assert_eq!(lock.loaded_body_bytes, sel_bytes + help_bytes + "the guide bytes".len(), "exactly the closure's bytes were loaded");
    assert!(lock.loaded_body_bytes < sel_bytes + help_bytes + by_bytes, "the unselected skill's body was never loaded");
    assert_eq!(lock.unselected_body_bytes_loaded, 0, "the audit field is zero by construction");

    // Roles and pins.
    let sel_item = lock.locked.iter().find(|s| s.id == "selected").expect("selected");
    let help_item = lock.locked.iter().find(|s| s.id == "helper").expect("helper");
    assert_eq!(sel_item.role, effectcraft_harness::resolve::LockRole::Selected);
    assert_eq!(help_item.role, effectcraft_harness::resolve::LockRole::Dependency);
    assert_eq!(sel_item.version, "1.0.0");
    assert_eq!(help_item.version, "1.2.0");
    assert!(matches!(sel_item.pin, ContentPin::File { .. }), "a non-repository index pins by digest-verified path");
    assert_eq!(sel_item.assets.len(), 1);
    assert_eq!(sel_item.assets[0].bytes, "the guide bytes".len());

    // The lockfile is serializable data: it round-trips through JSON unchanged.
    let text = serde_json::to_string(&lock).expect("serialises");
    let loaded: SkillLockfile = serde_json::from_str(&text).expect("deserialises");
    assert_eq!(loaded, lock);

    // Every pin re-resolves to the exact indexed bytes.
    for item in &lock.locked {
        let content = lock.load_locked_content(item).expect("the pin loads");
        assert_eq!(content.content_digest, item.content_digest);
        assert_eq!(content.skill.meta.version, item.version);
    }
}

/// A real local `git init` repository: commit v1, lock task A; upgrade to v2, lock task B; task A
/// still resolves its pinned v1 content. Roll back to v1: both pins still hold their exact
/// content, a new selection locks v1 again, and retiring the skill refuses new selections while
/// both historical pins keep loading.
#[test]
fn a_real_git_repo_keeps_an_old_task_pin_across_upgrade_and_rollback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    git(root, &["init", "-q"]);
    let pulse_key = key("pulse", "in-house:pulse", Status::Candidate);
    let table = runtime_table();

    // v1.0.0, committed.
    let v1 = SkillSpec::new(NS, "pulse", "1.0.0", "in-house:pulse");
    write_skill(root, "skills/pulse/SKILL.md", &v1);
    let rev1 = git_commit(root, "pulse v1.0.0");
    let index1 = SkillIndex::rebuild_dir(root).expect("rebuild v1");
    assert_eq!(index1.git_rev(), Some(rev1.as_str()), "the index records the repository HEAD");
    let lock_a = resolve_and_lock(&index1, std::slice::from_ref(&pulse_key), &ctx(&table, &[])).expect("task A locks v1");
    let item_a = lock_a.locked.first().expect("one locked skill").clone();
    assert_eq!(item_a.version, "1.0.0");
    assert!(matches!(item_a.pin, ContentPin::Git { .. }), "a committed file pins to its revision");

    // Upgrade to v2.0.0, committed; the index rebuilds on the new HEAD.
    let v2 = SkillSpec::new(NS, "pulse", "2.0.0", "in-house:pulse");
    write_skill(root, "skills/pulse/SKILL.md", &v2);
    let rev2 = git_commit(root, "pulse v2.0.0");
    let index2 = SkillIndex::rebuild_dir(root).expect("rebuild v2");
    assert_eq!(index2.git_rev(), Some(rev2.as_str()));
    let lock_b = resolve_and_lock(&index2, std::slice::from_ref(&pulse_key), &ctx(&table, &[])).expect("task B locks v2");
    assert_eq!(lock_b.locked[0].version, "2.0.0");

    // Task A — locked before the upgrade — still resolves its exact v1 content.
    let content_a = lock_a.load_locked_content(&item_a).expect("the v1 pin survives the upgrade");
    assert_eq!(content_a.skill.meta.version, "1.0.0");
    assert!(content_a.content.contains("BODY-pulse-1.0.0"), "the original v1 body text");
    assert_eq!(content_a.content_digest, item_a.content_digest);
    // And task B's pin holds v2.
    let content_b = lock_b.load_locked_content(&lock_b.locked[0]).expect("the v2 pin loads");
    assert!(content_b.content.contains("BODY-pulse-2.0.0"));

    // Roll back to v1.0.0 content, committed; the index rebuilds on the rolled-back tree.
    write_skill(root, "skills/pulse/SKILL.md", &v1);
    let rev3 = git_commit(root, "roll pulse back to v1.0.0");
    let index3 = SkillIndex::rebuild_dir(root).expect("rebuild after rollback");
    assert_eq!(index3.git_rev(), Some(rev3.as_str()));
    assert_eq!(index3.entries()[0].meta.version, "1.0.0", "the rebuilt index sees the rolled-back version");
    // Both old locks still resolve their exact pinned content — history kept both revisions.
    let a2 = lock_a.load_locked_content(&item_a).expect("task A pin survives the rollback");
    assert!(a2.content.contains("BODY-pulse-1.0.0"));
    let b2 = lock_b.load_locked_content(&lock_b.locked[0]).expect("task B pin survives the rollback");
    assert!(b2.content.contains("BODY-pulse-2.0.0"), "the v2 pin still finds v2 content after the rollback");
    // A new selection now locks v1 again.
    let lock_c = resolve_and_lock(&index3, std::slice::from_ref(&pulse_key), &ctx(&table, &[])).expect("task C locks the rolled-back v1");
    assert_eq!(lock_c.locked[0].version, "1.0.0");

    // Retire the skill (rev4): new selections are refused; both historical pins still load.
    let mut retired = SkillSpec::new(NS, "pulse", "2.0.0", "in-house:pulse");
    retired.status = "retired".to_string();
    write_skill(root, "skills/pulse/SKILL.md", &retired);
    let _rev4 = git_commit(root, "retire pulse");
    let index4 = SkillIndex::rebuild_dir(root).expect("rebuild after retirement");
    let err = resolve_and_lock(&index4, std::slice::from_ref(&pulse_key), &ctx(&table, &[])).expect_err("retired refused for new selection");
    assert!(matches!(err, ResolveError::RetiredSkill { .. }), "got {err:?}");
    assert!(lock_a.load_locked_content(&item_a).expect("pin A survives retirement").content.contains("BODY-pulse-1.0.0"));
    assert!(lock_b.load_locked_content(&lock_b.locked[0]).expect("pin B survives retirement").content.contains("BODY-pulse-2.0.0"));

    // `read_pinned` returns the raw bytes of a revision: rev1 holds exactly what task A locked.
    let ContentPin::Git { repo, rev, path } = &item_a.pin else { panic!("a Git pin") };
    let pinned = read_pinned(Path::new(repo), rev, path).expect("git show rev1");
    assert_eq!(content_digest(&pinned), item_a.content_digest);
    assert_eq!(rev.as_str(), rev1.as_str());

    // A tampered digest is refused on load.
    let mut tampered = lock_a.clone();
    tampered.locked[0].content_digest = format!("sha256:{}", "0".repeat(64));
    assert!(matches!(tampered.load_locked_content(&tampered.locked[0]), Err(ResolveError::DigestMismatch { .. })));
}
