//! Agent-only library operations. Scope and idempotency keys come from the
//! authenticated bridge, never from model-controlled tool arguments.
mod find;
mod read;
use super::*;

pub(crate) async fn tool(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let owner = id(&crate::internal_user(&s, &h).await?)?;
    let token = param(&body, "token")?;
    crate::projects::access(&s, &owner, token).await?;
    let ctx = Context {
        s: &s,
        owner: &owner,
        pages: col(&s, PAGES),
    };
    let input = &body["input"];
    let out = match param(&body, "name")? {
        op @ ("CreateLibrarySpace" | "CreateLibraryPage") => {
            let chat = param(&body, "chatId")?;
            let call = param(&body, "toolUseId")?;
            let space = op == "CreateLibrarySpace";
            let prefix = if space {
                "library-space"
            } else {
                "library-page"
            };
            let key = digest(json!([prefix, owner, token, chat, call]));
            ctx.create(input, object(&key[..24])?, space, token, chat)
                .await?
        }
        "FindLibraryPages" => ctx.find(input).await?,
        "ReadLibraryPage" => ctx.read(input).await?,
        "EditLibraryPage" => ctx.edit(input).await?,
        "RenameLibraryPage" => ctx.rename(input).await?,
        _ => return Err(invalid()),
    };
    Ok(Json(out))
}

struct Context<'a> {
    s: &'a AppState,
    owner: &'a str,
    pages: Collection<Document>,
}

fn url(key: &str, folder: bool) -> String {
    let param = if folder {
        "libraryFolder"
    } else {
        "libraryItem"
    };
    format!("/?view=library&{param}={key}")
}

fn offset(input: &Value) -> Result<usize, Error> {
    input.get("offset").map_or(Ok(0), |n| {
        n.as_u64()
            .filter(|&v| v <= 9_007_199_254_740_991)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| Error::bad("起始位置无效。"))
    })
}

impl Context<'_> {
    fn scope(&self, kind: &str) -> Document {
        let mut d = doc! {"owner": self.owner,"deleted":{"$ne":true},"purging":{"$ne":true}};
        if kind == "页面" {
            d.insert("kind", doc! {"$in":["页面",null]});
        } else {
            d.insert("kind", kind);
        }
        d
    }

    fn page(&self, key: &str) -> Result<Document, Error> {
        let mut filter = self.scope("页面");
        filter.insert("_id", object(key)?);
        Ok(filter)
    }

    async fn parent(&self, input: &Value) -> Result<Option<String>, Error> {
        let has_space = input.get("spaceId").is_some() || input.get("spaceName").is_some();
        if input.get("parentPageId").is_some() {
            if has_space {
                return Err(Error::bad("创建子页面时请只指定父页面编号。"));
            }
            let parent = param(input, "parentPageId")?;
            self.pages
                .find_one(self.page(parent)?)
                .projection(doc! {"_id":1})
                .await?
                .ok_or_else(|| Error::bad("找不到可添加子页面的父页面。"))?;
            return Ok(Some(parent.to_owned()));
        }
        if !has_space {
            return Ok(None);
        }
        let mut filter = self.scope("资料空间");
        if input.get("spaceId").is_some() {
            filter.insert("_id", object(param(input, "spaceId")?)?);
        }
        if input.get("spaceName").is_some() {
            filter.insert("name", name(param(input, "spaceName")?, 255)?);
        }
        let mut cursor = self
            .pages
            .find(filter)
            .projection(doc! {"_id":1})
            .limit(2)
            .await?;
        let first = cursor
            .try_next()
            .await?
            .ok_or_else(|| Error::bad("找不到指定的资料空间。"))?;
        if cursor.try_next().await?.is_some() {
            return Err(Error::bad("存在同名空间，请使用目标空间链接中的编号。"));
        }
        Ok(Some(id(&first)?))
    }

    async fn create(
        &self,
        input: &Value,
        oid: ObjectId,
        space: bool,
        token: &str,
        chat: &str,
    ) -> Result<Value, Error> {
        let title = name(param(input, "name")?, 255)?;
        let mut row = doc! {"kind":"资料空间","name":title,"body":"","folderId":null,"time":now()};
        if !space {
            let body = input["body"]
                .as_str()
                .filter(|v| bounded(v, 500_000))
                .ok_or_else(|| Error::bad("请提供有效的页面正文。"))?;
            row.insert("kind", "页面");
            row.insert("body", body);
            row.insert("folderId", self.parent(input).await?);
            row.insert("sourceChat", doc! {"token":token,"chatId":chat});
        }
        let saved = self
            .pages
            .find_one_and_update(
                doc! {"_id":oid,"owner":self.owner},
                doc! {"$setOnInsert":row},
            )
            .upsert(true)
            .return_document(ReturnDocument::After)
            .projection(doc! {"name":1,"folderId":1,"deleted":1,"purging":1})
            .await?
            .filter(|d| d.get_bool("deleted") != Ok(true) && d.get_bool("purging") != Ok(true))
            .ok_or_else(|| Error::bad("此页面已不可用。"))?;
        let key = oid.to_hex();
        let mut link = url(&key, space);
        if !space && let Ok(folder) = saved.get_str("folderId") {
            let filter =
                doc! {"_id":object(folder)?,"owner":self.owner,"kind":{"$in":FOLDERS.to_vec()}};
            if self
                .pages
                .find_one(filter)
                .projection(doc! {"_id":1})
                .await?
                .is_some()
            {
                link.push_str(&format!("&libraryFolder={folder}"));
            }
        }
        Ok(json!({"id":key,"name":saved.get("name"),"url":link}))
    }

    async fn rename(&self, input: &Value) -> Result<Value, Error> {
        let key = param(input, "pageId")?;
        let title = name(param(input, "name")?, 255)?;
        let mut filter = self.page(key)?;
        filter.insert("name", doc! {"$ne":title});
        let changed = self
            .pages
            .update_one(
                filter.clone(),
                doc! {"$set":{"name":title,"time":now()},"$inc":{"revision":1}},
            )
            .await?;
        if changed.matched_count == 0 {
            filter.insert("name", title);
            self.pages
                .find_one(filter)
                .projection(doc! {"_id":1})
                .await?
                .ok_or_else(|| Error::bad("找不到可重命名的页面。"))?;
        }
        Ok(json!({"name":title,"url":url(key,false)}))
    }

    async fn edit(&self, input: &Value) -> Result<Value, Error> {
        let key = param(input, "pageId")?;
        let mut filter = self.page(key)?;
        let revision = pages::match_revision(&mut filter, &input["revision"])?;
        let original = input["original"].as_str().ok_or_else(invalid)?;
        let replacement = input["replacement"].as_str().ok_or_else(invalid)?;
        let current = self
            .pages
            .find_one(filter.clone())
            .projection(doc! {"body":1})
            .await?
            .ok_or_else(conflict)?;
        let new_body = replace_unique(
            current.get_str("body").map_err(|_| conflict())?,
            original,
            replacement,
        )?;
        let saved = self
            .pages
            .update_one(
                filter,
                doc! {"$set":{"body":new_body,"time":now()},"$inc":{"revision":1}},
            )
            .await?;
        if saved.matched_count == 0 {
            return Err(conflict());
        }
        Ok(json!({"revision":revision+1,"url":url(key,false)}))
    }
}

// find/rfind also catches overlapping matches such as "aa" in "aaa".
fn replace_unique(body: &str, original: &str, replacement: &str) -> Result<String, Error> {
    let position = body.find(original);
    if position.is_none() || position != body.rfind(original) {
        return Err(Error::bad("无法唯一定位原文，请核对内容并补充上下文。"));
    }
    let edited = body.replacen(original, replacement, 1);
    if !bounded(&edited, 500_000) {
        return Err(Error::bad("修改后的正文超过页面长度限制。"));
    }
    Ok(edited)
}

#[test]
fn edits_require_a_unique_match() {
    assert!(replace_unique("aaa", "aa", "x").is_err());
    assert!(replace_unique("一二三", "", "x").is_err());
    assert_eq!(replace_unique("", "", "标题").unwrap(), "标题");
    assert_eq!(replace_unique("一二三", "二", "2").unwrap(), "一2三");
}
