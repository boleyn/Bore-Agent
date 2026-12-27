use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::Output,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, process::Command, time::timeout};

type Requests = Arc<Mutex<Vec<Value>>>;

async fn completion(
    State(requests): State<Requests>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if headers
        .get(header::AUTHORIZATION)
        .is_none_or(|v| v != "Bearer fixture-token")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut requests = requests.lock().unwrap();
    requests.push(body);
    if requests.len() == 1 {
        let start = json!({"choices":[{"delta":{
            "reasoning_content":"hidden",
            "tool_calls":[{"index":0,"id":"save","type":"function","function":{
                "name":"Write","arguments":"{\"file_path\":\"/example.txt\","
            }}]
        }}]});
        let end = json!({"choices":[{"delta":{
            "tool_calls":[
                {"index":0,"function":{"arguments":"\"content\":\"你好\"}"}},
                {"index":1,"id":"read","type":"function","function":{
                    "name":"Read","arguments":"{\"file_path\":\"/example.txt\"}"
                }}
            ]
        },"finish_reason":"tool_calls"}]});
        return (
            [(header::CONTENT_TYPE, "text/event-stream")],
            format!(": keepalive\r\n\r\ndata: {start}\r\n\r\ndata: {end}\n\ndata: [DONE]\n\n"),
        )
            .into_response();
    }
    Json(json!({"choices":[{"message":{"role":"assistant","content":"完成"},"finish_reason":"stop"}]})).into_response()
}

async fn cli(root: &Path, app: Router) -> Output {
    command(root, app, &["run", "save and read"]).await
}

async fn command(root: &Path, app: Router, args: &[&str]) -> Output {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = server.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(server, app).await.unwrap();
    });
    let out = timeout(
        Duration::from_secs(10),
        Command::new(env!("CARGO_BIN_EXE_bore-host"))
            .kill_on_drop(true)
            .current_dir(root)
            .args(args)
            .env_remove("BORE_HOST_MCP_CONFIG")
            .env("BORE_MODEL_BASE_URL", format!("http://{addr}/v1/"))
            .env("BORE_MODEL_NAME", "mock-model")
            .env("BORE_MODEL_KEY", "fixture-token")
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    task.abort();
    assert!(!String::from_utf8_lossy(&out.stderr).contains("fixture-token"));
    assert!(!String::from_utf8_lossy(&out.stdout).contains("fixture-token"));
    out
}

#[tokio::test]
async fn direct_run_uses_native_tools_and_replays_results_to_local_model() {
    let dir = tempfile::tempdir().unwrap();
    let requests = Requests::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(completion))
        .with_state(requests.clone());
    let out = cli(dir.path(), app).await;
    let logs = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{logs}");
    assert!(logs.contains("宿主权限") && logs.contains("[Write] ok") && logs.contains("[Read] ok"));
    assert!(!logs.contains("hidden"));
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "完成\n");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("example.txt")).unwrap(),
        "你好"
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let first = &requests[0];
    assert_eq!(first["model"], "mock-model");
    assert_eq!(first["stream"], true);
    assert_eq!(first["tools"].as_array().unwrap().len(), 6);
    let second = &requests[1]["messages"];
    assert_eq!(second[3]["tool_call_id"], "save");
    assert_eq!(second[4]["tool_call_id"], "read");
    assert!(second[4]["content"].as_str().unwrap().contains("你好"));
}

#[tokio::test]
async fn truncated_sse_cannot_commit_a_write() {
    let dir = tempfile::tempdir().unwrap();
    let app = Router::new().route("/v1/chat/completions", post(|| async {
        let incomplete = json!({"choices":[{"delta":{"tool_calls":[{
            "id":"lost", "function":{"name":"Write","arguments":json!({"file_path":"lost.txt","content":"bad"}).to_string()}
        }]}}]});
        ([(header::CONTENT_TYPE,"text/event-stream")],format!("data: {incomplete}\n\n"))
    }));
    let out = cli(dir.path(), app).await;
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("model_stream_interrupted"));
    assert!(!dir.path().join("lost.txt").exists());
}

#[tokio::test]
async fn failed_model_does_not_echo_private_provider_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async { (StatusCode::UNAUTHORIZED, "bad token: fixture-token") }),
    );
    let out = cli(dir.path(), app).await;
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("model_http_401"));
}

#[tokio::test]
async fn explicit_local_skill_and_read_only_policy_apply_to_tool_calls() {
    let dir = tempfile::tempdir().unwrap();
    let skill = dir.path().join("skills/review");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: review\ndescription: Check edits\n---\nREVIEW_INSTRUCTIONS",
    )
    .unwrap();
    let other = dir.path().join("skills/other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("SKILL.md"), "UNSELECTED_INSTRUCTIONS").unwrap();
    let requests = Requests::default();
    let app = Router::new()
        .route("/v1/chat/completions", post(completion))
        .with_state(requests.clone());
    let out = command(
        dir.path(),
        app,
        &["run", "--skill", "review", "--read-only", "check"],
    )
    .await;
    assert!(out.status.success());
    let requests = requests.lock().unwrap();
    let body = &requests[0];
    let prompt = body["messages"][0]["content"].as_str().unwrap();
    assert!(prompt.contains("REVIEW_INSTRUCTIONS"));
    assert!(!prompt.contains("UNSELECTED_INSTRUCTIONS"));
    assert!(body["tools"].as_array().unwrap().iter().all(|t| matches!(
        t["function"]["name"].as_str(),
        Some("Read" | "Glob" | "Grep")
    )));
    assert!(!dir.path().join("example.txt").exists());
    assert!(String::from_utf8_lossy(&out.stderr).contains("[Write] failed"));
}
