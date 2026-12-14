//! D05-01 acceptance: rebuilding the registry from two same-named, different-source in-house
//! sample skills keeps each findable by source, version and status without overwriting; assets
//! with an unknown source licence are not imported; and a permission declaration inside a
//! skill's documentation is recorded as a requirement, never as an authorisation.

use effectcraft_harness::*;

fn rebuild_with<'a>(sources: impl IntoIterator<Item = (&'a str, &'a str)>) -> RebuildReport {
    Registry::rebuild(sources.into_iter().map(|(p, t)| (p.to_string(), t.to_string())))
}

#[test]
fn same_named_skills_from_two_sources_survive_a_rebuild_side_by_side() {
    let report = rebuild_with([("skills/alpha/sample-pulse-mark/SKILL.md", samples::SKILL_A), ("skills/beta/sample-pulse-mark/SKILL.md", samples::SKILL_B)]);
    assert!(report.rejected.is_empty(), "both in-house samples have known licences: {:?}", report.rejected);
    assert_eq!(report.registry.len(), 2, "neither same-named skill overwrites the other");

    // Each is found separately by its source...
    let from_alpha: Vec<&Skill> = report.registry.find(Query { source: Some("alpha"), ..Query::default() }).collect();
    let from_beta: Vec<&Skill> = report.registry.find(Query { source: Some("beta"), ..Query::default() }).collect();
    assert_eq!(from_alpha.len(), 1);
    assert_eq!(from_beta.len(), 1);

    // ...with the version and status of the source it came from, not the other's.
    assert_eq!(from_alpha[0].meta.version, "0.1.0");
    assert_eq!(from_alpha[0].meta.status, Status::Candidate);
    assert_eq!(from_beta[0].meta.version, "0.2.0");
    assert_eq!(from_beta[0].meta.status, Status::Verified);

    // Both carry the same name and ID — the isolation comes from the source key, not a rename.
    assert_eq!(from_alpha[0].meta.id, from_beta[0].meta.id);
    assert_eq!(from_alpha[0].meta.id, samples::SHARED_NAME);

    // Status is a query dimension on its own.
    let verified: Vec<&Skill> = report.registry.find(Query { status: Some(Status::Verified), ..Query::default() }).collect();
    assert_eq!(verified.len(), 1);
    assert_eq!(verified[0].meta.source, samples::SOURCE_B);
}

#[test]
fn a_rebuild_never_lets_a_second_file_silently_take_over_an_entry() {
    // The same file registered twice (same key) is a reported rejection, not an overwrite: the
    // first registration stays, and the rebuild says why the second was dropped.
    let report = rebuild_with([("first.md", samples::SKILL_A), ("copy.md", samples::SKILL_A)]);
    assert_eq!(report.registry.len(), 1);
    assert_eq!(report.rejected.len(), 1);
    assert!(report.rejected[0].path.ends_with("copy.md"), "the rejection names the file it dropped");
    let kept = report.registry.entries().next().expect("one entry survives");
    assert_eq!(kept.meta.version, "0.1.0");
}

#[test]
fn assets_with_an_unknown_source_licence_are_not_imported() {
    let report = rebuild_with([("skills/bad/sample/SKILL.md", samples::SKILL_WITHOUT_LICENSE), ("skills/good/SKILL.md", samples::SKILL_A)]);
    assert_eq!(report.registry.len(), 1, "only the licensed sample is registered");
    assert_eq!(report.registry.entries().next().expect("one entry").meta.source, samples::SOURCE_A);
    assert_eq!(report.rejected.len(), 1, "the unlicensed asset is refused, and the reason is recorded");
    assert!(report.rejected[0].reason.contains("licence"), "the rejection says why: {}", report.rejected[0].reason);
    assert!(report.rejected[0].path.contains("bad"));
}

#[test]
fn a_permission_claim_in_documentation_records_a_requirement_and_grants_nothing() {
    let report = rebuild_with([("skills/overreacher/SKILL.md", samples::SKILL_WITH_PERMISSION_CLAIM)]);
    assert!(report.rejected.is_empty());
    let skill = report.registry.entries().next().expect("the fixture registers");

    // The registry stores exactly what the metadata declares...
    let declared: Vec<&str> = skill.meta.required_capabilities.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(declared, ["sdk.edit_plan"]);

    // ...and the serialised registry — the only surface a host could read authorisation from —
    // carries that one declared requirement and no other capability anywhere.
    let text = serde_json::to_string(&report.registry).expect("serialises");
    let value: serde_json::Value = serde_json::from_str(&text).expect("readable JSON");
    let entries = value.as_array().expect("the registry serialises as a list of entries");
    let capabilities: Vec<String> = entries
        .iter()
        .flat_map(|entry| entry["skill"]["meta"]["required_capabilities"].as_array().into_iter().flatten())
        .map(|cap| cap["id"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(capabilities, ["sdk.edit_plan"], "the unlicensed fixture's capability must not leak in");

    // The documentation's permission prose stays in the body (loaded on demand) and never enters
    // the registry entry.
    assert!(!text.contains("write any file"), "documentation prose must not enter the registry");
}

#[test]
fn a_registered_skill_keeps_its_identity_through_a_serialisation_round_trip() {
    // Entries survive save/reload (the registry is data), so a locked version stays findable.
    let report = rebuild_with([("skills/alpha/SKILL.md", samples::SKILL_A), ("skills/beta/SKILL.md", samples::SKILL_B)]);
    let text = serde_json::to_string(&report.registry).expect("serialises");
    let loaded: Registry = serde_json::from_str(&text).expect("deserialises");
    assert_eq!(loaded, report.registry);

    let beta = loaded.find(Query { source: Some("beta"), ..Query::default() }).next().expect("the beta sample survives the round trip");
    assert_eq!(beta.meta.version, "0.2.0");
    assert_eq!(beta.meta.status, Status::Verified);
}

#[test]
fn retired_and_tool_guide_entries_are_distinct_from_production_samples() {
    // The status lifecycle and the tool-guide/technique split are registry dimensions: a retired
    // entry stays findable as history, and a tool guide never counts as a production technique.
    let retired = samples::SKILL_B.replace("\"status\": \"verified\"", "\"status\": \"retired\"");
    let guide = samples::SKILL_A.replace("\"kind\": \"production_technique\"", "\"kind\": \"tool_guide\"");
    let report = rebuild_with([("retired.md", retired.as_str()), ("guide.md", guide.as_str())]);
    assert!(report.rejected.is_empty());
    assert_eq!(report.registry.len(), 2);

    let history = report.registry.find(Query { status: Some(Status::Retired), ..Query::default() }).collect::<Vec<_>>();
    assert_eq!(history.len(), 1, "retired entries stay in the registry for locked-version lookups");

    let guides = report.registry.find(Query { kind: Some(Kind::ToolGuide), ..Query::default() }).collect::<Vec<_>>();
    let techniques = report.registry.find(Query { kind: Some(Kind::ProductionTechnique), ..Query::default() }).collect::<Vec<_>>();
    assert_eq!(guides.len(), 1);
    assert_eq!(techniques.len(), 1);
}
