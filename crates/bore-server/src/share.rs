//! An owner's preview publications share one set of project-level permissions
//! and data. Never derive the owner or project from a request body.
mod artifact;
mod build;
mod publish;
mod tools;
pub(crate) use publish::{clone_project, preview, record_visit};
pub(crate) use tools::tool;
mod database;
mod domains;
mod members;
#[cfg(test)]
mod tests;

use crate::{AppState, Error, auth, id, library, param, projects, storage};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequestParts, Path, Query, State},
    http::{HeaderMap, StatusCode, request::Parts},
    response::{IntoResponse, Response},
    routing::{get, post},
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
        .route("/api/share", post(publish::create))
        .route("/api/share/{shareId}", get(publish::show))
        .route("/api/share/{shareId}/clone", post(publish::clone))
        .route("/api/share/{shareId}/cover", get(publish::cover))
        .route("/api/sites/{shareId}", get(publish::asset))
        .route("/api/sites/{shareId}/", get(publish::asset))
        .route("/api/sites/{shareId}/{*assetPath}", get(publish::asset))
        .route(
            "/api/artifact-share",
            get(artifact::show)
                .post(artifact::create)
                .patch(artifact::update),
        )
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

// Sharing is a distinct boundary. A project can contain runtime memory,
// mirrored private attachments, Git metadata and local credentials.
fn shareable(path: &str) -> bool {
    path.split(['/', '\\']).all(|part| {
        let part = part.trim().to_ascii_lowercase();
        !matches!(part.as_str(), ".git" | ".aistudio" | ".files" | ".env")
            && (!part.starts_with(".env.") || part == ".env.example")
    })
}

async fn public_files(s: &AppState, project: &Document) -> Result<Value, Error> {
    let mut files = projects::files(s, project).await?;
    if let Some(entries) = files.as_object_mut() {
        entries.retain(|path, _| shareable(path));
    }
    Ok(files)
}

fn settings_id(owner: &str, project: &str) -> String {
    format!("{owner}/{}", library::sites::key(project))
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn collection(state: &AppState, name: &str) -> Collection<Document> {
    state.db.collection(name)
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
