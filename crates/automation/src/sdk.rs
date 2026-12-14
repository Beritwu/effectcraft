//! The typed SDK entry surface (D03-05, docs/development/D03-precise-editing/README.md#d03-05):
//! the same capability table, plans and receipts the in-process SDK ([`effectcraft_engine::sdk`])
//! answers, reached through the MCP tools and the CLI's `sdk` subcommands.
//!
//! [`sdk_request`] is the one dispatcher: it enters through [`Session::sdk`] — typed targets,
//! typed plans, typed receipts and typed errors, zero legacy command dispatch (the session's
//! journal stays empty for the edit path). The headless backend runs it in process; the bridge
//! backend forwards the same canonical JSON to the app's `sdk.*` control methods, and an app
//! without them is refused with an explicit capability error — never a silent fallback to
//! per-frame legacy commands (docs/native-sdk.zh-CN.md §1, AGENTS.md Rule 15).
//!
//! The JSON shapes are the contracts' canonical serde forms: an [`EditPlan`]
//! (`{"request_id", "target", "expected_revision", "operations"}`), a [`PlanRef`], a
//! [`CapabilityTable`], a [`PlanPreview`] and an [`EditReceipt`]; a refusal is the typed
//! [`SdkError`] (`nothing_published` true for every refusal by construction).

use effectcraft_contracts::error::SdkError;
use effectcraft_contracts::ops::{EditPlan, Operation, Target};
use effectcraft_contracts::receipt::EditReceipt;
use effectcraft_contracts::refs::{Capability, CapabilityId, CapabilityTable, PlanRef};
use effectcraft_contracts::time::CompFrame;
use effectcraft_engine::Session;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Error, Result};

/// The batch-read params shape, named in the refusal messages.
const BATCH_SHAPE: &str = "`params` must be {\"targets\": [{\"target\": {\"comp\", \"layer\", \"property\"}, \"frames\": [compFrame, …]}]}";

/// The contract/runtime API version an adapter-reported capability carries.
fn api_version() -> u32 {
    effectcraft_engine::sdk::SDK_API_VERSION
}

/// One typed SDK request as canonical JSON (D03-05). `method` is one of `capabilities`,
/// `snapshot`, `preview`, `commit`, `edit`, `undo`, `redo`; `params` carries the canonical shapes
/// (`{"targets": …}`, `{"plan": …}`, `{"planRef": …}`, `{}`).
///
/// Every path runs through [`Session::sdk`]: no command is dispatched and nothing is journaled by
/// the edit path, so the session's journal length is the zero-dispatch proof. A refusal is the
/// typed [`SdkError`] ([`Error::Sdk`]); a missing capability is the runtime's own report.
pub fn sdk_request(session: &mut Session, method: &str, params: &Value) -> Result<Value> {
    match method {
        "capabilities" => {
            let table = session.sdk().capabilities();
            Ok(to_value(&table)?)
        }
        "snapshot" => {
            #[derive(Deserialize)]
            struct BatchTarget {
                target: Target,
                frames: Vec<CompFrame>,
            }
            #[derive(Deserialize)]
            struct Batch {
                targets: Vec<BatchTarget>,
            }
            let batch: Batch = serde_json::from_value(params.clone()).map_err(|e| Error::BadArgs(format!("{BATCH_SHAPE}: {e}")))?;
            if batch.targets.is_empty() {
                return Err(Error::BadArgs("the batch read names no targets".into()));
            }
            let mut snapshots = vec![];
            for entry in &batch.targets {
                if entry.frames.is_empty() {
                    return Err(Error::BadArgs(format!("the target on layer {} names no frames", entry.target.layer)));
                }
                for frame in &entry.frames {
                    snapshots.push(session.sdk().snapshot_property(&entry.target, *frame).map_err(Error::Sdk)?);
                }
            }
            Ok(json!({"revision": session.revision, "snapshots": snapshots}))
        }
        "preview" => {
            let plan = plan_arg(params)?;
            let preview = session.sdk().preview(&plan).map_err(Error::Sdk)?;
            Ok(to_value(&preview)?)
        }
        "commit" => {
            let plan_ref = plan_ref_arg(params)?;
            let receipt = session.sdk().commit_preview(&plan_ref).map_err(Error::Sdk)?;
            Ok(to_value(&receipt)?)
        }
        "edit" => {
            let plan = plan_arg(params)?;
            let receipt = apply_plan(session, &plan)?;
            Ok(to_value(&receipt)?)
        }
        "undo" => {
            let revision = session.sdk().undo().map_err(Error::Sdk)?;
            Ok(json!({"revision": revision}))
        }
        "redo" => {
            let revision = session.sdk().redo().map_err(Error::Sdk)?;
            Ok(json!({"revision": revision}))
        }
        other => Err(Error::BadArgs(format!("unknown sdk method `{other}` (capabilities | snapshot | preview | commit | edit | undo | redo)"))),
    }
}

/// Mark one adapter's own capability in a session capability table: the adapter answering this
/// request exists, so it reports itself available with the reason the engine gave removed (the
/// engine's table says why it cannot report it — it never depends on the adapters). Each surface
/// (the MCP tool, the CLI subcommand) marks its own id on the table it answers with.
pub fn mark_adapter(table: &mut CapabilityTable, id: CapabilityId) {
    table.set(Capability { id, since: api_version(), available: true, reason: None });
}

/// One plan as one native transaction through the typed SDK's edit builder: the request id, the
/// baseline and every operation cross over unchanged, so the commit keeps the engine's dedup,
/// baseline and single-transaction semantics (one history step, one revision, one receipt, zero
/// journal entries).
fn apply_plan(session: &mut Session, plan: &EditPlan) -> Result<EditReceipt> {
    let mut sdk = session.sdk();
    let mut builder = sdk.edit();
    if !plan.request_id.0.is_empty() {
        builder = builder.request(plan.request_id.clone());
    }
    builder = builder.baseline(plan.expected_revision).target(plan.target.clone());
    for op in &plan.operations {
        builder = match op {
            Operation::Multiply { range, channels, factor, overwrite } => builder.multiply(*range, *channels, *factor, *overwrite),
            Operation::WriteKeys { keys, overwrite } => builder.write_keys(keys.clone(), *overwrite),
        };
    }
    builder.commit().map_err(Error::Sdk)
}

/// The `plan` of a params object, as the canonical [`EditPlan`].
fn plan_arg(params: &Value) -> Result<EditPlan> {
    let value = params
        .get("plan")
        .filter(|v| !v.is_null())
        .cloned()
        .ok_or_else(|| Error::BadArgs("`params` must carry a `plan` (an `EditPlan` as canonical contract JSON)".into()))?;
    // Some clients stringify nested objects.
    let value = match value {
        Value::String(s) => serde_json::from_str(&s).map_err(|e| Error::BadArgs(format!("`plan` is not valid JSON: {e}")))?,
        v => v,
    };
    serde_json::from_value(value).map_err(|e| Error::BadArgs(format!("`plan` is not a valid EditPlan: {e}")))
}

/// The `planRef` of a params object, as the canonical [`PlanRef`].
fn plan_ref_arg(params: &Value) -> Result<PlanRef> {
    let value = params
        .get("planRef")
        .filter(|v| !v.is_null())
        .cloned()
        .ok_or_else(|| Error::BadArgs("`params` must carry a `planRef` (a `PlanRef` as canonical contract JSON)".into()))?;
    let value = match value {
        Value::String(s) => serde_json::from_str(&s).map_err(|e| Error::BadArgs(format!("`planRef` is not valid JSON: {e}")))?,
        v => v,
    };
    serde_json::from_value(value).map_err(|e| Error::BadArgs(format!("`planRef` is not a valid PlanRef: {e}")))
}

fn to_value<T: Serialize>(value: &T) -> Result<Value> {
    serde_json::to_value(value).map_err(|e| Error::Other(format!("the result does not serialize: {e}")))
}

/// Whether a bridge error is the app refusing an unknown `sdk.*` method: the honest capability
/// answer (the app build has no typed SDK control channel), which the bridge path turns into an
/// explicit refusal — never a fallback to per-frame legacy commands.
pub fn bridge_lacks_sdk(error: &Error) -> bool {
    match error {
        Error::App(message) => message.contains("unknown method"),
        _ => false,
    }
}

/// A bridge error back: the app's typed refusal when its error string is the canonical
/// [`SdkError`] JSON, otherwise the error unchanged.
pub fn bridge_error(error: Error) -> Error {
    if let Error::App(message) = &error
        && let Ok(typed) = serde_json::from_str::<SdkError>(message)
    {
        return Error::Sdk(typed);
    }
    error
}
