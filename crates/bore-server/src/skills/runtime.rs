use super::*;
use axum::extract::Query;
use futures_util::TryStreamExt;
use object_store::{ObjectStore, path::Path as ObjectPath};
use std::collections::{BTreeMap, HashMap, HashSet};

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("").trim()
}

fn entry(name: &str, desc: &str, location: &str, relative: &str, empty: bool) -> Value {
    let issues = if empty {
        json!([{"name":name,"location":relative,"message":"SKILL.md 内容为空","code":"empty_skill_file"}])
    } else {
        json!([])
    };
    let description = desc
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(240)
        .collect::<String>();
    json!({"name":name,"description":description,"location":location,"relativeLocation":relative,"isLoadable":!empty,"issues":issues})
}

fn path(item: &Value) -> String {
    let token = text(item, "token");
    if item["category"] == "builtin" && item["templateKey"] == token {
        format!("/skills/{token}/SKILL.md")
    } else {
        format!("managed:{token}/SKILL.md")
    }
}

fn skill_folder(path: &str) -> Option<&str> {
    let (dir, file) = path.split_once('/')?;
    (!dir.is_empty() && !matches!(dir, "." | "..") && file.eq_ignore_ascii_case("SKILL.md"))
        .then_some(dir)
}

async fn project_entries(
    state: &AppState,
    user: &Document,
    token: &str,
) -> Result<Vec<Value>, Error> {
    let project = state
        .db
        .collection::<Document>("projects")
        .find_one(mongodb::bson::doc! {"token":token,"userId":crate::id(user)?})
        .projection(mongodb::bson::doc! {"_id":1,"fileCount":1})
        .await?
        .ok_or_else(Error::forbidden)?;
    if json!(project.get("fileCount")) == 0 {
        return Ok(vec![]);
    }
    let store = crate::storage::store(false)?;
    let root =
        ObjectPath::parse(format!("projects/{token}/files/skills")).map_err(Error::internal)?;
    let mut objects = store.list(Some(&root));
    let mut result = Vec::new();
    let mut total = 0;
    while let Some(file) = objects.try_next().await? {
        let Some(rel) = file
            .location
            .as_ref()
            .strip_prefix(root.as_ref())
            .and_then(|s| s.strip_prefix('/'))
        else {
            continue;
        };
        let Some(dir) = skill_folder(rel) else {
            continue;
        };
        total += file.size;
        if total > 16 * 1024 * 1024 || result.len() >= 500 {
            return Err(Error::bad("项目技能超出读取上限"));
        }
        let bytes = store.get(&file.location).await?.bytes().await?;
        let content = String::from_utf8_lossy(&bytes);
        let (name, desc) = metadata(&content);
        let name = if name.is_empty() { dir } else { &name };
        let desc = if desc.is_empty() {
            content
                .trim()
                .split("\n\n")
                .next()
                .unwrap_or("No description")
        } else {
            &desc
        };
        let relative = format!("/skills/{rel}");
        result.push(entry(
            name,
            desc,
            &format!("project:{token}:{relative}"),
            &relative,
            content.trim().is_empty(),
        ));
    }
    Ok(result)
}

async fn snapshot(state: &AppState, user: &Document, token: &str) -> Result<Value, Error> {
    let mut entries = Vec::new();
    for item in available(state, user).await {
        let location = path(&item);
        let relative = location.strip_prefix("/skills").unwrap_or(&location);
        entries.push(entry(
            text(&item, "name"),
            text(&item, "description"),
            &location,
            relative,
            false,
        ));
    }
    let root = if token.is_empty() {
        "/skills".to_string()
    } else {
        entries.extend(project_entries(state, user, token).await?);
        format!("/skills + project:{token}")
    };
    entries.sort_by(|a, b| text(a, "location").cmp(text(b, "location")));
    let mut duplicates: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut names = HashSet::new();
    for item in &entries {
        if item["isLoadable"] == true {
            let name = text(item, "name");
            names.insert(name);
            duplicates
                .entry(name.to_lowercase())
                .or_default()
                .push(text(item, "location"));
        }
    }
    duplicates.retain(|_, v| v.len() > 1);
    Ok(
        json!({"scannedAt":store::now(),"rootDir":root,"total":entries.len(),"loadable":names.len(),"duplicateNames":duplicates,"skills":entries}),
    )
}

pub(super) async fn list(
    State(state): State<AppState>,
    h: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, Error> {
    let user = auth::user(&state, &h).await?;
    let token = params
        .get("projectToken")
        .map(|s| s.trim())
        .unwrap_or_default();
    Ok(Json(snapshot(&state, &user, token).await?))
}
pub(super) async fn reload(
    State(state): State<AppState>,
    h: HeaderMap,
) -> Result<Json<Value>, Error> {
    let user = auth::user(&state, &h).await?;
    let mut value = snapshot(&state, &user, "").await?;
    value.as_object_mut().unwrap().remove("skills");
    value["ok"] = json!(true);
    Ok(Json(value))
}
pub(super) async fn named(
    State(state): State<AppState>,
    h: HeaderMap,
    Path(name): Path<String>,
) -> Result<(StatusCode, Json<Value>), Error> {
    let user = auth::user(&state, &h).await?;
    let catalog = available(&state, &user).await;
    let Some(item) = catalog
        .iter()
        .find(|s| text(s, "name").to_lowercase() == name.trim().to_lowercase())
    else {
        return Ok((
            StatusCode::NOT_FOUND,
            Json(
                json!({"error":"未找到技能","available":catalog.iter().map(|s|&s["name"]).collect::<Vec<_>>()}),
            ),
        ));
    };
    let location = path(item);
    let base = location.trim_end_matches("/SKILL.md");
    let mut files = vec![];
    let token = text(item, "token");
    if base.starts_with("/skills/")
        && !token.contains(['/', '\\'])
        && !matches!(token, "" | "." | "..")
    {
        let dir = state.root.join("skills").join(token);
        if fs::symlink_metadata(&dir).await.is_ok_and(|m| m.is_dir()) {
            let mut entries = fs::read_dir(dir).await?;
            while let Some(file) = entries.next_entry().await? {
                if file.file_type().await?.is_file() {
                    files.push(format!("{base}/{}", file.file_name().to_string_lossy()));
                }
                if files.len() >= 10 {
                    break;
                }
            }
        }
    }
    if files.is_empty() {
        files.push(location.clone());
    }
    let front = frontmatter(text(item, "content"));
    Ok((
        StatusCode::OK,
        Json(json!({
            "name":item["name"], "description":item["description"], "body":item["content"],
            "license":front["license"],"compatibility":front["compatibility"],"metadata":front["metadata"],
            "location":location,"relativeLocation":location.strip_prefix("/skills").unwrap_or(&location),
            "baseDir":base, "sampledFiles":files
        })),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_direct_skill_markdown_is_exposed_and_virtual_paths_are_stable() {
        assert_eq!(skill_folder("report/SKILL.md"), Some("report"));
        for path in [
            "../SKILL.md",
            "sub/extra/SKILL.md",
            ".aistudio/skills/report/SKILL.md",
            "report/README.md",
        ] {
            assert!(skill_folder(path).is_none());
        }
        let file = json!({"category":"builtin","token":"report","templateKey":"report"});
        assert_eq!(path(&file), "/skills/report/SKILL.md");
        let details = frontmatter(
            "---\r\nname: report # comment\r\ndescription: >-\r\n  Analyze a report:\r\n  explain findings.\r\nmetadata:\r\n  author: team\r\n---\r\nbody",
        );
        assert_eq!(
            details["description"],
            "Analyze a report: explain findings."
        );
        assert_eq!(details["metadata"]["author"], "team");
    }
}
