//! Materialize only the current user turn. Never fetch a preview URL or
//! interpret an attachment as a destination outside the /.files directory.
use crate::{
    files::{self, path},
    projects::sources,
    storage,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{StreamExt, stream};
use object_store::{Attribute, ObjectStore, path::Path};
use serde_json::{Map, Value, json};

struct Asset {
    key: Path,
    image: bool,
    runtime: Option<String>,
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default().trim()
}

fn source(key: &str, token: &str) -> Option<Path> {
    if key.contains('\\')
        || !key
            .trim_start_matches('/')
            .starts_with(&format!("chat_uploads/{token}/"))
    {
        return None;
    }
    path::scoped(key, token, None).ok()
}

fn destination(token: &str, key: &Path, block: &Value) -> Option<String> {
    let raw = text(block, "storage_path");
    let relative = raw.trim_start_matches('/');
    if relative.starts_with(".files/") {
        if relative.contains('\\') || relative.len() > 1024 || relative.ends_with('/') {
            return None;
        }
        let path = Path::parse(relative).ok()?;
        return Some(format!("/{path}"));
    }
    if !raw.is_empty() && source(raw, token).as_ref() != Some(key) {
        return None;
    }
    let dest = path::mirror(token, key, text(block, "name")).ok()?;
    dest.as_ref()
        .strip_prefix(&format!("projects/{token}/files"))
        .map(str::to_owned)
}

fn requests(token: &str, messages: &Value, base: &Value) -> Vec<Asset> {
    let mut assets = Vec::new();
    let last = messages.as_array().into_iter().flatten().rev().find(|m| {
        [
            text(m, "type"),
            text(m, "role"),
            text(&m["message"], "role"),
        ]
        .into_iter()
        .find(|s| !s.is_empty())
            == Some("user")
    });
    let Some(last) = last else {
        return assets;
    };
    let content = last["message"]
        .get("content")
        .filter(|v| !v.is_null())
        .unwrap_or(&last["content"]);
    let blocks = content.as_array().map(Vec::as_slice).unwrap_or_default();
    if !blocks.iter().any(|b| b["type"] == "image") {
        for part in last["additional_kwargs"]["imageInputParts"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if part["type"] != "image_url" || !part["image_url"]["url"].is_string() {
                continue;
            }
            let Some(key) = source(text(part, "key"), token) else {
                continue;
            };
            if assets.iter().any(|item: &Asset| item.key == key) {
                continue;
            }
            assets.push(Asset {
                key,
                image: true,
                runtime: None,
            });
            // Match the browser's four-image limit.
            if assets.len() == 4 {
                break;
            }
        }
    }
    for block in blocks.iter().filter(|v| v["type"] == "attachment").take(20) {
        let raw = text(block, "source_storage_path");
        let Some(key) = source(
            if raw.is_empty() {
                text(block, "storage_path")
            } else {
                raw
            },
            token,
        ) else {
            continue;
        };
        let Some(runtime) = destination(token, &key, block) else {
            continue;
        };
        if base.get(&runtime).is_some()
            || assets
                .iter()
                .any(|item| item.runtime.as_ref() == Some(&runtime))
        {
            continue;
        }
        if let Some(item) = assets.iter_mut().find(|item| item.key == key) {
            // One S3 read covers both the visual input and its file mirror.
            if item.runtime.is_none() {
                item.runtime = Some(runtime);
            }
        } else {
            assets.push(Asset {
                key,
                image: false,
                runtime: Some(runtime),
            });
        }
    }
    assets
}

#[derive(Default)]
pub(super) struct Attachments {
    pub files: Map<String, Value>,
    pub images: Vec<Value>,
}

pub(super) async fn load(token: &str, messages: &Value, base: &Value) -> Attachments {
    let assets = requests(token, messages, base);
    if assets.is_empty() {
        return Attachments::default();
    }
    let Ok(store) = storage::store(false) else {
        return Attachments::default();
    };
    materialize(&store, assets).await
}

async fn materialize(store: &dyn ObjectStore, assets: Vec<Asset>) -> Attachments {
    let mut output = Attachments::default();
    let mut reads = stream::iter(assets)
        .map(|item| async move {
            // Old uploads may be gone. A missing artifact must not prevent the
            // user from continuing the conversation with the remaining files.
            let object = store.get(&item.key).await.ok()?;
            if object.meta.size > files::LIMIT as u64 {
                return None;
            }
            let mime = object
                .attributes
                .get(&Attribute::ContentType)
                .and_then(|v| v.as_ref().split(';').next())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("application/octet-stream")
                .to_ascii_lowercase();
            let bytes = object.bytes().await.ok()?;
            (bytes.len() <= files::LIMIT).then_some((item, mime, bytes))
        })
        .buffered(4);
    while let Some(entry) = reads.next().await {
        let Some((item, mime, bytes)) = entry else {
            continue;
        };
        if item.image && bytes.len() <= 4 * 1024 * 1024 {
            let mime = if mime == "image/jpg" {
                "image/jpeg"
            } else {
                mime.as_str()
            };
            if matches!(
                mime,
                "image/jpeg" | "image/png" | "image/webp" | "image/gif"
            ) {
                output.images.push(json!({"type":"image","source":{"type":"base64","media_type":mime,"data":STANDARD.encode(&bytes)}}));
            }
        }
        if let Some(path) = item.runtime {
            let code = if mime == "image/svg+xml" {
                String::from_utf8_lossy(&bytes).into_owned()
            } else {
                sources::encode("", &mime, &bytes)
            };
            output.files.insert(path, json!({"code":code}));
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use object_store::{Attributes, PutOptions, memory::InMemory};

    async fn put(store: &InMemory, key: &str, mime: &str, data: &'static [u8]) {
        let mut attributes = Attributes::new();
        attributes.insert(Attribute::ContentType, mime.to_owned().into());
        store
            .put_opts(
                &Path::parse(key).unwrap(),
                data.into(),
                PutOptions {
                    attributes,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn current_turn_merges_safe_uploads_preserving_the_original_snapshot() {
        let store = InMemory::new();
        let photo =
            "chat_uploads/p/chat/.files/images/12345678-1234-1234-1234-123456789012/photo.jpg";
        let note = "chat_uploads/p/chat/.files/files/报告.txt";
        put(&store, photo, "IMAGE/JPG;charset=binary", &[0, 1, 2]).await;
        put(&store, note, "text/plain;charset=utf-8", "内容".as_bytes()).await;
        let part =
            json!({"type":"image_url","image_url":{"url":"https://unused.invalid"},"key":photo});
        let messages = json!([
            {"role":"user","content":[{"type":"attachment","storage_path":note}]},
            {"type":"user","message":{"role":"user","content":[
                {"type":"attachment","storage_path":photo},
                {"type":"attachment","storage_path":"/.files/报告.txt","source_storage_path":note},
                {"type":"attachment","storage_path":"chat_uploads/p/removed.txt"}
            ]},"additional_kwargs":{"imageInputParts":[part,part]}},
            {"role":"assistant","content":"old"},
        ]);
        let base = json!({"/.files/other":{"code":"original"}});
        let assets = requests("p", &messages, &base);
        assert_eq!(assets.len(), 3);
        let out = materialize(&store, assets).await;
        assert_eq!(out.images,json!([{"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":"AAEC"}}]).as_array().unwrap().to_vec());
        assert_eq!(out.files["/.files/报告.txt"]["code"], "内容");
        assert_eq!(
            out.files["/.files/12345678-1234-1234-1234-123456789012/photo.jpg"]["code"],
            "data:image/jpg;base64,AAEC"
        );
        assert_eq!(out.files.len(), 2);
        assert_eq!(base, json!({"/.files/other":{"code":"original"}}));
    }

    #[test]
    fn ignores_other_projects_traversal_previous_turns_and_existing_files() {
        let valid = "chat_uploads/p/chat/.files/files/ok";
        let bad = json!([{"type":"user","content":[
            {"type":"attachment","storage_path":"/.files/ok","source_storage_path":"chat_uploads/other/a"},
            {"type":"attachment","storage_path":"/.files/../src/main.rs","source_storage_path":valid},
            {"type":"attachment","storage_path":"/src/main.rs","source_storage_path":valid},
            {"type":"attachment","storage_path":"chat_uploads/p/../../other"},
            {"type":"attachment","storage_path":valid}
        ],"additional_kwargs":{"imageInputParts":[{"type":"image_url","image_url":{"url":"file:///private"},"key":"chat_uploads/other/private"}]}}]);
        assert!(requests("p", &bad, &json!({"/.files/ok":{"code":"keep"}})).is_empty());
        let messages = json!([bad[0],{"role":"user","content":"nothing"}]);
        assert!(requests("p", &messages, &json!({})).is_empty());
    }
}
