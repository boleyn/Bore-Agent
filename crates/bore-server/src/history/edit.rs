use super::*;
use mongodb::bson::oid::ObjectId;
use rand::{Rng, distributions::Alphanumeric};
use std::hash::{DefaultHasher, Hash, Hasher};
use tokio::sync::Mutex;

pub(super) fn soft_delete() -> Document {
    let now = DateTime::now();
    doc! {"$set":{"deleteTime":now,"updateTime":now}}
}

pub(crate) fn new_id() -> String {
    let mut rng = rand::thread_rng();
    let mut key = String::with_capacity(24);
    key.push(rng.gen_range(b'a'..=b'z') as char);
    key.extend(rng.sample_iter(Alphanumeric).take(23).map(char::from));
    key
}

pub(super) fn to_doc(
    token: &str,
    chat: &str,
    v: &Value,
    time: DateTime,
) -> Result<Document, Error> {
    let message = v.as_object().ok_or_else(|| Error::bad("无效的对话消息"))?;
    let key = v["id"]
        .as_str()
        .and_then(nonempty)
        .map(str::to_owned)
        .unwrap_or_else(new_id);
    let mut d = doc! {"_id":ObjectId::new(),"token":token,"chatId":chat,"dataId":key,"time":time};
    for field in read::FIELDS {
        if let Some(value) = message.get(*field) {
            let value = bson::to_bson(value).map_err(|_| Error::bad("无效的消息字段"))?;
            d.insert(*field, value);
        }
    }
    Ok(d)
}

pub(super) fn changes(body: &Value) -> Document {
    let now = DateTime::now();
    let mut update = doc! {"updateTime":now,"deleteTime":null};
    let mut init = doc! {"createTime":now};
    if let Some(title) = body["title"].as_str() {
        update.insert("title", nonempty(title).unwrap_or(DEFAULT_TITLE));
    } else {
        init.insert("title", DEFAULT_TITLE);
    }
    if !body["messages"].is_array()
        && let Some(title) = body["customTitle"].as_str()
    {
        update.insert("customTitle", title.trim());
    } else {
        init.insert("customTitle", "");
    }
    if !body["messages"].is_array()
        && let Some(top) = body["top"].as_bool()
    {
        update.insert("top", top);
    } else {
        init.insert("top", false);
    }
    doc! {"$set":update,"$setOnInsert":init}
}

fn index(rows: &[Document], key: &str) -> Option<usize> {
    rows.iter().position(|row| row.get_str("dataId") == Ok(key))
}
fn cutoff(rows: &[Document], body: &Value) -> Result<usize, Error> {
    let key = param(body, "messageId")?.trim();
    index(rows, key)
        .or_else(|| {
            let prior = body["afterMessageId"].as_str().and_then(nonempty)?;
            index(rows, prior).map(|n| n + 1)
        })
        .ok_or_else(|| missing("消息不存在"))
}

fn latest_turn(rows: &[Document]) -> Result<(usize, &str), Error> {
    let start = rows.len().saturating_sub(2000);
    let find = |role: &str, end: usize| {
        (start..end).rev().find_map(|n| {
            let row = &rows[n];
            let key = nonempty(row.get_str("dataId").ok()?)?;
            (row.get_str("role") == Ok(role)).then_some((n, key))
        })
    };
    let (assistant, key) =
        find("assistant", rows.len()).ok_or_else(|| missing("没有可回退的助手回复"))?;
    let (user, _) = find("user", assistant).ok_or_else(|| missing("没有可回退的用户提问"))?;
    Ok((user, key))
}

impl Chat<'_> {
    // Standalone MongoDB deployments do not have multi-document transactions.
    // Serialize edits of a chat and stage validated replacements before deleting
    // the previous IDs. Concurrent host appends keep their independent IDs.
    pub(super) async fn edit_lock(&self) -> tokio::sync::MutexGuard<'static, ()> {
        static LOCKS: [Mutex<()>; 64] = [const { Mutex::const_new(()) }; 64];
        let mut hash = DefaultHasher::new();
        (self.token, self.chat).hash(&mut hash);
        LOCKS[hash.finish() as usize % LOCKS.len()].lock().await
    }
    async fn save_meta(&self, body: &Value) -> Result<(), Error> {
        self.meta()
            .update_one(self.filter(), changes(body))
            .upsert(true)
            .await?;
        Ok(())
    }
    async fn keys(&self) -> Result<Vec<Document>, Error> {
        Ok(self
            .items()
            .find(self.filter())
            .sort(doc! {"time":1,"_id":1})
            .projection(doc! {"dataId":1,"role":1})
            .await?
            .try_collect()
            .await?)
    }
    async fn remove_rows(&self, rows: &[Document]) -> Result<(), Error> {
        for chunk in rows.chunks(5000) {
            let ids: Vec<_> = chunk.iter().filter_map(|v| v.get("_id").cloned()).collect();
            let mut filter = self.filter();
            filter.insert("_id", doc! {"$in":ids});
            self.items().delete_many(filter).await?;
        }
        Ok(())
    }
    pub(super) async fn update(&self, body: &Value) -> Result<Value, Error> {
        if let Some(messages) = body["messages"].as_array() {
            let now = DateTime::now().timestamp_millis();
            let docs = messages
                .iter()
                .enumerate()
                .map(|(n, v)| {
                    to_doc(
                        self.token,
                        self.chat,
                        v,
                        DateTime::from_millis(now + n as i64),
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            let old = self.keys().await?;
            if !docs.is_empty()
                && let Err(e) = self.items().insert_many(&docs).await
            {
                self.remove_rows(&docs).await?;
                return Err(e.into());
            }
            if let Err(e) = self.save_meta(body).await {
                self.remove_rows(&docs).await?;
                return Err(e);
            }
            self.remove_rows(&old).await?;
        } else {
            self.save_meta(body).await?;
        }
        let meta = self
            .lookup(false)
            .await?
            .ok_or_else(|| missing("对话不存在"))?;
        let mut history = read::summary(&meta);
        history["messages"] = Value::Array(self.messages(None).await?);
        Ok(json!({"history":history}))
    }
    pub(super) async fn delete(&self) -> Result<Value, Error> {
        let mut filter = self.filter();
        filter.insert("deleteTime", Bson::Null);
        let result = self.meta().update_one(filter, soft_delete()).await?;
        if result.modified_count == 0 {
            return Err(missing("对话不存在"));
        }
        Ok(json!({"success":true}))
    }
    pub(super) async fn delete_message(&self, key: &str) -> Result<Value, Error> {
        let mut filter = self.filter();
        filter.insert("dataId", key);
        if self.items().delete_one(filter).await?.deleted_count == 0 {
            return Err(missing("消息不存在"));
        }
        self.save_meta(&Value::Null).await?;
        Ok(json!({"success":true}))
    }
    pub(super) async fn truncate(&self, body: &Value) -> Result<Value, Error> {
        let rows = self.keys().await?;
        let start = cutoff(&rows, body)?;
        self.remove_rows(&rows[start..]).await?;
        self.save_meta(&Value::Null).await?;
        Ok(json!({"success":true}))
    }
    pub(super) async fn rewind(&self) -> Result<Value, Error> {
        if self.lookup(false).await?.is_none() {
            return Err(missing("没有可回退的对话"));
        }
        let rows = self.keys().await?;
        let (start, assistant) = latest_turn(&rows)?;
        let mut filter = self.filter();
        filter.insert("assistantMessageId", assistant);
        let doc = self
            .state
            .db
            .collection::<Document>("chat_file_snapshots")
            .find_one(filter)
            .await?;
        let mut response = json!({"success":true});
        if let Some(files) = doc.as_ref().and_then(|d| d.get_document("files").ok()) {
            let mut cleaned = json!({});
            for (path, entry) in files {
                let Some(code) = entry.as_document().and_then(|f| f.get_str("code").ok()) else {
                    continue;
                };
                let path = path.trim().replace('\\', "/");
                if !path.is_empty() {
                    cleaned[format!("/{}", path.trim_start_matches('/'))] = json!({"code":code});
                }
            }
            projects::restore_files(self.state, &id(self.user)?, self.token, cleaned.clone())
                .await?;
            response["files"] = cleaned;
        }
        self.remove_rows(&rows[start..]).await?;
        self.save_meta(&Value::Null).await?;
        Ok(response)
    }
    pub(super) async fn feedback(&self, body: &Value) -> Result<Value, Error> {
        let message = param(body, "messageId")?.trim();
        if self.lookup(false).await?.is_none() {
            return Err(missing("消息不存在或更新失败"));
        }
        let mut filter = self.filter();
        filter.insert("dataId", message);
        filter.insert("role", "assistant");
        let result = match body["feedback"].as_str() {
            Some(value @ ("up" | "down")) => {
                // Older rows can have an explicit null instead of an object.
                let set = doc! {"$set":{"additional_kwargs":{"$mergeObjects":["$additional_kwargs",{"userFeedback":value}]}}};
                self.items().update_one(filter, vec![set]).await?
            }
            _ => {
                self.items()
                    .update_one(
                        filter,
                        doc! {"$unset":{"additional_kwargs.userFeedback":""}},
                    )
                    .await?
            }
        };
        if result.modified_count == 0 {
            return Err(missing("消息不存在或更新失败"));
        }
        self.meta()
            .update_one(self.filter(), doc! {"$set":{"updateTime":DateTime::now()}})
            .await?;
        Ok(json!({"success":true}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn message_input_cannot_override_scope_or_server_time() {
        let row = to_doc(
            "scope",
            "chat",
            &json!({"_id":1,"token":"foreign","chatId":"other","time":false,
            "role":"user","content":"hi"}),
            DateTime::from_millis(1),
        )
        .unwrap();
        assert_eq!(row.get_str("token"), Ok("scope"));
        assert_eq!(row.get_str("chatId"), Ok("chat"));
        assert!(row.get_object_id("_id").is_ok());
        assert_eq!(row.get_datetime("time").unwrap().timestamp_millis(), 1);
        let id = row.get_str("dataId").unwrap();
        assert_eq!(id.len(), 24);
        assert!(id.as_bytes()[0].is_ascii_lowercase());
    }
    #[test]
    fn truncate_and_rewind_use_the_user_anchor() {
        let rows = [
            ("a", "user"),
            ("b", "assistant"),
            ("c", "user"),
            ("d", "assistant"),
            ("e", "tool"),
        ]
        .map(|(id, role)| doc! {"dataId":id,"role":role});
        assert_eq!(latest_turn(&rows).unwrap(), (2, "d"));
        assert_eq!(
            cutoff(&rows, &json!({"messageId":"c","afterMessageId":"a"})).unwrap(),
            2
        );
        assert_eq!(
            cutoff(&rows, &json!({"messageId":"gone","afterMessageId":"d"})).unwrap(),
            4
        );
        assert!(cutoff(&rows, &json!({"messageId":"gone"})).is_err());
        assert!(latest_turn(&rows[..1]).is_err());
    }
}
