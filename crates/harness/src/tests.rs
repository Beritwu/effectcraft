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

/// A minimal complete metadata block, fenced and closed, with no trailing newline: the byte-exact
/// fixture the body-size tests below measure against.
const META_BLOCK: &str = "```skill-metadata\n{\"schema\":1,\"namespace\":\"n\",\"id\":\"i\",\"version\":\"1.0.0\",\"summary\":\"s\",\"kind\":\"production_technique\",\"status\":\"candidate\",\"source\":\"src\",\"license\":\"MIT\",\"applicability\":\"a\",\"missing_input_handling\":\"b\",\"intent\":\"c\",\"outputs\":[],\"acceptance\":\"d\"}\n```";

/// (a) Ordinary code blocks in the body are counted: `body_bytes` excludes *only* the fenced
/// `skill-metadata` block, and a metadata block after other fences is still found.
#[test]
fn ordinary_code_blocks_stay_in_the_body_and_only_metadata_is_excluded() {
    let before = "# Title\n\nBody line.\n\n```json\n{\"a\": 1}\n```\n\n```rust\nfn main() {}\n```\n\n";
    let after = "\nMore body text.\n";
    let doc = format!("{before}{META_BLOCK}{after}");
    let skill = parse_skill(&doc).expect("the metadata block after ordinary fences is found");
    assert_eq!(skill.meta.id, "i");
    assert_eq!(skill.body_bytes, before.len() + after.len(), "the ```json and ```rust blocks are counted; only the skill-metadata block is excluded",);
}

/// (b) Inline ``` in prose neither breaks extraction nor truncates the body: a fence counts only
/// at the start of a line, and an unclosed fence in the body never hides anything.
#[test]
fn inline_fences_in_prose_neither_break_extraction_nor_truncate_the_body() {
    let before = "Prose mentioning the ```tool``` command inline.\n\n";
    let after = "\n\nAnd ```trailing``` prose after the block too.\n";
    let doc = format!("{before}{META_BLOCK}{after}");
    let skill = parse_skill(&doc).expect("inline ``` in prose must not break metadata extraction");
    assert_eq!(skill.meta.id, "i");
    assert_eq!(skill.body_bytes, before.len() + after.len(), "inline ``` stays in the body");
    // An unclosed body fence after the metadata block truncates nothing: the old scanner dropped
    // every byte after an opening fence it could not close.
    let unclosed = format!("{before}{META_BLOCK}\n\n```rust\nfn main() {{}}\n");
    let skill = parse_skill(&unclosed).expect("an unclosed body fence does not hide the metadata");
    assert_eq!(skill.body_bytes, unclosed.len() - META_BLOCK.len(), "the unclosed fence text stays in the body");
}

/// (c) A CRLF document parses and its body size is exact: the `\r` of every line ending inside the
/// block is accounted for in the excluded span.
#[test]
fn crlf_documents_parse_and_count_their_body() {
    let before = "Prose line.\r\n\r\n```json\r\n{\"a\": 1}\r\n```\r\n\r\n";
    let meta = META_BLOCK.replace('\n', "\r\n");
    let after = "\r\nMore body.\r\n";
    let doc = format!("{before}{meta}{after}");
    let skill = parse_skill(&doc).expect("a CRLF document parses");
    assert_eq!(skill.meta.id, "i", "the metadata JSON is read across CRLF line endings");
    assert_eq!(skill.body_bytes, before.len() + after.len(), "the excluded span accounts for the CRLF endings inside the block");
}

/// (d) A `---` horizontal rule in the body is not frontmatter: only a `---` opening the document
/// starts a frontmatter block, so a body rule after fenced content does not swallow the
/// `description:`-looking line and the heading that follow it.
#[test]
fn a_horizontal_rule_in_the_body_never_opens_frontmatter() {
    // The document does not open with frontmatter (a fenced block does), so the `---` rule below
    // it is a rule: the lines after it are still scanned for a summary.
    let doc = "```\nfenced\n```\n\n---\n\ndescription: swallowed?\n\n# Real heading\n";
    let summary = summary_line(doc);
    assert_ne!(summary, "swallowed?", "a body `---` rule must not open a frontmatter block");
    assert!(!summary.is_empty(), "the lines after a body rule are still scanned for a summary");
    // A document that really opens with a frontmatter block still honours its description.
    let front = "---\ndescription: Real description.\n---\n\n# Heading\n";
    assert_eq!(summary_line(front), "Real description.");
}
