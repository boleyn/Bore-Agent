//! A cloud workspace owns a renewable broker lease. Account, directory and
//! snapshot keys come exclusively from the authenticated project's metadata.
use super::*;
use futures_util::TryStreamExt;
use object_store::{ObjectStore, path::Path as Key};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Mutex, Weak},
};
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use uuid::Uuid;
mod snapshot;
use snapshot::Mirror;

type Lock = AsyncMutex<()>;
pub(super) type Locks = Mutex<HashMap<String, Weak<Lock>>>;
type Manifest = BTreeMap<String, String>;

pub(crate) struct Workspace {
    uid: String,
    token: String,
    directory: String,
    legacy: Option<String>,
    mirror: Mirror,
    lock: Arc<Lock>,
    _lease: oneshot::Sender<()>,
    state: AsyncMutex<SyncState>,
}
#[derive(Default)]
struct SyncState {
    hashes: Manifest,
    stored: HashSet<String>,
    manifest: Option<Manifest>,
}

pub(super) async fn lease(s: &AppState, uid: &str) -> Result<oneshot::Sender<()>, Error> {
    let id = Uuid::new_v4().to_string();
    control_with_lease(s, uid, "ensure", Some(&id)).await?;
    let state = s.clone();
    let uid = uid.to_owned();
    let (release, mut released) = oneshot::channel();
    // Dropping the workspace releases even if seeding fails or the caller
    // disconnects. Await each renewal so it cannot race the final finish.
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _=&mut released=>break,
                _=tokio::time::sleep(Duration::from_secs(30))=>{
                    if control_with_lease(&state,&uid,"ensure",Some(&id)).await.is_err(){
                        eprintln!("cloud lease renewal failed");
                    }
                }
            }
        }
        let _ = control_with_lease(&state, &uid, "finish", Some(&id)).await;
    });
    Ok(release)
}
pub(super) fn valid_dir(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', '\0'])
}
fn mirror_lock(s: &AppState, uid: &str, directory: &str) -> Arc<Lock> {
    let mut locks = s.cloud.mirrors.lock().unwrap();
    locks.retain(|_, v| v.strong_count() != 0);
    let slot = locks.entry(format!("{uid}/{directory}")).or_default();
    slot.upgrade().unwrap_or_else(|| {
        let lock = Arc::new(Lock::default());
        *slot = Arc::downgrade(&lock);
        lock
    })
}

// The agent and the terminal use the same mirror lock and snapshot format.
// Keep the full (possibly binary) snapshot inside the gateway.
pub(super) async fn exchange(
    s: &AppState,
    uid: &str,
    token: &str,
    directory: &str,
    mut message: Value,
) -> Result<Value, Error> {
    let op = message["frame"]["op"].as_str().unwrap_or_default();
    if message["op"] != "rpc" || !matches!(op, "seed" | "dump") {
        return dispatch(s, message).await;
    }
    let seed = op == "seed";
    let mirror = Mirror::new(s, uid, directory)?;
    let lock = mirror_lock(s, uid, directory);
    let _guard = lock.lock().await;
    if seed {
        let frame = &mut message["frame"];
        let project = frame["files"].take();
        frame["files"] = mirror.seed(project).await?.0;
    }
    let dump = dispatch(s, message).await?;
    if seed {
        return Ok(dump);
    }
    if dump["ok"] != true || dump["protocolVersion"] != 1 {
        return Err(disconnected());
    }
    let snapshot = snapshot::decode(&dump)?;
    drop(dump);
    // A session may outlive the project. Do not recreate a deleted archive.
    if token != "device-access" || directory != ".device-access" {
        projects::access(s, uid, token).await?;
    }
    mirror.persist(&snapshot).await?;
    let mut result = json!({"ok":true, "protocolVersion":1});
    result["files"] = Value::Object(snapshot::export(&snapshot, &Manifest::new()).1);
    Ok(result)
}

async fn dispatch(s: &AppState, message: Value) -> Result<Value, Error> {
    let raw = serde_json::to_vec(&message)?;
    drop(message);
    let response = send(s, "agent", raw.into()).await?;
    let ok = response.status().is_success();
    let reply: Value = response.json().await.map_err(|_| disconnected())?;
    if !ok || !reply.is_object() || reply["ok"] == false {
        return Err(disconnected());
    }
    Ok(reply)
}

pub(super) fn directories<'a>(
    project: &'a Document,
    token: &str,
) -> Result<(&'a str, Option<&'a str>), Error> {
    let workspace = project
        .get_document("workspace")
        .ok()
        .filter(|w| w.get_str("kind") == Ok("remote-vm"))
        .ok_or_else(|| Error::bad("仅支持云电脑项目"))?;
    let directory = workspace
        .get_str("directoryName")
        .ok()
        .filter(|v| valid_dir(v))
        .ok_or_else(|| Error::bad("无效的云电脑项目目录"))?;
    let legacy = workspace.get_str("legacyDirectoryName").ok();
    if let Some(old) = legacy
        && (!valid_dir(old)
            || old == directory
            || token.len() != 32
            || !token.bytes().all(|b| b.is_ascii_hexdigit())
            || (old != token && !old.ends_with(&format!("-{token}"))))
    {
        return Err(Error::bad("无效的旧项目目录"));
    }
    Ok((directory, legacy))
}

impl Workspace {
    pub(crate) async fn attach(s: &AppState, uid: &str, project: &Document) -> Result<Self, Error> {
        if project.get_str("userId") != Ok(uid) {
            return Err(Error::forbidden());
        }
        let token = project.get_str("token").map_err(Error::internal)?;
        let (directory, legacy) = directories(project, token)?;
        let lock = mirror_lock(s, uid, legacy.unwrap_or(directory));
        Ok(Self {
            uid: uid.to_owned(),
            token: token.to_owned(),
            directory: directory.to_owned(),
            legacy: legacy.map(str::to_owned),
            lock,
            mirror: Mirror::new(s, uid, legacy.unwrap_or(directory))?,
            _lease: lease(s, uid).await?,
            state: AsyncMutex::default(),
        })
    }

    // A file listing or preview must not replay a stale snapshot over a
    // running shell's edits or recreate a file the user just removed.
    pub(crate) async fn browse(
        &self,
        s: &AppState,
        project: &Document,
        request: Value,
    ) -> Result<Value, Error> {
        let frame = json!({"op":"workspace_files","filesRequest":request});
        let reply = self.rpc(s, frame.clone()).await?;
        if reply["uninitialized"] != true {
            return Ok(reply);
        }
        if request["offset"].as_u64().is_some_and(|n| n > 0) {
            return Ok(json!({"filesError":"files_changed"}));
        }
        // Only a missing project directory needs its initial snapshot. A
        // concurrent agent or terminal may have restored it in the meantime.
        let _guard = self.lock.lock().await;
        let reply = self.rpc(s, frame.clone()).await?;
        if reply["uninitialized"] != true {
            return Ok(reply);
        }
        self.seed(s, project).await?;
        self.rpc(s, frame).await
    }

    async fn seed(
        &self,
        s: &AppState,
        project: &Document,
    ) -> Result<(Manifest, HashSet<String>), Error> {
        let files = projects::files(s, project).await?;
        let stored = files
            .as_object()
            .ok_or_else(Error::missing)?
            .keys()
            .cloned()
            .collect();
        let (seed, hashes) = self.mirror.seed(files).await?;
        let mut frame = json!({"op":"seed","runtime":[]});
        frame["files"] = seed;
        let seeded = self.rpc(s, frame).await?;
        if seeded["runtime"] != "hermes"
            || seeded["projectRoot"] != format!("/home/user/projects/{}", self.directory)
        {
            return Err(Error::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "云电脑未就绪，请更新沙盒镜像。",
            ));
        }
        Ok((hashes, stored))
    }

    pub(crate) async fn open(s: &AppState, uid: &str, project: &Document) -> Result<Self, Error> {
        let host = Self::attach(s, uid, project).await?;
        let guard = host.lock.lock().await;
        let (hashes, stored) = host.seed(s, project).await?;
        // A live user volume can be ahead of object storage after a worker
        // restart. Force the next checkpoint to export such changes.
        let manifest = host.manifest(s).await?.filter(|live| live == &hashes);
        *host.state.lock().await = SyncState {
            hashes,
            stored,
            manifest,
        };
        drop(guard);
        Ok(host)
    }

    pub(crate) fn owns(&self, uid: &str, token: &str) -> bool {
        self.uid == uid && self.token == token
    }
    pub(crate) async fn rpc(&self, s: &AppState, mut frame: Value) -> Result<Value, Error> {
        if let Some(old) = &self.legacy
            && matches!(frame["op"].as_str(), Some("seed" | "workspace_files"))
        {
            frame["legacyProjectDirectory"] = json!(old);
            frame["projectToken"] = json!(self.token);
        }
        let mut message = json!({
            "op":"rpc","runId":Uuid::new_v4().to_string(),"workspaceKey":format!("user-{}",self.uid),
            "projectDirectory":self.directory,"protocolVersion":2
        });
        message["frame"] = frame;
        // PTY polls and writes must not queue behind each other or a file dump.
        let res = tokio::time::timeout(Duration::from_secs(60), async {
            let raw = send(s, "agent", serde_json::to_vec(&message)?.into()).await?;
            let ok = raw.status().is_success();
            let data = raw.json::<Value>().await?;
            if ok && data["ok"] == true && data["protocolVersion"] == 1 {
                return Ok(data);
            }
            Err(match data["error"].as_str() {
                Some("pty_limit") => Error::new(StatusCode::CONFLICT, "请先关闭一个终端"),
                Some("pty_not_found" | "run_not_found" | "pty_closed") => {
                    Error::new(StatusCode::NOT_FOUND, "终端会话已结束，请重新打开")
                }
                _ => disconnected(),
            })
        })
        .await
        .map_err(|_| disconnected())?;
        res.map_err(|e| {
            if e.0 == StatusCode::INTERNAL_SERVER_ERROR {
                disconnected()
            } else {
                e
            }
        })
    }
    async fn manifest(&self, s: &AppState) -> Result<Option<Manifest>, Error> {
        let result = self.rpc(s, json!({"op":"manifest"})).await?;
        if result["truncated"] == true {
            return Ok(None);
        }
        let mut entries = Manifest::new();
        for file in result["files"].as_array().ok_or_else(disconnected)? {
            let path = param(file, "path")?;
            let hash = param(file, "hash")?;
            entries.insert(path.into(), hash.into());
        }
        Ok(Some(entries))
    }

    pub(crate) async fn checkpoint(&self, s: &AppState) -> Result<Value, Error> {
        let _lock = self.lock.lock().await;
        let mut previous = self.state.lock().await;
        let manifest = self.manifest(s).await?;
        if manifest.is_some() && manifest == previous.manifest {
            return Ok(json!({}));
        }
        let token = &self.token;
        let dump = self.rpc(s, json!({"op":"dump"})).await?;
        let snapshot = snapshot::decode(&dump)?;
        drop(dump);
        // A session can outlive its project. Do not recreate deleted snapshots.
        if s.db
            .collection::<Document>("projects")
            .find_one(doc! {"userId":&self.uid,"token":token})
            .projection(doc! {"_id":1})
            .await?
            .is_none()
        {
            return Err(Error::missing());
        }
        self.mirror.persist(&snapshot).await?;
        let (mut next, files) = snapshot::export(&snapshot, &previous.hashes);
        let mut removed = Vec::new();
        for (name, old_hash) in &previous.hashes {
            if next.contains_key(name) || !previous.stored.contains(name) {
                continue;
            }
            // A bounded export can omit an existing file. Check the live
            // project before deleting a durable object, even on truncation.
            if snapshot.contains_key(name.trim_start_matches('/')) {
                next.insert(name.clone(), old_hash.clone());
                continue;
            }
            let stat = self.rpc(s, json!({"op":"stat","path":name})).await?;
            if stat["exists"] == false || stat["type"] == "directory" {
                removed.push(name.clone());
            } else {
                next.insert(name.clone(), old_hash.clone());
            }
        }
        if !removed.is_empty() || !files.is_empty() {
            let store = storage::store(false)?;
            let changes = Value::Object(files);
            storage::upload(token, &changes).await?;
            for path in &removed {
                let key =
                    Key::parse(format!("projects/{token}/files{path}")).map_err(Error::internal)?;
                store.delete(&key).await?;
            }
            projects::refresh_count(s, token, doc! {"token":token,"userId":&self.uid}).await?;
            let mut stored = previous.stored.clone();
            stored.extend(
                changes
                    .as_object()
                    .ok_or_else(disconnected)?
                    .keys()
                    .cloned(),
            );
            for path in &removed {
                stored.remove(path);
            }
            *previous = SyncState {
                hashes: next,
                stored,
                manifest,
            };
            return Ok(json!({"files":changes,"removed":removed}));
        }
        previous.hashes = next;
        previous.manifest = manifest;
        Ok(json!({"files":{},"removed":[]}))
    }
}
fn disconnected() -> Error {
    Error::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "云电脑连接中断，请重新打开",
    )
}
