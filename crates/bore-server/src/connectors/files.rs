use super::*;
use crate::plugins::network;
use oauth::Access;
use reqwest::{Client, RequestBuilder};
use url::Url;

const LIMIT: u64 = 10 * 1024 * 1024;
const FILENAME: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'.')
    .remove(b'-')
    .remove(b'_')
    .remove(b'~')
    .remove(b'!');

struct Listing<'a> {
    folder: &'a str,
    search: &'a str,
    cursor: &'a str,
    file: Option<&'a str>,
    rename: Option<&'a str>,
}

fn word(v: &str) -> bool {
    !v.is_empty()
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn digits(v: &str) -> bool {
    !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
}
fn sharepoint_path(id: &str) -> Option<String> {
    let valid = |v: &str, extra: &str| {
        !v.is_empty()
            && v.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-".contains(c) || extra.contains(c))
    };
    let parts: Vec<_> = id.split(':').collect();
    match parts.as_slice() {
        [drive, item] if valid(drive, "!") && valid(item, "!") => {
            Some(format!("/drives/{drive}/items/{item}"))
        }
        ["list", site, list, item]
            if !matches!(*site, "." | "..") && valid(site, ".,") && word(list) && digits(item) =>
        {
            Some(format!("/sites/{site}/lists/{list}/items/{item}/driveItem"))
        }
        _ => None,
    }
}

impl<'a> Listing<'a> {
    fn parse(
        provider: Provider,
        q: &'a Params,
        patch: bool,
        body: &'a Value,
    ) -> Result<Self, Error> {
        let field = |key: &str| q.get(key).map(String::as_str);
        let file = field("file");
        let folder = field("folder").unwrap_or_default();
        let query = field("query").unwrap_or_default();
        let search = query.trim();
        let cursor = field("cursor").unwrap_or(if provider == SharePoint { "0" } else { "" });
        let valid_id = |v: &str| match provider {
            Google => v.len() <= 256 && word(v),
            Dropbox => v.strip_prefix("id:").is_some_and(word),
            Box => digits(v),
            SharePoint => sharepoint_path(v).is_some(),
        };
        let valid_cursor = match provider {
            SharePoint => {
                cursor.len() <= 7 && digits(cursor) && query.encode_utf16().count() <= 500
            }
            Box if !search.is_empty() => cursor.is_empty() || (cursor.len() <= 4 && digits(cursor)),
            _ => true,
        };
        let invalid = || Error::bad("文件参数无效");
        if !valid_cursor
            || (provider != SharePoint && !folder.is_empty() && !valid_id(folder))
            || file.is_some_and(|v| !valid_id(v))
        {
            return Err(invalid());
        }
        let rename = if patch {
            Some(
                body["name"]
                    .as_str()
                    .filter(|v| {
                        provider == Google
                            && file.is_some()
                            && !v.trim().is_empty()
                            && v.encode_utf16().count() <= 255
                    })
                    .ok_or_else(invalid)?
                    .trim(),
            )
        } else {
            None
        };
        Ok(Self {
            folder,
            search,
            cursor,
            file,
            rename,
        })
    }
}

pub(super) async fn handle(
    State(s): State<AppState>,
    Extension(c): Extension<Arc<Connector>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Reply {
    let owner = id(&auth::user(&s, &headers).await?)?;
    let patch = method == Method::PATCH && c.provider == Google;
    if method != Method::GET && !patch {
        return Ok(not_allowed(if c.provider == Google {
            "GET, PATCH"
        } else {
            "GET"
        }));
    }
    let q = params(&uri)?;
    let body = if patch { payload(&body)? } else { Value::Null };
    let listing = Listing::parse(c.provider, &q, patch, &body)?;
    let access = if c.provider == Box {
        // Once started, finish rotating a single-use token even if the browser cancels a search.
        let (connector, state) = (c.clone(), s.clone());
        tokio::spawn(async move { connector.access(&state, &owner, false, false).await })
            .await
            .map_err(Error::internal)?
    } else {
        c.access(
            &s,
            &owner,
            patch,
            listing.file.is_none() && listing.search.is_empty(),
        )
        .await
    }?;
    let token = match access {
        Access::Token(t) => t,
        Access::Empty => return Ok(Json(json!({"files":[]})).into_response()),
        Access::NeedsRenameScope => {
            return Ok((
                StatusCode::FORBIDDEN,
                Json(json!({"authorize":true,"error":"重命名需要授权修改 Drive 文件元数据"})),
            )
                .into_response());
        }
    };
    let http = &s.http;
    let response = match c.provider {
        Google => google(http, &c.api, &token, &listing, &q).await,
        Dropbox => dropbox(http, &c, &token, &listing).await,
        SharePoint => sharepoint(http, &c.api, &token, &listing).await,
        Box => box_files(http, &c.api, &token, &listing).await,
    };
    response.map_err(|e| {
        if e.0 == StatusCode::INTERNAL_SERVER_ERROR {
            c.provider.unavailable()
        } else {
            e
        }
    })
}

fn failure(message: &str) -> Error {
    Error::new(StatusCode::BAD_GATEWAY, message)
}
fn too_large(google: bool) -> Error {
    Error::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        if google {
            "附件超过 10 MB"
        } else {
            "附件超过 10 MB。"
        },
    )
}
fn oversized(size: &Value) -> bool {
    size.as_u64()
        .or_else(|| size.as_str()?.parse().ok())
        .is_some_and(|n| n > LIMIT)
}
async fn send(req: RequestBuilder) -> Result<reqwest::Response, Error> {
    Ok(req.timeout(Duration::from_secs(45)).send().await?)
}
async fn list(req: RequestBuilder, message: &str) -> Result<Value, Error> {
    let response = send(req).await?;
    if !response.status().is_success() {
        return Err(if response.status() == StatusCode::TOO_MANY_REQUESTS {
            Error::new(response.status(), message)
        } else {
            failure(message)
        });
    }
    Ok(response.json().await?)
}

// Providers may hand back a short-lived, signed CDN link. Resolve and pin each
// new public HTTPS destination and never forward the original bearer token.
async fn download(req: RequestBuilder) -> Result<reqwest::Response, Error> {
    let mut response = req.send().await?;
    for _ in 0..5 {
        if !response.status().is_redirection() {
            break;
        }
        let invalid = || failure("无效的文件下载地址");
        let next = response
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(invalid)?;
        let url = response.url().join(next).map_err(|_| invalid())?;
        network::mcp_endpoint(url.as_str()).map_err(|_| invalid())?;
        let client = network::client(&url, false).await.map_err(|_| invalid())?;
        response = client.get(url).send().await?;
    }
    Ok(response)
}

async fn attachment(
    mut content: reqwest::Response,
    name: &str,
    mime: Option<&str>,
    stream: bool,
) -> Reply {
    let body = if stream {
        Body::from_stream(content.bytes_stream())
    } else {
        if content.content_length().is_some_and(|n| n > LIMIT) {
            return Err(too_large(mime.is_some()));
        }
        let mut data = Vec::new();
        while let Some(bytes) = content.chunk().await? {
            if data.len() + bytes.len() > LIMIT as usize {
                return Err(too_large(mime.is_some()));
            }
            data.extend_from_slice(&bytes);
        }
        Body::from(data)
    };
    let name = percent_encoding::utf8_percent_encode(name, FILENAME);
    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename*=UTF-8''{name}"),
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if let Some(mime) = mime {
        builder = builder.header("x-attachment-type", mime);
    }
    builder.body(body).map_err(Error::internal)
}

fn drive_error(code: StatusCode) -> Error {
    let message = match code {
        StatusCode::UNAUTHORIZED => "Google Drive 授权已失效，请重新连接",
        StatusCode::FORBIDDEN => "Google Drive 拒绝了读取请求，请检查文件权限",
        StatusCode::NOT_FOUND | StatusCode::GONE => "文件可能已删除或共享已结束",
        StatusCode::TOO_MANY_REQUESTS => "Google Drive 请求过于频繁，请稍后重试",
        _ => return failure("Google Drive 暂时无法读取文件，请稍后重试"),
    };
    Error::new(code, message)
}

fn drive_query(api: &str, l: &Listing<'_>, q: &Params) -> Result<Url, Error> {
    let folder = if l.folder.is_empty() {
        "root"
    } else {
        l.folder
    };
    let scope = q
        .get("scope")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("mine");
    let mut terms = vec!["trashed = false".to_owned()];
    if folder != "root" || (scope == "mine" && l.search.is_empty()) {
        terms.push(format!("'{folder}' in parents"));
    } else if scope == "mine" {
        terms.push("'me' in owners".into());
    } else if scope == "shared" {
        terms.push("sharedWithMe".into());
    }
    if !l.search.is_empty() {
        let search = l.search.replace('\\', "\\\\").replace('\'', "\\'");
        terms.push(format!("name contains '{search}'"));
    }
    let sort = match q.get("sort").map(String::as_str) {
        Some("modified") => "modifiedTime",
        Some("size") => "quotaBytesUsed",
        _ => "name_natural",
    };
    let direction = if q.get("direction").is_some_and(|v| v == "desc") {
        " desc"
    } else {
        ""
    };
    let order = if scope == "recent" && folder == "root" {
        "recency desc".into()
    } else {
        format!("folder,{sort}{direction}")
    };
    let mut url = Url::parse(api).map_err(Error::internal)?;
    url.query_pairs_mut()
        .append_pair("q", &terms.join(" and "))
        .append_pair("orderBy", &order)
        .append_pair("pageSize", "100")
        .append_pair("supportsAllDrives", "true")
        .append_pair("includeItemsFromAllDrives", "true")
        .append_pair(
            "fields",
            "nextPageToken,files(id,name,mimeType,webViewLink,modifiedTime,viewedByMeTime,size)",
        );
    if let Some(page) = q.get("page") {
        url.query_pairs_mut().append_pair("pageToken", page);
    }
    Ok(url)
}

async fn google(http: &Client, api: &str, token: &str, l: &Listing<'_>, q: &Params) -> Reply {
    let Some(file) = l.file else {
        let response = send(http.get(drive_query(api, l, q)?).bearer_auth(token)).await?;
        if !response.status().is_success() {
            return Err(failure("无法读取 Google Drive 文件夹"));
        }
        return Ok(Json(response.json::<Value>().await?).into_response());
    };
    let base = format!("{api}/{file}");
    if let Some(name) = l.rename {
        let r = send(
            http.patch(format!("{base}?supportsAllDrives=true&fields=id,name"))
                .bearer_auth(token)
                .json(&json!({"name":name})),
        )
        .await?;
        if !r.status().is_success() {
            return Err(Error::new(r.status(), "无法重命名，请检查文件权限后重试"));
        }
        return Ok(Json(r.json::<Value>().await?).into_response());
    }
    let meta=send(http.get(format!("{base}?supportsAllDrives=true&fields=name,mimeType,size,trashed,capabilities(canDownload)")).bearer_auth(token)).await?;
    if !meta.status().is_success() {
        return Err(drive_error(meta.status()));
    }
    let info: Value = meta.json().await?;
    if info["trashed"] == true || info["capabilities"]["canDownload"] != true {
        return Err(Error::new(StatusCode::FORBIDDEN, "没有下载此文件的权限"));
    }
    let name = info["name"].as_str().ok_or_else(|| Google.unavailable())?;
    let mime = info["mimeType"]
        .as_str()
        .ok_or_else(|| Google.unavailable())?;
    let stream = q.get("download").is_some_and(|s| s == "1");
    let (mime, ext) = match mime {
        "application/vnd.google-apps.drawing" => ("image/png", ".png"),
        "application/vnd.google-apps.document" => ("text/markdown", ".md"),
        "application/vnd.google-apps.spreadsheet" => (
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ".xlsx",
        ),
        "application/vnd.google-apps.presentation" => (
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            ".pptx",
        ),
        _ if !stream && oversized(&info["size"]) => return Err(too_large(true)),
        _ if mime.starts_with("application/vnd.google-apps.") => {
            return Err(Error::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "此文件类型暂不支持引用",
            ));
        }
        _ => (mime, ""),
    };
    let req = if ext.is_empty() {
        http.get(format!("{base}?alt=media&supportsAllDrives=true"))
    } else {
        http.get(format!("{base}/export"))
            .query(&[("mimeType", mime)])
    };
    let content = download(req.bearer_auth(token)).await?;
    if !content.status().is_success() {
        return Err(drive_error(content.status()));
    }
    let name = if name.to_ascii_lowercase().ends_with(ext) {
        name.into()
    } else {
        format!("{name}{ext}")
    };
    attachment(content, &name, Some(mime), stream).await
}

fn page(files: Vec<Value>, cursor: Option<&str>) -> Response {
    let mut value = json!({"files":files});
    if let Some(c) = cursor.filter(|v| !v.is_empty()) {
        value["nextCursor"] = json!(c);
    }
    Json(value).into_response()
}

fn entries<'a>(list: impl Iterator<Item = &'a Value>, kind: &str) -> Vec<Value> {
    list.filter_map(|e| {
        let category = e[kind].as_str()?;
        if !matches!(category, "folder" | "file") {
            return None;
        }
        Some(json!({"id":e["id"].as_str()?,"name":e["name"].as_str()?,"folder":category=="folder"}))
    })
    .collect()
}

async fn dropbox(http: &Client, c: &Connector, token: &str, l: &Listing<'_>) -> Reply {
    if let Some(file) = l.file {
        let response = send(
            http.post(&c.dropbox_download)
                .bearer_auth(token)
                .header("Dropbox-API-Arg", json!({"path":file}).to_string()),
        )
        .await?;
        match response.status() {
            StatusCode::CONFLICT => {
                return Err(Error::new(
                    response.status(),
                    "无法下载此 Dropbox 文件，请检查文件是否仍然可用。",
                ));
            }
            StatusCode::TOO_MANY_REQUESTS => {
                return Err(Error::new(
                    response.status(),
                    "Dropbox 请求过于频繁，请稍后重试。",
                ));
            }
            code if !code.is_success() => return Err(failure("暂时无法读取 Dropbox 文件。")),
            _ => {}
        }
        let info: Value = serde_json::from_slice(
            response
                .headers()
                .get("dropbox-api-result")
                .map(|h| h.as_bytes())
                .unwrap_or(b"{}"),
        )?;
        let name = info["name"]
            .as_str()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| failure("Dropbox 未返回文件名称。"))?;
        if oversized(&info["size"]) {
            return Err(too_large(false));
        }
        return attachment(response, name, None, false).await;
    }
    let search = !l.search.is_empty();
    let (route, body) = match (search, l.cursor.is_empty()) {
        (true, false) => ("search/continue_v2", json!({"cursor":l.cursor})),
        (true, true) => (
            "search_v2",
            json!({"query":l.search,"options":{"filename_only":true,"max_results":100}}),
        ),
        (false, false) => ("list_folder/continue", json!({"cursor":l.cursor})),
        (false, true) => ("list_folder", json!({"path":l.folder,"limit":100})),
    };
    let result = list(
        http.post(format!("{}/{route}", c.api))
            .bearer_auth(token)
            .json(&body),
        "暂时无法读取 Dropbox 文件夹，请重试。",
    )
    .await?;
    let rows = result[if search { "matches" } else { "entries" }]
        .as_array()
        .ok_or_else(|| Dropbox.unavailable())?;
    let files = entries(
        rows.iter().map(|e| {
            if search {
                &e["metadata"]["metadata"]
            } else {
                e
            }
        }),
        ".tag",
    );
    Ok(page(
        files,
        result["cursor"]
            .as_str()
            .filter(|_| result["has_more"] == true),
    ))
}

async fn box_files(http: &Client, api: &str, token: &str, l: &Listing<'_>) -> Reply {
    if let Some(file) = l.file {
        let url = format!("{api}/files/{file}");
        let response = send(
            http.get(format!("{url}?fields=name,size"))
                .bearer_auth(token),
        )
        .await?;
        if !response.status().is_success() {
            return Err(Error::new(StatusCode::NOT_FOUND, "无法访问此 Box 文件。"));
        }
        let info: Value = response.json().await?;
        if oversized(&info["size"]) {
            return Err(too_large(false));
        }
        let name = info["name"].as_str().ok_or_else(|| Box.unavailable())?;
        let content = download(http.get(format!("{url}/content")).bearer_auth(token)).await?;
        if content.status() != StatusCode::OK {
            return Err(failure("Box 文件暂时无法下载，请重试。"));
        }
        return attachment(content, name, None, false).await;
    }
    let request = if l.search.is_empty() {
        let folder = if l.folder.is_empty() { "0" } else { l.folder };
        let mut req = http.get(format!("{api}/folders/{folder}/items?usemarker=true"));
        if !l.cursor.is_empty() {
            req = req.query(&[("marker", l.cursor)]);
        }
        req
    } else {
        http.get(format!("{api}/search")).query(&[
            ("query", l.search),
            ("offset", if l.cursor.is_empty() { "0" } else { l.cursor }),
        ])
    };
    let listing = list(
        request
            .bearer_auth(token)
            .query(&[("fields", "id,name,type"), ("limit", "100")]),
        "暂时无法读取 Box 文件，请重试。",
    )
    .await?;
    let files = entries(
        listing["entries"]
            .as_array()
            .ok_or_else(|| Box.unavailable())?
            .iter(),
        "type",
    );
    if l.search.is_empty() {
        return Ok(page(files, listing["next_marker"].as_str()));
    }
    let offset = l.cursor.parse::<u64>().unwrap_or(0) + 100;
    let cursor = (offset < 10000 && offset < listing["total_count"].as_u64().unwrap_or(0))
        .then(|| offset.to_string());
    Ok(page(files, cursor.as_deref()))
}

async fn sharepoint(http: &Client, api: &str, token: &str, l: &Listing<'_>) -> Reply {
    if let Some(file) = l.file {
        let url = format!(
            "{api}{}",
            sharepoint_path(file).ok_or_else(|| Error::bad("文件参数无效"))?
        );
        let response = send(
            http.get(format!("{url}?$select=name,size,file"))
                .bearer_auth(token),
        )
        .await?;
        if !response.status().is_success() {
            let status = if response.status() == StatusCode::NOT_FOUND {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_GATEWAY
            };
            return Err(Error::new(status, "无法读取 SharePoint 文件。"));
        }
        let info: Value = response.json().await?;
        let name = info["name"]
            .as_str()
            .filter(|_| !info["file"].is_null())
            .ok_or_else(|| Error::new(StatusCode::UNPROCESSABLE_ENTITY, "请选择文件。"))?;
        if oversized(&info["size"]) {
            return Err(too_large(false));
        }
        let content = download(http.get(format!("{url}/content")).bearer_auth(token)).await?;
        if !content.status().is_success() {
            return Err(failure("SharePoint 文件下载失败。"));
        }
        return attachment(content, name, None, false).await;
    }
    let from = l
        .cursor
        .parse::<u32>()
        .map_err(|_| Error::bad("文件参数无效"))?;
    let body = json!({"requests":[{"entityTypes":["driveItem"],"query":{"queryString":format!("({}) AND IsDocument:true",l.search)},
        "from":from,"size":50,"fields":["id","name","parentReference","folder"]}]});
    let response = list(
        http.post(format!("{api}/search/query"))
            .bearer_auth(token)
            .json(&body),
        "SharePoint 搜索暂时不可用，请重试。",
    )
    .await?;
    let result = &response["value"][0]["hitsContainers"][0];
    let hits = match result["hits"].as_array() {
        Some(rows) => rows.as_slice(),
        None if result["total"] == 0 => &[],
        None => return Err(failure("SharePoint 返回了无法读取的搜索结果。")),
    };
    let files = hits
        .iter()
        .filter_map(|hit| {
            let item = &hit["resource"];
            let name = item["name"].as_str().filter(|v| !v.is_empty())?;
            if item.get("folder").is_some() {
                return None;
            }
            let parent = &item["parentReference"];
            let ids = &parent["sharepointIds"];
            let id = if let (Some(drive), Some(id)) =
                (parent["driveId"].as_str(), item["id"].as_str())
            {
                format!("{drive}:{id}")
            } else {
                format!(
                    "list:{}:{}:{}",
                    parent["siteId"].as_str()?,
                    ids["listId"].as_str()?,
                    ids["listItemId"].as_str()?
                )
            };
            sharepoint_path(&id)?;
            Some(json!({"id":id,"name":name,"folder":false}))
        })
        .collect();
    let cursor = (result["moreResultsAvailable"] == true).then(|| (from + 50).to_string());
    Ok(page(files, cursor.as_deref()))
}
