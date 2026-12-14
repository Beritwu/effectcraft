//! The local skill index for D05-02 (H1): rebuilt from a local directory or a local Git
//! repository of `SKILL.md` files, with the body text left **unloaded** in stage 1.
//!
//! Framework §3 (Versioning, Index/Retrieval) requires that skill sources are managed with Git,
//! that an index is rebuilt from local files, and that an upgrade or rollback of the sources never
//! disturbs a task already under way. This module provides:
//!
//! * [`SkillIndex::rebuild_dir`] — walk a directory for `SKILL.md` files (deterministic order,
//!   symlinks skipped), parse each with [`crate::parse_skill`], and record per entry: the metadata,
//!   the one-line summary, the exact `body_bytes` and `summary_bytes`, the whole-file content
//!   digest ([`crate::digest::content_digest`], `sha256:<hex>`), and the sibling assets of the
//!   skill directory. **The body text is never held here**: retrieval returns summaries only, and
//!   a body is read on demand ([`SkillIndex::load_body`]) only when a skill is selected.
//! * Git provenance — when the index root sits inside a Git repository, every entry records the
//!   repository toplevel, the `HEAD` revision at rebuild time (`git_rev`) and its path relative to
//!   the toplevel, so a lock can pin immutable history.
//! * [`read_pinned`] — `git show <rev>:<path>`: load the exact bytes a pinned revision holds, so
//!   an old locked task still resolves its original content after the sources are upgraded or
//!   rolled back (D05-02 acceptance: 升级或回退后重建索引，旧任务仍能定位原内容).
//!
//! Git is reached through the `git` command line (the workspace forbids new third-party crates, so
//! there is no libgit2): every call drops stdin ([`std::process::Stdio::null`]) before reading
//! output, and revisions/paths taken from data are validated before they reach the command line.
//! A directory that is not inside a repository (or where `git` cannot run) simply indexes without
//! provenance — entries then pin by working-tree path plus content digest.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::digest::content_digest;
use crate::{Dependency, Kind, Rejection, SkillKey, SkillMeta, Status, parse_skill};

/// Where an indexed skill file sits in Git history: the repository toplevel, the revision `HEAD`
/// pointed at when the index was rebuilt, and the file's path relative to the toplevel.
/// `git show <rev>:<path>` returns exactly the bytes the index digested, which is what makes a
/// lockfile pin immutable across upgrades and rollbacks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitProvenance {
    /// The repository toplevel (absolute path).
    pub repo: String,
    /// The commit the index was rebuilt at.
    pub rev: String,
    /// The `SKILL.md` path relative to the toplevel (slash separators).
    pub path: String,
}

/// One sibling file of a skill (the framework's `references/`, `assets/`, `scripts/` layout):
/// recorded by path and size at index time, read only when the skill is selected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetEntry {
    /// Path relative to the index root (slash separators).
    pub path: String,
    /// Path relative to the Git toplevel, when the index root is inside a repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_path: Option<String>,
    /// File size in bytes.
    pub bytes: usize,
}

/// One skill as the index holds it: metadata and byte counts, the body left unloaded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IndexEntry {
    /// The registry key (namespace, id, source, status): same-named skills from different sources
    /// stay distinct entries, exactly as in the D05-01 [`crate::Registry`].
    pub key: SkillKey,
    /// The parsed `skill-metadata` block.
    pub meta: SkillMeta,
    /// One-line description from the Markdown body.
    pub summary_line: String,
    /// Byte length of the Markdown body (the fenced metadata block excluded). Counted at index
    /// time; the text itself is not held and never enters a retrieval summary.
    pub body_bytes: usize,
    /// Exact byte length of the stage-1 summary payload ([`SkillSummary`] as JSON): the context
    /// overhead selecting this skill costs before any body is read (framework §5, H1: 记录…上下文开销).
    pub summary_bytes: usize,
    /// The `SKILL.md` path relative to the index root (slash separators).
    pub path: String,
    /// Git provenance when the index root is inside a repository with at least one commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitProvenance>,
    /// Content digest of the whole `SKILL.md` file at index time: `sha256:<lowercase hex>`.
    pub content_digest: String,
    /// Sibling files of the skill directory (nested `SKILL.md` files are their own entries and
    /// are excluded), sorted by path.
    pub assets: Vec<AssetEntry>,
}

impl IndexEntry {
    /// The stage-1 summary payload: everything a caller may see before selecting the skill.
    /// Deliberately contains no body text — only metadata, counts and the digest.
    pub fn summary(&self) -> SkillSummary {
        SkillSummary {
            namespace: self.meta.namespace.clone(),
            id: self.meta.id.clone(),
            version: self.meta.version.clone(),
            status: self.meta.status,
            kind: self.meta.kind,
            source: self.meta.source.clone(),
            summary: self.meta.summary.clone(),
            summary_line: self.summary_line.clone(),
            required_capabilities: self.meta.required_capabilities.iter().map(|c| c.id.clone()).collect(),
            dependencies: self.meta.dependencies.clone(),
            sdk_version: self.meta.sdk_version.clone(),
            host_extensions: self.meta.host_extensions.clone(),
            inputs: self.meta.inputs.clone(),
            preconditions: self.meta.preconditions.clone(),
            media_conditions: self.meta.media_conditions.clone(),
            body_bytes: self.body_bytes,
            content_digest: self.content_digest.clone(),
        }
    }
}

/// The compact stage-1 payload retrieval returns for one skill (framework §3, Index/Retrieval:
/// 先返回少量摘要，再读取相关正文和资源). Serialises to JSON; its exact length is the entry's
/// [`IndexEntry::summary_bytes`], the context overhead the retrieval report accounts for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkillSummary {
    pub namespace: String,
    pub id: String,
    pub version: String,
    pub status: Status,
    pub kind: Kind,
    pub source: String,
    /// The metadata `summary` line.
    pub summary: String,
    /// The one-line description from the body.
    pub summary_line: String,
    /// Declared capability ids (a declaration, never a grant).
    pub required_capabilities: Vec<String>,
    /// Declared skill dependencies with their version ranges.
    pub dependencies: Vec<Dependency>,
    /// The SDK version constraint the skill was written against, when declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk_version: Option<String>,
    /// Host extensions in use; `?`-prefixed entries are optional.
    pub host_extensions: Vec<String>,
    /// Named inputs the skill consumes.
    pub inputs: Vec<String>,
    /// Preconditions the runtime must confirm.
    pub preconditions: Vec<String>,
    /// Media conditions the skill applies to.
    pub media_conditions: Vec<String>,
    /// Body size that stays **unloaded** until selection.
    pub body_bytes: usize,
    /// `sha256:<hex>` of the whole `SKILL.md` at index time.
    pub content_digest: String,
}

/// Why an index operation failed: I/O, a `git` invocation, or data that cannot name a revision.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IndexError {
    /// A file or directory could not be read.
    #[error("cannot read {path}: {reason}")]
    Read { path: String, reason: String },
    /// A file exists but is not valid UTF-8 (a `SKILL.md` is text by definition).
    #[error("{path} is not valid UTF-8")]
    NotUtf8 { path: String },
    /// A `git` invocation failed or could not start; the stderr text is kept for the report.
    #[error("git {args} in {cwd} failed: {stderr}")]
    Git { args: String, cwd: String, stderr: String },
    /// A revision taken from data is not a plain hexadecimal commit id.
    #[error("revision {rev:?} is not a usable git revision: {reason}")]
    BadRevision { rev: String, reason: String },
    /// A path taken from data could escape its repository or confuse the command line.
    #[error("path {path:?} is not a usable in-repository path: {reason}")]
    BadPath { path: String, reason: String },
}

/// The skill index: every [`IndexEntry`] rebuilt from one directory, sorted by key. Serialized as
/// plain data (a lockfile may embed one), rebuilt from source at any time.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillIndex {
    /// The directory the index was rebuilt from (canonicalized).
    root: String,
    /// The Git repository toplevel, when the root is inside one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repo: Option<String>,
    /// The `HEAD` revision at rebuild time, when the repository has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    git_rev: Option<String>,
    entries: Vec<IndexEntry>,
    /// Files the rebuild looked at but did not index, each with its reason (parse refusals,
    /// unreadable files, duplicate keys) — recorded, never dropped silently.
    rejections: Vec<Rejection>,
}

impl SkillIndex {
    /// Rebuild the index from `root`: every `SKILL.md` under it (recursively, deterministic
    /// order, symlinks skipped), with Git provenance when `root` is inside a repository.
    ///
    /// A file that cannot be parsed is a *rejection*, not an error — the index keeps going and
    /// reports why, exactly like [`crate::Registry::rebuild`]. Only infrastructure failures (an
    /// unreadable root, an unexpected I/O error while walking) are [`IndexError`]s.
    pub fn rebuild_dir(root: &Path) -> Result<SkillIndex, IndexError> {
        let root = root.canonicalize().map_err(|e| IndexError::Read { path: root.display().to_string(), reason: e.to_string() })?;
        let repo = detect_repo(&root);
        let git_rev = repo.as_deref().and_then(|toplevel| head_rev(Path::new(toplevel)).ok().flatten());

        let mut skill_files = Vec::new();
        collect_skill_files(&root, &mut skill_files)?;
        skill_files.sort();

        let mut entries: Vec<IndexEntry> = Vec::new();
        let mut rejections: Vec<Rejection> = Vec::new();
        let mut seen_keys: BTreeSet<SkillKey> = BTreeSet::new();
        for file in &skill_files {
            let rel = relative_to(&root, file);
            let bytes = match std::fs::read(file) {
                Ok(bytes) => bytes,
                Err(err) => {
                    rejections.push(Rejection { path: rel, reason: format!("unreadable: {err}") });
                    continue;
                }
            };
            let text = match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(_) => {
                    rejections.push(Rejection { path: rel, reason: "not valid UTF-8".to_string() });
                    continue;
                }
            };
            let skill = match parse_skill(&text) {
                Ok(skill) => skill,
                Err(err) => {
                    rejections.push(Rejection { path: rel, reason: err.to_string() });
                    continue;
                }
            };
            let key = skill.meta.identity();
            if !seen_keys.insert(key.clone()) {
                rejections.push(Rejection { path: rel, reason: "a skill with the same namespace, id, source and status is already indexed".to_string() });
                continue;
            }
            let git = match (&repo, &git_rev) {
                (Some(toplevel), Some(rev)) => Some(GitProvenance { repo: toplevel.clone(), rev: rev.clone(), path: relative_to(Path::new(toplevel), file) }),
                _ => None,
            };
            let mut entry = IndexEntry {
                key,
                meta: skill.meta,
                summary_line: skill.summary_line,
                body_bytes: skill.body_bytes,
                summary_bytes: 0, // filled below: the summary's JSON length
                path: rel,
                git,
                content_digest: content_digest(text.as_bytes()),
                assets: Vec::new(),
            };
            entry.assets = collect_assets(&root, repo.as_deref(), file)?;
            entry.summary_bytes = summary_json_len(&entry.summary());
            entries.push(entry);
        }
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        rejections.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(SkillIndex { root: root.display().to_string(), repo, git_rev, entries, rejections })
    }

    /// The directory the index was rebuilt from.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// The Git repository toplevel, when the root is inside one.
    pub fn repo(&self) -> Option<&str> {
        self.repo.as_deref()
    }

    /// The `HEAD` revision at rebuild time, when known.
    pub fn git_rev(&self) -> Option<&str> {
        self.git_rev.as_deref()
    }

    /// Every entry, sorted by key.
    pub fn entries(&self) -> &[IndexEntry] {
        &self.entries
    }

    /// The entry under an exact key.
    pub fn get(&self, key: &SkillKey) -> Option<&IndexEntry> {
        self.entries.iter().find(|e| &e.key == key)
    }

    /// Every entry with this namespace and id (any source, any status), sorted by key: a
    /// dependency addresses `(namespace, id)`, and same-named skills from different sources all
    /// appear so the resolver can apply ranges and report ambiguity.
    pub fn find_versions(&self, namespace: &str, id: &str) -> Vec<&IndexEntry> {
        self.entries.iter().filter(|e| e.meta.namespace == namespace && e.meta.id == id).collect()
    }

    /// Files the rebuild refused, each with its reason.
    pub fn rejections(&self) -> &[Rejection] {
        &self.rejections
    }

    /// Number of indexed entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is indexed.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Load one entry's body **on demand** — only a selected skill (or a dependency of one) may
    /// reach this; retrieval never does. Reads the working-tree file the index was rebuilt from.
    pub fn load_body(&self, entry: &IndexEntry) -> Result<String, IndexError> {
        let path = Path::new(&self.root).join(&entry.path);
        let bytes = std::fs::read(&path).map_err(|e| IndexError::Read { path: path.display().to_string(), reason: e.to_string() })?;
        String::from_utf8(bytes).map_err(|_| IndexError::NotUtf8 { path: entry.path.clone() })
    }

    /// Load one asset's bytes on demand, for a selected skill only.
    pub fn load_asset(&self, asset: &AssetEntry) -> Result<Vec<u8>, IndexError> {
        let path = Path::new(&self.root).join(&asset.path);
        std::fs::read(&path).map_err(|e| IndexError::Read { path: path.display().to_string(), reason: e.to_string() })
    }
}

/// The exact JSON byte length of a stage-1 summary: the context overhead accounting. Serialization
/// of [`SkillSummary`] cannot fail (plain data, no maps, no floats), but the fallback keeps the
/// no-panic rule without hiding a surprise: a summary that will not serialize is counted as 0 and
/// the retrieval report would then under-count, which the byte-accounting tests would catch.
fn summary_json_len(summary: &SkillSummary) -> usize {
    serde_json::to_string(summary).map(|s| s.len()).unwrap_or(0)
}

/// Run `git` with `args` in `cwd`, stdin dropped immediately, and return stdout bytes.
fn git_bytes(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, IndexError> {
    let out = Command::new("git").args(args).current_dir(cwd).stdin(Stdio::null()).output().map_err(|e| IndexError::Git {
        args: args.join(" "),
        cwd: cwd.display().to_string(),
        stderr: e.to_string(),
    })?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(IndexError::Git { args: args.join(" "), cwd: cwd.display().to_string(), stderr: String::from_utf8_lossy(&out.stderr).trim().to_string() })
    }
}

/// The repository toplevel containing `dir`, when there is one (and `git` can run).
fn detect_repo(dir: &Path) -> Option<String> {
    let out = git_bytes(dir, &["rev-parse", "--show-toplevel"]).ok()?;
    let toplevel = String::from_utf8(out).ok()?.trim().to_string();
    if toplevel.is_empty() { None } else { Some(toplevel) }
}

/// The `HEAD` revision of a repository; `Ok(None)` when it has no commit yet (a fresh `git init`),
/// where provenance records the repository but no revision to pin.
fn head_rev(repo: &Path) -> Result<Option<String>, IndexError> {
    match git_bytes(repo, &["rev-parse", "HEAD"]) {
        Ok(out) => Ok(Some(String::from_utf8_lossy(&out).trim().to_string())),
        Err(_) => Ok(None),
    }
}

/// Load the exact bytes `rev:path` holds in `repo` (`git show`), validating both from data first:
/// a revision must be plain hexadecimal and a path must not escape the repository or start with a
/// dash. This is how a locked task resolves its original content after an upgrade or rollback.
pub fn read_pinned(repo: &Path, rev: &str, path: &str) -> Result<Vec<u8>, IndexError> {
    if rev.is_empty() || rev.len() > 64 || !rev.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(IndexError::BadRevision { rev: rev.to_string(), reason: "expected a hexadecimal commit id".to_string() });
    }
    if path.is_empty() || path.starts_with('-') || path.starts_with('/') || path.split('/').any(|part| part == "..") {
        return Err(IndexError::BadPath { path: path.to_string(), reason: "expected an in-repository relative path".to_string() });
    }
    let spec = format!("{rev}:{path}");
    git_bytes(repo, &["show", &spec])
}

/// `path` relative to `base`, with slash separators (the portable form stored in the index).
fn relative_to(base: &Path, path: &Path) -> String {
    path.strip_prefix(base).unwrap_or(path).components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// Recursively collect the real files named `SKILL.md` under `dir` (skipping `.git` and symlinks),
/// in deterministic order.
fn collect_skill_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), IndexError> {
    for (child, is_dir) in list_dir(dir)? {
        let name = file_name_of(&child);
        if name == ".git" {
            continue;
        }
        if is_dir {
            collect_skill_files(&child, out)?;
        } else if name == "SKILL.md" {
            out.push(child);
        }
    }
    Ok(())
}

/// The file name of a path as a String; a path with no file name (impossible for a directory
/// entry, handled without panicking) counts as the empty name.
fn file_name_of(path: &Path) -> String {
    path.file_name().map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// Collect the sibling files of a skill's directory (everything except `SKILL.md` itself and
/// nested `SKILL.md` files, which are their own entries), by path and size.
fn collect_assets(root: &Path, repo: Option<&str>, skill_file: &Path) -> Result<Vec<AssetEntry>, IndexError> {
    let dir = skill_file.parent().unwrap_or(root);
    let mut assets = Vec::new();
    collect_asset_files(root, repo, dir, &mut assets)?;
    assets.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(assets)
}

fn collect_asset_files(root: &Path, repo: Option<&str>, dir: &Path, out: &mut Vec<AssetEntry>) -> Result<(), IndexError> {
    for (child, is_dir) in list_dir(dir)? {
        let name = file_name_of(&child);
        if name == ".git" {
            continue;
        }
        if is_dir {
            collect_asset_files(root, repo, &child, out)?;
        } else if name != "SKILL.md" {
            let bytes = std::fs::metadata(&child).map_err(|e| IndexError::Read { path: child.display().to_string(), reason: e.to_string() })?;
            if !bytes.is_file() {
                continue;
            }
            let git_path = repo.map(|toplevel| relative_to(Path::new(toplevel), &child));
            out.push(AssetEntry { path: relative_to(root, &child), git_path, bytes: bytes.len() as usize });
        }
    }
    Ok(())
}

/// One directory listing as (path, is-real-directory) pairs, sorted by file name, symlinks
/// reported as neither (they are skipped: an indexed skill is a real file of this checkout).
fn list_dir(dir: &Path) -> Result<Vec<(PathBuf, bool)>, IndexError> {
    let read = std::fs::read_dir(dir).map_err(|e| IndexError::Read { path: dir.display().to_string(), reason: e.to_string() })?;
    let mut children = Vec::new();
    for entry in read {
        let entry = entry.map_err(|e| IndexError::Read { path: dir.display().to_string(), reason: e.to_string() })?;
        let file_type = entry.file_type().map_err(|e| IndexError::Read { path: dir.display().to_string(), reason: e.to_string() })?;
        if file_type.is_dir() {
            children.push((entry.path(), true));
        } else if file_type.is_file() {
            children.push((entry.path(), false));
        }
    }
    children.sort_by(|a, b| a.0.file_name().cmp(&b.0.file_name()));
    Ok(children)
}
