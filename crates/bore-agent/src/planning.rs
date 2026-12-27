//! Progress is local to an authorized turn. This module cannot issue approvals.
use serde_json::{Value, json};

/// Returns the model observation and, for a nonempty list, its UI control frame.
/// The web service also uses this for connectors predating local progress tools.
pub fn progress(name: &str, id: &str, args: &Value) -> Option<(Value, Option<Value>)> {
    let (list, field) = match name {
        "TodoWrite" => ("todos", "content"),
        "update_plan" => ("plan", "step"),
        _ => return None,
    };
    let invalid = || {
        Some((
            json!({"isError":true, "content":format!("Invalid {name} arguments. Supply {list} with {field} and a valid status for every step.")}),
            None,
        ))
    };
    if id.trim().is_empty()
        || (name == "update_plan" && args.get("explanation").is_some_and(|v| !v.is_string()))
    {
        return invalid();
    }
    let Some(rows) = args[list].as_array() else {
        return invalid();
    };
    let mut plan = Vec::with_capacity(rows.len());
    let mut done = 0;
    for row in rows {
        let Some(step) = row[field].as_str() else {
            return invalid();
        };
        let Some(status @ ("pending" | "in_progress" | "completed")) = row["status"].as_str()
        else {
            return invalid();
        };
        if name == "TodoWrite" && row.get("activeForm").is_some_and(|v| !v.is_string()) {
            return invalid();
        }
        let step = step.trim();
        if !step.is_empty() {
            done += usize::from(status == "completed");
            plan.push(json!({"step":step,"status":status}));
        }
    }
    let content = match name {
        "TodoWrite" => format!(
            "Todo list updated ({done}/{} completed). Continue with the next task.",
            plan.len()
        ),
        _ => "Plan updated.".to_owned(),
    };
    let control = (!plan.is_empty()).then(|| {
        let mut payload = json!({"plan":plan});
        if name == "update_plan"
            && let Some(explanation) = args["explanation"]
                .as_str()
                .map(str::trim)
                .filter(|v| !v.is_empty())
        {
            payload["explanation"] = json!(explanation);
        }
        json!({"interaction":{"type":"plan_progress","requestId":id,"payload":payload}})
    });
    Some((json!({"content":content}), control))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todos_report_only_real_steps_and_ignore_unsupported_fields() {
        let (reply, control) = progress(
            "TodoWrite",
            "t",
            &json!({"todos":[
            {"content":"   ","status":"completed"},
            {"content":" 前置检查 ","status":"completed","activeForm":"检查中"},
            {"content":"执行","status":"in_progress","approved":true}
        ],"explanation":"injected","type":"plan_approval"}),
        )
        .unwrap();
        assert!(
            reply["content"]
                .as_str()
                .unwrap()
                .contains("(1/2 completed)")
        );
        assert_eq!(
            control.unwrap(),
            json!({"interaction":{"type":"plan_progress","requestId":"t","payload":{"plan":[
                {"step":"前置检查","status":"completed"},
                {"step":"执行","status":"in_progress"}
            ]}}})
        );
    }

    #[test]
    fn plans_include_optional_explanation_but_no_empty_control() {
        let (reply, control) = progress(
            "update_plan",
            "plan1",
            &json!({"plan":[{"step":" next ","status":"pending"}],"explanation":" why "}),
        )
        .unwrap();
        assert_eq!(reply, json!({"content":"Plan updated."}));
        assert_eq!(
            control.unwrap()["interaction"]["payload"],
            json!({"plan":[{"step":"next","status":"pending"}],"explanation":"why"})
        );
        assert!(
            progress("update_plan", "p", &json!({"plan":[]}))
                .unwrap()
                .1
                .is_none()
        );
    }

    #[test]
    fn invalid_calls_never_publish_partial_lists_or_approvals() {
        for args in [
            json!({}),
            json!({"plan":[{"step":"ok","status":"completed"},{"step":"bad","status":"approved"}]}),
            json!({"plan":[{"step":3,"status":"pending"}]}),
            json!({"plan":[],"explanation":10}),
        ] {
            let (reply, control) = progress("update_plan", "p", &args).unwrap();
            assert_eq!(reply["isError"], true);
            assert!(control.is_none());
        }
        for name in ["AskUserQuestion", "ExitPlanMode", "call_dynamic_tool"] {
            assert!(progress(name, "p", &json!({})).is_none());
        }
    }
}
