//! Account-scoped OAuth connections and file access for the document library.
mod files;
mod oauth;
#[cfg(test)]
mod tests;

use crate::{AppState, Error, auth, id};
use axum::{
    Extension, Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::any,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use mongodb::{
    Collection,
    bson::{DateTime, Document, doc},
    options::ReturnDocument,
};
use serde_json::{Value, json};
use std::{collections::HashMap, env, sync::Arc, time::Duration};

type Reply = Result<Response, Error>;
type Params = HashMap<String, String>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Provider {
    Google,
    Dropbox,
    Box,
    SharePoint,
}

use Provider::*;

impl Provider {
    fn name(self) -> &'static str {
        match self {
            Google => "google",
            Dropbox => "dropbox",
            Box => "box",
            SharePoint => "sharepoint",
        }
    }

    fn unavailable(self) -> Error {
        Error::new(
            StatusCode::BAD_GATEWAY,
            match self {
                Google => "Google Drive 暂时不可用",
                Dropbox => "Dropbox 文件服务暂时不可用。",
                Box => "Box 文件服务暂时不可用。",
                SharePoint => "SharePoint 文件服务暂时不可用。",
            },
        )
    }

    fn collection(self, state: &AppState) -> Collection<Document> {
        state.db.collection(match self {
            Google => "library_drive_connections",
            Dropbox => "library_dropbox_connections",
            Box => "library_box_connections",
            SharePoint => "library_sharepoint_connections",
        })
    }
}

// Only these fixed server-side endpoints receive bearer tokens or client credentials.
struct Connector {
    provider: Provider,
    client_id: String,
    secret: String,
    redirect: String,
    key: Option<[u8; 32]>,
    token_url: String,
    api: String,
    dropbox_download: String,
}

impl Connector {
    fn new(provider: Provider) -> Self {
        let (prefix, token_url, api) = match provider {
            Google => (
                "GOOGLE_DRIVE",
                "https://oauth2.googleapis.com/token",
                "https://www.googleapis.com/drive/v3/files",
            ),
            Dropbox => (
                "DROPBOX",
                "https://api.dropboxapi.com/oauth2/token",
                "https://api.dropboxapi.com/2/files",
            ),
            Box => (
                "BOX",
                "https://api.box.com/oauth2/token",
                "https://api.box.com/2.0",
            ),
            SharePoint => (
                "SHAREPOINT",
                "https://login.microsoftonline.com/organizations/oauth2/v2.0/token",
                "https://graph.microsoft.com/v1.0",
            ),
        };
        let read = |suffix| env::var(format!("{prefix}_{suffix}")).unwrap_or_default();
        let key = env::var("LIBRARY_CONNECTOR_KEY")
            .ok()
            .and_then(|s| STANDARD.decode(s.trim()).ok())
            .and_then(|k| k.try_into().ok());
        Self {
            provider,
            client_id: read("CLIENT_ID"),
            secret: read("CLIENT_SECRET"),
            redirect: read("REDIRECT_URI"),
            key,
            token_url: token_url.into(),
            api: api.into(),
            dropbox_download: "https://content.dropboxapi.com/2/files/download".into(),
        }
    }

    fn configured(&self) -> bool {
        self.key.is_some()
            && !self.client_id.is_empty()
            && !self.secret.is_empty()
            && !self.redirect.is_empty()
    }

    fn routes(self) -> Router<AppState> {
        let name = self.provider.name();
        let files = if self.provider == Google {
            "drive"
        } else {
            name
        };
        Router::new()
            .route(
                &format!("/api/library/connectors/{name}"),
                any(oauth::handle),
            )
            .route(
                &format!("/api/library/connectors/{files}-files"),
                any(files::handle),
            )
            .layer(Extension(Arc::new(self)))
            .layer(DefaultBodyLimit::max(16 << 20))
            .layer(axum::middleware::map_response(
                |mut r: Response| async move {
                    r.headers_mut()
                        .insert(header::CACHE_CONTROL, "private, no-store".parse().unwrap());
                    r
                },
            ))
    }
}

pub fn routes() -> Router<AppState> {
    [Google, Dropbox, Box, SharePoint]
        .into_iter()
        .fold(Router::new(), |app, provider| {
            app.merge(Connector::new(provider).routes())
        })
}

fn params(uri: &Uri) -> Result<Params, Error> {
    let mut query = Params::new();
    for (name, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        if query
            .insert(name.into_owned(), value.into_owned())
            .is_some()
        {
            return Err(Error::bad("请求参数重复"));
        }
    }
    Ok(query)
}

fn payload(body: &Bytes) -> Result<Value, Error> {
    if body.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(body).map_err(|_| Error::bad("请求无效"))
}

fn not_allowed(methods: &'static str) -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, methods)]).into_response()
}
