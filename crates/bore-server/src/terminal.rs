//! Authenticated, reconnectable terminals. A session is bound to both its
//! account and its project. The browser never chooses a directory or host.
use super::*;
use axum::body::to_bytes;
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde::Deserialize;
use std::{collections::HashMap, sync::Mutex};
use tokio::{sync::broadcast, time::Instant};
use uuid::Uuid;

mod replay;
#[cfg(test)]
mod tests;

const IDLE: Duration = Duration::from_secs(300);
const MAX_INPUT: usize = 65536;
const LIMIT: &str = "请先关闭一个终端";
const EXPIRED: &str = "终端会话已结束，请重新打开";

fn expired() -> Error {
    Error::new(StatusCode::NOT_FOUND, EXPIRED)
}
fn invalid() -> Error {
    Error::bad("终端请求无效")
}
fn session_id(raw: &str) -> Result<Uuid, Error> {
    Uuid::try_parse(raw)
        .ok()
        .filter(|v| {
            raw.len() == 36 && v.get_version_num() == 4 && v.get_variant() == uuid::Variant::RFC4122
        })
        .ok_or_else(invalid)
}

#[derive(Deserialize)]
#[serde(
    tag = "op",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Action {
    Open {
        cols: u16,
        rows: u16,
    },
    Resume {
        session_id: String,
        cols: u16,
        rows: u16,
    },
    Read {
        session_id: String,
        #[serde(default, deserialize_with = "cursor")]
        cursor: Option<u64>,
    },
    Write {
        session_id: String,
        data: String,
    },
    Resize {
        session_id: String,
        cols: u16,
        rows: u16,
    },
    Sync {
        session_id: String,
    },
    Close {
        session_id: String,
    },
}
// An omitted cursor is the pre-replay polling protocol. Null is not a cursor.
fn cursor<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    u64::deserialize(d).map(Some)
}
impl Action {
    fn parse(bytes: &[u8]) -> Result<(Self, Option<Uuid>), Error> {
        let op: Self = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        match &op {
            Self::Open { cols, rows }
            | Self::Resume { cols, rows, .. }
            | Self::Resize { cols, rows, .. }
                if !(2..=1000).contains(cols) || !(1..=500).contains(rows) =>
            {
                return Err(invalid());
            }
            Self::Write { data, .. }
                if data.is_empty()
                    || data.len() > MAX_INPUT.div_ceil(3) * 4
                    || !B64.decode(data).is_ok_and(|bytes| bytes.len() <= MAX_INPUT) =>
            {
                return Err(invalid());
            }
            _ => {}
        }
        let id = match &op {
            Self::Open { .. } => None,
            Self::Resume { session_id: id, .. }
            | Self::Resize { session_id: id, .. }
            | Self::Read { session_id: id, .. }
            | Self::Write { session_id: id, .. }
            | Self::Sync { session_id: id }
            | Self::Close { session_id: id } => Some(session_id(id)?),
        };
        Ok((op, id))
    }
}

type Counts = Arc<Mutex<HashMap<String, u8>>>;
struct Slot(Counts, String);
impl Drop for Slot {
    fn drop(&mut self) {
        let mut counts = self.0.lock().unwrap();
        if let Some(count) = counts.get_mut(&self.1) {
            *count -= 1;
            if *count == 0 {
                counts.remove(&self.1);
            }
        }
    }
}
struct Entry {
    _slot: Slot,
    active: Instant,
    session: Arc<Session>,
}
#[derive(Default)]
pub(crate) struct Registry {
    counts: Counts,
    sessions: Mutex<HashMap<Uuid, Entry>>,
}
impl Registry {
    fn reserve(&self, uid: &str) -> Result<Slot, Error> {
        let mut counts = self.counts.lock().unwrap();
        let count = counts.entry(uid.to_owned()).or_default();
        if *count >= 8 {
            return Err(Error::new(StatusCode::CONFLICT, LIMIT));
        }
        *count += 1;
        Ok(Slot(self.counts.clone(), uid.into()))
    }
    fn get(&self, id: Uuid, uid: &str, token: &str) -> Result<Arc<Session>, Error> {
        let mut sessions = self.sessions.lock().unwrap();
        let entry = sessions
            .get_mut(&id)
            .filter(|entry| entry.session.host.owns(uid, token))
            .ok_or_else(expired)?;
        entry.active = Instant::now();
        Ok(entry.session.clone())
    }
    fn remove(&self, id: Uuid) -> Option<Entry> {
        self.sessions.lock().unwrap().remove(&id)
    }
}

// One poll is shared across a browser refresh. The task outlives cancellation
// of the HTTP request so bytes already consumed by the PTY cannot be lost.
type Poll = broadcast::Sender<Result<(), StatusCode>>;
#[derive(Default)]
struct Output {
    replay: replay::Replay,
    exited: bool,
    reading: Option<Poll>,
}
// Only cloud workspaces use snapshots. Local shells act on the actual
// directory and must never seed or upload a mirror of the user's checkout.
enum Host {
    Cloud(Arc<cloud::Workspace>),
    Local(devices::Pty),
}
impl Host {
    async fn open(s: &AppState, uid: &str, project: &Document) -> Result<Self, Error> {
        if project.get_str("userId") != Ok(uid) {
            return Err(Error::forbidden());
        }
        match project
            .get_document("workspace")
            .and_then(|w| w.get_str("kind"))
        {
            Ok("connector") => Ok(Self::Local(devices::Pty::connect(s, uid, project).await?)),
            Ok("remote-vm") => Ok(Self::Cloud(Arc::new(
                cloud::Workspace::open(s, uid, project).await?,
            ))),
            _ => Err(Error::bad("该项目不支持终端")),
        }
    }

    fn owns(&self, uid: &str, token: &str) -> bool {
        match self {
            Self::Cloud(host) => host.owns(uid, token),
            Self::Local(host) => host.owns(uid, token),
        }
    }
    async fn rpc(&self, s: &AppState, frame: Value) -> Result<Value, Error> {
        match self {
            Self::Cloud(host) => host.rpc(s, frame).await,
            Self::Local(host) => host.rpc(frame).await,
        }
    }
    async fn revoked(&self, s: &AppState) {
        match self {
            Self::Cloud(_) => std::future::pending().await,
            Self::Local(host) => host.revoked(s).await,
        }
    }
}

struct Session {
    id: Uuid,
    host: Host,
    output: Mutex<Output>,
    syncing: Mutex<Option<broadcast::Sender<Arc<Value>>>>,
    done: tokio_util::sync::CancellationToken,
}

impl Session {
    async fn open(
        s: &AppState,
        uid: &str,
        project: Document,
        cols: u16,
        rows: u16,
    ) -> Result<Uuid, Error> {
        let registry = &s.cloud.terminals;
        let slot = registry.reserve(uid)?;
        let host = Host::open(s, uid, &project).await?;
        let response = host
            .rpc(s, json!({"op":"pty_open","cols":cols,"rows":rows}))
            .await?;
        let id = session_id(response["sessionId"].as_str().unwrap_or_default())
            .map_err(|_| unavailable())?;
        let session = Arc::new(Self {
            id,
            host,
            output: Mutex::default(),
            syncing: Mutex::default(),
            done: Default::default(),
        });
        // The public handle is never chosen by a remote device.
        let handle = Uuid::new_v4();
        {
            let mut sessions = registry.sessions.lock().unwrap();
            sessions.insert(
                handle,
                Entry {
                    _slot: slot,
                    active: Instant::now(),
                    session: session.clone(),
                },
            );
        }
        let state = s.clone();
        tokio::spawn(async move {
            let mut deadline = Instant::now() + IDLE;
            let lease = session.host.revoked(&state);
            tokio::pin!(lease);
            loop {
                let revoked = tokio::select! {
                    _=session.done.cancelled()=>return,
                    _=&mut lease=>true,
                    _=tokio::time::sleep_until(deadline)=>false,
                };
                {
                    let mut sessions = state.cloud.terminals.sessions.lock().unwrap();
                    let Some(entry) = sessions.get(&handle) else {
                        return;
                    };
                    deadline = entry.active + IDLE;
                    if !revoked && Instant::now() < deadline {
                        continue;
                    }
                    sessions.remove(&handle);
                }
                session.close(&state).await;
                return;
            }
        });
        Ok(handle)
    }

    async fn sync(self: &Arc<Self>, s: &AppState) -> Value {
        let Host::Cloud(host) = &self.host else {
            return json!({});
        };
        let mut receiver = {
            let mut slot = self.syncing.lock().unwrap();
            if let Some(pending) = slot.as_ref() {
                pending.subscribe()
            } else {
                let (tx, rx) = broadcast::channel(1);
                *slot = Some(tx);
                let session = self.clone();
                let state = s.clone();
                let host = host.clone();
                tokio::spawn(async move {
                    let changes = host.checkpoint(&state).await.unwrap_or_else(|_| warning());
                    if let Some(pending) = session.syncing.lock().unwrap().take() {
                        let _ = pending.send(Arc::new(changes));
                    }
                });
                rx
            }
        };
        receiver
            .recv()
            .await
            .map(Arc::unwrap_or_clone)
            .unwrap_or_else(|_| warning())
    }
    async fn close(self: &Arc<Self>, s: &AppState) -> Value {
        self.done.cancel();
        let pending = self
            .syncing
            .lock()
            .unwrap()
            .as_ref()
            .map(|tx| tx.subscribe());
        let _ = self
            .host
            .rpc(s, json!({"op":"pty_close","sessionId":self.id.to_string()}))
            .await;
        let previous = if let Some(mut pending) = pending {
            pending.recv().await.ok()
        } else {
            None
        };
        let latest = self.sync(s).await;
        if latest.get("files").is_none()
            && latest.get("warning").is_none()
            && let Some(changes) = previous
            && changes.get("files").is_some()
        {
            return Arc::unwrap_or_clone(changes);
        }
        latest
    }

    async fn poll(&self, s: &AppState) -> Result<(), Error> {
        let result = self
            .host
            .rpc(s, json!({"op":"pty_read","sessionId":self.id.to_string()}))
            .await?;
        let data = result["data"].as_str().ok_or_else(unavailable)?;
        let bytes = B64.decode(data).map_err(|_| unavailable())?;
        if bytes.len() > MAX_INPUT {
            return Err(unavailable());
        }
        let mut output = self.output.lock().unwrap();
        output.replay.append(&bytes);
        output.exited = result["exited"] == true;
        Ok(())
    }
    async fn read(self: &Arc<Self>, s: &AppState, cursor: Option<u64>) -> Result<Value, Error> {
        let (from, mut receiver) = {
            let mut output = self.output.lock().unwrap();
            let from = cursor.unwrap_or(output.replay.cursor);
            if from > output.replay.cursor {
                return Err(Error::bad("终端读取位置无效"));
            }
            if from < output.replay.cursor || output.exited {
                return Ok(output.reply(from, cursor.is_some()));
            }
            let receiver = if let Some(reading) = &output.reading {
                if cursor.is_none() {
                    return Err(Error::new(StatusCode::CONFLICT, "正在读取终端输出"));
                }
                reading.subscribe()
            } else {
                let (tx, rx) = broadcast::channel(1);
                output.reading = Some(tx);
                let session = self.clone();
                let state = s.clone();
                tokio::spawn(async move {
                    let result = session.poll(&state).await.map_err(|err| err.0);
                    if let Some(tx) = session.output.lock().unwrap().reading.take() {
                        let _ = tx.send(result);
                    }
                });
                rx
            };
            (from, receiver)
        };
        match receiver.recv().await {
            Ok(Ok(())) => Ok(self.output.lock().unwrap().reply(from, cursor.is_some())),
            Ok(Err(StatusCode::NOT_FOUND)) => Err(expired()),
            _ => Err(unavailable()),
        }
    }
    async fn resize(&self, s: &AppState, cols: u16, rows: u16) -> Result<(), Error> {
        self.host
            .rpc(
                s,
                json!({"op":"pty_resize","sessionId":self.id.to_string(),"cols":cols,"rows":rows}),
            )
            .await?;
        Ok(())
    }
}
impl Output {
    fn reply(&self, from: u64, cursor: bool) -> Value {
        let mut result = json!({"exited":self.exited,"data":self.replay.since(from)});
        if cursor {
            result["cursor"] = json!(self.replay.cursor);
        }
        result
    }
}
fn unavailable() -> Error {
    Error::new(StatusCode::SERVICE_UNAVAILABLE, "终端连接中断，请重新打开")
}
fn warning() -> Value {
    json!({"warning":"项目文件未能完整同步，请检查云电脑中的文件。"})
}

fn project_token(req: &Request) -> Result<String, Error> {
    let h = req.headers();
    if h.get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(str::trim)
        != Some("application/json")
        || h.get_all("sec-fetch-site")
            .iter()
            .any(|v| v == "cross-site" || v == "same-site")
    {
        return Err(Error::new(StatusCode::FORBIDDEN, "请求来源无效"));
    }
    let mut token = None;
    for value in h
        .get_all("x-project-token")
        .iter()
        .map(|v| v.to_str().unwrap_or("").to_owned())
        .chain(
            url::form_urlencoded::parse(req.uri().query().unwrap_or_default().as_bytes())
                .filter(|(k, _)| k == "token")
                .map(|(_, v)| v.into_owned()),
        )
    {
        if value.is_empty() || token.as_ref().is_some_and(|t| t != &value) {
            return Err(Error::bad("项目标识不一致"));
        }
        token = Some(value);
    }
    token.ok_or_else(|| Error::bad("缺少项目 token"))
}

pub(crate) async fn handle(State(s): State<AppState>, req: Request) -> Result<Response, Error> {
    let uid = id(&auth::user(&s, req.headers()).await?)?;
    let token = project_token(&req)?;
    let bytes = to_bytes(req.into_body(), 96 << 10)
        .await
        .map_err(|_| Error::new(StatusCode::PAYLOAD_TOO_LARGE, "请求过大"))?;
    let (op, id) = Action::parse(&bytes)?;
    let result = if let (Action::Open { cols, rows }, None) = (&op, id) {
        let project = projects::code::load(&s, &uid, &token, false).await?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (cols, rows) = (*cols, *rows);
        tokio::spawn(async move {
            let result = Session::open(&s, &uid, project, cols, rows).await;
            if let Err(Ok(id)) = tx.send(result)
                && let Some(entry) = s.cloud.terminals.remove(id)
            {
                entry.session.close(&s).await;
            }
        });
        let id = rx.await.map_err(|_| unavailable())??;
        json!({"sessionId":id.to_string()})
    } else {
        let id = id.ok_or_else(invalid)?;
        projects::access(&s, &uid, &token).await?;
        let registry = &s.cloud.terminals;
        let session = registry.get(id, &uid, &token)?;
        match op {
            Action::Open { .. } => return Err(invalid()),
            Action::Resume { cols, rows, .. } => {
                if !session.output.lock().unwrap().exited {
                    session.resize(&s, cols, rows).await?;
                }
                registry.get(id, &uid, &token)?;
                let mut reply = session.output.lock().unwrap().reply(0, true);
                reply["sessionId"] = json!(id.to_string());
                reply
            }
            Action::Write { data, .. } => {
                session
                    .host
                    .rpc(
                        &s,
                        json!({"op":"pty_write","sessionId":session.id.to_string(),"data":data}),
                    )
                    .await?;
                json!({})
            }
            Action::Resize { cols, rows, .. } => {
                session.resize(&s, cols, rows).await?;
                json!({})
            }
            Action::Read { cursor, .. } => session.read(&s, cursor).await?,
            Action::Sync { .. } => session.sync(&s).await,
            Action::Close { .. } => {
                let entry = registry.remove(id).ok_or_else(expired)?;
                tokio::spawn(async move { entry.session.close(&s).await })
                    .await
                    .map_err(Error::internal)?
            }
        }
    };
    let mut response = Json(result).into_response();
    response
        .headers_mut()
        .insert("cache-control", "private, no-store".parse().unwrap());
    Ok(response)
}
