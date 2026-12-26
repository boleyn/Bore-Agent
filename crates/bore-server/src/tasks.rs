//! Background delegations run in the tool worker. Mongo owns admission,
//! cancellation and terminal results. A lost lease never restarts a task.
mod legacy;
#[cfg(test)]
mod tests;

use crate::{AppState, Error, id, internal_user, param, projects};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use futures_util::TryStreamExt;
use mongodb::{
    Collection, Database, IndexModel,
    bson::{self, Document, doc},
    error::{ErrorKind, WriteFailure},
    options::IndexOptions,
};
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

const TABLE: &str = "agent_tasks";
const LEASE_MS: i64 = 60_000;
const LIMIT: i32 = 8;
const PER_CHAT: i32 = 2;
const INTERRUPTED: &str =
    "Worker process ended; operation outcome may be partial. Inspect workspace before retrying.";

pub(crate) async fn ensure_indexes(db: &Database) -> mongodb::error::Result<()> {
    // A single insert obtains both slots. Finishing, cancellation or expiry
    // releases both by moving the record out of the partial indexes.
    let active = IndexOptions::builder()
        .unique(true)
        .partial_filter_expression(doc! {"status":"running"})
        .build();
    db.collection::<Document>(TABLE)
        .create_indexes([
            IndexModel::builder()
                .keys(doc! {"owner":1,"token":1,"chatId":1,"updatedAt":-1})
                .build(),
            IndexModel::builder()
                .keys(doc! {"slot":1})
                .options(active.clone())
                .build(),
            IndexModel::builder()
                .keys(doc! {"owner":1,"token":1,"chatId":1,"chatSlot":1})
                .options(active)
                .build(),
        ])
        .await?;
    Ok(())
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn truncate(text: &str, mut units: usize) -> &str {
    for (index, c) in text.char_indices() {
        if units < c.len_utf16() {
            return &text[..index];
        }
        units -= c.len_utf16();
    }
    text
}

fn key(value: &str) -> Result<&str, Error> {
    Uuid::try_parse(value)
        .ok()
        .filter(|v| v.to_string() == value)
        .map(|_| value)
        .ok_or_else(|| Error::bad("invalid_task_id"))
}

fn missing() -> Error {
    Error::new(StatusCode::NOT_FOUND, "task_not_found")
}
fn capacity() -> Error {
    Error::new(
        StatusCode::TOO_MANY_REQUESTS,
        "background_task_capacity_reached",
    )
}

struct Store {
    table: Collection<Document>,
    scope: Document,
    directory: PathBuf,
}

impl Store {
    fn new(s: &AppState, user: &str, token: &str, chat: &str) -> Self {
        Self {
            table: s.db.collection(TABLE),
            scope: doc! {"owner":user,"token":token,"chatId":chat},
            directory: legacy::directory(&s.root, user, token, chat),
        }
    }

    fn filter(&self, task: &str) -> Document {
        let mut d = self.scope.clone();
        d.insert("_id", task);
        d
    }

    async fn expire(&self, mut filter: Document) -> Result<(), Error> {
        filter.extend(doc! {"status":"running","leaseUntil":{"$lte":now()}});
        self.table
            .update_many(
                filter,
                doc! {
                    "$set":{"status":"interrupted","result":INTERRUPTED},
                    "$rename":{"leaseUntil":"updatedAt"},
                    "$unset":{"worker":"","slot":"","chatSlot":"","cancelRequested":""}
                },
            )
            .await?;
        Ok(())
    }

    async fn start(&self, prompt: &str) -> Result<Value, Error> {
        self.expire(Document::new()).await?;
        for _ in 0..=LIMIT {
            let mut slots = [false; LIMIT as usize];
            let mut local = [false; PER_CHAT as usize];
            let mut cursor = self
                .table
                .find(doc! {"status":"running"})
                .projection(doc! {
                    "slot":1,"chatSlot":1,"owner":1,"token":1,"chatId":1
                })
                .await?;
            while let Some(row) = cursor.try_next().await? {
                if let Ok(slot) = row.get_i32("slot")
                    && let Some(used) = slots.get_mut(slot as usize)
                {
                    *used = true;
                }
                if self.scope.iter().all(|(k, v)| row.get(k) == Some(v))
                    && let Ok(slot) = row.get_i32("chatSlot")
                    && let Some(used) = local.get_mut(slot as usize)
                {
                    *used = true;
                }
            }
            let slot = slots.iter().position(|v| !*v).ok_or_else(capacity)?;
            let chat_slot = local.iter().position(|v| !*v).ok_or_else(capacity)?;
            let id = Uuid::new_v4().to_string();
            let worker = Uuid::new_v4().to_string();
            let time = now();
            let mut row = self.filter(&id);
            row.extend(doc!{"prompt":truncate(prompt,4000),"status":"running","slot":slot as i32,
                "chatSlot":chat_slot as i32,"worker":&worker,"createdAt":time,"updatedAt":time,"leaseUntil":time+LEASE_MS});
            match self.table.insert_one(&row).await {
                Ok(_) => return Ok(json!({"task":view(row),"lease":worker})),
                Err(e) if matches!(e.kind.as_ref(), ErrorKind::Write(WriteFailure::WriteError(e)) if e.code==11000) =>
                {
                    continue;
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(capacity())
    }

    async fn list(&self) -> Result<Value, Error> {
        self.expire(self.scope.clone()).await?;
        let mut records = self.legacy_tasks().await?;
        let mut cursor = self
            .table
            .find(self.scope.clone())
            .sort(doc! {"updatedAt":-1,"_id":1})
            .limit(20)
            .await?;
        while let Some(row) = cursor.try_next().await? {
            records.push(view(row));
        }
        records.sort_by_key(|v| std::cmp::Reverse(v["updatedAt"].as_i64()));
        records.truncate(20);
        Ok(Value::Array(records))
    }

    async fn lookup(&self, key: &str, cancel: bool) -> Result<Value, Error> {
        let filter = self.filter(key);
        self.expire(filter.clone()).await?;
        if cancel {
            let mut live = filter.clone();
            live.insert("status", "running");
            if let Some(row) = self
                .table
                .find_one_and_update(live, doc! {"$set":{"cancelRequested":true}})
                .await?
            {
                return Ok(view(row));
            }
        }
        if let Some(row) = self.table.find_one(filter).await? {
            return Ok(view(row));
        }
        let old = self.legacy_task(key, cancel).await?.unwrap_or(Value::Null);
        if cancel && old.is_null() {
            return Err(missing());
        }
        Ok(old)
    }

    async fn worker(&self, key: &str, body: &Value, heartbeat: bool) -> Result<Value, Error> {
        let time = now();
        let mut live = self.filter(key);
        live.extend(
            doc! {"status":"running","worker":param(body,"lease")?,"leaseUntil":{"$gt":time}},
        );
        if heartbeat {
            live.insert("cancelRequested", doc! {"$ne":true});
            let update = doc! {"$max":{"leaseUntil":time+LEASE_MS}};
            let renewed = self.table.update_one(live, update).await?;
            return Ok(json!({"stop":renewed.matched_count==0}));
        }
        let status = match param(body, "status")? {
            v @ ("cancelled" | "failed" | "completed") => v,
            _ => return Err(Error::bad("invalid_task_status")),
        };
        let mut set = doc! {"status":status,"updatedAt":time,"result":truncate(body["result"].as_str().unwrap_or_default(),6000)};
        if let Some(usage) = body.get("usage") {
            let count = |k: &str| {
                usage[k]
                    .as_i64()
                    .filter(|n| *n >= 0)
                    .ok_or_else(|| Error::bad("invalid_task_usage"))
            };
            set.insert(
                "usage",
                doc! {"calls":count("calls")?,"totalTokens":count("totalTokens")?},
            );
        }
        // A cancellation recorded before completion wins. Match both the lease
        // and the running state so an old worker cannot overwrite a final row.
        let mut normal = live.clone();
        normal.insert("cancelRequested", doc! {"$ne":true});
        let update = |set: Document| doc! {"$set":set,"$unset":{"leaseUntil":"","slot":"","chatSlot":"","worker":"","cancelRequested":""}};
        if self
            .table
            .update_one(normal, update(set.clone()))
            .await?
            .matched_count
            == 0
        {
            live.insert("cancelRequested", true);
            set.insert("status", "cancelled");
            if self
                .table
                .update_one(live, update(set))
                .await?
                .matched_count
                == 0
            {
                return Err(Error::new(StatusCode::CONFLICT, "task_lease_lost"));
            }
        }
        Ok(Value::Null)
    }
}

fn view(mut row: Document) -> Value {
    let mut out = json!({"id":row.get("_id")});
    for field in [
        "status",
        "prompt",
        "createdAt",
        "updatedAt",
        "leaseUntil",
        "result",
        "usage",
    ] {
        if let Some(v) = row.remove(field) {
            out[field] = json!(v);
        }
    }
    out
}

pub(crate) async fn bridge(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let owner = id(&internal_user(&s, &h).await?)?;
    let token = param(&body, "token")?;
    let chat = param(&body, "chatId")?;
    projects::access(&s, &owner, token).await?;
    let store = Store::new(&s, &owner, token, chat);
    let task_id = || key(param(&body, "id")?);
    let out = match param(&body, "action")? {
        "list" => store.list().await?,
        "start" => store.start(param(&body, "prompt")?).await?,
        action @ ("get" | "cancel") => store.lookup(task_id()?, action == "cancel").await?,
        action @ ("heartbeat" | "finish") => {
            store
                .worker(task_id()?, &body, action == "heartbeat")
                .await?
        }
        _ => return Err(Error::bad("invalid_task_action")),
    };
    Ok(Json(out))
}
