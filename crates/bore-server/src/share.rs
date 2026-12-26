//! An owner's preview publications share one set of project-level permissions
//! and data. Never derive the owner or project from a request body.
mod database;
mod domains;
mod members;

use crate::{AppState, Error, auth, id};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequestParts, Path, Query},
    http::{StatusCode, request::Parts},
    routing::get,
};
use futures_util::TryStreamExt;
use mongodb::{
    Collection, Database,
    bson::{Document, doc},
    error::{ErrorKind, WriteFailure},
};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/share/{shareId}/members",
            get(members::list).patch(members::update),
        )
        .route(
            "/api/share/{shareId}/plugins",
            get(plugins).delete(disconnect),
        )
        .route(
            "/api/share/{shareId}/domains",
            get(domains::list)
                .post(domains::change)
                .patch(domains::change)
                .delete(domains::change),
        )
        .route(
            "/api/share/{shareId}/database",
            get(database::list)
                .put(database::put)
                .layer(DefaultBodyLimit::max(256 * 1024)),
        )
}

struct Site {
    db: Database,
    owner: String,
    username: String,
    project: String,
    link: String,
}

fn missing() -> Error {
    Error::new(StatusCode::NOT_FOUND, "找不到站点")
}

impl FromRequestParts<AppState> for Site {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Error> {
        let user = auth::user(state, &parts.headers).await?;
        let owner = id(&user)?;
        let Path(link) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(|_| missing())?;
        let publication = state
            .db
            .collection::<Document>("share_links")
            .find_one(doc! {"shareId":&link, "mode":"preview", "ownerUserId":&owner})
            .projection(doc! {"projectToken":1})
            .await?
            .ok_or_else(missing)?;
        let project = publication
            .get_str("projectToken")
            .ok()
            .filter(|s| !s.is_empty())
            .ok_or_else(missing)?;
        Ok(Self {
            db: state.db.clone(),
            owner,
            username: user
                .get_str("username")
                .map_err(Error::internal)?
                .to_owned(),
            project: project.to_owned(),
            link,
        })
    }
}

impl Site {
    fn collection(&self, name: &str) -> Collection<Document> {
        self.db.collection(name)
    }

    fn scope(&self) -> Document {
        doc! {"owner":&self.owner, "projectToken":&self.project}
    }

    fn publications(&self) -> Document {
        doc! {"ownerUserId":&self.owner, "mode":"preview", "projectToken":&self.project}
    }
}

fn write_error(e: mongodb::error::Error, conflict: &str) -> Error {
    match e.kind.as_ref() {
        ErrorKind::Write(WriteFailure::WriteError(write)) if write.code == 11000 => {
            Error::new(StatusCode::CONFLICT, conflict)
        }
        ErrorKind::Command(cmd) if cmd.code == 11000 => Error::new(StatusCode::CONFLICT, conflict),
        _ => e.into(),
    }
}

async fn plugins(site: Site) -> Result<Json<Value>, Error> {
    let plugins = site
        .collection("site_plugins")
        .find(site.scope())
        .projection(doc! {"_id":0, "id":1, "name":1})
        .sort(doc! {"name":1})
        .await?
        .try_collect::<Vec<_>>()
        .await?;
    Ok(Json(json!({"plugins": plugins})))
}

#[derive(Deserialize)]
struct PluginQuery {
    #[serde(rename = "pluginId")]
    id: String,
}

async fn disconnect(site: Site, Query(q): Query<PluginQuery>) -> Result<StatusCode, Error> {
    if q.id.trim().is_empty() {
        return Err(Error::bad("请选择插件"));
    }
    let mut filter = site.scope();
    filter.insert("id", q.id);
    site.collection("site_plugins").delete_many(filter).await?;
    Ok(StatusCode::NO_CONTENT)
}
