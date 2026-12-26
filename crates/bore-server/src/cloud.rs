use super::*;
use axum::body::Bytes;
mod agent;
pub(crate) use agent::bridge;
mod workspace;
pub(crate) use workspace::Workspace;

#[derive(Clone)]
pub struct Cloud {
    url: url::Url,
    token: Arc<str>,
    pub(crate) terminals: Arc<terminal::Registry>,
    mirrors: Arc<workspace::Locks>,
    agents: Arc<agent::Sessions>,
}
impl Cloud {
    pub fn new() -> anyhow::Result<Self> {
        let url = url::Url::parse(
            &env::var("AGENT_SANDBOX_EXEC_URL")
                .unwrap_or_else(|_| "http://agent-sandbox:8091/exec".into()),
        )?;
        let token = env::var("AGENT_SANDBOX_EXEC_TOKEN")?;
        anyhow::ensure!(!token.is_empty(), "empty sandbox token");
        Ok(Self {
            url,
            token: token.into(),
            terminals: Default::default(),
            mirrors: Default::default(),
            agents: Default::default(),
        })
    }
}
async fn send(s: &AppState, action: &str, bytes: Bytes) -> Result<reqwest::Response, Error> {
    if !matches!(
        action,
        "ensure" | "status" | "finish" | "release" | "agent" | "exec"
    ) {
        return Err(Error::missing());
    }
    let url = s.cloud.url.join(action).map_err(Error::internal)?;
    s.proxy
        .post(url)
        .header("x-fastgpt-exec-token", &*s.cloud.token)
        .header("content-type", "application/json")
        .body(bytes)
        .timeout(Duration::from_secs(if matches!(action, "exec" | "agent") {
            630
        } else {
            30
        }))
        .send()
        .await
        .map_err(|_| Error::new(StatusCode::SERVICE_UNAVAILABLE, "云电脑管理服务暂不可用"))
}
pub async fn control(s: &AppState, uid: &str, action: &str) -> Result<Value, Error> {
    control_with_lease(s, uid, action, None).await
}
async fn control_with_lease(
    s: &AppState,
    uid: &str,
    action: &str,
    lease: Option<&str>,
) -> Result<Value, Error> {
    let mut request = json!({"protocolVersion":2,"workspaceKey":format!("user-{uid}")});
    if let Some(lease) = lease {
        request["lease"] = json!(lease);
    }
    let r = send(s, action, serde_json::to_vec(&request)?.into()).await?;
    if !r.status().is_success() {
        return Err(Error::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "云电脑暂不可用",
        ));
    }
    let status = r.json::<Value>().await?;
    if action == "ensure" && (status["status"] != "ready" || !status["sandboxId"].is_string()) {
        return Err(Error::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "云电脑尚未连接",
        ));
    }
    Ok(status)
}
pub async fn warm(s: &AppState, uid: &str) -> Value {
    // A short warm-up should finish before the first paint. Authentication remains
    // available during a broker outage. A real run must acquire its own lease.
    let state = s.clone();
    let owner = uid.to_owned();
    let bg = tokio::spawn(async move {
        for delay in [0, 250, 1000] {
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            if let Ok(status) = control(&state, &owner, "ensure").await {
                return status;
            }
        }
        json!({"status":"unavailable"})
    });
    tokio::time::timeout(Duration::from_secs(3), bg)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| json!({"status":"allocating"}))
}
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/core/sandbox/hostStatus", get(status))
        .route("/api/core/sandbox/wake", axum::routing::post(wake))
}
async fn status(State(s): State<AppState>, h: HeaderMap) -> Result<Json<Value>, Error> {
    let uid = id(&auth::user(&s, &h).await?)?;
    Ok(Json(json!({"host":control(&s,&uid,"status").await?})))
}
async fn wake(State(s): State<AppState>, h: HeaderMap) -> Result<Json<Value>, Error> {
    let uid = id(&auth::user(&s, &h).await?)?;
    Ok(Json(json!({"host":control(&s,&uid,"ensure").await?})))
}

pub(crate) fn encode_file(bytes: &[u8]) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD as B64};
    if !bytes[..bytes.len().min(8000)].contains(&0)
        && let Ok(value) = std::str::from_utf8(bytes)
        // A file whose literal contents are a data URL would otherwise be
        // decoded a second time by the project storage API.
        && !(value.trim_start().starts_with("data:") && value.contains(";base64,"))
    {
        value.to_owned()
    } else {
        format!("data:application/octet-stream;base64,{}", B64.encode(bytes))
    }
}
