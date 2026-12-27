//! Resolve a local project solely from its saved device grant.
use super::*;

pub(super) struct Connection {
    pub peer: Arc<socket::Peer>,
    pub grant: Value,
    pub request: Value,
}

pub(super) fn offline() -> Error {
    Error::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "本机未连接，请在项目目录运行 bore connect .",
    )
}

pub(super) fn denied() -> Error {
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

impl Connection {
    pub async fn connect(s: &AppState, uid: &str, project: &Document) -> Result<Self> {
        let req = request(project)?;
        let grant = runtime::execution(s, uid, &req)
            .await
            .map_err(|_| denied())?;
        let peer = socket::peer(uid, field(&grant, "deviceId", 128)?).map_err(|_| offline())?;
        if !peer.scoped {
            return Err(denied());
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
