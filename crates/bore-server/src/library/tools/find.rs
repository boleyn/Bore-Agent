use super::*;
use unicode_normalization::UnicodeNormalization;

const LIMIT: usize = 20;

fn origin(file: &Value) -> &str {
    file["fileOrigin"].as_str().unwrap_or_else(|| {
        if file["fromTemplate"] == true {
            "生成"
        } else {
            string(file, "kind")
        }
    })
}
fn normalize(s: &str) -> String {
    s.nfc().collect::<String>().to_lowercase()
}
fn title_pattern(title: &str) -> String {
    let lower = title.to_ascii_lowercase();
    let escaped = regex::escape(title);
    if lower.len() > 3
        && lower.ends_with(".md")
        && !lower.ends_with(".md.md")
        && !lower.ends_with(".markdown.md")
    {
        format!("{}|^{}$", escaped, regex::escape(&title[..title.len() - 3]))
    } else {
        escaped
    }
}

impl Context<'_> {
    pub(super) async fn find(&self, input: &Value) -> Result<Value, Error> {
        let title = string(input, "title").trim();
        let folder = input
            .get("parentId")
            .map(|_| param(input, "parentId"))
            .transpose()?;
        let source = input
            .get("origin")
            .map(|_| param(input, "origin"))
            .transpose()?;
        if (title.is_empty() && folder.is_none() && source.is_none())
            || !bounded(title, 255)
            || folder.is_some_and(|key| !hex_id(key, 24))
        {
            return Err(Error::bad("请提供页面标题关键词或有效的父条目编号。"));
        }
        let kind =
            input["kind"]
                .as_str()
                .unwrap_or(if source.is_some() { "文件" } else { "页面" });
        if source.is_some_and(|v| kind != "文件" || !matches!(v, "上传" | "生成")) {
            return Err(Error::bad("文件来源筛选仅适用于上传或生成的文件。"));
        }
        let offset = offset(input)?;
        let mut results = match kind {
            "文件" => self.find_files(title, folder, source, offset).await?,
            "资料空间" | "文件夹" | "页面" => {
                self.find_pages(kind, title, folder, offset).await?
            }
            _ => return Err(Error::bad("条目类型无效。")),
        };
        let more = results.len() > LIMIT;
        results.truncate(LIMIT);
        Ok(json!({"hasMore":more,"nextOffset":more.then(||offset+LIMIT),"pages":results}))
    }

    async fn find_pages(
        &self,
        kind: &str,
        title: &str,
        folder: Option<&str>,
        offset: usize,
    ) -> Result<Vec<Value>, Error> {
        let mut filter = self.scope(kind);
        if let Some(key) = folder {
            filter.insert("folderId", key);
        }
        if !title.is_empty() {
            filter.insert("name", doc! {"$regex":title_pattern(title),"$options":"i"});
        }
        let pages = self
            .pages
            .find(filter)
            .projection(doc! {"name":1,"folderId":1,"time":1})
            .sort(doc! {"time":-1,"_id":1})
            .skip(offset as u64)
            .limit((LIMIT + 1) as i64)
            .await?
            .try_collect::<Vec<_>>()
            .await?;
        let parent_ids = pages
            .iter()
            .filter_map(|d| object(d.get_str("folderId").ok()?).ok())
            .collect::<Vec<_>>();
        let mut parents = HashMap::new();
        if !parent_ids.is_empty() {
            let filter = doc! {"owner":self.owner,"_id":{"$in":parent_ids},"deleted":{"$ne":true},"purging":{"$ne":true}};
            let mut cursor = self.pages.find(filter).projection(doc! {"name":1}).await?;
            while let Some(parent) = cursor.try_next().await? {
                parents.insert(
                    id(&parent)?,
                    parent.get_str("name").unwrap_or_default().to_owned(),
                );
            }
        }
        pages.into_iter().map(|page|{
            let key=id(&page)?;
            let mut out = json!({"id":key,"kind":kind,"name":page.get("name"),"modifiedAt":page.get("time"),
                "parentId":page.get("folderId"),"url":url(&key,kind!="页面")});
            if let Ok(parent)=page.get_str("folderId") && let Some(name)=parents.get(parent){
                out["parentName"]=json!(name);
            }
            Ok(out)
        }).collect()
    }

    async fn find_files(
        &self,
        title: &str,
        folder: Option<&str>,
        source: Option<&str>,
        offset: usize,
    ) -> Result<Vec<Value>, Error> {
        let list = content::list(self.s, self.owner, "").await?;
        let allowed = |item: &&Value| item["deleted"] != true && item["shareId"].is_null();
        let parents = list
            .iter()
            .filter(allowed)
            .map(|v| (string(v, "id"), string(v, "name")))
            .collect::<HashMap<_, _>>();
        let needle = normalize(title);
        Ok(list
            .iter()
            .filter(allowed)
            .filter(|v| {
                matches!(string(v, "kind"), "上传" | "生成")
                    && source.is_none_or(|source| origin(v) == source)
                    && folder.is_none_or(|id| v["folderId"] == id)
                    && [
                        string(v, "name"),
                        string(v, "path").rsplit('/').next().unwrap_or_default(),
                        string(v, "conversation"),
                    ]
                    .iter()
                    .any(|s| normalize(s).contains(&needle))
            })
            .skip(offset)
            .take(LIMIT + 1)
            .map(|v| {
                let key = string(v, "id");
                let mut out = json!({"id":key,"kind":"文件","name":v["name"],"modifiedAt":v["time"],
                "origin":origin(v),"conversation":v["conversation"],"url":url(key,false)});
                copy_fields(&mut out, v, &["version", "size"]);
                if let Some(folder) = v["folderId"].as_str() {
                    out["parentId"] = json!(folder);
                    if let Some(name) = parents.get(folder) {
                        out["parentName"] = json!(name);
                    }
                }
                let token = string(v, "token");
                let chat = string(v, "chatId");
                if !string(v, "conversation").is_empty() && !chat.is_empty() && valid_key(token) {
                    let query = ::url::form_urlencoded::Serializer::new(String::new())
                        .append_pair("conversation", chat)
                        .finish();
                    out["conversationUrl"] = json!(format!("/project/{token}?{query}"));
                }
                out
            })
            .collect())
    }
}

#[test]
fn exported_markdown_title_matches_its_page_without_interpreting_regex() {
    let regex = regex::Regex::new(&title_pattern("周报(一).md")).unwrap();
    assert!(regex.is_match("周报(一)"));
    assert!(!regex.is_match("周报一"));
    assert!(!regex.is_match("一份周报(一)"));
    assert_eq!(normalize("Étude"), normalize("E\u{301}tude"));
}
