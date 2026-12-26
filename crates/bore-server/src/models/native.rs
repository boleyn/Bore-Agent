//! Translate the gateway's OpenAI-compatible operations to native cloud APIs.
//! No provider SDK or API key is needed on an execution host.
use super::{Error, Value, failed, json, text};
use reqwest::{RequestBuilder, Url};
use std::collections::{HashMap, HashSet};

mod stream;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Provider {
    Anthropic,
    Google,
}
use Provider::*;

impl Provider {
    pub(super) fn parse(model: &Value) -> Result<Option<Self>, Error> {
        match text(model, "protocol").to_ascii_lowercase().as_str() {
            "" | "openai" | "openai-compatible" => Ok(None),
            "anthropic" => Ok(Some(Anthropic)),
            "google" => Ok(Some(Google)),
            _ => Err(Error::bad("不支持的模型协议")),
        }
    }

    pub(super) fn endpoint(self, url: &mut Url, model: &str, stream: bool) -> Result<(), Error> {
        let path = url.path().trim_end_matches('/');
        match self {
            Anthropic => {
                if !path.ends_with("/v1/messages") {
                    let suffix = if path.ends_with("/v1") {
                        "/messages"
                    } else {
                        "/v1/messages"
                    };
                    url.set_path(&format!("{path}{suffix}"));
                }
            }
            Google => {
                // Treat the model as one path segment, never a URL or arbitrary API route.
                let (collection, name) = model.split_once('/').unwrap_or(("models", model));
                if !matches!(collection, "models" | "tunedModels")
                    || matches!(name, "" | "." | "..")
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                {
                    return Err(Error::bad("Google 模型 ID 无效"));
                }
                let append_version =
                    !matches!(path.rsplit('/').next(), Some("v1" | "v1beta" | "v1alpha"));
                let operation = if stream {
                    "streamGenerateContent"
                } else {
                    "generateContent"
                };
                {
                    let mut segments = url
                        .path_segments_mut()
                        .map_err(|_| Error::bad("Google 模型地址无效"))?;
                    segments.pop_if_empty();
                    if append_version {
                        segments.push("v1beta");
                    }
                    segments
                        .push(collection)
                        .push(&format!("{name}:{operation}"));
                }
                if stream {
                    url.query_pairs_mut().append_pair("alt", "sse");
                }
            }
        }
        Ok(())
    }

    pub(super) fn request(
        self,
        builder: RequestBuilder,
        key: &str,
        input: &Value,
    ) -> RequestBuilder {
        let request = match self {
            Anthropic => builder
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01"),
            Google => builder.header("x-goog-api-key", key),
        };
        request.json(&self.body(input))
    }

    fn body(self, input: &Value) -> Value {
        let (system, messages) = self.messages(array(&input["messages"]));
        let limit = input["max_tokens"].as_u64().filter(|v| *v > 0);
        let mut body = match self {
            Anthropic => {
                let mut body = json!({"messages":messages, "model":input["model"],"max_tokens":limit.unwrap_or(4096),"stream":input["stream"]==true});
                if !system.is_empty() {
                    body["system"] = json!(system);
                }
                if input["temperature"].is_number() {
                    body["temperature"] = input["temperature"].clone();
                }
                if input["thinking"].is_object() {
                    body["thinking"] = input["thinking"].clone();
                }
                if let Some(stop) = stop_sequences(input) {
                    body["stop_sequences"] = stop;
                }
                body
            }
            Google => {
                let mut body = json!({"contents":messages});
                if !system.is_empty() {
                    body["systemInstruction"] = json!({"parts":[{"text":system}]});
                }
                let mut config = json!({});
                if let Some(limit) = limit {
                    config["maxOutputTokens"] = json!(limit);
                }
                if let Some(stop) = stop_sequences(input) {
                    config["stopSequences"] = stop;
                }
                if input["temperature"].is_number() {
                    config["temperature"] = input["temperature"].clone();
                }
                if input["top_p"].is_number() {
                    config["topP"] = input["top_p"].clone();
                }
                if config != json!({}) {
                    body["generationConfig"] = config;
                }
                body
            }
        };
        let tools: Vec<_> = array(&input["tools"])
            .iter()
            .filter_map(|t| {
                let f = &t["function"];
                let name = text(f, "name");
                if t["type"] != "function" || name.is_empty() {
                    return None;
                }
                let mut def = json!({"name":name,"description":text(f,"description")});
                let schema = if f["parameters"].is_object() {
                    f["parameters"].clone()
                } else {
                    json!({"type":"object","properties":{}})
                };
                if self == Anthropic {
                    def["input_schema"] = schema;
                    if std::env::var("ANTHROPIC_STRICT_TOOL_USE").as_deref() != Ok("0") {
                        def["strict"] = json!(true);
                    }
                } else {
                    def["parametersJsonSchema"] = schema;
                }
                Some(def)
            })
            .collect();
        if !tools.is_empty() {
            let choice = &input["tool_choice"];
            let name = text(&choice["function"], "name");
            if self == Anthropic {
                body["tools"] = Value::Array(tools);
                body["tool_choice"] = if !name.is_empty() {
                    json!({"type":"tool","name":name})
                } else if choice == "required" {
                    json!({"type":"any"})
                } else if choice == "none" {
                    json!({"type":"none"})
                } else {
                    json!({"type":"auto"})
                };
            } else {
                body["tools"] = json!([{"functionDeclarations":tools}]);
                body["toolConfig"]["functionCallingConfig"] = if !name.is_empty() {
                    json!({"mode":"ANY","allowedFunctionNames":[name]})
                } else if choice == "required" {
                    json!({"mode":"ANY"})
                } else if choice == "none" {
                    json!({"mode":"NONE"})
                } else {
                    json!({"mode":"AUTO"})
                };
            }
        }
        body
    }

    fn messages(self, source: &[Value]) -> (String, Vec<Value>) {
        let mut system = Vec::new();
        let mut messages = Vec::new();
        let mut index = 0;
        while let Some(row) = source.get(index) {
            index += 1;
            let content = &row["content"];
            let assistant = match text(row, "role") {
                "system" | "developer" => {
                    let instruction = plain(content);
                    if !instruction.trim().is_empty() {
                        system.push(instruction);
                    }
                    continue;
                }
                "user" => false,
                "assistant" => true,
                // Tool responses are consumed together with the call immediately preceding them.
                _ => continue,
            };
            let mut parts = Vec::new();
            if let Some(s) = content.as_str() {
                if !s.is_empty() {
                    parts.push(self.text(s));
                }
            } else {
                for part in array(content) {
                    match text(part, "type") {
                        "text" => {
                            if let Some(s) = part["text"].as_str().filter(|v| !v.is_empty()) {
                                parts.push(self.text(s));
                            }
                        }
                        "image_url" if !assistant => {
                            if let Some(image) = self.image(text(&part["image_url"], "url")) {
                                parts.push(image);
                            }
                        }
                        _ => {}
                    }
                }
            }
            let mut replies = Vec::new();
            if assistant {
                // Keep only complete pairs, coalescing duplicate call and reply IDs.
                let mut results = HashMap::new();
                while let Some(reply) = source.get(index).filter(|v| v["role"] == "tool") {
                    index += 1;
                    results
                        .entry(text(reply, "tool_call_id"))
                        .or_insert(&reply["content"]);
                }
                for call in array(&row["tool_calls"]) {
                    let id = text(call, "id");
                    let name = text(&call["function"], "name");
                    if id.is_empty() || name.is_empty() {
                        continue;
                    }
                    let Some(reply) = results.remove(id) else {
                        continue;
                    };
                    let args = arguments(&call["function"]["arguments"]);
                    let answer = plain(reply);
                    if self == Anthropic {
                        parts.push(json!({"type":"tool_use","id":id,"name":name,"input":args}));
                        replies
                            .push(json!({"type":"tool_result","tool_use_id":id,"content":answer}));
                    } else {
                        let mut part = json!({"functionCall":{"name":name,"args":args}});
                        if let Some(sig) =
                            call["extra_content"]["google"]["thought_signature"].as_str()
                        {
                            part["thoughtSignature"] = json!(sig);
                        }
                        parts.push(part);
                        let response = serde_json::from_str::<Value>(&answer)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({"result":answer}));
                        replies.push(json!({"functionResponse":{"name":name,"response":response}}));
                    }
                }
            }
            self.push(&mut messages, assistant, parts);
            self.push(&mut messages, false, replies);
        }
        (system.join("\n\n").trim().to_owned(), messages)
    }

    fn push(self, out: &mut Vec<Value>, assistant: bool, parts: Vec<Value>) {
        if parts.is_empty() {
            return;
        }
        match self {
            Anthropic => {
                let role = if assistant { "assistant" } else { "user" };
                if let Some(last) = out.last_mut().filter(|v| v["role"] == role)
                    && let Some(blocks) = last["content"].as_array_mut()
                {
                    blocks.extend(parts);
                } else {
                    out.push(json!({"role":role,"content":parts}));
                }
            }
            Google => out.push(json!({"role":if assistant{"model"}else{"user"},"parts":parts})),
        }
    }
    fn text(self, s: &str) -> Value {
        match self {
            Anthropic => json!({"type":"text","text":s}),
            Google => json!({"text":s}),
        }
    }
    fn image(self, url: &str) -> Option<Value> {
        let (mime, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
        if !matches!(
            mime,
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
        ) || data.is_empty()
        {
            return None;
        }
        Some(match self {
            Anthropic => {
                json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}})
            }
            Google => json!({"inlineData":{"mimeType":mime,"data":data}}),
        })
    }
}

fn arguments(raw: &Value) -> Value {
    if raw.is_object() {
        return raw.clone();
    }
    let v = raw.as_str().unwrap_or_default().trim();
    // Some providers wrap JSON in text/code fences. Never forward a malformed fragment.
    v.find('{')
        .zip(v.rfind('}'))
        .and_then(|(a, b)| v.get(a..=b))
        .and_then(|v| serde_json::from_str(v).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}
fn plain(content: &Value) -> String {
    if let Some(value) = content.as_str() {
        return value.to_owned();
    }
    array(content)
        .iter()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}
fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn stop_sequences(body: &Value) -> Option<Value> {
    match &body["stop"] {
        Value::String(s) => Some(json!([s])),
        Value::Array(list) => Some(json!(list)),
        _ => None,
    }
}
