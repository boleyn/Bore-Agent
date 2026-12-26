//! History, message operations and side threads share a single authorization
//! boundary. Only the project/skill token is persisted on conversation rows.
mod edit;
mod read;
mod transcript;
mod write;
pub(crate) use write::{bridge, recent, save_side, scheduled, side_context, submitted};

use crate::{AppState, Error, auth, id, param, projects};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, Method, StatusCode, Uri},
    routing::{get, post},
};
use futures_util::TryStreamExt;
use mongodb::{
    Collection, Database, IndexModel,
    bson::{self, Bson, DateTime, Document, doc},
    options::IndexOptions,
};
use serde_json::{Value, json};
use std::collections::HashMap;

pub(crate) use edit::new_id;
pub(crate) use read::extract_text;
pub use read::list;

const META: &str = "conversations";
const ITEMS: &str = "conversation_items";
const SIDE: &str = "conversation_side_chats";
const DEFAULT_TITLE: &str = "历史记录";

pub async fn ensure_indexes(db: &Database) -> anyhow::Result<()> {
    for (name, keys, unique) in [
        (
            "chat_file_snapshots",
            doc! {"token":1,"chatId":1,"assistantMessageId":1},
            true,
        ),
        (
            "chat_file_snapshots",
            doc! {"token":1,"chatId":1,"createdAt":-1},
            false,
        ),
        (
            "agent_context_checkpoints",
            doc! {"token":1,"chatId":1},
            false,
        ),
        (META, doc! {"token":1, "chatId":1}, false),
        (
            META,
            doc! {"token":1, "deleteTime":1, "top":-1, "updateTime":-1},
            false,
        ),
        (ITEMS, doc! {"token":1, "chatId":1, "time":1}, false),
        (ITEMS, doc! {"token":1, "chatId":1, "dataId":1}, false),
        (SIDE, doc! {"token":1, "chatId":1, "updateTime":-1}, false),
        (SIDE, doc! {"token":1, "chatId":1, "threadId":1}, true),
    ] {
        let mut index = IndexModel::builder().keys(keys).build();
        if unique {
            index.options = Some(IndexOptions::builder().unique(true).build());
        }
        db.collection::<Document>(name).create_index(index).await?;
    }
    Ok(())
}

pub fn routes() -> Router<AppState> {
    let mut routes = Router::new()
        .route("/api/core/chat/init", get(handle))
        .route(
            "/api/core/chat/history/deleteMessage",
            post(handle).delete(handle),
        )
        .route(
            "/api/core/chat/history/truncateFromMessage",
            post(handle).patch(handle),
        )
        .route("/api/core/chat/history/rewindLatestTurn", post(handle))
        .route("/api/core/chat/record/getRecords_v2", post(handle))
        .route("/api/chat/feedback", post(handle))
        .route("/api/v2/chat/side-chats", get(handle).delete(handle));
    for prefix in ["/api/core/chat", "/api/core/chat/history"] {
        routes = routes
            .route(&format!("{prefix}/getHistories"), get(handle).post(handle))
            .route(
                &format!("{prefix}/updateHistory"),
                post(handle).patch(handle).put(handle),
            )
            .route(&format!("{prefix}/delHistory"), post(handle).delete(handle))
            .route(
                &format!("{prefix}/clearHistories"),
                post(handle).delete(handle),
            );
    }
    routes
}

struct Chat<'a> {
    state: &'a AppState,
    user: &'a Document,
    token: &'a str,
    chat: &'a str,
}

fn active(token: &str) -> Document {
    doc! {"token": token, "deleteTime":null, "chatId":{"$type":"string","$ne":""}}
}

impl Chat<'_> {
    fn filter(&self) -> Document {
        doc! {"token": self.token, "chatId": self.chat}
    }
    fn meta(&self) -> Collection<Document> {
        self.state.db.collection(META)
    }
    fn items(&self) -> Collection<Document> {
        self.state.db.collection(ITEMS)
    }
    async fn lookup(&self, deleted: bool) -> Result<Option<Document>, Error> {
        let mut filter = self.filter();
        if !deleted {
            filter.insert("deleteTime", Bson::Null);
        }
        Ok(self.meta().find_one(filter).await?)
    }
}

fn nonempty(value: &str) -> Option<&str> {
    Some(value.trim()).filter(|s| !s.is_empty())
}
fn missing(label: &str) -> Error {
    Error::new(StatusCode::NOT_FOUND, label)
}

async fn handle(
    State(state): State<AppState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    bytes: Bytes,
) -> Result<Json<Value>, Error> {
    let user = auth::user(&state, &headers).await?;
    let op = uri.path().rsplit('/').next().unwrap_or_default();
    if op == "updateHistory" && bytes.len() > 8 << 20 {
        return Err(Error::new(StatusCode::PAYLOAD_TOO_LARGE, "消息内容过大"));
    }
    let mut body: Value = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&bytes).map_err(|_| Error::bad("无效的 JSON 请求"))?
    };
    for field in [
        "token",
        "chatId",
        "messageId",
        "afterMessageId",
        "conversationId",
        "threadId",
    ] {
        if let Some(value) = query.get(field)
            && !(op == "feedback" && body[field].is_string())
        {
            let data = body
                .as_object_mut()
                .ok_or_else(|| Error::bad("请求格式错误"))?;
            data.insert(field.to_owned(), json!(value));
        }
    }
    if matches!(op, "feedback" | "side-chats")
        && let Some(token) = headers
            .get("x-project-token")
            .and_then(|v| v.to_str().ok())
            .and_then(nonempty)
    {
        body.as_object_mut()
            .ok_or_else(|| Error::bad("请求格式错误"))?
            .insert("token".into(), json!(token));
    }
    let token = param(&body, "token")?.trim();
    projects::access(&state, &id(&user)?, token).await?;

    match op {
        "getHistories" => {
            let rows = list(&state, token).await?;
            return Ok(Json(json!({"list":rows, "total":rows.len()})));
        }
        "clearHistories" => {
            let result = state
                .db
                .collection::<Document>(META)
                .update_many(active(token), edit::soft_delete())
                .await?;
            return Ok(Json(json!({"deletedCount":result.modified_count})));
        }
        _ => {}
    }

    let chat = match op {
        "side-chats" => param(&body, "conversationId").or_else(|_| {
            query
                .get("conversation_id")
                .map(String::as_str)
                .and_then(nonempty)
                .ok_or_else(|| Error::bad("缺少 conversationId"))
        })?,
        "feedback" => param(&body, "conversationId").or_else(|_| param(&body, "chatId"))?,
        _ => param(&body, "chatId")?,
    }
    .trim();
    let c = Chat {
        state: &state,
        user: &user,
        token,
        chat,
    };
    let _guard = if matches!(op, "init" | "getRecords_v2" | "side-chats") {
        None
    } else {
        Some(c.edit_lock().await)
    };
    let result = match op {
        "init" => {
            let mut result = json!({"chatId":chat});
            if let Some(meta) = c.lookup(false).await? {
                result["title"] = read::summary(&meta)["title"].take();
            }
            result
        }
        "getRecords_v2" => c.records(&body).await?,
        "side-chats" => c.threads(&body, method == Method::DELETE).await?,
        "updateHistory" => c.update(&body).await?,
        "delHistory" => c.delete().await?,
        "deleteMessage" => c.delete_message(param(&body, "messageId")?.trim()).await?,
        "truncateFromMessage" => c.truncate(&body).await?,
        "rewindLatestTurn" => c.rewind().await?,
        "feedback" => c.feedback(&body).await?,
        _ => return Err(Error::missing()),
    };
    Ok(Json(result))
}

#[cfg(test)]
mod mongo;
