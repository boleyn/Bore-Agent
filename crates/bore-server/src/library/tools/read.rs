use super::*;
use object_store::{ObjectStore, path::Path};

fn is_text(path: &str) -> bool {
    files::md(path) || path.to_ascii_lowercase().ends_with(".txt")
}

async fn text(key: &Path) -> Result<String, Error> {
    let bytes = storage::store(false)?
        .get(key)
        .await
        .map_err(files::storage_error)?
        .bytes()
        .await
        .map_err(files::storage_error)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

impl Context<'_> {
    // Uploaded files can point to an earlier chat. Check ownership again on
    // that token before using the path supplied in the historical message.
    async fn historical(&self, key: &str) -> Result<Document, Error> {
        let row = content::list(self.s, self.owner, "")
            .await?
            .into_iter()
            .find(|v| {
                v["id"] == key
                    && v["deleted"] != true
                    && v["shareId"].is_null()
                    && is_text(string(v, "path"))
            })
            .ok_or_else(Error::missing)?;
        let path = param(&row, "path")?;
        let token = param(&row, "token")?;
        let stored = match string(&row, "kind") {
            "上传" if row["directUpload"] != true => {
                let mut parts = path.trim_start_matches('/').split('/');
                let (Some("chat_uploads"), Some(origin), Some(chat), Some(".files")) =
                    (parts.next(), parts.next(), parts.next(), parts.next())
                else {
                    return Err(invalid());
                };
                if origin.is_empty() || chat.is_empty() {
                    return Err(invalid());
                }
                crate::projects::access(self.s, self.owner, origin).await?;
                crate::files::path::scoped(path, origin, Some(chat))?
            }
            "生成" => {
                col(self.s, "projects")
                    .find_one(doc! {"token":token,"userId":self.owner})
                    .projection(doc! {"_id":1})
                    .await?
                    .ok_or_else(Error::missing)?;
                files::paths(token, path, param(&row, "version")?)?.1
            }
            _ => return Err(Error::missing()),
        };
        Ok(doc! {"name":param(&row,"name")?,"body":text(&stored).await?})
    }

    pub(super) async fn read(&self, input: &Value) -> Result<Value, Error> {
        let key = param(input, "pageId")?;
        let offset = offset(input)?;
        let page = if hex_id(key, 64) {
            self.historical(key).await?
        } else {
            let mut filter = self.page(key)?;
            filter.insert("kind", doc! {"$in":["页面","上传",null]});
            self.pages
                .find_one(filter)
                .projection(
                    doc! {"kind":1,"name":1,"body":1,"revision":1,"originalName":1,"storageKey":1},
                )
                .await?
                .ok_or_else(|| Error::bad("此页面不可读取。"))?
        };
        let revision = page
            .get_i64("revision")
            .or_else(|_| page.get_i32("revision").map(i64::from))
            .unwrap_or(0);
        if offset > 0 && input.get("revision").is_none() {
            return Err(Error::bad("请使用上一段返回的版本号继续读取。"));
        }
        if input
            .get("revision")
            .is_some_and(|n| n.as_i64() != Some(revision))
        {
            return Err(Error::bad("页面已更新，请从开头重新读取后引用。"));
        }
        let title = page.get_str("name").map_err(|_| invalid())?;
        let uploaded;
        let body = if page.get_str("kind") == Ok("上传") {
            let expected = format!("library/{}/{key}", self.owner);
            if !is_text(page.get_str("originalName").unwrap_or(title))
                || page.get_str("storageKey") != Ok(expected.as_str())
            {
                return Err(Error::bad("该文件不支持纯文本读取，请从对话附件菜单添加。"));
            }
            uploaded = text(&Path::from(expected)).await?;
            uploaded.as_str()
        } else {
            page.get_str("body")
                .map_err(|_| Error::bad("正文不可读取。"))?
        };
        let mut chars = body.chars().skip(offset);
        let section: String = chars.by_ref().take(8000).collect();
        let next = chars.next().map(|_| offset + 8000);
        Ok(
            json!({"name":title,"body":section,"revision":revision,"nextOffset":next,"url":url(key,false)}),
        )
    }
}
