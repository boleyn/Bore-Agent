//! Share links grant access only to a still-owned project. A preview's access
//! settings and invitations are shared across all links for the same project.
use super::*;
use axum::http::uri::Authority;
use mongodb::{IndexModel, options::IndexOptions};
use object_store::{ObjectStore, path::Path as Key};

pub(super) async fn insert(
    s: &AppState,
    owner: &str,
    token: &str,
    mode: &str,
) -> Result<String, Error> {
    let links = collection(s, "share_links");
    links
        .create_indexes([
            IndexModel::builder()
                .keys(doc! {"shareId":1})
                .options(IndexOptions::builder().unique(true).build())
                .build(),
            IndexModel::builder()
                .keys(doc! {"projectToken":1, "mode":1})
                .build(),
        ])
        .await?;
    let stamp = now();
    for _ in 0..5 {
        let link = hex::encode(rand::random::<[u8; 12]>());
        let record = doc! {"shareId":&link, "ownerUserId":owner, "projectToken":token,"mode":mode,"createdAt":&stamp,"updatedAt":&stamp};
        match links.insert_one(record).await {
            Ok(_) => return Ok(link),
            Err(e) => {
                let e = write_error(e, "分享链接冲突");
                if e.0 != StatusCode::CONFLICT {
                    return Err(e);
                }
            }
        }
    }
    Err(Error::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "创建分享链接失败",
    ))
}

fn url(headers: &HeaderMap, mode: &str, link: &str) -> String {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let proto = if header("x-forwarded-proto") == Some("https") {
        "https"
    } else {
        "http"
    };
    let host = header("host")
        .filter(|h| !h.contains('@') && h.parse::<Authority>().is_ok())
        .unwrap_or("localhost:3000");
    let action = if mode == "editable" {
        "edit"
    } else {
        "preview"
    };
    format!("{proto}://{host}/share/{action}/{link}")
}

pub(super) async fn create(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), Error> {
    let uid = id(&auth::user(&s, &h).await?)?;
    let token = param(&body, "token")?.trim();
    let mode = match body["mode"].as_str() {
        Some(m @ ("editable" | "preview")) => m,
        _ => return Err(Error::bad("无效的分享模式")),
    };
    let project = collection(&s, "projects")
        .find_one(doc! {"token":token})
        .await?
        .ok_or_else(Error::missing)?;
    if project.get_str("userId") != Ok(uid.as_str()) {
        return Err(Error::forbidden());
    }
    let link = insert(&s, &uid, token, mode).await?;
    let mut out = json!({"shareId":link,"mode":mode,"url":url(&h,mode,&link)});
    if mode == "preview"
        && let Ok(meta) = build::ensure(&s, &link, &project, None).await
    {
        out["buildStatus"] = meta["status"].clone();
        out["buildErrors"] = meta["errors"].clone();
    }
    Ok((StatusCode::CREATED, Json(out)))
}

async fn source(s: &AppState, link: &str) -> Result<(Document, String), Error> {
    if !library::valid_key(link) || link.len() < 4 {
        return Err(missing());
    }
    let row = collection(s, "share_links")
        .find_one(doc! {"shareId":link})
        .projection(doc! {"projectToken":1,"ownerUserId":1,"mode":1})
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "分享链接不存在"))?;
    let token = row.get_str("projectToken").map_err(|_| missing())?;
    let owner = row.get_str("ownerUserId").map_err(|_| missing())?;
    let mode = row.get_str("mode").map_err(|_| missing())?;
    if !matches!(mode, "editable" | "preview") || !library::valid_key(token) {
        return Err(missing());
    }
    let project = collection(s, "projects")
        .find_one(doc! {"token":token, "userId":owner})
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "来源项目不存在"))?;
    Ok((project, mode.to_owned()))
}

pub(super) async fn settings(s: &AppState, owner: &str, token: &str) -> Result<Document, Error> {
    Ok(collection(s, "library_file_settings")
        .find_one(doc! {"_id":settings_id(owner,token)})
        .projection(doc! {"name":1,"restricted":1,"siteSlug":1})
        .await?
        .unwrap_or_default())
}
async fn access(
    s: &AppState,
    project: &Document,
    viewer: Option<&str>,
    require_member: bool,
) -> Result<Document, Error> {
    let owner = project.get_str("userId").map_err(|_| missing())?;
    let token = project.get_str("token").map_err(|_| missing())?;
    let prefs = settings(s, owner, token).await?;
    if require_member || prefs.get_bool("restricted") == Ok(true) {
        let uid = viewer.ok_or_else(Error::unauthorized)?;
        if uid!=owner && collection(s,"share_links").find_one(doc!{"projectToken":token, "ownerUserId":owner,"mode":"preview","members.userId":uid})
            .projection(doc!{"_id":1}).await?.is_none() {
            return Err(Error::new(StatusCode::FORBIDDEN,"当前账号没有访问此站点的权限"));
        }
    }
    Ok(prefs)
}

pub(crate) async fn preview(
    s: &AppState,
    share_id: &str,
    viewer: Option<&str>,
) -> Result<(Document, Document), Error> {
    let (project, mode) = source(s, share_id).await?;
    if mode != "preview" {
        return Err(missing());
    }
    let prefs = access(s, &project, viewer, false).await?;
    Ok((project, prefs))
}

async fn request(s: &AppState, token: &str, day: &str) -> Result<(), Error> {
    collection(s, "site_daily_requests")
        .update_one(
            doc! {"_id":json!([token,day]).to_string()},
            doc! {"$setOnInsert":{"projectToken":token,"day":day},"$inc":{"requests":1}},
        )
        .upsert(true)
        .await?;
    Ok(())
}

pub(crate) async fn record_visit(
    s: &AppState,
    project: &Document,
    viewer: Option<&str>,
) -> Result<(), Error> {
    let day = chrono::Utc::now().date_naive().to_string();
    let token = project.get_str("token").map_err(|_| missing())?;
    request(s, token, &day).await?;
    if viewer != project.get_str("userId").ok() {
        collection(s,"site_daily_visits")
            .update_one(doc!{"_id":json!([token,day,viewer]).to_string()},
                doc!{"$setOnInsert":{"projectToken":token,"day":day,"viewer":viewer},"$inc":{"views":1}}).upsert(true).await?;
    }
    Ok(())
}

pub(super) fn title<'a>(project: &'a Document, prefs: &'a Document) -> &'a str {
    prefs
        .get_str("name")
        .ok()
        .filter(|x| !x.is_empty())
        .or_else(|| project.get_str("name").ok())
        .unwrap_or("站点")
}

async fn viewer(s: &AppState, h: &HeaderMap) -> Result<Option<String>, Error> {
    match auth::user(s, h).await {
        Ok(user) => id(&user).map(Some),
        Err(e) if e.0 == StatusCode::UNAUTHORIZED => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) async fn show(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(link): Path<String>,
) -> Result<Response, Error> {
    let (project, mode) = source(&s, &link).await?;
    let token = project.get_str("token").map_err(|_| missing())?;
    let prefs = if mode == "preview" {
        let viewer = viewer(&s, &h).await?;
        access(&s, &project, viewer.as_deref(), false).await?
    } else {
        Document::new()
    };
    let files = public_files(&s, &project).await?;
    if mode == "preview" {
        let _ = request(&s, token, &chrono::Utc::now().date_naive().to_string()).await;
    }
    Ok(([("cache-control", "private, no-store")], Json(json!({"shareId":link,"mode":mode,"project":{
        "token":token,"name":title(&project,&prefs),"files":files,"template":project.get("template"),
        "dependencies":project.get_document("dependencies").cloned().unwrap_or_default(),
        "updatedAt":project.get("updatedAt")
    }}))).into_response())
}

fn fork_name(name: &str) -> String {
    match name.trim() {
        "" => "未命名项目 副本".into(),
        v if v.ends_with("副本") => v.to_owned(),
        v => format!("{v} 副本"),
    }
}

pub(crate) async fn clone_project(
    s: &AppState,
    uid: &str,
    share_id: &str,
) -> Result<String, Error> {
    let (project, mode) = source(s, share_id).await?;
    if mode != "editable" {
        return Err(Error::new(StatusCode::FORBIDDEN, "该分享不支持可编辑复制"));
    }
    let name = fork_name(project.get_str("name").unwrap_or_default());
    let files = public_files(s, &project).await?;
    let token = uuid::Uuid::new_v4().simple().to_string();
    storage::upload(&token, &files).await?;
    // Never copy device grants, owner-specific directory names or conversation data.
    let directory = projects::directories::allocate(&s.db, uid, &token, &name).await?;
    let stamp = now();
    let mut copy = doc! {
        "token":&token,"userId":uid,"name":name,"template":project.get_str("template").unwrap_or("react"),
        "workspace":{"kind":"remote-vm","directoryName":directory},
        "dependencies":project.get_document("dependencies").cloned().unwrap_or_default(),
        "filesPath": format!("projects/{token}/files"),"fileCount":files.as_object().map_or(0,|f|f.len()) as i64,
        "createdAt":&stamp,"updatedAt":&stamp
    };
    if let Some(info) = project.get("sandpackCompileInfo") {
        copy.insert("sandpackCompileInfo", info);
    }
    collection(s, "projects").insert_one(copy).await?;
    Ok(token)
}

pub(super) async fn clone(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(link): Path<String>,
) -> Result<(StatusCode, Json<Value>), Error> {
    let uid = id(&auth::user(&s, &h).await?)?;
    let token = clone_project(&s, &uid, &link).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"token":token,"redirectTo":format!("/project/{token}")})),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AssetPath {
    share_id: String,
    asset_path: Option<String>,
}
pub(super) async fn asset(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(path): Path<AssetPath>,
) -> Result<Response, Error> {
    let viewer = viewer(&s, &h).await?;
    let (project, prefs) = preview(&s, &path.share_id, viewer.as_deref()).await?;
    build::serve(
        &s,
        &path.share_id,
        &project,
        title(&project, &prefs),
        path.asset_path.as_deref().unwrap_or("index.html"),
    )
    .await
}

pub(super) async fn cover(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(link): Path<String>,
) -> Result<Response, Error> {
    let uid = id(&auth::user(&s, &h).await?)?;
    let (project, mode) = source(&s, &link).await?;
    if mode != "preview" {
        return Err(missing());
    }
    access(&s, &project, Some(&uid), true).await.map_err(|e| {
        if e.0 == StatusCode::FORBIDDEN {
            missing()
        } else {
            e
        }
    })?;
    let token = project.get_str("token").map_err(|_| missing())?;
    let client = storage::store(false)?;
    let prefix = Key::parse(format!("projects/{token}/files")).map_err(Error::internal)?;
    let paths = client
        .list(Some(&prefix))
        .map_ok(|o| o.location)
        .try_collect::<std::collections::HashSet<_>>()
        .await
        .map_err(library::files::storage_error)?;
    let bases = [
        "public/og-image",
        "og-image",
        "app/opengraph-image",
        "src/app/opengraph-image",
        "app/twitter-image",
        "src/app/twitter-image",
    ];
    for base in bases {
        for ext in ["png", "jpg", "jpeg", "webp", "avif"] {
            let key = Key::parse(format!("{prefix}/{base}.{ext}")).map_err(Error::internal)?;
            if !paths.contains(&key) {
                continue;
            }
            let object = match client.get(&key).await {
                Ok(o) => o,
                Err(object_store::Error::NotFound { .. }) => continue,
                Err(e) => return Err(library::files::storage_error(e)),
            };
            if object.meta.size > 32 << 20 {
                continue;
            }
            let bytes = object
                .bytes()
                .await
                .map_err(library::files::storage_error)?;
            if let Some(image) = build::thumbnail(bytes).await? {
                return Ok((
                    [
                        ("cache-control", "private, no-cache"),
                        ("vary", "Cookie, Authorization"),
                        ("content-type", "image/webp"),
                        ("x-content-type-options", "nosniff"),
                    ],
                    image,
                )
                    .into_response());
            }
        }
    }
    Err(missing())
}
