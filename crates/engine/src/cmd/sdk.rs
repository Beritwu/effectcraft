//! `sdk.edit`: execute one typed edit plan as one native transaction (docs/native-sdk.zh-CN.md
//! §3–4). The Typed SDK validates and previews plans before submitting; this command is the
//! single place a plan changes a project — one history step, one revision bump, one
//! `ProjectChanged`, one journal entry (so replays carry the plan), one result.
//!
//! The command refuses a plan it cannot execute exactly: the target is resolved by identity
//! only (never by name, list position or the current selection), the range must lie inside the
//! composition, and a failing operation publishes nothing.
//!
//! **Retries and request numbers (§4.1).** A plan may carry `request` (the caller's request
//! number). Committed receipts live in [`Session::sdk_receipts`] for the current project:
//! the same request number with the same plan returns the original receipt with the current
//! revision — even after an undo, a retry never re-applies and never redoes; the same number
//! with a different plan is refused; a new number checks the baseline revision and the project
//! state. Without `request` the plan commits directly (the old behaviour).
//!
//! This JSON command and the typed in-process SDK ([`crate::sdk`]) share the plan engine
//! ([`crate::plan`]), the receipt store and the intent fingerprint, so the same request number
//! dedups across both surfaces; the typed SDK reports the refusals with the contract's typed
//! [`effectcraft_contracts::error::ErrorCode`]s that [`plan::PlanError`] now carries.

use effectcraft_contracts::ids::RequestId;
use serde_json::{Value, json};

use super::{CommandSpec, always, bad};
use crate::{Result, Session, cmd, plan};

fn edit(s: &mut Session, p: &Value) -> Result<Value> {
    let (target, ops) = plan::parse(p).map_err(|m| bad("sdk.edit", m))?;
    let request = p.get("request").and_then(Value::as_str).map(str::to_owned);
    // The web boundary sends 64-bit numbers as decimal strings (docs/development/CONTRACTS.md),
    // so the baseline is read from a number or a string alike; a value that is neither is an
    // error, never a silently skipped check.
    let expected = match p.get("baseline") {
        None | Some(Value::Null) => None,
        Some(v) => Some(u64_p(v).ok_or_else(|| bad("sdk.edit", "`baseline` must be a revision number or decimal string"))?),
    };
    let before = s.revision;

    if let Some(request) = request.as_deref() {
        if let Some(stored) = s.sdk_receipts.get(&RequestId::new(request)) {
            if stored.receipt.fingerprint != plan::fingerprint(&target, &ops) {
                return Err(bad("sdk.edit", format!("request `{request}` was already committed with a different plan; use a new request number")));
            }
            // Same request, same plan: the original receipt, with the current revision and
            // whether its change is still in the project — answered by checking the target
            // property itself, so an edit of something else changes nothing about the answer.
            // A request that changed nothing stays `applied: false` on every retry.
            let mut out = stored.receipt.json();
            out["current"] = json!(s.revision);
            out["applied"] = json!(stored.receipt.changed && plan::still_applies(&s.project, &target, &ops));
            return Ok(out);
        }
        if let Some(expected) = expected
            && expected != before
        {
            return Err(bad("sdk.edit", format!("baseline {expected} does not match the current revision {before}; re-preview against the current project")));
        }
    } else if let Some(expected) = expected {
        // A baseline without a request number is still a claim about the project; honour it.
        if expected != before {
            return Err(bad("sdk.edit", format!("baseline {expected} does not match the current revision {before}; re-preview against the current project")));
        }
    }

    let mut report = plan::ApplyReport::default();
    s.edit("SDK Edit", None, |project, _state| {
        report = plan::apply(project, &target, &ops).map_err(|e| bad("sdk.edit", e.to_string()))?;
        Ok(())
    })?;
    let changed = s.revision != before;
    if let Some(request) = &request {
        let mut receipt = plan::Receipt::new(request, changed, before, s.revision, &report);
        receipt.fingerprint = plan::fingerprint(&target, &ops);
        s.sdk_receipts.insert(RequestId::new(request.clone()), Stored { receipt });
    }
    Ok(json!({
        "request": request,
        "changed": changed,
        "before": before,
        "after": s.revision,
        "current": s.revision,
        "applied": changed,
        "operations": report.operations,
        "changedOperations": report.changed_operations,
        "keysWritten": report.keys_written,
        "modifiersAdded": report.modifiers_added,
    }))
}

/// A u64 from a JSON number or a decimal string (the web boundary's 64-bit form).
fn u64_p(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// A committed receipt: the retry answers whether the receipt's change is still in the project
/// with [`plan::still_applies`], which checks the target property itself.
pub struct Stored {
    /// The committed receipt (its `fingerprint` field carries the plan digest).
    pub receipt: plan::Receipt,
}

impl Stored {
    /// The receipt in the JSON form commands and adapters return.
    pub fn json(&self) -> Value {
        self.receipt.json()
    }
}

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "sdk.edit",
        "Apply Edit Plan",
        [],
        None,
        "{comp: id, layer: id, prop: uid, request?: string, baseline?: revision, ops: [{multiply: {startFrame, endFrame, channels, factor}} | {writeKeys: {keys: [{time (layer ticks), value, in?: linear|bezier|hold, out?, label?}]}}]} → {request, changed, before, after, operations, changedOperations, keysWritten, modifiersAdded}. One native transaction: one history step and revision bump; a failing operation publishes nothing. A repeated `request` with the same plan returns its original receipt (applied: false after an undo); the same `request` with a different plan is refused.",
        always,
        edit
    )]
}

#[cfg(test)]
mod tests {
    use super::*;
    use effectcraft_project::{Comp, ItemKind, LayerSource, Solid, build};
    use effectcraft_time::{FrameRate, Tick};
    use serde_json::json;

    /// A session with a 240-frame comp and one solid layer, ids returned in a plan-shaped form.
    fn session_with_layer() -> (Session, Value) {
        let mut s = Session::default();
        let comp = Comp::new(1920, 1080, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(240));
        let mut project = std::sync::Arc::unwrap_or_clone(s.project.clone());
        let cid = project.add_item("Main", effectcraft_color::Label::Sandstone, None, ItemKind::Comp(comp.clone().into()));
        let sid = project.add_item(
            "Red Solid",
            effectcraft_color::Label::Red,
            None,
            ItemKind::Solid(Solid { color: [1.0, 0.0, 0.0], width: 1920, height: 1080, pixel_aspect: 1.0 }),
        );
        let layer = build::layer(&mut project, &comp, "Halo", LayerSource::Solid { item: sid }, (1920, 1080), None);
        let lid = layer.id;
        let uid = layer.props.sub("transform").and_then(|g| g.get("scale")).expect("Transform/Scale").uid;
        project.comp_mut(cid).expect("comp").layers.push(layer);
        s.project = std::sync::Arc::new(project);
        s.bump();
        let params = json!({"comp": cid.0, "layer": lid.0, "prop": uid, "ops": []});
        (s, params)
    }

    /// The acceptance shape end to end at the command level: one multiply plan, one revision
    /// bump, one history step, one `ProjectChanged`; a repeat is a no-op.
    #[test]
    fn sdk_edit_applies_one_transaction_and_dedups_identical_modifiers() {
        let (mut s, params) = session_with_layer();
        let mut p = params;
        p["ops"] = json!([{"multiply": {"startFrame": 120, "endFrame": 180, "channels": 3, "factor": 1.2}}]);
        let before = s.revision;
        let history = s.history.undo.len();
        let r = s.execute("sdk.edit", p.clone()).expect("apply");
        assert_eq!(r["changed"], true);
        assert_eq!(s.revision, before + 1);
        assert_eq!(s.history.undo.len(), history + 1);
        let events: Vec<_> =
            s.drain_events().into_iter().filter(|e| matches!(e, crate::Event::ProjectChanged { revision } if *revision == s.revision)).collect();
        assert_eq!(events.len(), 1, "one ProjectChanged");
        // The journal carries the plan for replays.
        assert!(s.journal.iter().any(|(id, _)| id == "sdk.edit"));
        // The same plan again publishes nothing: an identical modifier never stacks.
        let r2 = s.execute("sdk.edit", p).expect("apply again");
        assert_eq!(r2["changed"], false);
        assert_eq!(s.revision, before + 1);
    }

    #[test]
    fn sdk_edit_refuses_partial_plans() {
        let (mut s, params) = session_with_layer();
        let mut p = params;
        p["ops"] = json!([
            {"multiply": {"startFrame": 120, "endFrame": 180, "channels": 3, "factor": 1.2}},
            {"writeKeys": {"keys": [
                {"time": 1000, "value": [100, 100, 100]},
                {"time": 1000, "value": [110, 110, 100]}
            ]}}
        ]);
        let before = s.revision;
        let history = s.history.undo.len();
        let err = s.execute("sdk.edit", p).expect_err("refused");
        assert!(err.to_string().contains("share the layer time"), "{err}");
        // Nothing at all was published.
        assert_eq!(s.revision, before);
        assert_eq!(s.history.undo.len(), history);
        assert!(s.journal.iter().all(|(id, _)| id != "sdk.edit"));
        let prop =
            s.project.comps().flat_map(|(_, c)| c.layers.iter()).find_map(|l| l.props.sub("transform").and_then(|g| g.get("scale"))).expect("Transform/Scale");
        assert!(prop.modifiers.is_empty(), "no partial modifier");
    }

    #[test]
    fn a_plan_never_falls_back_to_another_target() {
        let (mut s, params) = session_with_layer();
        let mut p = params;
        p["layer"] = json!(999_999);
        p["ops"] = json!([{"multiply": {"startFrame": 0, "endFrame": 10, "channels": 3, "factor": 1.2}}]);
        let err = s.execute("sdk.edit", p).expect_err("refused");
        assert!(err.to_string().contains("no layer"), "{err}");
        let _ = Tick(0);
    }

    /// S05: the same request number returns the original receipt without applying anything
    /// again, even when the project has moved on; a different plan under the same number is
    /// refused. A real unrelated edit (not just a revision bump) must still report the change
    /// as applied.
    #[test]
    fn same_request_returns_the_original_receipt() {
        let (mut s, params) = session_with_layer();
        let mut p = params;
        p["request"] = json!("req-1");
        p["ops"] = json!([{"multiply": {"startFrame": 120, "endFrame": 180, "channels": 3, "factor": 1.2}}]);
        let r = s.execute("sdk.edit", p.clone()).expect("apply");
        assert_eq!(r["changed"], true);
        assert_eq!(r["applied"], true, "the first commit reports its own change as applied");
        // An unrelated real edit moves the project on; the retry still returns the original
        // receipt and still reports the change as in effect.
        let mut unrelated = p.clone();
        unrelated.as_object_mut().expect("object").remove("request");
        unrelated["ops"] = json!([{"writeKeys": {"keys": [{"time": 1000, "value": [100, 100, 100]}]}}]);
        s.execute("sdk.edit", unrelated).expect("unrelated edit");
        let retry = s.execute("sdk.edit", p.clone()).expect("retry");
        assert_eq!(retry["request"], "req-1");
        assert_eq!(retry["after"], r["after"], "the original receipt, not a new commit");
        assert_eq!(retry["current"], s.revision);
        assert_eq!(retry["applied"], true, "an unrelated edit does not remove the change");
        // Different plan, same request number: refused.
        let mut other = p;
        other["ops"] = json!([{"multiply": {"startFrame": 0, "endFrame": 10, "channels": 3, "factor": 1.1}}]);
        let err = s.execute("sdk.edit", other).expect_err("refused");
        assert!(err.to_string().contains("different plan"), "{err}");
    }

    /// A retry after an undo reports the change as no longer applied and never redoes it.
    #[test]
    fn retry_after_undo_reports_not_applied() {
        let (mut s, params) = session_with_layer();
        let mut p = params;
        p["request"] = json!("req-2");
        p["ops"] = json!([{"multiply": {"startFrame": 120, "endFrame": 180, "channels": 3, "factor": 1.2}}]);
        s.execute("sdk.edit", p.clone()).expect("apply");
        assert!(s.undo(), "undo the edit");
        let retry = s.execute("sdk.edit", p).expect("retry");
        assert_eq!(retry["applied"], false, "the undo removed the change; the retry must not redo it");
    }

    /// A factor-1.0 plan is a no-op transaction: it never bumps the revision and never touches
    /// the redo branch an undo left behind, and its receipt answers `changed: false,
    /// applied: false` on the first submit and on every retry of the same request number.
    #[test]
    fn factor_one_noop_is_a_noop_on_submit_and_on_retry() {
        let (mut s, params) = session_with_layer();
        let mut p = params;
        p["ops"] = json!([{"multiply": {"startFrame": 120, "endFrame": 180, "channels": 3, "factor": 1.2}}]);
        s.execute("sdk.edit", p.clone()).expect("apply");
        assert!(s.undo(), "undo the edit");
        let redo = s.history.redo.len();
        assert_eq!(redo, 1, "the undo left a redo branch");
        // The no-op under a request number: nothing may move, and the redo branch stays.
        p["ops"] = json!([{"multiply": {"startFrame": 120, "endFrame": 180, "channels": 3, "factor": 1.0}}]);
        p["request"] = json!("req-noop");
        let revision = s.revision;
        let r = s.execute("sdk.edit", p.clone()).expect("the no-op commits");
        assert_eq!(r["changed"], false);
        assert_eq!(r["applied"], false);
        assert_eq!(s.revision, revision, "a no-op never bumps the revision");
        assert_eq!(s.history.redo.len(), redo, "the no-op leaves the redo branch intact");
        // The retry with the same request number still answers the original no-op receipt.
        let retry = s.execute("sdk.edit", p).expect("retry");
        assert_eq!(retry["changed"], false);
        assert_eq!(retry["applied"], false);
        assert_eq!(s.revision, revision);
        assert_eq!(s.history.redo.len(), redo);
    }

    /// A wrong baseline is refused before anything is written, as a number or the web boundary's
    /// decimal string, with or without a request number.
    #[test]
    fn wrong_baseline_is_refused() {
        let (mut s, params) = session_with_layer();
        let mut p = params;
        p["request"] = json!("req-3");
        p["baseline"] = json!(s.revision + 7);
        p["ops"] = json!([{"multiply": {"startFrame": 0, "endFrame": 10, "channels": 3, "factor": 1.2}}]);
        let err = s.execute("sdk.edit", p.clone()).expect_err("refused");
        assert!(err.to_string().contains("baseline"), "{err}");
        // The same claim as a decimal string is refused too, not silently skipped.
        p["baseline"] = json!((s.revision + 7).to_string());
        let err = s.execute("sdk.edit", p.clone()).expect_err("refused");
        assert!(err.to_string().contains("baseline"), "{err}");
        // And without a request number the baseline is still honoured.
        let mut bare = p;
        bare.as_object_mut().expect("object").remove("request");
        let err = s.execute("sdk.edit", bare).expect_err("refused");
        assert!(err.to_string().contains("baseline"), "{err}");
        assert!(s.sdk_receipts.is_empty(), "a refused plan commits no receipt");
    }
}
