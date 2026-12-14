//! Shared fixtures for the D05-02..D05-04 integration tests: `SKILL.md` builders, a real local
//! `git` repository helper, the D00-01 halo session and the runtime capability table.
//!
//! Every session here comes from `effectcraft_engine::Session` over the in-memory D00-01 fixture:
//! no UI, no CLI, no MCP, no automation — the same shut-off the D05-04 acceptance requires.

use std::path::Path;
use std::process::{Command, Stdio};

use effectcraft_contracts::ids::{CompId, LayerId, PropertyUid};
use effectcraft_contracts::ops::Target;
use effectcraft_contracts::refs::{Capability, CapabilityId, CapabilityTable};
use effectcraft_engine::Session;
use effectcraft_host::fixtures::HaloFixture;

/// One `SKILL.md` to build: the identity fields plus extra metadata fields and a body marker.
pub struct SkillSpec {
    pub namespace: String,
    pub id: String,
    pub version: String,
    pub status: String,
    pub source: String,
    pub summary: String,
    /// The Markdown body; tests put an identifiable marker in it to prove bodies stay unloaded.
    pub body: String,
    /// Extra metadata fields merged into the block (dependencies, capabilities, sdk_version, …).
    pub extra: serde_json::Value,
}

impl SkillSpec {
    /// A minimal candidate technique skill from `source`.
    pub fn new(namespace: &str, id: &str, version: &str, source: &str) -> SkillSpec {
        SkillSpec {
            namespace: namespace.to_string(),
            id: id.to_string(),
            version: version.to_string(),
            status: "candidate".to_string(),
            source: source.to_string(),
            summary: format!("test skill {id}"),
            body: format!("TEST SAMPLE body for {id} — marker BODY-{id}-{version}."),
            extra: serde_json::json!({}),
        }
    }

    /// The `SKILL.md` document: frontmatter description, body, fenced `skill-metadata` block.
    pub fn doc(&self) -> String {
        let mut meta = serde_json::json!({
            "schema": 1,
            "namespace": self.namespace,
            "id": self.id,
            "version": self.version,
            "summary": self.summary,
            "kind": "production_technique",
            "status": self.status,
            "source": self.source,
            "license": "MIT OR Apache-2.0",
            "applicability": "Only inside the harness integration tests.",
            "missing_input_handling": "Stop and report the missing input.",
            "intent": "Prove the harness behaviour under test.",
            "outputs": [],
            "acceptance": "The harness test asserts on the lockfile and reports.",
        });
        if let serde_json::Value::Object(extra) = &self.extra {
            for (key, value) in extra {
                meta[key] = value.clone();
            }
        }
        format!(
            "---\nname: {}\ndescription: TEST SAMPLE — {}\n---\n\n# {}\n\n{}\n\n```skill-metadata\n{}\n```\n",
            self.id,
            self.summary,
            self.id,
            self.body,
            serde_json::to_string_pretty(&meta).expect("plain data serialises")
        )
    }
}

/// Write a `SKILL.md` document at `rel` under `root`, creating the directories.
pub fn write_skill(root: &Path, rel: &str, spec: &SkillSpec) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("a file has a parent directory")).expect("directories are created");
    std::fs::write(path, spec.doc()).expect("the skill file is written");
}

/// Run `git` in `dir` with stdin dropped immediately; a failure fails the test with the stderr.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("git output is UTF-8")
}

/// Stage everything and commit in `dir` with a fixed identity; returns the new `HEAD`.
pub fn git_commit(dir: &Path, message: &str) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["-c", "user.name=harness", "-c", "user.email=harness@example.invalid", "commit", "-q", "-m", message]);
    git(dir, &["rev-parse", "HEAD"]).trim().to_string()
}

/// A fully wired headless session over the D00-01 halo fixture (in-memory: no files, no ffmpeg).
pub fn halo_session(with_audio: bool) -> (Session, HaloFixture) {
    let fx = effectcraft_host::fixtures::halo_fixture(with_audio).expect("the D00-01 fixture builds");
    let mut session = Session::default();
    session.replace_project(fx.project.clone(), None);
    (session, fx)
}

/// The contracts target of the fixture's first halo scale — the D05-04 edit target.
pub fn halo_target(fx: &HaloFixture) -> Target {
    Target::new(CompId::new(fx.comp.0), LayerId::new(fx.halo_a.0), PropertyUid::new(fx.halo_a_scale))
}

/// The capability id as CompId/LayerId helpers the tests need.
pub fn comp_of(fx: &HaloFixture) -> CompId {
    CompId::new(fx.comp.0)
}

/// A runtime capability table like the engine's: the six always-on capabilities available, the
/// adapters and optional components unavailable. Built here so the resolve tests never need a
/// live session; execution reads the real table from `Session::sdk()`.
pub fn runtime_table() -> CapabilityTable {
    let mut table = CapabilityTable::default();
    for id in
        [CapabilityId::BatchRead, CapabilityId::Preview, CapabilityId::Apply, CapabilityId::Undo, CapabilityId::IntervalModifier, CapabilityId::GroupedKeys]
    {
        table.set(Capability { id, since: 1, available: true, reason: None });
    }
    table.unavailable(CapabilityId::McpAdapter, 1, "the MCP adapter lives in effectcraft-automation");
    table.unavailable(CapabilityId::CliAdapter, 1, "the CLI adapter lives in the CLI app");
    table
}

/// The D05-02 test namespace.
pub const NS: &str = "dev.storytold.effectcraft.d05tests";
