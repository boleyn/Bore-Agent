//! The web service owns interactive questions and approvals. Hosts can report
//! progress, but only a decision resolved against the live run can grant access.
use super::*;
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize)]
struct Choice<'a> {
    label: &'a str,
    description: Option<&'a str>,
}

#[derive(Deserialize)]
struct Question<'a> {
    question: &'a str,
    #[serde(default)]
    id: &'a str,
    #[serde(default)]
    header: &'a str,
    #[serde(default, borrow)]
    options: Vec<Choice<'a>>,
}

fn questions(raw: &Value) -> Result<Value, Error> {
    let rows = Vec::<Question<'_>>::deserialize(raw).map_err(|_| {
        Error::bad("Expected an array of questions with text and optional choices.")
    })?;
    let mut ids = HashSet::new();
    let mut questions = Vec::with_capacity(rows.len());
    for (index, q) in rows.into_iter().enumerate() {
        if q.question.trim().is_empty() {
            continue;
        }
        let id = if q.id.trim().is_empty() {
            format!("q_{}", index + 1)
        } else {
            q.id.trim().to_owned()
        };
        if !ids.insert(id.clone()) {
            return Err(Error::bad("Use a distinct ID for each question."));
        }
        let mut row = json!({"id":id,"question":q.question});
        if !q.header.trim().is_empty() {
            row["header"] = json!(q.header.trim());
        }
        let options: Vec<_> = q
            .options
            .into_iter()
            .filter(|o| !o.label.trim().is_empty())
            .map(|o| {
                let mut option = json!({"label":o.label});
                if let Some(description) = o.description {
                    option["description"] = json!(description);
                }
                option
            })
            .collect();
        if !options.is_empty() {
            row["options"] = Value::Array(options);
        }
        questions.push(row);
    }
    if questions.is_empty() {
        return Err(Error::bad("questions must contain at least one question"));
    }
    Ok(json!({"questions":questions}))
}

fn prepare_tool(name: &str, id: &str, args: &Value) -> Result<Value, Error> {
    if let Some((result, control)) = bore_agent::planning::progress(name, id, args) {
        return Ok(json!({"result":result,"control":control}));
    }
    let (kind, payload) = match name {
        "AskUserQuestion" => ("plan_question", questions(&args["questions"])?),
        "ExitPlanMode" => {
            let plan = param(args, "plan")?.trim();
            (
                "plan_approval",
                json!({"action":"exit","title":"计划已完成，是否进入执行？","description":plan}),
            )
        }
        _ => return Err(Error::bad("Unknown planning tool.")),
    };
    // Both the live card and the replayed pending request describe the same plan.
    let mut input = payload.clone();
    if name == "ExitPlanMode" {
        input["plan"] = payload["description"].clone();
    }
    Ok(
        json!({"control":{"interaction":{"type":kind,"requestId":id,"payload":payload}},"input":input}),
    )
}

pub(crate) async fn prepare(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    internal_user(&state, &headers).await?;
    prepare_tool(param(&body, "name")?, param(&body, "id")?, &body["input"]).map(Json)
}

/// Convert a gateway decision to a tool observation, never the reverse.
pub(crate) fn with_result(kind: &str, mut decision: Value) -> Value {
    let approval = match kind {
        "plan_question" => false,
        "plan_approval" => true,
        _ => return decision,
    };
    let content = match decision["decision"].as_str() {
        Some("approve") if approval => {
            "User has approved your plan. You can now start coding.".to_owned()
        }
        Some("approve") => {
            let answers = decision["answers"]
                .as_object()
                .or_else(|| decision["updatedInput"]["answers"].as_object())
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| {
                    let v = v.as_str()?.trim();
                    (!v.is_empty()).then(|| format!("{k:?}={v:?}"))
                })
                .collect::<Vec<_>>()
                .join(", ");
            if answers.is_empty() {
                "User acknowledged the questions without a specific answer.".to_owned()
            } else {
                format!(
                    "User has answered your questions: {answers}. You can now continue with the user's answers in mind."
                )
            }
        }
        Some("reject") => {
            let reason = decision["note"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(if approval {
                    "The user declined execution. Stay read-only and wait for further direction."
                } else {
                    "User declined to answer the questions."
                });
            decision["toolResult"] = json!({"content":reason,"isError":true});
            return decision;
        }
        _ => return Value::Null,
    };
    decision["toolResult"] = json!({"content":content});
    decision
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_use_stable_ids_and_canonical_options() {
        let args = json!({"questions":[{"id":" answer ","header":" Header ","question":"Question?",
            "options":[{"label":" "},{"label":"Copy","description":"Example","secret":"ignored"}]},
            {"question":" "},{"question":"Other?"}],"approved":true});
        let reply = prepare_tool("AskUserQuestion", "t1", &args).unwrap();
        assert_eq!(
            reply["input"],
            json!({"questions":[{"id":"answer","header":"Header","question":"Question?",
            "options":[{"label":"Copy","description":"Example"}]},{"id":"q_3","question":"Other?"}]})
        );
        assert_eq!(
            reply["control"]["interaction"],
            json!({"type":"plan_question","requestId":"t1","payload":reply["input"]})
        );
        assert!(reply.get("result").is_none());
    }

    #[test]
    fn invalid_questions_and_empty_approvals_are_not_displayed() {
        for value in [
            json!([]),
            json!([{"question":" "}]),
            json!([{"question":"ok","options":[{}]}]),
            json!([{"question":3}]),
            json!([{"question":"A","id":"x"},{"question":"B","id":" x "}]),
        ] {
            assert!(prepare_tool("AskUserQuestion", "t", &json!({"questions":value})).is_err());
        }
        assert!(prepare_tool("ExitPlanMode", "t", &json!({"plan":" "})).is_err());
        assert!(prepare_tool("SomethingElse", "t", &json!({})).is_err());
    }

    #[test]
    fn plans_require_a_real_decision_and_propagate_rejections() {
        let plan = prepare_tool(
            "ExitPlanMode",
            "id",
            &json!({"plan":" test ","approved":true}),
        )
        .unwrap();
        assert_eq!(
            plan["control"]["interaction"]["payload"]["description"],
            "test"
        );
        assert_eq!(plan["input"]["plan"], "test");
        assert!(plan["input"].get("approved").is_none());
        for decision in [Value::Null, json!({"decision":"other","approved":true})] {
            assert!(with_result("plan_approval", decision).is_null());
        }
        let rejected = with_result(
            "plan_approval",
            json!({"decision":"reject","note":"not yet"}),
        );
        assert_eq!(
            rejected["toolResult"],
            json!({"content":"not yet","isError":true})
        );
        let approved = with_result("plan_approval", json!({"decision":"approve"}));
        assert_eq!(approved["decision"], "approve");
        assert!(
            approved["toolResult"]["content"]
                .as_str()
                .unwrap()
                .contains("approved")
        );
    }

    #[test]
    fn answer_compatibility_and_legacy_progress() {
        let response = with_result(
            "plan_question",
            json!({"decision":"approve","updatedInput":{"answers":{"code":"  yes ","empty":" ","other":5}}}),
        );
        let text = response["toolResult"]["content"].as_str().unwrap();
        assert!(text.contains(r#""code"="yes""#));
        assert!(!text.contains("other") && !text.contains("empty"));
        let legacy = prepare_tool(
            "update_plan",
            "t",
            &json!({"plan":[{"step":"first","status":"pending"}]}),
        )
        .unwrap();
        assert_eq!(legacy["control"]["interaction"]["type"], "plan_progress");
        assert_eq!(legacy["result"]["content"], "Plan updated.");
    }
}
