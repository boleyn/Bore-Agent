//! Private adapter for the tool runtime. Database identifiers, snapshot retention
//! and object-store prefixes are all resolved on this side of the boundary.
use super::*;
mod attachments;
mod diagnostics;
use uuid::Uuid;

pub(crate) async fn bridge(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let uid = id(&crate::internal_user(&s, &headers).await?)?;
    let token = param(&body, "token")?;
    access(&s, &uid, token).await?;
    let action = param(&body, "action")?;
    let scope = doc! {"token":token,"userId":&uid};
    let project = projects(&s).find_one(scope.clone()).await?;
    if action == "compile" {
        let info = json!(project.as_ref().and_then(|p| p.get("sandpackCompileInfo")));
        return Ok(Json(diagnostics::report(&info, &body["options"])));
    }
    let (data, is_project) = if let Some(d) = project {
        sources::safe_token(token)?;
        (d, true)
    } else {
        (
            s.db.collection::<Document>("skills")
                .find_one(scope.clone())
                .await?
                .ok_or_else(Error::missing)?,
            false,
        )
    };
    match action {
        "load" => {
            let contents = if is_project {
                files(&s, &data).await?
            } else {
                json!(data.get("files"))
            };
            let uploads = attachments::load(token, &body["messages"], &contents).await;
            let mut result = json!({"kind":if is_project{"project"}else{"skill"},
                "name":data.get_str("name").unwrap_or_default(),"workspace":data.get("workspace")});
            result["files"] = contents;
            result["attachments"] = Value::Object(uploads.files);
            result["imageBlocks"] = Value::Array(uploads.images);
            Ok(Json(result))
        }
        "commit" => {
            if (body["kind"] == "project") != is_project {
                return Err(Error::forbidden());
            }
            let changed = &body["files"];
            if !changed.is_object() {
                return Err(Error::bad("无效的文件内容"));
            }
            snapshot(&s, token, &body).await?;
            if is_project {
                let version = if body["versioned"] == true {
                    let version = Uuid::new_v4().simple().to_string();
                    storage::upload_to(
                        &format!("projects/{token}/artifact-versions/{version}"),
                        changed,
                    )
                    .await?;
                    Some(version)
                } else {
                    None
                };
                storage::upload(token, changed).await?;
                refresh_count(&s, token, scope).await?;
                Ok(Json(json!({"version":version})))
            } else {
                let patch = skill_update(&data, changed)?;
                if s.db
                    .collection::<Document>("skills")
                    .update_one(scope, doc! {"$set":patch})
                    .await?
                    .matched_count
                    == 0
                {
                    return Err(Error::missing());
                }
                Ok(Json(json!({})))
            }
        }
        _ => Err(Error::missing()),
    }
}

fn skill_update(data: &Document, files: &Value) -> Result<Document, Error> {
    let current = data.get_str("name").unwrap_or_default();
    let mut merged = json!(data.get("files"));
    if !merged.is_object() {
        merged = json!({});
    }
    for (key, v) in files
        .as_object()
        .ok_or_else(|| Error::bad("无效的文件内容"))?
    {
        if key.starts_with("/skills/")
            && !key.contains(['\\', '\0'])
            && !key.split('/').any(|p| matches!(p, "." | ".."))
            && v["code"].is_string()
        {
            merged[key] = json!({"code":v["code"]});
        }
    }
    let mut patch = doc! {"updatedAt":now(),"files":bson::to_document(&merged)?};
    let preferred = format!("/skills/{current}/SKILL.md");
    let content = merged[&preferred]["code"].as_str().or_else(|| {
        merged.as_object()?.iter().find_map(|(path, v)| {
            (path.ends_with("/SKILL.md") && path.matches('/').count() == 3)
                .then(|| v["code"].as_str())
                .flatten()
        })
    });
    if let Some(content) = content.filter(|s| !s.is_empty()) {
        patch.insert("content", content);
        let (name, desc) = skills::metadata(content);
        if !name.is_empty() {
            let name = name
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("-")
                .to_ascii_lowercase();
            patch.insert("name", if name.is_empty() { "new-skill" } else { &name });
        }
        if !desc.is_empty() {
            patch.insert("description", desc.chars().take(1024).collect::<String>());
        }
    }
    Ok(patch)
}

async fn snapshot(s: &AppState, token: &str, body: &Value) -> Result<(), Error> {
    let table = s.db.collection::<Document>("chat_file_snapshots");
    let chat = param(body, "chatId")?;
    let message = param(body, "assistantMessageId")?;
    let files = bson::to_document(&body["before"])?;
    table
        .update_one(
            doc! {"token":token,"chatId":chat,"assistantMessageId":message},
            doc! {"$set":{"files":files,"createdAt":bson::DateTime::now()}},
        )
        .upsert(true)
        .await?;
    let mut older = table
        .find(doc! {"token":token,"chatId":chat})
        .projection(doc! {"_id":1})
        .sort(doc! {"createdAt":-1,"_id":-1})
        .skip(120)
        .await?;
    let mut ids = Vec::new();
    while let Some(d) = older.try_next().await? {
        if let Some(id) = d.get("_id") {
            ids.push(id.clone());
        }
    }
    if !ids.is_empty() {
        table
            .delete_many(doc! {"token":token,"chatId":chat,"_id":{"$in":ids}})
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skill_files_keep_existing_scripts_and_update_frontmatter() {
        let data =
            doc! {"name":"example","files":{"/skills/example/scripts/run":{"code":"echo ok"}}};
        let patch=skill_update(&data,&json!({"/skills/example/SKILL.md":{"code":"---\nname: My Skill\ndescription: Hello\n---\nbody"},"/skills/../secret":{"code":"no"}})).unwrap();
        assert_eq!(patch.get_str("name").unwrap(), "my-skill");
        assert_eq!(patch.get_str("description").unwrap(), "Hello");
        let files = patch.get_document("files").unwrap();
        assert!(files.contains_key("/skills/example/scripts/run"));
        assert_eq!(files.len(), 2);
    }
}
