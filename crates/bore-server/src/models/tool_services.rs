//! Optional external tools use fixed, administrator-configured destinations.
//! Neither a provider URL nor provider credentials cross into the worker.
use super::{
    AppState, Error, HeaderMap, Json, State, Url, Value, failed, json, network, read_json, setting,
};
use std::time::Duration;

async fn request(
    base: &str,
    key: Option<String>,
    body: Value,
    timeout: Duration,
) -> Result<Json<Value>, Error> {
    let url = Url::parse(base).map_err(|_| Error::bad("工具服务地址无效"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(Error::bad("工具服务地址无效"));
    }
    let mut request = network::client(&url, true)
        .await?
        .post(url)
        .timeout(timeout)
        .json(&body);
    if let Some(key) = key {
        request = request.header("Authorization", network::authorization(&key));
    }
    let response = request
        .send()
        .await
        .map_err(|_| failed("无法连接工具服务"))?;
    if !response.status().is_success() {
        return Err(failed("工具服务请求失败"));
    }
    Ok(Json(read_json(response, 16 << 20).await?))
}

pub async fn embeddings(
    State(state): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    crate::check_internal(&h, &state)?;
    let input = body["input"]
        .as_array()
        .filter(|v| {
            !v.is_empty()
                && v.len() <= 64
                && v.iter()
                    .all(|s| s.as_str().is_some_and(|s| s.chars().count() <= 2000))
        })
        .ok_or_else(|| Error::bad("无效的向量请求"))?;
    let endpoint = setting("BORE_TOOL_EMBEDDINGS_URL").ok_or_else(Error::missing)?;
    let model = setting("BORE_TOOL_EMBEDDINGS_MODEL").ok_or_else(Error::missing)?;
    request(
        &endpoint,
        setting("BORE_TOOL_EMBEDDINGS_API_KEY"),
        json!({"model":model,"input":input}),
        Duration::from_secs(3),
    )
    .await
}

pub async fn web_search(
    State(state): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    crate::check_internal(&h, &state)?;
    let query = body["query"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 16384)
        .ok_or_else(|| Error::bad("无效的搜索词"))?;
    let endpoint = setting("WEB_SEARCH_API_URL").ok_or_else(Error::missing)?;
    request(
        &endpoint,
        setting("WEB_SEARCH_API_KEY"),
        json!({"query":query}),
        Duration::from_secs(30),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::post};
    #[tokio::test]
    async fn optional_tool_providers_receive_only_their_own_credentials() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/search", listener.local_addr().unwrap());
        let app = Router::new().route(
            "/search",
            post(|h: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(h["authorization"], "Bearer service-key");
                assert!(!h.contains_key("x-bore-internal"));
                assert_eq!(body, json!({"query":"test"}));
                Json(json!(["result"]))
            }),
        );
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let body = request(
            &url,
            Some("service-key".into()),
            json!({"query":"test"}),
            Duration::from_secs(3),
        )
        .await
        .unwrap();
        assert_eq!(body.0, json!(["result"]));
        task.abort();
    }
}
