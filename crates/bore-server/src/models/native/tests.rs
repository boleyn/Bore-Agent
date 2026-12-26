use super::super::{endpoint, send};
use super::*;
use axum::{
    Json, Router,
    http::{HeaderMap, Uri},
    response::{IntoResponse, Response},
};
use bore_agent::ModelEvents;
use reqwest::Body;
use std::io::Error;

fn request(stream: bool) -> Value {
    json!({
        "model":"demo", "stream":stream, "max_tokens":64, "temperature":1.0, "stop":"halt",
        "messages":[{"role":"system","content":"Be brief."},{"role":"user","content":"Hello"}],
        "tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object"}}}],
        "tool_choice":{"type":"function","function":{"name":"lookup"}},
        "auth":"should-never-leave-the-gateway"
    })
}

fn sse(events: Vec<Value>) -> Response {
    let body: String = events
        .into_iter()
        .map(|event| format!("data: {event}\r\n\r\n"))
        .collect();
    ([("content-type", "text/event-stream")], body).into_response()
}

async fn mock(uri: Uri, headers: HeaderMap, Json(input): Json<Value>) -> Response {
    assert!(input.get("auth").is_none());
    let streaming = headers["accept"] == "text/event-stream";
    match uri.path() {
        "/v1/chat/completions" => {
            assert_eq!(headers["authorization"], "Bearer fixture");
            assert!(!headers.contains_key("x-goog-api-key"));
            assert!(!headers.contains_key("x-api-key"));
            assert_eq!(input["temperature"], 0.4);
            Json(json!({"choices":[{"message":{"role":"assistant","content":"OK"},"finish_reason":"stop"}]})).into_response()
        }
        "/v1/messages" => {
            assert!(!headers.contains_key("authorization"));
            assert!(!headers.contains_key("x-goog-api-key"));
            assert_eq!(headers["x-api-key"], "fixture");
            assert_eq!(headers["anthropic-version"], "2023-06-01");
            assert_eq!(input["stream"], streaming);
            assert_eq!(input["max_tokens"], 64);
            assert_eq!(input["temperature"], 0.4);
            assert_eq!(input["stop_sequences"], json!(["halt"]));
            assert_eq!(input["system"], "Be brief.");
            assert_eq!(
                input["messages"],
                json!([{"role":"user","content":[{"type":"text","text":"Hello"}]}])
            );
            assert_eq!(input["tools"][0]["input_schema"], json!({"type":"object"}));
            assert_eq!(input["tool_choice"], json!({"type":"tool","name":"lookup"}));
            if streaming {
                return sse(vec![
                    json!({"type":"message_start","message":{"id":"msg","usage":{"input_tokens":7}}}),
                    json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"thought"}}),
                    json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"你好"}}),
                    json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"first","name":"lookup","input":{}}}),
                    json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"a\":"}}),
                    json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"1}"}}),
                    json!({"type":"content_block_stop","index":2}),
                    json!({"type":"content_block_start","index":3,"content_block":{"type":"tool_use","id":"second","name":"lookup","input":{}}}),
                    json!({"type":"content_block_stop","index":3}),
                    json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":3}}),
                    json!({"type":"message_stop"}),
                ]);
            }
            Json(json!({"id":"msg","content":[{"type":"thinking","thinking":"thought"},{"type":"text","text":"你好"},
                {"type":"tool_use","id":"first","name":"lookup","input":{"a":1}}],
                "stop_reason":"tool_use","usage":{"input_tokens":7,"output_tokens":3}})).into_response()
        }
        "/v1beta/models/demo:generateContent" | "/v1beta/models/demo:streamGenerateContent" => {
            assert!(!headers.contains_key("authorization"));
            assert!(!headers.contains_key("x-api-key"));
            assert_eq!(headers["x-goog-api-key"], "fixture");
            assert_eq!(uri.query(), streaming.then_some("alt=sse"));
            assert_eq!(uri.path().ends_with(":streamGenerateContent"), streaming);
            assert_eq!(
                input["generationConfig"],
                json!({"maxOutputTokens":64,"temperature":0.4,"stopSequences":["halt"]})
            );
            assert_eq!(
                input["systemInstruction"],
                json!({"parts":[{"text":"Be brief."}]})
            );
            assert_eq!(
                input["contents"],
                json!([{"role":"user","parts":[{"text":"Hello"}]}])
            );
            assert_eq!(
                input["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"],
                json!({"type":"object"})
            );
            assert_eq!(
                input["toolConfig"]["functionCallingConfig"],
                json!({"mode":"ANY","allowedFunctionNames":["lookup"]})
            );
            let parts = json!([{"text":"thought","thought":true},{"text":"你好"}]);
            let call = json!({"functionCall":{"id":"first","name":"lookup","args":{"a":1}},"thoughtSignature":"sig"});
            let usage =
                json!({"promptTokenCount":7,"candidatesTokenCount":2,"thoughtsTokenCount":1});
            if streaming {
                return sse(vec![
                    json!({"candidates":[{"content":{"parts":parts}}]}),
                    json!({"candidates":[{"content":{"parts":[call]}}]}),
                    json!({"candidates":[{"content":{"parts":[call]},"finishReason":"STOP"}]}),
                    json!({"usageMetadata":usage}),
                ]);
            }
            Json(json!({"candidates":[{"content":{"parts":[parts[0],parts[1],call]},"finishReason":"STOP"}],"usageMetadata":usage})).into_response()
        }
        _ => panic!("wrong upstream route {uri}"),
    }
}

#[tokio::test]
async fn three_protocols_use_their_own_wire_format_and_preserve_tools() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(mock))
            .await
            .unwrap()
    });
    for protocol in ["openai", "anthropic", "google"] {
        let url = if protocol == "google" {
            base.clone()
        } else {
            format!("{base}/v1/")
        };
        let profile = json!({"id":"demo","protocol":protocol,"key":"fixture","baseUrl":url,"maxTemperature":0.4});
        let result = send(&profile, false, request(false))
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        let choice = &result["choices"][0];
        let message = &choice["message"];
        if protocol == "openai" {
            assert_eq!(message["content"], "OK");
            continue;
        }
        let usage = json!({"prompt_tokens":7,"completion_tokens":3,"total_tokens":10});
        assert_eq!(result["model"], "demo");
        assert_eq!(result["usage"], usage);
        assert_eq!(choice["finish_reason"], "tool_calls");
        assert_eq!(message["content"], "你好");
        assert_eq!(message["reasoning_content"], "thought");
        let tool = &message["tool_calls"][0];
        assert_eq!(tool["id"], "first");
        assert_eq!(
            tool["function"],
            json!({"name":"lookup","arguments":r#"{"a":1}"#})
        );
        assert!(tool.get("index").is_none());
        if protocol == "google" {
            assert_eq!(tool["extra_content"]["google"]["thought_signature"], "sig");
        }
        let response = send(&profile, false, request(true)).await.unwrap();
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        let bytes = response.bytes().await.unwrap();
        let mut parser = ModelEvents::default();
        let mut events: Vec<_> = bytes
            .chunks(3)
            .flat_map(|chunk| parser.push(chunk).unwrap())
            .collect();
        assert_eq!(events.pop(), Some(None));
        let chunks: Vec<_> = events.into_iter().map(Option::unwrap).collect();
        assert_eq!(
            chunks[0]["choices"][0]["delta"]["reasoning_content"],
            "thought"
        );
        assert_eq!(chunks[1]["choices"][0]["delta"]["content"], "你好");
        assert!(chunks.iter().all(|chunk| chunk["id"] == chunks[0]["id"]));
        let last = chunks.last().unwrap();
        assert_eq!(last["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(last["usage"], usage);
        let calls: Vec<_> = chunks
            .iter()
            .flat_map(|chunk| array(&chunk["choices"][0]["delta"]["tool_calls"]))
            .collect();
        assert_eq!(calls[0]["index"], 0);
        assert_eq!(calls[0]["id"], "first");
        assert_eq!(calls[0]["function"]["name"], "lookup");
        let input = |index: u64| {
            calls
                .iter()
                .filter(|call| call["index"] == index)
                .filter_map(|call| call["function"]["arguments"].as_str())
                .collect::<String>()
        };
        assert_eq!(input(0), r#"{"a":1}"#);
        if protocol == "anthropic" {
            assert_eq!(input(1), "{}");
        } else {
            assert_eq!(calls.len(), 1);
        }
    }
    task.abort();
}

#[test]
fn native_history_pairs_only_complete_calls_and_preserves_images_and_signatures() {
    let call = json!({"id":"a","type":"function","function":{"name":"lookup","arguments":"```json\n{\"key\":1}\n```"},"extra_content":{"google":{"thought_signature":"sig"}}});
    let input = json!({"model":"demo","messages":[
        {"role":"user","content":[{"type":"text","text":"Hi"},{"type":"image_url","image_url":{"url":"data:image/png;base64,AQ=="}}]},
        {"role":"assistant","tool_calls":[call,call,{"id":"b","function":{"name":"missing"}}]},
        {"role":"tool","tool_call_id":"a","content":"{\"value\":2}"},
        {"role":"tool","tool_call_id":"a","content":"duplicate"},
        {"role":"tool","tool_call_id":"orphan","content":"orphan"},
    ]});
    let a = Anthropic.body(&input);
    assert_eq!(a["messages"][0]["content"][1]["source"]["data"], "AQ==");
    assert_eq!(
        a["messages"][1]["content"],
        json!([{"type":"tool_use","id":"a","name":"lookup","input":{"key":1}}])
    );
    assert_eq!(
        a["messages"][2]["content"],
        json!([{"type":"tool_result","tool_use_id":"a","content":"{\"value\":2}"}])
    );
    let g = Google.body(&input);
    assert_eq!(g["contents"][0]["parts"][1]["inlineData"]["data"], "AQ==");
    assert_eq!(
        g["contents"][1]["parts"],
        json!([{"functionCall":{"name":"lookup","args":{"key":1}},"thoughtSignature":"sig"}])
    );
    assert_eq!(
        g["contents"][2]["parts"],
        json!([{"functionResponse":{"name":"lookup","response":{"value":2}}}])
    );
}

fn upstream(content: &str, kind: &str) -> reqwest::Response {
    let packets = content
        .as_bytes()
        .iter()
        .map(|byte| Ok::<_, Error>(vec![*byte]))
        .collect::<Vec<_>>();
    axum::http::Response::builder()
        .header("content-type", kind)
        .body(Body::wrap_stream(futures_util::stream::iter(packets)))
        .unwrap()
        .into()
}

#[tokio::test]
async fn fragmented_utf8_is_valid_but_truncated_streams_never_complete() {
    let valid = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"你好\"}]},\"finishReason\":\"MAX_TOKENS\"}]}\r\n\r\n";
    let response = Google
        .adapt(upstream(valid, "text/event-stream"), "gemini", true)
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        response.contains("你好")
            && response.contains("length")
            && response.ends_with("data: [DONE]\n\n")
    );
    for (provider, wire) in [
        (Google, "data: {bad json}\n\n"),
        (Google, "data: {\"candidates\":[{}]}\n\n"),
        (
            Google,
            "data: {\"candidates\":[{\"finishReason\":\"STOP\"}]}\n\ndata: {",
        ),
        (
            Anthropic,
            "data: {\"type\":\"error\",\"error\":{\"message\":\"private information\"}}\n\n",
        ),
        (
            Anthropic,
            "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"name\":\"x\",\"id\":\"y\"}}\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
        ),
    ] {
        let body = provider
            .adapt(upstream(wire, "text/event-stream"), "demo", true)
            .await
            .unwrap();
        let err = body.bytes().await.unwrap_err();
        assert!(!err.to_string().contains("private information"));
    }
}

#[test]
fn native_endpoints_are_scoped_and_cannot_override_the_api_path() {
    for protocol in ["google", "anthropic", "not-supported"] {
        assert!(
            endpoint(
                &json!({"protocol":protocol,"baseUrl":"https://example.org"}),
                false
            )
            .is_err()
        );
        assert!(endpoint(&json!({"protocol":protocol,"key":"fixture"}), true).is_err());
    }
    assert!(
        endpoint(
            &json!({"protocol":"unsupported","baseUrl":"https://example.org","key":"fixture"}),
            true
        )
        .is_err()
    );
    for id in [
        "../example",
        "models/..",
        "models/../v1",
        "a?key=b",
        "a%23b",
    ] {
        let mut url = Url::parse("https://example.org/base").unwrap();
        assert!(Google.endpoint(&mut url, id, true).is_err());
    }
    let mut url = Url::parse("https://example.org/base/v1beta/").unwrap();
    Google
        .endpoint(&mut url, "models/gemini-1.5", false)
        .unwrap();
    assert_eq!(
        url.as_str(),
        "https://example.org/base/v1beta/models/gemini-1.5:generateContent"
    );
}

#[tokio::test]
#[ignore = "requires BORE_TEST_MONGODB_URI and an isolated dummy sandbox token"]
async fn model_channels_mongo_round_trip() {
    use super::super::{complete, profile, selected};
    use mongodb::bson::{Document, doc, oid::ObjectId};
    let db = mongodb::Client::with_uri_str(std::env::var("BORE_TEST_MONGODB_URI").unwrap())
        .await
        .unwrap()
        .database(&format!("bore_test_{}", uuid::Uuid::new_v4().simple()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(mock))
            .await
            .unwrap();
    });
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("config")).unwrap();
    std::fs::write(root.path().join("config/config.json"),
        json!({"model":[{"id":"demo","protocol":"anthropic","baseUrl":base,"key":"fixture","maxTemperature":0.4,"maxContext":8192}]}).to_string()).unwrap();
    let owner = ObjectId::new();
    let user = doc! {"_id":owner,"primaryModel":"demo","customModels":[
        {"id":"demo","protocol":"Google","baseUrl":"https://provider.invalid","key":"custom-only","maxContext":4096},
        {"id":"missing-key","protocol":"Google","baseUrl":"https://provider.invalid","keyEnv":"AGENT_SANDBOX_EXEC_TOKEN"},
    ]};
    db.collection::<Document>("users")
        .insert_one(user.clone())
        .await
        .unwrap();
    let state = crate::AppState {
        db: db.clone(),
        root: root.path().to_path_buf().into(),
        secret: "test-secret".into(),
        internal: "test-internal".into(),
        http: reqwest::Client::new(),
        proxy: reqwest::Client::new(),
        cloud: crate::cloud::Cloud::new().unwrap(),
    };
    let user = crate::auth::by_id(&state, &owner.to_hex()).await.unwrap();
    let default = profile(&state, &user, &json!({})).await.unwrap();
    assert_eq!(default["id"], "demo");
    assert_eq!(default["channel"], "user");
    for (channel, expected, context) in [
        ("", "user", 4096),
        ("user", "user", 4096),
        ("aiproxy", "system", 8192),
        ("system", "system", 8192),
    ] {
        let row = profile(&state, &user, &json!({"model":"demo","channel":channel}))
            .await
            .unwrap();
        assert_eq!(row["channel"], expected);
        assert_eq!(row["maxContext"], context);
        assert!(row.get("baseUrl").is_none() && row.get("key").is_none());
        let (resolved, custom) = selected(&state, &user, "demo", channel).await.unwrap();
        assert_eq!(
            resolved["key"],
            if custom { "custom-only" } else { "fixture" }
        );
        assert_eq!(custom, expected == "user");
    }
    assert!(
        profile(
            &state,
            &user,
            &json!({"model":"missing-key","channel":"user"})
        )
        .await
        .is_err()
    );
    assert!(selected(&state, &user, "other", "user").await.is_err());
    assert!(selected(&state, &user, "demo", "unknown").await.is_err());
    let result = complete(&state, &user, request(true), "system")
        .await
        .unwrap();
    assert_eq!(result["choices"][0]["message"]["content"], "你好");
    task.abort();
    db.drop().await.unwrap();
}
