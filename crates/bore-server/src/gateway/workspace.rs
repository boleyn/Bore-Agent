//! Native workspaces own their execution lease. A foreground turn and its
//! child turns can share one host; only stdio frames must be serialized.
use super::Context;
use crate::{Error, cloud, devices, param};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::timeout;
use uuid::Uuid;
mod device;
mod files;

enum Host {
    Cloud(cloud::AgentHost),
    Desktop(devices::Desktop),
}

impl Host {
    async fn exchange(&self, mut request: Value) -> Result<Value, Error> {
        if !request.is_object() {
            return Err(Error::bad("invalid_agent_request"));
        }
        request["protocolVersion"] = json!(2);
        let limit = match request["frame"]["op"].as_str() {
            Some("exec" | "seed" | "dump") => 630,
            _ => 60,
        };
        let reply = timeout(Duration::from_secs(limit), async {
            match self {
                Self::Cloud(host) => host.exchange(request).await,
                Self::Desktop(host) => host.exchange(request).await,
            }
        })
        .await
        .map_err(|_| Error::bad("agent_request_timeout"))??;
        if !reply.is_object() || reply["ok"] == false {
            return Err(Error::bad("agent_request_failed"));
        }
        Ok(reply)
    }

    async fn rpc(&self, frame: Value) -> Result<Value, Error> {
        let mut packet = json!({"op":"rpc","runId":Uuid::new_v4().to_string()});
        packet["frame"] = frame;
        let response = self.exchange(packet).await?;
        if response["ok"] != true || response["protocolVersion"] != 1 {
            return Err(Error::bad("connector_rpc_version_mismatch"));
        }
        Ok(response)
    }

    async fn seed(&self, files: &Value, runtime: Vec<Value>) -> Result<(), Error> {
        let mut frame = json!({"op":"seed"});
        frame["runtime"] = Value::Array(runtime);
        frame["files"] = match self {
            Self::Cloud(_) if files.is_object() => files.clone(),
            Self::Cloud(_) => json!({}),
            Self::Desktop(_) => files::uploads(files)?,
        };
        let seed = self.rpc(frame).await?;
        if let Self::Cloud(host) = self
            && (seed["runtime"] != "hermes" || seed["projectRoot"] != host.root())
        {
            return Err(Error::bad(
                "云电脑未加载 Hermes Agent 或项目路径不匹配，请更新沙盒镜像。",
            ));
        }
        Ok(())
    }

    async fn close(&self) {
        match self {
            Self::Cloud(host) => host.close(),
            Self::Desktop(host) => host.close().await,
        }
    }
}

pub(super) struct Workspace {
    pub root: String,
    pub cloud: bool,
    host: Arc<Host>,
    // None means closed; closing and registering a new turn are atomic.
    runs: Mutex<Option<HashSet<String>>>,
    initial: files::Inputs,
    desktop_manifest: Option<HashMap<String, String>>,
    device: device::Access,
}

impl Workspace {
    pub async fn open(ctx: &Context, prepared: &Value, runtime: &Value) -> Result<Self, Error> {
        let target = &prepared["target"];
        let workspace = &target["workspace"];
        let connector = workspace["kind"] == "connector" && target["kind"] == "project";
        let device = device::Access::new(
            ctx,
            connector.then_some(workspace),
            &prepared["deviceAccess"],
        )?;
        let host = if connector {
            let request = device::grant(&ctx.token, workspace)?;
            Host::Desktop(devices::desktop_session(&ctx.s, &ctx.uid, request).await?)
        } else {
            Host::Cloud(
                cloud::AgentHost::open(
                    &ctx.s,
                    &ctx.uid,
                    &ctx.token,
                    workspace["directoryName"].as_str(),
                )
                .await?,
            )
        };
        let root = match &host {
            Host::Cloud(host) => host.root(),
            Host::Desktop(_) => "/".into(),
        };
        let files = &prepared["projectFiles"];
        let (initial, overlay) = files::Inputs::prepare(files, &runtime["files"])?;
        host.seed(files, overlay).await?;
        let desktop_manifest = if connector {
            files::manifest(&host).await?
        } else {
            None
        };
        Ok(Self {
            root,
            cloud: !connector,
            host: Arc::new(host),
            runs: Mutex::new(Some(HashSet::new())),
            initial,
            desktop_manifest,
            device,
        })
    }

    pub async fn exchange(&self, request: Value) -> Result<Value, Error> {
        let op = param(&request, "op")?;
        let id = param(&request, "runId")?.to_owned();
        Uuid::parse_str(&id).map_err(|_| Error::bad("invalid_run_id"))?;
        {
            let mut runs = self.runs.lock().unwrap();
            let running = runs.as_mut().ok_or_else(closed)?;
            match op {
                "start" if running.insert(id.clone()) => {}
                "next" if running.contains(&id) => {}
                "cancel" if running.contains(&id) => {}
                "cancel" => return Ok(json!({"type":"cancelled"})),
                _ => return Err(Error::bad("invalid_turn")),
            }
        }
        let reply = self.host.exchange(request).await?;
        if matches!(reply["type"].as_str(), Some("done" | "error" | "cancelled"))
            && let Some(runs) = self.runs.lock().unwrap().as_mut()
        {
            runs.remove(&id);
        }
        Ok(reply)
    }

    pub async fn rpc(&self, frame: Value) -> Result<Value, Error> {
        if self.runs.lock().unwrap().is_none() {
            return Err(closed());
        }
        self.host.rpc(frame).await
    }

    fn shutdown(&self) -> Option<tokio::task::JoinHandle<()>> {
        let runs = self.runs.lock().unwrap().take()?;
        let host = self.host.clone();
        // A request future can be dropped at any await. Keep the active
        // lease until cancellation has been sent, even if close is dropped.
        Some(
            tokio::runtime::Handle::try_current()
                .ok()?
                .spawn(async move {
                    if matches!(&*host, Host::Cloud(_)) {
                        let cancel = runs
                            .into_iter()
                            .map(|id| host.exchange(json!({"op":"cancel","runId":id})));
                        let _ = timeout(
                            Duration::from_secs(5),
                            futures_util::future::join_all(cancel),
                        )
                        .await;
                    }
                    host.close().await;
                }),
        )
    }

    pub async fn close(&self) {
        if let Some(shutdown) = self.shutdown() {
            let _ = shutdown.await;
        }
    }

    pub async fn device(&self, name: &str, input: &Value, id: &str) -> Result<Value, Error> {
        if self.runs.lock().unwrap().is_none() {
            return Err(closed());
        }
        match name {
            "DeviceBash" => self.device.bash(&self.host, input).await,
            "LocalBrowser" => self.device.browser(self, input, id).await,
            _ => Err(Error::forbidden()),
        }
    }
}

fn closed() -> Error {
    Error::bad("agent_session_closed")
}

impl Drop for Workspace {
    fn drop(&mut self) {
        drop(self.shutdown());
    }
}
