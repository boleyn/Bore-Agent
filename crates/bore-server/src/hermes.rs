//! Native Hermes passthrough accepts only the documented API paths. It has a
//! separate credential and never forwards the Bore user session or cookies.
use crate::{AppState, Error, gateway};
use axum::{
    body::to_bytes,
    extract::Request,
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::env;
use subtle::ConstantTimeEq;
use url::Url;

fn methods(path: &str) -> &'static [&'static str] {
    let Some(path) = path.strip_prefix('/') else {
        return &[];
    };
    let parts = path.split('/').collect::<Vec<_>>();
    if parts.iter().any(|part| {
        part.is_empty()
            || part.starts_with('.')
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-' | b'.'))
    }) {
        return &[];
    }
    match parts.as_slice() {
        ["v1", "models" | "capabilities" | "skills" | "toolsets"]
        | ["v1", "runs", _]
        | ["v1", "runs", _, "events"]
        | ["api", "sessions", _, "messages"]
        | ["api", "model", "options"]
        | ["health"]
        | ["health", "detailed"] => &["GET"],
        ["v1", "chat", "completions"]
        | ["v1", "responses" | "runs"]
        | [
            "v1",
            "runs",
            _,
            "stop" | "approval" | "clarify" | "resolve-unknown",
        ]
        | ["api", "sessions", _, "fork" | "chat"]
        | ["api", "sessions", _, "chat", "stream"]
        | ["api", "jobs", _, "pause" | "resume" | "run"] => &["POST"],
        ["v1", "responses", _] => &["GET", "DELETE"],
        ["api", "sessions" | "jobs"] => &["GET", "POST"],
        ["api", "sessions" | "jobs", _] => &["GET", "PATCH", "DELETE"],
        _ => &[],
    }
}
fn origin(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
    (url.path() == "/"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && (url.scheme() == "https" || local && url.scheme() == "http"))
        .then_some(url)
}

pub async fn proxy(s: &AppState, req: Request) -> Result<Response, Error> {
    forward(
        &s.http,
        req,
        &env::var("HERMES_API_ORIGIN").unwrap_or_default(),
        env::var("HERMES_API_KEY").unwrap_or_default().trim(),
    )
    .await
}
async fn forward(
    client: &reqwest::Client,
    req: Request,
    base: &str,
    key: &str,
) -> Result<Response, Error> {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path();
    let allowed = methods(path);
    if allowed.is_empty() {
        return Err(Error::missing());
    }
    if !allowed.contains(&parts.method.as_str()) {
        return Ok((
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, allowed.join(", "))],
        )
            .into_response());
    }
    let mut url = origin(base).filter(|_| !key.is_empty()).ok_or_else(|| {
        Error::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Hermes gateway is not configured",
        )
    })?;
    let auth = parts
        .headers
        .get(header::AUTHORIZATION)
        .map(|v| v.as_bytes())
        .unwrap_or_default();
    if !bool::from(auth.ct_eq(format!("Bearer {key}").as_bytes())) {
        return Err(Error::new(
            StatusCode::UNAUTHORIZED,
            "Invalid Hermes credential",
        ));
    }
    url.set_path(path);
    if let Some(query) = parts.uri.query() {
        url.query_pairs_mut().extend_pairs(
            url::form_urlencoded::parse(query.as_bytes()).filter(|(k, _)| k != "route"),
        );
    }
    let mut request = client
        .request(parts.method.clone(), url)
        .bearer_auth(key)
        .header(header::CONTENT_TYPE, "application/json");
    for name in [
        "accept",
        "x-hermes-session-id",
        "x-hermes-session-key",
        "idempotency-key",
        "last-event-id",
    ] {
        if let Some(v) = parts.headers.get(name) {
            request = request.header(name, v);
        }
    }
    if parts.method != Method::GET {
        let bytes = to_bytes(body, 16 << 20)
            .await
            .map_err(|_| Error::new(StatusCode::PAYLOAD_TOO_LARGE, "请求过大"))?;
        if !bytes.is_empty() {
            serde_json::from_slice::<serde_json::Value>(&bytes)
                .map_err(|_| Error::bad("JSON 格式无效"))?;
            request = request.body(bytes);
        }
    }
    let unavailable = || Error::new(StatusCode::BAD_GATEWAY, "Hermes gateway unavailable");
    let upstream = request.send().await.map_err(|_| unavailable())?;
    if upstream.status().is_redirection() {
        return Err(unavailable());
    }
    let mut result = gateway::stream(upstream);
    let headers = std::mem::take(result.headers_mut());
    for name in [
        "content-type",
        "x-hermes-session-id",
        "x-hermes-session-key",
        "idempotency-replayed",
        "x-request-id",
        "retry-after",
        "allow",
    ] {
        if let Some(v) = headers.get(name) {
            result.headers_mut().insert(name, v.clone());
        }
    }
    result.headers_mut().insert(
        header::CACHE_CONTROL,
        "private, no-store, no-transform".parse().unwrap(),
    );
    result
        .headers_mut()
        .insert("x-accel-buffering", "no".parse().unwrap());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, http::HeaderMap, routing::get};

    #[test]
    fn origin_requires_tls_or_loopback_without_url_credentials() {
        assert!(origin("http://127.0.0.1:8642/").is_some());
        assert!(origin("https://agent.example.org").is_some());
        for base in [
            "http://example.org",
            "https://a:b@example.org",
            "https://example.org/v1",
            "https://example.org/?key=secret",
            "file:///tmp/run",
        ] {
            assert!(origin(base).is_none());
        }
    }
    #[test]
    fn endpoints_restrict_methods_and_reject_path_injection() {
        assert_eq!(methods("/v1/responses"), ["POST"]);
        assert_eq!(methods("/v1/responses/resp_1"), ["GET", "DELETE"]);
        assert_eq!(methods("/v1/runs/run_1/events"), ["GET"]);
        assert_eq!(methods("/v1/runs/run_1/approval"), ["POST"]);
        assert_eq!(methods("/api/sessions/test/chat/stream"), ["POST"]);
        assert_eq!(methods("/api/jobs/job-2"), ["GET", "PATCH", "DELETE"]);
        for value in ["..", ".", "a/b", "a?b", "%2e%2e", "a#b", ""] {
            assert!(methods(&format!("/v1/responses/{value}")).is_empty());
        }
        assert!(methods("/api/config").is_empty());
    }
    #[tokio::test]
    async fn only_selected_headers_and_query_are_relayed_for_sse() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", server.local_addr().unwrap());
        let app = Router::new().route(
            "/v1/runs/test/events",
            get(|h: HeaderMap, uri: axum::http::Uri| async move {
                assert_eq!(h["authorization"], "Bearer fixture");
                assert!(h.get("cookie").is_none());
                assert_eq!(h["last-event-id"], "17");
                assert_eq!(uri.query(), Some("x=1&x=2"));
                (
                    [
                        ("content-type", "text/event-stream"),
                        ("set-cookie", "no"),
                        ("x-hermes-session-id", "session"),
                    ],
                    "data: ready\n\n",
                )
            }),
        );
        let task = tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
        let request = || {
            Request::builder()
                .uri("/v1/runs/test/events?x=1&route=bad&x=2")
                .header("authorization", "Bearer fixture")
                .header("cookie", "private")
                .header("last-event-id", "17")
                .body(Body::empty())
                .unwrap()
        };
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .unwrap();
        assert!(matches!(
            forward(&client, request(), &base, "other").await,
            Err(Error(StatusCode::UNAUTHORIZED, _))
        ));
        let result = forward(&client, request(), &base, "fixture").await.unwrap();
        assert_eq!(result.headers()["x-hermes-session-id"], "session");
        assert_eq!(result.headers()["x-accel-buffering"], "no");
        assert!(result.headers().get("set-cookie").is_none());
        assert_eq!(
            to_bytes(result.into_body(), 1024).await.unwrap(),
            "data: ready\n\n"
        );
        task.abort();
    }
}
