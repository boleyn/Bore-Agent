use super::*;
use sha2::{Digest, Sha256};

fn settings_id(owner: &str, project: &str) -> String {
    let digest = Sha256::digest(json!(["site", project]).to_string().as_bytes());
    format!("{owner}/{digest:x}")
}

async fn require_project(site: &Site) -> Result<(), Error> {
    site.collection("projects")
        .find_one(doc! {"token":&site.project,"userId":&site.owner})
        .projection(doc! {"_id":1})
        .await?
        .ok_or_else(missing)?;
    Ok(())
}

pub(super) async fn list(site: Site) -> Result<Json<Value>, Error> {
    require_project(&site).await?;
    details(&site).await
}

pub(super) async fn update(site: Site, Json(body): Json<Value>) -> Result<Json<Value>, Error> {
    require_project(&site).await?;
    if let Some(restricted) = body["restricted"].as_bool() {
        site.collection("library_file_settings")
            .update_one(
                doc! {"_id": settings_id(&site.owner, &site.project)},
                doc! {"$set":{"owner":&site.owner, "restricted":restricted}},
            )
            .upsert(true)
            .await?;
    } else {
        let name = body["username"]
            .as_str()
            .filter(|name| !name.trim().is_empty() && name.encode_utf16().count() <= 100)
            .ok_or_else(|| Error::bad("请输入账号名称"))?;
        let links = site.collection("share_links");
        let mut publications = site.publications();
        if body["remove"] == true {
            let filter = match body.get("userId") {
                None => doc! {"username":name},
                Some(Value::String(uid)) if !uid.trim().is_empty() => doc! {"userId":uid},
                _ => return Err(Error::bad("请选择有效成员")),
            };
            // Membership on any older publication also grants access.
            links
                .update_many(publications, doc! {"$pull":{"members":filter}})
                .await?;
        } else {
            let invalid = || Error::bad("请选择其他有效账号");
            let member = site
                .collection("users")
                .find_one(doc! {"username":name.trim()})
                .projection(doc! {"username":1})
                .await?
                .ok_or_else(invalid)?;
            let uid = id(&member)?;
            if uid == site.owner {
                return Err(invalid());
            }
            publications.insert("shareId", &site.link);
            let entry = doc! {"userId":uid, "username":member.get_str("username").map_err(Error::internal)?};
            links
                .update_one(publications, doc! {"$addToSet":{"members":entry}})
                .await?;
        }
    }
    details(&site).await
}

async fn details(site: &Site) -> Result<Json<Value>, Error> {
    let members = site
        .collection("share_links")
        .aggregate(vec![
            doc! {"$match":site.publications()},
            doc! {"$unwind":"$members"},
            doc! {"$group":{"_id":"$members.userId","username":{"$first":"$members.username"}}},
            doc! {"$sort":{"username":1}},
            doc! {"$project":{"_id":0,"userId":"$_id","username":1}},
        ])
        .await?
        .try_collect::<Vec<_>>()
        .await?;
    let settings = site
        .collection("library_file_settings")
        .find_one(doc! {"_id":settings_id(&site.owner, &site.project)})
        .projection(doc! {"restricted":1,"siteSlug":1})
        .await?
        .unwrap_or_default();
    let mut result = json!({"id":site.link, "owner":site.username, "members":members,
        "restricted":settings.get_bool("restricted")==Ok(true)});
    if let Ok(slug) = settings.get_str("siteSlug") {
        result["slug"] = json!(slug);
    }
    Ok(Json(result))
}
