use super::*;
use axum::extract::Query;
use futures_util::{StreamExt, stream};
use std::{collections::HashMap, env, time::Duration};
use url::Url;

const INLINE: u64 = 512 * 1024;
type Params = HashMap<String, String>;
struct Hub {
    client: reqwest::Client,
    base: Url,
    secret: String,
}
fn upstream() -> Error {
    Error::new(StatusCode::BAD_GATEWAY, "读取技能中心失败")
}
fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default().trim()
}
impl Hub {
    fn new(state: &AppState) -> Result<Self, Error> {
        let configured = |key: &str| {
            env::var(key)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| {
                    Error::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{key} 未配置"))
                })
        };
        let base = Url::parse(&format!(
            "{}/api/v1/",
            configured("SKILL_HUB")?.trim().trim_end_matches('/')
        ))
        .map_err(Error::internal)?;
        Ok(Self {
            client: state.http.clone(),
            base,
            secret: configured("SKILL_HUB_PROXY_SECRET")?,
        })
    }
    async fn get(&self, url: Url, limit: usize) -> Result<Vec<u8>, Error> {
        let mut response = self
            .client
            .get(url)
            .header("X-ClawHub-Proxy-Secret", self.secret.trim())
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|_| upstream())?;
        if !response.status().is_success() {
            return Err(Error::new(response.status(), "读取技能中心失败"));
        }
        let mut data = vec![];
        while let Some(chunk) = response.chunk().await.map_err(|_| upstream())? {
            if data.len() + chunk.len() > limit {
                return Err(upstream());
            }
            data.extend_from_slice(&chunk);
        }
        Ok(data)
    }
    async fn json(&self, url: Url) -> Result<Value, Error> {
        serde_json::from_slice(&self.get(url, 4 * 1024 * 1024).await?).map_err(|_| upstream())
    }
    async fn preview(&self, slug: &str, version: &str, path: &str) -> Result<String, Error> {
        let mut url = self.base.join("download").map_err(Error::internal)?;
        url.query_pairs_mut().extend_pairs([
            ("namespace", "skills"),
            ("slug", slug),
            ("version", version),
            ("path", path),
        ]);
        let data = self.get(url, INLINE as usize).await?;
        Ok(String::from_utf8_lossy(&data).into_owned())
    }
}
fn summary(item: &Value, fallback: &str) -> Value {
    let skill = &item["skill"];
    let version = &item["latestVersion"];
    let suspicious = ["llmAnalysis", "vtAnalysis"].iter().any(|analysis| {
        ["status", "verdict"].iter().any(|k| {
            matches!(
                text(&version[*analysis], k).to_ascii_lowercase().as_str(),
                "suspicious" | "malicious"
            )
        })
    });
    let number = |v: &Value| {
        v.as_u64()
            .or_else(|| v.as_str()?.parse().ok())
            .unwrap_or_default()
    };
    let slug = skill["slug"].as_str().unwrap_or(fallback);
    let owner = [
        text(item, "ownerHandle"),
        text(&item["owner"], "handle"),
        text(skill, "ownerUserId"),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or("");
    json!({"slug":slug,"displayName":skill["displayName"].as_str().unwrap_or(slug),"summary":text(skill,"summary"),"ownerHandle":owner,
        "downloads":number(&skill["stats"]["downloads"]),"stars":number(&skill["stats"]["stars"]),
        "createdAt":number(&skill["createdAt"]),"updatedAt":number(&skill["updatedAt"]),
        "highlighted":skill["badges"].get("highlighted").is_some(),"suspicious":suspicious})
}

pub(super) async fn browse(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<Params>,
) -> Result<Json<Value>, Error> {
    auth::user(&state, &headers).await?;
    let hub = Hub::new(&state)?;
    let value = |key: &str| params.get(key).map(|s| s.trim()).unwrap_or_default();
    let flag = |key: &str| matches!(value(key).to_ascii_lowercase().as_str(), "1" | "true");
    let q = value("q");
    let sort = match value("sort") {
        s @ ("relevance" | "newest" | "updated" | "downloads" | "installs" | "stars" | "name") => s,
        _ => "downloads",
    };
    let dir = match value("dir") {
        s @ ("asc" | "desc") => s,
        _ if sort == "name" => "asc",
        _ => "desc",
    };
    let offset = value("offset").parse::<i64>().unwrap_or(0).clamp(0, 10000);
    let limit = value("limit").parse::<i64>().unwrap_or(25).clamp(1, 50);
    let mut url = hub.base.join("skills/browse").map_err(Error::internal)?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("sort", sort)
            .append_pair("dir", dir)
            .append_pair("offset", &offset.to_string())
            .append_pair("limit", &limit.to_string());
        if !q.is_empty() {
            query.append_pair("q", q);
        }
        for key in ["highlighted", "nonSuspicious"] {
            if flag(key) {
                query.append_pair(key, "1");
            }
        }
    }
    let data = hub.json(url).await?;
    let items: Vec<_> = data["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| summary(v, ""))
        .collect();
    Ok(Json(
        json!({"ok":true,"q":q,"sort":sort,"dir":dir,"offset":offset,"limit":limit,
        "highlighted":flag("highlighted"),"nonSuspicious":flag("nonSuspicious"),
        "total":data["total"].as_u64().unwrap_or_default(),"hasMore":data["hasMore"]==true,"items":items}),
    ))
}

pub(super) async fn detail(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Result<Json<Value>, Error> {
    auth::user(&state, &headers).await?;
    let hub = Hub::new(&state)?;
    let slug = slug.trim().to_lowercase();
    if matches!(slug.as_str(), "" | "." | "..") || slug.contains(['/', '\\']) {
        return Err(Error::bad("技能编号无效"));
    }
    let mut url = hub.base.join("skills").map_err(Error::internal)?;
    url.path_segments_mut().map_err(|_| upstream())?.push(&slug);
    let data = hub.json(url).await?;
    let mut view = summary(&data, &slug);
    let latest = &data["latestVersion"];
    let version = text(latest, "version");
    let mut files = vec![];
    let mut contents = json!({});
    let mut pending = vec![];
    for file in latest["files"].as_array().into_iter().flatten() {
        let path = text(file, "path");
        if path.is_empty() {
            continue;
        }
        files.push(path);
        let size = file["size"].as_u64().unwrap_or_default();
        if size > INLINE {
            contents[path] = json!(format!("[文件过大，已跳过预览：{size} bytes]"));
        } else if pending.len() < 64 {
            pending.push(path.to_owned());
        } else {
            contents[path] = json!("[已达到预览文件上限]");
        }
    }
    let previews = stream::iter(pending)
        .map(|path| {
            let hub = &hub;
            let slug = &slug;
            async move {
                let content = hub.preview(slug, version, &path).await.unwrap_or_default();
                (path, content)
            }
        })
        .buffer_unordered(4);
    tokio::pin!(previews);
    while let Some((path, content)) = previews.next().await {
        contents[path] = json!(content);
    }
    view["ok"] = json!(true);
    view["ownerDisplayName"] = json!(
        data["owner"]["displayName"]
            .as_str()
            .unwrap_or(text(&data["owner"], "name"))
    );
    view["versions"] = json!(
        data["skill"]["stats"]["versions"]
            .as_u64()
            .unwrap_or_default()
    );
    view["latestVersion"] = json!({"version":version,"changelog":text(latest,"changelog"),"readmePath":text(latest,"readmePath"),
        "readmeText":latest["readmeText"].as_str().unwrap_or_default(),"fileCount":files.len(),"files":files,"fileContents":contents});
    Ok(Json(view))
}
