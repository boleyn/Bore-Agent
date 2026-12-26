//! Authenticated model catalog, per-user configuration and streaming gateway.
//! API keys are resolved here. Host frames contain model IDs and messages only.
mod catalog;
use crate::{AppState, Error, auth, plugins::network};
use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
pub use catalog::catalog;
use catalog::{masked, platform, setting, submitted, text, user_models};
use mongodb::bson::{self, Document, doc};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use url::Url;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chat/models", get(models))
        .route("/api/chat/model-config", get(config).patch(save))
        .route("/api/chat/model-config-test", post(test))
}

async fn models(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, Error> {
    let owner = auth::user(&state, &headers).await?;
    let key = query.get("key").map(String::as_str).unwrap_or_default();
    Ok(Json(catalog(&state, &owner, key).await))
}

async fn config(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, Error> {
    let owner = auth::user(&state, &headers).await?;
    let mut icons = Vec::new();
    if let Ok(mut files) = tokio::fs::read_dir(state.root.join("public/icons/llms")).await {
        while let Some(entry) = files.next_entry().await? {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.to_lowercase().ends_with(".svg") && entry.file_type().await?.is_file() {
                icons.push(name);
            }
        }
    }
    icons.sort_by_key(|s| s.to_lowercase());
    if icons.is_empty() {
        icons = ["auto", "openai", "minimax", "kimi", "glm", "gemini"]
            .map(|s| format!("{s}.svg"))
            .to_vec();
    }
    Ok(Json(
        json!({"scope":"user","models":masked(user_models(&owner)),"iconOptions":icons}),
    ))
}

async fn save(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let owner = auth::user(&state, &headers).await?;
    let supplied = body["models"]
        .as_array()
        .filter(|v| v.len() <= 200)
        .ok_or_else(|| Error::bad("请提交最多 200 个模型。"))?;
    let existing = user_models(&owner);
    let mut ids = HashSet::new();
    let mut rows = Vec::new();
    for item in supplied {
        let row = submitted(item, &existing)?;
        if ids.insert(row["id"].clone()) {
            rows.push(row);
        }
    }
    let id = owner.get_object_id("_id").map_err(Error::internal)?;
    let stored = bson::to_bson(&rows).map_err(Error::internal)?;
    let result = state
        .db
        .collection::<Document>("users")
        .update_one(
            doc! {"_id":id},
            doc! {"$set":{"customModels":stored,"updatedAt":bson::DateTime::now()}},
        )
        .await?;
    if result.matched_count == 0 {
        return Err(Error::internal("user not found"));
    }
    Ok(Json(
        json!({"success":true,"scope":"user","models":masked(rows)}),
    ))
}

fn endpoint(model: &Value, custom: bool) -> Result<(Url, String), Error> {
    if !matches!(
        text(model, "protocol").to_ascii_lowercase().as_str(),
        "" | "openai" | "openai-compatible"
    ) {
        return Err(Error::bad("该模型需要 OpenAI 兼容的接口。"));
    }
    let mut base = text(model, "baseUrl").trim_end_matches('/').to_owned();
    let mut key = text(model, "key").to_owned();
    if !custom {
        if base.is_empty() {
            base = setting("AIPROXY_API_ENDPOINT")
                .map(|v| format!("{}/v1", v.trim_end_matches('/')))
                .or_else(|| setting("OPENAI_BASE_URL"))
                .or_else(|| setting("BORE_MODEL_BASE_URL"))
                .unwrap_or_else(|| "https://api.openai.com/v1".into());
        }
        if key.is_empty() {
            key = [
                "AIPROXY_API_TOKEN",
                "CHAT_API_KEY",
                "OPENAI_API_KEY",
                "BORE_MODEL_KEY",
            ]
            .into_iter()
            .find_map(setting)
            .unwrap_or_default();
        }
    }
    let error = || Error::bad("请在模型配置中填写有效的 Base URL 和 API Key。");
    if key.is_empty() || base.is_empty() {
        return Err(error());
    }
    let mut url = Url::parse(&base).map_err(|_| error())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(error());
    }
    let path = url.path().trim_end_matches('/');
    if !path.ends_with("/chat/completions") {
        url.set_path(&format!("{path}/chat/completions"));
    }
    Ok((url, key))
}

fn failed(message: &str) -> Error {
    Error::new(StatusCode::BAD_GATEWAY, message)
}
fn provider_error(status: StatusCode) -> Error {
    failed(match status.as_u16() {
        401 | 403 => "模型鉴权未通过，请确认 API Key 与 Base URL 配套。",
        404 => "模型或服务地址不存在，请检查模型 ID 与 Base URL。",
        429 => "模型额度不足或触发限流，请稍后再试。",
        _ => "模型服务请求失败，请检查服务端配置。",
    })
}

async fn send(profile: &Value, custom: bool, mut body: Value) -> Result<reqwest::Response, Error> {
    let (url, key) = endpoint(profile, custom)?;
    let trusted = !custom || setting("BORE_ALLOW_PRIVATE_MODEL_ENDPOINTS").as_deref() == Some("1");
    let client = network::client(&url, trusted).await?;
    let Some(obj) = body.as_object_mut() else {
        return Err(Error::bad("无效的模型请求"));
    };
    obj.retain(|k, _| {
        matches!(
            k.as_str(),
            "model"
                | "messages"
                | "tools"
                | "tool_choice"
                | "temperature"
                | "max_tokens"
                | "reasoning_effort"
                | "stream"
                | "stream_options"
                | "top_p"
                | "stop"
                | "response_format"
                | "parallel_tool_calls"
        )
    });
    if !body["messages"].is_array() {
        return Err(Error::bad("缺少模型消息"));
    }
    if let (Some(t), Some(cap)) = (
        body["temperature"].as_f64(),
        profile["maxTemperature"].as_f64(),
    ) {
        body["temperature"] = json!(t.min(cap));
    }
    let accept = if body["stream"] == true {
        "text/event-stream"
    } else {
        "application/json"
    };
    let response = client
        .post(url)
        .header("Accept", accept)
        .header("Authorization", network::authorization(&key))
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            failed(if e.is_timeout() {
                "模型请求超时"
            } else {
                "无法连接模型服务，请检查服务地址。"
            })
        })?;
    if !response.status().is_success() {
        return Err(provider_error(response.status()));
    }
    Ok(response)
}

/// The selected channel is authoritative. A personal model must never use
/// platform credentials, even if the model IDs happen to be identical.
pub async fn relay(
    state: &AppState,
    user: &Document,
    body: Value,
    channel: &str,
) -> Result<reqwest::Response, Error> {
    let id = text(&body, "model");
    if id.is_empty() {
        return Err(Error::bad("缺少模型 ID"));
    }
    if channel.is_empty() || channel == "user" {
        if let Some(profile) = user_models(user).iter().find(|p| p["id"] == id) {
            return send(profile, true, body).await;
        }
        if channel == "user" {
            return Err(Error::bad("所选的用户模型不存在，请重新选择。"));
        }
    }
    let (_, profiles) = platform(state, "").await;
    let profile = profiles
        .iter()
        .find(|p| p["id"] == id)
        .ok_or_else(|| Error::bad("所选的系统模型不存在，请重新选择。"))?;
    send(profile, false, body).await
}

async fn test(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let owner = auth::user(&state, &headers).await?;
    let profile = submitted(&body["model"], &user_models(&owner))?;
    if matches!(
        text(&profile, "protocol").to_ascii_lowercase().as_str(),
        "google" | "anthropic"
    ) {
        let mut checked = profile.clone();
        checked["protocol"] = json!("openai");
        let (url, _) = endpoint(&checked, true)?;
        network::client(
            &url,
            setting("BORE_ALLOW_PRIVATE_MODEL_ENDPOINTS").as_deref() == Some("1"),
        )
        .await?;
        let mut request = state
            .proxy
            .post("http://127.0.0.1:3002/_bore/native-test")
            .header("x-bore-internal", &*state.internal)
            .timeout(Duration::from_secs(22));
        for key in ["cookie", "authorization", "x-auth-token", "token"] {
            if let Some(v) = headers.get(key) {
                request = request.header(key, v);
            }
        }
        let response = request
            .json(&json!({"model":profile}))
            .send()
            .await
            .map_err(|_| failed("无法连接模型适配器"))?;
        if !response.status().is_success() {
            return Err(provider_error(response.status()));
        }
        return Ok(Json(response.json().await?));
    }
    let request = json!({
        "model":profile["id"],"stream":false,"temperature":0,"max_tokens":32,
        "messages":[{"role":"user","content":"Reply with OK."}]
    });
    let probe = async {
        let mut response = send(&profile, true, request).await?;
        if response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.starts_with("text/event-stream"))
        {
            return Ok(Json(json!({"success":true,"message":"模型测试通过"})));
        }
        let mut data = Vec::new();
        while let Some(bytes) = response.chunk().await? {
            if data.len() + bytes.len() > 2 * 1024 * 1024 {
                return Err(failed("模型响应过大"));
            }
            data.extend(bytes);
        }
        let completion: Value =
            serde_json::from_slice(&data).map_err(|_| failed("模型响应格式无效"))?;
        let output = completion["choices"][0]["message"]["content"]
            .as_str()
            .ok_or_else(|| failed("模型没有返回有效消息"))?;
        let output = output.replace(text(&profile, "key"), "[redacted]");
        Ok(Json(
            json!({"success":true,"message":"模型测试通过","output":output}),
        ))
    };
    tokio::time::timeout(Duration::from_secs(20), probe)
        .await
        .map_err(|_| failed("模型测试超时"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use catalog::MASK;
    #[test]
    fn account_form_preserves_advanced_fields_only_for_the_same_profile() {
        let rows = vec![
            json!({"id":"demo","baseUrl":"https://example.org/v1","key":"fixture","maxTemperature":0.25,"fieldMap":{"k":"v"}}),
        ];
        let mut form =
            json!({"id":"demo","label":"new","baseUrl":"https://example.org/v1","key":MASK});
        let saved = submitted(&form, &rows).unwrap();
        assert_eq!(saved["label"], "new");
        assert_eq!(saved["fieldMap"], rows[0]["fieldMap"]);
        assert_eq!(saved["maxTemperature"], 0.25);
        form["key"] = json!("second");
        form["baseUrl"] = json!("https://another.example/v1");
        assert!(submitted(&form, &rows).unwrap().get("fieldMap").is_none());
    }
    #[test]
    fn personal_configuration_is_redacted_and_never_inherits_platform_secrets() {
        let row = json!({"id":"demo","baseUrl":"https://example.org/v1","key":"fixture"});
        let rows = vec![row.clone()];
        let mut editor = masked(rows.clone()).remove(0);
        assert_eq!(editor["key"], MASK);
        assert_eq!(submitted(&editor, &rows).ok(), Some(row));
        editor["baseUrl"] = json!("https://another.example/v1");
        assert!(submitted(&editor, &rows).is_err());
        assert!(endpoint(&json!({"baseUrl":"https://example.org/v1"}), true).is_err());
        assert!(endpoint(&json!({"key":"fixture"}), true).is_err());
        assert!(
            submitted(&json!({"id":"demo","keyEnv":"PATH"}), &[])
                .is_ok_and(|v| v.get("key").is_none())
        );
    }

    #[test]
    fn endpoint_is_normalized_and_userinfo_is_denied() {
        for base in [
            "https://example.org/v1",
            "https://example.org/v1/",
            "https://example.org/v1/chat/completions",
        ] {
            let (url, _) = endpoint(&json!({"baseUrl":base,"key":"fixture"}), true)
                .ok()
                .unwrap();
            assert_eq!(url.as_str(), "https://example.org/v1/chat/completions");
        }
        for base in [
            "https://user@example.org/v1",
            "file:///tmp/data",
            "https://example.org?q=1",
        ] {
            assert!(endpoint(&json!({"baseUrl":base,"key":"fixture"}), true).is_err());
        }
    }
}

#[cfg(test)]
mod integration {
    use super::*;
    #[tokio::test]
    async fn platform_relay_streams_openai_chunks_and_filters_internal_fields() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|h: HeaderMap, Json(input): Json<Value>| async move {
                assert_eq!(h["authorization"], "Bearer fixture");
                assert_eq!(h["accept"], "text/event-stream");
                assert_eq!(input["model"], "fixture-model");
                assert_eq!(input["temperature"], 0.4);
                assert!(input.get("bore_compaction").is_none());
                assert!(input.get("baseUrl").is_none());
                (
                    [("content-type", "text/event-stream")],
                    "data: {\"choices\":[]}\n\ndata: [DONE]\n\n",
                )
            }),
        );
        let task = tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
        let model = json!({"id":"fixture-model","baseUrl":format!("http://{addr}/v1"),"key":"Bearer fixture","maxTemperature":0.4});
        let response=send(&model,false,json!({"model":"fixture-model","stream":true,"bore_compaction":true,
            "baseUrl":"https://invalid.example","temperature":1.0,"messages":[{"role":"user","content":"hello"}]})).await.unwrap();
        assert!(response.text().await.unwrap().contains("[DONE]"));
        task.abort();
    }
}
