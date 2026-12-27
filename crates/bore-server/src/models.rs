//! Authenticated model catalog, per-user configuration and streaming gateway.
//! API keys are resolved here. Host frames contain model IDs and messages only.
mod catalog;
mod native;
mod tool_services;
mod web_fetch;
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
use native::Provider;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
pub(crate) use tool_services::embeddings;
pub use tool_services::web_search;
use url::Url;
pub use web_fetch::web_fetch;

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
    let provider = Provider::parse(model)?;
    let mut base = text(model, "baseUrl").trim_end_matches('/').to_owned();
    let mut key = text(model, "key").to_owned();
    if !custom && provider.is_none() {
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
    if provider.is_none() && !path.ends_with("/chat/completions") {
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
    let (mut url, key) = endpoint(profile, custom)?;
    let provider = Provider::parse(profile)?;
    let stream = body["stream"] == true;
    if let Some(provider) = provider {
        provider.endpoint(&mut url, text(&body, "model"), stream)?;
    }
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
        ) || (provider == Some(Provider::Anthropic) && k == "thinking")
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
    let accept = if stream {
        "text/event-stream"
    } else {
        "application/json"
    };
    let timeout = setting("API_TIMEOUT_MS")
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(600_000);
    let request = client
        .post(url)
        .header("Accept", accept)
        .timeout(Duration::from_millis(timeout));
    let request = match provider {
        Some(provider) => provider.request(request, &key, &body),
        None => request
            .header("Authorization", network::authorization(&key))
            .json(&body),
    };
    let response = request.send().await.map_err(|e| {
        failed(if e.is_timeout() {
            "模型请求超时"
        } else {
            "无法连接模型服务，请检查服务地址。"
        })
    })?;
    if !response.status().is_success() {
        return Err(provider_error(response.status()));
    }
    match provider {
        Some(provider) => provider.adapt(response, text(&body, "model"), stream).await,
        None => Ok(response),
    }
}

/// The selected channel is authoritative. A personal model must never use
/// platform credentials, even if the model IDs happen to be identical.
async fn selected(
    state: &AppState,
    user: &Document,
    id: &str,
    channel: &str,
) -> Result<(Value, bool), Error> {
    if id.is_empty() {
        return Err(Error::bad("缺少模型 ID"));
    }
    if channel.is_empty() || channel == "user" {
        if let Some(profile) = user_models(user).into_iter().find(|p| p["id"] == id) {
            return Ok((profile, true));
        }
        if channel == "user" {
            return Err(Error::bad("所选的用户模型不存在，请重新选择。"));
        }
    }
    if !matches!(channel, "" | "system" | "aiproxy") {
        return Err(Error::bad("模型渠道无效"));
    }
    let (_, profiles) = platform(state, "").await;
    let profile = profiles
        .into_iter()
        .find(|p| p["id"] == id)
        .ok_or_else(|| Error::bad("所选的系统模型不存在，请重新选择。"))?;
    Ok((profile, false))
}

/// The turn only needs model policy and public identifiers. Keep provider
/// URLs and credentials in the server-side transport.
pub async fn profile(state: &AppState, user: &Document, body: &Value) -> Result<Value, Error> {
    let id = text(body, "model");
    let channel = text(body, "channel");
    let defaults = if id.is_empty() {
        catalog(state, user, "").await
    } else {
        Value::Null
    };
    let id = if id.is_empty() {
        text(&defaults, "defaultModel")
    } else {
        id
    };
    let channel = if channel.is_empty() {
        text(&defaults, "defaultChannel")
    } else {
        channel
    };
    let (row, custom) = selected(state, user, id, channel).await?;
    endpoint(&row, custom)?;
    let temperature = setting("AI_TEMPERATURE")
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.2);
    let limit = setting("AI_RECURSION_LIMIT")
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(24);
    Ok(json!({
        "id":id,
        "channel":if custom {"user"}else{"system"},
        "maxContext":row["maxContext"],
        "temperature":temperature,
        "recursionLimit":limit,
        "memoryEnabled":setting("AI_MEMORY_ENABLED").as_deref()!=Some("0"),
    }))
}

pub async fn relay(
    state: &AppState,
    user: &Document,
    mut body: Value,
    channel: &str,
) -> Result<reqwest::Response, Error> {
    let (profile, custom) = selected(state, user, text(&body, "model"), channel).await?;
    body["model"] = profile["id"].clone();
    send(&profile, custom, body).await
}

async fn read_json(mut response: reqwest::Response, limit: usize) -> Result<Value, Error> {
    let mut data = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| failed("模型连接中断"))? {
        if data.len() + bytes.len() > limit {
            return Err(failed("模型响应过大"));
        }
        data.extend(bytes);
    }
    serde_json::from_slice(&data).map_err(|_| failed("模型响应格式无效"))
}

/// Non-streaming inference for jobs. Channel, credentials and restrictions are
/// resolved from the very same account as a live conversation.
pub async fn complete(
    state: &AppState,
    user: &Document,
    mut body: Value,
    channel: &str,
) -> Result<Value, Error> {
    let fields = body
        .as_object_mut()
        .ok_or_else(|| Error::bad("无效的模型请求"))?;
    fields.remove("stream_options");
    fields.insert("stream".into(), json!(false));
    read_json(relay(state, user, body, channel).await?, 16 << 20).await
}

async fn test(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let owner = auth::user(&state, &headers).await?;
    let profile = submitted(&body["model"], &user_models(&owner))?;
    let request = json!({
        "model":profile["id"],"stream":false,"temperature":0,"max_tokens":32,
        "messages":[{"role":"user","content":"Reply with OK."}]
    });
    let probe = async {
        let response = send(&profile, true, request).await?;
        if response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.starts_with("text/event-stream"))
        {
            return Ok(Json(json!({"success":true,"message":"模型测试通过"})));
        }
        let completion = read_json(response, 2 << 20).await?;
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
