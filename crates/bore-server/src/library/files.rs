use super::*;
use object_store::{ObjectStore, path::Path};
pub(super) fn md(path: &str) -> bool {
    matches!(
        path.rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "md" | "markdown"
    ) && path.contains('.')
}
pub(crate) fn markdown(title: &str) -> String {
    if md(title) {
        title.to_owned()
    } else {
        format!("{title}.md")
    }
}
pub(crate) fn attachment(title: &str, content: Bytes) -> Reply {
    let mime = if md(title) {
        "text/markdown; charset=utf-8"
    } else {
        "application/octet-stream"
    };
    let name = percent_encoding::utf8_percent_encode(title, percent_encoding::NON_ALPHANUMERIC);
    Ok((
        [
            ("Content-Type", mime.to_owned()),
            (
                "Content-Disposition",
                format!("attachment; filename*=UTF-8''{name}"),
            ),
            ("X-Content-Type-Options", "nosniff".into()),
            ("Cache-Control", "private, no-store".into()),
        ],
        content,
    )
        .into_response())
}
pub(super) async fn remove(owner: &str, key: &str, path: &str) -> Result<(), Error> {
    if path != format!("library/{owner}/{key}") {
        return Err(invalid());
    }
    storage::store(false)?.delete(&Path::from(path)).await?;
    Ok(())
}
pub(crate) fn preview(title: &str, original: &str) -> String {
    if let Some((_, ext)) = original.rsplit_once('.')
        && (1..=12).contains(&ext.len())
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        && !title
            .to_ascii_lowercase()
            .ends_with(&format!(".{}", ext.to_ascii_lowercase()))
    {
        format!("{title}.{ext}")
    } else {
        title.into()
    }
}
pub(crate) fn storage_error(e: object_store::Error) -> Error {
    if matches!(e, object_store::Error::NotFound { .. }) {
        Error::missing()
    } else {
        Error::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "文件存储暂时不可用，请稍后重试。",
        )
    }
}
pub(super) async fn download(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Query<Params>,
) -> Reply {
    let uid = id(&auth::user(&s, &h).await?)?;
    let key = q.get("id").ok_or_else(invalid)?;
    let item=col(&s,PAGES).find_one(doc!{"owner":&uid,"kind":"上传","_id":object(key)?,"deleted":{"$ne":true},"purging":{"$ne":true}}).await?.ok_or_else(Error::missing)?;
    let expected = format!("library/{uid}/{key}");
    if item.get_str("storageKey") != Ok(expected.as_str()) {
        return Err(Error::missing());
    }
    let path = Path::from(expected);
    let bytes = storage::store(false)?
        .get(&path)
        .await
        .map_err(storage_error)?
        .bytes()
        .await
        .map_err(storage_error)?;
    let title = preview(
        item.get_str("name").unwrap_or_default(),
        item.get_str("originalName").unwrap_or_default(),
    );
    attachment(&title, bytes)
}

pub(super) async fn upload(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Query<Params>,
    bytes: Bytes,
) -> Reply {
    let user = auth::user(&s, &h).await?;
    let uid = id(&user)?;
    if bytes.len() > 10 * 1024 * 1024 {
        return Err(Error::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "文件超过上传大小限制",
        ));
    }
    let title = q.get("name").ok_or_else(invalid)?;
    if title.trim().is_empty()
        || !bounded(title, 255)
        || title.chars().any(|c| matches!(c, '/' | '\\') || c < ' ')
    {
        return Err(invalid());
    }
    let stamp = now();
    let oid = ObjectId::new();
    let key = oid.to_hex();
    let path = format!("library/{uid}/{key}");
    let template = q.get("fromTemplate").is_some_and(|v| v == "1");
    let mut row = doc! {"_id":oid,"storageKey":&path,"owner":&uid,"name":title,"time":&stamp,"createdAt":&stamp,
    "size":bytes.len() as i64,"kind":"上传","fromTemplate":template,"originalName":title};
    let mut result = json!({"id":key,"kind":"上传","name":title,"path":title,"directUpload":true,"fromTemplate":template,
        "createdAt":stamp,"time":stamp,"createdBy":display(&user),"permission":"所有者","size":bytes.len(),
        "token":"","project":"","conversation":"","chatId":""});
    if let Some(parent) = q.get("folderId") {
        pages::folder(&s, &uid, parent, false).await.map_err(|e| {
            if e.0 == StatusCode::BAD_REQUEST {
                Error::missing()
            } else {
                e
            }
        })?;
        row.insert("folderId", parent);
        result["folderId"] = json!(parent);
    }
    if let Some(kind) = q.get("referenceType") {
        let label = q
            .get("referenceName")
            .map(String::as_str)
            .unwrap_or_default();
        let ext = title
            .rsplit_once('.')
            .map(|(_, s)| s.to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(kind.as_str(), "我" | "宠物" | "朋友" | "空间" | "其他")
            || !bounded(label, 120)
            || !matches!(
                ext.as_str(),
                "png" | "jpeg" | "jpg" | "webp" | "gif" | "avif"
            )
        {
            return Err(invalid());
        }
        row.insert("reference", doc! {"type":kind,"name":label.trim()});
        result["reference"] = json!({"type":kind,"name":label.trim()});
    }
    let store = storage::store(false)?;
    let target = Path::from(path);
    store
        .put(&target, bytes.into())
        .await
        .map_err(storage_error)?;
    if let Err(e) = col(&s, PAGES).insert_one(row).await {
        let _ = store.delete(&target).await;
        return Err(e.into());
    }
    Ok((StatusCode::CREATED, Json(result)).into_response())
}

pub(super) fn paths(token: &str, path: &str, version: &str) -> Result<(Path, Path), Error> {
    let rel = path.trim_start_matches('/');
    if !valid_key(token)
        || !hex_id(version, 32)
        || rel.contains(['\\', '\0'])
        || rel.split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return Err(invalid());
    }
    Ok((
        Path::parse(format!("projects/{token}/files/{rel}")).map_err(|_| invalid())?,
        Path::parse(format!(
            "projects/{token}/artifact-versions/{version}/{rel}"
        ))
        .map_err(|_| invalid())?,
    ))
}

pub(super) async fn restore(s: &AppState, uid: &str, body: &Value, rows: &[Value]) -> Reply {
    let key = param(body, "id")?;
    let expected = param(body, "head")?;
    if !hex_id(key, 64) || !hex_id(expected, 64) {
        return Err(invalid());
    }
    let eligible = |v: &&Value| v["kind"] == "生成" && v["deleted"] != true;
    let source = rows
        .iter()
        .filter(eligible)
        .find(|v| v["id"] == key && v["version"].is_string())
        .ok_or_else(Error::missing)?;
    let head = rows
        .iter()
        .filter(eligible)
        .find(|v| {
            ["token", "chatId", "path"]
                .iter()
                .all(|k| v[*k] == source[*k])
        })
        .ok_or_else(conflict)?;
    let token = param(source, "token")?;
    let path = param(source, "path")?;
    let result_key = digest(json!(["restore", expected]));
    let preference = doc! {"owner":uid,"_id":format!("{uid}/{result_key}"),"$or":[{"purged":true},{"deleted":true}]};
    if col(s, SETTINGS).find_one(preference).await?.is_some() {
        return Err(conflict());
    }
    if head["id"] == result_key && head["version"] == source["version"] {
        return Ok(Json(head).into_response());
    }
    if head["id"] != expected || expected == key || !head["version"].is_string() {
        return Err(conflict());
    }
    let (live, current) = paths(token, path, param(head, "version")?)?;
    let (_, prior) = paths(token, path, param(source, "version")?)?;
    let store = storage::store(false)?;
    let (object, version, old) =
        tokio::try_join!(store.get(&live), store.get(&current), store.get(&prior))
            .map_err(storage_error)?;
    let attributes = object.attributes.clone();
    let (bytes, current_bytes, old_bytes) =
        tokio::try_join!(object.bytes(), version.bytes(), old.bytes()).map_err(storage_error)?;
    if bytes != current_bytes && bytes != old_bytes {
        return Err(conflict());
    }
    let stamp = chrono::DateTime::parse_from_rfc3339(string(head, "time"))
        .ok()
        .map(|d| d.timestamp_millis() + 1)
        .unwrap_or_default()
        .max(chrono::Utc::now().timestamp_millis());
    let mut result = head.clone();
    result["id"] = json!(result_key);
    result["version"] = source["version"].clone();
    result["size"] = json!(old_bytes.len());
    result["time"] = json!(
        chrono::DateTime::from_timestamp_millis(stamp)
            .ok_or_else(invalid)?
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    );
    let mut entry = bson::to_document(&result)?;
    entry.insert("owner", uid);
    entry.insert("pending", true);
    let filter = doc! {"owner":uid,"_id":&result_key};
    let restores = col(s, RESTORES);
    let saved = restores
        .find_one_and_update(filter.clone(), doc! {"$setOnInsert":entry})
        .upsert(true)
        .return_document(ReturnDocument::After)
        .await?
        .ok_or_else(conflict)?;
    if saved.get_str("version") != Ok(string(source, "version")) {
        return Err(conflict());
    }
    if saved.get_bool("pending").unwrap_or_default() {
        if bytes != old_bytes {
            store
                .put_opts(
                    &live,
                    old_bytes.into(),
                    object_store::PutOptions {
                        attributes,
                        ..Default::default()
                    },
                )
                .await
                .map_err(storage_error)?;
        }
        col(s, "projects")
            .update_one(
                doc! {"token":token,"userId":uid},
                doc! {"$set":{"updatedAt":now(),"filesPath":format!("projects/{token}/files")}},
            )
            .await?;
        restores
            .update_one(filter, doc! {"$unset":{"pending":""}})
            .await?;
    }
    result["time"] = json!(saved.get("time"));
    Ok(Json(result).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_keep_preview_extensions_and_paths_stay_in_project() {
        assert_eq!(markdown("TITLE.MD"), "TITLE.MD");
        assert_eq!(preview("表格", "source.xlsx"), "表格.xlsx");
        assert_eq!(preview("report.XLSX", "source.xlsx"), "report.XLSX");
        let version = "a".repeat(32);
        assert!(paths("abc", "/../other/file", &version).is_err());
        assert!(paths("abc", "/file", "not-a-version").is_err());
        let (live, archive) = paths("abc", "/sub/文件.csv", &version).unwrap();
        assert_eq!(live.as_ref(), "projects/abc/files/sub/文件.csv");
        assert_eq!(
            archive.as_ref(),
            format!("projects/abc/artifact-versions/{version}/sub/文件.csv")
        );
    }
}
