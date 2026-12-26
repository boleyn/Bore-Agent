//! The plugin host receives a trusted run, never a browser request. It emits
//! SDK events on a dedicated socket. Rust owns HTTP, SSE and cancellation.
use super::{completion::Completion, runs::Run, *};
use axum::{
    body::Bytes,
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
};
use futures_util::stream;
use std::convert::Infallible;
use std::sync::LazyLock;
use tokio::sync::{Mutex, mpsc, oneshot};

// One idle socket accepts the next turn. Each turn then has its own flow
// control and cancellation boundary. A slow client can't block another turn.
enum Job {
    Ready(oneshot::Sender<()>),
    Start(oneshot::Sender<WebSocket>),
}

struct Dispatcher {
    queue: mpsc::Sender<Job>,
    pending: Mutex<mpsc::Receiver<Job>>,
}

static JOBS: LazyLock<Dispatcher> = LazyLock::new(|| {
    let (queue, pending) = mpsc::channel(64);
    Dispatcher {
        queue,
        pending: Mutex::new(pending),
    }
});

pub(crate) async fn connect(
    State(s): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, Error> {
    check_internal(&headers, &s)?;
    Ok(ws
        .max_message_size(144 << 20)
        .max_frame_size(144 << 20)
        .on_upgrade(standby))
}

async fn standby(mut socket: WebSocket) {
    let mut pending = JOBS.pending.lock().await;
    loop {
        let job = tokio::select! {
            biased;
            _ = socket.recv() => break,
            job = pending.recv() => job,
        };
        match job {
            Some(Job::Ready(reply)) => {
                let _ = reply.send(());
            }
            Some(Job::Start(reply)) => match reply.send(socket) {
                Ok(()) => break,
                Err(unclaimed) => socket = unclaimed,
            },
            None => break,
        }
    }
}

async fn request<T>(make: impl FnOnce(oneshot::Sender<T>) -> Job) -> Result<T, Error> {
    let (tx, rx) = oneshot::channel();
    JOBS.queue.try_send(make(tx)).map_err(|_| unavailable())?;
    tokio::time::timeout(Duration::from_secs(4), rx)
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())
}

pub(crate) async fn ready() -> Result<(), Error> {
    request(Job::Ready).await
}

async fn frame(socket: &mut WebSocket) -> Result<(String, Value), Error> {
    let Some(Ok(Message::Text(data))) = socket.recv().await else {
        return Err(unavailable());
    };
    let (name, data): (String, Value) = serde_json::from_str(&data).map_err(|_| unavailable())?;
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(unavailable());
    }
    Ok((name, data))
}

async fn start(job: Value) -> Result<WebSocket, Error> {
    let mut socket = request(Job::Start).await?;
    socket
        .send(Message::Text(job.to_string().into()))
        .await
        .map_err(|_| unavailable())?;
    let (event, data) = frame(&mut socket).await?;
    match event.as_str() {
        "start" => Ok(socket),
        "invalid" => Err(Error::bad(data.as_str().unwrap_or("请求无效"))),
        _ => Err(unavailable()),
    }
}

fn unavailable() -> Error {
    Error::new(StatusCode::BAD_GATEWAY, "智能体运行服务不可用")
}

type Output = mpsc::Sender<Bytes>;
async fn emit(
    tx: Option<&Output>,
    adapter: &mut Option<Completion>,
    name: &str,
    data: &Value,
) -> Result<(), Error> {
    let frames = match adapter {
        Some(c) => c.event(name, data),
        None => vec![Bytes::from(format!("event: {name}\ndata: {data}\n\n"))],
    };
    if let Some(tx) = tx {
        for frame in frames {
            tx.send(frame).await.map_err(|_| unavailable())?;
        }
    }
    Ok(())
}

async fn relay(
    mut upstream: WebSocket,
    tx: Option<&Output>,
    adapter: &mut Option<Completion>,
) -> Result<(), Error> {
    let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
    heartbeat.tick().await;
    loop {
        let (name, data) = tokio::select! {
            event=frame(&mut upstream)=>event?,
            _=heartbeat.tick(),if tx.is_some()=>{
                if let Some(tx)=tx{tx.send(Bytes::from_static(b": ping\n\n")).await.map_err(|_|unavailable())?;}
                continue;
            }
        };
        emit(tx, adapter, &name, &data).await?;
        if matches!(name.as_str(), "done" | "error") {
            return Ok(());
        }
    }
}

pub(super) async fn execute(
    run: Run,
    body: Value,
    hermes: bool,
    model_profile: Value,
) -> Result<Response, Error> {
    let streaming = body["stream"] != false;
    let mut adapter =
        hermes.then(|| Completion::new(body["model"].as_str().unwrap_or_default(), streaming));
    let scope = &run.scope;
    let job = json!({"userId":scope.user,"modelProfile":model_profile,"runId":run.id,
        "token":scope.token,"chatId":scope.chat,"hermes":hermes,"body":body});
    let upstream = tokio::select! {
        result=start(job)=>result?,
        _=run.cancel.cancelled()=>return Err(Error::new(StatusCode::CONFLICT,"会话已停止"))
    };
    if !streaming {
        tokio::select! {
            result=relay(upstream,None,&mut adapter)=>result?,
            _=run.cancel.cancelled()=>{}
        };
        return Ok(adapter.ok_or_else(unavailable)?.finish());
    }
    let (tx, rx) = mpsc::channel(8);
    tokio::spawn(async move {
        tokio::select! {
            _=run.cancel.cancelled()=>{},
            _=tx.closed()=>{},
            result=relay(upstream,Some(&tx),&mut adapter)=>{
                if result.is_err(){
                    let _=emit(Some(&tx),&mut adapter,"error",&json!({"message":"智能体连接中断"})).await;
                }
            }
        }
        drop(run);
    });
    let stream = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (Ok::<_, Infallible>(item), rx))
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache, no-transform")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(stream))
        .map_err(Error::internal)
}
