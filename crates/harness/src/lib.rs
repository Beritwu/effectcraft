//! Portable skill assets for the video-domain harness (docs/development/D05-harness, node D05-01;
//! framework text `docs/video-harness-skills.zh-CN.md` §3).
//!
//! A *skill* is one portable `SKILL.md`: Markdown instructions plus a fenced `skill-metadata` JSON
//! block carrying the domain metadata — namespace, stable ID, version, summary, source identity and
//! licence, required capabilities and the lifecycle status. The metadata covers everything the
//! registry must record: applicability conditions, missing-input handling, intent, expected outputs,
//! acceptance, and optional repair. Host-specific settings live in thin adapters (not in this crate)
//! and never become part of the skill.
//!
//! Three rules the registry enforces (framework §3, D05-01 acceptance):
//!
//! * **Same name, different source, never a silent overwrite.** A [`Registry`] entry is keyed by
//!   (namespace, stable ID, source URI, status). Two same-named skills from different in-house
//!   sources both survive a rebuild and can be found separately by source, version and status.
//! * **Unknown source licence is never imported.** [`Registry::rebuild`] refuses a skill file whose
//!   licence identifier is missing or empty and reports the rejection; it never guesses a licence.
//! * **Documentation never widens runtime authority.** A skill may *declare* required capabilities
//!   ([`SkillMeta::required_capabilities`]); the registry only records that declaration. Nothing in
//!   this crate grants, checks or enforces capabilities — permission stays with the shared Runtime
//!   (`docs/native-sdk.zh-CN.md`), exactly as a permission sentence inside `SKILL.md` must not
//!   enlarge what a host may do.
//!
//! Tool guides (for example `.opencode/skills/effectcraft/SKILL.md`, the existing MCP/CLI usage
//! guide kept for compatibility) stay separate from production techniques: register them under
//! [`Kind::ToolGuide`], never under [`Kind::ProductionTechnique`]. This crate does not read,
//! modify or import that file; it only models the distinction.
//!
//! The later harness nodes build on this baseline: [`crate::index`] and [`crate::resolve`] add
//! the local Git/FS index, progressive summary→body retrieval, dependency resolution and version
//! locking (D05-02, H1); [`crate::evidence`] adds traceable, read-only evidence sampling over a
//! `Session` borrow with staleness detection (D05-03, H2); [`crate::plan`] adds reviewable typed
//! `EditPlan` generation with controlled execution, dedup and task records (D05-04, H2);
//! [`crate::review`] adds the deterministic review checks over real pixels, audio and structural
//! diffs, the bounded local rework through the same SDK, the human baseline refresh and the
//! restart recovery from a persisted review record (D05-05, H3). All of
//! it stays independent of `crates/automation` and the CLI: zero UI, zero MCP and zero CLI
//! dependencies.
//!
//! Deliberately still out of scope (deferred): any production skill library
//! (`docs/video-harness-skills.zh-CN.md` §6).

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, btree_map::Entry};
use std::ops::Range;

pub mod digest;
pub mod evidence;
pub mod index;
pub mod plan;
pub mod resolve;
pub mod review;
pub mod samples;
pub mod semver;
pub mod sheet;

/// The kind of knowledge a registered asset carries. The registry keeps tool guides separate from
/// production techniques (framework §1, §3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Usage guidance for the tool surface (MCP/CLI discovery, editing, export). Compatibility
    /// documentation, not craft knowledge.
    #[default]
    ToolGuide,
    /// A production technique: transferable craft knowledge about how to create something.
    ProductionTechnique,
}

/// Where a registered skill sits in its lifecycle (framework §3, D05-01).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Newly registered, not yet validated. The default: a skill never promotes itself, and one
    /// success or a model self-review must not advance it (framework §2, "经验沉淀").
    #[default]
    Candidate,
    /// Reviewed and validated by the project's evaluation process.
    Verified,
    /// Withdrawn from use; kept in the registry for history and locked-version lookups.
    Retired,
}

/// A required capability the skill's host or scripts would need. This is a *declaration*: recording
/// it never grants it. The shared Runtime validates and authorises execution independently.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capability {
    /// Machine-readable capability name, for example `sdk.edit_plan` or `media.fingerprint`.
    pub id: String,
    /// Optional version bound the skill was written against, for example `">=0.1,<1.0"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// How an optional dependency on another skill is expressed (checked by D05-02, registered here).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dependency {
    pub namespace: String,
    pub id: String,
    /// Version range the dependency accepts, for example `"^1.0"`.
    pub version: String,
}

/// The domain metadata block of a `SKILL.md`: the one copy of everything that is portable between
/// hosts. Host-specific settings are deliberately absent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillMeta {
    pub schema: u32,
    /// Reverse-DNS namespace that owns the stable ID; together with `id` and the source URI it keys
    /// registry entries.
    pub namespace: String,
    /// Stable identifier within the namespace; never reused for different content.
    pub id: String,
    /// Version of this skill, for example `"1.0.0"`. Execution pins the version and digest
    /// (framework §3, Versioning; locking itself is D05-02).
    pub version: String,
    /// One-line summary returned before any body text is loaded.
    pub summary: String,
    pub kind: Kind,
    pub status: Status,
    /// URI identifying where the skill came from (a repository URL, an in-house source path). Part
    /// of the registry key: same name from two sources stays two entries.
    pub source: String,
    /// SPDX identifier of the skill's own licence. Required and non-empty: an asset whose source
    /// licence is unknown must not be imported (D05-01 acceptance).
    pub license: String,
    /// When the skill applies (framework §3: 适用条件). Free text for the external Agent; retrieval
    /// filtering on it arrives with D05-02.
    pub applicability: String,
    /// What to do when required inputs are missing, instead of failing or guessing (框架 §3: 输入与缺失处理).
    pub missing_input_handling: String,
    /// What the skill tries to achieve (执行意图).
    pub intent: String,
    /// What running the skill produces, for example a typed `EditPlan`.
    pub outputs: Vec<String>,
    /// How acceptance is checked, deterministic checks and review separated (框架 §3, §4).
    pub acceptance: String,
    /// Optional local-repair guidance: how a failed result is fixed within budget (可选返修).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<String>,
    /// Capabilities the skill declares it needs. Recorded, never granted (see module docs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_capabilities: Vec<Capability>,
    /// Explicit dependencies on other skills, checked for ranges and cycles by D05-02.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<Dependency>,
    /// The SDK version constraint this skill was written against, for example `">=0.1,<2.0"`.
    /// Resolution (D05-02) checks it against the runtime SDK version and refuses an
    /// incompatible skill instead of running it against an SDK it was not written for.
    /// Absent means "no constraint".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk_version: Option<String>,
    /// Host extensions the skill uses. An entry without a prefix is **required**: a host that
    /// does not provide it makes resolution refuse the skill. An entry prefixed with `?` is
    /// **optional**: a missing one produces an explicit, non-silent degradation notice recorded
    /// in the lockfile instead of a refusal (framework §3, Compatibility: 显式降级或拒绝).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_extensions: Vec<String>,
    /// Named inputs the skill consumes, for example `"media.audio"`. When non-empty, resolution
    /// requires every input to be provided by the task itself or produced by the `outputs` of
    /// another skill in the locked set (I/O compatibility, framework §3, Dependencies).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<String>,
    /// Preconditions the runtime must confirm before the skill may be locked, for example
    /// `"project.open"`. Resolution refuses the skill while any precondition is unconfirmed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preconditions: Vec<String>,
    /// Media conditions the skill applies to, for example `"stereo"` or `"has_video"`.
    /// Retrieval (D05-02 stage 1) filters out skills whose conditions the current media does
    /// not meet; the filter is recorded as a rejection reason, never applied silently.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media_conditions: Vec<String>,
}

impl SkillMeta {
    /// The registry key this metadata implies: two entries with the same key are the same skill
    /// from the same source; a differing key means a distinct asset even under one name.
    pub fn identity(&self) -> SkillKey {
        SkillKey { namespace: self.namespace.clone(), id: self.id.clone(), source: self.source.clone(), status: self.status }
    }

    /// SPDX identifier, trimmed. Empty after trimming counts as unknown.
    pub fn licence_id(&self) -> &str {
        self.license.trim()
    }
}

/// Registry key of one skill entry: namespace + stable ID + source + status. Name alone is not an
/// identity — the source keeps same-named skills from different origins apart.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SkillKey {
    pub namespace: String,
    pub id: String,
    pub source: String,
    pub status: Status,
}

/// One skill as rebuilt into the registry: its metadata plus a summary of its body. The full body
/// text is loaded on demand by retrieval (D05-02); the registry keeps the summary only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Skill {
    pub meta: SkillMeta,
    /// One-line description from the Markdown body (first heading, else first paragraph).
    pub summary_line: String,
    /// Byte length of the body, so loading can record context overhead (framework §5, H1).
    pub body_bytes: usize,
}

/// A file the rebuild looked at but did not register, with the reason (framework §3: record
/// rejections; D05-01: unknown licence is refused).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejection {
    pub path: String,
    pub reason: String,
}

/// The skill registry: every registered skill under its [`SkillKey`]. Rebuilt from local files; no
/// service, no database (framework §2). Serialises as a list of entries (a map would need string
/// keys), so a saved registry round-trips through JSON unchanged.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Registry {
    entries: BTreeMap<SkillKey, Skill>,
}

impl From<Vec<(SkillKey, Skill)>> for Registry {
    fn from(entries: Vec<(SkillKey, Skill)>) -> Self {
        Registry { entries: entries.into_iter().collect() }
    }
}

impl Serialize for Registry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(self.entries.len()))?;
        for (key, skill) in &self.entries {
            seq.serialize_element(&SerialisedEntry { key, skill })?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for Registry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entries = Vec::<OwnedEntry>::deserialize(deserializer)?;
        Ok(Registry { entries: entries.into_iter().map(|e| (e.key, e.skill)).collect() })
    }
}

/// One registry entry in its serialised form: the key and the skill side by side.
#[derive(Serialize)]
struct SerialisedEntry<'a> {
    key: &'a SkillKey,
    skill: &'a Skill,
}

#[derive(Deserialize)]
struct OwnedEntry {
    key: SkillKey,
    skill: Skill,
}

/// What a rebuild produced: the registry plus the files it refused, each with its reason.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RebuildReport {
    pub registry: Registry,
    pub rejected: Vec<Rejection>,
}

impl Registry {
    /// A registry rebuilt from `sources`, keyed by (namespace, id, source, status). Later files
    /// never overwrite earlier ones: an exact key clash is a rejection, and same-named skills from
    /// different sources simply coexist.
    pub fn rebuild(sources: impl IntoIterator<Item = (String, String)>) -> RebuildReport {
        let mut registry = Registry::default();
        let mut rejected = Vec::new();
        for (path, text) in sources {
            match parse_skill(&text) {
                Err(err) => rejected.push(Rejection { path, reason: err.to_string() }),
                Ok(skill) => {
                    let key = skill.meta.identity();
                    match registry.entries.entry(key) {
                        Entry::Vacant(slot) => {
                            slot.insert(skill);
                        }
                        Entry::Occupied(_) => rejected
                            .push(Rejection { path, reason: "a skill with the same namespace, id, source and status is already registered".to_string() }),
                    }
                }
            }
        }
        RebuildReport { registry, rejected }
    }

    /// Skills matching a predicate. Explicit selection (D05-02) starts from these results.
    pub fn entries(&self) -> impl Iterator<Item = &Skill> {
        self.entries.values()
    }

    /// Find skills by (partial) source substring, status, kind and namespace, all optional.
    /// Same-named skills from different sources come back as separate entries.
    pub fn find<'a>(&'a self, query: Query<'a>) -> impl Iterator<Item = &'a Skill> + 'a {
        self.entries.values().filter(move |s| {
            query.source.is_none_or(|q| s.meta.source.contains(q))
                && query.status.is_none_or(|q| s.meta.status == q)
                && query.kind.is_none_or(|q| s.meta.kind == q)
                && query.namespace.is_none_or(|q| s.meta.namespace == q)
        })
    }

    /// The single entry under an exact key, if present.
    pub fn get(&self, key: &SkillKey) -> Option<&Skill> {
        self.entries.get(key)
    }

    /// Number of registered entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is registered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Optional filters for [`Registry::find`]; `None` matches everything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Query<'a> {
    /// Match when the entry's source URI contains this substring.
    pub source: Option<&'a str>,
    pub status: Option<Status>,
    pub kind: Option<Kind>,
    pub namespace: Option<&'a str>,
}

/// Why a `SKILL.md` file cannot be registered. Every variant is a refusal the rebuild reports.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SkillError {
    /// The file has no `skill-metadata` JSON block.
    #[error("no fenced `skill-metadata` JSON block")]
    NoMetadata,
    /// The metadata block is not a single JSON object.
    #[error("the `skill-metadata` block is not a single JSON object")]
    NotAnObject,
    /// The metadata JSON is malformed.
    #[error("the `skill-metadata` block is not valid JSON: {0}")]
    InvalidJson(String),
    /// The metadata does not match the format (missing or unknown fields).
    #[error("the `skill-metadata` block does not match the skill metadata format: {0}")]
    InvalidFormat(String),
    /// The metadata parses, but the source licence is missing or empty: assets with an unknown
    /// source licence are never imported (D05-01 acceptance).
    #[error("source licence is missing: assets with an unknown source licence must not be imported")]
    UnknownLicense,
}

/// Parse a `SKILL.md` document into a [`Skill`], refusing anything the registry must not accept.
pub fn parse_skill(text: &str) -> Result<Skill, SkillError> {
    let body = extract_metadata_block(text).ok_or(SkillError::NoMetadata)?;
    let value: serde_json::Value = serde_json::from_str(body).map_err(|e| SkillError::InvalidJson(e.to_string()))?;
    if !value.is_object() {
        return Err(SkillError::NotAnObject);
    }
    let meta: SkillMeta = serde_json::from_value(value).map_err(|e| SkillError::InvalidFormat(e.to_string()))?;
    if meta.licence_id().is_empty() {
        return Err(SkillError::UnknownLicense);
    }
    Ok(Skill { meta, summary_line: summary_line(text), body_bytes: body_len(text) })
}

/// Scan a document line by line for the fenced `skill-metadata` block. Returns the byte span of
/// the whole block (opening fence line start to closing fence line end, excluding the newline
/// after the closing fence) and the byte span of its content (between the two fence lines).
///
/// This is the one fence scanner shared by [`extract_metadata_block`] and [`body_len`]. A fence
/// counts only at the start of a line after optional leading spaces or tabs, so an inline ``` in
/// prose never opens or closes a block; lines are scanned with their ending kept, so `\n` and
/// `\r\n` documents are handled alike. Inside an ordinary fenced block only a bare fence line
/// closes it, so a fence-looking line with an info string is that block's content. A
/// `skill-metadata` block that is never closed is not a block: the scan returns `None`.
fn metadata_spans(text: &str) -> Option<(Range<usize>, Range<usize>)> {
    let mut offset = 0;
    // The open `skill-metadata` block: (block start, content start right after the opening line).
    let mut open: Option<(usize, usize)> = None;
    let mut in_plain_fence = false;
    for raw in text.split_inclusive('\n') {
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(after_ticks) = line.trim_start_matches([' ', '\t']).strip_prefix("```") {
            if let Some((block_start, content_start)) = open {
                // The first fence line inside the open block closes it.
                return Some((block_start..offset + line.len(), content_start..offset));
            }
            let info = after_ticks.trim();
            if in_plain_fence {
                if info.is_empty() {
                    in_plain_fence = false;
                }
            } else if info == "skill-metadata" {
                open = Some((offset, offset + raw.len()));
            } else {
                in_plain_fence = true;
            }
        }
        offset += raw.len();
    }
    None
}

/// The size of the skill's Markdown body: the document without its fenced `skill-metadata`
/// block (the metadata is not body text a retrieval loads). Ordinary code blocks in the body
/// (```json, ```rust, …) are counted, inline ``` in prose is never a fence, and an unclosed
/// fence in the body never truncates the count.
fn body_len(text: &str) -> usize {
    match metadata_spans(text) {
        Some((block, _)) => text.len() - block.len(),
        None => text.len(),
    }
}

/// Find the fenced block whose info string is exactly `skill-metadata`. Its raw content is the
/// metadata document; the surrounding Markdown is the body.
fn extract_metadata_block(text: &str) -> Option<&str> {
    let (_, content) = metadata_spans(text)?;
    Some(&text[content])
}

/// A one-line description for retrieval (D05-02 shows this before loading more): the
/// `description:` of a leading YAML frontmatter block if present, else the first heading (without
/// `#`), else the first non-blank, non-fence line. Only a frontmatter block at the very start of
/// the document counts: a `---` horizontal rule in the body is not one.
fn summary_line(text: &str) -> String {
    let mut lines = text.lines().peekable();
    let mut in_frontmatter = false;
    // A frontmatter block must open the document: skip leading blank lines, then require `---`.
    while let Some(line) = lines.peek() {
        if line.trim().is_empty() {
            lines.next();
            continue;
        }
        if line.trim() == "---" {
            in_frontmatter = true;
            lines.next();
        }
        break;
    }
    let mut in_fence = false;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if in_frontmatter {
            if trimmed == "---" {
                in_frontmatter = false;
                continue;
            }
            if let Some(description) = trimmed.strip_prefix("description:") {
                return description.trim().to_string();
            }
            continue;
        }
        if let Some(heading) = trimmed.strip_prefix('#') {
            return heading.trim().to_string();
        }
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests;
