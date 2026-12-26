//! Single-node control plane. Only the manager can talk to the Docker engine.
mod channel;
mod docker;

use std::{
    collections::HashMap,
    env,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    body::{Bytes, to_bytes},
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use docker::{Docker, MAX_BODY};
use serde::Deserialize;
use serde_json::json;
use subtle::ConstantTimeEq;
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::Mutex as AsyncMutex,
    task::JoinSet,
    time::sleep,
};
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(120);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Frame {
    protocol_version: Option<u32>,
    workspace_key: Option<String>,
    lease: Option<String>,
    command: Option<String>,
    timeout_ms: Option<u64>,
    op: Option<String>,
    run_id: Option<String>,
    #[serde(default, rename = "frame", deserialize_with = "pty_io")]
    pty_io: bool,
}

// Keep arbitrary turn payloads opaque. Only inspect the nested operation,
// without allocating a second copy of a potentially large seed or snapshot.
fn pty_io<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    struct Rpc {
        op: String,
    }
    let raw = <&serde_json::value::RawValue>::deserialize(deserializer)?.get();
    Ok(raw.starts_with('{')
        && serde_json::from_str::<Rpc>(raw).is_ok_and(|rpc| {
            matches!(
                rpc.op.as_str(),
                "pty_read" | "pty_write" | "pty_resize" | "pty_close"
            )
        }))
}

struct StateData {
    last_used: Instant,
    leases: HashMap<String, Instant>,
    channel: Option<channel::Channel>,
}

impl StateData {
    fn busy(&mut self, now: Instant) -> bool {
        self.leases.retain(|_, end| *end > now);
        !self.leases.is_empty()
    }
    fn renew(&mut self, id: &str) {
        self.leases.insert(id.to_owned(), Instant::now() + LEASE);
    }
}

struct Host {
    lifecycle: AsyncMutex<StateData>,
    exec: AsyncMutex<()>,
}

impl Host {
    fn new() -> Self {
        Self {
            lifecycle: AsyncMutex::new(StateData {
                last_used: Instant::now(),
                leases: HashMap::new(),
                channel: None,
            }),
            exec: AsyncMutex::new(()),
        }
    }
}

struct Fleet {
    entries: Mutex<HashMap<String, Arc<Host>>>,
    max: usize,
}

impl Fleet {
    fn get(&self, key: &str, allocate: bool) -> Option<Arc<Host>> {
        let mut entries = self.entries.lock().unwrap();
        if let Some(host) = entries.get(key) {
            return Some(host.clone());
        }
        if !allocate || entries.len() >= self.max {
            return None;
        }
        let host = Arc::new(Host::new());
        entries.insert(key.to_owned(), host.clone());
        Some(host)
    }

    fn forget(&self, key: &str, host: &Arc<Host>) {
        let mut entries = self.entries.lock().unwrap();
        // A racing allocation must continue to use the same lifecycle mutex.
        if Arc::strong_count(host) == 2 && entries.get(key).is_some_and(|h| Arc::ptr_eq(h, host)) {
            entries.remove(key);
        }
    }

    fn keys(&self) -> Vec<String> {
        self.entries.lock().unwrap().keys().cloned().collect()
    }
}

struct Manager {
    docker: Docker,
    fleet: Fleet,
    token: String,
    idle: Duration,
}

fn error(status: StatusCode, reason: &str) -> Response {
    (status, Json(json!({"error":reason}))).into_response()
}
fn status(state: &str) -> Response {
    Json(json!({"status":state})).into_response()
}
fn ready(id: &str) -> Response {
    Json(json!({
        "status":"ready", "sandboxId":&id[..12], "runtime":"hermes",
        "hostname":docker::WORKER_HOSTNAME, "username":docker::WORKER_USER
    }))
    .into_response()
}

impl Manager {
    async fn collect(&self, key: &str, shutdown: bool) -> Result<()> {
        let Some(host) = self.fleet.get(key, false) else {
            return Ok(());
        };
        let Ok(mut state) = host.lifecycle.try_lock() else {
            return Ok(());
        };
        let now = Instant::now();
        // The table and this task are the only holders when there is no active
        // request. Holds include queued commands and the full duration of polls.
        if !shutdown
            && (Arc::strong_count(&host) > 2
                || state.busy(now)
                || now.duration_since(state.last_used) < self.idle)
        {
            return Ok(());
        }
        self.docker.remove(key).await?;
        state.channel = None;
        self.fleet.forget(key, &host);
        Ok(())
    }

    async fn sweep(self: &Arc<Self>, shutdown: bool) {
        let mut jobs = JoinSet::new();
        for key in self.fleet.keys() {
            let manager = self.clone();
            jobs.spawn(async move { manager.collect(&key, shutdown).await });
        }
        while let Some(result) = jobs.join_next().await {
            if !matches!(result, Ok(Ok(()))) {
                eprintln!("sandbox cleanup failed: {result:?}");
            }
        }
    }

    async fn serve(&self, action: &str, frame: Frame, data: Bytes) -> Result<Response> {
        let key = frame.workspace_key.as_deref().unwrap_or_default();
        if !docker::valid_user(key) {
            return Ok(error(StatusCode::BAD_REQUEST, "invalid_user_workspace"));
        }
        if frame.protocol_version != Some(2) {
            return Ok(error(StatusCode::CONFLICT, "per_user_protocol_required"));
        }
        if frame
            .lease
            .as_deref()
            .is_some_and(|s| Uuid::try_parse(s).is_err())
        {
            return Ok(error(StatusCode::BAD_REQUEST, "invalid_lease"));
        }
        if action == "/exec" && frame.command.as_deref().is_none_or(|s| s.trim().is_empty()) {
            return Ok(error(StatusCode::BAD_REQUEST, "command_required"));
        }
        if action == "/agent"
            && (!matches!(
                frame.op.as_deref(),
                Some("start" | "next" | "cancel" | "rpc")
            ) || frame
                .run_id
                .as_deref()
                .is_none_or(|s| Uuid::try_parse(s).is_err()))
        {
            return Ok(error(StatusCode::BAD_REQUEST, "invalid_agent_request"));
        }

        // Live turns and open terminals belong to the current worker. Avoid an
        // Engine round trip per token or keystroke. pty_open still starts it.
        let continuation = action == "/agent"
            && (matches!(frame.op.as_deref(), Some("next" | "cancel"))
                || (frame.op.as_deref() == Some("rpc") && frame.pty_io));
        let allocate = !continuation && matches!(action, "/ensure" | "/exec" | "/agent");
        let Some(host) = self.fleet.get(key, allocate) else {
            return Ok(match action {
                "/agent" if continuation => error(StatusCode::NOT_FOUND, "run_not_found"),
                "/status" => status("sleeping"),
                "/release" | "/finish" => status("stopped"),
                _ => error(StatusCode::SERVICE_UNAVAILABLE, "worker_capacity_reached"),
            });
        };
        // Only legacy command/snapshot exchanges need to be serialized. The
        // host's polling and cancellation channels must remain independently live.
        let _serial = if action == "/exec" {
            Some(host.exec.lock().await)
        } else {
            None
        };
        let mut state = host.lifecycle.lock().await;
        match action {
            "/status" => {
                if !state
                    .channel
                    .as_ref()
                    .is_some_and(channel::Channel::connected)
                {
                    return Ok(status("sleeping"));
                }
                return Ok(match self.docker.status(key).await? {
                    Some(id) => ready(&id),
                    None => status("sleeping"),
                });
            }
            "/finish" => {
                if let Some(lease) = frame.lease {
                    state.leases.remove(&lease);
                }
                state.last_used = Instant::now();
                return Ok(status("ready"));
            }
            "/release" => {
                if state.busy(Instant::now()) || Arc::strong_count(&host) > 2 {
                    return Ok(status("ready"));
                }
                self.docker.remove(key).await?;
                state.channel = None;
                self.fleet.forget(key, &host);
                return Ok(status("stopped"));
            }
            _ => {}
        }
        state.last_used = Instant::now();
        let id = if continuation {
            None
        } else {
            if state.channel.is_none() {
                // Bind before starting Docker. Only this worker receives this subdirectory.
                state.channel = Some(self.docker.listen(key)?);
            }
            Some(self.docker.ensure(key).await?)
        };
        let sender = state
            .channel
            .as_ref()
            .context("worker not running")?
            .sender()
            .await?;
        if action == "/ensure" {
            if let Some(lease) = frame.lease {
                state.renew(&lease);
            }
            return Ok(ready(id.as_deref().context("worker not running")?));
        }
        drop(state);
        let timeout = if continuation {
            Duration::from_secs(15)
        } else {
            Duration::from_millis(
                frame
                    .timeout_ms
                    .unwrap_or_default()
                    .clamp(120_000, 3_600_000)
                    + 30_000,
            )
        };
        let result = channel::forward(sender, action, data, timeout).await;
        host.lifecycle.lock().await.last_used = Instant::now();
        let (code, bytes) = result?;
        Ok((code, [("content-type", "application/json")], bytes).into_response())
    }
}

async fn dispatch(State(manager): State<Arc<Manager>>, req: Request) -> Response {
    let supplied = req
        .headers()
        .get("x-fastgpt-exec-token")
        .map(|v| v.as_bytes())
        .unwrap_or_default();
    if !bool::from(manager.token.as_bytes().ct_eq(supplied)) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let path = req.uri().path().to_owned();
    let Ok(data) = to_bytes(req.into_body(), MAX_BODY).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "request_too_large");
    };
    let Ok(frame) = serde_json::from_slice::<Frame>(&data) else {
        return error(StatusCode::BAD_REQUEST, "invalid_json");
    };
    match manager.serve(&path, frame, data).await {
        Ok(response) => response,
        Err(e) => {
            eprintln!("sandbox-manager: {e:#}");
            error(StatusCode::SERVICE_UNAVAILABLE, "user_sandbox_unavailable")
        }
    }
}

fn app(manager: Arc<Manager>) -> Router {
    let mut router = Router::new().route("/health", get(async || Json(json!({"ok":true}))));
    for route in [
        "/ensure", "/finish", "/status", "/release", "/exec", "/agent",
    ] {
        router = router.route(route, post(dispatch));
    }
    router.with_state(manager)
}

#[tokio::main]
async fn main() -> Result<()> {
    let token = env::var("FASTGPT_EXEC_TOKEN")?.trim().to_owned();
    ensure!(!token.is_empty(), "FASTGPT_EXEC_TOKEN required");
    let idle = Duration::from_millis(
        env::var("USER_CLOUD_HOST_IDLE_MS")
            .unwrap_or_else(|_| "1800000".into())
            .parse()
            .context("USER_CLOUD_HOST_IDLE_MS")?,
    );
    let max = env::var("BORE_MAX_WORKERS")
        .unwrap_or_else(|_| "64".into())
        .parse::<usize>()
        .context("BORE_MAX_WORKERS")?;
    ensure!(
        idle >= Duration::from_secs(1) && max > 0,
        "invalid worker limits"
    );

    let docker = Docker::connect().await?;
    // Reopen each per-user listener after an unclean restart. Running
    // workers reconnect independently without needing a Web request.
    let mut entries = HashMap::new();
    for key in docker.recover().await? {
        let mut host = Host::new();
        host.lifecycle.get_mut().channel = Some(docker.listen(&key)?);
        entries.insert(key, Arc::new(host));
    }
    let manager = Arc::new(Manager {
        docker,
        token,
        idle,
        fleet: Fleet {
            max,
            entries: Mutex::new(entries),
        },
    });
    let listener = tokio::net::TcpListener::bind("0.0.0.0:8091").await?;
    let mut term = signal(SignalKind::terminate())?;
    let reaper = tokio::spawn({
        let manager = manager.clone();
        async move {
            loop {
                sleep(idle.min(Duration::from_secs(60))).await;
                manager.sweep(false).await;
            }
        }
    });
    axum::serve(listener, app(manager.clone()))
        .with_graceful_shutdown(async move {
            term.recv().await;
        })
        .await?;
    reaper.abort();
    let _ = reaper.await;
    manager.sweep(true).await;
    Ok(())
}
