//! A terminal stays on the exact connection that created it. A replacement
//! CLI (even on the same device) must start a fresh shell after a disconnect.
use super::*;

use project::{Connection, denied};

pub(crate) struct Pty(Connection);

impl Pty {
    pub(crate) async fn connect(s: &AppState, uid: &str, project: &Document) -> Result<Self> {
        let connection = Connection::connect(s, uid, project).await?;
        if !connection.peer.pty {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "当前连接器不支持本机终端，请使用支持终端的新版 Bore CLI 重新连接",
            ));
        }
        Ok(Self(connection))
    }

    pub(crate) fn owns(&self, uid: &str, token: &str) -> bool {
        self.0.grant["memberId"] == uid && self.0.grant["appId"] == token
    }

    // Keep the lease alive through a page reload, including while no browser
    // is polling. Revalidate the device, project, approval and version first.
    pub(crate) async fn revoked(&self, s: &AppState) {
        let uid = self.0.grant["memberId"].as_str().unwrap_or_default();
        tokio::select! {
            _ = self.0.peer.stop.cancelled() => {},
            _ = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(20)).await;
                    if !runtime::execution(s, uid, &self.0.request).await.is_ok_and(|g| g == self.0.grant)
                        || grants::renew(&self.0.peer, &self.0.grant).await.is_err() {
                        return;
                    }
                }
            } => {}
        }
    }

    // Do not serialize a write or resize behind an outstanding long poll.
    pub(crate) async fn rpc(&self, mut frame: Value) -> Result<Value> {
        frame["grantVersion"] = self.0.grant["version"].clone();
        let request = json!({
            "type":"pty","operationId":id(),"grantId":self.0.grant["grantId"],
            "ptyRequest":frame
        });
        self.0
            .peer
            .call(request)
            .await
            .map_err(|e| match e.1.as_str() {
                "pty_limit" => Error::new(StatusCode::CONFLICT, "请先关闭一个终端"),
                "grant_scope_mismatch" | "grant_expired" => denied(),
                "pty_not_found" | "device_offline" | "pty_closed" => {
                    Error::new(StatusCode::NOT_FOUND, "本机终端已结束，请重新打开")
                }
                _ => Error::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "本机终端连接中断，请检查 Bore CLI",
                ),
            })
    }
}
