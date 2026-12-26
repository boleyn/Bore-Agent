//! Next renders the page. Only this private authenticated endpoint can read
//! account, project and publication data to construct its initial props.
use super::*;
use axum::extract::Path;
use futures_util::TryStreamExt;
use mongodb::bson::Bson;
use percent_encoding::{percent_decode_str, utf8_percent_encode};
use std::collections::HashMap;

type View = Result<Value, Error>;

fn encode(v: &str) -> String {
    utf8_percent_encode(v, crate::files::FILENAME_ESCAPE).to_string()
}
fn redirect(to: &str) -> Value {
    json!({"redirect":{"destination":to,"permanent":false}})
}
fn login(path: &str) -> Value {
    redirect(&format!("/login?lastRoute={}", encode(path)))
}
fn preview_path(link: &str, slug: Option<&str>) -> String {
    if let Some(slug) = slug.filter(|v| !v.is_empty()) {
        format!("/s/{}", encode(slug))
    } else {
        format!("/share/preview/{}", encode(link))
    }
}
fn return_path(v: &Value) -> String {
    let url = v["resolvedUrl"].as_str().unwrap_or("/");
    let query = &v["query"];
    let search = url
        .split('#')
        .next()
        .and_then(|p| p.find('?').map(|offset| &p[offset..]))
        .unwrap_or_default();
    let conv = &query["__workspaceConversation"];
    if let Some(id) = conv
        .as_str()
        .or_else(|| conv[0].as_str())
        .filter(|id| !id.trim().is_empty())
    {
        let id = percent_decode_str(id).decode_utf8().unwrap_or(id.into());
        return format!("/c/{}{search}", encode(&id));
    }
    match query["__workspaceView"].as_str() {
        Some(key @ ("library" | "projects" | "schedules" | "plugins" | "skills" | "devices")) => {
            format!("/{key}{search}")
        }
        _ => url.to_owned(),
    }
}
async fn canonical(s: &AppState, v: &Value) -> Result<Option<Value>, Error> {
    let Some(origin) = env::var("SITE_PUBLIC_ORIGIN")
        .ok()
        .filter(|v| !v.is_empty())
    else {
        return Ok(None);
    };
    let base = url::Url::parse(&origin).map_err(Error::internal)?;
    let host = v["host"].as_str().ok_or_else(Error::missing)?;
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
    {
        return Err(Error::missing());
    }
    let authority = host
        .parse::<axum::http::uri::Authority>()
        .map_err(|_| Error::missing())?;
    let host = authority.host().trim_end_matches('.').to_ascii_lowercase();
    if host == base.host_str().unwrap_or("").trim_end_matches('.') {
        return Ok(None);
    }
    let binding =
        s.db.collection::<Document>("site_domains")
            .find_one(doc! {"host":host,"verified":true})
            .await?
            .ok_or_else(Error::missing)?;
    let id = binding.get_str("shareId").map_err(|_| Error::missing())?;
    let link =
        s.db.collection::<Document>("share_links")
            .find_one(doc! {"shareId":id,"mode":"preview"})
            .await?
            .ok_or_else(Error::missing)?;
    let token = link.get_str("projectToken").map_err(|_| Error::missing())?;
    let owner = link.get_str("ownerUserId").map_err(|_| Error::missing())?;
    let settings =
        s.db.collection::<Document>("library_file_settings")
            .find_one(doc! {"_id":format!("{owner}/{}",library::sites::key(token))})
            .await?;
    let path = preview_path(
        id,
        settings.as_ref().and_then(|d| d.get_str("siteSlug").ok()),
    );
    Ok(Some(redirect(
        base.join(&path).map_err(Error::internal)?.as_str(),
    )))
}

async fn resolve_slug(s: &AppState, slug: &str) -> Result<String, Error> {
    let row =
        s.db.collection::<Document>("library_file_settings")
            .find_one(doc! {"siteSlug":slug})
            .await?
            .ok_or_else(Error::missing)?;
    let token = row
        .get_str("siteProjectToken")
        .map_err(|_| Error::missing())?;
    let owner = row.get_str("owner").map_err(|_| Error::missing())?;
    let link =
        s.db.collection::<Document>("share_links")
            .find_one(doc! {"projectToken":token,"ownerUserId":owner,"mode":"preview"})
            .sort(doc! {"createdAt":-1,"_id":-1})
            .await?
            .ok_or_else(Error::missing)?;
    Ok(link
        .get_str("shareId")
        .map_err(|_| Error::missing())?
        .to_owned())
}
fn site_name<'a>(project: &'a Document, settings: &'a Document) -> &'a str {
    settings
        .get_str("name")
        .ok()
        .filter(|name| !name.is_empty())
        .or_else(|| project.get_str("name").ok())
        .unwrap_or("站点")
}
async fn published(s: &AppState, v: &Value, viewer: Option<&str>, by_slug: bool) -> View {
    let slug = v["params"]["slug"].as_str();
    let id = if by_slug {
        resolve_slug(s, slug.ok_or_else(Error::missing)?).await?
    } else {
        v["params"]["shareId"]
            .as_str()
            .ok_or_else(Error::missing)?
            .to_owned()
    };
    let path = preview_path(&id, slug);
    let (project, prefs) = match share::preview(s, &id, viewer).await {
        Err(e) if e.0 == StatusCode::UNAUTHORIZED => return Ok(login(&path)),
        result => result?,
    };
    if share::record_visit(s, &project, viewer).await.is_err() {
        eprintln!("site visit counter unavailable");
    }
    let drive = s
        .db
        .collection::<Document>("site_plugins")
        .find_one(
            doc! {"owner":&project["userId"],"projectToken":&project["token"],"id":"google-drive"},
        )
        .projection(doc! {"_id":1})
        .await?
        .is_some();
    Ok(
        json!({"props":{"shareId":id,"previewPath":path,"siteName":site_name(&project,&prefs),"updatedAt":project.get_str("updatedAt").unwrap_or_default(),
        "driveEnabled":drive,"signedIn":viewer.is_some(),"connectorStatus":v["query"]["libraryConnectors"].as_str()}}),
    )
}
fn number(row: &Document, k: &str) -> i64 {
    match row.get(k) {
        Some(Bson::Int64(n)) => *n,
        Some(Bson::Int32(n)) => i64::from(*n),
        Some(Bson::Double(n)) => *n as i64,
        _ => 0,
    }
}
async fn analytics(s: &AppState, v: &Value, uid: &str) -> View {
    let id = v["params"]["shareId"].as_str().ok_or_else(Error::missing)?;
    let (project, prefs) = share::preview(s, id, Some(uid)).await?;
    if project.get_str("userId") != Ok(uid) {
        return Err(Error::missing());
    }
    let token = project.get_str("token").map_err(Error::internal)?;
    let days = if v["query"]["days"] == "7" { 7 } else { 30 };
    let today = chrono::Utc::now().date_naive();
    let dates: Vec<_> = (0..days)
        .rev()
        .map(|i| (today - chrono::Days::new(i)).to_string())
        .collect();
    let filter = doc! {"projectToken":token,"day":{"$gte":&dates[0],"$lte":today.to_string()}};
    let mut requests =
        s.db.collection::<Document>("site_daily_requests")
            .aggregate([
                doc! {"$match":&filter},
                doc! {"$group":{"_id":null,"count":{"$sum":"$requests"}}},
            ])
            .await?;
    let total = requests
        .try_next()
        .await?
        .map_or(0, |d| number(&d, "count"));
    let mut report=s.db.collection::<Document>("site_daily_visits").aggregate([
        doc!{"$match":filter},doc!{"$facet":{
          "daily":[{"$group":{"_id":"$day","views":{"$sum":"$views"},"visitors":{"$sum":{"$cond":["$viewer",1,0]}}}}],
          "distinct":[{"$match":{"viewer":{"$type":"string"}}},{"$group":{"_id":"$viewer"}},{"$count":"count"}]
        }}
    ]).await?;
    let result = report.try_next().await?.unwrap_or_default();
    let visitors = result
        .get_array("distinct")
        .ok()
        .and_then(|rows| rows.first())
        .and_then(Bson::as_document)
        .map_or(0, |d| number(d, "count"));
    let mut by_day = HashMap::new();
    for entry in result
        .get_array("daily")
        .into_iter()
        .flatten()
        .filter_map(Bson::as_document)
    {
        by_day.insert(
            entry.get_str("_id").map_err(Error::internal)?,
            (number(entry, "visitors"), number(entry, "views")),
        );
    }
    let mut views = 0;
    let daily: Vec<_> = dates
        .iter()
        .map(|day| {
            let (unique, count) = by_day.get(day.as_str()).copied().unwrap_or_default();
            views += count;
            json!({"day":day,"visitors":unique,"views":count})
        })
        .collect();
    Ok(
        json!({"props":{"shareId":id,"name":site_name(&project,&prefs),"editUrl":format!("/project/{}",encode(token)),
        "previewPath":preview_path(id,prefs.get_str("siteSlug").ok()),"days":days,"daily":daily,"requests":total,"visitors":visitors,"views":views}}),
    )
}

async fn load(s: &AppState, name: &str, h: &HeaderMap, v: &Value) -> View {
    if name == "home"
        && let Some(result) = canonical(s, v).await?
    {
        return Ok(result);
    }
    let viewer = match auth::user(s, h).await {
        Ok(user) => Some(id(&user)?),
        Err(e) if e.0 == StatusCode::UNAUTHORIZED => None,
        Err(e) => return Err(e),
    };
    if matches!(name, "preview" | "slug") {
        return published(s, v, viewer.as_deref(), name == "slug").await;
    }
    let Some(uid) = viewer else {
        return Ok(if name == "home" {
            login(&return_path(v))
        } else {
            login(v["resolvedUrl"].as_str().unwrap_or("/"))
        });
    };
    match name {
        "account" | "models" | "home" => Ok(json!({"props":{}})),
        "usage" => Ok(redirect("/models?tab=usage")),
        "project" => {
            let token = v["params"]["di"].as_str().ok_or_else(Error::missing)?;
            let p = projects::code::load(s, &uid, token, true).await?;
            let files = projects::outputs(s, &p).await?;
            Ok(
                json!({"props":{"di":token,"initialProject":{"token":token,"name":p.get_str("name").unwrap_or_default(),"files":files}}}),
            )
        }
        "edit" => {
            let share = v["params"]["shareId"].as_str().ok_or_else(Error::missing)?;
            let token = share::clone_project(s, &uid, share).await?;
            Ok(redirect(&format!("/project/{token}")))
        }
        "analytics" => analytics(s, v, &uid).await,
        _ => Err(Error::missing()),
    }
}
pub async fn page(
    State(s): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(view): Json<Value>,
) -> Result<Response, Error> {
    let key = crate::supervisor::viewer_token();
    let actual = headers
        .get("x-bore-page")
        .map(|v| v.as_bytes())
        .unwrap_or_default();
    if key.len() < 32 || !bool::from(key.as_bytes().ct_eq(actual)) {
        return Err(Error::unauthorized());
    }
    if !matches!(
        name.as_str(),
        "account"
            | "models"
            | "usage"
            | "home"
            | "project"
            | "preview"
            | "slug"
            | "edit"
            | "analytics"
    ) {
        return Err(Error::missing());
    }
    let result = match load(&s, &name, &headers, &view).await {
        Err(e)
            if matches!(
                e.0,
                StatusCode::FORBIDDEN | StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST
            ) =>
        {
            json!({"notFound":true})
        }
        other => other?,
    };
    Ok(Json(result).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn login_return_preserves_workspace_rewrites_and_query() {
        assert_eq!(
            return_path(&json!({"resolvedUrl":"/?k=v","query":{"__workspaceView":"projects"}})),
            "/projects?k=v"
        );
        assert_eq!(
            return_path(
                &json!({"resolvedUrl":"/?x=1","query":{"__workspaceConversation":["abc%2Fid"]}})
            ),
            "/c/abc%2Fid?x=1"
        );
        assert_eq!(
            return_path(&json!({"resolvedUrl":"/","query":{"__workspaceView":"//bad"}})),
            "/"
        );
        assert_eq!(
            login("/library?item=a&b")["redirect"]["destination"],
            "/login?lastRoute=%2Flibrary%3Fitem%3Da%26b"
        );
        assert_eq!(preview_path("abc", Some("site")), "/s/site");
    }
}
