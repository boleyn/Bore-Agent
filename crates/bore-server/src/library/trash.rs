use super::*;

/// Recheck the retention window at deletion, after reading the cursor. A user
/// may have restored then re-deleted an item while the sweep was running.
pub(crate) async fn expire(s: &AppState) -> Result<(), Error> {
    let time = chrono::Utc::now();
    let iso =
        |v: chrono::DateTime<chrono::Utc>| v.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let cutoff = iso(time - chrono::Days::new(30));
    for table in [PAGES, SETTINGS] {
        col(s, table)
            .update_many(
                doc! {"deleted":true,"deletedAt":null,"purged":{"$ne":true}},
                doc! {"$set":{"deletedAt":iso(time)}},
            )
            .await?;
    }
    let expired = doc! {"deleted":true,"deletedAt":{"$lte":&cutoff},"purged":{"$ne":true}};
    col(s, SETTINGS)
        .update_many(expired.clone(), doc! {"$set":{"purged":true}})
        .await?;
    let mut rows = col(s, PAGES)
        .find(expired)
        .projection(doc! {"owner":1})
        .await?;
    let mut pending = Vec::new();
    while let Some(row) = rows.try_next().await? {
        if let (Ok(owner), Ok(id)) = (row.get_str("owner"), row.get_object_id("_id")) {
            pending.push((owner.to_owned(), id.to_hex()));
        }
    }
    // A folder can only be removed after its children. Stop if no progress
    // was made (a child may have a more recent deletion date).
    while !pending.is_empty() {
        let count = pending.len();
        let mut blocked = Vec::new();
        for (owner, key) in pending {
            match pages::purge_before(s, &owner, &key, Some(&cutoff)).await {
                Err(e) if e.0 == StatusCode::CONFLICT => blocked.push((owner, key)),
                Err(e) if e.0 != StatusCode::NOT_FOUND => {
                    eprintln!("library: expired item cleanup failed")
                }
                _ => {}
            }
        }
        if blocked.len() == count {
            break;
        }
        pending = blocked;
    }
    Ok(())
}

/// Called from the isolated library Mongo fixture. The root is inserted first
/// so deletion must make progress through multiple levels before removing it.
#[cfg(test)]
pub(super) async fn check_expiry(s: &AppState, owner: &str) {
    let pages = col(s, PAGES);
    let prefs = col(s, SETTINGS);
    let root = ObjectId::new();
    let child = ObjectId::new();
    let leaf = ObjectId::new();
    let blocked = ObjectId::new();
    let recent = ObjectId::new();
    let legacy = ObjectId::new();
    let old = "2020-01-01T00:00:00.000Z";
    let new = now();
    pages.insert_many([
        doc!{"_id":root,"owner":owner,"kind":"资料空间","deleted":true,"deletedAt":old},
        doc!{"_id":child,"owner":owner,"kind":"文件夹","folderId":root.to_hex(),"deleted":true,"deletedAt":old},
        doc!{"_id":leaf,"owner":owner,"kind":"页面","folderId":child.to_hex(),"deleted":true,"deletedAt":old},
        doc!{"_id":blocked,"owner":owner,"kind":"资料空间","deleted":true,"deletedAt":old},
        doc!{"_id":recent,"owner":owner,"kind":"页面","folderId":blocked.to_hex(),"deleted":true,"deletedAt":&new},
        doc!{"_id":legacy,"owner":owner,"kind":"页面","deleted":true},
    ]).await.unwrap();
    let expired_pref = format!("{owner}/{}", digest(json!("expired")));
    let recent_pref = format!("{owner}/{}", digest(json!("recent")));
    prefs.insert_many([
        doc!{"_id":&expired_pref,"owner":owner,"folderId":child.to_hex(),"deleted":true,"deletedAt":old},
        doc!{"_id":&recent_pref,"owner":owner,"folderId":blocked.to_hex(),"deleted":true,"deletedAt":new},
    ]).await.unwrap();
    expire(s).await.unwrap();
    assert_eq!(
        pages
            .count_documents(doc! {"_id":{"$in":[root,child,leaf]}})
            .await
            .unwrap(),
        0
    );
    assert_eq!(pages.count_documents(doc!{"_id":{"$in":[blocked,recent,legacy]},"purging":{"$ne":true},"deletedAt":{"$type":"string"}}).await.unwrap(),3);
    assert_eq!(
        prefs
            .count_documents(doc! {"_id":expired_pref,"purged":true})
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        prefs
            .count_documents(doc! {"_id":&recent_pref,"purged":{"$ne":true}})
            .await
            .unwrap(),
        1
    );
    // Expiring the last page is insufficient if a retained file still belongs
    // to the folder. Only the final sweep may remove that folder.
    pages
        .update_one(doc! {"_id":recent}, doc! {"$set":{"deletedAt":old}})
        .await
        .unwrap();
    expire(s).await.unwrap();
    assert_eq!(
        pages.count_documents(doc! {"_id":blocked}).await.unwrap(),
        1
    );
    prefs
        .update_one(doc! {"_id":recent_pref}, doc! {"$set":{"deletedAt":old}})
        .await
        .unwrap();
    expire(s).await.unwrap();
    assert_eq!(
        pages
            .count_documents(doc! {"_id":{"$in":[blocked,recent]}})
            .await
            .unwrap(),
        0
    );
}
