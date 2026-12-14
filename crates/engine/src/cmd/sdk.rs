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

use serde_json::{Value, json};

use super::{CommandSpec, always, bad};
use crate::{Result, Session, cmd, plan};

fn edit(s: &mut Session, p: &Value) -> Result<Value> {
    let (target, ops) = plan::parse(p).map_err(|m| bad("sdk.edit", m))?;
    let request = p.get("request").and_then(Value::as_str).map(str::to_owned);
    let expected = p.get("baseline").and_then(Value::as_u64);
    let before = s.revision;

    if let Some(request) = request.as_deref() {
        if let Some(stored) = s.sdk_receipts.get(request) {
            if stored.receipt.fingerprint != plan::fingerprint(&target, &ops) {
                return Err(bad("sdk.edit", format!("request `{request}` was already committed with a different plan; use a new request number")));
            }
            // Same request, same plan: the original receipt, with the current revision and
            // whether its change is still in effect (an undo makes `applied` false).
            let mut out = stored.json();
            out["current"] = json!(s.revision);
            out["applied"] = json!(state_token(s) == stored.state);
            return Ok(out);
        }
        if let Some(expected) = expected
            && expected != before
        {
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
        s.sdk_receipts.insert(request.clone(), Stored { receipt, state: state_token(s) });
    }
    Ok(json!({
        "request": request,
        "changed": changed,
        "before": before,
        "after": s.revision,
        "operations": report.operations,
        "changedOperations": report.changed_operations,
        "keysWritten": report.keys_written,
        "modifiersAdded": report.modifiers_added,
    }))
}

/// A committed receipt plus what it takes to tell whether its change is still in effect.
pub struct Stored {
    /// The committed receipt (its `fingerprint` field carries the plan digest).
    pub receipt: plan::Receipt,
    /// The project content token the receipt was committed against.
    pub state: String,
}

impl Stored {
    /// The receipt in the JSON form commands and adapters return.
    fn json(&self) -> Value {
        self.receipt.json()
    }
}

/// A cheap content token for the current project (revision alone is not enough: an undo returns
/// to an earlier revision with the same project shape).
fn state_token(s: &Session) -> String {
    let empty = effectcraft_project::Layers::default();
    let layers = s.project.comps().next().map(|(_, c)| &c.layers).unwrap_or(&empty);
    let text = format!("{layers:?}");
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:016x}", h)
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
    /// refused.
    #[test]
    fn same_request_returns_the_original_receipt() {
        let (mut s, params) = session_with_layer();
        let mut p = params;
        p["request"] = json!("req-1");
        p["ops"] = json!([{"multiply": {"startFrame": 120, "endFrame": 180, "channels": 3, "factor": 1.2}}]);
        let r = s.execute("sdk.edit", p.clone()).expect("apply");
        assert_eq!(r["changed"], true);
        // Unrelated edits move the revision; the retry still returns the original receipt.
        s.bump();
        let retry = s.execute("sdk.edit", p.clone()).expect("retry");
        assert_eq!(retry["request"], "req-1");
        assert_eq!(retry["after"], r["after"], "the original receipt, not a new commit");
        assert_eq!(retry["current"], s.revision);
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

    /// A wrong baseline is refused before anything is written.
    #[test]
    fn wrong_baseline_is_refused() {
        let (mut s, params) = session_with_layer();
        let mut p = params;
        p["request"] = json!("req-3");
        p["baseline"] = json!(s.revision + 7);
        p["ops"] = json!([{"multiply": {"startFrame": 0, "endFrame": 10, "channels": 3, "factor": 1.2}}]);
        let err = s.execute("sdk.edit", p).expect_err("refused");
        assert!(err.to_string().contains("baseline"), "{err}");
        assert!(s.sdk_receipts.is_empty(), "a refused plan commits no receipt");
    }
}
