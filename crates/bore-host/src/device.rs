//! Foreground device connector. Authentication is outbound and independent
//! of the cloud chat login. No HTTP listener, tray or browser capability.
mod agent;
mod auth;
mod files;
pub(crate) use files::browse;
mod scope;
#[cfg(unix)]
mod terminals;

use crate::{client, workspace::string};
use agent::Agent;
use anyhow::{Context, Result, anyhow, bail, ensure};
use auth::{Binding, Ticket};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use futures_util::{SinkExt, StreamExt};
use scope::Scope;
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    io::IsTerminal,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    net::TcpStream,
    time::{Instant, sleep, sleep_until, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};
use tokio_util::sync::CancellationToken;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
const FRAME_LIMIT: usize = (1 << 20) + 4096;

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
fn identifier<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    let value = string(v, key)?;
    ensure!(valid_id(value), "invalid_identifier");
    Ok(value)
}

pub fn forget() -> Result<()> {
    client::remove("device")?;
    client::remove("grants")?;
    eprintln!("已清除本机配对与目录授权。要移除平台记录，请在网页「我的设备」中撤销该设备。");
    Ok(())
}

async fn interrupted(device: &Path) {
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        if let (Ok(mut term), Ok(mut hangup)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::hangup()),
        ) {
            tokio::select! { _=term.recv()=>{}, _=hangup.recv()=>{} }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _=tokio::signal::ctrl_c()=>{},
        _=terminate=>{},
        _=async {
            while device.is_file(){sleep(Duration::from_secs(1)).await;}
        }=>{},
    }
}

pub async fn connect(root: PathBuf) -> Result<()> {
    ensure!(
        std::io::stdin().is_terminal(),
        "请从本机交互式终端运行 bore connect 并确认目录权限"
    );
    let root = root.canonicalize().context("找不到指定目录")?;
    ensure!(
        root.is_dir() && root.to_str().is_some_and(|s| s.len() <= 4096),
        "请选择有效的本机目录"
    );
    let home = client::home()?.canonicalize()?;
    ensure!(
        !home.starts_with(&root) && !root.starts_with(&home),
        "工作目录不能与 Bore 的凭据目录重叠"
    );
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("device.lock"))?;
    lock.try_lock().context("已有本机连接正在运行，请先断开")?;
    let http = client::http()?;
    let binding = Binding::pair(&http, &root).await?;
    let stop = CancellationToken::new();
    let device = home.join("device");
    let run = run(&http, &binding, &root, &stop);
    tokio::pin!(run);
    tokio::select! {
        result=&mut run=>result?,
        _=interrupted(&device)=>{
            stop.cancel();
            run.await?;
        }
    }
    eprintln!("设备连接已结束。");
    Ok(())
}

async fn open(http: &reqwest::Client, binding: &Binding) -> Result<(Socket, Ticket, Value)> {
    let address = binding.discover(http).await?;
    let ticket = binding.ticket(http).await?;
    let mut upgrade = address.into_client_request()?;
    let h = upgrade.headers_mut();
    let mut credential = format!("Bearer {}", ticket.token).parse::<axum::http::HeaderValue>()?;
    credential.set_sensitive(true);
    h.insert("Authorization", credential);
    h.insert("X-Bore-Files", "read-v1".parse()?);
    h.insert("X-Bore-Agent", "stdio-v1".parse()?);
    h.insert("X-Bore-Directory", "scoped-v1".parse()?);
    #[cfg(unix)]
    h.insert("X-Bore-Pty", "pty-v1".parse()?);
    h.insert("X-FastGPT-Clock", "server-time-v1".parse()?);
    let config = WebSocketConfig::default()
        .max_message_size(Some(FRAME_LIMIT))
        .max_frame_size(Some(FRAME_LIMIT));
    let (mut ws, _) = timeout(
        Duration::from_secs(12),
        connect_async_with_config(upgrade, Some(config), true),
    )
    .await?
    .map_err(|_| std::io::Error::other("设备网关连接失败"))?;
    let Some(Ok(Message::Text(text))) = timeout(Duration::from_secs(10), ws.next()).await? else {
        bail!("设备网关未确认连接")
    };
    let welcome: Value = serde_json::from_str(&text)?;
    ensure!(
        welcome["type"] == "welcome"
            && welcome["version"] == 1
            && welcome["authExpiresAt"] == ticket.expires
            && welcome["owner"]["deviceId"] == binding.device
            && welcome["owner"]["memberId"] == ticket.owner
            && welcome["owner"]["teamId"] == ticket.owner,
        "平台返回了错误的设备身份"
    );
    identifier(&welcome, "epoch")?;
    Ok((ws, ticket, welcome))
}

async fn run(
    http: &reqwest::Client,
    binding: &Binding,
    root: &Path,
    stop: &CancellationToken,
) -> Result<()> {
    let mut delay = 1;
    let mut connected = false;
    loop {
        let result = tokio::select! {
            _=stop.cancelled()=>return Ok(()),
            result=open(http,binding)=>result,
        };
        match result {
            Ok((mut socket, ticket, welcome)) => {
                connected = true;
                let started = Instant::now();
                let scope = Scope::load(root, &binding.device, &ticket.owner)?;
                let mut session = Session {
                    scope,
                    host: None,
                    files: Default::default(),
                    #[cfg(unix)]
                    terminals: Default::default(),
                };
                eprintln!("设备已连接，按 Ctrl+C 停止本次共享。");
                let outcome = tokio::select! {
                    _=stop.cancelled()=>Ok(false),
                    result=session.serve(&mut socket,http,binding,&ticket,&welcome)=>result,
                };
                #[cfg(unix)]
                drop(std::mem::take(&mut session.terminals));
                session.close().await;
                let _ = timeout(Duration::from_secs(1), socket.close(None)).await;
                if matches!(outcome, Ok(false)) {
                    return Ok(());
                }
                if started.elapsed() >= Duration::from_secs(30) {
                    delay = 1;
                }
            }
            Err(error)
                if !connected
                    || !error.is::<reqwest::Error>()
                        && !error.is::<std::io::Error>()
                        && !error.is::<tokio::time::error::Elapsed>() =>
            {
                return Err(error);
            }
            Err(_) => {}
        }
        eprintln!("设备连接已断开，{delay} 秒后重试。");
        tokio::select! {
            _=stop.cancelled()=>return Ok(()),
            _=sleep(Duration::from_secs(delay))=>{}
        }
        delay = (delay * 2).min(30);
    }
}

struct Session<'a> {
    scope: Scope<'a>,
    host: Option<Agent>,
    files: files::Requests,
    #[cfg(unix)]
    terminals: terminals::Terminals,
}

fn response(frame: &Value, kind: &str, result: Result<Value, &str>) -> Value {
    let mut out = json!({"version":1,"epoch":frame["epoch"],"requestId":frame["requestId"]});
    for field in ["grantId", "operationId"] {
        if let Some(v) = frame.get(field) {
            out[field] = v.clone();
        }
    }
    match result {
        Err(code) => {
            out["type"] = json!(format!("{kind}_error"));
            out["error"] = json!(code);
        }
        Ok(value) => {
            out["type"] = json!(format!("{kind}_result"));
            out[match kind {
                "agent" => "agentResult",
                "pty" => "ptyResult",
                "files" => "filesResult",
                "grant" => "grant",
                _ => "record",
            }] = value;
        }
    }
    out
}

async fn send(ws: &mut Socket, data: Value) -> Result<()> {
    let payload = serde_json::to_string(&data)?;
    ensure!(payload.len() <= FRAME_LIMIT, "frame_too_large");
    timeout(
        Duration::from_secs(5),
        ws.send(Message::Text(payload.into())),
    )
    .await??;
    Ok(())
}

async fn renew(when: Instant, http: &reqwest::Client, binding: &Binding) -> Result<Ticket> {
    sleep_until(when).await;
    binding.ticket(http).await
}

impl Session<'_> {
    async fn close(&mut self) {
        if let Some(mut host) = self.host.take() {
            host.stop().await
        }
    }
    fn deadline(&self) -> Instant {
        self.host
            .as_ref()
            .map(|host| self.scope.deadline(&host.grant))
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(60))
    }
    async fn agent(&mut self, v: &Value) -> Result<Option<Value>> {
        let q = &v["agentRequest"];
        ensure!(
            identifier(v, "operationId")? == identifier(q, "operationId")?,
            "invalid_operation"
        );
        if q["op"] == "open" {
            ensure!(self.host.is_none(), "device_busy");
            self.host = Some(Agent::open(&self.scope, q)?);
        } else if q["op"] == "close" {
            ensure!(
                self.host.as_ref().is_some_and(|a| a.matches(q)),
                "agent_session_closed"
            );
            self.close().await;
        } else {
            return self
                .host
                .as_mut()
                .context("agent_session_closed")?
                .frame(&self.scope, v);
        }
        Ok(Some(json!({})))
    }
    async fn dispatch(&mut self, v: &Value) -> Result<Option<Value>> {
        Ok(Some(match string(v, "type")? {
            "grant_request" | "grant_renew" | "grant_revoke" => {
                let result = self.scope.control(v);
                if v["type"] == "grant_revoke" || result.is_err() {
                    #[cfg(unix)]
                    self.terminals.revoke(&v["grantId"]);
                    if self.host.as_ref().is_some_and(|a| v["grantId"] == a.grant) {
                        self.close().await;
                    }
                }
                response(v, "grant", result.map_err(|_| "grant_scope_mismatch"))
            }
            #[cfg(unix)]
            "pty" => return Ok(self.terminals.dispatch(&self.scope, v)),
            "files" => return Ok(self.files.dispatch(&self.scope, v)),
            "agent" => match self.agent(v).await {
                Ok(Some(value)) => response(v, "agent", Ok(value)),
                Ok(None) => return Ok(None),
                Err(_) => response(v, "agent", Err("agent_frame_invalid")),
            },
            "exec_start" => response(
                v,
                "exec",
                self.scope.listing(v).map_err(|_| "invalid_directory"),
            ),
            "exec_cancel" => return Ok(None),
            _ => bail!("unsupported_frame"),
        }))
    }

    async fn serve(
        &mut self,
        ws: &mut Socket,
        http: &reqwest::Client,
        binding: &Binding,
        ticket: &Ticket,
        welcome: &Value,
    ) -> Result<bool> {
        let epoch = &welcome["epoch"];
        let mut expires = ticket.deadline;
        let halfway =
            |end: Instant| Instant::now() + end.saturating_duration_since(Instant::now()) / 2;
        let mut refresh = Box::pin(renew(halfway(expires), http, binding));
        let mut outstanding = None;
        let mut idle = Instant::now() + Duration::from_secs(40);
        loop {
            tokio::select! {
                biased;
                _=sleep_until(expires.min(idle))=>return Ok(true),
                _=sleep_until(self.deadline()),if self.host.is_some()=>self.close().await,
                fresh=&mut refresh, if outstanding.is_none()=>{
                    let fresh=fresh?;
                    ensure!(fresh.owner==ticket.owner && fresh.deadline>expires,"invalid_auth_refresh");
                    let id=uuid::Uuid::new_v4().to_string();
                    send(ws,json!({"version":1,"type":"auth_refresh","epoch":epoch,
                        "requestId":id,"authTicket":fresh.token})).await?;
                    outstanding=Some((id,fresh));
                }
                reply=async {
                    #[cfg(unix)]
                    { self.terminals.next(&self.scope).await }
                    #[cfg(not(unix))]
                    { std::future::pending::<Value>().await }
                }=>send(ws,reply).await?,
                reply=self.files.next(&self.scope)=>send(ws,reply?).await?,
                reply=Agent::result(&mut self.host)=>{
                    let (request,output)=reply?;
                    send(ws,response(&request,"agent",Ok(output))).await?;
                }
                incoming=ws.next()=>{
                    idle=Instant::now()+Duration::from_secs(40);
                    let text=match incoming{
                        Some(Ok(Message::Text(text)))=>text,
                        Some(Ok(Message::Ping(_)))=>{timeout(Duration::from_secs(5),ws.flush()).await??;continue;}
                        Some(Ok(Message::Pong(_)))=>continue,
                        Some(Ok(Message::Close(Some(reason)))) if reason.code==tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Policy=>return Ok(false),
                        _=>return Ok(true),
                    };
                    let v:Value=serde_json::from_str(&text)?;
                    ensure!(v["version"]==1 && v["epoch"]==*epoch,"invalid_epoch");
                    let id=identifier(&v,"requestId")?;
                    if v["type"]=="auth_refreshed" {
                        let (request,t)=outstanding.take().context("invalid_refresh")?;
                        ensure!(request==id && v["authExpiresAt"]==t.expires,"invalid_refresh");
                        expires=t.deadline;
                        refresh=Box::pin(renew(halfway(expires),http,binding));
                    }else if let Some(reply)=self.dispatch(&v).await?{
                        send(ws,reply).await?;
                    }
                }
            }
        }
    }
}
