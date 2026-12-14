# effectcraft-harness

Portable skill assets for the video-domain harness: the local `SKILL.md` format and domain
metadata, and the registry that holds them. Implements node [D05-01](../docs/development/D05-harness/README.md#d05-01)
of the [harness framework](../docs/video-harness-skills.zh-CN.md) §3 (H0); retrieval, execution and
any production skill library are deferred (D05-02+, framework §6).

## The SKILL.md format

One skill = one Markdown file with a fenced ` ```skill-metadata ` JSON block. The block is the
portable domain metadata — the one copy, host-independent; host-specific settings belong to thin
adapters outside this crate:

| Field | Meaning |
|---|---|
| `schema` | Format version (currently `1`). |
| `namespace`, `id` | Reverse-DNS namespace and stable ID; with the source they key the registry. |
| `version` | Skill version; execution pins version and digest (locking is D05-02). |
| `summary` | One-line summary returned before any body text loads. |
| `kind` | `tool_guide` (compatibility usage guidance) or `production_technique`. The two stay separate. |
| `status` | `candidate` (default) / `verified` / `retired`. A skill never promotes itself. |
| `source` | URI of where the skill came from. Part of the registry key: same name from two sources never overwrites. |
| `license` | SPDX identifier of the skill's own licence. Required and non-empty; unknown licences are refused. |
| `applicability` | When the skill applies. |
| `missing_input_handling` | What to do when required inputs are missing. |
| `intent`, `outputs`, `acceptance` | What it does, what it produces, how acceptance is checked. |
| `repair` | Optional local-repair guidance. |
| `required_capabilities` | Declared capability requirements. **Recorded, never granted**: the shared Runtime alone authorises execution, and a permission sentence inside documentation must not widen runtime authority. |
| `dependencies` | Explicit skill dependencies (range/cycle checking arrives with D05-02). |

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