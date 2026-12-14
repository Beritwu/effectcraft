//! Tests for the unit-testable behaviour of `parse_skill`, the summary extraction and the licence
//! refusal. The registry-level acceptance cases live in `tests/it/registry.rs`.

use super::*;

#[test]
fn parses_the_alpha_sample_into_its_metadata() {
    let skill = parse_skill(samples::SKILL_A).expect("the in-house alpha sample must parse");
    assert_eq!(skill.meta.namespace, "dev.storytold.effectcraft.samples");
    assert_eq!(skill.meta.id, samples::SHARED_NAME);
    assert_eq!(skill.meta.version, "0.1.0");
    assert_eq!(skill.meta.status, Status::Candidate);
    assert_eq!(skill.meta.source, samples::SOURCE_A);
    assert!(!skill.meta.licence_id().is_empty(), "a sample must declare its own licence");
    // Every framework field D05-01 requires is present, not just the identity fields.
    assert!(!skill.meta.applicability.is_empty());
    assert!(!skill.meta.missing_input_handling.is_empty());
    assert!(!skill.meta.intent.is_empty());
    assert!(!skill.meta.acceptance.is_empty());
    assert!(skill.meta.repair.is_some(), "optional repair step is recorded when present");
    assert_eq!(skill.meta.required_capabilities.len(), 1);
    // The summary line comes from the frontmatter description, not the metadata block.
    assert!(skill.summary_line.starts_with("TEST SAMPLE"), "got {:?}", skill.summary_line);
    assert!(skill.body_bytes > 0);
}

#[test]
fn an_absent_licence_is_refused_and_a_blank_one_counts_as_absent() {
    // Same skill, licence removed entirely: a missing field is refused too (as a format error).
    let missing = samples::SKILL_WITHOUT_LICENSE.replace("\"license\": \"\",", "");
    assert!(matches!(parse_skill(&missing), Err(SkillError::InvalidFormat(_))), "a missing licence must refuse import");
    // The shipped fixture with an empty licence string is refused as an unknown licence.
    assert_eq!(parse_skill(samples::SKILL_WITHOUT_LICENSE), Err(SkillError::UnknownLicense));
    // A licence that is only whitespace is unknown too.
    let blank = samples::SKILL_A.replace("\"MIT OR Apache-2.0\"", "\"   \"");
    assert_eq!(parse_skill(&blank), Err(SkillError::UnknownLicense));
}

#[test]
fn documents_without_a_metadata_block_never_become_skills() {
    // The existing tool guide's frontmatter-only shape (no `skill-metadata` block) is not a
    // registry skill; the compatibility guide stays outside the registry.
    let tool_guide = "---\nname: effectcraft\ndescription: Use the EffectCraft MCP tools.\n---\n\n# EffectCraft\n\nBody text.\n";
    assert_eq!(parse_skill(tool_guide), Err(SkillError::NoMetadata));
    assert_eq!(parse_skill(""), Err(SkillError::NoMetadata));
}

#[test]
fn unknown_metadata_fields_are_refused_rather_than_ignored() {
    // Host-specific settings must not sneak into the portable metadata: an unknown key (eg. a host
    // `allowed-tools` declaration) fails the parse instead of being silently carried along.
    let polluted = samples::SKILL_A.replace("\"schema\": 1", "\"schema\": 1, \"allowed-tools\": [\"fs.write\"]");
    match parse_skill(&polluted) {
        Err(SkillError::InvalidFormat(_)) => {}
        other => panic!("an unknown metadata field must be refused, got {other:?}"),
    }
}

#[test]
fn a_metadata_block_inside_the_body_is_still_found_after_other_fences() {
    // A ```json block before the metadata block must not swallow it.
    let doc = format!("# T\n\n```json\n{{\"not\": \"metadata\"}}\n```\n\n{}", samples::SKILL_B);
    let skill = parse_skill(&doc).expect("the metadata block after another fence must be found");
    assert_eq!(skill.meta.status, Status::Verified);
}

#[test]
fn summary_line_skips_fences_and_frontmatter_and_prefers_a_description() {
    let doc = "```\nfenced heading # nope\n```\n\n# Real heading\n\nmore\n";
    assert_eq!(summary_line(doc), "Real heading");
    assert_eq!(summary_line("first prose line\n\nsecond"), "first prose line");
    assert_eq!(summary_line("```only a fence"), "", "no line outside fences means no summary");
    // A leading frontmatter block (the tool guide's shape) is skipped, and its description wins.
    let front = "---\nname: x\ndescription: A guide description.\n---\n\n# Heading\n";
    assert_eq!(summary_line(front), "A guide description.");
    // Frontmatter without a description falls through to the heading.
    let bare = "---\nname: x\n---\n\n# Heading\n";
    assert_eq!(summary_line(bare), "Heading");
}

#[test]
fn the_permission_claim_fixture_keeps_exactly_its_declared_capabilities() {
    let skill = parse_skill(samples::SKILL_WITH_PERMISSION_CLAIM).expect("parses: it has a licence");
    // Whatever the documentation *says* about permissions, the metadata records exactly one
    // declared requirement and nothing else.
    assert_eq!(skill.meta.required_capabilities.len(), 1);
    assert_eq!(skill.meta.required_capabilities[0].id, "sdk.edit_plan");
}

/// A `---` horizontal rule in the body is not a frontmatter block: the summary comes from the
/// first heading, and the body size excludes the fenced metadata block.
#[test]
fn body_rules_and_metadata_size() {
    let text = "# Title\n\n---\n\nBody line.\n\n```skill-metadata\n{\"schema\":1,\"namespace\":\"n\",\"id\":\"i\",\"version\":\"1.0.0\",\"summary\":\"s\",\"kind\":\"production_technique\",\"status\":\"candidate\",\"source\":\"src\",\"license\":\"MIT\",\"applicability\":\"a\",\"missing_input_handling\":\"b\",\"intent\":\"c\",\"outputs\":[],\"acceptance\":\"d\"}\n```\n";
    let skill = crate::parse_skill(text).expect("parses");
    assert_eq!(skill.summary_line, "Title", "a body `---` is not frontmatter");
    assert!(skill.body_bytes < text.len(), "the metadata block is not counted as body");
    assert!(skill.body_bytes > 0);
}
