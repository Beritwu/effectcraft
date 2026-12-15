# effectcraft-harness

The video-domain harness library: the local `SKILL.md` format and domain metadata, the registry and
the local Git/FS skill index with progressive loading, dependency resolution and version locking
([D05-01](../docs/development/D05-harness/README.md#d05-01),
[D05-02](../docs/development/D05-harness/README.md#d05-02)), traceable evidence over a read-only
`Session` borrow ([D05-03](../docs/development/D05-harness/README.md#d05-03)), reviewable typed
`EditPlan` generation with controlled execution and task records
([D05-04](../docs/development/D05-harness/README.md#d05-04)), and the review loop — deterministic
checks over real pixels, audio and structural diffs, pinpointed issues, bounded local rework
through the same SDK, the human baseline refresh and the restart recovery from a persisted record
([D05-05](../docs/development/D05-harness/README.md#d05-05)) — nodes H0–H3 of the
[harness framework](../docs/video-harness-skills.zh-CN.md) §3–§5. Any production skill library
(framework §6) is deferred. The crate sits at layer L5
(`docs/architecture.md` §1) and stays independent of `crates/automation` and the CLI: zero UI, zero
MCP and zero CLI dependencies; it talks to the typed in-process SDK (`effectcraft_engine::Session::sdk`).

Modules: `digest` (a dependency-free SHA-256 for real content digests), `semver` (version ranges
for dependency constraints), `index` (the local Git/FS index: summaries with bodies unloaded, Git
provenance, pinned `git_rev:path` reads), `resolve` (two-stage retrieval, dependency resolution and
the `SkillLockfile`), `evidence` + `sheet` (read-only evidence sampling and the labeled
contact sheet), `plan` (typed plan compilation, controlled execution, `TaskRecord`), `review`
(the six deterministic review checks and their pixel helpers, subjective notes, the bounded
rework loop, the `ReviewSessionRecord` and the resume path, the B6 `HostReviewMatrix`).

## The SKILL.md format

One skill = one Markdown file with a fenced ` ```skill-metadata ` JSON block. The block is the
portable domain metadata — the one copy, host-independent; host-specific settings belong to thin
adapters outside this crate:

| Field | Meaning |
|---|---|
| `schema` | Format version (currently `1`). |
| `namespace`, `id` | Reverse-DNS namespace and stable ID; with the source they key the registry. |
| `version` | Skill version; execution pins version and digest (the lockfile, `resolve`). |
| `summary` | One-line summary returned before any body text loads. |
| `kind` | `tool_guide` (compatibility usage guidance) or `production_technique`. The two stay separate. |
| `status` | `candidate` (default) / `verified` / `retired`. A skill never promotes itself. A retired skill is refused for new selection; a historical lockfile pin still loads it. |
| `source` | URI of where the skill came from. Part of the registry key: same name from two sources never overwrites. |
| `license` | SPDX identifier of the skill's own licence. Required and non-empty; unknown licences are refused. |
| `applicability` | When the skill applies. |
| `missing_input_handling` | What to do when required inputs are missing. |
| `intent`, `outputs`, `acceptance` | What it does, what it produces, how acceptance is checked. `outputs` doubles as the plan gate: a compiled plan may only exercise a declared output (D05-04). |
| `repair` | Optional local-repair guidance. |
| `required_capabilities` | Declared capability requirements. **Recorded, never granted**: resolution only *checks* them against the runtime's `CapabilityTable` (read-only), and a permission sentence inside documentation must not widen runtime authority. |
| `dependencies` | Explicit skill dependencies; ranges (`^`, `~`, `>=`, `<=`, `>`, `<`, `=`, `*`, comma-AND) and cycles are checked at resolution (D05-02). |
| `sdk_version` | The SDK version constraint the skill was written against (e.g. `">=0.1,<2.0"`); an incompatible runtime refuses the skill. Absent means "no constraint". |
| `host_extensions` | Host extensions in use. A bare entry is **required**: a host without it refuses. A `?`-prefixed entry is **optional**: a host without it records an explicit, non-silent degradation notice in the lockfile. |
| `inputs` | Named inputs the skill consumes; resolution requires each to be provided by the task or produced by a locked skill's `outputs`. |
| `preconditions` | Preconditions the runtime must confirm before the skill may be locked. |
| `media_conditions` | Media conditions the skill applies to; retrieval filters out skills the current media does not meet, recording the reason. |

Unknown metadata fields are refused, so host-specific keys cannot leak into the portable metadata.
The existing tool guide (`.opencode/skills/effectcraft/SKILL.md`, the MCP/CLI usage guide) keeps its
compatibility use and stays outside this crate: it has no `skill-metadata` block and is not imported
or modified here; guides register only under `kind: tool_guide`.

## Provenance of the samples (AGENTS.md §24, clean room)

`src/samples.rs` holds four small `SKILL.md` fixtures used by the tests:

- `sample-pulse-mark` (alpha, v0.1.0, candidate) and `sample-pulse-mark` (beta, v0.2.0, verified) —
  the D05-01 acceptance pair: same name and ID, different in-house sources, both survive a rebuild
  and are found separately by source, version and status.
- `sample-unlicensed` — a fixture with no source licence; the registry refuses it.
- `sample-overreacher` — a fixture whose documentation claims permissions; the registry records the
  declared requirement and grants nothing.

All four are EffectCraft in-house work written for this crate, under the workspace licence
(MIT OR Apache-2.0), clearly labelled in-file as test samples. They are minimal registry fixtures,
not assets and not production techniques.