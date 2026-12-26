//! The public HTTP listener owns session verification and device connections.
//! The page renderer and JS integration runtime listen only on loopback.
mod auth;
mod cloud;
mod devices;
mod files;
mod gateway;
mod hermes;
mod history;
mod library;
mod models;
mod operations;
mod plugins;
mod projects;
mod recall;
mod share;
mod skills;
mod storage;
mod views;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use mongodb::{
    Client, Database,
    bson::{Document, doc},
};
use serde_json::{Value, json};
use std::{env, path::PathBuf, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;

#[derive(Clone)]
pub struct AppState {
    pub db: Database,
    pub root: Arc<PathBuf>,
    pub secret: Arc<str>,
    pub http: reqwest::Client,
    internal: Arc<str>,
    proxy: reqwest::Client,
    cloud: cloud::Cloud,
}
#[derive(Debug)]
pub struct Error(StatusCode, String);
impl Error {
    pub fn new(code: StatusCode, message: impl Into<String>) -> Self {
        Self(code, message.into())
    }
    pub fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }
    pub fn internal(err: impl std::fmt::Display) -> Self {
        // Avoid logging request bodies, Mongo URLs, contact details or presigned URLs.
        let _ = err;
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "服务内部错误")
    }
    fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "未登录或凭证失效")
    }
    fn forbidden() -> Self {
        Self::new(StatusCode::FORBIDDEN, "无权访问")
    }
    fn missing() -> Self {
        Self::new(StatusCode::NOT_FOUND, "资源不存在")
    }
}
macro_rules! convert_error {($($t:ty),*)=>{$(
impl From<$t> for Error {fn from(e:$t)->Self{eprintln!("server: {}",stringify!($t));Self::internal(e)}}
)*}}
convert_error!(
    mongodb::error::Error,
    std::io::Error,
    serde_json::Error,
    reqwest::Error,
    mongodb::bson::ser::Error,
    object_store::Error
);
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
fn id(user: &Document) -> Result<String, Error> {
    Ok(user
        .get_object_id("_id")
        .map_err(|_| Error::unauthorized())?
        .to_hex())
}
fn param<'a>(value: &'a Value, key: &str) -> Result<&'a str, Error> {
    value[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| Error::bad(format!("缺少 {key}")))
}
fn check_internal(headers: &HeaderMap, s: &AppState) -> Result<(), Error> {
    let token = headers
        .get("x-bore-internal")
        .map(|h| h.as_bytes())
        .unwrap_or_default();
    if bool::from(s.internal.as_bytes().ct_eq(token)) {
        Ok(())
    } else {
        Err(Error::unauthorized())
    }
}
async fn device_rpc(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    check_internal(&h, &s)?;
    devices::dispatch(&s, body).await.map(Json)
}
async fn ready(State(s): State<AppState>) -> Result<Json<Value>, Error> {
    s.db.run_command(doc! {"ping":1}).await?;
    if env::var_os("BORE_MANAGED").is_some() {
        for url in [
            "http://127.0.0.1:3001/login",
            "http://127.0.0.1:3002/_bore/ready",
        ] {
            let r = s
                .proxy
                .get(url)
                .timeout(Duration::from_secs(4))
                .send()
                .await?;
            if !r.status().is_success() {
                return Err(Error::new(StatusCode::SERVICE_UNAVAILABLE, "starting"));
            }
        }
    }
    Ok(Json(
        json!({"ok":true,"runtime":"bore-server","hostProtocol":2}),
    ))
}
async fn fallback(State(s): State<AppState>, req: Request) -> Result<Response, Error> {
    let p = req.uri().path();
    if p.starts_with("/_bore") || p.starts_with("/internal") {
        return Err(Error::missing());
    }
    let api = p.starts_with("/api/");
    // Unknown public APIs must never reach a private service endpoint.
    if api
        && !matches!(
            p,
            "/api/agent/connector/test" | "/api/artifact-share" | "/api/code" | "/api/share"
        )
        && !["/api/library/connectors/", "/api/sites/", "/api/share/"]
            .iter()
            .any(|prefix| p.starts_with(prefix))
    {
        return Err(Error::missing());
    }
    gateway::forward(&s, req, api).await
}
fn public_api(state: AppState) -> Router {
    Router::new()
        .route("/health/ready", get(ready))
        .route("/_next/webpack-hmr", get(gateway::hot_reload))
        .merge(auth::routes())
        .merge(cloud::routes())
        .merge(projects::routes())
        .merge(history::routes())
        .merge(gateway::routes())
        .merge(devices::routes())
        .merge(models::routes())
        .merge(plugins::routes())
        .merge(skills::routes())
        .merge(share::routes())
        .merge(library::routes())
        .merge(files::routes())
        .merge(operations::routes())
        .fallback(fallback)
        .layer(DefaultBodyLimit::max(32 << 20))
        .layer(axum::middleware::map_response(
            |mut res: Response| async move {
                res.headers_mut()
                    .insert("x-bore-server", "rust".parse().unwrap());
                if res
                    .headers()
                    .get("content-type")
                    .is_some_and(|v| v.as_bytes().starts_with(b"application/json"))
                {
                    res.headers_mut()
                        .entry("cache-control")
                        .or_insert("private, no-store".parse().unwrap());
                }
                res
            },
        ))
        .with_state(state)
}
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mongo = Client::with_uri_str(env::var("MONGODB_URI")?).await?;
    let db = mongo
        .default_database()
        .unwrap_or_else(|| mongo.database("test"));
    db.run_command(doc! {"ping":1}).await?;
    auth::ensure_indexes(&db).await?;
    history::ensure_indexes(&db).await?;
    operations::ensure_indexes(&db).await?;
    let secret = env::var("JWT_SECRET")?;
    anyhow::ensure!(!secret.trim().is_empty(), "JWT_SECRET required");
    let internal = env::var("BORE_INTERNAL_TOKEN")?;
    anyhow::ensure!(internal.len() >= 32, "BORE_INTERNAL_TOKEN required");
    projects::prepare_directories(&db).await?;
    let client = || {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
    };
    let state = AppState {
        db,
        secret: secret.into(),
        internal: internal.into(),
        root: Arc::new(env::current_dir()?),
        http: client().build()?,
        proxy: client().no_proxy().no_gzip().build()?,
        cloud: cloud::Cloud::new()?,
    };
    let bind = env::var("BORE_LISTEN").unwrap_or_else(|_| "127.0.0.1:3000".into());
    let public = tokio::net::TcpListener::bind(&bind).await?;
    let private = tokio::net::TcpListener::bind("127.0.0.1:8093").await?;
    let bridge = Router::new()
        .route("/view/{name}", post(views::page))
        .route("/device", post(device_rpc))
        .route(
            "/recall",
            post(recall::search).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/model/chat/completions", post(gateway::model))
        .route("/sandbox/{action}", post(cloud::bridge))
        .layer(DefaultBodyLimit::max(144 << 20))
        .with_state(state.clone());
    let app = public_api(state);
    eprintln!("bore-server listening on {bind}");
    tokio::try_join!(async { axum::serve(public, app).await }, async {
        axum::serve(private, bridge).await
    })?;
    Ok(())
}
