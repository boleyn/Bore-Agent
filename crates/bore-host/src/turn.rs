#[cfg(unix)]
pub(crate) mod hermes;
use crate::{tools::native, workspace::Workspace};
use bore_agent::{Host, ModelStream, ToolCall, async_trait};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, mpsc, oneshot};

type Reply = oneshot::Sender<Value>;
type Output = mpsc::Sender<(Value, Option<Reply>)>;
struct Bridge {
    ws: Workspace,
    allowed: HashSet<String>,
    tx: Output,
    direct: Option<(String, String)>,
}
async fn ask(tx: &Output, frame: Value) -> Result<Value, String> {
    let (reply, rx) = oneshot::channel();
    tx.send((frame, Some(reply)))
        .await
        .map_err(|_| "client disconnected")?;
    let answer = rx.await.map_err(|_| "client disconnected")?;
    if let Some(error) = answer["error"].as_str() {
        return Err(error.to_owned());
    }
    Ok(answer)
}
#[async_trait]
impl Host for Bridge {
    async fn emit(&self, event: &str, data: Value) -> Result<(), String> {
        self.tx
            .send((json!({"type":"event","event":event,"data":data}), None))
            .await
            .map_err(|_| "client disconnected".into())
    }
    async fn model(&self, body: Value) -> Result<ModelStream, String> {
        if let Some((url, key)) = &self.direct {
            return bore_agent::openai(url, key, body).await;
        }
        let tx = self.tx.clone();
        let (out, rx) = mpsc::channel(64);
        tokio::spawn(async move {
            let mut frame = json!({"type":"model","body":body});
            loop {
                let response = tokio::select! {
                  _=out.closed()=>return,
                  response=ask(&tx,frame)=>response,
                };
                let Ok(data) = response else {
                    let _ = out.send(Err(response.unwrap_err())).await;
                    return;
                };
                let Some(chunks) = data["chunks"].as_array() else {
                    let _ = out.send(Err("Invalid model stream".into())).await;
                    return;
                };
                for chunk in chunks {
                    if out.send(Ok(chunk.clone())).await.is_err() {
                        return;
                    }
                }
                if data["done"] == true {
                    return;
                }
                frame = json!({"type":"more"});
            }
        });
        Ok(rx)
    }
    async fn archive(&self, text: String) -> Result<String, String> {
        self.ws
            .archive(text.as_bytes(), "observation")
            .map_err(|e| e.to_string())
    }
    async fn tools(&self, calls: &[ToolCall<'_>]) -> Result<Vec<Value>, String> {
        let mut reply = ask(&self.tx, json!({"type":"parallel","calls":calls})).await?;
        match reply["results"].take() {
            Value::Array(results) => Ok(results),
            _ => Err("Invalid parallel tool results".into()),
        }
    }
    async fn tool(&self, name: &str, id: &str, input: Value, mode: &str) -> Result<Value, String> {
        let (tool, args) = if name == "call_dynamic_tool" {
            (
                input["tool_name"].as_str().unwrap_or(""),
                &input["arguments"],
            )
        } else {
            (name, &input)
        };
        if native(tool) {
            if !self.allowed.contains(tool) {
                return Ok(json!({"content":"Tool disabled on this host","isError":true}));
            }
            let result = self.ws.execute_tool(tool, args, mode).await.unwrap_or_else(
                |e| json!({"content":format!("{tool} failed: {e}"),"isError":true}),
            );
            if let Some(paths) = result.get("changedPaths") {
                self.emit("status", json!({"phase":"host_files","paths":paths}))
                    .await?;
            }
            return Ok(result);
        }
        ask(
            &self.tx,
            json!({"type":"tool","name":name,"id":id,"input":input,"mode":mode}),
        )
        .await
    }
}
pub struct Turn {
    rx: mpsc::Receiver<(Value, Option<Reply>)>,
    waiting: Option<Reply>,
    task: tokio::task::JoinHandle<()>,
    pub active: Instant,
}
impl Drop for Turn {
    fn drop(&mut self) {
        self.task.abort()
    }
}
pub type SharedTurn = Arc<Mutex<Turn>>;
impl Turn {
    pub fn abort_handle(&self) -> tokio::task::AbortHandle {
        self.task.abort_handle()
    }
    pub fn start(ws: Workspace, mut input: Value) -> SharedTurn {
        let (tx, rx) = mpsc::channel(128);
        let allowed = input["hostTools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t.as_str().map(str::to_owned))
            .collect();
        // Only a standalone connector or CLI may carry direct model credentials.
        let direct = if ws.home.is_some() {
            None
        } else {
            std::env::var("BORE_MODEL_BASE_URL")
                .ok()
                .filter(|v| !v.is_empty())
                .map(|url| (url, std::env::var("BORE_MODEL_KEY").unwrap_or_default()))
        };
        if direct.is_some()
            && let Ok(model) = std::env::var("BORE_MODEL_NAME")
        {
            input["model"] = json!(model);
        }
        let task = tokio::spawn(async move {
            let host = Bridge {
                ws,
                allowed,
                tx: tx.clone(),
                direct,
            };
            // A cloud workspace always runs the official engine. Its failure
            // is final: switching engines here could replay a tool invocation.
            let outcome = if host.ws.home.is_some() {
                #[cfg(unix)]
                {
                    hermes::run(input, &host).await
                }
                #[cfg(not(unix))]
                {
                    Err("cloud_unavailable".into())
                }
            } else {
                bore_agent::run(input, &host).await
            };
            let end = match outcome {
                Ok(result) => json!({"type":"done","result":result}),
                Err(error) => json!({"type":"error","error":error}),
            };
            let _ = tx.send((end, None)).await;
        });
        Arc::new(Mutex::new(Self {
            rx,
            task,
            waiting: None,
            active: Instant::now(),
        }))
    }
    pub async fn exchange(&mut self, reply: Option<Value>) -> Value {
        self.active = Instant::now();
        if let Some(sender) = self.waiting.take() {
            let Some(value) = reply else {
                return json!({"type":"error","error":"missing reply"});
            };
            if sender.send(value).is_err() {
                return json!({"type":"error","error":"closed turn"});
            }
        }
        let mut events = Vec::new();
        loop {
            let timeout = if events.is_empty() { 1000 } else { 8 };
            match tokio::time::timeout(Duration::from_millis(timeout), self.rx.recv()).await {
                Ok(Some((frame, None))) if frame["type"] == "event" => {
                    events.push(frame);
                    if events.len() >= 64 {
                        break;
                    }
                }
                Ok(Some((mut frame, reply))) => {
                    self.waiting = reply;
                    frame["events"] = Value::Array(events);
                    return frame;
                }
                Ok(None) => return json!({"type":"error","error":"agent stopped"}),
                Err(_) => break,
            }
        }
        json!({"type":"poll","events":events})
    }
}
