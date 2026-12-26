use super::*;
use axum::extract::Query;
use futures_util::TryStreamExt;
use mongodb::bson::{self, doc};
use std::collections::HashMap;
mod agent;
pub(crate) mod code;
pub(crate) use agent::bridge;
pub(crate) mod directories;
mod sources;
pub use directories::prepare_directories;
pub(crate) use sources::{files, outputs, refresh_count};

type Params = Query<HashMap<String, String>>;
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/projects",
            get(list).post(create).patch(edit).delete(remove),
        )
        .route(
            "/api/code",
            get(code::read)
                .put(code::write)
                .patch(code::write)
                .layer(DefaultBodyLimit::max(50 << 20)),
        )
        .route("/api/auth/avatar/presign-upload", post(storage::avatar))
}
fn projects(s: &AppState) -> mongodb::Collection<Document> {
    s.db.collection("projects")
}
pub async fn access(s: &AppState, uid: &str, token: &str) -> Result<(), Error> {
    kind(s, uid, token).await.map(|_| ())
}
pub async fn kind(s: &AppState, uid: &str, token: &str) -> Result<&'static str, Error> {
    let owner = projects(s)
        .find_one(doc! {"token":token})
        .projection(doc! {"userId":1})
        .await?;
    if owner
        .as_ref()
        .is_some_and(|d| d.get_str("userId") == Ok(uid))
    {
        return Ok("project");
    }
    if s.db
        .collection::<Document>("skills")
        .find_one(doc! {"token":token,"userId":uid})
        .projection(doc! {"_id":1})
        .await?
        .is_some()
    {
        return Ok("skill");
    }
    Err(if owner.is_some() {
        Error::forbidden()
    } else {
        Error::missing()
    })
}
async fn own(s: &AppState, uid: &str, token: &str) -> Result<Document, Error> {
    let d = projects(s)
        .find_one(doc! {"token":token})
        .await?
        .ok_or_else(Error::missing)?;
    if d.get_str("userId") != Ok(uid) {
        return Err(Error::forbidden());
    }
    Ok(d)
}
async fn list(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Params,
) -> Result<Json<Value>, Error> {
    let owner = id(&auth::user(&s, &headers).await?)?;
    let conversations = matches!(
        q.get("includeConversations").map(String::as_str),
        Some("true" | "1")
    );
    let mut cursor=projects(&s).find(doc!{"userId":owner}).sort(doc!{"updatedAt":-1})
 .projection(doc!{"_id":0,"token":1,"name":1,"description":1,"workspace":1,"fileCount":1,"createdAt":1,"updatedAt":1}).await?;
    let mut out = vec![];
    while let Some(d) = cursor.try_next().await? {
        let mut project = serde_json::to_value(&d)?;
        if conversations {
            project["conversations"] =
                json!(history::list(&s, d.get_str("token").map_err(Error::internal)?).await?)
        }
        out.push(project);
    }
    Ok(Json(Value::Array(out)))
}
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
async fn template(s: &AppState, name: &str) -> Result<(Value, Value), Error> {
    let root = s.root.join("data/project-templates").join(name);
    let manifest: Value =
        serde_json::from_slice(&tokio::fs::read(root.join("manifest.json")).await?)?;
    tokio::task::spawn_blocking(move || {
        let dir = root.join("files");
        let mut files = json!({});
        for entry in walkdir::WalkDir::new(&dir) {
            let e = entry.map_err(Error::internal)?;
            if !e.file_type().is_file() {
                continue;
            }
            let name = e
                .path()
                .strip_prefix(&dir)
                .map_err(Error::internal)?
                .to_string_lossy();
            files[format!("/{name}")] = json!({"code":std::fs::read_to_string(e.path())?});
        }
        Ok((
            files,
            manifest
                .get("dependencies")
                .cloned()
                .unwrap_or_else(|| json!({})),
        ))
    })
    .await
    .map_err(Error::internal)?
}
async fn create(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), Error> {
    let u = auth::user(&s, &headers).await?;
    let owner = id(&u)?;
    let name = param(&body, "name")?.trim();
    let token = uuid::Uuid::new_v4().simple().to_string();
    let selected = body["template"]
        .as_str()
        .filter(|v| matches!(*v, "react" | "vue" | "vite-react" | "nextjs"));
    let (mut files, mut deps) = if let Some(t) = selected {
        template(&s, t).await?
    } else {
        (json!({}), json!({}))
    };
    if body["files"].is_object() {
        files = body["files"].clone()
    }
    if body["dependencies"].is_object() {
        deps = body["dependencies"].clone()
    }
    let template = match selected {
        Some("vue") => "vite-vue",
        t => t.unwrap_or("react"),
    };
    let src = &body["workspace"];
    let mut workspace = match src["kind"].as_str() {
        Some("connector") => {
            let device = param(src, "deviceId")?;
            if uuid::Uuid::parse_str(device).is_err()
                || src
                    .as_object()
                    .unwrap()
                    .keys()
                    .any(|k| !matches!(k.as_str(), "kind" | "deviceId" | "workdir"))
            {
                return Err(Error::bad("无效的设备"));
            }
            devices::grant_project(&s, &u, &token, name, device, src["workdir"].as_str()).await?
        }
        _ if body.get("workspace").is_none() || *src == json!({"kind":"remote-vm"}) => {
            json!({"kind":"remote-vm"})
        }
        _ => return Err(Error::bad("无效的工作区")),
    };
    storage::upload(&token, &files).await?;
    if workspace["kind"] == "remote-vm" {
        workspace["directoryName"] =
            json!(directories::allocate(&s.db, &owner, &token, name).await?);
    }
    let stamp = now();
    let mut data = json!({"name":name,"token":token,"workspace":workspace,"template":template,"dependencies":deps,"createdAt":stamp,"updatedAt":stamp});
    if let Some(desc) = body["description"].as_str() {
        data["description"] = json!(desc.trim())
    }
    let mut d = bson::to_document(&data)?;
    d.insert("userId", owner);
    d.insert("filesPath", format!("projects/{token}/files"));
    d.insert("fileCount", files.as_object().unwrap().len() as i64);
    projects(&s).insert_one(d).await?;
    data["files"] = files;
    Ok((StatusCode::CREATED, Json(data)))
}
async fn edit(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Params,
    Json(b): Json<Value>,
) -> Result<Json<Value>, Error> {
    let uid = id(&auth::user(&s, &h).await?)?;
    if b.get("workspace").is_some() {
        return Err(Error::bad("项目创建后无法更改工作空间"));
    }
    let token = q
        .get("token")
        .map(String::as_str)
        .or(b["token"].as_str())
        .ok_or_else(|| Error::bad("缺少 token"))?;
    let d = own(&s, &uid, token).await?;
    let name = b["name"]
        .as_str()
        .unwrap_or(d.get_str("name").unwrap_or_default())
        .trim();
    if name.is_empty() {
        return Err(Error::bad("项目名称不能为空"));
    }
    let description = b["description"]
        .as_str()
        .unwrap_or(d.get_str("description").unwrap_or_default())
        .trim();
    projects(&s)
        .update_one(
            doc! {"token":token,"userId":uid},
            doc! {"$set":{"name":name,"description":description,"updatedAt":now()}},
        )
        .await?;
    Ok(Json(
        json!({"token":token,"name":name,"description":description}),
    ))
}
async fn remove(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Params,
) -> Result<Json<Value>, Error> {
    let uid = id(&auth::user(&s, &h).await?)?;
    let token = q.get("token").ok_or_else(|| Error::bad("缺少 token"))?;
    own(&s, &uid, token).await?;
    if token.is_empty()
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(Error::bad("无效的项目标识"));
    }
    let shares = s.db.collection::<Document>("artifact_shares");
    let records = shares.distinct("_id", doc! {"projectToken":token}).await?;
    storage::purge(
        token,
        records
            .iter()
            .filter_map(|d| d.as_str().map(str::to_owned))
            .collect(),
    )
    .await?;
    shares.delete_many(doc! {"projectToken":token}).await?;
    for collection in [
        "conversations",
        "conversation_items",
        "conversation_side_chats",
        "agent_context_checkpoints",
        "agent_tasks",
        "agent_contexts",
        "chat_file_snapshots",
        "conversation_schedules",
    ] {
        s.db.collection::<Document>(collection)
            .delete_many(doc! {"token":token})
            .await?;
    }
    projects(&s)
        .delete_one(doc! {"userId":uid,"token":token})
        .await?;
    Ok(Json(json!({"success":true})))
}

pub async fn restore_files(
    s: &AppState,
    uid: &str,
    token: &str,
    files: Value,
) -> Result<(), Error> {
    access(s, uid, token).await?;
    let filter = doc! {"userId":uid,"token":token};
    let map = files.as_object().ok_or_else(|| Error::bad("快照无效"))?;
    if projects(s).find_one(filter.clone()).await?.is_some() {
        storage::replace(token, &files).await?;
        projects(s).update_one(filter,doc!{"$set":{"updatedAt":now(),"filesPath":format!("projects/{token}/files"),"fileCount":map.len() as i64},"$unset":{"files":""}}).await?;
    } else {
        let mut fields = doc! {"updatedAt":now(),"files":bson::to_document(&files)?};
        if let Some(value) = map.iter().find_map(|(name, file)| {
            name.ends_with("/SKILL.md")
                .then(|| file["code"].as_str())
                .flatten()
        }) {
            fields.insert("content", value);
        }
        s.db.collection::<Document>("skills")
            .update_one(filter, doc! {"$set":fields})
            .await?;
    }
    Ok(())
}
