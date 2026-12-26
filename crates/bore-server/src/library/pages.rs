use super::*;

pub(super) async fn folder(s: &AppState, owner: &str, key: &str, page: bool) -> Result<(), Error> {
    let mut kinds = vec![Bson::from("文件夹"), Bson::from("资料空间")];
    if page {
        kinds.extend([Bson::from("页面"), Bson::Null]);
    }
    let filter = doc! {"owner":owner,"_id":object(key)?,"kind":{"$in":kinds},"deleted":{"$ne":true},"purging":{"$ne":true}};
    col(s, PAGES)
        .find_one(filter)
        .projection(doc! {"_id":1})
        .await?
        .ok_or_else(invalid)?;
    Ok(())
}

pub(super) fn excerpt(body: &str) -> String {
    body.chars().take(360).collect()
}

pub(super) async fn create(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(mut v): Json<Value>,
) -> Reply {
    let user = auth::user(&s, &h).await?;
    let uid = id(&user)?;
    let pages = col(&s, PAGES);
    if v.get("duplicateId").is_some() {
        let other = object(param(&v, "duplicateId")?)?;
        let copy=pages.find_one(doc!{"owner":&uid,"_id":other,"kind":{"$in":["页面",null]},"deleted":{"$ne":true},"purging":{"$ne":true}}).await?.ok_or_else(Error::missing)?;
        let label = copy
            .get_str("name")
            .map_err(Error::internal)?
            .chars()
            .take(252)
            .collect::<String>();
        v = json!({"name":format!("{label} 副本"),"body":copy.get("body"),"folderId":copy.get("folderId")});
    }
    let title = name(param(&v, "name")?, 255)?;
    let body = v["body"]
        .as_str()
        .filter(|s| bounded(s, 500000))
        .ok_or_else(invalid)?;
    let kind = v
        .get("kind")
        .map_or(Some("页面"), Value::as_str)
        .ok_or_else(invalid)?;
    if !matches!(kind, "页面" | "文件夹" | "资料空间") {
        return Err(invalid());
    }
    let oid = ObjectId::new();
    let key = oid.to_hex();
    let stamp = now();
    let mut row = doc! {"_id":oid,"owner":&uid,"kind":kind,"time":&stamp,"name":title,"body":body};
    let mut result = json!({"id":key,"name":title,"kind":kind,"path":key,"token":"","project":"","chatId":"","conversation":"","time":stamp});
    if kind == "页面" {
        result["pageExcerpt"] = json!(excerpt(body))
    }
    if !v["folderId"].is_null() {
        let parent = param(&v, "folderId")?;
        folder(&s, &uid, parent, kind == "页面").await?;
        row.insert("folderId", parent);
        result["folderId"] = json!(parent);
    }
    if let Some(appearance) = v.get("appearance") {
        let icon = appearance["icon"]
            .as_str()
            .filter(|v| bounded(v, 20))
            .ok_or_else(invalid)?;
        let color = appearance["color"]
            .as_str()
            .filter(|v| bounded(v, 10))
            .ok_or_else(invalid)?;
        row.insert("appearance", doc! {"icon":icon,"color":color});
        result["appearance"] = json!({"icon":icon,"color":color});
    }
    if let Some(chat) = v.get("sourceChat") {
        let token = name(param(chat, "token")?, 256)?;
        let chat_id = name(param(chat, "chatId")?, 256)?;
        crate::projects::access(&s, &uid, token).await?;
        row.insert("sourceChat", doc! {"token":token,"chatId":chat_id});
    }
    if let Some(invitees) = v.get("invitees") {
        let accounts = invitees
            .as_array()
            .filter(|a| a.len() <= 50 && kind == "资料空间")
            .ok_or_else(invalid)?;
        let mut members = vec![];
        let mut seen = HashSet::new();
        for candidate in accounts {
            let account = name(candidate.as_str().ok_or_else(invalid)?, 100)?;
            let d = spaces::lookup(&s, account)
                .await?
                .ok_or_else(|| Error::bad(format!("请检查受邀账号 {account}")))?;
            let member = id(&d)?;
            if member == uid {
                return Err(invalid());
            }
            if seen.insert(member.clone()) {
                members.push(doc!{"userId":member,"username":d.get_str("username").map_err(Error::internal)?})
            }
        }
        if !members.is_empty() {
            row.insert("members", members);
            row.insert("sharedBy", display(&user));
        }
    }
    pages.insert_one(row).await?;
    Ok((StatusCode::CREATED, Json(result)).into_response())
}

pub(super) async fn patch_fields(
    s: &AppState,
    owner: &str,
    v: &Value,
    stamp: &str,
) -> Result<Document, Error> {
    let mut changes = doc! {};
    if let Some(key) = v.get("folderId") {
        if !key.is_null() {
            folder(s, owner, key.as_str().ok_or_else(invalid)?, false).await?;
        }
        changes.insert("folderId", bson::to_bson(key)?);
    }
    if let Some(title) = v.get("name") {
        changes.insert("name", name(title.as_str().ok_or_else(invalid)?, 255)?);
    }
    for k in ["pinned", "favorite", "deleted"] {
        if let Some(flag) = v.get(k) {
            changes.insert(k, flag.as_bool().ok_or_else(invalid)?);
        }
    }
    if let Some(body) = v.get("body") {
        changes.insert(
            "body",
            body.as_str()
                .filter(|s| bounded(s, 500000))
                .ok_or_else(invalid)?,
        );
    }
    let mut update = doc! {};
    if let Some(deleted) = v["deleted"].as_bool() {
        if deleted {
            changes.insert("deletedAt", stamp);
        } else {
            changes.insert("deletedAt", Bson::Null);
            update.insert("$unset", doc! {"trashRoot":""});
        }
    }
    update.insert("$set", changes);
    Ok(update)
}

fn view(d: &Document) -> Value {
    let mut result = json!({"_id":d.get_object_id("_id").ok().map(|o|o.to_hex())});
    copy_fields(&mut result, &json!(d), &["name", "body", "revision"]);
    result
}

pub(super) fn match_revision(filter: &mut Document, expected: &Value) -> Result<i64, Error> {
    let n = expected.as_i64().filter(|&n| n >= 0).ok_or_else(invalid)?;
    if n == 0 {
        filter.insert(
            "$or",
            vec![doc! {"revision":0}, doc! {"revision":{"$exists":false}}],
        );
    } else {
        filter.insert("revision", n);
    }
    Ok(n)
}

pub(super) async fn handle(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Query<Params>,
    method: Method,
    bytes: Bytes,
) -> Reply {
    let user = auth::user(&s, &h).await?;
    let uid = id(&user)?;
    let pages = col(&s, PAGES);
    let key = q.get("id").ok_or_else(invalid)?;
    let oid = object(key)?;
    let v = parse(&bytes)?;
    let mut filter = doc! {"owner":&uid,"_id":oid,"purging":{"$ne":true}};
    if let Some(share) = q.get("share") {
        let record = col(&s, "artifact_shares")
            .find_one(doc! {
                "_id":share,"livePage":true,"libraryItemId":key,
                "$or":[{"ownerId":&uid},{"members":{"$elemMatch":{"userId":&uid,"canEdit":true}}}]
            })
            .await?
            .ok_or_else(Error::missing)?;
        filter.insert("owner", record.get_str("ownerId").map_err(Error::internal)?);
        filter.insert("deleted", doc! {"$ne":true});
        if method == Method::PATCH {
            strict(&v, &["expectedRevision", "name", "body"])?;
            if ["expectedRevision", "name", "body"]
                .iter()
                .any(|k| v.get(*k).is_none())
            {
                return Err(invalid());
            }
        }
    }
    let current = || {
        pages
            .find_one(filter.clone())
            .projection(doc! {"name":1,"body":1,"revision":1})
    };
    if method == Method::GET || method == Method::HEAD {
        let d = current().await?.ok_or_else(Error::missing)?;
        return Ok(Json(view(&d)).into_response());
    }
    strict(
        &v,
        &[
            "name",
            "body",
            "folderId",
            "favorite",
            "pinned",
            "deleted",
            "expectedRevision",
        ],
    )?;
    let stamp = now();
    let mut update = patch_fields(&s, &uid, &v, &stamp).await?;
    if !v["folderId"].is_null() {
        let mut movable = filter.clone();
        movable.insert("kind", doc! {"$nin":FOLDERS.to_vec()});
        pages.find_one(movable).await?.ok_or_else(invalid)?;
    }
    if let Some(deleted) = v["deleted"].as_bool()
        && v.as_object().is_some_and(|o| o.len() == 1)
    {
        let mut root = filter.clone();
        root.insert("kind", doc! {"$in":["页面","资料空间","文件夹",null]});
        if pages
            .find_one(root)
            .projection(doc! {"_id":1})
            .await?
            .is_some()
        {
            subtree(&s, &uid, key, deleted, &stamp).await?;
            return Ok(Json(json!({"time":stamp})).into_response());
        }
    }
    let mut versioned = filter.clone();
    if let Some(expected) = v.get("expectedRevision") {
        match_revision(&mut versioned, expected)?;
    }
    update
        .get_document_mut("$set")
        .map_err(Error::internal)?
        .insert("time", &stamp);
    if v.get("name").is_some() || v.get("body").is_some() {
        update.insert("$inc", doc! {"revision":1});
    }
    if let Some(d) = pages
        .find_one_and_update(versioned, update)
        .return_document(ReturnDocument::After)
        .projection(doc! {"revision":1})
        .await?
    {
        return Ok(Json(
            json!({"time":stamp,"revision":d.get("revision").cloned().unwrap_or(Bson::Int32(0))}),
        )
        .into_response());
    }
    if v.get("expectedRevision").is_some()
        && let Some(latest) = current().await?
    {
        return Ok((StatusCode::CONFLICT, Json(view(&latest))).into_response());
    }
    Err(Error::missing())
}

async fn subtree(
    s: &AppState,
    uid: &str,
    key: &str,
    deleted: bool,
    stamp: &str,
) -> Result<(), Error> {
    let pages = col(s, PAGES);
    let settings = col(s, SETTINGS);
    if deleted {
        let mut parents = vec![key.to_owned()];
        let mut seen = HashSet::from([key.to_owned()]);
        while !parents.is_empty() {
            let mut children=pages.find(doc!{"owner":uid,"folderId":{"$in":parents},"deleted":{"$ne":true},"purging":{"$ne":true}})
                .projection(doc!{"_id":1}).await?;
            parents = vec![];
            while let Some(row) = children.try_next().await? {
                let child = id(&row)?;
                if seen.insert(child.clone()) {
                    parents.push(child)
                }
            }
        }
        let ids = seen
            .iter()
            .map(|k| object(k))
            .collect::<Result<Vec<_>, _>>()?;
        settings.update_many(doc!{"owner":uid,"folderId":{"$in":seen.into_iter().collect::<Vec<_>>()},"deleted":{"$ne":true},"purged":{"$ne":true}},
            doc!{"$set":{"deleted":true,"deletedAt":stamp,"trashRoot":key}}).await?;
        pages
            .update_many(
                doc! {"owner":uid,"_id":{"$in":ids},"deleted":{"$ne":true},"purging":{"$ne":true}},
                doc! {"$set":{"deleted":true,"deletedAt":stamp,"trashRoot":key,"time":stamp}},
            )
            .await?;
    } else {
        settings
            .update_many(
                doc! {"owner":uid,"deleted":true,"purged":{"$ne":true},"trashRoot":key},
                doc! {"$set":{"deleted":false,"deletedAt":null},"$unset":{"trashRoot":""}},
            )
            .await?;
        pages.update_many(doc!{"owner":uid,"deleted":true,"purging":{"$ne":true},"$or":[{"_id":object(key)?},{"trashRoot":key}]},
            doc!{"$set":{"deleted":false,"deletedAt":null,"time":stamp},"$unset":{"trashRoot":""}}).await?;
    }
    Ok(())
}

pub(super) async fn purge(s: &AppState, owner: &str, key: &str) -> Reply {
    purge_before(s, owner, key, None).await
}
pub(super) async fn purge_before(
    s: &AppState,
    owner: &str,
    key: &str,
    cutoff: Option<&str>,
) -> Reply {
    let settings = col(s, SETTINGS);
    let pref = doc! {"owner":owner,"_id":format!("{owner}/{key}")};
    if hex_id(key, 64) {
        let mut target = pref;
        target.insert("deleted", true);
        if settings
            .update_one(target, doc! {"$set":{"purged":true}})
            .await?
            .matched_count
            == 0
        {
            return Err(Error::missing());
        }
    } else {
        let pages = col(s, PAGES);
        let mut filter = doc! {"owner":owner,"_id":object(key)?,"deleted":true};
        if let Some(at) = cutoff {
            filter.insert("deletedAt", doc! {"$lte":at});
        }
        if pages
            .find_one(doc! {"owner":owner,"folderId":key})
            .await?
            .is_some()
            || settings
                .find_one(doc! {"owner":owner,"folderId":key,"purged":{"$ne":true}})
                .await?
                .is_some()
        {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "请先恢复此条目并移出其中的资料，或先永久删除已在回收站中的子项。",
            ));
        }
        let removed = pages
            .find_one_and_update(filter.clone(), doc! {"$set":{"purging":true}})
            .await?
            .ok_or_else(Error::missing)?;
        if let Ok(path) = removed.get_str("storageKey") {
            files::remove(owner, key, path).await?;
        }
        filter.insert("purging", true);
        if pages.delete_one(filter).await?.deleted_count == 0 {
            return Err(conflict());
        }
        settings.delete_one(pref).await?;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}
