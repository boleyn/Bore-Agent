use super::*;

pub(super) async fn lookup(s: &AppState, account: &str) -> Result<Option<Document>, Error> {
    let users = auth::users(s);
    let projection = doc! {"username":1,"displayName":1};
    if account.starts_with("账号:") || !account.contains('@') {
        let username = account.strip_prefix("账号:").unwrap_or(account);
        return Ok(users
            .find_one(doc! {"username":username})
            .projection(projection)
            .await?);
    }
    let mut found = users
        .find(doc! {"provider":"feishu","feishuEmail":account.to_lowercase()})
        .projection(projection)
        .limit(2)
        .await?
        .try_collect::<Vec<_>>()
        .await?;
    Ok(if found.len() == 1 { found.pop() } else { None })
}
pub(super) async fn recipient(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Query<Params>,
) -> Reply {
    let uid = id(&auth::user(&s, &h).await?)?;
    let value = name(q.get("account").ok_or_else(invalid)?, 103)?;
    let entry = match lookup(&s, value).await? {
        Some(user) if id(&user)? != uid => json!({"name":display(&user)}),
        _ => Value::Null,
    };
    Ok(Json(json!({"recipient":entry})).into_response())
}
pub(super) fn shared_key(key: &str) -> String {
    digest(json!(["shared-space", key]))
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
    let key = q.get("id").ok_or_else(Error::missing)?;
    let mut query = doc! {"kind":"资料空间","_id":object(key).map_err(|_|Error::missing())?,"deleted":{"$ne":true},"purging":{"$ne":true}};
    let mut view = query.clone();
    view.insert(
        "$or",
        vec![doc! {"owner":&uid}, doc! {"members.userId":&uid}],
    );
    let pages = col(&s, PAGES);
    let space = pages.find_one(view).await?.ok_or_else(Error::missing)?;
    let owner_id = space.get_str("owner").map_err(Error::internal)?;
    let owner = uid == owner_id;
    let label = space.get_str("name").unwrap_or_default();
    let members = space.get_array("members").map(Vec::as_slice).unwrap_or(&[]);
    if method == Method::PATCH {
        if !owner {
            return Err(Error::forbidden());
        }
        let body = parse(&bytes)?;
        let account = name(param(&body, "username")?, 100)?;
        query.insert("owner", &uid);
        if body["remove"] == true {
            let (field, value) = body["userId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map_or(("username", account), |k| ("userId", k));
            pages
                .update_one(query.clone(), doc! {"$pull":{"members":{(field):value}}})
                .await?;
        } else {
            let member = lookup(&s, account).await?.ok_or_else(invalid)?;
            let target = id(&member)?;
            if target == uid {
                return Err(Error::bad("请选择有效的成员账号"));
            }
            let mut filter = query.clone();
            filter.insert("members.userId", doc! {"$ne":&target});
            let record = doc! {"userId":target,"username":member.get_str("username").map_err(Error::internal)?,"invitedAt":now()};
            pages
                .update_one(
                    filter,
                    doc! {"$push":{"members":record},"$set":{"sharedBy":display(&user)}},
                )
                .await?;
        }
        let latest = pages
            .find_one(query)
            .projection(doc! {"members":1})
            .await?
            .ok_or_else(Error::missing)?;
        return Ok(Json(
            json!({"members":latest.get_array("members").map(Vec::as_slice).unwrap_or(&[])}),
        )
        .into_response());
    }
    if q.get("contents").is_none_or(|s| s != "1") {
        if !owner {
            return Err(Error::forbidden());
        }
        return Ok(Json(json!({"id":key,"filename":label,"owner":user.get_str("username").unwrap_or_default(),"members":members})).into_response());
    }
    let mut active = doc! {"owner":owner_id,"deleted":{"$ne":true},"purging":{"$ne":true},"kind":{"$in":["文件夹","页面",null]}};
    if let Some(page) = q.get("page") {
        let mut get = active.clone();
        get.insert("kind", doc! {"$in":["页面",null]});
        get.insert("_id", object(page).map_err(|_| Error::missing())?);
        let doc = pages.find_one(get).await?.ok_or_else(Error::missing)?;
        let mut seen = HashSet::from([page.clone()]);
        let mut parent = doc
            .get_str("folderId")
            .map_err(|_| Error::missing())?
            .to_owned();
        // Resolve the live ancestry on every read, including after a move or trash.
        while parent != *key {
            if !seen.insert(parent.clone()) {
                return Err(Error::missing());
            }
            active.insert("_id", object(&parent).map_err(|_| Error::missing())?);
            let row = pages
                .find_one(active.clone())
                .projection(doc! {"folderId":1})
                .await?
                .ok_or_else(Error::missing)?;
            parent = row
                .get_str("folderId")
                .map_err(|_| Error::missing())?
                .into();
        }
        let body = doc
            .get_str("body")
            .map_err(|_| Error::new(StatusCode::UNPROCESSABLE_ENTITY, "共享页面正文无法读取"))?;
        let title = doc.get_str("name").unwrap_or_default();
        if q.get("download").is_some_and(|v| v == "1") {
            return files::attachment(
                &files::markdown(title),
                format!("# {title}\n\n{body}").into(),
            );
        }
        let viewer = if owner { key.clone() } else { shared_key(key) };
        return Ok(
            Json(json!({"owner":owner,"name":title,"body":body,"viewerSpaceId":viewer}))
                .into_response(),
        );
    }
    if owner {
        return Ok(Json(json!({"owner":true,"name":label})).into_response());
    }
    let mut paths = HashMap::from([(key.clone(), String::new())]);
    let mut parents = vec![key.clone()];
    let mut included = Vec::new();
    while !parents.is_empty() {
        active.insert("folderId", doc! {"$in":parents});
        let mut cursor = pages
            .find(active.clone())
            .projection(doc! {"name":1,"folderId":1,"kind":1,"time":1})
            .await?;
        parents = vec![];
        while let Some(row) = cursor.try_next().await? {
            let child = id(&row)?;
            if paths.contains_key(&child) {
                continue;
            }
            let title = row.get_str("name").unwrap_or_default();
            let parent = paths
                .get(row.get_str("folderId").unwrap_or_default())
                .map(String::as_str)
                .unwrap_or_default();
            let path = if parent.is_empty() {
                title.into()
            } else {
                format!("{parent} / {title}")
            };
            if row.get_str("kind") != Ok("文件夹") {
                included
                    .push(json!({"id":child,"name":title,"path":path,"time":instant(&row,"time")}));
            }
            parents.push(child.clone());
            paths.insert(child, path);
        }
    }
    let entry = |item: &Value| format!("{uid}/space-{key}-{}", string(item, "id"));
    let mut cursor = col(&s, SETTINGS)
        .find(doc! {"owner":&uid,"_id":{"$in":included.iter().map(entry).collect::<Vec<_>>()}})
        .projection(doc! {"openedAt":1})
        .await?;
    let mut activity = HashMap::new();
    while let Some(doc) = cursor.try_next().await? {
        if let (Ok(key), Ok(time)) = (doc.get_str("_id"), doc.get_str("openedAt")) {
            activity.insert(key.to_owned(), time.to_owned());
        }
    }
    for item in &mut included {
        if let Some(time) = activity.get(&entry(item)) {
            item["openedAt"] = json!(time);
        }
    }
    Ok(
        Json(json!({"name":label,"viewerSpaceId":shared_key(key),"pages":included}))
            .into_response(),
    )
}
