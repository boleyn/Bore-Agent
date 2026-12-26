pub(crate) mod archive;
mod mcp;
pub(crate) mod network;
pub(crate) mod store;

use crate::{AppState, Error, auth};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::env;
use tokio::sync::Mutex;

static UPDATE: Mutex<()> = Mutex::const_new(());
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/plugins", get(list).post(create))
        .route(
            "/api/plugins/upload",
            post(upload).layer(DefaultBodyLimit::max(1024 * 1024)),
        )
        .route(
            "/api/plugins/{id}",
            get(detail).post(test).patch(update).delete(remove),
        )
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("").trim()
}
fn missing() -> Error {
    Error::new(StatusCode::NOT_FOUND, "插件不存在")
}
fn builtins() -> Vec<Value> {
    serde_json::from_str(include_str!("plugins/builtin.json")).expect("invalid builtin tools")
}

async fn records(state: &AppState) -> Result<Vec<Value>, Error> {
    let data = store::read(&store::file(state, "plugins.json"), json!([])).await?;
    serde_json::from_value(data).map_err(Error::internal)
}
fn owned(item: &Value, owner: &str) -> bool {
    item["isCustom"] == true && item["ownerId"] == owner
}
async fn find(state: &AppState, owner: &str, id: &str) -> Result<Value, Error> {
    records(state)
        .await?
        .into_iter()
        .filter(|m| owned(m, owner))
        .chain(builtins())
        .find(|v| v["id"] == id)
        .ok_or_else(missing)
}
fn view(mut plugin: Value) -> Value {
    let mut fields = json!({});
    for field in plugin["configSchema"].as_array().into_iter().flatten() {
        let key = text(field, "key");
        if field["type"] != "password"
            && !matches!(key, "apiKey" | "authHeader" | "token")
            && let Some(value) = plugin["configValues"].get(key)
        {
            fields[key] = value.clone();
        }
    }
    if let Some(obj) = plugin.as_object_mut() {
        for k in ["ownerId", "authHeader", "apiKey", "headers"] {
            obj.remove(k);
        }
    }
    plugin["configValues"] = fields;
    plugin
}

async fn list(State(state): State<AppState>, h: HeaderMap) -> Result<Response, Error> {
    let owner = crate::id(&auth::user(&state, &h).await?)?;
    let plugins: Vec<_> = records(&state)
        .await?
        .into_iter()
        .filter(|m| owned(m, &owner))
        .chain(builtins())
        .map(view)
        .collect();
    let policy: Value = env::var("AGENT_PLUGINS")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let allowed = |name: &str| {
        !policy["disabled"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == name))
    };
    let runtime = json!({"webFetch":allowed("web"),"webSearch":allowed("web") && env::var("WEB_SEARCH_API_URL").is_ok_and(|s|!s.trim().is_empty()),"siteStatus":allowed("site-connections")});
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"plugins":plugins,"runtimeTools":runtime})),
    )
        .into_response())
}

async fn detail(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, Error> {
    let owner = crate::id(&auth::user(&state, &h).await?)?;
    Ok(Json(json!({"plugin":view(find(&state,&owner,&id).await?)})))
}
async fn test(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, Error> {
    let owner = crate::id(&auth::user(&state, &h).await?)?;
    let plugin = find(&state, &owner, &id).await?;
    if !owned(&plugin, &owner) || plugin["kind"] != "mcp" {
        return Err(missing());
    }
    if plugin["installed"] != true || plugin["enabled"] != true {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "请先启用插件并保存服务器地址。",
        ));
    }
    let count = mcp::probe(&plugin).await?;
    Ok(Json(json!({"toolCount":count})))
}

fn custom(body: &Value, owner: &str) -> Result<Value, Error> {
    let name = text(body, "name");
    if name.is_empty() {
        return Err(Error::bad("插件名称不能为空"));
    }
    let desc = text(body, "description");
    let url = text(body, "endpointUrl");
    network::mcp_endpoint(url)?;
    let now = store::now();
    let mut plugin = json!({
        "id":store::id("custom",name,"plugin"),"ownerId":owner,"name":name,
        "description":if desc.is_empty(){"自定义 MCP 服务"}else{desc},
        "longDescription":if desc.is_empty(){"用户自定义的扩展插件连接。"}else{desc},
        "category":"custom","kind":"mcp","iconKey":"mcp","iconBg":"#111827",
        "iconText":name.chars().take(2).collect::<String>().to_uppercase(),"iconColor":"#FFFFFF",
        "author":"Custom","version":"1.0.0","capabilities":["MCP 工具发现与调用","上下文资源读取"],
        "isPublic":false,"installed":true,"enabled":true,"isCustom":true,"endpointUrl":url,
        "configSchema":[
            {"key":"endpointUrl","label":"MCP 服务器 HTTPS URL (Streamable HTTP)","type":"url","placeholder":"https://example.com/mcp"},
            {"key":"apiKey","label":"Bearer Token / API Key","type":"password","placeholder":"sk-..."}
        ],
        "configValues":{"endpointUrl":url},"installedAt":now,"updatedAt":now
    });
    if let Some(icon) = body.get("iconDataUrl") {
        plugin["iconDataUrl"] = json!(archive::icon(icon)?);
    }
    let key = text(body, "authHeader");
    if !key.is_empty() {
        plugin["configValues"]["apiKey"] = json!(key);
    }
    Ok(plugin)
}
type Created = Result<(StatusCode, Json<Value>), Error>;
async fn insert(state: &AppState, plugin: Value) -> Created {
    let _lock = UPDATE.lock().await;
    let mut entries = records(state).await?;
    entries.insert(0, plugin.clone());
    store::save(&store::file(state, "plugins.json"), &Value::Array(entries)).await?;
    Ok((StatusCode::CREATED, Json(json!({"plugin":view(plugin)}))))
}
async fn create(State(state): State<AppState>, h: HeaderMap, Json(body): Json<Value>) -> Created {
    let owner = crate::id(&auth::user(&state, &h).await?)?;
    insert(&state, custom(&body, &owner)?).await
}
fn imported(document: &Value, owner: &str) -> Result<Value, Error> {
    let servers = document["mcpServers"].as_object();
    if servers.is_some_and(|s| s.len() > 1) {
        return Err(Error::bad("每次请导入一个 MCP 服务器配置。"));
    }
    let (server_name, server) = servers
        .and_then(|s| s.iter().next())
        .map(|(k, v)| (k.as_str(), v))
        .unwrap_or(("", document));
    if server.get("command").is_some() || server["type"] == "sse" || server["transport"] == "sse" {
        return Err(Error::bad(
            "请提供使用公开 HTTPS 地址的 Streamable HTTP MCP 配置。",
        ));
    }
    let url = [text(server, "endpointUrl"), text(server, "url")]
        .into_iter()
        .find(|s| !s.is_empty());
    let name = [
        text(document, "displayName"),
        text(document, "name"),
        server_name,
        text(document, "fallbackName"),
    ]
    .into_iter()
    .find(|s| !s.is_empty());
    let auth = server["headers"]
        .as_object()
        .and_then(|obj| {
            obj.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
        })
        .map(|(_, v)| v);
    custom(
        &json!({"name":name,"description":document["description"],"endpointUrl":url,"authHeader":auth}),
        owner,
    )
}
async fn upload(State(state): State<AppState>, h: HeaderMap, Json(body): Json<Value>) -> Created {
    let owner = crate::id(&auth::user(&state, &h).await?)?;
    let doc = tokio::task::spawn_blocking(move || archive::plugin(&body))
        .await
        .map_err(Error::internal)??;
    insert(&state, imported(&doc, &owner)?).await
}
fn patch(item: &mut Value, body: &Value) -> Result<(), Error> {
    let now = store::now();
    let fields = &body["configValues"];
    if let Some(raw) = fields
        .get("endpointUrl")
        .or_else(|| body.get("endpointUrl"))
    {
        let next = raw.as_str().unwrap_or_default().trim();
        if item["kind"] == "mcp" {
            network::mcp_endpoint(next)?;
        }
        if item["configValues"]["endpointUrl"] != next {
            // A saved secret belongs only to the endpoint it was supplied for.
            if let Some(obj) = item["configValues"].as_object_mut() {
                obj.remove("apiKey");
            }
        }
        item["endpointUrl"] = json!(next);
        item["configValues"]["endpointUrl"] = json!(next);
    }
    for field in item["configSchema"].as_array().cloned().unwrap_or_default() {
        let k = text(&field, "key");
        if k == "endpointUrl" {
            continue;
        }
        let v = &fields[k];
        if (field["type"] == "boolean" && v.is_boolean())
            || (field["type"] != "boolean"
                && v.is_string()
                && (field["type"] != "password" || !text(fields, k).is_empty()))
        {
            item["configValues"][k] = v.clone();
        }
    }
    for k in ["name", "description"] {
        if body[k].is_string() {
            item[k] = body[k].clone()
        }
    }
    if body["enabled"].is_boolean() {
        item["enabled"] = body["enabled"].clone();
    }
    if let Some(installed) = body["installed"].as_bool() {
        if installed && item["installed"] != true {
            item["installedAt"] = json!(now);
        }
        if !installed {
            item["enabled"] = json!(false);
            item.as_object_mut().unwrap().remove("installedAt");
        }
        item["installed"] = json!(installed);
    }
    item["updatedAt"] = json!(now);
    Ok(())
}
async fn update(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let owner = crate::id(&auth::user(&state, &h).await?)?;
    if builtins().iter().any(|p| p["id"] == id) {
        return Err(Error::new(StatusCode::FORBIDDEN, "内置工具由服务端管理"));
    }
    let _lock = UPDATE.lock().await;
    let mut entries = records(&state).await?;
    let item = entries
        .iter_mut()
        .find(|p| owned(p, &owner) && p["id"] == id)
        .ok_or_else(missing)?;
    patch(item, &body)?;
    let visible = view(item.clone());
    store::save(&store::file(&state, "plugins.json"), &Value::Array(entries)).await?;
    Ok(Json(json!({"plugin":visible})))
}
async fn remove(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, Error> {
    let owner = crate::id(&auth::user(&state, &h).await?)?;
    let _lock = UPDATE.lock().await;
    let mut entries = records(&state).await?;
    let index = entries
        .iter()
        .position(|p| owned(p, &owner) && p["id"] == id)
        .ok_or_else(|| Error::bad("仅支持删除自定义插件"))?;
    entries.remove(index);
    store::save(&store::file(&state, "plugins.json"), &Value::Array(entries)).await?;
    Ok(Json(json!({"ok":true})))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn imported_mcp_is_owner_scoped_and_passwords_are_write_only() {
        let mut stored = imported(&json!({"mcpServers":{"example":{"url":"https://public.example/mcp","headers":{"authorization":"Bearer fixture"}}}}),"alice").unwrap();
        assert!(owned(&stored, "alice"));
        assert!(!owned(&stored, "bob"));
        assert_eq!(stored["configValues"]["apiKey"], "Bearer fixture");
        let visible = view(stored.clone());
        assert!(visible.get("ownerId").is_none());
        assert!(!visible.to_string().contains("fixture"));
        patch(&mut stored, &json!({"configValues":{"apiKey":""}})).unwrap();
        assert_eq!(stored["configValues"]["apiKey"], "Bearer fixture");
        patch(
            &mut stored,
            &json!({"endpointUrl":"https://different.example/run","installed":false}),
        )
        .unwrap();
        assert!(stored["configValues"].get("apiKey").is_none());
        assert_eq!(stored["enabled"], false);
        assert!(stored.get("installedAt").is_none());
    }
    #[test]
    fn reject_local_commands_old_sse_servers_and_malformed_icons() {
        for entry in [
            json!({"command":"x","url":"https://public.example/mcp"}),
            json!({"type":"sse","url":"https://public.example/mcp"}),
            json!({"mcpServers":{"a":{},"b":{}}}),
        ] {
            assert!(imported(&entry, "alice").is_err());
        }
        assert!(custom(&json!({"name":"example","iconDataUrl":"data:image/png;base64,AAAA","endpointUrl":"https://public.example/mcp"}),"a").is_err());
        assert_eq!(builtins().len(), 2);
    }
}
