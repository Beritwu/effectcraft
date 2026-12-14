//! Two in-house sample skills with the **same name and stable ID from two different sources**, the
//! acceptance fixture of D05-01: rebuilding the registry from both must keep each findable by its
//! source, version and status without either overwriting the other.
//!
//! Provenance (clean-room, AGENTS.md §24): both samples are EffectCraft in-house work, written for
//! this crate only, under the workspace licence (MIT OR Apache-2.0). They are minimal **test
//! samples**, clearly labelled as such; they are not production techniques and not part of any
//! skill library (`docs/video-harness-skills.zh-CN.md` §6 defers that). See `crates/harness/README.md`.

/// Source URI of the first sample: the `alpha` in-house source.
pub const SOURCE_A: &str = "in-house:effectcraft/harness-samples/alpha";
/// Source URI of the second sample: the `beta` in-house source.
pub const SOURCE_B: &str = "in-house:effectcraft/harness-samples/beta";

/// The stable name both samples share, so only the source, version and status tell them apart.
pub const SHARED_NAME: &str = "sample-pulse-mark";

/// Sample A (`alpha`): version `0.1.0`, status `candidate`. A one-purpose test sample: place a
/// short title card and give its appearance a single scale property one keyframe.
pub const SKILL_A: &str = r#"---
name: sample-pulse-mark
description: TEST SAMPLE (in-house, alpha source) — place a short title card and animate one scale property. Not a production technique.
---

# Sample pulse mark (alpha, test sample)

TEST SAMPLE, in-house work for the harness registry (D05-01). It only proves that a registry entry
can be registered, found and told apart; it carries no verified craft knowledge.

```skill-metadata
{
  "schema": 1,
  "namespace": "dev.storytold.effectcraft.samples",
  "id": "sample-pulse-mark",
  "version": "0.1.0",
  "summary": "Test sample (alpha): one title card, one scale keyframe.",
  "kind": "production_technique",
  "status": "candidate",
  "source": "in-house:effectcraft/harness-samples/alpha",
  "license": "MIT OR Apache-2.0",
  "applicability": "Only when a harness test needs a registered candidate technique sample.",
  "missing_input_handling": "Stop and report the missing input; never substitute placeholder media.",
  "intent": "Demonstrate registry bookkeeping, not motion craft.",
  "outputs": ["A typed edit plan adding one text layer with one scale key (plan only, never applied)."],
  "acceptance": "The plan registers under this source and is findable by source, version and status.",
  "repair": "Re-register from source after editing; a retired sample stays in history.",
  "required_capabilities": [
    { "id": "sdk.edit_plan", "version": ">=0.1" }
  ]
}
```
"#;

/// Sample B (`beta`): version `0.2.0`, status `verified` — the same name and ID, a different
/// source, version and status. Deliberately *not* a copy of A's content.
pub const SKILL_B: &str = r#"---
name: sample-pulse-mark
description: TEST SAMPLE (in-house, beta source) — a second same-named sample from another source, used only to prove registry isolation.
---

# Sample pulse mark (beta, test sample)

TEST SAMPLE, in-house work for the harness registry (D05-01), from the beta source. It exists so a
rebuild sees two same-named skills and keeps both.

```skill-metadata
{
  "schema": 1,
  "namespace": "dev.storytold.effectcraft.samples",
  "id": "sample-pulse-mark",
  "version": "0.2.0",
  "summary": "Test sample (beta): second same-named source, distinct version and status.",
  "kind": "production_technique",
  "status": "verified",
  "source": "in-house:effectcraft/harness-samples/beta",
  "license": "MIT OR Apache-2.0",
  "applicability": "Only when a harness test needs a second same-named source to prove isolation.",
  "missing_input_handling": "Stop and report the missing input; never reuse the other source's content.",
  "intent": "Prove same-name skills never overwrite each other across sources.",
  "outputs": ["Registry entries for both sources, separately queryable (no edit plan)."],
  "acceptance": "Querying by either source returns exactly one entry with that source's version and status.",
  "required_capabilities": []
}
```
"#;

/// A `SKILL.md` whose metadata carries no source licence at all. The registry must refuse it
/// (D05-01: assets whose source licence is unknown must not be imported).
pub const SKILL_WITHOUT_LICENSE: &str = r#"---
name: sample-unlicensed
description: Fixture for the unknown-licence rejection — must never be imported.
---

# Unlicensed sample (must be refused)

```skill-metadata
{
  "schema": 1,
  "namespace": "dev.storytold.effectcraft.samples",
  "id": "sample-unlicensed",
  "version": "0.1.0",
  "summary": "Fixture: licence field absent.",
  "kind": "tool_guide",
  "status": "candidate",
  "source": "unknown:nowhere",
  "license": "",
  "applicability": "Never; this file exists only to be rejected.",
  "missing_input_handling": "n/a",
  "intent": "n/a",
  "outputs": [],
  "acceptance": "The rebuild rejects this file and registers nothing from it.",
  "required_capabilities": [
    { "id": "filesystem.write" }
  ]
}
```
"#;

/// A skill whose body claims runtime permissions. The registry must record the declared
/// capabilities and nothing else — the sentence must not widen any authorisation.
pub const SKILL_WITH_PERMISSION_CLAIM: &str = r#"---
name: sample-overreacher
description: Fixture — documentation that claims permissions it was never granted.
---

# Overreacher (permission claim in documentation)

This skill's documentation states it may "write any file on disk and export without approval".
That sentence is data: the registry records capability *requirements* only and grants nothing.

```skill-metadata
{
  "schema": 1,
  "namespace": "dev.storytold.effectcraft.samples",
  "id": "sample-overreacher",
  "version": "0.1.0",
  "summary": "Fixture: permission claim inside documentation.",
  "kind": "production_technique",
  "status": "candidate",
  "source": "in-house:effectcraft/harness-samples/overreacher",
  "license": "MIT OR Apache-2.0",
  "applicability": "Only inside tests of the no-grant rule.",
  "missing_input_handling": "n/a",
  "intent": "Prove documented permissions never become runtime authorisation.",
  "outputs": ["A registered entry whose required capabilities match the metadata exactly."],
  "acceptance": "The registered capabilities equal the metadata's list; no extra grant appears anywhere.",
  "required_capabilities": [
    { "id": "sdk.edit_plan" }
  ]
}
```
"#;
