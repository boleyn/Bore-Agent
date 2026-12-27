//! Stateless Hermes text completions. Only explicitly selected assistant text
//! can leave the workspace. Never forward an SDK frame or raw execution error.
use axum::{
    Json,
    body::Bytes,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input<'a> {
    #[serde(default)]
    model: &'a str,
    #[serde(default)]
    stream: bool,
    #[serde(borrow)]
    messages: Vec<Message<'a>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Message<'a> {
    role: &'a str,
    content: &'a str,
}

#[allow(clippy::result_large_err)]
pub(super) fn validate(
    body: &mut Value,
    h: &HeaderMap,
    allow_default: bool,
) -> Result<(), Response> {
    if !h.contains_key("x-hermes-session-id")
        && !h.contains_key("x-hermes-session-key")
        && let Ok(input) = Input::deserialize(&*body)
        && (!input.model.trim().is_empty() || (allow_default && body.get("model").is_none()))
        && input
            .messages
            .iter()
            .all(|row| matches!(row.role, "system" | "user" | "assistant"))
        && input
            .messages
            .last()
            .is_some_and(|row| row.role == "user" && !row.content.trim().is_empty())
    {
        let stream = input.stream;
        let model = json!(input.model.trim());
        body["model"] = model;
        body["stream"] = json!(stream);
        return Ok(());
    }
    Err((StatusCode::BAD_REQUEST, Json(json!({"error":{"type":"invalid_request_error","message":"Expected stateless text messages, model and optional stream"}}))).into_response())
}

fn failure() -> Value {
    json!({"error":{"type":"server_error","message":"Agent execution failed"}})
}

pub(super) struct Completion {
    id: String,
    created: i64,
    model: String,
    stream: bool,
    started: bool,
    emitted: bool,
    success: Option<bool>,
    text: String,
}
impl Completion {
    pub(super) fn new(model: &str, stream: bool) -> Self {
        Self {
            id: format!("chatcmpl-{}", Uuid::new_v4()),
            created: chrono::Utc::now().timestamp(),
            model: model.to_owned(),
            stream,
            started: false,
            emitted: false,
            success: None,
            text: String::new(),
        }
    }
    fn envelope(&self, object: &str, choice: Value) -> Value {
        json!({"id":self.id,"created":self.created,"model":self.model,"object":object,"choices":[choice]})
    }
    fn chunk(&self, delta: Value, finish: Option<&str>) -> Bytes {
        let frame = self.envelope(
            "chat.completion.chunk",
            json!({"index":0,"delta":delta,"finish_reason":finish}),
        );
        Bytes::from(format!("data: {frame}\n\n"))
    }
    pub(super) fn event(&mut self, name: &str, data: &Value) -> Vec<Bytes> {
        let mut out = Vec::new();
        if self.success.is_some() {
            return out;
        }
        if self.stream && !self.started {
            out.push(self.chunk(json!({"role":"assistant"}), None));
            self.started = true;
        }
        match name {
            "stream_event" if self.stream && data["subtype"] == "text_delta" => {
                if let Some(text) = data["text"].as_str().filter(|s| !s.is_empty()) {
                    out.push(self.chunk(json!({"content":text}), None));
                    self.emitted = true;
                }
            }
            "message" => match &data["message"]["message"]["content"] {
                Value::String(text) => self.text.clone_from(text),
                Value::Array(parts) => {
                    self.text = parts
                        .iter()
                        .filter(|v| v["type"] == "text")
                        .filter_map(|v| v["text"].as_str())
                        .collect()
                }
                _ => {}
            },
            "done" | "error" => {
                self.success = Some(name == "done");
                if self.stream {
                    if name == "error" {
                        out.push(Bytes::from(format!("data: {}\n\n", failure())));
                    } else {
                        if !self.emitted && !self.text.is_empty() {
                            out.push(self.chunk(json!({"content":self.text}), None));
                        }
                        out.push(self.chunk(json!({}), Some("stop")));
                    }
                    out.push(Bytes::from_static(b"data: [DONE]\n\n"));
                }
            }
            _ => {}
        }
        out
    }
    pub(super) fn finish(self) -> Response {
        if self.success != Some(true) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(failure())).into_response();
        }
        Json(self.envelope("chat.completion",json!({"index":0,"message":{"role":"assistant","content":self.text},"finish_reason":"stop"}))).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> Value {
        json!({"message":{"message":{"content":[
            {"type":"text","text":"你好"},{"type":"tool_result","content":"private"},{"type":"thinking","text":"private"}
        ]}}})
    }
    fn parse(bytes: &Bytes) -> Value {
        let line = std::str::from_utf8(bytes)
            .unwrap()
            .strip_prefix("data: ")
            .unwrap()
            .strip_suffix("\n\n")
            .unwrap();
        serde_json::from_str(line).unwrap()
    }
    #[tokio::test]
    async fn accepts_text_history_and_rejects_workspace_state_and_controls() {
        let mut body = json!({"model":" demo ","messages":[
            {"role":"system","content":"intro"},{"role":"user","content":"一"},
            {"role":"assistant","content":"二"},{"role":"user","content":"三"}
        ]});
        let h = HeaderMap::new();
        validate(&mut body, &h, false).unwrap();
        assert_eq!(body["stream"], false);
        assert_eq!(body["model"], "demo");
        for (k, v) in [
            ("sandboxKind", json!("local")),
            ("conversation_id", json!("other")),
            ("stream", json!("false")),
            ("model", json!(" ")),
            ("messages", json!([])),
            ("messages", json!([{"role":"assistant","content":"end"}])),
            (
                "messages",
                json!([{"role":"user","content":"x","tools":[]}]),
            ),
            ("messages", json!([{"role":"user","content":"  "}])),
            ("messages", json!([{"role":"user","content":[]}])),
        ] {
            let mut bad = body.clone();
            bad[k] = v;
            let err = validate(&mut bad, &h, false).unwrap_err();
            assert_eq!(err.status(), StatusCode::BAD_REQUEST);
            let payload = axum::body::to_bytes(err.into_body(), 1024).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&payload).unwrap()["error"]["type"],
                "invalid_request_error"
            );
        }
        for header in ["x-hermes-session-key", "x-hermes-session-id"] {
            let mut h = HeaderMap::new();
            h.insert(header, "".parse().unwrap());
            assert!(validate(&mut body, &h, false).is_err());
        }
    }
    #[test]
    fn cli_allows_an_omitted_model_but_no_workspace_override() {
        let h = HeaderMap::new();
        let mut body = json!({"messages":[{"role":"user","content":"你好"}]});
        assert!(validate(&mut body, &h, false).is_err());
        validate(&mut body, &h, true).unwrap();
        assert_eq!(body["model"], "");
        assert_eq!(body["stream"], false);
        body["model"] = json!("demo");
        for key in [
            "token",
            "projectToken",
            "deviceAccess",
            "conversationId",
            "channel",
        ] {
            let mut input = body.clone();
            input[key] = json!("override");
            assert!(validate(&mut input, &h, true).is_err());
        }
    }

    #[test]
    fn stream_has_one_id_no_internal_details_no_duplicate_text_and_one_terminator() {
        let mut c = Completion::new("demo", true);
        let mut frames = c.event(
            "stream_event",
            &json!({"subtype":"thinking_delta","text":"private"}),
        );
        frames.extend(c.event(
            "stream_event",
            &json!({"subtype":"files_updated","files":{"secret":"private"}}),
        ));
        frames.extend(c.event(
            "stream_event",
            &json!({"subtype":"text_delta","text":"你好"}),
        ));
        frames.extend(c.event("message", &message()));
        frames.extend(c.event("done", &Value::Null));
        assert_eq!(frames.pop().unwrap(), "data: [DONE]\n\n");
        let chunks: Vec<_> = frames.iter().map(parse).collect();
        assert_eq!(chunks.len(), 3);
        assert!(chunks.iter().all(|v| v["id"] == c.id
            && v["model"] == "demo"
            && !v.to_string().contains("private")));
        assert_eq!(
            chunks[0]["choices"][0]["delta"],
            json!({"role":"assistant"})
        );
        assert_eq!(chunks[1]["choices"][0]["delta"], json!({"content":"你好"}));
        assert_eq!(
            chunks[2]["choices"][0],
            json!({"index":0,"delta":{},"finish_reason":"stop"})
        );
        assert!(c.event("done", &Value::Null).is_empty());
    }
    #[test]
    fn no_deltas_falls_back_to_final_message() {
        let mut c = Completion::new("demo", true);
        c.event(
            "message",
            &json!({"message":{"message":{"content":"fallback"}}}),
        );
        let frames = c.event("done", &Value::Null);
        assert_eq!(
            parse(&frames[0])["choices"][0]["delta"]["content"],
            "fallback"
        );
    }
    #[tokio::test]
    async fn json_releases_only_persisted_assistant_text() {
        let mut c = Completion::new("demo", false);
        assert!(c.event("message", &message()).is_empty());
        assert!(c.event("done", &Value::Null).is_empty());
        let bytes = axum::body::to_bytes(c.finish().into_body(), 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body["choices"][0]["message"],
            json!({"role":"assistant","content":"你好"})
        );
        assert_eq!(
            Completion::new("demo", false).finish().status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
    #[test]
    fn execution_errors_are_redacted_and_never_report_success() {
        let mut c = Completion::new("demo", true);
        let frames = c.event("error", &json!({"message":"private"}));
        assert_eq!(frames.len(), 3);
        assert_eq!(parse(&frames[1]), failure());
        assert_eq!(frames.last().unwrap(), "data: [DONE]\n\n");
        assert!(c.event("done", &Value::Null).is_empty());
        assert_eq!(c.finish().status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
