mod dashboard;
mod resources;
pub(crate) mod schedules;

use crate::{AppState, Error, auth, id, models, param, projects};
use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use futures_util::TryStreamExt;
use mongodb::{
    Collection,
    bson::{self, Bson, Document, doc},
};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/schedules",
            get(schedules::list).post(schedules::change),
        )
        .route(
            "/api/core/resources/manage",
            get(resources::list).post(resources::change),
        )
        .route("/api/dashboard/overview", get(dashboard::overview))
        .route("/api/dashboard/model-usage", get(dashboard::usage))
}

fn uuid<'a>(body: &'a Value, key: &str) -> Result<&'a str, Error> {
    let value = param(body, key)?;
    Uuid::parse_str(value).map_err(|_| Error::bad("无效的资源 ID"))?;
    Ok(value)
}
fn iso(date: &bson::DateTime) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(date.timestamp_millis())
        .map(|v| v.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

pub async fn ensure_indexes(db: &mongodb::Database) -> anyhow::Result<()> {
    use mongodb::{IndexModel, options::IndexOptions};
    for (table, keys, unique) in [
        (
            "user_infra_resources",
            doc! {"userId":1,"kind":1,"updatedAt":-1},
            false,
        ),
        (
            "user_infra_resources",
            doc! {"resourceId":1,"userId":1},
            true,
        ),
        ("conversation_schedules", doc! {"state":1,"nextAt":1}, false),
        ("conversation_schedules", doc! {"owner":1,"nextAt":1}, false),
    ] {
        let mut index = IndexModel::builder().keys(keys).build();
        if unique {
            index.options = Some(IndexOptions::builder().unique(true).build());
        }
        db.collection::<Document>(table).create_index(index).await?;
    }
    Ok(())
}

#[cfg(test)]
mod mongo;
