use crate::{AppState, Error};
use mongodb::bson::Document;
use serde_json::{Value, json};
use std::{collections::HashSet, env, path::PathBuf};

pub(super) const MASK: &str = "••••••••";

pub(super) fn setting(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}
pub(super) fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default().trim()
}

fn normalize(item: &Value, strict: bool) -> Result<Value, Error> {
    let mut result = json!({});
    for (key, len) in [
        ("id", 200),
        ("label", 200),
        ("icon", 200),
        ("protocol", 80),
        ("baseUrl", 500),
        ("key", 1000),
        ("visionModel", 200),
        ("toolChoice", 80),
        ("toolChoiceMode", 80),
        ("forceToolChoice", 80),
    ] {
        let s = text(item, key);
        if strict && (s.chars().count() > len || item.get(key).is_some_and(|v| !v.is_string())) {
            return Err(Error::bad(format!("模型字段 {key} 无效或过长")));
        }
        if !s.is_empty() {
            result[key] = json!(s)
        }
    }
    if result["id"].is_null() {
        return Err(Error::bad("模型 ID 不能为空"));
    }
    if !strict && result["key"].is_null() && !text(item, "keyEnv").is_empty() {
        // keyEnv is exclusively for administrator-owned catalog files.
        if let Some(value) = setting(text(item, "keyEnv")) {
            result["key"] = json!(value);
        }
    }
    for k in ["maxContext", "maxTemperature"] {
        let number = item[k].as_f64().or_else(|| {
            if strict {
                None
            } else {
                text(item, k).parse().ok()
            }
        });
        if let Some(n) = number.filter(|v| {
            v.is_finite() && *v >= 0. && (k != "maxContext" || v.fract() == 0. && *v > 0.)
        }) {
            result[k] = if k == "maxContext" {
                json!(n as u64)
            } else {
                json!(n)
            };
        } else if strict && item.get(k).is_some() {
            return Err(Error::bad(format!("无效的模型参数 {k}")));
        }
    }
    for k in ["reasoning", "vision"] {
        if let Some(b) = item[k].as_bool().or_else(|| {
            if strict {
                None
            } else {
                text(item, k).to_lowercase().parse().ok()
            }
        }) {
            result[k] = json!(b);
        } else if strict && item.get(k).is_some() {
            return Err(Error::bad(format!("无效的模型参数 {k}")));
        }
    }
    for k in ["defaultConfig", "fieldMap"] {
        if let Some(o) = item[k].as_object() {
            if !o.is_empty() {
                result[k] = item[k].clone();
            }
        } else if strict && item.get(k).is_some() {
            return Err(Error::bad(format!("无效的模型参数 {k}")));
        }
    }
    Ok(result)
}

pub(super) fn user_models(user: &Document) -> Vec<Value> {
    let Some(models) = user.get_array("customModels").ok() else {
        return vec![];
    };
    let mut ids = HashSet::new();
    models
        .iter()
        .filter_map(|m| {
            let mut m = serde_json::to_value(m).ok()?;
            // Existing database entries are untrusted even if a field was
            // accepted by a previous version of the configuration UI.
            m.as_object_mut()?.remove("keyEnv");
            normalize(&m, false).ok()
        })
        .filter(|m| ids.insert(m["id"].clone()))
        .collect()
}

pub(super) fn submitted(item: &Value, existing: &[Value]) -> Result<Value, Error> {
    let mut parsed = normalize(item, true)?;
    let prior = existing.iter().find(|old| {
        old["id"] == parsed["id"]
            && old["baseUrl"] == parsed["baseUrl"]
            && old["protocol"]
                .as_str()
                .unwrap_or("openai")
                .eq_ignore_ascii_case(parsed["protocol"].as_str().unwrap_or("openai"))
    });
    if parsed["key"] == MASK {
        let old = prior
            .filter(|old| !text(old, "key").is_empty())
            .ok_or_else(|| Error::bad("更换模型或地址后请重新填写 API Key。"))?;
        parsed["key"] = old["key"].clone();
    }
    // The account editor only exposes common fields. Preserve advanced
    // settings when the same profile is edited through that form.
    if let Some(old) = prior {
        for key in [
            "maxTemperature",
            "visionModel",
            "toolChoice",
            "toolChoiceMode",
            "forceToolChoice",
            "defaultConfig",
            "fieldMap",
        ] {
            if item.get(key).is_none() && !old[key].is_null() {
                parsed[key] = old[key].clone();
            }
        }
    }
    Ok(parsed)
}

pub(super) fn masked(mut models: Vec<Value>) -> Vec<Value> {
    for m in &mut models {
        if !text(m, "key").is_empty() {
            m["key"] = json!(MASK);
        }
    }
    models
}

pub(super) async fn platform(state: &AppState, requested: &str) -> (String, Vec<Value>) {
    let file = setting("CHAT_MODEL_CONFIG_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("config/config.json"));
    let raw = tokio::fs::read_to_string(state.root.join(file))
        .await
        .unwrap_or_default();
    let config: Value = serde_json::from_str(&raw)
        .or_else(|_| json5::from_str(&raw))
        .unwrap_or(Value::Null);
    let (key, items) = if config["model"].is_array() {
        ("default", &config["model"])
    } else {
        let key = [requested, text(&config, "defaultKey"), "default"]
            .into_iter()
            .find(|k| !k.is_empty() && config[*k]["model"].is_array())
            .or_else(|| {
                config
                    .as_object()?
                    .iter()
                    .find(|(_, v)| v["model"].is_array())
                    .map(|(k, _)| k.as_str())
            })
            .unwrap_or("default");
        (key, &config[key]["model"])
    };
    let mut ids = HashSet::new();
    let mut models: Vec<_> = items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| normalize(v, false).ok())
        .filter(|v| ids.insert(v["id"].clone()))
        .collect();
    if models.is_empty() {
        let fallback = setting("TOOL_CALL_MODEL")
            .or_else(|| setting("NORMAL_MODEL"))
            .or_else(|| setting("BORE_MODEL_NAME"))
            .unwrap_or_else(|| "agent".into());
        models.push(json!({"id":fallback}));
    }
    (key.to_owned(), models)
}

fn visible(item: &Value, user: bool) -> Value {
    let mut value = json!({
        "id":item["id"], "label":item.get("label").unwrap_or(&item["id"]),
        "scope":if user{"user"}else{"system"},
        "source":if user{"user"}else{"aiproxy"},
        "channel":if user{"user"}else{"aiproxy"}
    });
    for k in ["icon", "protocol", "maxContext", "reasoning", "vision"] {
        if let Some(v) = item.get(k) {
            value[k] = v.clone();
        }
    }
    value
}

pub async fn catalog(state: &AppState, user: &Document, key: &str) -> Value {
    let (catalog_key, system) = platform(state, key).await;
    let custom = user_models(user);
    let tool_model = setting("TOOL_CALL_MODEL").unwrap_or_default();
    let normal_model = setting("NORMAL_MODEL").unwrap_or_default();
    let models: Vec<_> = custom
        .iter()
        .map(|m| visible(m, true))
        .chain(system.iter().map(|m| visible(m, false)))
        .collect();
    let preferred = user.get_str("primaryModel").unwrap_or_default().trim();
    let default = models
        .iter()
        .find(|m| m["id"] == preferred)
        .or_else(|| {
            [
                tool_model.as_str(),
                normal_model.as_str(),
                text(&system[0], "id"),
            ]
            .into_iter()
            .filter(|name| system.iter().any(|m| m["id"] == *name))
            .find_map(|name| models.iter().find(|m| m["id"] == name))
        })
        .unwrap_or(&models[0]);
    let mut response = json!({
        "models":models, "channels":[{"id":"user","label":"用户模型","source":"user"},{"id":"aiproxy","label":"aiproxy","source":"aiproxy"}],
        "defaultChannel":default["channel"], "defaultModel":default["id"],
        "toolCallModel":tool_model,"normalModel":normal_model,
        "source":"aiproxy", "catalogKey":catalog_key, "fetchedAt":chrono::Utc::now().to_rfc3339(),
        "groups":[
            {"id":"user","label":"用户模型","models":custom.iter().map(|v|&v["id"]).collect::<Vec<_>>()},
            {"id":"system","label":"系统模型","models":system.iter().map(|v|&v["id"]).collect::<Vec<_>>()}
        ]
    });
    if !key.is_empty() && key != catalog_key {
        response["warning"] = json!(format!("catalog_key_not_found:{key}"));
    }
    response
}
