//! Private library. All persistent references are owner-scoped. A share grants
//! access only to the specific live resource checked in the current request.
mod content;
mod deliverables;
mod tools;
pub(crate) use deliverables::deliverables;
pub(crate) use tools::tool;
pub(crate) mod files;
mod pages;
mod trash;
pub(crate) use trash::expire;
pub(crate) mod sites;
mod spaces;

use crate::{AppState, Error, auth, id, param, storage};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::TryStreamExt;
use mongodb::{
    Collection,
    bson::{self, Bson, Document, doc, oid::ObjectId},
    options::ReturnDocument,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

type Params = HashMap<String, String>;
type Reply = Result<Response, Error>;
const PAGES: &str = "library_pages";
const SETTINGS: &str = "library_file_settings";
const RESTORES: &str = "library_restored_versions";
const FOLDERS: [&str; 2] = ["文件夹", "资料空间"];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/library",
            get(library).post(library).patch(library).delete(library),
        )
        .route(
            "/api/library/pages",
            get(pages::handle).post(pages::create).patch(pages::handle),
        )
        .route(
            "/api/library/files",
            get(files::download).post(files::upload),
        )
        .route("/api/library/templates", get(templates).delete(templates))
        .route("/api/library/recipient", get(spaces::recipient))
        .route(
            "/api/library/space-share",
            get(spaces::handle).patch(spaces::handle),
        )
        .route(
            "/api/library/sites",
            get(sites::handle)
                .patch(sites::handle)
                .delete(sites::handle),
        )
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
fn instant(d: &Document, key: &str) -> String {
    if let Ok(s) = d.get_str(key) {
        return s.into();
    }
    let timestamp = d
        .get_datetime(key)
        .copied()
        .ok()
        .or_else(|| d.get_object_id("_id").ok().map(|o| o.timestamp()));
    timestamp
        .and_then(|t| chrono::DateTime::from_timestamp_millis(t.timestamp_millis()))
        .map(|v| v.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}
fn col(state: &AppState, name: &str) -> Collection<Document> {
    state.db.collection(name)
}
fn display(d: &Document) -> &str {
    d.get_str("displayName")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| d.get_str("username").ok())
        .unwrap_or_default()
}
fn digest(value: Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}
pub(crate) fn hex_id(s: &str, size: usize) -> bool {
    s.len() == size
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn invalid() -> Error {
    Error::bad("无效的资料库请求")
}
fn conflict() -> Error {
    Error::new(StatusCode::CONFLICT, "资料内容已变化，请刷新后重试")
}
fn object(s: &str) -> Result<ObjectId, Error> {
    if !hex_id(s, 24) {
        return Err(invalid());
    }
    ObjectId::parse_str(s).map_err(|_| invalid())
}
fn string<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}
fn bounded(s: &str, n: usize) -> bool {
    s.encode_utf16().count() <= n
}
fn name(s: &str, limit: usize) -> Result<&str, Error> {
    let s = s.trim();
    if s.is_empty() || !bounded(s, limit) {
        return Err(invalid());
    }
    Ok(s)
}
fn parse(bytes: &Bytes) -> Result<Value, Error> {
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(bytes).map_err(|_| invalid())
}
fn strict(v: &Value, allowed: &[&str]) -> Result<(), Error> {
    let obj = v.as_object().ok_or_else(invalid)?;
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(invalid());
    }
    Ok(())
}
fn copy_fields(out: &mut Value, input: &Value, keys: &[&str]) {
    for key in keys {
        if let Some(v) = input.get(*key) {
            out[*key] = v.clone()
        }
    }
}
pub(crate) fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}
async fn library(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<Params>,
    method: Method,
    bytes: Bytes,
) -> Reply {
    let user = auth::user(&s, &headers).await?;
    let owner = id(&user)?;
    let settings = col(&s, SETTINGS);
    if method == Method::DELETE {
        let key = q.get("id").ok_or_else(invalid)?;
        return pages::purge(&s, &owner, key).await;
    }
    let v = parse(&bytes)?;
    if method == Method::PATCH {
        let key = param(&v, "id")?;
        if !hex_id(key, 64) {
            return Err(invalid());
        }
        let patch = &v["changes"];
        strict(
            patch,
            &["name", "folderId", "favorite", "deleted", "pinned"],
        )?;
        let updates = pages::patch_fields(&s, &owner, patch, &now()).await?;
        settings
            .update_one(
                doc! {"_id":format!("{owner}/{key}"),"owner":&owner},
                updates,
            )
            .upsert(true)
            .await?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    if method == Method::POST && q.get("action").map(String::as_str) != Some("restore-version") {
        let ids: Vec<_> = if let Some(key) = v["openedId"].as_str() {
            vec![key]
        } else {
            v["openedIds"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .map(|v| v.as_str().unwrap_or_default())
                .collect()
        };
        if ids.is_empty() || ids.len() > 100 || ids.iter().any(|s| !valid_key(s)) {
            return Err(invalid());
        }
        let opened = now();
        futures_util::stream::iter(
            ids.into_iter()
                .collect::<HashSet<_>>()
                .into_iter()
                .map(Ok::<_, mongodb::error::Error>),
        )
        .try_for_each_concurrent(8, |key| {
            let query = doc! {"_id":format!("{owner}/{key}"),"owner":&owner};
            let update = settings
                .update_one(query, doc! {"$max":{"openedAt":&opened}})
                .upsert(true);
            async move {
                update.await?;
                Ok(())
            }
        })
        .await?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let rows = content::list(&s, &owner, display(&user)).await?;
    if method == Method::POST {
        return files::restore(&s, &owner, &v, &rows).await;
    }
    Ok(Json(rows).into_response())
}

async fn templates(
    State(s): State<AppState>,
    headers: HeaderMap,
    method: Method,
    bytes: Bytes,
) -> Reply {
    let owner = id(&auth::user(&s, &headers).await?)?;
    let settings = col(&s, "library_template_preferences");
    let filter = doc! {"_id":owner};
    if method == Method::DELETE {
        let v = parse(&bytes)?;
        let title = param(&v, "name")?;
        if !matches!(
            title,
            "Analytics Dashboard"
                | "Financial Budget"
                | "Operating Calendar"
                | "Project Tracker"
                | "Sales Pipeline"
                | "Three-Statement Forecast"
        ) {
            return Err(invalid());
        }
        settings
            .update_one(filter, doc! {"$addToSet":{"removed":title}})
            .upsert(true)
            .await?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let prefs = settings.find_one(filter).await?.unwrap_or_default();
    Ok(Json(json!(
        prefs.get_array("removed").map(Vec::as_slice).unwrap_or(&[])
    ))
    .into_response())
}

#[cfg(test)]
mod mongo;
