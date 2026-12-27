use super::*;

#[test]
fn strict_device_ids_and_input_options() {
    let id = Uuid::new_v4();
    let device = json!({"kind":"connector","deviceId":id.to_string(),"grantId":id.to_string()});
    assert_eq!(device_access(Some(&device)).unwrap(), device);
    assert!(device_access(None).unwrap().is_null());
    assert!(device_access(Some(&json!({"kind":"remote-vm"}))).is_ok());
    for bad in [
        Value::Null,
        json!({"kind":"remote-vm","deviceId":id.to_string()}),
        json!({"kind":"connector","deviceId":"not-an-id","grantId":id.to_string()}),
        json!({"kind":"connector","deviceId":id.simple().to_string(),"grantId":id.to_string()}),
        json!({"kind":"connector","deviceId":id.to_string(),"grantId":id.to_string(),"userId":"other"}),
    ] {
        assert!(device_access(Some(&bad)).is_err());
    }
    assert_eq!(
        selected_skills(&json!({"selectedSkill":" other ","selectedSkills":[" Test ",null,3,""]})),
        ["Test"]
    );
    assert_eq!(
        selected_skills(&json!({"selectedSkill":" docx "})),
        ["docx"]
    );
    assert_eq!(
        reasoning_effort(&json!({"reasoning_effort":" XHIGH "})).as_deref(),
        Some("xhigh")
    );
    assert_eq!(
        reasoning_effort(&json!({"reasoningEffort":"invalid"})),
        None
    );
}

#[test]
fn web_ignores_client_history_but_stateless_accepts_validated_messages() {
    let raw = json!([
        {"role":"system","content":"rules"},
        {"role":"user","content":"first"},
        {"role":"assistant","content":"reply"},
        {"role":"user","content":"next","uuid":"fixed"},
    ]);
    let (user, history) = messages::incoming(&raw, json!([]), false).unwrap();
    assert_eq!(user["uuid"], "fixed");
    assert!(history.is_empty());
    let (_, prior) = messages::incoming(&raw, json!([]), true).unwrap();
    assert_eq!(prior.len(), 3);
    assert_eq!(messages::directives(&prior), ["rules"]);
    assert_eq!(prior[1], raw[1]);
    assert!(messages::incoming(&json!([null, {}]), json!([]), false).is_err());
    assert!(messages::incoming(&json!([{"role":"assistant"}]), json!([]), false).is_err());
}

#[test]
fn quotes_and_attachment_metadata_reach_the_model_without_rewriting_the_user_turn() {
    let raw = json!([{"type":"user","message":{"role":"user","content":[
        {"type":"text","text":"question"},
        {"type":"attachment","name":"note","storage_path":"/.files/note","mime_type":"text/plain"}
    ]},"additional_kwargs":{"selectionQuotes":[null,{"text":"  "},{"text":" first\nsecond ","role":"assistant","messageId":" id "}]}}]);
    let (user, _) = messages::incoming(&raw, json!([]), false).unwrap();
    assert_eq!(
        user["meta"]["selectionQuotes"],
        json!([{"id":"quote-1","text":"first\nsecond","role":"assistant","messageId":"id"}])
    );
    let payload = messages::payload(&user);
    assert_eq!(
        messages::attachments(&payload["content"]),
        ["note: /.files/note"]
    );
    assert_eq!(user["message"]["content"], raw[0]["message"]["content"]);
    let turns = history(&json!({"messages":[payload]}), &json!({}));
    assert_eq!(
        turns[0]["content"],
        "[用户引用的对话片段]\n> first\n> second\n\n请重点围绕以上引用的内容回答下面的问题：\nquestion\n[attachment] name=note path=/.files/note mime=text/plain"
    );
    let response = assistant(
        json!([{"type":"tool_use","input":{"secret":"ignored"}},{"type":"text","text":"ok"}]),
        json!({"model":"abc"}),
    );
    assert_eq!(response["message"]["model"], "abc");
    assert_eq!(response["uuid"].as_str().unwrap().len(), 24);
    assert_eq!(text(&response["message"]["content"]), "ok");
}

#[test]
fn image_and_approval_stay_on_the_same_question() {
    let image = json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"aGVsbG8="}});
    let (user, _) = messages::incoming(
        &json!([{"role":"user","content":"Read the cover"}]),
        json!([image]),
        false,
    )
    .unwrap();
    let (again, _) = messages::incoming(&json!([user]), json!([image]), false).unwrap();
    assert_eq!(user, again);
    let prepared = json!({"messages":[messages::payload(&user)],"historyMessages":[
        {"additional_kwargs":{"permissionApprovalResponse":{"decision":"allow","toolName":"Read"}}}
    ]});
    assert_eq!(
        history(&prepared, &Value::Null),
        vec![json!({"role":"user","content":[
            {"type":"text","text":"Read the cover"},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,aGVsbG8="}},
            {"type":"text","text":"[User approved permission for Read.]"}
        ]})]
    );
}

#[test]
fn replay_requires_matching_identity_and_complete_tool_groups() {
    let env = json!({"model":"sol","permission":"default"});
    let calls = json!({"role":"assistant","tool_calls":[{"id":"a","type":"function","function":{"name":"Read","arguments":"{}"}}]});
    let observed = json!({"role":"tool","tool_call_id":"a","content":"observed"});
    let current = json!({"role":"user","content":"second"});
    let saved = json!([{"role":"user","content":"first"},calls,observed,{"role":"assistant","content":"done"}]);
    let mut prepared = json!({
        "checkpoint":{"version":1,"identity":identity(&env),"messages":saved},
        "messages":[current],"currentMessages":[current]
    });
    let replayed = history(&prepared, &env);
    assert_eq!(replayed[..4], saved.as_array().unwrap()[..]);
    assert_eq!(replayed.last(), Some(&current));
    assert_eq!(history(&prepared, &json!(identity(&env))), replayed);
    assert_eq!(
        history(&prepared, &json!({"model":"changed"})),
        vec![current.clone()]
    );
    for invalid in [
        json!([observed]),
        json!([calls]),
        json!([{"role":"assistant","tool_calls":[{"id":"a"},{"id":"a"}]},observed]),
        json!([{"role":"system","content":"unexpected instructions"}]),
    ] {
        prepared["checkpoint"]["messages"] = invalid;
        assert_eq!(history(&prepared, &env), vec![current.clone()]);
    }
}

#[test]
fn skills_use_canonical_storage_and_public_editor_paths() {
    let prepared = json!({"target":{"kind":"skill","name":"guide"}});
    let raw = json!({
        " /SKILL.md ":{"code":"name: guide"},
        "scripts\\run.py":{"code":"ok","other":true},
        "/guide/data.txt":{"code":"input"},
        "/skills/guide/other.txt":{"code":"other"},
        "/result.txt":{"code":"result"},
        "/ignore":{"code":false}
    });
    assert_eq!(
        file_event(&prepared, &raw),
        json!({
            "/guide/SKILL.md":{"code":"name: guide"},
            "/guide/scripts/run.py":{"code":"ok"},
            "/guide/data.txt":{"code":"input"},
            "/guide/other.txt":{"code":"other"},
            "/result.txt":{"code":"result"}
        })
    );
    let public = file_event(&prepared, &raw);
    let stored = files::stored(public, &json!("guide"));
    assert_eq!(stored["/skills/guide/data.txt"]["code"], "input");
    assert_eq!(stored["/skills/guide/SKILL.md"]["code"], "name: guide");
    let base = json!({"/file":{"code":"base"}});
    let combined = files::with_uploads(
        &base,
        json!({"/file":{"code":"other"},"/upload":{"code":"asset"}}),
    );
    assert_eq!(combined["/file"], base["/file"]);
    assert_eq!(combined["/upload"]["code"], "asset");
    assert!(base.get("/upload").is_none());
}
