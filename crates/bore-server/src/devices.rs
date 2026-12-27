//! Outbound desktop connections. MongoDB stores pairing and permission records
//! using the original Web field names. Tickets and live connections are local
//! to the serving process and cannot survive a server restart.
use crate::{AppState, Error, auth};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD as B64, URL_SAFE_NO_PAD as URL64},
};
use futures_util::TryStreamExt;
use mongodb::{
    IndexModel,
    bson::{self, Bson, DateTime, Document, doc},
    options::IndexOptions,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::sync::OnceCell;
use uuid::Uuid;

mod desktop;
pub(crate) mod files;
mod grants;
mod identity;
mod project;
mod pty;
pub(crate) use pty::Pty;
mod runtime;
mod socket;
pub use grants::grant_project;
type Result<T> = std::result::Result<T, Error>;
type Response = Result<Json<Value>>;
const DEVICES: &str = "local_devices";
const PAIRS: &str = "local_device_pairings";
const INVITES: &str = "local_device_invites";
const GRANTS: &str = "local_device_grants";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/local-device/connect", get(socket::upgrade))
        .route("/api/core/localDevice/discovery", post(discovery))
        .route("/api/core/localDevice/connect", post(identity::connect))
        .route("/api/core/localDevice/pair", post(identity::pair))
        .route("/api/core/localDevice/invite", post(identity::invite))
        .route("/api/core/localDevice/manage", get(list).post(manage))
        .route("/api/core/localDevice/grant", post(grants::api))
        .route(
            "/api/core/localDevice/directories",
            post(grants::directories),
        )
        .layer(DefaultBodyLimit::max(32 * 1024))
}

fn now() -> i64 {
    DateTime::now().timestamp_millis()
}
fn id() -> String {
    Uuid::new_v4().to_string()
}
fn invalid() -> Error {
    Error::bad("invalid_request")
}
fn missing(code: &str) -> Error {
    Error::new(StatusCode::NOT_FOUND, code)
}
fn owner(user: &Document) -> Result<String> {
    match user.get("_id") {
        Some(Bson::ObjectId(oid)) => Ok(oid.to_hex()),
        Some(Bson::String(id)) if !id.is_empty() => Ok(id.clone()),
        _ => Err(Error::new(StatusCode::UNAUTHORIZED, "invalid_identity")),
    }
}
fn field<'a>(v: &'a Value, key: &str, max: usize) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.chars().count() <= max && !s.contains('\0'))
        .ok_or_else(invalid)
}
fn identifier(v: &Value, key: &str) -> Result<String> {
    let v = field(v, key, 128)?;
    if !v
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(invalid());
    }
    Ok(v.to_owned())
}
fn text<'a>(d: &'a Document, key: &str) -> Result<&'a str> {
    d.get_str(key)
        .map_err(|_| Error::bad("invalid_device_record"))
}
fn number(d: &Document, key: &str) -> Result<i64> {
    match d.get(key) {
        Some(Bson::Int64(n)) => Ok(*n),
        Some(Bson::Int32(n)) => Ok((*n).into()),
        Some(Bson::Double(x)) if x.is_finite() && x.fract() == 0. => Ok(*x as i64),
        _ => Err(Error::bad("invalid_device_record")),
    }
}
fn scope(user: &str, device: &str) -> Document {
    doc! {"teamId":user,"memberId":user,"deviceId":device,"revoked":false}
}
fn store(s: &AppState, name: &str) -> mongodb::Collection<Document> {
    s.db.collection(name)
}

async fn indexes(s: &AppState) -> Result<()> {
    static READY: OnceCell<()> = OnceCell::const_new();
    READY
        .get_or_try_init(|| async {
            for (name, keys, ttl) in [
                (DEVICES, doc! {"deviceId":1}, false),
                (PAIRS, doc! {"pairingId":1}, false),
                (GRANTS, doc! {"grantId":1}, false),
                (PAIRS, doc! {"expiresAt":1}, true),
                (GRANTS, doc! {"purgeAt":1}, true),
                (INVITES, doc! {"expiresAt":1}, true),
            ] {
                let mut options = IndexOptions::default();
                if ttl {
                    options.expire_after = Some(Duration::ZERO)
                } else {
                    options.unique = Some(true)
                }
                store(s, name)
                    .create_index(IndexModel::builder().keys(keys).options(options).build())
                    .await?;
            }
            for (name, keys) in [
                (DEVICES, doc! {"teamId":1,"memberId":1,"createdAt":-1}),
                (GRANTS, doc! {"teamId":1,"memberId":1,"appId":1,"chatId":1}),
            ] {
                store(s, name)
                    .create_index(IndexModel::builder().keys(keys).build())
                    .await?;
            }
            Ok::<(), Error>(())
        })
        .await?;
    Ok(())
}

fn header<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name)?.to_str().ok()
}
async fn discovery(h: HeaderMap) -> Response {
    let host = header(&h, "host").ok_or_else(invalid)?;
    if host.parse::<axum::http::uri::Authority>().is_err() || host.contains('@') {
        return Err(invalid());
    }
    let scheme = if header(&h, "x-forwarded-proto") == Some("https") {
        "wss"
    } else {
        "ws"
    };
    Ok(Json(
        json!({"available":true,"protocolVersion":1,"gatewayUrl":format!("{scheme}://{host}/local-device/connect")}),
    ))
}

async fn list(State(s): State<AppState>, h: HeaderMap) -> Response {
    let uid = owner(&auth::user(&s, &h).await?)?;
    list_for(&s, &uid).await
}
async fn list_for(s: &AppState, uid: &str) -> Response {
    let mut cursor = store(s, DEVICES)
        .find(doc! {"teamId":uid,"memberId":uid,"revoked":false})
        .sort(doc! {"createdAt":-1})
        .await?;
    let mut devices = vec![];
    while let Some(d) = cursor.try_next().await? {
        let device = text(&d, "deviceId")?;
        let peer = socket::peer(uid, device).ok();
        let mut item = json!({
            "deviceId": device, "name":text(&d,"name")?, "platform":text(&d,"platform")?,
            "fingerprint":text(&d,"fingerprint")?, "online":peer.is_some(),
            "browserSupported": peer.as_ref().is_some_and(|p|p.browser),
            "agentSupported":peer.as_ref().is_some_and(|p|p.agent),
            "createdAt":d.get_datetime("createdAt").ok().and_then(|t| t.try_to_rfc3339_string().ok()),
        });
        if let Ok(remark) = d.get_str("remark") {
            item["remark"] = json!(remark)
        }
        devices.push(item);
    }
    Ok(Json(json!({"devices":devices})))
}
async fn manage(State(s): State<AppState>, h: HeaderMap, Json(v): Json<Value>) -> Response {
    let uid = owner(&auth::user(&s, &h).await?)?;
    let action = field(&v, "action", 16)?;
    if action == "list" {
        return list_for(&s, &uid).await;
    }
    let device = identifier(&v, "deviceId")?;
    let update = match action {
        "rename" => {
            let name = field(&v, "name", 120)?.trim();
            if name.is_empty() {
                return Err(invalid());
            }
            doc! {"$set":{"name":name}}
        }
        "remark" => {
            doc! {"$set":{"remark":v["remark"].as_str().filter(|x|x.chars().count()<=32).ok_or_else(invalid)?.trim()}}
        }
        "revoke" => doc! {"$set":{"revoked":true},"$inc":{"version":1}},
        _ => return Err(invalid()),
    };
    if store(&s, DEVICES)
        .update_one(scope(&uid, &device), update.clone())
        .await?
        .matched_count
        == 0
    {
        return Err(missing("device_not_found"));
    }
    if action == "revoke" {
        socket::disconnect(&uid, &device);
        store(&s, GRANTS)
            .update_many(scope(&uid, &device), update)
            .await?;
    }
    Ok(Json(json!({"success":true})))
}
pub(crate) use desktop::Session as Desktop;
pub(crate) use runtime::{browser, desktop_session};
