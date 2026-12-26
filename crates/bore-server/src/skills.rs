//! Built-ins and legacy shared templates are read-only. Custom skills and
//! enablement changes belong to the account authenticated by the server.
mod config;
mod hub;
mod runtime;
use crate::{
    AppState, Error, auth,
    plugins::{archive, store},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use chrono::{DateTime, Utc};
pub(crate) use config::runtime_config;
use mongodb::bson::Document;
use serde_json::{Value, json};
use tokio::{fs, sync::Mutex};

static UPDATE: Mutex<()> = Mutex::const_new(());
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agent/skills", get(runtime::list))
        .route("/api/agent/skills/reload", post(runtime::reload))
        .route("/api/agent/skills/hub", get(hub::browse))
        .route("/api/agent/skills/hub/{slug}", get(hub::detail))
        .route("/api/agent/skills/{name}", get(runtime::named))
        .route("/api/skills", get(list).post(create))
        .route(
            "/api/skills/upload",
            post(upload).layer(DefaultBodyLimit::max(15 * 1024 * 1024)),
        )
        .route("/api/skills/{id}", get(detail).patch(update).delete(remove))
}
fn frontmatter(content: &str) -> Value {
    let mut lines = content.trim_start().lines();
    if lines.next().map(str::trim) != Some("---") {
        return Value::Null;
    }
    let mut header = String::new();
    for line in lines {
        if line.trim() == "---" {
            return serde_yaml::from_str(&header).unwrap_or_default();
        }
        if header.len() + line.len() > 64 * 1024 {
            return Value::Null;
        }
        header.push_str(line);
        header.push('\n');
    }
    Value::Null
}
pub(crate) fn metadata(content: &str) -> (String, String) {
    let front = frontmatter(content);
    let field = |k: &str| front[k].as_str().unwrap_or("").trim().to_owned();
    (field("name"), field("description"))
}
async fn builtins(state: &AppState) -> Result<Vec<Value>, Error> {
    let mut result = vec![];
    let mut dirs = match fs::read_dir(state.root.join("skills")).await {
        Ok(dirs) => dirs,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    while let Some(entry) = dirs.next_entry().await? {
        if !entry.file_type().await?.is_dir() {
            continue;
        }
        let path = entry.path().join("SKILL.md");
        let Ok(meta) = fs::symlink_metadata(&path).await else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let token = entry.file_name().to_string_lossy().to_string();
        let content = fs::read_to_string(path).await?;
        let (name, desc) = metadata(&content);
        let mut files = fs::read_dir(entry.path()).await?;
        let mut count = 0;
        while files.next_entry().await?.is_some() {
            count += 1;
        }
        let updated = DateTime::<Utc>::from(meta.modified()?);
        let created = meta.created().map(DateTime::<Utc>::from).unwrap_or(updated);
        result.push(json!({"token":token,"name":if name.is_empty(){&token}else{&name},
            "description":if desc.is_empty(){"内置技能模块"}else{&desc},"sourceType":"template","templateKey":token,
            "category":"builtin","enabled":true,"fileCount":count,"content":content,"createdAt":created,"updatedAt":updated}));
    }
    result.sort_by(|a, b| a["token"].as_str().cmp(&b["token"].as_str()));
    Ok(result)
}
async fn records(state: &AppState) -> Result<Value, Error> {
    let mut data = store::read(
        &store::file(state, "skills.json"),
        json!({"disabledTokens":[],"customSkills":[]}),
    )
    .await?;
    if !data["customSkills"].is_array() || !data["disabledTokens"].is_array() {
        return Err(Error::internal("invalid skills file"));
    }
    if data["disabledByOwner"].is_null() {
        data["disabledByOwner"] = json!({});
    }
    if !data["disabledByOwner"].is_object() {
        return Err(Error::internal("invalid skill preferences"));
    }
    Ok(data)
}
fn disabled(state: &Value, owner: &str) -> Vec<Value> {
    if let Some(tokens) = state["disabledByOwner"][owner].as_array() {
        return tokens.clone();
    }
    // Older records stored the switch on the shared row. Treat it as the
    // initial preference until the account saves its own list.
    let mut tokens = state["disabledTokens"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for row in state["customSkills"].as_array().into_iter().flatten() {
        if row["ownerId"].is_null() && row["enabled"] == false {
            tokens.push(row["token"].clone());
        }
    }
    tokens
}
fn custom_view(row: &Value, owner: &str) -> Option<Value> {
    if !row.is_object() || !row["ownerId"].is_null() && row["ownerId"] != owner {
        return None;
    }
    let mut entry = row.clone();
    entry["category"] = if entry["ownerId"].is_null() {
        json!("builtin")
    } else {
        json!("custom")
    };
    entry.as_object_mut()?.remove("ownerId");
    entry["fileCount"] = json!(1);
    Some(entry)
}
async fn all(state: &AppState, owner: &str, data: &Value) -> Result<Vec<Value>, Error> {
    let mut skills: Vec<_> = data["customSkills"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| custom_view(v, owner))
        .collect();
    skills.extend(builtins(state).await?);
    let hidden = disabled(data, owner);
    for entry in &mut skills {
        if entry["category"] == "builtin" {
            entry["enabled"] = json!(!hidden.contains(&entry["token"]));
        }
    }
    Ok(skills)
}
pub async fn available(state: &AppState, user: &Document) -> Vec<Value> {
    let Ok(owner) = crate::id(user) else {
        return vec![];
    };
    let Ok(data) = records(state).await else {
        return vec![];
    };
    all(state, &owner, &data)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s["enabled"] == true)
        .collect()
}
async fn list(State(state): State<AppState>, h: HeaderMap) -> Result<Json<Value>, Error> {
    let owner = crate::id(&auth::user(&state, &h).await?)?;
    let mut skills = all(&state, &owner, &records(&state).await?).await?;
    for s in &mut skills {
        s.as_object_mut().unwrap().remove("content");
    }
    Ok(Json(json!({"skills":skills})))
}
fn missing() -> Error {
    Error::new(StatusCode::NOT_FOUND, "技能不存在")
}
async fn detail(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, Error> {
    let owner = crate::id(&auth::user(&state, &h).await?)?;
    let skill = all(&state, &owner, &records(&state).await?)
        .await?
        .into_iter()
        .find(|s| s["token"] == id)
        .ok_or_else(missing)?;
    Ok(Json(json!({"skill":skill})))
}
type Created = Result<(StatusCode, Json<Value>), Error>;
async fn insert(state: &AppState, owner: &str, body: Value) -> Created {
    let name = crate::param(&body, "name")?.trim();
    let description = body["description"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("自定义技能指令");
    let template = body["templateKey"].as_str().filter(|s| !s.is_empty());
    let now = store::now();
    let mut item = json!({"token":store::id("skill",name,"custom"),"ownerId":owner,"name":name,"description":description,
        "content":body["content"].as_str().unwrap_or_default(),"enabled":true,"sourceType":if template.is_some(){"template"}else{"custom"},
        "createdAt":now,"updatedAt":now});
    if let Some(key) = template {
        item["templateKey"] = json!(key);
    }
    let _guard = UPDATE.lock().await;
    let mut data = records(state).await?;
    let skill = custom_view(&item, owner);
    data["customSkills"].as_array_mut().unwrap().insert(0, item);
    store::save(&store::file(state, "skills.json"), &data).await?;
    Ok((StatusCode::CREATED, Json(json!({"skill":skill}))))
}
async fn create(State(state): State<AppState>, h: HeaderMap, Json(body): Json<Value>) -> Created {
    let owner = crate::id(&auth::user(&state, &h).await?)?;
    insert(&state, &owner, body).await
}
async fn upload(State(state): State<AppState>, h: HeaderMap, Json(body): Json<Value>) -> Created {
    let owner = crate::id(&auth::user(&state, &h).await?)?;
    let (file, content) = tokio::task::spawn_blocking(move || archive::skill(&body))
        .await
        .map_err(Error::internal)??;
    let (mut name, mut desc) = metadata(&content);
    if name.is_empty() {
        name = file
            .rsplit_once('.')
            .map(|(n, _)| n)
            .filter(|s| !s.is_empty())
            .unwrap_or("导入的技能")
            .to_string();
    }
    if desc.is_empty() {
        desc = format!("从 {file} 导入的技能");
    }
    insert(
        &state,
        &owner,
        json!({"name":name,"description":desc,"content":content}),
    )
    .await
}
async fn update(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let owner = crate::id(&auth::user(&state, &h).await?)?;
    let _guard = UPDATE.lock().await;
    let mut data = records(&state).await?;
    let skill = if let Some(item) = data["customSkills"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|v| v["token"] == id && v["ownerId"] == owner)
    {
        for k in ["name", "description", "content"] {
            if body[k].is_string() {
                item[k] = body[k].clone();
            }
        }
        if body["enabled"].is_boolean() {
            item["enabled"] = body["enabled"].clone();
        }
        item["updatedAt"] = json!(store::now());
        custom_view(item, &owner).ok_or_else(missing)?
    } else {
        let mut skill = all(&state, &owner, &data)
            .await?
            .into_iter()
            .find(|s| s["token"] == id)
            .ok_or_else(missing)?;
        if let Some(enabled) = body["enabled"].as_bool() {
            let mut tokens = disabled(&data, &owner);
            tokens.retain(|t| t != &id);
            if !enabled {
                tokens.push(json!(id));
            }
            data["disabledByOwner"][&owner] = Value::Array(tokens);
            skill["enabled"] = json!(enabled);
        }
        skill
    };
    store::save(&store::file(&state, "skills.json"), &data).await?;
    Ok(Json(json!({"skill":skill})))
}
async fn remove(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, Error> {
    let owner = crate::id(&auth::user(&state, &h).await?)?;
    let _guard = UPDATE.lock().await;
    let mut data = records(&state).await?;
    let entries = data["customSkills"].as_array_mut().unwrap();
    let index = entries
        .iter()
        .position(|v| v["token"] == id && v["ownerId"] == owner)
        .ok_or_else(|| Error::bad("仅支持删除自定义技能"))?;
    entries.remove(index);
    store::save(&store::file(&state, "skills.json"), &data).await?;
    Ok(Json(json!({"ok":true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_overrides_and_custom_visibility_are_independent() {
        let data = json!({"disabledTokens":["old"],"customSkills":[{"token":"legacy","enabled":false}],"disabledByOwner":{"bob":["a"]}});
        assert_eq!(disabled(&data, "bob"), vec![json!("a")]);
        assert_eq!(
            disabled(&data, "alice"),
            vec![json!("old"), json!("legacy")]
        );
        let row = json!({"ownerId":"alice","token":"x"});
        assert!(custom_view(&row, "bob").is_none());
        assert!(custom_view(&row, "alice").unwrap().get("ownerId").is_none());
        let legacy = json!({"token":"old"});
        assert_eq!(
            custom_view(&legacy, "alice").unwrap()["category"],
            "builtin"
        );
    }

    #[test]
    fn reads_multiline_frontmatter() {
        let (name, description) =
            metadata("---\nname: example\ndescription: >-\n  hello\n  world\n---\nbody");
        assert_eq!(name, "example");
        assert_eq!(description, "hello world");
    }
}
