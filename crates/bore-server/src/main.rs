//! The public HTTP listener owns session verification and device connections.
//! The renderer listens on loopback. The plugin adapter connects back to Rust.
mod auth;
mod catalog;
mod cloud;
mod connectors;
mod devices;
mod files;
mod gateway;
mod hermes;
mod history;
mod jobs;
mod library;
mod memory;
mod models;
mod operations;
mod planning;
mod plugins;
mod projects;
mod recall;
mod share;
mod side_chat;
mod skills;
mod storage;
mod supervisor;
mod tasks;
mod terminal;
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
async fn internal_user(s: &AppState, h: &HeaderMap) -> Result<Document, Error> {
    check_internal(h, s)?;
    let uid = h
        .get("x-bore-user")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(Error::unauthorized)?;
    auth::by_id(s, uid).await
}
async fn ready(State(s): State<AppState>) -> Result<Json<Value>, Error> {
    s.db.run_command(doc! {"ping":1}).await?;
    if supervisor::managed().is_some() || env::var_os("BORE_MANAGED").is_some() {
        let r = s
            .proxy
            .get("http://127.0.0.1:3001/login")
            .timeout(Duration::from_secs(4))
            .send()
            .await?;
        if !r.status().is_success() || gateway::worker::ready().await.is_err() {
            return Err(Error::new(StatusCode::SERVICE_UNAVAILABLE, "starting"));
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
    if p.starts_with("/api/") {
        return Err(Error::missing());
    }
    gateway::render(&s, req).await
}
fn public_api(state: AppState) -> Router {
    Router::new()
        .route("/health/ready", get(ready))
        .route("/_next/webpack-hmr", get(gateway::hot_reload))
        .merge(auth::routes())
        .merge(cloud::routes())
        .merge(projects::routes())
        .merge(connectors::routes())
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
fn main() -> anyhow::Result<()> {
    supervisor::init()?;
    run()
}

#[tokio::main]
async fn run() -> anyhow::Result<()> {
    let mongo = Client::with_uri_str(env::var("MONGODB_URI")?).await?;
    let db = mongo
        .default_database()
        .unwrap_or_else(|| mongo.database("test"));
    db.run_command(doc! {"ping":1}).await?;
    auth::ensure_indexes(&db).await?;
    history::ensure_indexes(&db).await?;
    tasks::ensure_indexes(&db).await?;
    operations::ensure_indexes(&db).await?;
    let secret = env::var("JWT_SECRET")?;
    anyhow::ensure!(!secret.trim().is_empty(), "JWT_SECRET required");
    let internal = match supervisor::managed() {
        Some(manager) => manager.internal.clone(),
        None => env::var("BORE_INTERNAL_TOKEN")?,
    };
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
    let bind = supervisor::address();
    let public = tokio::net::TcpListener::bind(&bind).await?;
    let private = tokio::net::TcpListener::bind("127.0.0.1:8093").await?;
    let bridge = Router::new()
        .route("/worker", get(gateway::worker::connect))
        .route("/view/{name}", post(views::page))
        .route(
            "/device",
            post(devices::rpc)
                .get(devices::connect)
                .layer(DefaultBodyLimit::max(128 << 10)),
        )
        .route("/site", post(share::tool))
        .route("/library", post(library::tool))
        .route(
            "/library/deliverables",
            post(library::deliverables).layer(DefaultBodyLimit::max(64 << 20)),
        )
        .route("/schedule", post(operations::schedules::draft))
        .route("/conversation", post(history::bridge))
        .route("/tasks", post(tasks::bridge))
        .route(
            "/memory",
            post(memory::handle).layer(DefaultBodyLimit::max(128 << 10)),
        )
        .route("/project", post(projects::bridge))
        .route(
            "/recall",
            post(recall::search).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/catalog",
            post(catalog::search).layer(DefaultBodyLimit::max(8 << 20)),
        )
        .route("/model/web-search", post(models::web_search))
        .route("/model/web-fetch", post(models::web_fetch))
        .route(
            "/mcp",
            post(plugins::mcp_tool).layer(DefaultBodyLimit::max(2 << 20)),
        )
        .route("/model/chat/completions", post(gateway::model))
        .route("/planning", post(planning::prepare))
        .route("/interaction", post(gateway::interaction))
        .route("/runtime", post(skills::runtime_config))
        .route("/sandbox/{action}", post(cloud::bridge))
        .layer(DefaultBodyLimit::max(144 << 20))
        .with_state(state.clone());
    jobs::start(&state);
    let app = public_api(state);
    eprintln!("bore-server listening on {bind}");
    supervisor::run(async move {
        tokio::try_join!(async { axum::serve(public, app).await }, async {
            axum::serve(private, bridge).await
        })?;
        Ok(())
    })
    .await
}
