//! Shared file loading for projects, previews, shares and cloud workers.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use object_store::{Attribute, ObjectStore, path::Path};

pub(super) fn safe_token(token: &str) -> Result<(), Error> {
    if token.is_empty()
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(Error::bad("无效的项目标识"));
    }
    Ok(())
}

pub(super) fn prefix(token: &str) -> Result<Path, Error> {
    safe_token(token)?;
    Path::parse(format!("projects/{token}/files")).map_err(Error::internal)
}

pub(crate) async fn refresh_count(s: &AppState, token: &str, scope: Document) -> Result<(), Error> {
    let root = prefix(token)?;
    let count = storage::store(false)?
        .list(Some(&root))
        .try_fold(0_i64, |n, _| async move { Ok(n + 1) })
        .await?;
    let result=projects(s).update_one(scope,doc!{"$set":{"fileCount":count,"filesPath":root.as_ref(),"updatedAt":now(),"legacyFilesMigrated":true},"$unset":{"files":""}}).await?;
    if result.matched_count == 0 {
        return Err(Error::missing());
    }
    Ok(())
}

pub(super) fn encode(name: &str, mime: &str, bytes: &[u8]) -> String {
    let mime = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let ext = name
        .rsplit_once('.')
        .map(|(_, x)| x.to_ascii_lowercase())
        .unwrap_or_default();
    let kind = if mime.starts_with("image/") {
        &mime
    } else {
        match ext.as_str() {
            "png" => "image/png",
            "jpeg" | "jpg" => "image/jpeg",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "svg" => "image/svg+xml",
            "bmp" => "image/bmp",
            "ico" => "image/x-icon",
            "avif" => "image/avif",
            _ if mime.starts_with("text/")
                || matches!(
                    mime.as_str(),
                    "" | "application/json"
                        | "application/ld+json"
                        | "application/xml"
                        | "application/javascript"
                        | "application/x-javascript"
                        | "application/typescript"
                        | "application/x-typescript"
                        | "application/ecmascript"
                        | "application/x-www-form-urlencoded"
                        | "application/graphql"
                        | "application/yaml"
                        | "application/x-yaml"
                        | "application/toml"
                ) =>
            {
                match std::str::from_utf8(bytes) {
                    Ok(text) if !text.contains('\0') => return text.to_owned(),
                    _ => "application/octet-stream",
                }
            }
            _ => &mime,
        }
    };
    format!("data:{kind};base64,{}", STANDARD.encode(bytes))
}

async fn stored(token: &str) -> Result<Value, Error> {
    let root = prefix(token)?;
    let store = storage::store(false)?;
    let entries = store
        .list(Some(&root))
        .map_ok(|meta| {
            let store = &store;
            let root = &root;
            async move {
                let name = meta
                    .location
                    .as_ref()
                    .strip_prefix(root.as_ref())
                    .filter(|n| n.starts_with('/') && n.len() > 1)
                    .ok_or_else(|| Error::bad("文件路径无效"))?;
                let obj = store.get(&meta.location).await?;
                let mime = obj
                    .attributes
                    .get(&Attribute::ContentType)
                    .map(|v| v.as_ref().to_owned())
                    .unwrap_or_default();
                let bytes = obj.bytes().await?;
                Ok::<_, Error>((name.to_owned(), json!({"code":encode(name,&mime,&bytes)})))
            }
        })
        .map_err(Error::from)
        .try_buffer_unordered(6)
        .try_collect()
        .await?;
    Ok(Value::Object(entries))
}

async fn legacy_dir(root: PathBuf) -> Result<Value, Error> {
    if !tokio::fs::try_exists(&root).await? {
        return Ok(json!({}));
    }
    tokio::task::spawn_blocking(move || {
        let mut entries = json!({});
        for row in walkdir::WalkDir::new(&root).follow_root_links(false) {
            let entry = row.map_err(Error::internal)?;
            if !entry.file_type().is_file() {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(&root)
                .map_err(Error::internal)?
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = std::fs::read(entry.path())?;
            entries[format!("/{rel}")] = json!({"code":encode(&rel, "", &bytes)});
        }
        Ok(entries)
    })
    .await
    .map_err(Error::internal)?
}

pub(crate) async fn files(s: &AppState, project: &Document) -> Result<Value, Error> {
    let token = project.get_str("token").map_err(Error::internal)?;
    safe_token(token)?;
    // Keep legacy data until uploads and metadata updates have both succeeded.
    // Do not resurrect a retired on-disk copy after an intentional empty save.
    let mut data = stored(token).await?;
    let inline = project.get_document("files").ok().filter(|v| !v.is_empty());
    let legacy = if let Some(old) = inline {
        serde_json::to_value(old)?
    } else if data.as_object().is_some_and(|m| m.is_empty())
        && project.get_bool("legacyFilesMigrated") != Ok(true)
    {
        legacy_dir(s.root.join("data/projects").join(token)).await?
    } else {
        Value::Null
    };
    if let Value::Object(old) = legacy
        && !old.is_empty()
    {
        let current = data.as_object_mut().ok_or_else(Error::missing)?;
        let pending: serde_json::Map<String, Value> = old
            .into_iter()
            .filter(|(path, _)| {
                !current.contains_key(&format!("/{}", path.trim_start_matches('/')))
            })
            .collect();
        if !pending.is_empty() {
            storage::upload(token, &Value::Object(pending)).await?;
            data = stored(token).await?;
        }
        refresh_count(s, token, doc! {"token":token,"_id":project.get("_id")}).await?;
    }
    if data.as_object().is_some_and(|m| m.is_empty())
        && project
            .get("fileCount")
            .and_then(|v| v.as_i64().or_else(|| v.as_i32().map(i64::from)))
            .unwrap_or(0)
            > 0
    {
        return Err(Error::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "项目文件缺失，请检查对象存储配置",
        ));
    }
    Ok(data)
}

fn filter(mut files: Value, starter: &Value) -> Value {
    if let Some(entries) = files.as_object_mut() {
        entries.retain(|name, file| {
            let normalized = name.replace('\\', "/");
            let rel = normalized.trim_start_matches('/');
            !matches!(rel.split('/').next(), Some(".aistudio" | ".files"))
                && file["code"] != starter[format!("/{rel}")]["code"]
        });
    }
    files
}

pub(crate) async fn outputs(s: &AppState, project: &Document) -> Result<Value, Error> {
    let files = files(s, project).await?;
    let template_name = match project.get_str("template").unwrap_or_default() {
        "vite-vue" => "vue",
        t @ ("react" | "vue" | "vite-react" | "nextjs") => t,
        _ => "",
    };
    let starter = if !template_name.is_empty()
        && tokio::fs::try_exists(
            s.root
                .join("data/project-templates")
                .join(template_name)
                .join("manifest.json"),
        )
        .await?
    {
        template(s, template_name).await?.0
    } else {
        Value::Null
    };
    Ok(filter(files, &starter))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn outputs_hide_only_runtime_and_unchanged_starters() {
        let files = json!({"/.aistudio/skills/base":{"code":"internal"},".files\\upload":{"code":"attached"},"/App.js":{"code":"starter"},"/styles.css":{"code":"edited"},"/report.txt":{"code":"ok"},"/skills/custom/SKILL.md":{"code":"custom"}});
        let starter = json!({"/App.js":{"code":"starter"},"/styles.css":{"code":"original"}});
        assert_eq!(
            filter(files, &starter),
            json!({"/styles.css":{"code":"edited"},"/report.txt":{"code":"ok"},"/skills/custom/SKILL.md":{"code":"custom"}})
        );
        assert_eq!(filter(json!({}), &starter), json!({}));
    }
    #[test]
    fn binary_is_not_lossily_decoded() {
        assert_eq!(
            encode("legacy.bin", "", &[0, 255]),
            "data:application/octet-stream;base64,AP8="
        );
        assert_eq!(
            encode("legacy.bin", "", &[0, 0]),
            "data:application/octet-stream;base64,AAA="
        );
        assert_eq!(
            encode("a.jpg", "application/octet-stream", &[0xff]),
            "data:image/jpeg;base64,/w=="
        );
        assert_eq!(
            encode("a", "application/pdf", &[0xff]),
            "data:application/pdf;base64,/w=="
        );
        assert_eq!(
            encode("a", "text/plain;charset=utf-8", "周报".as_bytes()),
            "周报"
        );
    }
}
