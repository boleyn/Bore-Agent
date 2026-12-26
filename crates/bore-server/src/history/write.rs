//! Writes shared by streamed chat completions and scheduled replies.
use super::*;
use mongodb::options::ReturnDocument;

impl Chat<'_> {
    pub(super) async fn append(
        &self,
        messages: &[Value],
        title: Option<&str>,
        existing_only: bool,
    ) -> Result<(), Error> {
        if messages.is_empty() {
            return Ok(());
        }
        let _guard = self.edit_lock().await;
        let now = DateTime::now();
        let rows = messages
            .iter()
            .enumerate()
            .map(|(i, v)| {
                edit::to_doc(
                    self.token,
                    self.chat,
                    v,
                    DateTime::from_millis(now.timestamp_millis() + i as i64),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut filter = self.filter();
        if existing_only {
            filter.insert("deleteTime", Bson::Null);
            if self
                .meta()
                .update_one(filter, doc! {"$set":{"updateTime":now}})
                .await?
                .matched_count
                == 0
            {
                return Err(missing("来源会话已删除"));
            }
        } else {
            // A late completion cannot undelete a conversation sent to the trash.
            if self
                .lookup(true)
                .await?
                .is_some_and(|meta| meta.get_datetime("deleteTime").is_ok())
            {
                return Err(missing("来源会话已删除"));
            }
            self.meta()
                .update_one(filter, edit::changes(&json!({"title":title})))
                .upsert(true)
                .await?;
        }
        // A retried turn updates the existing message without changing its order.
        let items = self.items();
        for mut row in rows {
            let mut insert = Document::new();
            for key in ["_id", "time"] {
                if let Some(v) = row.remove(key) {
                    insert.insert(key, v);
                }
            }
            let mut filter = self.filter();
            let data = row.remove("dataId").ok_or_else(Error::missing)?;
            filter.insert("dataId", data);
            row.remove("token");
            row.remove("chatId");
            items
                .update_one(filter, doc! {"$set":row,"$setOnInsert":insert})
                .upsert(true)
                .await?;
        }
        Ok(())
    }
}
pub(crate) async fn submitted(
    state: &AppState,
    user: &Document,
    token: &str,
    chat: &str,
    key: &str,
    decision: &Value,
) -> Result<(), Error> {
    let c = Chat {
        state,
        user,
        token,
        chat,
    };
    let _guard = c.edit_lock().await;
    if c.lookup(false).await?.is_none() {
        return Ok(());
    }
    let mut filter = c.filter();
    filter.extend(doc!{"role":"assistant","$or":[{"additional_kwargs.planModeInteractionState":{"$exists":true}},{"additional_kwargs.permissionApprovalState":{"$exists":true}}]});
    let mut cursor = c
        .items()
        .find(filter)
        .sort(doc! {"time":-1,"_id":-1})
        .projection(doc! {"additional_kwargs":1})
        .await?;
    let key = key.to_lowercase();
    while let Some(row) = cursor.try_next().await? {
        let mut kwargs = json!(row.get("additional_kwargs"));
        let mut touched = false;
        for field in ["planModeInteractionState", "permissionApprovalState"] {
            if kwargs[field][&key].is_object() {
                kwargs[field][&key]["status"] = json!("submitted");
                kwargs[field][&key]["decision"] = decision.clone();
                touched = true;
            }
        }
        if touched {
            let value = bson::to_document(&kwargs)?;
            c.items()
                .update_one(
                    doc! {"_id":&row["_id"]},
                    doc! {"$set":{"additional_kwargs":value}},
                )
                .await?;
            c.meta()
                .update_one(c.filter(), doc! {"$set":{"updateTime":DateTime::now()}})
                .await?;
            break;
        }
    }
    Ok(())
}
pub(crate) async fn bridge(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let user = crate::internal_user(&state, &headers).await?;
    let token = param(&body, "token")?;
    projects::access(&state, &id(&user)?, token).await?;
    let c = Chat {
        state: &state,
        user: &user,
        token,
        chat: param(&body, "chatId")?,
    };
    let result = match param(&body, "action")? {
        "goal" => c.save_goal(&body).await?,
        "read" => c.transcript().await?,
        "turn" => {
            c.commit_turn(&body).await?;
            Value::Null
        }
        "usage" => {
            let mut data = c.filter();
            data.extend(doc!{"source":"background_agent","modelId":param(&body,"modelId")?,"calls":body["calls"].as_i64().unwrap_or(0).max(0),"usedTokens":body["totalTokens"].as_i64().unwrap_or(0).max(0),"time":DateTime::now()});
            state
                .db
                .collection::<Document>("model_usage_events")
                .update_one(doc! {"_id":param(&body,"id")?}, doc! {"$setOnInsert":data})
                .upsert(true)
                .await?;
            Value::Null
        }
        _ => return Err(Error::missing()),
    };
    Ok(Json(result))
}

pub(crate) async fn scheduled(
    s: &AppState,
    user: &Document,
    token: &str,
    chat: &str,
    messages: &[Value],
    title: Option<&str>,
) -> Result<(), Error> {
    Chat {
        state: s,
        user,
        token,
        chat,
    }
    .append(messages, title, title.is_none())
    .await
}

// Limit at the database so a single background task cannot load an entire long conversation.
pub(crate) async fn recent(
    s: &AppState,
    token: &str,
    chat: &str,
    limit: i64,
) -> Result<Vec<Value>, Error> {
    let mut cursor =
        s.db.collection::<Document>(ITEMS)
            .find(doc! {"token":token,"chatId":chat,"role":{"$in":["user","assistant"]}})
            .sort(doc! {"time":-1,"_id":-1})
            .limit(limit)
            .projection(doc! {"role":1,"content":1})
            .await?;
    let mut rows = Vec::new();
    while let Some(d) = cursor.try_next().await? {
        rows.push(json!({"role":d.get("role"),"content":d.get("content")}));
    }
    rows.reverse();
    Ok(rows)
}

pub(crate) async fn side_context(
    s: &AppState,
    token: &str,
    chat: &str,
    thread: &str,
) -> Result<(Vec<Value>, Option<Value>), Error> {
    let existing =
        s.db.collection::<Document>(SIDE)
            .find_one(doc! {"token":token,"chatId":chat,"threadId":thread})
            .await?;
    let mut context = Vec::new();
    if s.db
        .collection::<Document>(META)
        .find_one(doc! {"token":token,"chatId":chat,"deleteTime":null})
        .projection(doc! {"_id":1})
        .await?
        .is_some()
    {
        for mut msg in recent(s, token, chat, 12).await? {
            let text = extract_text(&msg["content"]);
            if !text.trim().is_empty() {
                msg["content"] = Value::String(text);
                context.push(msg);
            }
        }
    }
    Ok((context, existing.map(read::thread)))
}

pub(crate) async fn save_side(
    s: &AppState,
    token: &str,
    chat: &str,
    thread: &Value,
) -> Result<Value, Error> {
    let now = DateTime::now();
    let quote = thread["quoteText"].as_str().unwrap_or_default();
    let fallback: String = quote
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(36)
        .collect();
    let title = thread["title"]
        .as_str()
        .and_then(nonempty)
        .or_else(|| nonempty(&fallback))
        .unwrap_or("侧边聊天");
    let mut patch = doc! {"updateTime":now,"quoteText":quote,"title":title,"messages":bson::to_bson(&thread["messages"])?};
    if let Some(id) = thread["sourceMessageId"].as_str().and_then(nonempty) {
        patch.insert("sourceMessageId", id);
    }
    let saved =
        s.db.collection::<Document>(SIDE)
            .find_one_and_update(
                doc! {"token":token,"chatId":chat,"threadId":param(thread,"id")?},
                doc! {"$set":patch,"$setOnInsert":{"createTime":now}},
            )
            .upsert(true)
            .return_document(ReturnDocument::After)
            .await?
            .ok_or_else(Error::missing)?;
    Ok(read::thread(saved))
}
