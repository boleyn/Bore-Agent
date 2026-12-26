//! Only persist explicitly linked files from the current skill turn. The
//! Markdown parser also resolves reference links, ignoring code and raw HTML.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use object_store::{ObjectStore, path::Path};
use percent_encoding::percent_decode_str;
use pulldown_cmark::{Event, Parser, Tag};

fn linked<'a>(reply: &str, files: &'a serde_json::Map<String, Value>) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for event in Parser::new(reply) {
        let Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) = event else {
            continue;
        };
        let Some(path) = dest_url
            .strip_prefix("sandbox:")
            .filter(|s| s.starts_with('/'))
        else {
            continue;
        };
        let decoded = percent_decode_str(path).decode_utf8();
        let path = decoded.as_deref().unwrap_or(path);
        let rel = path
            .strip_prefix("/mnt/data/")
            .unwrap_or(path)
            .trim_start_matches('/');
        let key = [path, &format!("/{rel}"), rel]
            .iter()
            .find_map(|k| files.get_key_value(*k));
        if let Some((key, _)) = key
            && seen.insert(key)
        {
            out.push(key.as_str());
        }
    }
    out
}

fn bytes(code: &str) -> Result<Vec<u8>, Error> {
    if let Some((mime, raw)) = code
        .strip_prefix("data:")
        .and_then(|v| v.split_once(";base64,"))
        && !mime.contains(',')
        && !raw.is_empty()
        && raw.bytes().all(|c| {
            c.is_ascii_alphanumeric() || c.is_ascii_whitespace() || matches!(c, b'+' | b'/' | b'=')
        })
    {
        return STANDARD
            .decode(raw.split_ascii_whitespace().collect::<String>())
            .map_err(|_| invalid());
    }
    Ok(code.as_bytes().to_vec())
}

pub(crate) async fn deliverables(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Vec<String>>, Error> {
    let owner = id(&crate::internal_user(&s, &h).await?)?;
    let token = param(&body, "token")?;
    let chat = param(&body, "chatId")?;
    let message = param(&body, "messageId")?;
    let files = body["files"].as_object().ok_or_else(invalid)?;
    let linked = linked(string(&body, "reply"), files);
    let mut failed = Vec::new();
    if linked.is_empty() {
        return Ok(Json(failed));
    }
    if col(&s, "skills")
        .find_one(doc! {"token":token,"userId":&owner})
        .projection(doc! {"_id":1})
        .await?
        .is_none()
    {
        return Err(Error::forbidden());
    }
    let store = storage::store(false)?;
    let pages = col(&s, PAGES);
    for file in linked {
        let Some(name) = file.rsplit('/').next().filter(|s| !s.is_empty()) else {
            continue;
        };
        let hash = digest(json!([owner, token, chat, message, file]));
        let oid = object(&hash[..24])?;
        let path = format!("library/{owner}/{oid}");
        let result = async {
            let body = bytes(files[file]["code"].as_str().ok_or_else(invalid)?)?;
            let size = body.len() as i64;
            store.put(&Path::from(path.clone()),body.into()).await?;
            let time = now();
            let row = doc!{"kind":"上传","name":name,"originalName":name,"sourceChat":{"token":token,"chatId":chat},
                "storageKey":path,"size":size,"time":&time,"createdAt":&time};
            pages.update_one(doc!{"_id":oid,"owner":&owner},doc!{"$setOnInsert":row}).upsert(true).await?;
            Ok::<_,Error>(())
        }.await;
        if result.is_err() {
            failed.push(name.to_owned())
        }
    }
    Ok(Json(failed))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn links_are_deduplicated_and_scoped_to_returned_files() {
        let files = json!({"/report 1.txt":{},"picture.bin":{},"secret":{}});
        let reply = "[report](sandbox:/mnt/data/report%201.txt) ![image][pic] [again](sandbox:/report%201.txt)\n\n`[literal](sandbox:/secret)` [remote](https://example.org/secret) [bad](sandbox:/missing)\n\n[pic]: sandbox:/picture.bin";
        assert_eq!(
            linked(reply, files.as_object().unwrap()),
            vec!["/report 1.txt", "picture.bin"]
        );
        assert_eq!(bytes("data:image/png;base64,AP8=\n").unwrap(), [0, 255]);
        assert_eq!(bytes("文档").unwrap(), "文档".as_bytes());
    }
}
