use super::*;
use std::collections::BTreeSet;

fn fixture(cloud: bool, child: bool, disabled: Value) -> Permissions {
    Permissions::new(
        &json!({"deviceAccess":{"kind":"connector","deviceId":"device","grantId":"grant"}}),
        &json!({"policy":{"disabled":disabled},"mcp":[
            {"name":"books","displayName":"Library","apiKey":"private-mcp-marker"}
        ]}),
        &json!({"memoryEnabled":true}),
        cloud,
        child,
    )
}

fn names(snapshot: &Snapshot) -> BTreeSet<&str> {
    snapshot.catalog["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect()
}

#[test]
fn snapshots_separate_hosts_goals_devices_and_approvals() {
    let permissions = fixture(true, false, json!([]));
    let plan = permissions.snapshot("plan");
    assert_eq!(plan.host_tools(), ["Read", "Glob", "Grep"]);
    let list = names(&plan);
    assert!(list.contains("ExitPlanMode") && list.contains("AskUserQuestion"));
    assert!(list.contains("session_search") && !list.contains("Memory") && !list.contains("Skill"));
    for hidden in [
        "Bash",
        "Write",
        "Edit",
        "LocalBrowser",
        "DeviceBash",
        "ScheduleTask",
        "update_goal",
        "publish_site",
    ] {
        assert!(!list.contains(hidden), "{hidden}");
        assert!(plan.validated(hidden, &json!({})).is_err());
    }
    let execution = permissions.snapshot("default");
    assert_eq!(
        execution.host_tools(),
        ["Read", "Write", "Edit", "Glob", "Grep", "Bash"]
    );
    let list = names(&execution);
    assert!(list.contains("LocalBrowser") && list.contains("DeviceBash"));
    assert!(!list.contains("ExitPlanMode") && !list.contains("update_goal"));
    assert!(names(&permissions.snapshot("goal")).contains("update_goal"));
    assert_eq!(
        execution.catalog["sources"],
        json!([{"id":"books","label":"Library"}])
    );
    assert!(!execution.catalog.to_string().contains("private-mcp-marker"));
    let connector = fixture(false, false, json!([])).snapshot("default");
    let list = names(&connector);
    assert!(list.contains("Skill") && list.contains("Memory") && !list.contains("session_search"));
    assert_eq!(
        list.len(),
        connector.catalog["tools"].as_array().unwrap().len()
    );
}

#[test]
fn child_contexts_and_policy_never_inherit_parent_grants() {
    let policy = fixture(false, true, json!([]));
    assert!(policy.sources.is_empty());
    let research = policy.snapshot("plan");
    let list = names(&research);
    assert!(list.contains("Read") && list.contains("WebFetch"));
    assert!(list.is_subset(&BTreeSet::from([
        "Read",
        "Glob",
        "Grep",
        "WebSearch",
        "WebFetch"
    ])));
    let child = policy.snapshot("default");
    for name in [
        "Agent",
        "AgentTask",
        "AskUserQuestion",
        "LocalBrowser",
        "DeviceBash",
        "get_site_status",
        "CreateLibrarySpace",
        "ScheduleTask",
    ] {
        assert!(!names(&child).contains(name), "{name}");
    }
    let limited = fixture(
        true,
        false,
        json!([
            "mcp",
            "file",
            "terminal",
            "skills",
            "memory",
            "site-connections"
        ]),
    );
    assert!(limited.sources.is_empty() && !limited.enabled("skills"));
    let denied = limited.snapshot("default");
    assert!(denied.host_tools().is_empty());
    for name in [
        "Read",
        "Bash",
        "DeviceBash",
        "session_search",
        "publish_site",
        "ConnectSitePlugin",
    ] {
        assert!(!names(&denied).contains(name), "{name}");
    }
}

#[test]
fn disclosure_and_argument_validation_are_independent() {
    let snapshot = fixture(true, false, json!([])).snapshot("default");
    assert!(snapshot.unpack("AskUserQuestion", &json!({})).is_err());
    for value in [
        json!({"tool_name":"call_dynamic_tool","arguments":{}}),
        json!({"tool_name":"search_tools","arguments":{}}),
        json!({"tool_name":"Agent","arguments":[]}),
    ] {
        assert!(snapshot.unpack("call_dynamic_tool", &value).is_err());
    }
    let input = json!({"tool_name":"Agent","arguments":{"prompt":"Inspect"}});
    let (name, args) = snapshot.unpack("call_dynamic_tool", &input).unwrap();
    assert_eq!(snapshot.validated(name, args).unwrap(), "Agent");
    assert!(snapshot.validated("Agent", &json!({"prompt":1})).is_err());
    assert!(
        snapshot
            .validated("session_search", &json!({"query":"q","limit":11}))
            .is_err()
    );
    assert!(
        snapshot
            .validated("CreateLibrarySpace", &json!({"name":"n","owner":"other"}))
            .is_err()
    );
    assert!(
        snapshot
            .validated("ReadLibraryPage", &json!({"pageId":"not-an-id"}))
            .is_err()
    );
    assert!(
        snapshot
            .validated("ScheduleTask", &json!({"title":"t","repeat":"never"}))
            .is_err()
    );
}

#[test]
fn browser_batch_validates_every_operation_before_delegating() {
    let snapshot = fixture(false, false, json!([])).snapshot("default");
    let batch = |operation: Value| {
        snapshot.validated("LocalBrowser",&json!({
        "mode":"dedicated","operation":{"action":"batch","actions":[{"action":"snapshot"},operation]}
    }))
    };
    assert!(batch(json!({"action":"navigate","url":"https://example.org"})).is_ok());
    for operation in [
        json!({"action":"navigate","url":"file:///tmp/data"}),
        json!({"action":"tabs","op":"new","url":"https://user:password@example.org"}),
        json!({"action":"screenshot","deviceId":"other"}),
        json!({"action":"fill_form","fields":[{"ref":"e1","value":"foo"},{"ref":"e1","value":false}]}),
        json!({"action":"batch","actions":[{"action":"reload"}]}),
    ] {
        assert!(batch(operation).is_err());
    }
}

#[test]
fn mcp_discovery_never_discloses_handles_or_plan_writes() {
    let remote = json!({"handle":"private-mcp-marker","tools":[
        {"name":"read","parameters":{"type":"object"},"readOnly":true},
        {"name":"write","parameters":{"type":"object"}}
    ]});
    let visible = remote::remote_tools(&remote, "books", true);
    assert_eq!(visible.as_array().unwrap().len(), 1);
    assert_eq!(visible[0]["name"], "mcp__books__read");
    assert!(!visible.to_string().contains("private-mcp-marker"));
    assert_eq!(
        remote::remote_tools(&remote, "books", false)
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let schema =
        json!({"type":"object","required":["value"],"properties":{"value":{"type":"integer"}}});
    assert!(remote::accepts(&schema, &json!({"value":1})));
    assert!(!remote::accepts(&schema, &json!({"value":"no"})));
    assert!(!remote::accepts(
        &json!({"$ref":"urn:unknown:external"}),
        &json!({})
    ));
}

#[test]
fn only_approved_plan_exits_can_change_mode() {
    let approval = json!("plan_approval");
    let ok = json!({"decision":"approve","toolResult":{"content":"yes"}});
    let resolve = |name: &str, mode: &str, kind: &Value, decision: Value| {
        interaction_result(name, mode, kind, decision)
    };
    assert_eq!(
        resolve("ExitPlanMode", "plan", &approval, ok.clone())["approved"],
        true
    );
    for denied in [
        resolve("AskUserQuestion", "plan", &approval, ok.clone()),
        resolve("ExitPlanMode", "plan", &json!("plan_question"), ok.clone()),
        resolve("ExitPlanMode", "default", &approval, ok),
        resolve("ExitPlanMode", "plan", &approval, Value::Null),
        resolve(
            "ExitPlanMode",
            "plan",
            &approval,
            json!({"approved":true,"decision":"reject"}),
        ),
        resolve(
            "ExitPlanMode",
            "plan",
            &approval,
            json!({"decision":"approve","toolResult":{"content":"no","isError":true}}),
        ),
    ] {
        assert_eq!(denied["approved"], false);
        assert_eq!(denied["pendingInteraction"], true);
    }
}
