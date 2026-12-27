//! A turn is a future scoped to the HTTP request, not a detached model job.
//! Each client has its own bounded SSE queue; dropping it cancels the turn.
use super::{completion::Completion, runs::Run, *};
use axum::body::Bytes;
use futures_util::stream;
use std::convert::Infallible;
use tokio::sync::{Mutex, mpsc};

struct Output {
    queue: Option<mpsc::Sender<Bytes>>,
    adapter: Mutex<Option<Completion>>,
}

#[derive(Clone)]
pub(super) struct Context {
    pub s: AppState,
    pub uid: String,
    pub token: String,
    pub chat: String,
    pub run_id: String,
    pub profile: Value,
    pub hermes: bool,
    pub task_usage: Option<Arc<inference::TaskUsage>>,
    events: Option<Arc<Output>>,
}

impl Context {
    pub fn detached(&self) -> Self {
        Self {
            events: None,
            ..self.clone()
        }
    }
    pub async fn emit(&self, event: &str, data: Value) -> Result<(), Error> {
        let Some(out) = &self.events else {
            return Ok(());
        };
        let mut adapter = out.adapter.lock().await;
        let frames = match adapter.as_mut() {
            Some(c) => c.event(event, &data),
            None => vec![Bytes::from(format!("event: {event}\ndata: {data}\n\n"))],
        };
        if let Some(tx) = &out.queue {
            for frame in frames {
                tx.send(frame).await.map_err(|_| stopped())?;
            }
        }
        Ok(())
    }

    async fn execute(&self, prepared: Value) {
        let outcome = match session::run(self, &prepared).await {
            Ok(result) => chat::finish(self, &prepared, &result).await,
            Err(e) => Err(e),
        };
        let _ = match outcome {
            Ok(()) => self.emit("done", json!({"reason":"completed"})).await,
            Err(e) => self.emit("error", json!({"message":e.1})).await,
        };
    }
}

fn stopped() -> Error {
    Error::new(StatusCode::CONFLICT, "会话已停止")
}

pub(super) async fn execute(
    s: AppState,
    run: Run,
    body: Value,
    protocol: Protocol,
    profile: Value,
) -> Result<Response, Error> {
    let hermes = protocol != Protocol::Web;
    let streaming = body["stream"] != false;
    let (tx, rx) = mpsc::channel(8);
    let out = Arc::new(Output {
        queue: streaming.then(|| tx.clone()),
        adapter: Mutex::new(
            hermes.then(|| Completion::new(body["model"].as_str().unwrap_or_default(), streaming)),
        ),
    });
    let ctx = Context {
        s,
        uid: run.scope.user.clone(),
        token: run.scope.token.clone(),
        chat: run.scope.chat.clone(),
        run_id: run.id.to_string(),
        profile,
        hermes,
        task_usage: None,
        events: Some(out.clone()),
    };
    let prepared = tokio::select! {
        result=chat::prepare(&ctx,&body)=>result?,
        _=run.cancel.cancelled()=>return Err(stopped())
    };
    // The workspace may have changed since the CLI credential was checked.
    // Verify the actual target that will be passed to Workspace::open.
    if protocol == Protocol::Cli
        && (prepared["target"]["kind"] != "project"
            || prepared["target"]["workspace"]["kind"] != "remote-vm")
    {
        return Err(Error::forbidden());
    }
    drop(body);
    if !streaming {
        tokio::select! {
            _=ctx.execute(prepared)=>{},
            _=run.cancel.cancelled()=>return Err(stopped())
        };
        return Ok(out
            .adapter
            .lock()
            .await
            .take()
            .ok_or_else(stopped)?
            .finish());
    }
    tokio::spawn(async move {
        let task = ctx.execute(prepared);
        tokio::pin!(task);
        let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
        heartbeat.tick().await;
        loop {
            tokio::select! {
                biased;
                _=run.cancel.cancelled()=>break,
                _=tx.closed()=>break,
                _=&mut task=>break,
                _=heartbeat.tick()=>{ let _=tx.try_send(Bytes::from_static(b": ping\n\n")); }
            }
        }
        drop(run);
    });
    let stream = stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|frame| (Ok::<_, Infallible>(frame), rx))
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache, no-transform")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(stream))
        .map_err(Error::internal)
}
