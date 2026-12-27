//! Browser approval binds one device to one owned cloud project. Only hashes
//! of the one-time codes and the revocable CLI bearer ever reach Mongo.
use super::*;
use axum::extract::ConnectInfo;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::TryStreamExt;
use hmac::{Hmac, Mac};
use rand::{RngCore, rngs::OsRng};
use sha2::Sha256;
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{LazyLock, Mutex},
    time::Instant,
};
#[cfg(test)]
mod tests;

const TABLE: &str = "cli_sessions";
const LIFETIME: i64 = 600;
const INTERVAL: i64 = 3;
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
type Reply = Result<Json<Value>, Error>;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/cli/start", post(start))
        .route("/api/cli/approve", post(approve))
        .route("/api/cli/token", post(exchange))
        .route("/api/cli/me", get(me))
        .route("/api/cli/logout", post(logout))
        .route("/api/cli/sessions", get(sessions))
        .route("/api/cli/revoke", post(revoke))
        .layer(DefaultBodyLimit::max(4096))
        .route(
            "/api/cli/chat",
            post(chat).layer(DefaultBodyLimit::max(16 << 20)),
        )
}

pub(super) async fn ensure_indexes(db: &Database) -> mongodb::error::Result<()> {
    let mut indexes = vec![
        IndexModel::builder()
            .keys(doc! {"userId":1, "expiresAt":-1})
            .build(),
        IndexModel::builder()
            .keys(doc! {"expiresAt":1})
            .options(IndexOptions::builder().expire_after(Duration::ZERO).build())
            .build(),
    ];
    for key in ["userHash", "deviceHash", "tokenHash"] {
        indexes.push(
            IndexModel::builder()
                .keys(doc! {(key):1})
                .options(IndexOptions::builder().unique(true).sparse(true).build())
                .build(),
        );
    }
    db.collection::<Document>(TABLE)
        .create_indexes(indexes)
        .await?;
    Ok(())
}

fn grants(s: &AppState) -> Collection<Document> {
    s.db.collection(TABLE)
}

pub(super) fn epoch(user: &Document) -> &str {
    user.get_str("cliEpoch").unwrap_or_default()
}

fn digest(key: &str, code: &str) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("HMAC accepts any key length");
    mac.update(b"bore-cli-v1\0");
    mac.update(code.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

fn random(prefix: &str) -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    format!("{prefix}{}", URL_SAFE_NO_PAD.encode(bytes))
}

fn user_code() -> String {
    let mut bytes = [0u8; 10];
    OsRng.fill_bytes(&mut bytes);
    bytes
        .into_iter()
        .map(|b| ALPHABET[(b & 31) as usize] as char)
        .collect()
}

fn normalize(raw: &str) -> Result<String, Error> {
    let code: String = raw
        .chars()
        .filter(|c| !matches!(c, ' ' | '-'))
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if code.len() != 10 || !code.bytes().all(|b| ALPHABET.contains(&b)) {
        return Err(invalid());
    }
    Ok(code)
}

fn invalid() -> Error {
    Error::bad("授权码无效、已使用或已过期")
}

fn throttled() -> Error {
    Error::new(StatusCode::TOO_MANY_REQUESTS, "请求过于频繁，请稍后重试")
}

// Bound unauthenticated traffic by the socket peer, never by a caller-set
// forwarding header. Approval attempts also have a per-account budget.
fn limit(action: &'static str, key: String, max: u32) -> Result<(), Error> {
    type Rates = HashMap<(&'static str, String), (Instant, u32)>;
    static RATES: LazyLock<Mutex<Rates>> = LazyLock::new(Default::default);
    let mut rates = RATES.lock().unwrap();
    let now = Instant::now();
    if rates.len() >= 4096 {
        rates.retain(|_, (until, _)| *until > now);
        if rates.len() >= 8192 {
            return Err(throttled());
        }
    }
    let slot = rates.entry((action, key)).or_insert((now, 0));
    if slot.0 <= now {
        *slot = (now + Duration::from_secs(60), 0);
    }
    if slot.1 >= max {
        return Err(throttled());
    }
    slot.1 += 1;
    Ok(())
}

fn expires(seconds: i64) -> DateTime {
    DateTime::from_millis((chrono::Utc::now().timestamp() + seconds) * 1000)
}

fn expiry(row: &Document) -> Result<i64, Error> {
    Ok(row
        .get_datetime("expiresAt")
        .map_err(Error::internal)?
        .timestamp_millis()
        / 1000)
}

fn cloud_projects(uid: &str) -> Document {
    doc! {"userId":uid, "workspace.kind":"remote-vm"}
}

async fn project(s: &AppState, uid: &str, token: &str) -> Result<String, Error> {
    let mut filter = cloud_projects(uid);
    filter.insert("token", token);
    let row =
        s.db.collection::<Document>("projects")
            .find_one(filter)
            .projection(doc! {"name":1})
            .await?
            .ok_or_else(Error::forbidden)?;
    Ok(row.get_str("name").map_err(Error::internal)?.to_owned())
}

async fn start(State(s): State<AppState>, ConnectInfo(addr): ConnectInfo<SocketAddr>) -> Reply {
    limit("start", addr.ip().to_string(), 30)?;
    let device = random("bore_device_");
    let code = user_code();
    grants(&s)
        .insert_one(doc! {
            "deviceHash":digest(&s.secret,&device), "userHash":digest(&s.secret,&code),
            "expiresAt":expires(LIFETIME)
        })
        .await?;
    Ok(Json(
        json!({"deviceCode":device,"userCode":code,"expiresIn":LIFETIME,"interval":INTERVAL}),
    ))
}

async fn approve(State(s): State<AppState>, h: HeaderMap, Json(body): Json<Value>) -> Reply {
    let claims = claims(&s.secret, &h)?;
    let uid = claims.sub;
    limit("approve", uid.clone(), 10)?;
    let account = by_id(&s, &uid).await?;
    if epoch(&account) != claims.cli_epoch {
        return Err(Error::new(
            StatusCode::UNAUTHORIZED,
            "密码已修改，请重新登录后授权",
        ));
    }
    let code = normalize(param(&body, "userCode")?)?;
    let token = param(&body, "projectToken")?;
    project(&s, &uid, token).await?;
    let result = grants(&s)
        .update_one(
            doc! {"userHash":digest(&s.secret,&code),"expiresAt":{"$gt":DateTime::now()}},
            doc! {
                "$set":{"userId":uid,"epoch":claims.cli_epoch,"projectToken":token},
                "$unset":{"userHash":""}
            },
        )
        .await?;
    if result.matched_count != 1 {
        return Err(invalid());
    }
    Ok(Json(json!({"ok":true})))
}

struct Grant {
    user: Document,
    token: String,
    info: Value,
}

async fn resolve(s: &AppState, row: &Document) -> Result<Grant, Error> {
    let uid = row.get_str("userId").map_err(Error::internal)?;
    let user = by_id(s, uid).await?;
    if row.get_str("epoch") != Ok(epoch(&user)) {
        return Err(Error::unauthorized());
    }
    let token = row
        .get_str("projectToken")
        .map_err(Error::internal)?
        .to_owned();
    let project = project(s, uid, &token).await?;
    let username = user.get_str("username").map_err(Error::internal)?;
    let info = json!({"username":username,"project":project,"expiresAt":expiry(row)?});
    Ok(Grant { user, token, info })
}

async fn exchange(
    State(s): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<Value>,
) -> Reply {
    limit("poll", addr.ip().to_string(), 240)?;
    let device = param(&body, "deviceCode")?;
    let hash = digest(&s.secret, device);
    let db = grants(&s);
    let row = db
        .find_one(doc! {"deviceHash":&hash,"expiresAt":{"$gt":DateTime::now()}})
        .await?
        .ok_or_else(invalid)?;
    if !row.contains_key("userId") {
        limit("pending", hash, 24)?;
        return Ok(Json(json!({"pending":true})));
    }
    let mut grant = resolve(&s, &row).await?;
    let token = random("bore_cli_");
    let until = expires(TTL);
    // The same document becomes a session. Of all concurrent pollers exactly
    // one can replace the device hash, and revocation cannot be undone.
    let key = row.get_object_id("_id").map_err(Error::internal)?;
    let result = db
        .update_one(
            doc! {"_id":key, "deviceHash":hash,"expiresAt":{"$gt":DateTime::now()}},
            doc! {
                "$set":{"tokenHash":digest(&s.secret,&token),"expiresAt":until},
                "$unset":{"deviceHash":""}
            },
        )
        .await?;
    if result.matched_count != 1 {
        return Err(invalid());
    }
    grant.info["token"] = json!(token);
    grant.info["expiresAt"] = json!(until.timestamp_millis() / 1000);
    Ok(Json(grant.info))
}

fn bearer(s: &AppState, h: &HeaderMap) -> Result<Document, Error> {
    let token = h
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| v.starts_with("bore_cli_"))
        .ok_or_else(Error::unauthorized)?;
    Ok(doc! {"tokenHash":digest(&s.secret,token),"expiresAt":{"$gt":DateTime::now()}})
}

async fn authenticate(s: &AppState, h: &HeaderMap) -> Result<Grant, Error> {
    let row = grants(s)
        .find_one(bearer(s, h)?)
        .await?
        .ok_or_else(Error::unauthorized)?;
    resolve(s, &row).await
}

async fn me(State(s): State<AppState>, h: HeaderMap) -> Reply {
    Ok(Json(authenticate(&s, &h).await?.info))
}

async fn logout(State(s): State<AppState>, h: HeaderMap) -> Reply {
    if grants(&s).delete_one(bearer(&s, &h)?).await?.deleted_count != 1 {
        return Err(Error::unauthorized());
    }
    Ok(Json(json!({"ok":true})))
}

async fn sessions(State(s): State<AppState>, h: HeaderMap) -> Reply {
    let account = user(&s, &h).await?;
    let uid = id(&account)?;
    let mut cursor =
        s.db.collection::<Document>("projects")
            .find(cloud_projects(&uid))
            .projection(doc! {"token":1,"name":1})
            .sort(doc! {"updatedAt":-1})
            .await?;
    let mut projects = vec![];
    let mut names = HashMap::new();
    while let Some(row) = cursor.try_next().await? {
        let token = row.get_str("token").map_err(Error::internal)?.to_owned();
        let name = row.get_str("name").map_err(Error::internal)?.to_owned();
        projects.push(json!({"token":token,"name":name}));
        names.insert(token, name);
    }
    let mut cursor = grants(&s)
        .find(doc! {"userId":uid,"epoch":epoch(&account),"expiresAt":{"$gt":DateTime::now()}})
        .projection(doc! {"projectToken":1,"expiresAt":1,"tokenHash":1})
        .sort(doc! {"expiresAt":-1})
        .await?;
    let mut sessions = vec![];
    while let Some(row) = cursor.try_next().await? {
        if let Some(project) = names.get(row.get_str("projectToken").map_err(Error::internal)?) {
            sessions.push(json!({
                "id":id(&row)?,"project":project,"expiresAt":expiry(&row)?,
                "pending":!row.contains_key("tokenHash")
            }));
        }
    }
    Ok(Json(json!({"projects":projects,"sessions":sessions})))
}

async fn revoke(State(s): State<AppState>, h: HeaderMap, Json(body): Json<Value>) -> Reply {
    let uid = id(&user(&s, &h).await?)?;
    let key = ObjectId::parse_str(param(&body, "id")?).map_err(|_| Error::missing())?;
    if grants(&s)
        .delete_one(doc! {"_id":key,"userId":uid})
        .await?
        .deleted_count
        != 1
    {
        return Err(Error::missing());
    }
    Ok(Json(json!({"ok":true})))
}

async fn chat(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, Error> {
    let grant = authenticate(&s, &h).await?;
    if h.contains_key("x-project-token") {
        return Err(Error::bad("项目由 CLI 授权绑定"));
    }
    limit("chat", id(&grant.user)?, 60)?;
    gateway::stateless(s, grant.user, grant.token, &h, body, gateway::Protocol::Cli).await
}
