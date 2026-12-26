//! Build one per-turn view of the operator's skill files and account settings.
//! Project-specific overrides are applied by the workspace client before seed.
use super::*;
use crate::{cloud::encode_file, plugins};
use serde_json::Map;
use std::{collections::HashSet, path::Path as FsPath};
use walkdir::WalkDir;

fn managed(data: &Value, owner: &str, hidden: &[Value], selected: &Value) -> Vec<Value> {
    let requested = selected.as_array().map(|rows| {
        rows.iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_lowercase())
            .collect::<HashSet<_>>()
    });
    let mut seen = HashSet::new();
    data["customSkills"].as_array().into_iter().flatten().filter_map(|record|{
        let row=custom_view(record,owner)?;
        let enabled=if row["category"]=="builtin" {!hidden.contains(&row["token"])} else {row["enabled"]==true};
        let name=row["name"].as_str()?.to_lowercase();
        if !enabled || requested.as_ref().is_some_and(|set|!set.contains(&name)) || !seen.insert(name){return None}
        let token=row["token"].as_str()?;
        Some(json!({"name":row["name"],"description":row["description"],"content":row["content"],"path":format!("managed:{token}/SKILL.md")}))
    }).collect()
}

fn resource(path: &str, bytes: &[u8]) -> bool {
    let Some((folder, file)) = path.split_once('/') else {
        return false;
    };
    let Some((_, ext)) = file.rsplit_once('.') else {
        return false;
    };
    bytes.len() <= 128 * 1024
        && !file.contains('/')
        && matches!(folder, "references" | "scripts" | "agents")
        && matches!(
            ext.to_ascii_lowercase().as_str(),
            "md" | "txt" | "json" | "yaml" | "yml" | "py" | "sh" | "js" | "ts"
        )
}

fn system(root: &FsPath, disabled: &[Value]) -> Result<(Map<String, Value>, Vec<Value>), Error> {
    let mut files = Map::new();
    let mut resources = Map::new();
    let mut skills = Vec::new();
    if !root.try_exists()? {
        return Ok((files, Vec::new()));
    }
    for entry in WalkDir::new(root)
        .follow_root_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            !(name.starts_with('.')
                || matches!(name.as_ref(), "node_modules" | "__pycache__")
                || e.depth() == 1 && disabled.iter().any(|t| t.as_str() == Some(&name)))
        })
    {
        let entry = entry.map_err(Error::internal)?;
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(root)
            .map_err(Error::internal)?
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        if relative.contains('\\') {
            continue;
        }
        let raw = match std::fs::read(entry.path()) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        files.insert(
            format!("/skills/{relative}"),
            json!({"code":encode_file(&raw)}),
        );
        let Some((token, name)) = relative.split_once('/') else {
            continue;
        };
        if name == "SKILL.md" {
            let content = String::from_utf8_lossy(&raw);
            let (skill, desc) = metadata(&content);
            skills.push((
                token.to_owned(),
                json!({"name":if skill.is_empty(){token}else{&skill},
                "description":if desc.is_empty(){"内置技能模块"}else{&desc},
                "content":content,"path":format!("builtin:{relative}")}),
            ));
        } else if resource(name, &raw) {
            resources.entry(token).or_insert_with(|| json!({}))[name] =
                json!(String::from_utf8_lossy(&raw));
        }
    }
    skills.sort_by(|a, b| a.0.cmp(&b.0));
    let skills = skills
        .into_iter()
        .map(|(token, mut item)| {
            item["resources"] = resources.remove(&token).unwrap_or_else(|| json!({}));
            item
        })
        .collect();
    Ok((files, skills))
}

pub(crate) async fn runtime_config(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let owner = crate::id(&crate::internal_user(&s, &h).await?)?;
    let (state, (policy, configs)) = tokio::try_join!(
        records(&s),
        plugins::runtime(&s, &owner, body["subagent"] == true)
    )?;
    let hidden = disabled(&state, &owner);
    let mut available = managed(&state, &owner, &hidden, &body["selectedSkills"]);
    let root = s.root.join("skills");
    let disabled = hidden.clone();
    let (files, builtins) = tokio::task::spawn_blocking(move || system(&root, &disabled))
        .await
        .map_err(Error::internal)??;
    available.extend(builtins);
    let mut result = json!({"policy":policy,"mcp":configs,"disabled":hidden});
    result["files"] = Value::Object(files);
    result["skills"] = Value::Array(available);
    Ok(Json(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn account_selection_and_shared_defaults_do_not_cross_owners() {
        let state = json!({"customSkills":[
            {"token":"a","name":"Alpha","ownerId":"a","enabled":true},
            {"token":"b","name":"Beta","ownerId":"b","enabled":true},
            {"token":"dup","name":"ALPHA","ownerId":"a","enabled":true},
            {"token":"deny","name":"Hidden","ownerId":"a","enabled":false},
            {"token":"shared","name":"Shared","enabled":false}
        ],"disabledByOwner":{"a":[]}});
        let for_user =
            |uid: &str, selected: Value| managed(&state, uid, &disabled(&state, uid), &selected);
        let all = for_user("a", Value::Null);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0]["path"], "managed:a/SKILL.md");
        assert_eq!(for_user("b", Value::Null).len(), 1);
        assert!(for_user("a", json!([])).is_empty());
        let requested = for_user("a", json!([" alpha ", "beta"]));
        assert_eq!(requested.len(), 1);
        assert_eq!(requested[0]["name"], "Alpha");
    }

    #[test]
    fn runtime_overlay_preserves_binary_assets_and_filters_resources() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for path in [
            "extractor/references",
            "extractor/scripts",
            "disabled",
            ".hidden",
            "extractor/node_modules",
        ] {
            fs::create_dir_all(root.join(path)).unwrap();
            fs::write(root.join(path).join("index.js"), "export default {}").unwrap();
        }
        fs::write(
            root.join("extractor/SKILL.md"),
            "---\nname: pdf-text-extractor\n---\nExtract PDF text.",
        )
        .unwrap();
        fs::write(root.join("extractor/image.png"), [137, 80, 78, 71, 0, 255]).unwrap();
        fs::write(
            root.join("extractor/references/large.md"),
            vec![0; 128 * 1024 + 1],
        )
        .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            root.join("disabled/index.js"),
            root.join("extractor/scripts/link.js"),
        )
        .unwrap();
        let (files, skills) = system(root, &[json!("disabled")]).unwrap();
        assert_eq!(files.len(), 5);
        assert_eq!(
            files["/skills/extractor/image.png"]["code"],
            "data:application/octet-stream;base64,iVBORwD/"
        );
        assert_eq!(skills[0]["name"], "pdf-text-extractor");
        assert_eq!(
            skills[0]["resources"],
            json!({"references/index.js":"export default {}","scripts/index.js":"export default {}"})
        );
    }
}
