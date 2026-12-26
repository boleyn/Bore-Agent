//! Private chat uploads. The browser either sends a direct signed S3 PUT or
//! uses a short-lived application ticket when storage is reached via proxy.
mod path;
mod ticket;
use crate::{AppState, Error, auth, id, projects, storage};
use axum::{
    Json, Router,
    body::{self, Body, Bytes},
    extract::{DefaultBodyLimit, Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use futures_util::TryStreamExt;
use mongodb::bson::{Document, doc};
use object_store::{
    Attribute, Attributes, ObjectStore, PutOptions, aws::AmazonS3, path::Path, signer::Signer,
};
use serde_json::{Value, json};
use std::{collections::HashMap, env, time::Duration};
use uuid::Uuid;

const FILENAME_ESCAPE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'.')
    .remove(b'-')
    .remove(b'_')
    .remove(b'~');
const BINARY: &str = "application/octet-stream";
const LIMIT: usize = 10 * 1024 * 1024;
type Params = Query<HashMap<String, String>>;
type JsonResult = Result<Json<Value>, Error>;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/core/chat/file/presignChatFilePostUrl",
            post(presign_put),
        )
        .route(
            "/api/core/chat/file/presignChatFileGetUrl",
            post(presign_get),
        )
        .route("/api/core/chat/files/put", put(put_file))
        .route("/api/core/chat/files/upload", post(upload))
        .route("/api/core/chat/files/view", get(view))
        .layer(DefaultBodyLimit::max(1024 * 1024))
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
fn required<'a>(body: &'a Value, key: &str) -> Result<&'a str, Error> {
    body[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::bad(format!("缺少 {key} 参数")))
}
fn content_type(input: Option<&str>) -> Result<&str, Error> {
    let value = input
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(BINARY);
    if value.len() > 512 || !value.is_ascii() || HeaderValue::from_str(value).is_err() {
        return Err(Error::bad("文件类型无效"));
    }
    Ok(value)
}
async fn access(s: &AppState, h: &HeaderMap, token: &str) -> Result<String, Error> {
    let uid = id(&auth::user(s, h).await?)?;
    projects::access(s, &uid, token).await?;
    Ok(uid)
}
async fn presign_put(State(s): State<AppState>, h: HeaderMap, Json(v): Json<Value>) -> JsonResult {
    let token = required(&v, "token")?;
    let chat = required(&v, "chatId")?;
    let filename = required(&v, "filename")?;
    access(&s, &h, token).await?;
    let mime = content_type(v["contentType"].as_str())?;
    let dir = if path::image(filename, mime) {
        "images"
    } else {
        "files"
    };
    let key = path::normalize(&format!(
        "{}/{dir}/{}/{}",
        path::root(token, chat),
        Uuid::new_v4(),
        path::filename(filename)
    ))?;
    let url = if env::var("STORAGE_S3_CONNECT_IP").is_ok_and(|ip| !ip.trim().is_empty()) {
        ticket::issue(key.as_ref(), mime)?
    } else {
        storage::store(false)?
            .signed_url(Method::PUT, &key, Duration::from_secs(900))
            .await?
            .to_string()
    };
    let headers = if v["contentType"].as_str().is_some_and(|v| !v.is_empty()) {
        json!({"Content-Type":mime})
    } else {
        json!({})
    };
    Ok(Json(
        json!({"url":url,"key":key.as_ref(),"bucket":storage::bucket(false)?,"method":"PUT","headers":headers}),
    ))
}
async fn presign_get(State(s): State<AppState>, h: HeaderMap, Json(v): Json<Value>) -> JsonResult {
    let token = required(&v, "token")?;
    let raw = v["key"]
        .as_str()
        .or_else(|| v["storagePath"].as_str())
        .ok_or_else(|| Error::bad("缺少 key 参数"))?;
    access(&s, &h, token).await?;
    let key = path::scoped(raw, token, None)?;
    // SigV4 requires less than seven days.
    let seconds = env::var("CHAT_FILE_GET_URL_EXPIRES_IN_SECONDS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(604799)
        .min(604799);
    let url = storage::store(false)?
        .signed_url(Method::GET, &key, Duration::from_secs(seconds))
        .await?;
    Ok(Json(json!(url.as_str())))
}

async fn save(store: &AmazonS3, key: &Path, bytes: Bytes, mime: &str) -> Result<(), Error> {
    let mut attributes = Attributes::new();
    attributes.insert(Attribute::ContentType, mime.to_owned().into());
    store
        .put_opts(
            key,
            bytes.into(),
            PutOptions {
                attributes,
                ..Default::default()
            },
        )
        .await?;
    Ok(())
}
async fn put_file(Query(q): Params, body: Body) -> Result<StatusCode, Error> {
    let field = |name: &str| {
        q.get(name)
            .map(String::as_str)
            .ok_or_else(|| Error::new(StatusCode::FORBIDDEN, "缺少上传凭证"))
    };
    let key = field("key")?;
    let mime = field("type")?;
    ticket::verify(key, mime, field("expiry")?, field("signature")?)?;
    let key = path::normalize(key)?;
    let mime = content_type(Some(mime))?;
    let bytes = body::to_bytes(body, LIMIT)
        .await
        .map_err(|_| Error::new(StatusCode::PAYLOAD_TOO_LARGE, "文件超过 10MB 限制"))?;
    save(&storage::store(false)?, &key, bytes, mime).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn storage_error(err: object_store::Error) -> Error {
    if matches!(err, object_store::Error::NotFound { .. }) {
        Error::new(StatusCode::NOT_FOUND, "文件不存在")
    } else {
        Error::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "文件存储暂时不可用，请稍后重试。",
        )
    }
}
async fn view(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Params,
) -> Result<Response, Error> {
    let token = q
        .get("token")
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::bad("缺少 token 参数"))?;
    let raw = q
        .get("storagePath")
        .ok_or_else(|| Error::bad("缺少 storagePath 参数"))?;
    let chat = q.get("chatId").map(|v| v.trim()).filter(|v| !v.is_empty());
    access(&s, &h, token).await?;
    let key = path::scoped(raw, token, chat)
        .map_err(|_| Error::new(StatusCode::NOT_FOUND, "文件不存在"))?;
    let download = q
        .get("download")
        .is_some_and(|s| matches!(s.trim().to_lowercase().as_str(), "1" | "true" | "yes"));
    let object = storage::store(false)?
        .get(&key)
        .await
        .map_err(storage_error)?;
    let disposition = if download { "attachment" } else { "inline" };
    let name =
        percent_encoding::utf8_percent_encode(key.filename().unwrap_or("file"), FILENAME_ESCAPE);
    let mut headers = HeaderMap::new();
    let mime = object
        .attributes
        .get(&Attribute::ContentType)
        .map(|s| s.as_ref())
        .unwrap_or(BINARY);
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime).unwrap_or_else(|_| HeaderValue::from_static(BINARY)),
    );
    headers.insert(header::CONTENT_LENGTH, object.meta.size.into());
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("{disposition}; filename*=UTF-8''{name}"))
            .map_err(Error::internal)?,
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=300"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // Inline previews share the app origin. Don't give an uploaded document
    // script access to the authenticated session.
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'",
        ),
    );
    Ok((headers, Body::from_stream(object.into_stream())).into_response())
}

fn inferred(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_lowercase()
        .as_str()
    {
        "pdf" => "application/pdf",
        "csv" => "text/csv; charset=utf-8",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => BINARY,
    }
}
async fn refresh_count(
    s: &AppState,
    db: &AmazonS3,
    owner: Document,
    token: &str,
) -> Result<(), Error> {
    let prefix = Path::parse(format!("projects/{token}/files")).map_err(Error::internal)?;
    let mut objects = db.list(Some(&prefix));
    let mut count = 0_i64;
    while objects.try_next().await?.is_some() {
        count += 1
    }
    let updated = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    s.db.collection::<Document>("projects")
        .update_one(
            owner,
            doc! {"$set":{"fileCount":count,"filesPath":prefix.as_ref(),"updatedAt":updated}},
        )
        .await?;
    Ok(())
}
async fn upload(State(s): State<AppState>, h: HeaderMap, Json(v): Json<Value>) -> JsonResult {
    let token = required(&v, "token")?;
    let chat = required(&v, "chatId")?;
    let uid = access(&s, &h, token).await?;
    let files = v["files"]
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(|| Error::bad("缺少 files 参数"))?;
    if files.len() > 20 {
        return Err(Error::bad("单次最多上传 20 个文件"));
    }
    let owner = doc! {"userId":uid,"token":token};
    let project =
        s.db.collection::<Document>("projects")
            .find_one(owner.clone())
            .projection(doc! {"_id":1})
            .await?
            .is_some();
    let db = storage::store(false)?;
    let mut results = Vec::new();
    let mut changed = false;
    for f in files {
        let name = required(f, "name")?;
        let key = path::scoped(required(f, "storagePath")?, token, Some(chat))
            .map_err(|_| Error::bad(format!("文件 {name} 路径非法")))?;
        let mime = content_type(f["type"].as_str())?;
        let too_large = || Error::bad(format!("文件 {name} 超过 10MB 限制"));
        if f["size"].as_u64().unwrap_or_default() > LIMIT as u64 {
            return Err(too_large());
        }
        let object = db.get(&key).await.map_err(storage_error)?;
        if object.meta.size > LIMIT as u64 {
            return Err(too_large());
        }
        let bytes = object.bytes().await.map_err(storage_error)?;
        if bytes.len() > LIMIT {
            return Err(too_large());
        }
        let public = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("storagePath", key.as_ref())
            .append_pair("token", token)
            .append_pair("chatId", chat)
            .finish();
        let mut item = json!({
            "name":name,"type":mime,"size":bytes.len(),"lastModified":f["lastModified"].as_i64().unwrap_or_else(now),
            "storagePath":key.as_ref(),"publicUrl":format!("/api/core/chat/files/view?{public}"),
            "parse":{"status":"skipped","progress":100,"parser":"metadata","error":"上传文件自动 markdown 解析已关闭"},
        });
        if let Some(id) = f["id"].as_str() {
            item["id"] = json!(id)
        }
        results.push(item);
        if project {
            let dest = path::mirror(token, &key, name)?;
            let mime = if mime.eq_ignore_ascii_case(BINARY) {
                inferred(name)
            } else {
                mime
            };
            // Confirmed uploads remain usable even if the project mirror is temporarily offline.
            if save(&db, &dest, bytes, mime).await.is_ok() {
                changed = true
            } else {
                eprintln!("chat upload: workspace mirror write failed")
            }
        }
    }
    if changed && refresh_count(&s, &db, owner, token).await.is_err() {
        eprintln!("chat upload: file count update failed")
    }
    Ok(Json(json!({"files":results})))
}
