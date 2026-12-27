//! An in-process cloud session owns a renewable manager lease. Neither the
//! model nor a tool request can choose its account or migration paths.
use super::*;
use std::sync::Mutex;
use tokio::sync::oneshot;

pub(crate) struct AgentHost {
    s: Arc<AppState>,
    owner: String,
    token: String,
    directory: String,
    legacy: Option<String>,
    lease: Mutex<Option<oneshot::Sender<()>>>,
}

impl AgentHost {
    pub(crate) async fn open(
        s: &AppState,
        uid: &str,
        token: &str,
        expected: Option<&str>,
    ) -> Result<Self, Error> {
        let filter = doc! {"userId":uid,"token":token};
        let (directory, legacy) = if let Some(project) =
            s.db.collection::<Document>("projects")
                .find_one(filter.clone())
                .projection(doc! {"workspace":1})
                .await?
        {
            let (name, old) = workspace::directories(&project, token)?;
            (name.to_owned(), old.map(str::to_owned))
        } else {
            let skill =
                s.db.collection::<Document>("skills")
                    .find_one(filter)
                    .projection(doc! {"name":1})
                    .await?
                    .ok_or_else(Error::forbidden)?;
            (
                skill_directory(skill.get_str("name").unwrap_or_default(), token),
                None,
            )
        };
        if !workspace::valid_dir(&directory) || expected.is_some_and(|dir| dir != directory) {
            return Err(Error::forbidden());
        }
        Self::acquire(s, uid, token, directory, legacy).await
    }

    pub(crate) async fn device(s: &AppState, uid: &str) -> Result<Self, Error> {
        Self::acquire(s, uid, "device-access", ".device-access".into(), None).await
    }

    async fn acquire(
        s: &AppState,
        uid: &str,
        token: &str,
        directory: String,
        legacy: Option<String>,
    ) -> Result<Self, Error> {
        let lease = workspace::lease(s, uid).await?;
        Ok(Self {
            s: Arc::new(s.clone()),
            owner: uid.to_owned(),
            token: token.to_owned(),
            directory,
            legacy,
            lease: Mutex::new(Some(lease)),
        })
    }
    pub(crate) fn root(&self) -> String {
        format!("/home/user/projects/{}", self.directory)
    }
    pub(crate) fn close(&self) {
        self.lease.lock().unwrap().take();
    }

    pub(crate) async fn exchange(&self, mut message: Value) -> Result<Value, Error> {
        if self.lease.lock().unwrap().is_none() {
            return Err(Error::forbidden());
        }
        message
            .as_object_mut()
            .ok_or_else(|| Error::bad("无效的代理消息"))?
            .remove("lease");
        message["workspaceKey"] = json!(format!("user-{}", self.owner));
        message["projectDirectory"] = json!(self.directory);
        message["protocolVersion"] = json!(2);
        if message["op"] == "rpc"
            && matches!(
                message["frame"]["op"].as_str(),
                Some("seed" | "workspace_files")
            )
        {
            let frame = message["frame"]
                .as_object_mut()
                .ok_or_else(Error::forbidden)?;
            frame.remove("legacyProjectDirectory");
            frame.remove("projectToken");
            if let Some(old) = &self.legacy {
                frame.insert("legacyProjectDirectory".into(), json!(old));
                frame.insert("projectToken".into(), json!(self.token));
            }
        }
        let mirror = self.legacy.as_deref().unwrap_or(&self.directory);
        workspace::exchange(&self.s, &self.owner, &self.token, mirror, message).await
    }
}

// Preserve the directory spelling used by existing skill workspaces.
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
#[cfg(test)]
mod integration;
