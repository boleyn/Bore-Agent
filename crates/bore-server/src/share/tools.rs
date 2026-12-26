//! Authenticated calls from the agent. No project, user or share ID is taken
//! from the tool arguments supplied by the model.
use super::*;
use library::sites;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn path(share: &str, prefs: &Document) -> String {
    if let Ok(slug) = prefs.get_str("siteSlug")
        && !slug.is_empty()
    {
        return format!("/s/{}", utf8_percent_encode(slug, SEGMENT));
    }
    format!("/share/preview/{share}")
}

fn report(meta: &Value) -> Value {
    let errors = meta["errors"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    json!({"status":meta["status"].as_str().unwrap_or("not_built"),"mode":meta["mode"],
        "entryFile":meta["entryFile"],"assetCount":meta["assetCount"].as_u64().unwrap_or(0),
        "builtAt":meta["builtAt"],"errors":&errors[errors.len().saturating_sub(5)..]})
}

pub(crate) async fn tool(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let owner = id(&crate::internal_user(&s, &h).await?)?;
    let uid = owner.as_str();
    let token = param(&body, "projectToken")?;
    let name = param(&body, "name")?;
    let input = &body["input"];
    if !library::valid_key(token) {
        return Err(missing());
    }
    let project = collection(&s, "projects")
        .find_one(doc! {"token":token,"userId":uid})
        .await?
        .ok_or_else(missing)?;
    if name == "unpublish_site" {
        let removed = sites::unpublish(&s, uid, token).await?;
        return Ok(Json(
            json!({"ok":true,"unpublished":!removed.is_empty(),"removedShareIds":removed,
            "note":if removed.is_empty(){"当前项目尚未发布站点。"}else{"原有预览链接已失效，托管的静态产物已清理，项目源码已保留。"}}),
        ));
    }
    let publication = collection(&s, "share_links")
        .find_one(doc! {"ownerUserId":uid,"projectToken":token,"mode":"preview"})
        .sort(doc! {"createdAt":-1,"_id":-1})
        .projection(doc! {"shareId":1,"createdAt":1})
        .await?
        .unwrap_or_default();
    let existing = publication.get_str("shareId").ok();
    let prefs = publish::settings(&s, uid, token).await?;
    let access = if prefs.get_bool("restricted") == Ok(true) {
        "restricted"
    } else {
        "public"
    };
    match name {
        "get_site_status" => {
            let meta = if let Some(link) = existing {
                build::ensure(&s, link, &project, None).await?
            } else {
                Value::Null
            };
            Ok(Json(
                json!({"ok":true,"runtime":"static","projectName":publish::title(&project,&prefs),
                "template":project.get("template"),"published":existing.is_some(),
                "shareId":existing,"path":existing.map(|link|path(link,&prefs)),
                "staticEntryUrl":existing.map(|link|format!("/api/sites/{link}/index.html")),
                "access":access,"publishedAt":publication.get("createdAt"),"projectUpdatedAt":project.get("updatedAt"),
                "build":report(&meta),"note":if existing.is_some(){"Saved edits rebuild on visit or publish."}else{"Call publish_site to build and publish this project."}}),
            ))
        }
        "publish_site" => {
            let files = public_files(&s, &project).await?;
            if !files
                .as_object()
                .is_some_and(|f| f.keys().any(|key| key != "/package.json"))
            {
                return Err(Error::bad(
                    "当前项目还没有可发布的页面代码文件，请先创建前端文件后再发布。",
                ));
            }
            let link = match existing {
                Some(link) => link.to_owned(),
                None => publish::insert(&s, uid, token, "preview").await?,
            };
            let meta = build::ensure(&s, &link, &project, Some(&files)).await?;
            let build = report(&meta);
            let ok = meta["status"] == "success";
            if !ok && input["force"] != true {
                return Ok(Json(
                    json!({"ok":false,"runtime":"static","shareId":link,"path":path(&link,&prefs),
                    "error":"站点静态构建失败，请先修复以下构建错误后重新发布。","buildErrors":build["errors"]}),
                ));
            }
            Ok(Json(
                json!({"ok":ok,"runtime":"static","alreadyPublished":existing.is_some(),"shareId":link,
            "path":path(&link,&prefs),"staticEntryUrl":format!("/api/sites/{link}/index.html"),"access":access,"build":build,
            "note":if existing.is_some(){"已重新构建静态产物并更新至现有站点链接。"}else{"已完成静态构建并发布站点，访问链接即可打开静态托管页面。"}}),
            ))
        }
        "ConnectSitePlugin" if input["id"] == "google-drive" => {
            if existing.is_none() {
                return Err(Error::bad("请先发布当前项目的站点。"));
            }
            if collection(&s, "library_drive_connections")
                .find_one(doc! {"_id":uid})
                .projection(doc! {"_id":1})
                .await?
                .is_none()
            {
                return Err(Error::bad("请先在资料空间中连接 Google Drive。"));
            }
            collection(&s,"site_plugins").update_one(doc!{"_id":json!([uid,token,"google-drive"]).to_string()},
                doc!{"$set":{"owner":uid,"projectToken":token,"id":"google-drive","name":"Google Drive"}})
                .upsert(true).await?;
            Ok(Json(
                json!({"ok":true,"note":"已在本站点的插件设置中登记 Google Drive。访客仍需单独授权。"}),
            ))
        }
        _ => Err(Error::bad("不支持此连接请求。")),
    }
}
