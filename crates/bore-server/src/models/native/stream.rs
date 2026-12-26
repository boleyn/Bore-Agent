//! Convert provider events as their bytes arrive. The downstream body owns
//! the upstream request so canceling a turn immediately drops both streams.
use super::super::read_json;
use super::{
    Anthropic, Error, Google, HashMap, HashSet, Provider, Value, array, failed, json, text,
};
use bore_agent::ModelEvents;
use reqwest::{Body, Response};
use std::io;
use uuid::Uuid;

const JSON: &str = "application/json";
const SSE: &str = "text/event-stream";

fn invalid() -> io::Error {
    io::Error::other("模型响应格式无效或连接中断")
}

fn response(kind: &str, body: Body) -> Result<Response, Error> {
    axum::http::Response::builder()
        .header("content-type", kind)
        .body(body)
        .map(Into::into)
        .map_err(Error::internal)
}

impl Provider {
    pub(in crate::models) async fn adapt(
        self,
        upstream: Response,
        model: &str,
        stream: bool,
    ) -> Result<Response, Error> {
        let mut state = Completion::new(self, model);
        let returns_json = upstream
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with(JSON));
        if !stream || returns_json {
            let data = read_json(upstream, 16 << 20).await?;
            let chunks = state
                .convert(&data, true)
                .map_err(|_| failed("模型响应格式无效"))?;
            if state.reason.is_none() {
                return Err(failed("模型没有返回有效消息"));
            }
            if !stream {
                let result = state.complete(chunks);
                return response(JSON, result.to_string().into());
            }
            let mut output = String::new();
            for chunk in chunks {
                state.write(&mut output, chunk, false);
            }
            state.write(&mut output, json!({}), true);
            return response(SSE, output.into());
        }
        let body = futures_util::stream::try_unfold(
            (upstream, ModelEvents::default(), state, false),
            |(mut upstream, mut events, mut state, done)| async move {
                if done {
                    return Ok::<_, io::Error>(None);
                }
                let mut output = String::new();
                let mut done = false;
                while output.is_empty() {
                    if let Some(bytes) = upstream.chunk().await.map_err(|_| invalid())? {
                        for item in events.push(&bytes).map_err(|_| invalid())? {
                            let Some(event) = item else {
                                done = true;
                                break;
                            };
                            for delta in state.convert(&event, false)? {
                                state.write(&mut output, delta, false);
                            }
                            if state.provider == Anthropic && event["type"] == "message_stop" {
                                done = true;
                                break;
                            }
                        }
                    } else {
                        if !events.is_empty() {
                            return Err(invalid());
                        }
                        done = true;
                    }
                    if done {
                        // A transport EOF must not turn half of a tool call into an executable operation.
                        if state.reason.is_none() || !state.pending.is_empty() {
                            return Err(invalid());
                        }
                        state.write(&mut output, json!({}), true);
                    }
                }
                Ok(Some((output, (upstream, events, state, done))))
            },
        );
        response(SSE, Body::wrap_stream(body))
    }
}

struct PendingCall {
    index: usize,
    input: Option<String>,
}

struct Completion {
    provider: Provider,
    meta: Value,
    reason: Option<&'static str>,
    usage: Value,
    calls: HashSet<String>,
    pending: HashMap<u64, PendingCall>,
}

impl Completion {
    fn new(provider: Provider, model: &str) -> Self {
        Self {
            provider,
            meta: json!({"id":format!("chatcmpl-{}",Uuid::new_v4().simple()),"created":chrono::Utc::now().timestamp(),"model":model}),
            reason: None,
            usage: Value::Null,
            calls: HashSet::new(),
            pending: HashMap::new(),
        }
    }

    fn finish(&self) -> Option<&'static str> {
        if !self.calls.is_empty() && self.reason == Some("stop") {
            Some("tool_calls")
        } else {
            self.reason
        }
    }

    fn complete(&self, chunks: Vec<Value>) -> Value {
        let mut out = self.meta.clone();
        out["object"] = json!("chat.completion");
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls = Vec::new();
        for mut delta in chunks {
            content.push_str(delta["content"].as_str().unwrap_or_default());
            reasoning.push_str(delta["reasoning_content"].as_str().unwrap_or_default());
            if let Some(items) = delta["tool_calls"].as_array_mut() {
                for mut call in items.drain(..) {
                    if let Some(obj) = call.as_object_mut() {
                        obj.remove("index");
                    }
                    calls.push(call);
                }
            }
        }
        let mut message = json!({"role":"assistant","content":content});
        if !reasoning.is_empty() {
            message["reasoning_content"] = Value::String(reasoning);
        }
        if !calls.is_empty() {
            message["tool_calls"] = Value::Array(calls);
        }
        out["choices"] = json!([{"index":0,"message":message,"finish_reason":self.finish()}]);
        if !self.usage.is_null() {
            out["usage"] = self.usage.clone();
        }
        out
    }

    fn write(&self, buf: &mut String, delta: Value, last: bool) {
        let mut out = self.meta.clone();
        out["object"] = json!("chat.completion.chunk");
        out["choices"] =
            json!([{"index":0,"delta":delta,"finish_reason":if last {self.finish()}else{None}}]);
        if last && !self.usage.is_null() {
            out["usage"] = self.usage.clone();
        }
        buf.push_str("data: ");
        buf.push_str(&out.to_string());
        buf.push_str("\n\n");
        if last {
            buf.push_str("data: [DONE]\n\n");
        }
    }

    fn convert(&mut self, event: &Value, full: bool) -> io::Result<Vec<Value>> {
        if !event["error"].is_null() || event["type"] == "error" {
            return Err(invalid());
        }
        let mut out = Vec::new();
        match self.provider {
            Google => self.google(event, &mut out)?,
            Anthropic => self.anthropic(event, full, &mut out)?,
        }
        Ok(out)
    }

    fn record_tokens(&mut self, input: Option<u64>, output: Option<u64>, total: Option<u64>) {
        let input = input.or(self.usage["prompt_tokens"].as_u64()).unwrap_or(0);
        let output = output
            .or(self.usage["completion_tokens"].as_u64())
            .unwrap_or(0);
        self.usage = json!({"prompt_tokens":input,"completion_tokens":output,"total_tokens":total.unwrap_or_else(||input.saturating_add(output))});
    }

    fn google(&mut self, event: &Value, out: &mut Vec<Value>) -> io::Result<()> {
        let usage = &event["usageMetadata"];
        if usage.is_object() {
            let output = usage["candidatesTokenCount"]
                .as_u64()
                .unwrap_or(0)
                .saturating_add(usage["thoughtsTokenCount"].as_u64().unwrap_or(0));
            self.record_tokens(
                usage["promptTokenCount"].as_u64(),
                Some(output),
                usage["totalTokenCount"].as_u64(),
            );
        }
        if !text(&event["promptFeedback"], "blockReason").is_empty() {
            self.reason = Some("content_filter");
        }
        let candidate = &event["candidates"][0];
        match text(candidate, "finishReason") {
            "" => {}
            "STOP" => self.reason = Some("stop"),
            "MAX_TOKENS" => self.reason = Some("length"),
            "SAFETY" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" | "RECITATION" => {
                self.reason = Some("content_filter")
            }
            _ => return Err(invalid()),
        }
        for (pos, part) in array(&candidate["content"]["parts"]).iter().enumerate() {
            if let Some(s) = part["text"].as_str().filter(|s| !s.is_empty()) {
                out.push(if part["thought"] == true {
                    json!({"reasoning_content":s})
                } else {
                    json!({"content":s})
                });
            }
            let call = &part["functionCall"];
            if !call.is_object() {
                continue;
            }
            let name = text(call, "name");
            if name.is_empty() {
                return Err(invalid());
            }
            let args = tool_input(&call["args"])?;
            let id = text(call, "id");
            let key = if id.is_empty() {
                format!("{pos}:{name}:{args}")
            } else {
                id.to_owned()
            };
            if !self.calls.insert(key) {
                continue;
            }
            let id = if id.is_empty() {
                format!("call_{}", Uuid::new_v4().simple())
            } else {
                id.to_owned()
            };
            let mut tool = tool_call(self.calls.len() - 1, &id, name, &args);
            if let Some(sig) = part["thoughtSignature"].as_str() {
                tool["extra_content"]["google"]["thought_signature"] = json!(sig);
            }
            out.push(json!({"tool_calls":[tool]}));
        }
        Ok(())
    }

    fn anthropic(&mut self, event: &Value, full: bool, out: &mut Vec<Value>) -> io::Result<()> {
        let kind = text(event, "type");
        let message = if kind == "message_start" {
            &event["message"]
        } else {
            event
        };
        if (full || kind == "message_start")
            && let Some(id) = message["id"].as_str()
        {
            self.meta["id"] = json!(id);
        }
        let usage = &message["usage"];
        if usage.is_object() {
            self.record_tokens(
                usage["input_tokens"].as_u64(),
                usage["output_tokens"].as_u64(),
                None,
            );
        }
        let reason = if kind == "message_delta" {
            &event["delta"]
        } else {
            message
        };
        match text(reason, "stop_reason") {
            "" => {}
            "end_turn" | "stop_sequence" | "pause_turn" => self.reason = Some("stop"),
            "tool_use" => self.reason = Some("tool_calls"),
            "max_tokens" | "model_context_window_exceeded" => self.reason = Some("length"),
            "refusal" => self.reason = Some("content_filter"),
            _ => return Err(invalid()),
        }
        if full {
            for block in array(&message["content"]) {
                self.anthropic_block(block, None, out)?;
            }
            return Ok(());
        }
        let index = event["index"].as_u64();
        match kind {
            "content_block_start" => self.anthropic_block(
                &event["content_block"],
                Some(index.ok_or_else(invalid)?),
                out,
            )?,
            "content_block_delta" if event["delta"]["type"] == "input_json_delta" => {
                let call = self
                    .pending
                    .get_mut(&index.ok_or_else(invalid)?)
                    .ok_or_else(invalid)?;
                let fragment = event["delta"]["partial_json"]
                    .as_str()
                    .ok_or_else(invalid)?;
                if !fragment.is_empty() {
                    call.input = None;
                    out.push(tool_arguments(call.index, fragment));
                }
            }
            "content_block_delta" => self.anthropic_block(&event["delta"], None, out)?,
            "content_block_stop" => {
                if let Some(call) = self.pending.remove(&index.ok_or_else(invalid)?)
                    && let Some(input) = call.input
                {
                    out.push(tool_arguments(call.index, &input));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn anthropic_block(
        &mut self,
        block: &Value,
        index: Option<u64>,
        out: &mut Vec<Value>,
    ) -> io::Result<()> {
        match text(block, "type") {
            "text" | "text_delta" if block["text"].as_str().is_some_and(|s| !s.is_empty()) => {
                out.push(json!({"content":block["text"]}))
            }
            "thinking" | "thinking_delta"
                if block["thinking"].as_str().is_some_and(|s| !s.is_empty()) =>
            {
                out.push(json!({"reasoning_content":block["thinking"]}))
            }
            "tool_use" => {
                let name = text(block, "name");
                let id = text(block, "id");
                if name.is_empty() || id.is_empty() || !self.calls.insert(id.into()) {
                    return Err(invalid());
                }
                let tool_index = self.calls.len() - 1;
                let mut input = tool_input(&block["input"])?;
                if let Some(index) = index {
                    let pending = PendingCall {
                        index: tool_index,
                        input: Some(std::mem::take(&mut input)),
                    };
                    if self.pending.insert(index, pending).is_some() {
                        return Err(invalid());
                    }
                }
                out.push(json!({"tool_calls":[tool_call(tool_index,id,name,&input)]}));
            }
            _ => {}
        }
        Ok(())
    }
}

fn tool_input(v: &Value) -> io::Result<String> {
    match v {
        Value::Null => Ok("{}".to_string()),
        Value::Object(_) => Ok(v.to_string()),
        _ => Err(invalid()),
    }
}
fn tool_call(index: usize, id: &str, name: &str, args: &str) -> Value {
    json!({"index":index,"id":id,"type":"function","function":{"name":name,"arguments":args}})
}
fn tool_arguments(index: usize, args: &str) -> Value {
    json!({"tool_calls":[{"index":index,"function":{"arguments":args}}]})
}
