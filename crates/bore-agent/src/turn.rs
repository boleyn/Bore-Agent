use crate::{
    Host, ToolCall,
    context::{self, Compaction, Limits},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::time::Instant;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    model: String,
    messages: Vec<Value>,
    #[serde(default)]
    system_prompt: String,
    #[serde(default)]
    tools: Vec<Value>,
    execution_prompt: Option<String>,
    execution_tools: Option<Vec<Value>>,
    permission_mode: Option<String>,
    reasoning_effort: Option<String>,
    temperature: Option<f64>,
    max_context: Option<usize>,
    max_iterations: Option<usize>,
    #[serde(default)]
    goal: Value,
    #[serde(default)]
    is_subagent: bool,
    parent_tool_use_id: Option<String>,
}

#[derive(Default)]
struct Metrics {
    iterations: u64,
    extra_calls: u64,
    compactions: u64,
    total: u64,
    prompt: u64,
    output: u64,
    calls: u64,
    failed: u64,
    last_usage: Value,
    interaction: bool,
}
impl Metrics {
    async fn record_usage<H: Host + ?Sized>(
        &mut self,
        host: &H,
        run: &Input,
        max_context: usize,
        usage: &Value,
    ) -> Result<(), String> {
        let prompt = usage["prompt_tokens"].as_u64().unwrap_or(0);
        let output = usage["completion_tokens"].as_u64().unwrap_or(0);
        let cached = usage["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .or_else(|| usage["prompt_cache_hit_tokens"].as_u64());
        let used = prompt.saturating_add(output);
        self.total = self
            .total
            .saturating_add(used.max(usage["total_tokens"].as_u64().unwrap_or(0)));
        self.prompt = self.prompt.max(prompt);
        self.output = self.output.saturating_add(output);
        self.last_usage = json!({"input_tokens":prompt,"output_tokens":output});
        if let Some(n) = cached {
            self.last_usage["cached_input_tokens"] = json!(n);
        }
        if !run.is_subagent {
            let mut status = json!({"phase":"context_usage","inputTokens":prompt,"outputTokens":output,"exposedToolCount":run.tools.len()});
            if let Some(n) = cached {
                status["cachedInputTokens"] = json!(n);
            }
            host.emit("status", status).await?;
            let percent = (100.0 * used as f64 / max_context as f64).min(100.0);
            host.emit(
                "status",
                json!({"text":"token_budget","tokenBudget":{
                    "used":used,"usedTokens":used,"total":max_context,"maxContext":max_context,
                    "percentage":percent,"usedPercent":percent,"model":run.model,
                    "remainingTokens":(max_context as u64).saturating_sub(used)
                }}),
            )
            .await?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    arguments: String,
    google_signature: Option<String>,
    started: bool,
}
impl Call {
    fn parsed(&self) -> Option<Value> {
        if self.arguments.trim().is_empty() {
            return Some(json!({}));
        }
        serde_json::from_str::<Value>(&self.arguments)
            .ok()
            .filter(Value::is_object)
    }
    fn display<'a>(&'a self, input: &'a Value) -> (&'a str, &'a Value) {
        if self.name == "call_dynamic_tool"
            && let Some(name) = input["tool_name"].as_str()
        {
            return (name, &input["arguments"]);
        }
        (&self.name, input)
    }
    fn message(&self) -> Value {
        let mut message = json!({"id":self.id,"type":"function","function":{"name":self.name,"arguments":if self.arguments.is_empty(){"{}"}else{&self.arguments}}});
        if let Some(signature) = &self.google_signature {
            message["extra_content"]["google"]["thought_signature"] = json!(signature);
        }
        message
    }

    async fn emit<H: Host + ?Sized>(
        &self,
        host: &H,
        parent: Option<&str>,
        phase: &str,
        input: &Value,
        result: Option<(&str, bool)>,
    ) -> Result<(), String> {
        let (name, display) = self.display(input);
        let mut data = json!({"subtype":phase,"id":self.id,"name":name,"input":display});
        if let Some(id) = parent {
            data["subtype"] = json!(format!("agent_{phase}"));
            data["parent_agent_tool_use_id"] = json!(id);
        }
        if let Some((content, error)) = result {
            data["content"] = json!(content);
            if error {
                data["is_error"] = Value::Bool(true);
            }
        }
        host.emit("stream_event", data).await
    }

    async fn merge<H: Host + ?Sized>(
        &mut self,
        host: &H,
        run: &Input,
        fragment: &Value,
    ) -> Result<(), String> {
        if let Some(id) = fragment["id"].as_str().filter(|s| !s.is_empty()) {
            if !self.id.is_empty() && self.id != id {
                return Err("model_changed_tool_id".into());
            }
            self.id = id.into();
        }
        // Gemini associates its opaque signature with the exact tool call.
        // Keep it in model history only, out of tool arguments and UI events.
        if let Some(signature) = fragment["extra_content"]["google"]["thought_signature"].as_str() {
            self.google_signature = Some(signature.to_owned());
        }
        let f = &fragment["function"];
        if let Some(name) = f["name"].as_str().filter(|s| !s.is_empty()) {
            if !self.name.is_empty() && self.name != name {
                return Err("model_changed_tool_name".into());
            }
            self.name = name.into();
        }
        let arguments = match f.get("arguments") {
            Some(Value::String(chunk)) => chunk,
            None | Some(Value::Null) => "",
            Some(_) => return Err("model_invalid_tool_arguments".into()),
        };
        self.arguments.push_str(arguments);
        if self.arguments.len() > 4 * 1024 * 1024 {
            return Err("model_tool_arguments_too_large".into());
        }
        // Avoid repeatedly serializing partial large Write payloads. Arguments
        // are parsed and dispatched only once the upstream stream is complete.
        if !self.started
            && !self.id.is_empty()
            && !self.name.is_empty()
            && self.name != "call_dynamic_tool"
        {
            let input = if self.arguments.len() < 4096 {
                self.parsed()
            } else {
                None
            };
            self.emit(
                host,
                run.parent_tool_use_id.as_deref(),
                "tool_use_start",
                &input.unwrap_or_else(|| json!({})),
                None,
            )
            .await?;
            self.started = true;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Turn {
    text: String,
    reasoning: String,
    calls: BTreeMap<usize, Call>,
    stop: Value,
    usage: Value,
}

async fn infer<H: Host + ?Sized>(host: &H, run: &Input, output: usize) -> Result<Turn, String> {
    let mut messages = Vec::with_capacity(run.messages.len() + 1);
    if !run.system_prompt.is_empty() {
        messages.push(json!({"role":"system","content":run.system_prompt}));
    }
    messages.extend_from_slice(&run.messages);
    let mut body = json!({
        "model":run.model, "temperature":run.temperature.unwrap_or(0.2), "messages":messages,
        "max_tokens":output, "stream":true, "stream_options":{"include_usage":true}
    });
    if !run.tools.is_empty() {
        body["tools"] = json!(run.tools);
        body["tool_choice"] = json!("auto");
    }
    if let Some(effort) = &run.reasoning_effort {
        body["reasoning_effort"] = json!(effort);
    }
    let mut stream = host.model(body).await?;
    let mut turn = Turn::default();
    while let Some(chunk) = stream.recv().await {
        let chunk = chunk?;
        if !chunk["error"].is_null() {
            return Err("model_stream_error".into());
        }
        if chunk["usage"].is_object() {
            turn.usage = chunk["usage"].clone();
        }
        let choice = &chunk["choices"][0];
        if choice.is_null() {
            continue;
        }
        if !choice["finish_reason"].is_null() {
            turn.stop = choice["finish_reason"].clone();
        }
        let delta = choice
            .get("delta")
            .filter(|v| v.is_object())
            .unwrap_or(&choice["message"]);
        let reasoning = delta["reasoning_content"]
            .as_str()
            .or_else(|| delta["reasoning"].as_str())
            .unwrap_or("");
        let content = delta["content"].as_str().unwrap_or("");
        if !run.is_subagent {
            for (subtype, text) in [("thinking_delta", reasoning), ("text_delta", content)] {
                if !text.is_empty() {
                    host.emit("stream_event", json!({"subtype":subtype,"text":text}))
                        .await?;
                }
            }
        }
        turn.text.push_str(content);
        if let Some(raw) = delta["reasoning_content"].as_str() {
            turn.reasoning.push_str(raw);
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            for (position, fragment) in calls.iter().enumerate() {
                let i = fragment["index"]
                    .as_u64()
                    .map(|n| n as usize)
                    .unwrap_or(position);
                if i >= 128 {
                    return Err("too_many_tool_calls".into());
                }
                turn.calls
                    .entry(i)
                    .or_default()
                    .merge(host, run, fragment)
                    .await?;
            }
        }
    }
    if turn.calls.is_empty() && turn.text.trim().is_empty() {
        return Err("empty_model_reply".into());
    }
    if !turn.calls.is_empty()
        && !turn.stop.is_null()
        && !matches!(
            turn.stop.as_str(),
            Some("tool_calls" | "function_call" | "stop")
        )
    {
        return Err("incomplete_model_tool_call".into());
    }
    let mut ids = HashSet::new();
    for call in turn.calls.values_mut() {
        if call.name.is_empty() {
            return Err("missing_tool_name".into());
        }
        if call.id.is_empty() {
            call.id = format!("call_{}", Uuid::new_v4().simple());
        }
        if !ids.insert(call.id.clone()) {
            return Err("duplicate_tool_id".into());
        }
    }
    Ok(turn)
}

/// Apply the same boundary to direct calls and dynamic tool dispatch in
/// desktop turns and in the cloud Hermes bridge.
pub fn parent_only_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("mcp__")
        || matches!(
            lower.as_str(),
            "agent"
                | "agenttask"
                | "askuserquestion"
                | "exitplanmode"
                | "update_goal"
                | "session_search"
                | "devicebash"
                | "localbrowser"
        )
}

fn permission_error(input: &Input, mode: &str, name: &str) -> Option<String> {
    if input.is_subagent && parent_only_tool(name) {
        return Some(format!("{name} requires the parent agent."));
    }
    if input.is_subagent
        && mode == "plan"
        && !matches!(
            name,
            "Read" | "Grep" | "Glob" | "WebSearch" | "WebFetch" | "search_tools"
        )
    {
        return Some(format!("{name} is disabled for read-only research."));
    }
    if mode == "plan"
        && matches!(
            name,
            "Bash" | "DeviceBash" | "Write" | "Edit" | "LocalBrowser"
        )
    {
        return Some(format!("{name} is disabled in read-only plan mode."));
    }
    if mode != "plan" && name == "ExitPlanMode" {
        return Some("Plan mode required.".into());
    }
    None
}

fn rejection(run: &Input, mode: &str, call: &Call, args: &Value) -> Option<String> {
    let (name, _) = call.display(args);
    if !args.is_object() {
        Some(format!(
            "Invalid JSON arguments for {}. No action ran. Submit a corrected JSON object.",
            call.name
        ))
    } else if call.name == "call_dynamic_tool"
        && (args["tool_name"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
            || !args["arguments"].is_object())
    {
        Some("Invalid arguments for call_dynamic_tool. Provide tool_name and a JSON arguments object.".into())
    } else if !run.tools.iter().any(|t| t["function"]["name"] == call.name) {
        Some(format!(
            "Unknown tool: {}. Search for an available tool, then correct the call.",
            call.name
        ))
    } else {
        permission_error(run, mode, name)
    }
}

// Match delegationRole: plan-mode children are always read-only. Outside
// plan mode only explicit review/explore delegations may overlap.
fn research(run: &Input, mode: &str, call: &Call, args: &Value) -> bool {
    let (name, input) = call.display(args);
    name == "Agent"
        && matches!(input["background"], Value::Null | Value::Bool(false))
        && (mode == "plan" || matches!(input["subagent_type"].as_str(), Some("review" | "explore")))
        && rejection(run, mode, call, args).is_none()
}

async fn dispatch<H: Host + ?Sized>(
    host: &H,
    run: &Input,
    mode: &str,
    batch: &[(Call, Value)],
    blocks: &mut Vec<Value>,
) -> Result<Vec<Value>, String> {
    for (call, args) in batch {
        let (name, display) = call.display(args);
        let phase = if call.started {
            "tool_use_delta"
        } else {
            "tool_use_start"
        };
        call.emit(host, run.parent_tool_use_id.as_deref(), phase, args, None)
            .await?;
        blocks.push(json!({
            "type":"tool_use", "name":name, "id":call.id,
            "input":display.as_object().cloned().unwrap_or_default()
        }));
    }
    if let [(call, args)] = batch {
        let result = match rejection(run, mode, call, args) {
            Some(content) => json!({"content":content,"isError":true}),
            None => host.tool(&call.name, &call.id, args.clone(), mode).await?,
        };
        return Ok(vec![result]);
    }
    let calls: Vec<_> = batch
        .iter()
        .map(|(call, input)| ToolCall {
            name: &call.name,
            id: &call.id,
            input,
            mode,
        })
        .collect();
    let results = host.tools(&calls).await?;
    if results.len() != calls.len() {
        return Err("invalid_tool_result_count".into());
    }
    Ok(results)
}

/// Dropping this future cancels inference, pending approval and tool futures.
/// The host is responsible for killing any child processes when dropped.
pub async fn run<H: Host + ?Sized>(input: Value, host: &H) -> Result<Value, String> {
    let mut run: Input = serde_json::from_value(input).map_err(|_| "invalid_agent_input")?;
    if run.model.trim().is_empty() {
        return Err("model_required".into());
    }
    let max = run.max_context.unwrap_or(200000);
    let limits = Limits::new(max)?;
    let iterations = run.max_iterations.unwrap_or(24).clamp(1, 256);
    let mut mode = run
        .permission_mode
        .take()
        .unwrap_or_else(|| "default".into());
    let mut metrics = Metrics::default();
    let mut assistant = String::new();
    let mut blocks = Vec::<Value>::new();
    let mut stop = Value::Null;
    let start = Instant::now();
    for index in 0..iterations {
        let compaction = context::trim(
            host,
            &mut run.messages,
            &run.system_prompt,
            &run.tools,
            &limits,
            &run.model,
        )
        .await?;
        if compaction != Compaction::Unchanged {
            if let Compaction::Summarized(tokens) = compaction {
                metrics.total = metrics.total.saturating_add(tokens);
                metrics.extra_calls = metrics.extra_calls.saturating_add(1);
            }
            metrics.compactions += 1;
            if !run.is_subagent {
                host.emit(
                    "stream_event",
                    json!({"subtype":"compact_boundary","trigger":"auto"}),
                )
                .await?;
            }
        }
        let turn = infer(host, &run, limits.output).await?;
        metrics.iterations += 1;
        if turn.usage.is_object() {
            metrics.record_usage(host, &run, max, &turn.usage).await?;
        }
        stop = turn.stop;
        if !turn.text.trim().is_empty() {
            assistant.clone_from(&turn.text);
            blocks.push(json!({"type":"text","text":turn.text}));
        }
        let mut reply = json!({"role":"assistant","content":turn.text});
        if !turn.reasoning.is_empty() {
            reply["reasoning_content"] = json!(turn.reasoning);
        }
        if turn.calls.is_empty() {
            run.messages.push(reply);
            if run.goal["status"] == "active" && index + 1 < iterations {
                run.messages.push(json!({"role":"developer","content":"Continue toward the active goal. Verify remaining work or use update_goal with completion evidence or a concrete blocker."}));
                continue;
            }
            break;
        }
        if turn.text.is_empty() {
            reply["content"] = Value::Null;
        }
        reply["tool_calls"] = Value::Array(turn.calls.values().map(Call::message).collect());
        run.messages.push(reply);
        let calls: Vec<_> = turn
            .calls
            .into_values()
            .map(|call| {
                let args = call.parsed().unwrap_or(Value::Null);
                (call, args)
            })
            .collect();
        let observation_chars = limits.observation_chars(calls.len());
        let mut pending = calls.as_slice();
        while !pending.is_empty() {
            // Mutation, interactive and background calls remain ordering barriers.
            let width = pending
                .iter()
                .take(2)
                .take_while(|(call, args)| research(&run, &mode, call, args))
                .count()
                .max(1);
            let (batch, rest) = pending.split_at(width);
            pending = rest;
            let results = dispatch(host, &run, &mode, batch, &mut blocks).await?;
            for ((call, args), result) in batch.iter().zip(results) {
                let (name, display) = call.display(args);
                let parent = run.parent_tool_use_id.as_deref();
                let content = result["content"].as_str().ok_or("invalid_tool_result")?;
                let content = context::cap_observation(host, content, observation_chars).await;
                let error = result["isError"] == true;
                metrics.calls += 1;
                metrics.failed += u64::from(error);
                metrics.interaction |= result["pendingInteraction"] == true;
                if name == "Agent" {
                    let usage = &result["runUsage"];
                    metrics.extra_calls = metrics
                        .extra_calls
                        .saturating_add(usage["calls"].as_u64().unwrap_or(0));
                    metrics.total = metrics
                        .total
                        .saturating_add(usage["totalTokens"].as_u64().unwrap_or(0));
                }
                if !error && mode == "plan" && name == "ExitPlanMode" && result["approved"] == true
                {
                    mode = "default".into();
                    if let Some(prompt) = run.execution_prompt.take() {
                        run.system_prompt = prompt;
                    }
                    if let Some(tools) = run.execution_tools.take() {
                        run.tools = tools;
                    }
                    host.emit("status", json!({"phase":"mode_changed","mode":mode}))
                        .await?;
                }
                if !error && name == "update_goal" && run.goal.is_object() {
                    run.goal["status"] = display["status"].clone();
                    run.goal["evidence"] = display["evidence"].clone();
                }
                call.emit(host, parent, "tool_result", args, Some((&content, error)))
                    .await?;
                run.messages
                    .push(json!({"role":"tool","tool_call_id":call.id,"content":content}));
            }
        }
        if index + 1 == iterations {
            stop = json!("iteration_limit");
        }
    }
    if !run.is_subagent {
        host.emit("status",json!({"phase":"session_summary","durationMs":start.elapsed().as_millis(),
            "iterations":metrics.iterations,"compactions":metrics.compactions,"toolCallsCount":metrics.calls,
            "failedToolsCount":metrics.failed,"inputTokens":metrics.prompt,"outputTokens":metrics.output})).await?;
    }
    Ok(
        json!({"assistantText":assistant,"assistantBlocks":blocks,"messages":run.messages,
        "usage":metrics.last_usage,"runUsage":{"calls":metrics.iterations.saturating_add(metrics.extra_calls),"totalTokens":metrics.total},
        "permissionMode":mode,"pendingInteraction":metrics.interaction,"stopReason":stop,"goal":run.goal}),
    )
}
