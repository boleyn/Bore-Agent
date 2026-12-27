use super::*;
use axum::{
    body::Body,
    http::{Method, header},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use object_store::{Attribute, ObjectStore, path::Path, signer::Signer};
use std::io::{Cursor, Write};

type Reply = Result<Response, Error>;

pub(crate) async fn load(
    s: &AppState,
    uid: &str,
    token: &str,
    ownerless: bool,
) -> Result<Document, Error> {
    sources::safe_token(token)?;
    let project = projects(s)
        .find_one(doc! {"token":token})
        .await?
        .ok_or_else(Error::missing)?;
    let owner = project.get_str("userId").unwrap_or_default();
    if !(owner == uid || ownerless && owner.is_empty()) {
        return Err(Error::forbidden());
    }
    Ok(project)
}
fn relative(path: &str) -> Result<&str, Error> {
    let name = path.trim_start_matches('/');
    if name.contains(['\\', '\0']) || name.split('/').any(|p| matches!(p, "" | "." | "..")) {
        return Err(Error::bad("文件路径无效"));
    }
    Ok(name)
}
fn revision(v: &str) -> bool {
    v.len() == 32
        && v.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

async fn file(token: &str, q: &HashMap<String, String>, action: &str) -> Reply {
    let name = relative(q.get("path").ok_or_else(|| Error::bad("缺少 path 参数"))?)?;
    let store = storage::store(false)?;
    let versions = format!("projects/{token}/artifact-versions");
    if action == "versions" {
        let root = Path::parse(&versions).map_err(Error::internal)?;
        let mut list = store.list(Some(&root));
        let mut entries = Vec::new();
        let prefix = format!("{versions}/");
        while let Some(item) = list.try_next().await? {
            if let Some((version, path)) = item
                .location
                .as_ref()
                .strip_prefix(&prefix)
                .and_then(|v| v.split_once('/'))
                && path == name
                && revision(version)
            {
                entries.push((item.last_modified, version.to_owned()));
            }
        }
        entries.sort_unstable_by(|a, b| b.cmp(a));
        let versions:Vec<_>=entries.into_iter().map(|(time,id)|json!({"time":time.to_rfc3339_opts(chrono::SecondsFormat::Millis,true),"id":id})).collect();
        return Ok(Json(json!({"versions":versions})).into_response());
    }
    let version = q.get("version").map_or("", String::as_str);
    let key = if action == "view-url" || version.is_empty() {
        format!("projects/{token}/files/{name}")
    } else if revision(version) {
        format!("{versions}/{version}/{name}")
    } else {
        return Err(Error::missing());
    };
    let key = Path::parse(key).map_err(|_| Error::bad("文件路径无效"))?;
    if action == "view-url" {
        let url = store
            .signed_url(Method::GET, &key, Duration::from_secs(900))
            .await?;
        return Ok(Json(json!({"url":url.as_str()})).into_response());
    }
    let result = store.get(&key).await.map_err(crate::files::storage_error)?;
    let mime = result
        .attributes
        .get(&Attribute::ContentType)
        .map(|v| v.as_ref())
        .unwrap_or("application/octet-stream");
    preview(mime, result.meta.size)
        .body(Body::from_stream(result.into_stream()))
        .map_err(Error::internal)
}

fn preview(mime: &str, length: u64) -> axum::http::response::Builder {
    Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, length)
        .header(header::CACHE_CONTROL, "private, no-store, must-revalidate")
        .header("x-content-type-options", "nosniff")
        .header(
            "content-security-policy",
            "sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'",
        )
}

fn workspace_mime(path: &str, bytes: &[u8]) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        _ if !bytes.iter().take(8000).any(|b| *b == 0) && std::str::from_utf8(bytes).is_ok() => {
            "text/plain; charset=utf-8"
        }
        _ => "application/octet-stream",
    }
}

fn archive(files: Value) -> Result<Vec<u8>, Error> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut count = 0;
    for (name, file) in files.as_object().ok_or_else(Error::missing)? {
        let Ok(name) = relative(name) else { continue };
        if name.contains(':') {
            continue;
        }
        zip.start_file(name, opts).map_err(Error::internal)?;
        let text = file["code"].as_str().unwrap_or_default();
        if let Some((_, encoded)) = text
            .strip_prefix("data:")
            .and_then(|v| v.split_once(";base64,"))
            && let Ok(bytes) = STANDARD.decode(encoded)
        {
            zip.write_all(&bytes)?;
        } else {
            zip.write_all(text.as_bytes())?;
        }
        count += 1;
    }
    if count == 0 {
        return Err(Error::bad("项目文件为空，无法下载"));
    }
    Ok(zip.finish().map_err(Error::internal)?.into_inner())
}

async fn download(project: &Document, files: Value) -> Reply {
    let zip = tokio::task::spawn_blocking(move || archive(files))
        .await
        .map_err(Error::internal)??;
    let name = project.get_str("name").unwrap_or("project").trim();
    let name = if name.is_empty() { "project" } else { name };
    let name: String = name
        .chars()
        .take(180)
        .map(|c| {
            if c.is_control() || r#"\/:*?"<>|"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let ascii: String = name
        .chars()
        .map(|c| if c.is_ascii() { c } else { '_' })
        .collect();
    let encoded = percent_encoding::utf8_percent_encode(&name, crate::files::FILENAME_ESCAPE);
    Response::builder()
        .header(header::CONTENT_TYPE, "application/zip")
        .header(header::CACHE_CONTROL, "private, no-store, must-revalidate")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{ascii}.zip\"; filename*=UTF-8''{encoded}.zip"),
        )
        .body(Body::from(zip))
        .map_err(Error::internal)
}

pub(super) async fn read(State(s): State<AppState>, h: HeaderMap, Query(q): Params) -> Reply {
    let uid = id(&auth::user(&s, &h).await?)?;
    let token = q
        .get("token")
        .ok_or_else(|| Error::bad("缺少 token 参数"))?;
    let action = q.get("action").map_or("", String::as_str);
    if matches!(
        action,
        "local-files" | "local-view" | "workspace-files" | "workspace-view"
    ) {
        if h.get_all("sec-fetch-site")
            .iter()
            .any(|v| v == "cross-site" || v == "same-site")
        {
            return Err(Error::forbidden());
        }
        let project = load(&s, &uid, token, false).await?;
        // Old clients must not turn a local-only request into a cloud operation.
        if action.starts_with("local-")
            && project
                .get_document("workspace")
                .and_then(|w| w.get_str("kind"))
                != Ok("connector")
        {
            return Err(Error::forbidden());
        }
        if matches!(action, "local-files" | "workspace-files") {
            let files = devices::files::list(&s, &uid, &project).await?;
            return Ok(
                ([(header::CACHE_CONTROL, "private, no-store")], Json(files)).into_response(),
            );
        }
        let path = q.get("path").ok_or_else(|| Error::bad("缺少 path 参数"))?;
        let bytes = devices::files::read(&s, &uid, &project, path).await?;
        return preview(workspace_mime(path, &bytes), bytes.len() as u64)
            .body(Body::from(bytes))
            .map_err(Error::internal);
    }
    let ownerless = action != "versions"
        && !(action == "view" && q.get("version").is_some_and(|v| !v.is_empty()));
    let project = load(&s, &uid, token, ownerless).await?;
    if matches!(action, "versions" | "view" | "view-url") {
        return file(token, &q, action).await;
    }
    let contents = if action == "outputs" {
        outputs(&s, &project).await?
    } else {
        files(&s, &project).await?
    };
    if action == "download" {
        return download(&project, contents).await;
    }
    let mut data = metadata(&project)?;
    data["files"] = contents;
    data.as_object_mut().unwrap().remove("token");
    Ok(Json(data).into_response())
}

fn metadata(d: &Document) -> Result<Value, Error> {
    let mut data = json!({"dependencies":{},"sandpackCompileInfo":null});
    for key in [
        "token",
        "template",
        "name",
        "description",
        "dependencies",
        "sandpackCompileInfo",
        "updatedAt",
        "createdAt",
    ] {
        if let Some(v) = d.get(key) {
            data[key] = serde_json::to_value(v)?;
        }
    }
    Ok(data)
}
fn text(v: &Value) -> String {
    let raw = match v {
        Value::Null => return String::new(),
        Value::String(t) => t.clone(),
        _ => v.to_string(),
    };
    let mut n = 0;
    raw.chars()
        .take_while(|c| {
            n += c.len_utf16();
            n <= 4000
        })
        .collect::<String>()
        .trim()
        .to_owned()
}
fn timestamp(v: &Value) -> String {
    v.as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| {
            d.to_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        })
        .unwrap_or_else(now)
}
fn compile(v: &Value) -> Result<Value, Error> {
    if !v.is_object() {
        return Err(Error::bad("compileInfo 参数无效"));
    }
    let status = v["status"]
        .as_str()
        .filter(|v| matches!(*v, "idle" | "compiling" | "success" | "error"))
        .unwrap_or("unknown");
    let mut out = json!({"status":status,"updatedAt":timestamp(&v["updatedAt"])});
    for key in ["lastEventType", "lastEventText"] {
        let value = text(&v[key]);
        if !value.is_empty() {
            out[key] = json!(value);
        }
    }
    for (list, field, default) in [
        ("events", "type", "unknown"),
        ("logs", "method", "log"),
        ("errors", "", ""),
    ] {
        let mut items:Vec<_>=v[list].as_array().into_iter().flatten().rev().filter_map(|row|{
            if list=="errors"{let t=text(row);return (!t.is_empty()).then_some(Value::String(t));}
            if !row.is_object(){return None;}
            let tag=text(&row[field]);let message=text(&row["text"]);
            if tag.is_empty() && message.is_empty(){return None;}
            Some(json!({(field):if tag.is_empty(){default}else{&tag},"text":message,"timestamp":timestamp(&row["timestamp"])}))
        }).take(200).collect();
        items.reverse();
        out[list] = Value::Array(items);
    }
    Ok(out)
}

pub(super) async fn write(
    State(s): State<AppState>,
    method: Method,
    h: HeaderMap,
    Query(q): Params,
    Json(b): Json<Value>,
) -> Reply {
    let uid = id(&auth::user(&s, &h).await?)?;
    let token = q
        .get("token")
        .ok_or_else(|| Error::bad("缺少 token 参数"))?;
    let project = load(&s, &uid, token, true).await?;
    let action = q.get("action").map_or("files", String::as_str);
    let mut result = json!({"success":true});
    let mut fields = doc! {"updatedAt":now()};
    let patch = method == Method::PATCH;
    let single = action == "file" || b["path"].is_string() && b["code"].is_string();
    if patch || action == "compile-info" {
        let info = if patch {
            b.get("sandpackCompileInfo")
        } else {
            Some(&b["compileInfo"])
        };
        if let Some(info) = info {
            let info = compile(info)?;
            fields.insert("sandpackCompileInfo", bson::to_document(&info)?);
            result["sandpackCompileInfo"] = info;
        }
    }
    if patch || !single && !matches!(action, "compile-info" | "merge-files") {
        for key in ["name", "template", "description"] {
            if let Some(value) = b.get(key)
                && (key != "description" || patch)
            {
                fields.insert(
                    key,
                    value.as_str().ok_or_else(|| Error::bad("项目参数无效"))?,
                );
            }
        }
        if let Some(deps) = b.get("dependencies") {
            if !deps
                .as_object()
                .is_some_and(|obj| obj.values().all(Value::is_string))
            {
                return Err(Error::bad("依赖参数无效"));
            }
            fields.insert("dependencies", bson::to_document(deps)?);
        }
        if fields.contains_key("name") && project.get_document("workspace").is_err() {
            let dir = directories::allocate(
                &s.db,
                &uid,
                token,
                project.get_str("name").unwrap_or("项目"),
            )
            .await?;
            fields.insert("workspace", doc! {"kind":"remote-vm","directoryName":dir});
        }
    }
    if !patch && action != "compile-info" {
        if project.contains_key("files") || !project.contains_key("filesPath") {
            files(&s, &project).await?;
        }
        if single {
            let name = relative(param(&b, "path")?)?;
            let code = b["code"]
                .as_str()
                .ok_or_else(|| Error::bad("缺少 code 参数"))?;
            storage::upload(token, &json!({(name):{"code":code}})).await?;
        } else {
            let input = b
                .get("files")
                .filter(|v| v.is_object())
                .ok_or_else(|| Error::bad("缺少 files 参数"))?;
            if action == "merge-files" {
                if input.as_object().unwrap().is_empty() {
                    return Err(Error::bad("files 不能为空"));
                }
                storage::upload(token, input).await?;
            } else {
                storage::replace(token, input).await?;
            }
        }
        refresh_count(&s, token, doc! {"_id":&project["_id"],"token":token}).await?;
    }
    let updated = projects(&s)
        .find_one_and_update(
            doc! {"_id":&project["_id"],"token":token,"userId":project.get("userId")},
            doc! {"$set":fields},
        )
        .return_document(mongodb::options::ReturnDocument::After)
        .await?
        .ok_or_else(Error::missing)?;
    Ok(Json(if patch { metadata(&updated)? } else { result }).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions_and_paths_are_scoped() {
        assert!(revision("0123456789abcdef0123456789abcdef"));
        for name in ["", "/a/../b", "/a\\b", "a//b", "/./b"] {
            assert!(relative(name).is_err());
        }
        assert!(!revision("bad/file"));
    }
    #[test]
    fn zip_contains_binary_and_text_and_never_traverses() {
        use std::io::Read;
        let zip=archive(json!({"/a.bin":{"code":"data:application/octet-stream;base64,AP8="},"/b":{"code":"ok"},"../outside":{"code":"no"}})).unwrap();
        let mut parsed = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
        assert_eq!(parsed.len(), 2);
        let mut bytes = vec![];
        parsed
            .by_name("a.bin")
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(bytes, [0, 255]);
        assert!(archive(json!({})).is_err());
    }
    #[test]
    fn compile_log_is_bounded() {
        let data=compile(&json!({"logs":[{"text":"hello"}],"events":[],"status":"wrong","errors":(0..300).collect::<Vec<_>>()})).unwrap();
        assert_eq!(data["errors"][0], "100");
        assert_eq!(data["logs"][0]["method"], "log");
        assert_eq!(data["status"], "unknown");
    }
}
