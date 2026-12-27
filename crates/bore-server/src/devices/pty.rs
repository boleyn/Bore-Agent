//! A terminal stays on the exact connection that created it. A replacement
//! CLI (even on the same device) must start a fresh shell after a disconnect.
use super::*;

pub(crate) struct Pty {
    peer: Arc<socket::Peer>,
    grant: Value,
    request: Value,
}

fn offline() -> Error {
    Error::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "本机未连接，请在项目目录运行 bore connect .",
    )
}

fn denied() -> Error {
    Error::new(
        StatusCode::FORBIDDEN,
        "本机项目授权不可用，请检查设备和连接目录",
    )
}

fn request(project: &Document) -> Result<Value> {
    let w = project.get_document("workspace").map_err(|_| denied())?;
    if w.get_str("kind") != Ok("connector") {
        return Err(denied());
    }
    Ok(json!({
        "projectToken":text(project,"token")?,
        "deviceId":text(w,"deviceId")?,
        "grantId":text(w,"grantId")?,
        "workdir":text(w,"workdir")?,
    }))
}

impl Pty {
    pub(crate) async fn connect(s: &AppState, uid: &str, project: &Document) -> Result<Self> {
        let req = request(project)?;
        let grant = runtime::execution(s, uid, &req)
            .await
            .map_err(|_| denied())?;
        let peer = socket::peer(uid, field(&grant, "deviceId", 128)?).map_err(|_| offline())?;
        if !peer.pty || !peer.scoped {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "当前连接器不支持本机终端，请使用支持终端的新版 Bore CLI 重新连接",
            ));
        }
        grants::renew(&peer, &grant)
            .await
            .map_err(|e| match e.1.as_str() {
                "grant_scope_mismatch" | "grant_expired" => denied(),
                _ => offline(),
            })?;
        Ok(Self {
            peer,
            grant,
            request: req,
        })
    }

    pub(crate) fn owns(&self, uid: &str, token: &str) -> bool {
        self.grant["memberId"] == uid && self.grant["appId"] == token
    }

    // Keep the lease alive through a page reload, including while no browser
    // is polling. Revalidate the device, project, approval and version first.
    pub(crate) async fn revoked(&self, s: &AppState) {
        let uid = self.grant["memberId"].as_str().unwrap_or_default();
        tokio::select! {
            _ = self.peer.stop.cancelled() => {},
            _ = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(20)).await;
                    if !runtime::execution(s, uid, &self.request).await.is_ok_and(|g| g == self.grant)
                        || grants::renew(&self.peer, &self.grant).await.is_err() {
                        return;
                    }
                }
            } => {}
        }
    }

    // Do not serialize a write or resize behind an outstanding long poll.
    pub(crate) async fn rpc(&self, mut frame: Value) -> Result<Value> {
        frame["grantVersion"] = self.grant["version"].clone();
        let request = json!({
            "type":"pty","operationId":id(),"grantId":self.grant["grantId"],
            "ptyRequest":frame
        });
        self.peer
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn target_comes_only_from_the_stored_connector_workspace() {
        let mut project = doc! {"token":"app","workspace":{
            "kind":"connector","deviceId":"mac","grantId":"g","workdir":"/approved/sub"
        }};
        assert_eq!(
            request(&project).unwrap(),
            json!({
                "projectToken":"app","deviceId":"mac","grantId":"g","workdir":"/approved/sub"
            })
        );
        for key in ["kind", "deviceId", "grantId", "workdir"] {
            let mut bad = project.clone();
            bad.get_document_mut("workspace").unwrap().remove(key);
            assert!(request(&bad).is_err());
        }
        project
            .get_document_mut("workspace")
            .unwrap()
            .insert("kind", "remote-vm");
        assert!(request(&project).is_err());
    }
}
