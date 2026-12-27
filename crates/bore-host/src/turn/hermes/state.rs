//! Turn accounting and UI projections are local to the trusted host. The SDK
//! sends raw callbacks, never preformatted public events or approval decisions.
use super::{Bridge, INVALID, ask, tool};
use bore_agent::Host;
use serde_json::{Value, json};
use std::{collections::HashSet, time::Instant};

pub(super) struct TurnState {
    started: Instant,
    mode: String,
    execution: Option<Value>,
    parent: Option<String>,
    subagent: bool,
    max_context: u64,
    blocks: Vec<Value>,
    errors: HashSet<String>,
    pending: bool,
    seen_text: bool,
    streaming: bool,
    batch_usage: Option<Value>,
    usage: Value,
    iterations: u64,
    child_calls: u64,
    total_tokens: u64,
    tool_calls: u64,
    failed: u64,
}

impl TurnState {
    pub(super) fn new(input: &mut Value) -> Self {
        let mode = input["permissionMode"]
            .as_str()
            .unwrap_or("default")
            .to_owned();
        let subagent = input["isSubagent"] == true;
        // The SDK cannot grant its own transition to execution. Send these
        // fields only in reply to an accepted, authenticated ExitPlanMode.
        let execution = input.as_object_mut().and_then(|input| {
            let tools = input.remove("executionTools").unwrap_or(json!([]));
            let prompt = input.remove("executionPrompt").unwrap_or(json!(""));
            (mode == "plan" && !subagent).then(|| json!({"tools":tools,"prompt":prompt}))
        });
        Self {
            started: Instant::now(),
            mode,
            execution,
            subagent,
            parent: input["parentToolUseId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            max_context: input["maxContext"].as_u64().unwrap_or_default(),
            blocks: Vec::new(),
            errors: HashSet::new(),
            pending: false,
            seen_text: false,
            streaming: false,
            batch_usage: None,
            usage: Value::Null,
            iterations: 0,
            child_calls: 0,
            total_tokens: 0,
            tool_calls: 0,
            failed: 0,
        }
    }

    pub(super) async fn model(&mut self, host: &Bridge, frame: Value) -> Result<Value, String> {
        match frame["type"].as_str() {
            Some("model") if !self.streaming && frame["body"]["stream"] == true => {
                self.iterations += 1;
            }
            Some("more") if self.streaming => (),
            _ => return Err(INVALID.into()),
        }
        let batch = ask(&host.tx, frame).await?;
        let chunks = batch["chunks"].as_array().ok_or(INVALID)?;
        self.streaming = !batch["done"].as_bool().ok_or(INVALID)?;
        // Some providers repeat cumulative usage in more than one chunk.
        if let Some(stats) = chunks
            .iter()
            .rev()
            .map(|c| &c["usage"])
            .find(|u| u.is_object())
        {
            self.batch_usage = Some(stats.clone());
        }
        if !self.streaming
            && let Some(stats) = self.batch_usage.take()
        {
            let input = stats["prompt_tokens"].as_u64().unwrap_or_default();
            let output = stats["completion_tokens"].as_u64().unwrap_or_default();
            let cached = stats["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .or_else(|| stats["prompt_cache_hit_tokens"].as_u64())
                .unwrap_or_default();
            let total = stats["total_tokens"]
                .as_u64()
                .filter(|n| *n > 0)
                .unwrap_or_else(|| input.saturating_add(output));
            self.total_tokens = self.total_tokens.saturating_add(total);
            self.usage =
                json!({"input_tokens":input,"output_tokens":output,"cached_input_tokens":cached});
            if !self.subagent {
                host.emit("status",json!({"phase":"context_usage","inputTokens":input,"maxContext":self.max_context})).await?;
            }
        }
        Ok(batch)
    }

    pub(super) async fn dispatch(&mut self, host: &Bridge, frame: &Value) -> Result<Value, String> {
        let plan = self.mode == "plan";
        let mut result = tool(host, frame, &mut self.mode, self.subagent).await?;
        if result["isError"] == true {
            self.errors
                .insert(frame["id"].as_str().ok_or(INVALID)?.to_owned());
        }
        self.pending |= result["pendingInteraction"] == true;
        let child = &result["runUsage"];
        self.child_calls = self
            .child_calls
            .saturating_add(child["calls"].as_u64().unwrap_or_default());
        self.total_tokens = self
            .total_tokens
            .saturating_add(child["totalTokens"].as_u64().unwrap_or_default());
        let mut answer = json!({"content":result["content"].take()});
        if plan && self.mode == "default" {
            answer["execute"] = self.execution.take().ok_or(INVALID)?;
            host.emit("status", json!({"phase":"mode_changed","mode":"default"}))
                .await?;
        }
        Ok(answer)
    }

    async fn delta(&mut self, host: &Bridge, reasoning: bool, text: &str) -> Result<(), String> {
        let text = if reasoning || self.seen_text {
            text
        } else {
            text.trim_start_matches('\n')
        };
        if self.subagent || text.is_empty() {
            return Ok(());
        }
        self.seen_text |= !reasoning;
        let subtype = if reasoning {
            "thinking_delta"
        } else {
            "text_delta"
        };
        host.emit("stream_event", json!({"subtype":subtype,"text":text}))
            .await
    }

    pub(super) async fn callback(&mut self, host: &Bridge, frame: Value) -> Result<(), String> {
        let start = match frame["type"].as_str() {
            Some("text" | "reasoning") => {
                return self
                    .delta(
                        host,
                        frame["type"] == "reasoning",
                        frame["text"].as_str().unwrap_or_default(),
                    )
                    .await;
            }
            Some("tool_start") => true,
            Some("tool_end") => false,
            _ => return Err(INVALID.into()),
        };
        let id = frame["id"].as_str().ok_or(INVALID)?;
        let name = frame["name"].as_str().ok_or(INVALID)?;
        let input = &frame["input"];
        let (name, input) = if name == "call_dynamic_tool" && input["arguments"].is_object() {
            (
                input["tool_name"].as_str().unwrap_or(name),
                &input["arguments"],
            )
        } else {
            (name, input)
        };
        let mut data = json!({"id":id,"name":name,"input":input});
        let subtype = if start {
            self.tool_calls += 1;
            self.blocks
                .push(json!({"type":"tool_use","name":name,"id":id,"input":input}));
            "tool_use_start"
        } else {
            let content = &frame["content"];
            let error = self.errors.remove(id)
                || (matches!(name, "memory" | "skills_list" | "skill_view")
                    && knowledge_failed(content));
            self.failed += u64::from(error);
            data["is_error"] = json!(error);
            // A memory tool response may contain the whole preference store.
            data["content"] = if name == "memory" {
                json!(if error {
                    "记忆更新失败"
                } else {
                    "记忆已更新"
                })
            } else {
                content.clone()
            };
            "tool_result"
        };
        data["subtype"] = if let Some(parent) = &self.parent {
            data["parent_agent_tool_use_id"] = json!(parent);
            json!(format!("agent_{subtype}"))
        } else {
            json!(subtype)
        };
        host.emit("stream_event", data).await
    }

    pub(super) async fn finish(
        mut self,
        host: &Bridge,
        mut result: Value,
    ) -> Result<Value, String> {
        if self.streaming {
            return Err(INVALID.into());
        }
        let messages = checkpoint(result["messages"].take())?;
        let text = result["final_response"].as_str().unwrap_or_default();
        if !text.is_empty() {
            if !self.seen_text {
                self.delta(host, false, text).await?;
            }
            self.blocks.push(json!({"type":"text","text":text}));
        }
        host.emit("status",json!({
            "phase":"session_summary","runtime":"hermes",
            "durationMs":self.started.elapsed().as_millis(),
            "iterations":self.iterations,"toolCallsCount":self.tool_calls,
            "failedToolsCount":self.failed,"inputTokens":result["input_tokens"].as_u64().unwrap_or_default(),
            "outputTokens":result["output_tokens"].as_u64().unwrap_or_default(),
        })).await?;
        Ok(json!({
            "assistantText":text,"assistantBlocks":self.blocks,"messages":messages,
            "usage":self.usage,"runUsage":{"calls":self.iterations.saturating_add(self.child_calls),"totalTokens":self.total_tokens},
            "permissionMode":self.mode,"pendingInteraction":self.pending,
            "stopReason":if result["completed"]==true { None } else { Some("iteration_limit") },
        }))
    }
}

fn knowledge_failed(content: &Value) -> bool {
    let parsed = content
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    let data = parsed.as_ref().unwrap_or(content);
    data["success"] == false || data["error"].as_str().is_some_and(|s| !s.is_empty())
}

// Keep only replayable OpenAI fields. Never persist Hermes system prompts,
// private traces, SDK extensions, or provider-specific tool metadata.
fn checkpoint(history: Value) -> Result<Vec<Value>, String> {
    let Value::Array(mut messages) = history else {
        return Err(INVALID.into());
    };
    messages.retain_mut(|message| {
        if !matches!(
            message["role"].as_str(),
            Some("user" | "assistant" | "tool")
        ) {
            return false;
        }
        let Some(row) = message.as_object_mut() else {
            return false;
        };
        row.retain(|key, _| {
            matches!(
                key.as_str(),
                "role" | "content" | "tool_call_id" | "reasoning_content" | "tool_calls"
            )
        });
        if let Some(Value::Array(calls)) = row.get_mut("tool_calls")
            && !calls.is_empty()
        {
            for call in calls {
                if let Some(fields) = call.as_object_mut() {
                    fields.retain(|key, _| matches!(key.as_str(), "id" | "type" | "function"));
                    if let Some(Value::Object(function)) = fields.get_mut("function") {
                        function.retain(|key, _| matches!(key.as_str(), "name" | "arguments"));
                    }
                }
            }
        } else {
            row.remove("tool_calls");
        }
        true
    });
    Ok(messages)
}
