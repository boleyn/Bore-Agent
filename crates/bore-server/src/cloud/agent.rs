//! Each integration worker holds one loopback response open for the lifetime
//! of its cloud workspace. Dropping it revokes the session and releases the
//! manager lease, including on worker crashes and failed seeds.
use super::*;
use axum::{body::Body, extract::Path};
use futures_util::stream;
use std::{collections::HashMap, convert::Infallible, sync::Mutex};
use tokio::sync::oneshot;
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Sessions(Mutex<HashMap<Uuid, Target>>);

#[derive(Clone)]
struct Target {
    owner: String,
    directory: String,
    token: String,
    legacy: Option<String>,
}

struct Session {
    sessions: Arc<Sessions>,
    id: Uuid,
    _lease: oneshot::Sender<()>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.sessions.0.lock().unwrap().remove(&self.id);
    }
}

impl Sessions {
    fn open(
        self: &Arc<Self>,
        target: Target,
        lease: oneshot::Sender<()>,
    ) -> Result<Response, Error> {
        let id = Uuid::new_v4();
        self.0.lock().unwrap().insert(id, target);
        let session = Session {
            sessions: self.clone(),
            id,
            _lease: lease,
        };
        let keep_alive = stream::unfold((session, false), |(session, sent)| async move {
            if sent {
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
            Some((
                Ok::<_, Infallible>(Bytes::from_static(b"\n")),
                (session, true),
            ))
        });
        Response::builder()
            .header("x-bore-lease", id.to_string())
            .body(Body::from_stream(keep_alive))
            .map_err(Error::internal)
    }

    fn message(&self, owner: &str, mut body: Value) -> Result<(Value, Target), Error> {
        let id = Uuid::parse_str(param(&body, "lease")?).map_err(|_| Error::forbidden())?;
        let target = self
            .0
            .lock()
            .unwrap()
            .get(&id)
            .filter(|t| t.owner == owner)
            .cloned()
            .ok_or_else(Error::forbidden)?;
        let mut message = body["message"].take();
        message
            .as_object_mut()
            .ok_or_else(|| Error::bad("无效的代理消息"))?
            .remove("lease");
        message["workspaceKey"] = json!(format!("user-{}", target.owner));
        message["projectDirectory"] = json!(target.directory);
        message["protocolVersion"] = json!(2);
        if message["op"] == "rpc" && message["frame"]["op"] == "seed" {
            let frame = message["frame"]
                .as_object_mut()
                .ok_or_else(Error::forbidden)?;
            frame.remove("legacyProjectDirectory");
            frame.remove("projectToken");
            if let Some(old) = &target.legacy {
                frame.insert("legacyProjectDirectory".into(), json!(old));
                frame.insert("projectToken".into(), json!(target.token));
            }
        }
        Ok((message, target))
    }
}

// Legacy skill workspaces follow the same spelling as toReadableProjectDir.
fn skill_directory(name: &str, token: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() || matches!(ch, '.' | '_') {
            out.push(ch);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches(['.', '-']);
    if trimmed.is_empty() {
        return token.into();
    }
    String::from_utf16_lossy(&trimmed.encode_utf16().take(64).collect::<Vec<_>>())
}

async fn open(s: &AppState, h: &HeaderMap, body: &Value) -> Result<Response, Error> {
    let owner = id(&internal_user(s, h).await?)?;
    let token = param(body, "token")?;
    let directory = param(body, "directory")?;
    if !workspace::valid_dir(directory) {
        return Err(Error::bad("无效的云电脑项目目录"));
    }
    let filter = doc! {"userId":&owner,"token":token};
    let legacy = if token == "device-access" && directory == ".device-access" {
        None
    } else if let Some(project) =
        s.db.collection::<Document>("projects")
            .find_one(filter.clone())
            .projection(doc! {"workspace":1})
            .await?
    {
        let (name, old) = workspace::directories(&project, token)?;
        if name != directory {
            return Err(Error::forbidden());
        }
        old.map(str::to_owned)
    } else {
        let skill =
            s.db.collection::<Document>("skills")
                .find_one(filter)
                .projection(doc! {"name":1})
                .await?
                .ok_or_else(Error::forbidden)?;
        if skill_directory(skill.get_str("name").unwrap_or_default(), token) != directory {
            return Err(Error::forbidden());
        }
        None
    };
    let lease = workspace::lease(s, &owner).await?;
    s.cloud.agents.open(
        Target {
            owner,
            directory: directory.to_owned(),
            token: token.to_owned(),
            legacy,
        },
        lease,
    )
}

pub(crate) async fn bridge(
    State(s): State<AppState>,
    Path(action): Path<String>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, Error> {
    match action.as_str() {
        "lease" => open(&s, &h, &body).await,
        "agent" => {
            check_internal(&h, &s)?;
            let owner = h
                .get("x-bore-user")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(Error::unauthorized)?;
            let (message, target) = s.cloud.agents.message(owner, body)?;
            let mirror = target.legacy.as_deref().unwrap_or(&target.directory);
            workspace::exchange(&s, owner, &target.token, mirror, message).await
        }
        _ => Err(Error::missing()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn lease_binds_owner_and_directory_until_worker_disconnects() {
        let sessions = Arc::new(Sessions::default());
        let (lease, release) = oneshot::channel();
        let response = sessions
            .open(
                Target {
                    owner: "mine".into(),
                    directory: "project".into(),
                    token: "token".into(),
                    legacy: Some("previous".into()),
                },
                lease,
            )
            .unwrap();
        let id = response.headers()["x-bore-lease"].to_str().unwrap();
        let body = json!({"lease":id,"message":{"workspaceKey":"user-other","projectDirectory":"different","protocolVersion":1,"op":"rpc"}});
        assert!(sessions.message("other", body.clone()).is_err());
        assert_eq!(
            sessions.message("mine", body.clone()).unwrap().0,
            json!({"workspaceKey":"user-mine","projectDirectory":"project","protocolVersion":2,"op":"rpc"})
        );
        let (message, target) = sessions.message("mine", json!({
            "lease": id, "message":{"op":"rpc","frame":{"op":"seed","legacyProjectDirectory":"other","projectToken":"forged"}}
        })).unwrap();
        assert_eq!(target.legacy.as_deref(), Some("previous"));
        assert_eq!(
            message["frame"],
            json!({"op":"seed","legacyProjectDirectory":"previous","projectToken":"token"})
        );
        drop(response);
        assert!(release.await.is_err());
        assert!(sessions.message("mine", body).is_err());
    }
}

#[cfg(test)]
mod integration;
