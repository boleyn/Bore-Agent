use super::{network, text};
use crate::{AppState, Error};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode},
};
use bore_agent::mcp::{Discovery, Tool, call_result};
use reqwest::{Client, Response};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use url::Url;

pub(super) fn settings(plugin: &Value) -> Result<(Url, &str), Error> {
    let fields = &plugin["configValues"];
    let endpoint = match text(fields, "endpointUrl") {
        "" => text(plugin, "endpointUrl"),
        endpoint => endpoint,
    };
    let key = text(fields, "apiKey");
    HeaderValue::from_str(&network::authorization(key)).map_err(|_| failed())?;
    Ok((network::mcp_endpoint(endpoint)?, key))
}

fn failed() -> Error {
    Error::new(
        StatusCode::BAD_GATEWAY,
        "无法连接 MCP 服务器，请检查服务器地址和认证设置。",
    )
}

async fn result(mut response: Response, id: u64) -> Result<Value, Error> {
    let sse = response
        .headers()
        .get("content-type")
        .and_then(|s| s.to_str().ok())
        .is_some_and(|s| s.starts_with("text/event-stream"));
    let mut data = Vec::new();
    let mut offset = 0;
    let mut frame = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| failed())? {
        if data.len() + bytes.len() > 2 * 1024 * 1024 {
            return Err(failed());
        }
        data.extend_from_slice(&bytes);
        if !sse {
            continue;
        }
        while let Some(end) = data[offset..].iter().position(|b| *b == b'\n') {
            let line = &data[offset..offset + end];
            offset += end + 1;
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if let Some(chunk) = line.strip_prefix(b"data:") {
                frame.extend_from_slice(chunk);
                frame.push(b'\n');
            } else if line.is_empty() && !frame.is_empty() {
                let event: Value = serde_json::from_slice(&frame).map_err(|_| failed())?;
                if event["id"] == id {
                    return event
                        .get("result")
                        .filter(|x| x.is_object())
                        .cloned()
                        .ok_or_else(failed);
                }
                frame.clear();
            }
        }
    }
    let mut event: Value = serde_json::from_slice(&data).map_err(|_| failed())?;
    if event["id"] != id || !event["result"].is_object() {
        return Err(failed());
    }
    Ok(event["result"].take())
}

struct Session {
    client: Client,
    url: Url,
    key: String,
    id: Option<String>,
    protocol: String,
}
// Also covers aborted discovery, failed registration and unfinished probes.
impl Drop for Session {
    fn drop(&mut self) {
        if self.id.is_some()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let request = self
                .request(reqwest::Method::DELETE)
                .timeout(Duration::from_secs(2));
            runtime.spawn(async move {
                let _ = request.send().await;
            });
        }
    }
}

impl Session {
    async fn connect(plugin: &Value) -> Result<(Self, Vec<Tool>), Error> {
        let (url, key) = settings(plugin)?;
        let mut session = Self {
            client: network::mcp_client(&url).await?,
            url,
            key: key.into(),
            id: None,
            protocol: "2025-03-26".into(),
        };
        let tools = tokio::time::timeout(Duration::from_secs(20), session.discover())
            .await
            .map_err(|_| failed())??;
        Ok((session, tools))
    }

    fn request(&self, method: reqwest::Method) -> reqwest::RequestBuilder {
        let mut req = self
            .client
            .request(method, self.url.clone())
            .header("Accept", "application/json, text/event-stream");
        if let Some(id) = &self.id {
            req = req.header("Mcp-Session-Id", id);
        }
        if !self.key.is_empty() {
            req = req.header("Authorization", network::authorization(&self.key));
        }
        req.header("MCP-Protocol-Version", &self.protocol)
    }
    async fn post(&self, body: Value) -> Result<Response, Error> {
        let response = self
            .request(reqwest::Method::POST)
            .json(&body)
            .send()
            .await
            .map_err(|_| failed())?;
        if !response.status().is_success() {
            return Err(failed());
        }
        Ok(response)
    }
    async fn discover(&mut self) -> Result<Vec<Tool>, Error> {
        let response = self
            .post(json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {
                    "protocolVersion": self.protocol, "capabilities": {},
                    "clientInfo": {"name":"bore-server","version":env!("CARGO_PKG_VERSION")}
                }
            }))
            .await?;
        self.id = response
            .headers()
            .get("mcp-session-id")
            .and_then(|s| s.to_str().ok())
            .map(str::to_owned);
        let init = result(response, 1).await?;
        if let Some(version) = init["protocolVersion"].as_str() {
            self.protocol = version.to_string();
        }
        self.post(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?;
        if init["capabilities"].get("tools").is_none() {
            return Ok(Vec::new());
        }
        let mut params = json!({});
        let mut discovery = Discovery::default();
        let mut id = 2_u64;
        loop {
            let response = self
                .post(json!({"jsonrpc":"2.0","id":id,"method":"tools/list","params":params}))
                .await?;
            let page = result(response, id).await?;
            let Some(cursor) = discovery.push(&page).map_err(|_| failed())? else {
                return Ok(discovery.finish());
            };
            id += 1;
            params["cursor"] = json!(cursor);
        }
    }
}
pub async fn probe(plugin: &Value) -> Result<usize, Error> {
    Ok(Session::connect(plugin).await?.1.len())
}

// No upstream endpoint, credential or server-provided session identifier leaves
// Rust. The worker can only address the tools advertised during discovery.
struct Connection {
    owner: String,
    plugin: String,
    session: Session,
    tools: HashMap<String, bool>,
    next: AtomicU64,
}

impl Connection {
    fn new(owner: String, plugin: String, session: Session, tools: &[Tool]) -> Self {
        Self {
            owner,
            plugin,
            session,
            tools: tools
                .iter()
                .map(|t| (t.name.clone(), t.read_only))
                .collect(),
            next: AtomicU64::new(102),
        }
    }

    async fn call(&self, body: Value) -> Result<Value, Error> {
        let name = crate::param(&body, "tool")?;
        let read_only = *self.tools.get(name).ok_or_else(Error::forbidden)?;
        if !read_only && body["plan"] != false {
            return Err(Error::forbidden());
        }
        if !body["arguments"].is_object() {
            return Err(Error::bad("无效的 MCP 工具参数"));
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let response = self
            .session
            .post(json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":name,"arguments":body["arguments"]}}))
            .await?;
        let value = result(response, id).await?;
        Ok(call_result(&value))
    }
}

struct Lease {
    conn: Arc<Connection>,
    used: Instant,
}
// One sweep per server, regardless of how many runs open and close sources.
static ACTIVE: LazyLock<Mutex<HashMap<String, Lease>>> = LazyLock::new(|| {
    tokio::spawn(reap_idle());
    Mutex::default()
});

async fn reap_idle() {
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let mut active = ACTIVE.lock().await;
        active.retain(|_, lease| lease.used.elapsed() < Duration::from_secs(1800));
    }
}

async fn register(connection: Connection) -> Result<String, Error> {
    let mut active = ACTIVE.lock().await;
    if active
        .values()
        .filter(|lease| lease.conn.owner == connection.owner)
        .count()
        >= 64
    {
        return Err(Error::new(StatusCode::TOO_MANY_REQUESTS, "MCP 连接过多"));
    }
    let handle = uuid::Uuid::new_v4().to_string();
    active.insert(
        handle.clone(),
        Lease {
            conn: Arc::new(connection),
            used: Instant::now(),
        },
    );
    Ok(handle)
}

async fn lookup(owner: &str, handle: &str, close: bool) -> Result<Arc<Connection>, Error> {
    let mut active = ACTIVE.lock().await;
    let lease = active
        .get_mut(handle)
        .filter(|lease| lease.conn.owner == owner)
        .ok_or_else(Error::missing)?;
    lease.used = Instant::now();
    let conn = lease.conn.clone();
    if close {
        active.remove(handle);
    }
    Ok(conn)
}

async fn enabled(state: &AppState, owner: &str, id: &str) -> Result<Value, Error> {
    let plugin = super::find(state, owner, id).await?;
    if !super::config::enabled_mcp(&plugin, owner)
        || super::config::policy()?["disabled"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == "mcp"))
    {
        return Err(Error::forbidden());
    }
    Ok(plugin)
}

pub(crate) async fn tool(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let owner = crate::id(&crate::internal_user(&s, &headers).await?)?;
    match text(&body, "op") {
        "open" => {
            let id = crate::param(&body, "plugin")?;
            let plugin = enabled(&s, &owner, id).await?;
            let (session, tools) = Session::connect(&plugin).await?;
            let handle = register(Connection::new(owner, id.to_owned(), session, &tools)).await?;
            Ok(Json(json!({"handle":handle,"tools":tools})))
        }
        "call" => {
            let conn = lookup(&owner, crate::param(&body, "handle")?, false).await?;
            let plugin = enabled(&s, &owner, &conn.plugin).await?;
            let (url, key) = settings(&plugin)?;
            if url != conn.session.url || key != conn.session.key {
                return Err(Error::forbidden());
            }
            Ok(Json(
                tokio::time::timeout(Duration::from_secs(60), conn.call(body))
                    .await
                    .map_err(|_| failed())??,
            ))
        }
        "close" => {
            lookup(&owner, crate::param(&body, "handle")?, true).await?;
            Ok(Json(json!({})))
        }
        _ => Err(Error::bad("无效的 MCP 操作")),
    }
}

#[cfg(test)]
mod tests;
