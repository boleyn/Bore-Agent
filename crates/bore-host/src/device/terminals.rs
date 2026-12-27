//! A PTY belongs to one device connection and one exact grant. Pending reads
//! must not block typed input, chat traffic, or lease renewals on the socket.
use super::*;
use crate::pty;
use futures_util::{future::BoxFuture, stream::FuturesUnordered};
use std::collections::HashMap;
use uuid::Uuid;

struct Pane {
    grant: String,
    version: u64,
    shell: pty::Session,
    stop: CancellationToken,
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

type Reply = (Uuid, Value, Result<Value, &'static str>);

#[derive(Default)]
pub(super) struct Terminals {
    panes: HashMap<Uuid, Pane>,
    pending: FuturesUnordered<BoxFuture<'static, Reply>>,
}

impl Terminals {
    pub fn revoke(&mut self, grant: &Value) {
        self.panes.retain(|_, pane| *grant != pane.grant);
    }

    pub fn dispatch(&mut self, scope: &Scope, frame: &Value) -> Option<Value> {
        match self.request(scope, frame) {
            Ok(None) => None,
            Ok(Some(value)) => Some(response(frame, "pty", Ok(value))),
            Err(code) => Some(response(frame, "pty", Err(code))),
        }
    }

    fn request(&mut self, scope: &Scope, frame: &Value) -> Result<Option<Value>, &'static str> {
        let request = &frame["ptyRequest"];
        let grant = identifier(frame, "grantId").map_err(|_| "grant_scope_mismatch")?;
        let version = request["grantVersion"]
            .as_u64()
            .ok_or("grant_scope_mismatch")?;
        let root = scope
            .workdir(grant, version)
            .map_err(|_| "grant_scope_mismatch")?;
        identifier(frame, "operationId").map_err(|_| "pty_bad_input")?;
        let op = request["op"].as_str().ok_or("pty_bad_input")?;
        if op == "pty_open" {
            if self.panes.len() >= 8 {
                return Err("pty_limit");
            }
            let shell = pty::Session::local(&root, request).map_err(|_| "pty_unavailable")?;
            let id = Uuid::new_v4();
            self.panes.insert(
                id,
                Pane {
                    grant: grant.into(),
                    version,
                    shell,
                    stop: CancellationToken::new(),
                },
            );
            return Ok(Some(json!({"sessionId":id.to_string()})));
        }
        let id = request["sessionId"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or("pty_bad_input")?;
        let pane = self
            .panes
            .get(&id)
            .filter(|p| p.grant == grant && p.version == version && p.shell.root == root)
            .ok_or("pty_not_found")?;
        if op == "pty_close" {
            self.panes.remove(&id);
            return Ok(Some(json!({})));
        }
        if !matches!(op, "pty_read" | "pty_write" | "pty_resize") {
            return Err("pty_bad_input");
        }
        if self.pending.len() >= 32 {
            return Err("pty_limit");
        }
        let terminal = pane.shell.terminal.clone();
        let stop = pane.stop.clone();
        let frame = frame.clone();
        self.pending.push(Box::pin(async move {
            let request = &frame["ptyRequest"];
            let result = tokio::select! {
                biased;
                _ = stop.cancelled() => Err("pty_not_found"),
                value = terminal.rpc(request["op"].as_str().unwrap_or_default(), request) => {
                    value.map_err(|_| "pty_unavailable")
                }
            };
            (id, frame, result)
        }));
        Ok(None)
    }

    pub async fn next(&mut self, scope: &Scope<'_>) -> Value {
        loop {
            let deadline = self
                .panes
                .values()
                .map(|pane| scope.deadline(&pane.grant))
                .min();
            tokio::select! {
                biased;
                _ = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                    let now = Instant::now();
                    self.panes.retain(|_, pane| scope.deadline(&pane.grant) > now);
                }
                Some((id, frame, result)) = self.pending.next(), if !self.pending.is_empty() => {
                    if result.as_ref().is_ok_and(|value| value["exited"] == true) {
                        self.panes.remove(&id);
                    }
                    return response(&frame, "pty", result);
                }
                else => return std::future::pending().await,
            }
        }
    }
}
