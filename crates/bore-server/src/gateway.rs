//! Public API boundary. Native routes own authentication and access checks.
//! The extension process connects to Rust to receive turns for TypeScript plugins.
use super::*;
use axum::{
    body::{Body, to_bytes},
    http::{Method, Uri, header},
    routing::any,
};
use std::collections::BTreeSet;
mod completion;
mod connector;
mod runs;
pub(crate) mod worker;
pub(crate) use runs::interaction;
mod web_preview;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/chat/completions",
            any(async || {
                (
                    StatusCode::GONE,
                    [
                        ("x-aistudio-deprecated", "true"),
                        ("x-aistudio-replacement", "/api/v2/chat/completions"),
                    ],
                    Json(json!({"error":"Use /api/v2/chat/completions."})),
                )
            }),
        )
        .route("/api/agent/connector/test", post(connector::test))
        .route("/api/v1/models", get(models_list))
        .route("/api/v1/chat/completions", post(conversation))
        .route("/api/v2/chat/completions", post(conversation))
        .route("/api/v2/chat/side-completions", post(conversation))
        .route(
            "/api/core/sandbox/terminal",
            post(terminal::handle).layer(DefaultBodyLimit::max(96 << 10)),
        )
        .route(
            "/api/core/web-preview",
            post(web_preview::policy).layer(DefaultBodyLimit::max(8192)),
        )
        .route("/api/v2/chat/stop", post(conversation))
        .route("/api/v2/chat/resolve-interaction", post(conversation))
        .route("/api/v2/chat/pending-interactions", get(conversation))
        .route("/v1/{*path}", any(hermes))
        .route("/api/sessions", any(hermes))
        .route("/api/sessions/{*path}", any(hermes))
        .route("/api/jobs", any(hermes))
        .route("/api/jobs/{*path}", any(hermes))
        .route("/api/model/options", any(hermes))
        .route("/health", any(hermes))
        .route("/health/detailed", any(hermes))
}
fn strip_hop(headers: &mut HeaderMap) {
    for name in [
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "transfer-encoding",
        "te",
        "trailer",
        "upgrade",
        "x-bore-internal",
        "x-bore-user",
        "x-bore-page",
        "x-middleware-subrequest",
    ] {
        headers.remove(name);
    }
}
pub fn stream(r: reqwest::Response) -> Response {
    let mut headers = r.headers().clone();
    strip_hop(&mut headers);
    let status = r.status();
    let mut response = Response::new(Body::from_stream(r.bytes_stream()));
    *response.headers_mut() = headers;
    *response.status_mut() = status;
    response
}
fn query(uri: &Uri, key: &str) -> Option<String> {
    url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}
async fn conversation(State(s): State<AppState>, req: Request) -> Result<Response, Error> {
    let (parts, data) = req.into_parts();
    let hermes = matches!(
        parts.uri.path(),
        "/api/v1/chat/completions" | "/v1/chat/completions"
    );
    if hermes
        && !parts
            .headers
            .get(header::AUTHORIZATION)
            .is_some_and(|v| v.as_bytes().starts_with(b"Bearer "))
    {
        return Err(Error::unauthorized());
    }
    let u = auth::user(&s, &parts.headers).await?;
    let uid = id(&u)?;
    let side = parts.uri.path() == "/api/v2/chat/side-completions";
    let bytes = to_bytes(data, if side { 2 << 20 } else { 16 << 20 })
        .await
        .map_err(|_| Error::new(StatusCode::PAYLOAD_TOO_LARGE, "请求过大"))?;
    let mut b: Value = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&bytes).map_err(|_| Error::bad("JSON 格式无效"))?
    };
    let header = parts
        .headers
        .get("x-project-token")
        .and_then(|x| x.to_str().ok());
    let url_token = query(&parts.uri, "token");
    let token = header
        .or_else(|| b.get("token").and_then(Value::as_str))
        .or(url_token.as_deref())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::bad("缺少项目或技能 token"))?;
    if [header, b["token"].as_str(), url_token.as_deref()]
        .into_iter()
        .flatten()
        .any(|t| t != token)
    {
        return Err(Error::bad("项目标识不一致"));
    }
    let kind = projects::kind(&s, &uid, token).await?;
    if side {
        return side_chat::handle(s, u, token, &b).await;
    }
    let token = token.to_owned();
    let path = parts.uri.path();
    if !hermes && path != "/api/v2/chat/completions" {
        let chat = query(&parts.uri, "chatId")
            .or_else(|| query(&parts.uri, "conversationId"))
            .or_else(|| {
                b["chatId"]
                    .as_str()
                    .or_else(|| b["conversationId"].as_str())
                    .map(str::to_owned)
            })
            .filter(|v| !v.is_empty())
            .ok_or_else(|| Error::bad("缺少 chatId"))?;
        return runs::control(
            &s,
            &u,
            runs::Scope {
                user: uid,
                token,
                chat,
            },
            path,
            &b,
        )
        .await;
    }
    let chat = if hermes {
        if let Err(e) = completion::validate(&mut b, &parts.headers) {
            return Ok(e);
        }
        history::new_id()
    } else {
        if b["stream"] == false {
            return Err(Error::bad("v2 chat requires stream=true"));
        }
        b["conversation_id"]
            .as_str()
            .or_else(|| b["conversationId"].as_str())
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{kind}-{token}"))
    };
    let profile = models::profile(&s, &u, &b).await?;
    let run = runs::Run::start(runs::Scope {
        user: uid,
        token,
        chat,
    });
    worker::execute(run, b, hermes, profile).await
}
pub async fn render(s: &AppState, req: Request) -> Result<Response, Error> {
    let (mut parts, body) = req.into_parts();
    let path = parts
        .uri
        .path_and_query()
        .map(|v| v.as_str())
        .unwrap_or("/");
    if path.starts_with("//") || path.starts_with("/_bore/") || path.contains('\\') {
        return Err(Error::missing());
    }
    strip_hop(&mut parts.headers);
    let url =
        url::Url::parse(&format!("http://127.0.0.1:3001{path}")).map_err(|_| Error::missing())?;
    if url.path() != parts.uri.path() {
        return Err(Error::missing());
    }
    let mut upstream = s
        .proxy
        .request(parts.method.clone(), url)
        .headers(parts.headers);
    if parts.method != Method::GET && parts.method != Method::HEAD {
        upstream = upstream.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }
    upstream
        .send()
        .await
        .map(stream)
        .map_err(|_| Error::new(StatusCode::BAD_GATEWAY, "服务正在启动，请稍后重试"))
}
pub async fn model(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, Error> {
    check_internal(&h, &s)?;
    let uid = h
        .get("x-bore-user")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(Error::unauthorized)?;
    let owner = auth::by_id(&s, uid).await?;
    let channel = h
        .get("x-bore-channel")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let upstream = models::relay(&s, &owner, body, channel).await?;
    let mut response = stream(upstream);
    // Provider headers (especially cookies) do not belong to the workspace origin.
    let content = response.headers().get(header::CONTENT_TYPE).cloned();
    response.headers_mut().clear();
    if let Some(value) = content {
        response.headers_mut().insert(header::CONTENT_TYPE, value);
    }
    Ok(response)
}
async fn models_list(State(s): State<AppState>, h: HeaderMap) -> Result<Json<Value>, Error> {
    let owner = auth::user(&s, &h).await?;
    let catalog = models::catalog(&s, &owner, "").await;
    let mut ids = BTreeSet::new();
    for row in catalog["models"].as_array().into_iter().flatten() {
        if let Some(k) = row["id"].as_str() {
            ids.insert(k);
        }
    }
    if let Ok(profiles) = owner.get_array("customModels") {
        for item in profiles {
            if let Some(name) = item.as_document().and_then(|d| d.get_str("id").ok()) {
                ids.insert(name);
            }
        }
    }
    Ok(Json(
        json!({"object":"list","data":ids.into_iter().map(|id|json!({"id":id,"object":"model","created":0,"owned_by":"bore"})).collect::<Vec<_>>()}),
    ))
}
async fn hermes(State(s): State<AppState>, req: Request) -> Result<Response, Error> {
    if env::var("HERMES_API_ORIGIN").unwrap_or_default().is_empty() {
        return match (req.method(), req.uri().path()) {
            (&Method::GET, "/v1/models") => Ok(models_list(State(s), req.headers().clone())
                .await?
                .into_response()),
            (&Method::POST, "/v1/chat/completions") => conversation(State(s), req).await,
            (&Method::GET, "/health") => ready(State(s)).await.map(IntoResponse::into_response),
            _ => Err(Error::missing()),
        };
    }
    crate::hermes::proxy(&s, req).await
}

// The only UI upgrade is the development renderer's refresh connection.
// A byte tunnel keeps the negotiated WebSocket subprotocol and frame ordering.
pub async fn hot_reload(State(s): State<AppState>, mut req: Request) -> Result<Response, Error> {
    if env::var("NODE_ENV").as_deref() != Ok("development")
        || !req
            .headers()
            .get(header::UPGRADE)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
    {
        return Err(Error::missing());
    }
    let client = hyper::upgrade::on(&mut req);
    let query = req.uri().query().unwrap_or_default();
    let mut h = req.headers().clone();
    strip_hop(&mut h);
    h.remove(header::COOKIE);
    h.remove(header::AUTHORIZATION);
    let server = s
        .proxy
        .get(format!("http://127.0.0.1:3001/_next/webpack-hmr?{query}"))
        .headers(h)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, "websocket")
        .send()
        .await?;
    if server.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Ok(stream(server));
    }
    let mut response = Response::new(Body::empty());
    *response.headers_mut() = server.headers().clone();
    *response.status_mut() = server.status();
    tokio::spawn(async move {
        if let (Ok(socket), Ok(mut upstream)) = tokio::join!(client, server.upgrade()) {
            let mut downstream = hyper_util::rt::TokioIo::new(socket);
            let _ = tokio::io::copy_bidirectional(&mut upstream, &mut downstream).await;
        }
    });
    Ok(response)
}
