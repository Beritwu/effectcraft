//! Two-stage progressive retrieval, dependency resolution and version locking for D05-02 (H1).
//!
//! Framework §3 (Index/Retrieval, Dependencies/Composition, Versioning, Compatibility) and the
//! D05-02 acceptance (按需检索、解析依赖并锁定版本) require: explicit selection first, then
//! filtering by task, media conditions, available capabilities and SDK version; a few compact
//! summaries before any body is read; bodies and assets of **selected skills and their transitive
//! dependencies only**; semver range, I/O, precondition and combined-capability evaluation against
//! the runtime [`CapabilityTable`]; and a lockfile pinning every locked skill's
//! (namespace, id, version, source, git_rev, content_digest) so an upgrade or rollback of the
//! skill sources never disturbs a task already under way.
//!
//! **Stage 1** — [`retrieve_summaries`] scans the index and returns [`SkillSummary`] payloads
//! only: no body text is loaded for any candidate, selected or not, and the report accounts for
//! the exact `summary_bytes` (context overhead) plus every rejection reason. The
//! [`CapabilityTable`](effectcraft_contracts::refs::CapabilityTable) is a *read-only* check here:
//! it answers "does the runtime report this capability", and nothing in this crate grants
//! authority from a skill's declaration (D05-01's rule holds at retrieval too).
//!
//! **Stage 2** — [`resolve_and_lock`] loads only the selected skills' and their transitive
//! dependencies' bodies and assets, evaluates every constraint, and produces a serializable
//! [`SkillLockfile`]. The six required failure/degradation modes are typed
//! [`ResolveError`]s: missing dependency, cyclic dependency (naming the cycle), version conflict
//! (naming the conflicting ranges), retired skill (refused for new selection, still loadable
//! through a historical pin), SDK incompatibility, and missing host extension (refusal when
//! required, explicit non-silent degradation notice when optional).
//!
//! A locked skill's content is pinned either to an immutable Git revision (`git show
//! <rev>:<path>` — chosen when the working-tree file matches the committed revision) or to its
//! working-tree path with its content digest verified on every later load.
//! [`SkillLockfile::load_locked_content`] resolves a pin later — after upgrades or rollbacks —
//! and refuses when the pinned bytes no longer match the recorded digest.

use std::collections::BTreeMap;
use std::path::Path;

use effectcraft_contracts::refs::CapabilityId;
use effectcraft_contracts::refs::CapabilityTable;
use serde::{Deserialize, Serialize};

use crate::digest::content_digest;
use crate::index::{IndexEntry, SkillIndex, read_pinned};
use crate::semver::{Range, Version};
use crate::{Dependency, Skill, SkillKey, SkillMeta, Status, parse_skill};

pub use crate::index::SkillSummary;

/// A stage-1 retrieval request (framework §3: 显式指定优先，再按任务、素材条件、可用能力和 SDK 版本筛选).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetrievalQuery<'a> {
    /// Free-text task description. Matched case-insensitively: a skill passes when any query
    /// token (2+ alphanumeric characters) appears in its summary, summary line, applicability,
    /// intent or outputs. `None` applies no task filter.
    pub query: Option<&'a str>,
    /// The conditions the current media/task meets (for example `["stereo", "has_video"]`).
    /// A skill passes when **every** media condition it declares is in this list; a skill that
    /// declares none always passes.
    pub media_conditions: &'a [String],
    /// The runtime's capability report. Read-only: a skill whose declared capability is not
    /// reported available is filtered out (with a recorded reason); the table never grants
    /// anything here.
    pub capabilities: &'a CapabilityTable,
    /// The runtime SDK version, for example `"0.26.0"`. Checked against each skill's declared
    /// `sdk_version` constraint and against capability version bounds.
    pub sdk_version: &'a str,
    /// Explicitly named skills: they are returned first, in this order. The filters still apply
    /// to them (a retired or incompatible skill is refused even when named explicitly); explicit
    /// selection decides *priority*, not exemption.
    pub explicit_ids: &'a [SkillKey],
}

/// What stage 1 produced: the compact summaries (explicit first), the exact bytes they cost, and
/// every candidate that was filtered out with its reason. **No body text appears anywhere in
/// this report** — unselected bodies never enter the context (D05-02 acceptance).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RetrievalReport {
    /// How many index entries the scan looked at.
    pub candidates_scanned: usize,
    /// The returned summaries, explicit selections first, then index order.
    pub summaries: Vec<SkillSummary>,
    /// The exact serialized byte length of `summaries` (the stage-1 context overhead).
    pub summary_bytes: usize,
    /// Candidates filtered out, each with its reason.
    pub rejections: Vec<RetrievalRejection>,
}

/// One filtered-out candidate and why (framework §3: 记录选择与拒绝原因).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrievalRejection {
    pub key: SkillKey,
    pub reason: String,
}

/// Stage 1: scan the index and return compact summaries, loading **no body** for any candidate.
///
/// Filter order per candidate (the first failure is the recorded reason): retired status, SDK
/// version constraint, declared capabilities, media conditions, task query. The hard gates —
/// retired, SDK, capability, media — apply to **every** candidate, explicit ones included. The
/// free-text task query is a discovery heuristic and does **not** veto an explicit selection
/// (naming a skill is a deliberate choice); it ranks the rest. Explicit ids sort first among the
/// survivors; everything else keeps index order.
pub fn retrieve_summaries(index: &SkillIndex, request: &RetrievalQuery) -> RetrievalReport {
    let tokens = query_tokens(request.query);
    let mut survivors: Vec<&IndexEntry> = Vec::new();
    let mut rejections: Vec<RetrievalRejection> = Vec::new();
    for entry in index.entries() {
        let explicit = request.explicit_ids.contains(&entry.key);
        match filter_reason(entry, request, &tokens, explicit) {
            None => survivors.push(entry),
            Some(reason) => rejections.push(RetrievalRejection { key: entry.key.clone(), reason }),
        }
    }
    // Explicit selections first, in the order named (duplicates ignored); then the rest in index
    // order. Keys are unique, so key comparison is the identity test.
    let mut ordered: Vec<&IndexEntry> = Vec::new();
    for key in request.explicit_ids {
        let Some(entry) = survivors.iter().find(|e| &e.key == key).copied() else { continue };
        if !ordered.iter().any(|e| e.key == entry.key) {
            ordered.push(entry);
        }
    }
    for entry in survivors {
        if !ordered.iter().any(|e| e.key == entry.key) {
            ordered.push(entry);
        }
    }
    let summaries: Vec<SkillSummary> = ordered.iter().map(|e| e.summary()).collect();
    let summary_bytes = summaries.iter().map(summary_json_len).sum();
    RetrievalReport { candidates_scanned: index.len(), summaries, summary_bytes, rejections }
}

/// The exact JSON byte length of one summary (the same accounting the index stores per entry).
fn summary_json_len(summary: &SkillSummary) -> usize {
    serde_json::to_string(summary).map(|s| s.len()).unwrap_or(0)
}

/// Why a candidate was filtered out at stage 1, in filter order; `None` means it survives. The
/// query check is skipped for an explicit selection: naming a skill is deliberate, and the task
/// text is a discovery heuristic, not a veto. The hard gates apply to everyone.
fn filter_reason(entry: &IndexEntry, request: &RetrievalQuery, tokens: &[String], explicit: bool) -> Option<String> {
    if entry.meta.status == Status::Retired {
        return Some("skill is retired: refused for new selection; a historical lockfile pin can still load it".to_string());
    }
    if let Some(reason) = sdk_rejection(&entry.meta, request.sdk_version) {
        return Some(reason);
    }
    if let Some(issue) = capability_issues(&entry.meta, request.capabilities, request.sdk_version).first() {
        return Some(issue.describe());
    }
    if let Some(condition) = entry.meta.media_conditions.iter().find(|c| !request.media_conditions.contains(*c)) {
        return Some(format!("media condition {condition:?} is not met by the current media"));
    }
    if !explicit && !query_matches(entry, tokens) {
        return Some("no query token matches the skill's summary, applicability, intent or outputs".to_string());
    }
    None
}

/// The SDK-version constraint check shared by retrieval and resolution: `None` when the skill
/// declares no constraint or the runtime satisfies it, else the refusal reason. An unparseable
/// runtime version cannot confirm a declared constraint, so it refuses too (never guesses).
fn sdk_rejection(meta: &SkillMeta, runtime_sdk: &str) -> Option<String> {
    let spec = meta.sdk_version.as_deref()?;
    match Range::parse(spec) {
        Err(reason) => Some(format!("invalid sdk_version constraint {spec:?}: {reason}")),
        Ok(range) => match Version::parse(runtime_sdk) {
            None => Some(format!("runtime SDK version {runtime_sdk:?} is not a parseable version, so the sdk constraint {spec:?} cannot be confirmed")),
            Some(version) if !range.matches(&version) => Some(format!("SDK incompatible: runtime {runtime_sdk} does not satisfy the skill constraint {spec}")),
            Some(_) => None,
        },
    }
}

/// One unmet declared capability.
#[derive(Clone, Debug, PartialEq, Eq)]
enum CapIssue {
    /// The declared id is not one the contracts' capability table can report at all.
    NotReported { capability: String },
    /// The runtime reports the capability unavailable (with its recorded reason, when any).
    Unavailable { capability: String, reason: Option<String> },
    /// The capability's version bound is not satisfied by the runtime SDK version.
    Version { capability: String, required: String },
}

impl CapIssue {
    fn describe(&self) -> String {
        match self {
            CapIssue::NotReported { capability } => format!("capability {capability:?} is not reported by the runtime capability table"),
            CapIssue::Unavailable { capability, reason } => match reason {
                Some(reason) => format!("capability {capability:?} is unavailable: {reason}"),
                None => format!("capability {capability:?} is unavailable"),
            },
            CapIssue::Version { capability, required } => {
                format!("capability {capability:?} was written against {required}, which the runtime SDK does not satisfy")
            }
        }
    }
}

/// Check every declared capability of a skill against the runtime table (read-only) and the
/// runtime SDK version (for capability version bounds).
fn capability_issues(meta: &SkillMeta, table: &CapabilityTable, runtime_sdk: &str) -> Vec<CapIssue> {
    let mut issues = Vec::new();
    for declared in &meta.required_capabilities {
        let Some(id) = capability_id_of(&declared.id) else {
            issues.push(CapIssue::NotReported { capability: declared.id.clone() });
            continue;
        };
        match table.get(id) {
            Some(capability) if capability.available => {
                if let Some(spec) = &declared.version {
                    match (Range::parse(spec), Version::parse(runtime_sdk)) {
                        (Ok(range), Some(version)) if !range.matches(&version) => {
                            issues.push(CapIssue::Version { capability: declared.id.clone(), required: spec.clone() });
                        }
                        (Err(_), _) | (_, None) => {
                            // An unparseable bound or runtime version cannot confirm the skill:
                            // refuse instead of guessing (the same posture as `sdk_rejection`).
                            issues.push(CapIssue::Version { capability: declared.id.clone(), required: spec.clone() });
                        }
                        _ => {}
                    }
                }
            }
            Some(capability) => issues.push(CapIssue::Unavailable { capability: declared.id.clone(), reason: capability.reason.clone() }),
            None => issues.push(CapIssue::NotReported { capability: declared.id.clone() }),
        }
    }
    issues
}

/// Map a declared capability id to the contracts' typed [`CapabilityId`]. The enum serialises
/// its variants as snake_case strings, so the mapping goes through serde and stays in sync; an id
/// the table cannot report (for example a free-form `sdk.edit_plan`) is `None` — the harness
/// never invents a capability the runtime does not name.
fn capability_id_of(text: &str) -> Option<CapabilityId> {
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
        return None;
    }
    serde_json::from_str(&format!("\"{text}\"")).ok()
}

/// Lowercased alphanumeric tokens of the task query (2+ characters each).
fn query_tokens(query: Option<&str>) -> Vec<String> {
    query.map(|q| q.split(|c: char| !c.is_alphanumeric()).filter(|t| t.len() >= 2).map(|t| t.to_lowercase()).collect()).unwrap_or_default()
}

/// A skill matches the query when any token appears in its summary, summary line, applicability,
/// intent or outputs (case-insensitive). No tokens means no filter.
fn query_matches(entry: &IndexEntry, tokens: &[String]) -> bool {
    if tokens.is_empty() {
        return true;
    }
    let haystack = format!("{} {} {} {} {}", entry.meta.summary, entry.summary_line, entry.meta.applicability, entry.meta.intent, entry.meta.outputs.join(" "))
        .to_lowercase();
    tokens.iter().any(|token| haystack.contains(token.as_str()))
}

/// What stage 2 needs to know about the runtime it locks against (framework §3, Compatibility).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolveContext<'a> {
    /// The runtime's capability report (read-only availability check).
    pub capabilities: &'a CapabilityTable,
    /// The runtime SDK version, for example `"0.26.0"`.
    pub sdk_version: &'a str,
    /// The host extensions the host actually provides.
    pub host_extensions: &'a [String],
    /// Named inputs the task itself provides, for example `["media.audio"]`.
    pub provided_inputs: &'a [String],
    /// Preconditions the runtime has confirmed, for example `["project.open"]`.
    pub confirmed_preconditions: &'a [String],
}

/// The serializable lock: every selected skill and transitive dependency, pinned by version,
/// source, content digest and (when the sources are in Git) an immutable revision. Rebuilt tasks
/// and later loads verify the pin, so an upgrade or rollback of the skill sources cannot change
/// what a locked task runs (D05-02 acceptance, framework §3 Versioning).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillLockfile {
    /// The index root the lock was resolved from (for working-tree pins).
    pub root: String,
    /// The runtime SDK version at lock time.
    pub sdk_version: String,
    /// The Git `HEAD` revision at lock time, when the sources are in a repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_rev: Option<String>,
    /// The locked closure in deterministic order: selections first (in selection order), then
    /// dependencies in the order they were resolved.
    pub locked: Vec<LockedSkill>,
    /// Explicit, non-silent degradation notices: optional host extensions the host does not
    /// provide (framework §3: 宿主不支持某项扩展时显式降级或拒绝).
    pub degradations: Vec<Degradation>,
    /// Bytes actually read for the locked closure: each `SKILL.md` file plus its assets.
    pub loaded_body_bytes: usize,
    /// Bytes of unselected skills loaded — **0 by construction**: the resolver reads only the
    /// selected closure. Recorded for audit, asserted by the D05-02 tests.
    pub unselected_body_bytes_loaded: usize,
}

/// One locked skill: the pin and what was loaded for it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LockedSkill {
    pub namespace: String,
    pub id: String,
    pub version: String,
    pub source: String,
    /// The lifecycle status at lock time. Recorded for audit; a historical pin load does not
    /// re-check it (a retired skill stays loadable through its lock — mode 4).
    pub status: Status,
    /// Whether this skill was explicitly selected or pulled in as a dependency.
    pub role: LockRole,
    /// The skill's declared outputs at lock time: a compiled plan (D05-04) may only exercise an
    /// output the locked skill declares, so the lock carries the declarations it gates.
    pub outputs: Vec<String>,
    /// Where the exact locked bytes live.
    pub pin: ContentPin,
    /// `sha256:<hex>` of the `SKILL.md` file the lock verified.
    pub content_digest: String,
    /// Bytes read for the `SKILL.md` file itself.
    pub file_bytes: usize,
    /// The skill's sibling assets, loaded and digested at lock time.
    pub assets: Vec<LockedAsset>,
}

/// Selected vs pulled in by a dependency.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockRole {
    Selected,
    Dependency,
}

/// The immutable location of a locked skill's content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentPin {
    /// `git show <rev>:<path>` in `repo` returns exactly the locked bytes: the pin survives any
    /// later upgrade, rollback or working-tree edit of the sources.
    Git { repo: String, rev: String, path: String },
    /// A working-tree file (the index root was outside Git, or the file was not committed when
    /// locked): every later load re-verifies the recorded digest and refuses on any change.
    File { path: String },
}

/// One loaded asset of a locked skill: path, size and content digest at lock time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedAsset {
    pub path: String,
    pub bytes: usize,
    pub content_digest: String,
}

/// An explicit degradation notice: an optional host extension the host does not provide. The
/// skill still locks, but the lockfile says so — degradation is never silent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Degradation {
    pub namespace: String,
    pub id: String,
    pub version: String,
    /// The extension without its `?` marker.
    pub extension: String,
    /// What the caller must know: the skill runs without this extension, and what that costs.
    pub notice: String,
}

/// The content a pin resolves to: the parsed skill plus the exact verified bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct LockedContent {
    /// The parsed skill (metadata, summary line, byte counts).
    pub skill: Skill,
    /// The exact pinned file content, digest-verified against the lock.
    pub content: String,
    /// The verified `sha256:<hex>` digest, equal to the locked skill's `content_digest`.
    pub content_digest: String,
}

impl SkillLockfile {
    /// Resolve one locked skill's pin **later** — after skill upgrades, rollbacks or working-tree
    /// edits — and verify the recorded digest and version. This is how an old locked task still
    /// finds its exact original content (D05-02 acceptance). A retired status does not block it.
    pub fn load_locked_content(&self, item: &LockedSkill) -> Result<LockedContent, ResolveError> {
        let bytes = match &item.pin {
            ContentPin::Git { repo, rev, path } => read_pinned(Path::new(repo), rev, path)?,
            ContentPin::File { path } => {
                std::fs::read(Path::new(&self.root).join(path)).map_err(|e| crate::index::IndexError::Read { path: path.clone(), reason: e.to_string() })?
            }
        };
        let found = content_digest(&bytes);
        if found != item.content_digest {
            return Err(ResolveError::DigestMismatch {
                namespace: item.namespace.clone(),
                id: item.id.clone(),
                version: item.version.clone(),
                expected: item.content_digest.clone(),
                found,
            });
        }
        let content = String::from_utf8(bytes).map_err(|_| crate::index::IndexError::NotUtf8 { path: item.id.clone() })?;
        let skill = parse_skill(&content)?;
        if skill.meta.version != item.version {
            return Err(ResolveError::PinVersionMismatch {
                namespace: item.namespace.clone(),
                id: item.id.clone(),
                expected: item.version.clone(),
                found: skill.meta.version,
            });
        }
        Ok(LockedContent { skill, content, content_digest: found })
    }

    /// Resolve every locked skill's pin, in lock order.
    pub fn load_all_contents(&self) -> Result<Vec<LockedContent>, ResolveError> {
        self.locked.iter().map(|item| self.load_locked_content(item)).collect()
    }
}

/// Why resolution refused, in the six required modes plus the data errors they rest on. Every
/// variant names the skills and ranges involved — a refusal the caller can act on.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    /// Mode 4: a retired skill is refused for new selection; a historical lockfile pin still
    /// loads it ([`SkillLockfile::load_locked_content`] does not check status).
    #[error("skill {namespace}/{id} ({origin} {version}) is retired: refused for new selection; a historical lockfile pin can still load it")]
    RetiredSkill { namespace: String, id: String, origin: String, version: String },
    /// Mode 1: a dependency is not in the index at all.
    #[error("dependency {namespace}/{id} required by {required_by} is not in the index")]
    MissingDependency { namespace: String, id: String, required_by: String },
    /// Mode 2: the dependency graph closes on itself; the cycle is named node by node.
    #[error("cyclic dependency: {}", cycle.join(" -> "))]
    CyclicDependency { cycle: Vec<String> },
    /// Mode 3: two constraints on one skill cannot both hold; both ranges and who required them
    /// are named. The fields are boxed: the conflict message is the largest payload the resolver
    /// answers with, and the error type stays small for the common paths.
    #[error("version conflict for {namespace}/{id}: {required_by} requires {required}, but {locked_by} locked {locked} under {locked_range}")]
    VersionConflict {
        namespace: Box<str>,
        id: Box<str>,
        required: Box<str>,
        required_by: Box<str>,
        locked: Box<str>,
        locked_range: Box<str>,
        locked_by: Box<str>,
    },
    /// Mode 3 (no candidate): the range matches nothing that is indexed.
    #[error("no version of {namespace}/{id} satisfies {required} (available: {})", available.join(", "))]
    NoSatisfyingVersion { namespace: String, id: String, required: String, available: Vec<String> },
    /// A range specification is not a supported form; the resolver refuses instead of guessing.
    #[error("version constraint {spec:?} cannot be parsed: {reason}")]
    InvalidConstraint { spec: String, reason: String },
    /// Mode 5: the runtime SDK does not satisfy the skill's declared constraint.
    #[error("runtime SDK {runtime} does not satisfy {namespace}/{id} {version} sdk constraint {required}")]
    SdkIncompatible { namespace: String, id: String, version: String, required: String, runtime: String },
    /// Mode 6 (required): the host does not provide an extension the skill requires.
    #[error("{namespace}/{id} {version} requires host extension {extension}, which the host does not provide")]
    MissingHostExtension { namespace: String, id: String, version: String, extension: String },
    /// A declared capability is not reported available by the runtime table (read-only check).
    #[error("capability {capability} required by {namespace}/{id} is not available in the runtime capability table")]
    CapabilityUnavailable { capability: String, namespace: String, id: String },
    /// A capability's version bound is not satisfied by the runtime SDK version.
    #[error("capability {capability} required by {namespace}/{id} was written against {required}, which runtime SDK {runtime} does not satisfy")]
    CapabilityVersionMismatch { capability: String, namespace: String, id: String, required: String, runtime: String },
    /// A precondition the runtime has not confirmed.
    #[error("precondition {precondition} required by {namespace}/{id} is not confirmed by the runtime")]
    UnmetPrecondition { precondition: String, namespace: String, id: String },
    /// An input neither the task provides nor any locked skill's outputs produces.
    #[error("input {input} required by {namespace}/{id} is provided by neither the task nor any locked skill's outputs")]
    UnproducibleInput { input: String, namespace: String, id: String },
    /// An explicitly selected skill is not in the index.
    #[error("selected skill {namespace}/{id} ({origin}) is not in the index")]
    UnknownSelection { namespace: String, id: String, origin: String },
    /// A skill's version string is not a parseable semantic version, so no range can judge it.
    #[error("version {version} of {namespace}/{id} is not a parseable semantic version")]
    UnparseableVersion { namespace: String, id: String, version: String },
    /// The working tree drifted from the index between rebuild and lock: the lock refuses rather
    /// than pinning bytes it cannot account for.
    #[error("index is stale: {path} changed since the index was rebuilt (digest {expected} -> {found}); rebuild the index")]
    IndexStale { path: String, expected: String, found: String },
    /// A pin's bytes no longer match the locked digest: the lock was tampered with or the pinned
    /// location changed underneath it.
    #[error("locked content of {namespace}/{id} {version} does not match its pin: digest {expected} -> {found}")]
    DigestMismatch { namespace: String, id: String, version: String, expected: String, found: String },
    /// A pin resolves, but to a different version than the lock records.
    #[error("pinned content of {namespace}/{id} is version {found}, but the lock pins {expected}")]
    PinVersionMismatch { namespace: String, id: String, expected: String, found: String },
    /// The content behind a pin does not parse as a skill (its digest matched a file that was
    /// parseable at index time, so this means the pin's bytes are not the indexed skill).
    #[error("the locked content does not parse as a skill: {0}")]
    SkillParse(#[from] crate::SkillError),
    /// An index or Git operation failed.
    #[error(transparent)]
    Index(#[from] crate::index::IndexError),
}

/// `(namespace, id, source)`: the full identity of a locked skill.
type SkillIdent = (String, String, String);

/// One skill locked so far, with the constraints that pulled it in (for conflict messages).
struct Locked {
    key: SkillKey,
    version: Version,
    constraints: Vec<(String, String)>,
}

/// The resolution state: the index, the runtime context, the locked closure in deterministic
/// order, the DFS stack for cycle detection, and the degradation notices collected so far.
struct Resolver<'a> {
    index: &'a SkillIndex,
    ctx: &'a ResolveContext<'a>,
    locked: BTreeMap<SkillIdent, Locked>,
    order: Vec<SkillIdent>,
    stack: Vec<(String, String)>,
    degradations: Vec<Degradation>,
}

/// Stage 2: resolve the selected skills with their transitive dependencies, evaluate every
/// constraint against the runtime context, load **only the locked closure's** bodies and assets,
/// and produce the lockfile. Unselected skills are never read: the lockfile's
/// `unselected_body_bytes_loaded` is 0 by construction.
pub fn resolve_and_lock(index: &SkillIndex, selected_keys: &[SkillKey], ctx: &ResolveContext) -> Result<SkillLockfile, ResolveError> {
    let mut resolver = Resolver::new(index, ctx);
    for key in selected_keys {
        resolver.lock_selection(key)?;
    }
    resolver.check_policies()?;
    resolver.materialize()
}

impl<'a> Resolver<'a> {
    fn new(index: &'a SkillIndex, ctx: &'a ResolveContext<'a>) -> Self {
        Resolver { index, ctx, locked: BTreeMap::new(), order: Vec::new(), stack: Vec::new(), degradations: Vec::new() }
    }

    /// Lock one explicitly selected skill (exact registry key). A selection whose key is not in
    /// the index but whose (namespace, id, source) exists as a **retired** entry is refused as
    /// retired — mode 4's refusal, not an unknown-skill error: the lifecycle moved under the
    /// selection, and the caller must hear that.
    fn lock_selection(&mut self, key: &SkillKey) -> Result<(), ResolveError> {
        if let Some(entry) = self.index.get(key) {
            return self.lock_node(entry, ("*".to_string(), "selection".to_string()));
        }
        let retired = self.index.find_versions(&key.namespace, &key.id).into_iter().find(|e| e.meta.source == key.source && e.meta.status == Status::Retired);
        match retired {
            Some(entry) => Err(self.retired_error(entry)),
            None => Err(ResolveError::UnknownSelection { namespace: key.namespace.clone(), id: key.id.clone(), origin: key.source.clone() }),
        }
    }

    /// Lock one entry (selection or dependency), then its dependencies depth-first.
    fn lock_node(&mut self, entry: &IndexEntry, constraint: (String, String)) -> Result<(), ResolveError> {
        let ident: SkillIdent = (entry.meta.namespace.clone(), entry.meta.id.clone(), entry.meta.source.clone());
        if self.locked.contains_key(&ident) {
            return Ok(());
        }
        if entry.meta.status == Status::Retired {
            return Err(self.retired_error(entry));
        }
        let sdk_issue = entry.meta.sdk_version.as_deref().and_then(|spec| sdk_rejection(&entry.meta, self.ctx.sdk_version).map(|_| spec.to_string()));
        if let Some(required) = sdk_issue {
            return Err(ResolveError::SdkIncompatible {
                namespace: entry.meta.namespace.clone(),
                id: entry.meta.id.clone(),
                version: entry.meta.version.clone(),
                required,
                runtime: self.ctx.sdk_version.to_string(),
            });
        }
        let version = Version::parse(&entry.meta.version).ok_or_else(|| ResolveError::UnparseableVersion {
            namespace: entry.meta.namespace.clone(),
            id: entry.meta.id.clone(),
            version: entry.meta.version.clone(),
        })?;
        self.locked.insert(ident.clone(), Locked { key: entry.key.clone(), version, constraints: vec![constraint] });
        self.order.push(ident.clone());

        let mut deps: Vec<&Dependency> = entry.meta.dependencies.iter().collect();
        deps.sort_by(|a, b| (&a.namespace, &a.id, &a.version).cmp(&(&b.namespace, &b.id, &b.version)));
        self.stack.push((entry.meta.namespace.clone(), entry.meta.id.clone()));
        for dep in deps {
            self.resolve_dependency(dep)?;
        }
        self.stack.pop();
        Ok(())
    }

    fn retired_error(&self, entry: &IndexEntry) -> ResolveError {
        ResolveError::RetiredSkill {
            namespace: entry.meta.namespace.clone(),
            id: entry.meta.id.clone(),
            origin: entry.meta.source.clone(),
            version: entry.meta.version.clone(),
        }
    }

    /// Resolve one dependency edge: range check against what is already locked, candidate
    /// selection among same-named sources, cycle refusal, then recurse.
    fn resolve_dependency(&mut self, dep: &Dependency) -> Result<(), ResolveError> {
        let range = Range::parse(&dep.version).map_err(|reason| ResolveError::InvalidConstraint { spec: dep.version.clone(), reason })?;
        let required_by = self.current_required_by();
        let candidates = self.index.find_versions(&dep.namespace, &dep.id);
        if candidates.is_empty() {
            return Err(ResolveError::MissingDependency { namespace: dep.namespace.clone(), id: dep.id.clone(), required_by });
        }
        // A dependency back onto an ancestor of the current DFS path is a cycle, even when an
        // already-locked skill could satisfy it: the dependency graph must stay acyclic.
        if let Some(start) = self.stack.iter().position(|(ns, id)| ns == &dep.namespace && id == &dep.id) {
            let mut cycle: Vec<String> = self.stack[start..].iter().map(|(ns, id)| format!("{ns}/{id}")).collect();
            cycle.push(format!("{}/{}", dep.namespace, dep.id));
            return Err(ResolveError::CyclicDependency { cycle });
        }
        let live: Vec<&IndexEntry> = candidates.iter().copied().filter(|e| e.meta.status != Status::Retired).collect();
        if live.is_empty() {
            return Err(self.retired_error(candidates[0]));
        }
        // An already-locked skill of the same (namespace, id) that satisfies the range fulfils
        // the dependency; record the constraint for later conflict messages.
        let satisfied = self
            .locked
            .keys()
            .filter(|(ns, id, _)| ns == &dep.namespace && id == &dep.id)
            .find(|ident| self.locked.get(ident).is_some_and(|locked| range.matches(&locked.version)))
            .cloned();
        if let Some(ident) = satisfied {
            if let Some(locked) = self.locked.get_mut(&ident) {
                locked.constraints.push((dep.version.clone(), required_by));
            }
            return Ok(());
        }
        let mut satisfying: Vec<&IndexEntry> = live.iter().copied().filter(|e| Version::parse(&e.meta.version).is_some_and(|v| range.matches(&v))).collect();
        if satisfying.is_empty() {
            // Same (namespace, id) locked by another constraint this range contradicts: name both.
            let conflicting = self.locked.keys().find(|(ns, id, _)| ns == &dep.namespace && id == &dep.id).cloned();
            if let Some(locked) = conflicting.and_then(|ident| self.locked.get(&ident)) {
                let (locked_range, locked_by) = locked.constraints.first().cloned().unwrap_or_else(|| ("*".to_string(), "selection".to_string()));
                return Err(ResolveError::VersionConflict {
                    namespace: dep.namespace.clone().into(),
                    id: dep.id.clone().into(),
                    required: dep.version.clone().into(),
                    required_by: required_by.into(),
                    locked: locked.version.to_string().into(),
                    locked_range: locked_range.into(),
                    locked_by: locked_by.into(),
                });
            }
            let available: Vec<String> = live.iter().map(|e| e.meta.version.clone()).collect();
            return Err(ResolveError::NoSatisfyingVersion { namespace: dep.namespace.clone(), id: dep.id.clone(), required: dep.version.clone(), available });
        }
        // Deterministic pick: highest version, then source, then path.
        satisfying.sort_by(|a, b| {
            let va = Version::parse(&a.meta.version);
            let vb = Version::parse(&b.meta.version);
            vb.cmp(&va).then_with(|| a.meta.source.cmp(&b.meta.source)).then_with(|| a.path.cmp(&b.path))
        });
        let chosen = satisfying[0];
        let required_by = self.current_required_by();
        self.lock_node(chosen, (dep.version.clone(), required_by))
    }

    /// The "required by" label of the skill whose dependencies are being resolved: the top of
    /// the DFS stack (the parent), or `selection` at the top level.
    fn current_required_by(&self) -> String {
        match self.stack.last() {
            Some((ns, id)) => format!("{ns}/{id}"),
            None => "selection".to_string(),
        }
    }

    /// Preconditions, host extensions (required → refusal, optional → explicit degradation),
    /// combined capability requirements and I/O compatibility across the whole locked closure.
    fn check_policies(&mut self) -> Result<(), ResolveError> {
        // I/O: the union of every locked skill's outputs.
        let mut outputs: Vec<String> = Vec::new();
        for ident in &self.order {
            if let Some(entry) = self.locked.get(ident).and_then(|locked| self.index.get(&locked.key)) {
                outputs.extend(entry.meta.outputs.iter().cloned());
            }
        }
        for ident in &self.order {
            let Some(entry) = self.locked.get(ident).and_then(|locked| self.index.get(&locked.key)) else { continue };
            let meta = &entry.meta;
            for precondition in &meta.preconditions {
                if !self.ctx.confirmed_preconditions.contains(precondition) {
                    return Err(ResolveError::UnmetPrecondition { precondition: precondition.clone(), namespace: meta.namespace.clone(), id: meta.id.clone() });
                }
            }
            for extension in &meta.host_extensions {
                let (optional, name) = match extension.strip_prefix('?') {
                    Some(name) => (true, name),
                    None => (false, extension.as_str()),
                };
                if self.ctx.host_extensions.iter().any(|provided| provided == name) {
                    continue;
                }
                if optional {
                    // Recorded as an explicit, non-silent degradation notice (mode 6, optional).
                    self.degradations.push(Degradation {
                        namespace: meta.namespace.clone(),
                        id: meta.id.clone(),
                        version: meta.version.clone(),
                        extension: name.to_string(),
                        notice: format!(
                            "{} {} {} runs without the optional host extension {name:?}: the host does not provide it, so \
                             anything the extension would add is absent (never silently substituted)",
                            meta.namespace, meta.id, meta.version
                        ),
                    });
                } else {
                    return Err(ResolveError::MissingHostExtension {
                        namespace: meta.namespace.clone(),
                        id: meta.id.clone(),
                        version: meta.version.clone(),
                        extension: name.to_string(),
                    });
                }
            }
            if let Some(issue) = capability_issues(meta, self.ctx.capabilities, self.ctx.sdk_version).first().cloned() {
                return Err(match issue {
                    CapIssue::NotReported { capability } | CapIssue::Unavailable { capability, .. } => {
                        ResolveError::CapabilityUnavailable { capability, namespace: meta.namespace.clone(), id: meta.id.clone() }
                    }
                    CapIssue::Version { capability, required } => ResolveError::CapabilityVersionMismatch {
                        capability,
                        namespace: meta.namespace.clone(),
                        id: meta.id.clone(),
                        required,
                        runtime: self.ctx.sdk_version.to_string(),
                    },
                });
            }
            for input in &meta.inputs {
                if !self.ctx.provided_inputs.iter().any(|provided| provided == input) && !outputs.iter().any(|output| output == input) {
                    return Err(ResolveError::UnproducibleInput { input: input.clone(), namespace: meta.namespace.clone(), id: meta.id.clone() });
                }
            }
        }
        Ok(())
    }

    /// Read the locked closure's bodies and assets (only these — never an unselected skill),
    /// verify every digest, choose each pin, and build the lockfile.
    fn materialize(&self) -> Result<SkillLockfile, ResolveError> {
        let mut locked_skills = Vec::new();
        let mut loaded_body_bytes = 0usize;
        for ident in &self.order {
            let Some(locked) = self.locked.get(ident) else { continue };
            let Some(entry) = self.index.get(&locked.key) else { continue };
            let body = self.index.load_body(entry)?;
            let found = content_digest(body.as_bytes());
            if found != entry.content_digest {
                return Err(ResolveError::IndexStale { path: entry.path.clone(), expected: entry.content_digest.clone(), found });
            }
            // A Git pin is chosen only when the committed revision holds exactly the indexed
            // bytes; an uncommitted or drifted working tree falls back to the digest-verified
            // file pin (a lock never claims immutability it does not have).
            let pin = match &entry.git {
                Some(git) => match read_pinned(Path::new(&git.repo), &git.rev, &git.path) {
                    Ok(pinned) if content_digest(&pinned) == entry.content_digest => {
                        ContentPin::Git { repo: git.repo.clone(), rev: git.rev.clone(), path: git.path.clone() }
                    }
                    _ => ContentPin::File { path: entry.path.clone() },
                },
                None => ContentPin::File { path: entry.path.clone() },
            };
            let mut assets = Vec::new();
            for asset in &entry.assets {
                let bytes = self.index.load_asset(asset)?;
                loaded_body_bytes += bytes.len();
                assets.push(LockedAsset { path: asset.path.clone(), bytes: bytes.len(), content_digest: content_digest(&bytes) });
            }
            loaded_body_bytes += body.len();
            let role = if locked.constraints.iter().any(|(_, by)| by == "selection") { LockRole::Selected } else { LockRole::Dependency };
            locked_skills.push(LockedSkill {
                namespace: entry.meta.namespace.clone(),
                id: entry.meta.id.clone(),
                version: entry.meta.version.clone(),
                source: entry.meta.source.clone(),
                status: entry.meta.status,
                role,
                outputs: entry.meta.outputs.clone(),
                pin,
                content_digest: entry.content_digest.clone(),
                file_bytes: body.len(),
                assets,
            });
        }
        Ok(SkillLockfile {
            root: self.index.root().to_string(),
            sdk_version: self.ctx.sdk_version.to_string(),
            git_rev: self.index.git_rev().map(str::to_string),
            locked: locked_skills,
            degradations: self.degradations.clone(),
            loaded_body_bytes,
            unselected_body_bytes_loaded: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_ids_map_through_their_serde_names() {
        assert!(capability_id_of("apply").is_some());
        assert!(capability_id_of("batch_read").is_some());
        assert!(capability_id_of("sdk.edit_plan").is_none(), "a free-form id the table cannot report");
        assert!(capability_id_of("").is_none());
    }

    #[test]
    fn query_tokens_split_on_non_alphanumerics() {
        assert_eq!(query_tokens(Some("Title Card, fade-in!")), vec!["title", "card", "fade", "in"]);
        assert_eq!(query_tokens(None), Vec::<String>::new());
        assert_eq!(query_tokens(Some("a x")), Vec::<String>::new(), "single characters are not tokens");
    }
}
