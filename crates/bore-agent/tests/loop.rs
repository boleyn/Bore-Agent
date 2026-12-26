use bore_agent::{Host, ModelStream, ToolCall, async_trait, run};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Mutex;
use tokio::sync::mpsc;

#[derive(Default)]
struct Script {
    responses: Mutex<VecDeque<Vec<Value>>>,
    requests: Mutex<Vec<Value>>,
    events: Mutex<Vec<Value>>,
    tools: Mutex<Vec<Value>>,
    parallel: Mutex<Vec<Value>>,
    archives: Mutex<Vec<String>>,
}

fn model_input(tools: &[&str]) -> Value {
    let definitions: Vec<_> = tools.iter().map(|name| {
        json!({"type":"function","function":{"name":name,"parameters":{"type":"object"}}})
    }).collect();
    json!({"model":"fixture","messages":[{"role":"user","content":"go"}],"tools":definitions,"systemPrompt":"rules","maxIterations":6})
}
fn call(name: &str, id: &str, args: Value) -> Value {
    json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,"function":{"name":name,"arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]})
}
fn answer(text: &str) -> Value {
    json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}]})
}

impl Script {
    fn reply(&self, chunks: Vec<Value>) {
        self.responses.lock().unwrap().push_back(chunks);
    }
}

#[async_trait]
impl Host for Script {
    async fn emit(&self, event: &str, data: Value) -> Result<(), String> {
        self.events
            .lock()
            .unwrap()
            .push(json!({"event":event,"data":data}));
        Ok(())
    }
    async fn model(&self, body: Value) -> Result<ModelStream, String> {
        self.requests.lock().unwrap().push(body);
        let chunks = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected request");
        let (tx, rx) = mpsc::channel(16);
        for chunk in chunks {
            tx.send(if chunk.is_null() {
                Err("disconnect".into())
            } else {
                Ok(chunk)
            })
            .await
            .unwrap();
        }
        Ok(rx)
    }
    async fn tool(&self, name: &str, id: &str, input: Value, mode: &str) -> Result<Value, String> {
        self.tools
            .lock()
            .unwrap()
            .push(json!({"id":id,"name":name,"args":input,"mode":mode}));
        if name == "call_dynamic_tool" && input["tool_name"] == "ExitPlanMode" {
            return Ok(json!({"content":"OK","approved":true,"pendingInteraction":true}));
        }
        if name == "Wait" {
            return std::future::pending().await;
        }
        if name == "call_dynamic_tool" && input["tool_name"] == "Agent" {
            return Ok(json!({"content":"done","runUsage":{"calls":3,"totalTokens":55}}));
        }
        if name == "Read" {
            return Ok(json!({"content":"例".repeat(15000)}));
        }
        Ok(json!({"content":"done"}))
    }
    async fn tools(&self, calls: &[ToolCall<'_>]) -> Result<Vec<Value>, String> {
        self.parallel.lock().unwrap().push(json!(calls));
        Ok(vec![
            json!({"content":"frontend evidence", "runUsage":{"calls":2,"totalTokens":33}}),
            json!({"content":"backend unavailable", "isError":true}),
        ])
    }
    async fn archive(&self, text: String) -> Result<String, String> {
        let mut data = self.archives.lock().unwrap();
        data.push(text);
        Ok(format!("host/{}.txt", data.len()))
    }
}

fn delegation_batch() -> Value {
    let calls = ["frontend","backend","docs","background","release"].into_iter().enumerate()
        .map(|(i, prompt)| {
            let args = json!({"tool_name":"Agent","arguments":{"prompt":prompt,"background":prompt=="background"}});
            json!({"index":i,"id":prompt,"type":"function","function":{
                "name":"call_dynamic_tool","arguments":args.to_string()
            }})
        }).collect::<Vec<_>>();
    json!({"choices":[{"delta":{"tool_calls":calls},"finish_reason":"tool_calls"}]})
}

#[tokio::test]
async fn parallel_research_is_bounded_ordered_and_isolates_errors() {
    let h = Script::default();
    h.reply(vec![delegation_batch()]);
    h.reply(vec![answer("summary")]);
    let mut input = model_input(&["call_dynamic_tool"]);
    input["permissionMode"] = json!("plan");
    let result = run(input, &h).await.unwrap();
    let groups = h.parallel.lock().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0][0]["id"], "frontend");
    assert_eq!(groups[0][1]["id"], "backend");
    assert_eq!(groups[0][1]["mode"], "plan");
    assert_eq!(h.tools.lock().unwrap().len(), 3);
    assert_eq!(result["messages"][2]["content"], "frontend evidence");
    assert_eq!(result["messages"][3]["content"], "backend unavailable");
    assert_eq!(result["messages"][5]["tool_call_id"], "background");
    assert_eq!(result["runUsage"]["totalTokens"], 198);
    let events = h.events.lock().unwrap();
    assert_eq!(events.last().unwrap()["data"]["failedToolsCount"], 1);
}

#[tokio::test]
async fn normal_delegation_is_serial_and_children_cannot_delegate() {
    for subagent in [false, true] {
        let h = Script::default();
        h.reply(vec![delegation_batch()]);
        h.reply(vec![answer("summary")]);
        let mut input = model_input(&["call_dynamic_tool"]);
        input["isSubagent"] = json!(subagent);
        if subagent {
            input["permissionMode"] = json!("plan");
            input["parentToolUseId"] = json!("owner");
        }
        run(input, &h).await.unwrap();
        assert!(h.parallel.lock().unwrap().is_empty());
        assert_eq!(h.tools.lock().unwrap().len(), if subagent { 0 } else { 5 });
        if subagent {
            let events = h.events.lock().unwrap();
            assert!(
                events
                    .iter()
                    .all(|e| e["data"]["parent_agent_tool_use_id"] == "owner")
            );
        }
    }
}

#[tokio::test]
async fn delegated_usage_included_without_inflating_parent_iterations() {
    let h = Script::default();
    h.reply(vec![call(
        "call_dynamic_tool",
        "child",
        json!({
            "tool_name":"Agent", "arguments":{"prompt":"check the build"}
        }),
    )]);
    let mut last = answer("done");
    last["usage"] = json!({"prompt_tokens":3,"completion_tokens":1});
    h.reply(vec![last]);
    let result = run(model_input(&["call_dynamic_tool"]), &h).await.unwrap();
    assert_eq!(result["runUsage"], json!({"calls":5,"totalTokens":59}));
    let events = h.events.lock().unwrap();
    assert_eq!(events.last().unwrap()["data"]["iterations"], 2);
}

#[tokio::test]
async fn tool_id_order_is_stable_across_interleaved_streams_and_usage_is_aggregated() {
    let h = Script::default();
    h.reply(vec![
        json!({"choices":[{"delta":{"reasoning_content":"thinking","tool_calls":[{"index":1,"id":"b","function":{"name":"Bash","arguments":"{\"command\":"}}]}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"Bash","arguments":"{\"command\":\"one\"}"}},{"index":1,"function":{"arguments":"\"two\"}"}}]},"finish_reason":"tool_calls"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":30,"completion_tokens":10}}),
    ]);
    h.reply(vec![json!({"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":50,"completion_tokens":1,"prompt_tokens_details":{"cached_tokens":27}}})]);
    let result = run(model_input(&["Bash"]), &h).await.unwrap();
    assert_eq!(result["assistantText"], "ok");
    assert_eq!(result["runUsage"], json!({"calls":2,"totalTokens":91}));
    assert_eq!(result["usage"]["cached_input_tokens"], 27);
    let tools = h.tools.lock().unwrap();
    assert_eq!(tools[0]["args"]["command"], "one");
    assert_eq!(tools[1]["args"]["command"], "two");
    let requests = h.requests.lock().unwrap();
    let replay = &requests[1]["messages"];
    assert_eq!(replay[2]["reasoning_content"], "thinking");
    assert_eq!(replay[3]["tool_call_id"], "a");
    assert_eq!(replay[4]["tool_call_id"], "b");
    let events = h.events.lock().unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e["data"]["subtype"] == "tool_result")
            .count(),
        2
    );
    assert_eq!(events.last().unwrap()["data"]["phase"], "session_summary");
}

#[tokio::test]
async fn disabled_undeclared_and_malformed_calls_do_not_execute() {
    let h = Script::default();
    h.reply(vec![call("Write", "w", json!({}))]);
    h.reply(vec![call(
        "call_dynamic_tool",
        "d",
        json!({"tool_name":"Bash","arguments":{}}),
    )]);
    let mut broken = call("Read", "r", json!({}));
    broken["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"] = json!("{");
    h.reply(vec![broken]);
    h.reply(vec![call("Read", "fixed", json!({"path":"a"}))]);
    h.reply(vec![answer("done")]);
    let mut input = model_input(&["Read", "call_dynamic_tool"]);
    input["permissionMode"] = json!("plan");
    let result = run(input, &h).await.unwrap();
    let tools = h.tools.lock().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["id"], "fixed");
    assert_eq!(h.archives.lock().unwrap()[0].chars().count(), 15000);
    let transcript = &result["messages"];
    for (i, s) in [
        (2, "Unknown tool"),
        (4, "disabled"),
        (6, "Invalid JSON"),
        (8, "host/1.txt"),
    ] {
        assert!(transcript[i]["content"].as_str().unwrap().contains(s));
    }
}

#[tokio::test]
async fn approved_plan_changes_the_available_tools_and_system_prompt() {
    let h = Script::default();
    let mut input = model_input(&["call_dynamic_tool"]);
    input["permissionMode"] = json!("plan");
    input["executionTools"] = model_input(&["Write"])["tools"].clone();
    input["executionPrompt"] = json!("execute");
    h.reply(vec![call(
        "call_dynamic_tool",
        "plan",
        json!({"tool_name":"ExitPlanMode","arguments":{"plan":"do"}}),
    )]);
    h.reply(vec![call("Write", "edit", json!({"path":"example"}))]);
    h.reply(vec![answer("done")]);
    let result = run(input, &h).await.unwrap();
    assert_eq!(result["permissionMode"], "default");
    assert_eq!(result["pendingInteraction"], true);
    assert_eq!(h.tools.lock().unwrap()[1]["mode"], "default");
    assert_eq!(
        h.requests.lock().unwrap()[1]["messages"][0]["content"],
        "execute"
    );
    assert_eq!(result["assistantBlocks"][0]["name"], "ExitPlanMode");
}

#[tokio::test]
async fn goal_continues_until_status_is_persisted() {
    let h = Script::default();
    let mut input = model_input(&["update_goal"]);
    input["goal"] = json!({"objective":"test","status":"active"});
    h.reply(vec![answer("interim")]);
    h.reply(vec![call(
        "update_goal",
        "update",
        json!({"status":"complete","evidence":"verified"}),
    )]);
    h.reply(vec![answer("done")]);
    let result = run(input, &h).await.unwrap();
    assert_eq!(result["goal"]["status"], "complete");
    assert_eq!(result["messages"][2]["role"], "developer");
    assert_eq!(result["assistantText"], "done");
}

#[tokio::test]
async fn lost_model_stream_never_executes_pending_commands() {
    let h = Script::default();
    h.reply(vec![
        call("Bash", "c", json!({"command":"echo ok"})),
        Value::Null,
    ]);
    let err = run(model_input(&["Bash"]), &h).await.unwrap_err();
    assert_eq!(err, "disconnect");
    assert!(h.tools.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rejected_finish_reason_or_malformed_wire_arguments_skip_all_tools() {
    for reason in ["length", "content_filter", "error", "malformed"] {
        let h = Script::default();
        let mut chunk = call("Bash", "c", json!({"command":"true"}));
        if reason == "malformed" {
            chunk["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"] = json!([]);
        } else {
            chunk["choices"][0]["finish_reason"] = json!(reason);
        }
        h.reply(vec![chunk]);
        assert!(run(model_input(&["Bash"]), &h).await.is_err());
        assert!(h.tools.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn large_observation_fits_small_context_without_repeating_the_tool() {
    let h = Script::default();
    let mut input = model_input(&["Read"]);
    input["maxContext"] = json!(2048);
    h.reply(vec![call("Read", "file", json!({"file_path":"/notes"}))]);
    h.reply(vec![answer("summary")]);
    let result = run(input, &h).await.unwrap();
    assert_eq!(h.tools.lock().unwrap().len(), 1);
    let preview = result["messages"][2]["content"].as_str().unwrap();
    assert!(preview.chars().count() <= 512);
    assert!(preview.contains("host/1.txt"));
    assert!(preview.ends_with("例"));
}

#[tokio::test]
async fn context_compaction_retains_the_last_request_and_an_unconsumed_tool_round() {
    let h = Script::default();
    let mut input = model_input(&["Bash"]);
    input["maxContext"] = json!(2048);
    input["messages"] = json!([
        {"role":"user","content":"旧".repeat(2500)},
        {"role":"assistant","content":"old reply"},
        {"role":"user","content":"current request"},
        {"role":"assistant","tool_calls":[{"id":"cmd","type":"function","function":{"name":"Bash","arguments":"{}"}}]},
        {"role":"tool","tool_call_id":"cmd","content":"new result"}
    ]);
    let mut notes = answer("preserve older decisions");
    notes["usage"] = json!({"total_tokens":12});
    h.reply(vec![notes]);
    h.reply(vec![answer("summary")]);
    let result = run(input, &h).await.unwrap();
    assert_eq!(result["runUsage"], json!({"calls":2,"totalTokens":12}));
    assert_eq!(result["assistantText"], "summary");
    assert!(
        result["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("preserve older decisions")
    );
    let requests = h.requests.lock().unwrap();
    assert_eq!(requests[0]["bore_compaction"], true);
    assert!(requests[0].get("tools").is_none());
    assert_eq!(h.archives.lock().unwrap().len(), 1);
    assert_eq!(result["messages"][1]["content"], "current request");
    assert_eq!(result["messages"][2]["tool_calls"][0]["id"], "cmd");
    assert_eq!(result["messages"][3]["tool_call_id"], "cmd");
    assert!(
        h.events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e["data"]["subtype"] == "compact_boundary")
    );
}

#[tokio::test]
async fn stalled_tool_is_dropped_on_cancellation() {
    let h = Script::default();
    h.reply(vec![call("Wait", "w", json!({}))]);
    let fut = run(model_input(&["Wait"]), &h);
    let timeout = tokio::time::timeout(std::time::Duration::from_millis(25), fut).await;
    assert!(timeout.is_err());
    assert_eq!(h.requests.lock().unwrap().len(), 1);
    assert_eq!(h.tools.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn reclaim_only_finished_discovery_without_a_summary_request() {
    let h = Script::default();
    let mut input = model_input(&[]);
    let contents = "Archived tool schema. ".repeat(3000);
    input["maxContext"] = json!(8192);
    input["messages"] = json!([
        {"role":"user","content":"Find a tool"},
        {"role":"assistant","tool_calls":[{"id":"search","function":{"name":"search_tools","arguments":"{}"}}]},
        {"role":"tool","tool_call_id":"search","content":contents},
        {"role":"assistant","content":"Found it"},
        {"role":"user","content":"Continue"}
    ]);
    h.reply(vec![answer("ready")]);
    let result = run(input, &h).await.unwrap();
    let messages = &result["messages"];
    assert_eq!(h.archives.lock().unwrap().as_slice(), &[contents]);
    assert_eq!(h.requests.lock().unwrap().len(), 1);
    assert!(
        messages[2]["content"]
            .as_str()
            .unwrap()
            .starts_with("Earlier discovery result archived")
    );
    assert_eq!(messages[4]["content"], "Continue");
}

#[tokio::test]
async fn repeated_compaction_keeps_constraints_while_summary_is_offline() {
    let h = Script::default();
    let mut input = model_input(&[]);
    let constraint = "Only edit the report.";
    let mut history = vec![json!({"role":"user","content":constraint})];
    input["maxContext"] = json!(8192);
    for current in ["Check report 41", "Continue"] {
        history.push(json!({"role":"assistant","content":"old ".repeat(10000)}));
        history.push(json!({"role":"user","content":current}));
        input["messages"] = Value::Array(history);
        h.reply(vec![Value::Null]);
        h.reply(vec![answer("working")]);
        let result = run(input.clone(), &h).await.unwrap();
        history = result["messages"].as_array().unwrap().clone();
        assert!(history[0]["content"].as_str().unwrap().contains(constraint));
        assert_eq!(history[history.len() - 2]["content"], current);
    }
    assert_eq!(h.archives.lock().unwrap().len(), 2);
    assert_eq!(h.requests.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn checkpoint_cannot_execute_tools_or_emit_text_to_ui() {
    let h = Script::default();
    let mut input = model_input(&["Bash"]);
    input["maxContext"] = json!(8192);
    input["messages"] = json!([
        {"role":"user","content":"Old request"},
        {"role":"assistant","content":"large ".repeat(10000)},
        {"role":"user","content":"Current request"}
    ]);
    let mut untrusted = call("Bash", "bad", json!({"command":"false"}));
    untrusted["choices"][0]["delta"]["content"] = json!("bad summary");
    h.reply(vec![untrusted]);
    h.reply(vec![answer("ok")]);
    let result = run(input, &h).await.unwrap();
    assert!(h.tools.lock().unwrap().is_empty());
    assert!(!result.to_string().contains("bad summary"));
    assert!(
        h.events
            .lock()
            .unwrap()
            .iter()
            .all(|e| e["data"]["text"] != "bad summary")
    );
}

#[tokio::test]
async fn long_unicode_request_is_archived_and_keeps_both_ends() {
    let h = Script::default();
    let mut input = model_input(&[]);
    let message = format!("start {} end", "大段文本😊".repeat(10000));
    input["maxContext"] = json!(8192);
    input["messages"] = json!([{"role":"user","content":message}]);
    h.reply(vec![answer("ok")]);
    let result = run(input, &h).await.unwrap();
    let preview = result["messages"][1]["content"].as_str().unwrap();
    assert!(preview.starts_with("start") && preview.ends_with("end"));
    assert!(preview.contains("host/1.txt"));
    assert!(h.archives.lock().unwrap()[0].contains(&message));
    assert_eq!(h.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn native_signature_survives_tool_replay_without_entering_the_tool() {
    let h = Script::default();
    let mut event = call("Bash", "native", json!({"command":"one"}));
    event["choices"][0]["delta"]["tool_calls"][0]["extra_content"]["google"]["thought_signature"] =
        json!("opaque-signature");
    h.reply(vec![event]);
    h.reply(vec![answer("done")]);
    run(model_input(&["Bash"]), &h).await.unwrap();
    let requests = h.requests.lock().unwrap();
    assert_eq!(
        requests[1]["messages"][2]["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
        "opaque-signature"
    );
    assert_eq!(h.tools.lock().unwrap()[0]["args"], json!({"command":"one"}));
    assert!(
        !json!(*h.events.lock().unwrap())
            .to_string()
            .contains("opaque-signature")
    );
}

#[tokio::test]
async fn general_children_can_edit_the_workspace_but_cannot_use_parent_connections() {
    for subagent in [true, false] {
        let h = Script::default();
        h.reply(vec![call("DeviceBash", "device", json!({}))]);
        h.reply(vec![call("LocalBrowser", "browser", json!({}))]);
        h.reply(vec![call(
            "call_dynamic_tool",
            "external",
            json!({"tool_name":"mcp__books__list","arguments":{}}),
        )]);
        h.reply(vec![call("Write", "file", json!({}))]);
        h.reply(vec![answer("done")]);
        let mut input = model_input(&["DeviceBash", "LocalBrowser", "call_dynamic_tool", "Write"]);
        input["isSubagent"] = json!(subagent);
        run(input, &h).await.unwrap();
        let tools = h.tools.lock().unwrap();
        assert_eq!(tools.len(), if subagent { 1 } else { 4 });
        assert_eq!(tools.last().unwrap()["name"], "Write");
    }
}
