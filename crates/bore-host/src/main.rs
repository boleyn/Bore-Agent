mod cli;
mod client;
mod device;
mod project;
#[cfg(unix)]
mod pty;
mod tools;
mod turn;
#[cfg(unix)]
mod worker;
mod workspace;
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, Uri},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{io::AsyncWriteExt, sync::oneshot};
use turn::{SharedTurn, Turn};
use uuid::Uuid;
use workspace::{Workspace, string};

struct ActiveTurn {
    root: PathBuf,
    turn: SharedTurn,
    abort: tokio::task::AbortHandle,
}
impl Drop for ActiveTurn {
    fn drop(&mut self) {
        // A concurrent long poll may still hold a reference to the queue.
        self.abort.abort();
    }
}

struct Server {
    root: Workspace,
    owner: Option<String>,
    #[cfg(unix)]
    terminals: pty::Sessions,
    token: Option<String>,
    turns: Mutex<HashMap<Uuid, ActiveTurn>>,
    commands: Mutex<HashMap<String, oneshot::Sender<()>>>,
}
impl Server {
    fn new(root: Workspace, owner: Option<String>, token: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            root,
            owner,
            token,
            turns: Mutex::default(),
            commands: Mutex::default(),
            #[cfg(unix)]
            terminals: pty::Sessions::default(),
        })
    }
    fn workspace(&self, input: &Value) -> Result<Option<Workspace>> {
        let mut ws = self.root.clone();
        if let Some(owner) = &self.owner {
            ensure!(input["workspaceKey"] == *owner, "wrong_workspace");
            if let Some(p) = input.get("projectDirectory") {
                let name = p.as_str().context("invalid_project")?;
                if input["op"] == "rpc" && input["frame"]["op"] == "workspace_files" {
                    return project::existing(ws, name, &input["frame"]);
                }
                let seed = (input["op"] == "rpc" && input["frame"]["op"] == "seed")
                    .then_some(&input["frame"]);
                ws = project::open(ws, name, seed)?;
            }
        } else {
            ensure!(input.get("projectDirectory").is_none(), "invalid_project");
        }
        Ok(Some(ws))
    }
    async fn rpc(&self, ws: Workspace, v: &Value) -> Result<Value> {
        let mut response = match string(v, "op")? {
            "workspace_files" => {
                ensure!(
                    self.owner.is_some() && self.root.root != ws.root,
                    "cloud_project_required"
                );
                let request = v["filesRequest"].clone();
                match tokio::task::spawn_blocking(move || device::browse(&ws.root, &request))
                    .await?
                {
                    Ok(data) => json!({"filesResult":data}),
                    Err(code) => json!({"filesError":code}),
                }
            }
            #[cfg(unix)]
            op @ ("pty_open" | "pty_read" | "pty_write" | "pty_resize" | "pty_close") => {
                ensure!(
                    self.owner.is_some() && self.root.root != ws.root,
                    "cloud_project_required"
                );
                ensure!(self.root.allow_exec && ws.allow_exec, "exec_disabled");
                self.terminals.rpc(&ws, op, v).await?
            }
            "exec" => {
                let id = v["requestId"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                let (tx, rx) = oneshot::channel();
                {
                    let mut commands = self.commands.lock().unwrap();
                    ensure!(
                        !commands.contains_key(&id) && commands.len() < 32,
                        "command_busy"
                    );
                    commands.insert(id.clone(), tx);
                }
                struct Cleanup<'a>(&'a Server, String);
                impl Drop for Cleanup<'_> {
                    fn drop(&mut self) {
                        self.0.commands.lock().unwrap().remove(&self.1);
                    }
                }
                let _guard = Cleanup(self, id);
                tokio::select! {result=ws.exec(v)=>result?,_=rx=>json!({"code":130,"stdout":"","stderr":"cancelled"})}
            }
            "cancel" => {
                if let Some(tx) = self
                    .commands
                    .lock()
                    .unwrap()
                    .remove(string(v, "requestId")?)
                {
                    let _ = tx.send(());
                }
                json!({})
            }
            _ => {
                let v = v.clone();
                tokio::task::spawn_blocking(move || ws.fs_rpc(&v)).await??
            }
        };
        response["protocolVersion"] = json!(1);
        response["ok"] = json!(true);
        Ok(response)
    }
    async fn process(&self, path: &str, input: Value) -> Result<Value> {
        if path == "/rpc" {
            ensure!(input["protocolVersion"] == 1, "protocol_version_mismatch");
            let ws = self.workspace(&input)?.context("invalid_project")?;
            return self.rpc(ws, &input).await;
        }
        ensure!(input["protocolVersion"] == 2, "protocol_version_mismatch");
        if path == "/exec" {
            ensure!(self.owner.is_some(), "cloud_only");
            let ws = self.workspace(&input)?.context("invalid_project")?;
            ws.seed(&input["snapshot"]["files"], true)?;
            let mut req = input;
            req["cwd"] = req["cwdRelative"].take();
            let mut result = ws.exec(&req).await?;
            result["protocolVersion"] = json!(2);
            result["snapshot"] = ws.snapshot(false)?;
            return Ok(result);
        }
        let id = Uuid::parse_str(string(&input, "runId")?)?;
        let op = string(&input, "op")?;
        let Some(ws) = self.workspace(&input)? else {
            return Ok(json!({"ok":true,"protocolVersion":1,"uninitialized":true}));
        };
        if op == "rpc" {
            return self.rpc(ws, &input["frame"]).await;
        }
        ensure!(ws.allow_exec, "exec_disabled");
        let turn = {
            let mut map = self.turns.lock().unwrap();
            if let Some(active) = map.get(&id) {
                ensure!(active.root == ws.root, "wrong_project");
            }
            match op {
                "start" => {
                    ensure!(!map.contains_key(&id) && map.len() < 32, "turn_busy");
                    ensure!(input["frame"].is_object(), "invalid_turn");
                    let root = ws.root.clone();
                    let turn = Turn::start(ws, input["frame"].clone());
                    let abort = turn.try_lock().expect("new turn").abort_handle();
                    map.insert(
                        id,
                        ActiveTurn {
                            root,
                            turn: turn.clone(),
                            abort,
                        },
                    );
                    turn
                }
                "next" => map.get(&id).context("turn_not_found")?.turn.clone(),
                "cancel" => {
                    map.remove(&id);
                    return Ok(json!({"type":"cancelled"}));
                }
                _ => bail!("invalid_operation"),
            }
        };
        let mut guard = turn.try_lock().context("turn_busy")?;
        let result = guard
            .exchange(if op == "start" {
                None
            } else {
                input.get("frame").cloned()
            })
            .await;
        if matches!(result["type"].as_str(), Some("error" | "done")) {
            let mut turns = self.turns.lock().unwrap();
            if turns
                .get(&id)
                .is_some_and(|item| Arc::ptr_eq(&item.turn, &turn))
            {
                turns.remove(&id);
            }
        }
        Ok(result)
    }
}
async fn request(
    State(server): State<Arc<Server>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    if let Some(token) = &server.token {
        let actual = headers
            .get("x-aistudio-connector-token")
            .map(|h| h.as_bytes())
            .unwrap_or_default();
        if !bool::from(actual.ct_eq(token.as_bytes())) {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({"ok":false,"error":"unauthorized"})),
            );
        }
    }
    let result = async {
        server
            .process(uri.path(), serde_json::from_slice(&body)?)
            .await
    }
    .await;
    match result {
        Ok(data) => (StatusCode::OK, Json(data)),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok":false,"error":e.to_string()})),
        ),
    }
}
fn app(server: Arc<Server>) -> Router {
    let worker = server.owner.is_some();
    let router = Router::new()
        .route(
            "/health",
            get(|| async { Json(json!({"ok":true,"protocolVersion":2,"agent":true})) }),
        )
        .route("/agent", post(request))
        .route(if worker { "/exec" } else { "/rpc" }, post(request))
        .layer(DefaultBodyLimit::max(if worker {
            144 << 20
        } else {
            32 << 20
        }))
        .with_state(server.clone());
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            #[cfg(unix)]
            server.terminals.expire();
            server.turns.lock().unwrap().retain(|_, active| {
                active
                    .turn
                    .try_lock()
                    .map_or(true, |v| v.active.elapsed() < Duration::from_secs(1200))
            });
        }
    });
    router
}
#[cfg(unix)]
async fn worker() -> Result<()> {
    use std::{fs, os::unix::fs::DirBuilderExt};

    let owner = env::var("BORE_WORKSPACE_KEY")?;
    ensure!(
        owner.len() == 29
            && owner.starts_with("user-")
            && owner[5..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "invalid_owner"
    );
    // This worker is the sole user of its volume and has not registered yet.
    // Move the old directory within the same filesystem, preserving dotfiles,
    // modes and ownership. Never replace a second home or follow symlinks.
    let home = PathBuf::from("/home/user");
    let legacy = PathBuf::from("/home").join(&owner);
    let directory = |path: &std::path::Path| -> Result<bool> {
        match path.symlink_metadata() {
            Ok(meta) => {
                ensure!(meta.is_dir(), "bad_home");
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    };
    match (directory(&legacy)?, directory(&home)?) {
        (true, true) => bail!("home_conflict"),
        (true, false) => fs::rename(legacy, &home)?,
        (false, false) => fs::DirBuilder::new().mode(0o700).create(&home)?,
        (false, true) => {}
    }
    turn::hermes::check_install(&home)?;
    let server = Server::new(
        Workspace::new(home.clone(), Some(home), true)?,
        Some(owner.clone()),
        None,
    );
    worker::run(
        std::path::Path::new("/run/worker/manager.sock"),
        &owner,
        app(server),
    )
    .await
}
async fn stdio(server: Arc<Server>) -> Result<()> {
    #[cfg(unix)]
    {
        let mut stop = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            _ = stop.recv() => Ok(()),
            result = serve_lines(server) => result,
        }
    }
    #[cfg(not(unix))]
    serve_lines(server).await
}
async fn serve_lines(server: Arc<Server>) -> Result<()> {
    // Tokio stdin can leave the runtime waiting for a blocking read on SIGTERM.
    // The detached reader owns no children or run state.
    let (tx, mut lines) = tokio::sync::mpsc::channel(1);
    std::thread::spawn(move || {
        use std::io::{BufRead, Read};
        let mut input = std::io::stdin().lock();
        loop {
            let mut line = String::new();
            match input.by_ref().take((32 << 20) + 2).read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line.len() > (32 << 20) + 1 => break,
                Ok(_) => {
                    if tx.blocking_send(line).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let mut stdout = tokio::io::stdout();
    while let Some(line) = lines.recv().await {
        let result = async {
            ensure!(
                line.trim_end_matches('\n').len() <= 32 << 20,
                "frame_too_large"
            );
            server.process("/agent", serde_json::from_str(&line)?).await
        }
        .await
        .unwrap_or_else(|e| json!({"ok":false,"error":e.to_string()}));
        let mut out = serde_json::to_vec(&result)?;
        out.push(b'\n');
        stdout.write_all(&out).await?;
        stdout.flush().await?;
    }
    Ok(())
}
#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or_else(|| {
        if env::var_os("AISTUDIO_CONNECTOR_TOKEN").is_some() {
            "connector"
        } else if env::var_os("BORE_MODEL_BASE_URL").is_some() {
            "run"
        } else {
            "help"
        }
    });
    let rest = args.get(1..).unwrap_or_default();
    match command {
        "help" | "--help" | "-h" => {
            println!("{}", cli::HELP);
            Ok(())
        }
        "version" | "--version" | "-V" => {
            println!("bore {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "skills" if rest.is_empty() => cli::skills(),
        "status" if rest.is_empty() => client::status().await,
        "logout" if rest.is_empty() || rest == ["--local"] => {
            client::logout(!rest.is_empty()).await
        }
        "connect" if rest.len() == 1 => device::connect(PathBuf::from(&rest[0])).await,
        "disconnect" if rest.is_empty() => device::forget(),
        "login" | "run" | "cloud" => {
            let operation = async {
                if command == "login" {
                    ensure!(rest.len() == 1, "用法：bore login <服务器地址>");
                    client::login(&rest[0]).await
                } else {
                    cli::chat(command == "cloud", rest).await
                }
            };
            tokio::select! {
                _=tokio::signal::ctrl_c()=>bail!("已取消"),
                result=operation=>result,
            }
        }
        #[cfg(unix)]
        "worker" => worker().await,
        "stdio" => {
            stdio(Server::new(
                Workspace::new(env::current_dir()?, None, true)?,
                None,
                None,
            ))
            .await
        }
        "connector" => {
            let token =
                env::var("AISTUDIO_CONNECTOR_TOKEN").context("Set AISTUDIO_CONNECTOR_TOKEN")?;
            ensure!(!token.trim().is_empty(), "empty_token");
            let root = env::var_os("AISTUDIO_CONNECTOR_ROOT")
                .map(PathBuf::from)
                .unwrap_or(env::current_dir()?);
            let allow_exec = !matches!(
                env::var("AISTUDIO_CONNECTOR_ALLOW_EXEC").as_deref(),
                Ok("0" | "false")
            );
            let ws = Workspace::new(root, None, allow_exec)?;
            let host = env::var("AISTUDIO_CONNECTOR_HOST").unwrap_or_else(|_| "127.0.0.1".into());
            let port = env::var("AISTUDIO_CONNECTOR_PORT")
                .unwrap_or_else(|_| "8787".into())
                .parse::<u16>()?;
            let listener = tokio::net::TcpListener::bind((host, port)).await?;
            eprintln!(
                "Bore connector {} root={} exec={allow_exec}",
                listener.local_addr()?,
                ws.root.display()
            );
            axum::serve(listener, app(Server::new(ws, None, Some(token)))).await?;
            Ok(())
        }
        _ => bail!("无效的命令或参数。请使用 bore --help 查看用法。"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    fn fixture(root: &std::path::Path, allow: bool) -> Arc<Server> {
        Server::new(
            Workspace::new(root.into(), None, allow).unwrap(),
            None,
            None,
        )
    }
    #[tokio::test]
    async fn disabled_exec_refuses_turn_and_shell() {
        let root = tempdir().unwrap();
        let s = fixture(root.path(), false);
        for (op, frame) in [
            ("start", json!({"messages":[]})),
            ("rpc", json!({"op":"exec","command":"echo bad"})),
        ] {
            let err=s.process("/agent",json!({"protocolVersion":2,"op":op,"runId":Uuid::new_v4().to_string(),"frame":frame})).await.unwrap_err();
            assert_eq!(err.to_string(), "exec_disabled");
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn stop_interrupts_shell_during_an_open_poll() {
        let dir = tempdir().unwrap();
        let s = fixture(dir.path(), true);
        let run_id = Uuid::new_v4().to_string();
        let packet = |op: &str, frame: Value| json!({"protocolVersion":2,"runId":run_id,"op":op,"frame":frame});
        let start = packet(
            "start",
            json!({
                "model":"test","messages":[{"role":"user","content":"test"}],
                "tools":[{"type":"function","function":{"name":"Bash"}}],"hostTools":["Bash"]
            }),
        );
        let initial = s.process("/agent", start).await.unwrap();
        assert_eq!(initial["type"], "model");
        let delta = json!({"tool_calls":[{"index":0,"type":"function","id":"a","function":{
            "name":"Bash","arguments":json!({"command":"touch started; sleep .5; touch late"}).to_string()
        }}]});
        let next = packet(
            "next",
            json!({"chunks":[{"choices":[{"delta":delta,"finish_reason":"tool_calls"}]}],"done":true}),
        );
        let copy = s.clone();
        let copy_id = run_id.clone();
        let handle = tokio::spawn(async move {
            let mut reply = copy.process("/agent", next).await?;
            while reply["type"] == "poll" {
                reply = copy
                    .process(
                        "/agent",
                        json!({"op":"next","protocolVersion":2,"runId":copy_id}),
                    )
                    .await?;
            }
            anyhow::Ok(reply)
        });
        for _ in 0..100 {
            if dir.path().join("started").exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(dir.path().join("started").exists());
        tokio::time::sleep(Duration::from_millis(50)).await;
        s.process("/agent", packet("cancel", Value::Null))
            .await
            .unwrap();
        let _ = handle.await.unwrap();
        tokio::time::sleep(Duration::from_millis(550)).await;
        assert!(!dir.path().join("late").exists());
        assert!(s.turns.lock().unwrap().is_empty());
    }
}
