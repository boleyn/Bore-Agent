use super::*;
use mongodb::{IndexModel, options::IndexOptions};

pub(crate) fn key(token: &str) -> String {
    digest(json!(["site", token]))
}
fn slug(s: &str) -> bool {
    s.len() <= 63
        && s.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

async fn mutation(s: &AppState, owner: &str, method: Method, q: &Params, v: &Value) -> Reply {
    let share = if method == Method::PATCH {
        param(v, "id")?
    } else {
        q.get("id").ok_or_else(invalid)?
    };
    let links = col(s, "share_links");
    let settings = col(s, SETTINGS);
    let link = links
        .find_one(doc! {"shareId":share,"ownerUserId":owner,"mode":"preview"})
        .await?
        .ok_or_else(Error::missing)?;
    let token = link.get_str("projectToken").map_err(Error::internal)?;
    let pref = doc! {"_id":format!("{owner}/{}",key(token)),"owner":owner};
    if method == Method::PATCH {
        let value = param(v, "slug")?;
        if !slug(value) {
            return Err(invalid());
        }
        let options = IndexOptions::builder()
            .unique(true)
            .partial_filter_expression(doc! {"siteSlug":{"$type":"string"}})
            .build();
        settings
            .create_index(
                IndexModel::builder()
                    .keys(doc! {"siteSlug":1})
                    .options(options)
                    .build(),
            )
            .await?;
        let result = settings
            .update_one(
                pref,
                doc! {"$set":{"siteSlug":value,"siteProjectToken":token,"siteShareId":share}},
            )
            .upsert(true)
            .await;
        if let Err(e) = result {
            use mongodb::error::{ErrorKind, WriteFailure};
            if matches!(e.kind.as_ref(),ErrorKind::Write(WriteFailure::WriteError(e)) if e.code==11000)
            {
                return Err(conflict());
            }
            return Err(e.into());
        }
    } else {
        unpublish(s, owner, token).await?;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub(crate) async fn unpublish(
    s: &AppState,
    owner: &str,
    token: &str,
) -> Result<Vec<String>, Error> {
    let links = col(s, "share_links");
    let settings = col(s, SETTINGS);
    let pref = doc! {"_id":format!("{owner}/{}",key(token)), "owner":owner};
    settings
        .update_one(
            pref,
            doc! {"$unset":{"siteSlug":"","siteProjectToken":"","siteShareId":""}},
        )
        .await?;
    let mut filter = doc! {"projectToken":token,"ownerUserId":owner,"mode":"preview"};
    let ids = links.distinct("shareId", filter.clone()).await?;
    col(s, "site_domains")
        .delete_many(doc! {"shareId":{"$in":&ids}})
        .await?;
    filter.insert("shareId", doc! {"$in":&ids});
    links.delete_many(filter).await?;
    let removed = ids
        .into_iter()
        .filter_map(|v| {
            v.as_str()
                .filter(|v| v.len() >= 4 && valid_key(v))
                .map(str::to_owned)
        })
        .collect::<Vec<_>>();
    for share in &removed {
        let _ = tokio::fs::remove_dir_all(s.root.join("data/published-sites").join(share)).await;
    }
    Ok(removed)
}

// An invitation on an older link still grants the latest publication for this
// project. Verify project ownership before joining the links or preferences.
pub(super) async fn list(s: &AppState, uid: &str) -> Result<Vec<Value>, Error> {
    let links = col(s, "share_links");
    let mut invited = links
        .find(doc! {"mode":"preview","members.userId":uid})
        .projection(doc! {"ownerUserId":1,"projectToken":1})
        .await?;
    let mut grants = HashMap::new();
    while let Some(link) = invited.try_next().await? {
        if let (Ok(token), Ok(owner)) = (link.get_str("projectToken"), link.get_str("ownerUserId"))
        {
            grants.insert(token.to_owned(), owner.to_owned());
        }
    }
    let mut projects = col(s, "projects")
        .find(doc! {"$or":[{"userId":uid},{"token":{"$in":grants.keys().collect::<Vec<_>>()}}]})
        .projection(doc! {"token":1,"name":1,"userId":1})
        .await?;
    let mut allowed = HashMap::new();
    while let Some(row) = projects.try_next().await? {
        let (Ok(token), Ok(owner)) = (row.get_str("token"), row.get_str("userId")) else {
            continue;
        };
        if owner == uid || grants.get(token).is_some_and(|v| v == owner) {
            allowed.insert(
                token.to_owned(),
                (
                    owner.to_owned(),
                    row.get_str("name").unwrap_or("站点").to_owned(),
                ),
            );
        }
    }
    let mut cursor = links
        .find(doc! {"mode":"preview","projectToken":{"$in":allowed.keys().collect::<Vec<_>>()}})
        .projection(
            doc! {"ownerUserId":1,"projectToken":1,"shareId":1,"createdAt":1,"members.userId":1},
        )
        .sort(doc! {"createdAt":-1,"_id":-1})
        .await?;
    let mut rows = vec![];
    let mut memberships: HashMap<String, HashSet<String>> = HashMap::new();
    while let Some(link) = cursor.try_next().await? {
        let (Ok(token), Ok(share)) = (link.get_str("projectToken"), link.get_str("shareId")) else {
            continue;
        };
        let Some((owner, name)) = allowed.get(token) else {
            continue;
        };
        if link.get_str("ownerUserId") != Ok(owner.as_str()) {
            continue;
        }
        if !memberships.contains_key(token) {
            let shared = owner != uid;
            let library_id = key(token);
            let mut row = json!({"id":share,"name":name,"publishedAt":instant(&link,"createdAt"),"libraryId":library_id,
                "shared":shared,"projectToken":token,"restricted":false});
            if shared {
                if let Ok(oid) = object(owner)
                    && let Some(user) = auth::users(s)
                        .find_one(doc! {"_id":oid})
                        .projection(doc! {"username":1,"displayName":1})
                        .await?
                {
                    row["ownerName"] = json!(display(&user));
                }
                if let Some(pref) = col(s, SETTINGS)
                    .find_one(doc! {"_id":format!("{owner}/{library_id}"),"owner":owner})
                    .await?
                {
                    if let Ok(slug) = pref.get_str("siteSlug") {
                        row["slug"] = json!(slug)
                    }
                    if let Ok(name) = pref.get_str("name") {
                        row["name"] = json!(name)
                    }
                    row["restricted"] = json!(pref.get_bool("restricted").unwrap_or(false));
                }
            }
            rows.push(row);
        }
        let members = memberships.entry(token.to_owned()).or_default();
        for entry in link
            .get_array("members")
            .into_iter()
            .flatten()
            .filter_map(Bson::as_document)
        {
            if let Ok(user) = entry.get_str("userId") {
                members.insert(user.into());
            }
        }
    }
    for row in &mut rows {
        row["memberCount"] = json!(memberships[string(row, "projectToken")].len());
    }
    Ok(rows)
}

pub(super) async fn handle(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Query<Params>,
    method: Method,
    bytes: Bytes,
) -> Reply {
    let uid = id(&auth::user(&s, &h).await?)?;
    if method == Method::PATCH || method == Method::DELETE {
        return mutation(&s, &uid, method, &q, &parse(&bytes)?).await;
    }
    let rows = list(&s, &uid).await?;
    let owned = rows
        .iter()
        .filter(|item| item["shared"] != true)
        .map(|item| string(item, "projectToken"))
        .collect::<Vec<_>>();
    let today = chrono::Utc::now().date_naive();
    let mut counts=col(&s,"site_daily_visits").aggregate([
        doc!{"$match":{"projectToken":{"$in":owned},"viewer":{"$type":"string"},"day":{"$gte":(today-chrono::Duration::days(29)).to_string(),"$lte":today.to_string()}}},
        doc!{"$group":{"_id":{"project":"$projectToken","viewer":"$viewer"}}},
        doc!{"$group":{"_id":"$_id.project","count":{"$sum":1}}}
    ]).await?;
    let mut visits = HashMap::new();
    while let Some(d) = counts.try_next().await? {
        if let Ok(token) = d.get_str("_id") {
            visits.insert(token.to_owned(), json!(d.get("count")));
        }
    }
    let mut visible = vec![];
    let prefs = content::preferences(&s, &uid).await?;
    for mut row in rows {
        let pref = &prefs.get(string(&row, "libraryId")).unwrap_or(&Value::Null);
        if pref["deleted"] == true || pref["purged"] == true {
            continue;
        }
        if pref["name"].is_string() {
            row["name"] = pref["name"].clone();
        }
        if row["shared"] == true {
            if let Some(obj) = row.as_object_mut() {
                obj.remove("projectToken");
            }
        } else {
            let token = string(&row, "projectToken").to_owned();
            row["editUrl"] = json!(format!("/project/{token}"));
            row["visitors"] = visits.remove(&token).unwrap_or(json!(0));
            row["restricted"] = json!(pref["restricted"] == true);
            if let Some(slug) = pref.get("siteSlug") {
                row["slug"] = slug.clone();
            }
        }
        visible.push(row);
    }
    Ok(Json(visible).into_response())
}
