//! Stable per-account cloud folders. A deleted project's files can outlive
//! its database row, so the directory reservation outlives that row too.
use futures_util::TryStreamExt;
use mongodb::{
    Database,
    bson::{Document, doc},
    options::ReturnDocument,
};

const DIRECTORIES: &str = "project_directories";

fn label(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        let ch = match ch {
            c if c.is_alphanumeric() || c == '_' => c,
            '.' if out.ends_with('.') => continue,
            '.' => '.',
            c if c.is_whitespace() => ' ',
            _ => '-',
        };
        if (out.is_empty() && matches!(ch, ' ' | '-' | '.'))
            || (matches!(ch, ' ' | '-') && out.ends_with(ch))
        {
            continue;
        }
        out.push(ch);
        if out.chars().count() == 64 {
            break;
        }
    }
    let out = out.trim_end_matches(['.', '-', ' ']);
    if out.is_empty() {
        "项目".into()
    } else {
        out.into()
    }
}

fn candidate(label: &str, number: u64) -> String {
    let suffix = if number == 1 {
        String::new()
    } else {
        format!("-{number}")
    };
    let mut base: String = label.chars().take(64 - suffix.len()).collect();
    // A Linux filename component also has a byte limit for four-byte scripts.
    while base.len() + suffix.len() > 255 {
        base.pop();
    }
    base.truncate(base.trim_end_matches(['.', '-', ' ']).len());
    base.push_str(&suffix);
    base
}

fn key(owner: &str, name: &str) -> Document {
    doc! {"userId":owner, "directoryName":name}
}

pub(crate) async fn allocate(
    db: &Database,
    owner: &str,
    token: &str,
    name: &str,
) -> mongodb::error::Result<String> {
    let dirs = db.collection::<Document>(DIRECTORIES);
    let label = label(name);
    let mut number = 1;
    loop {
        let dir = candidate(&label, number);
        // The unique compound _id arbitrates concurrent creates. On restart
        // an interrupted migration can reuse its own reservation.
        let claim = dirs
            .find_one_and_update(
                doc! {"_id":key(owner, &dir)},
                doc! {"$setOnInsert":{"token":token}},
            )
            .upsert(true)
            .return_document(ReturnDocument::After)
            .await?;
        if claim.is_some_and(|d| d.get_str("token") == Ok(token)) {
            return Ok(dir);
        }
        number += 1;
    }
}

fn generated(dir: &str, token: &str) -> bool {
    if token.len() != 32 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    dir == token
        || dir
            .strip_suffix(token)
            .and_then(|v| v.strip_suffix('-'))
            .is_some_and(|v| {
                !v.is_empty()
                    && v.chars().count() <= 64
                    && v.trim_matches(['.', '-']) == v
                    && v.chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
            })
}

/// Complete before serving requests. Reserve all existing names first, so a
/// token-suffixed project cannot claim another project's unsuffixed folder.
pub async fn prepare_directories(db: &Database) -> mongodb::error::Result<()> {
    let projects = db.collection::<Document>("projects");
    let mut scope = doc! {
        "workspace.kind":"remote-vm", "workspace.directoryName":{"$type":"string","$ne":""},
        "userId":{"$type":"string","$ne":""}, "token":{"$type":"string","$ne":""}
    };
    projects.aggregate([
        doc! {"$match":&scope},
        doc! {"$project":{"token":1,"dir":["$workspace.directoryName","$workspace.legacyDirectoryName"],"userId":1}},
        doc! {"$unwind":"$dir"},
        doc! {"$match":{"dir":{"$type":"string","$ne":""}}},
        doc! {"$project":{"_id":key("$userId","$dir"),"token":1}},
        doc! {"$merge":{"into":DIRECTORIES,"on":"_id","whenMatched":"keepExisting","whenNotMatched":"insert"}},
    ]).await?.try_collect::<Vec<_>>().await?;

    scope.insert("workspace.legacyDirectoryName", mongodb::bson::Bson::Null);
    let mut rows = projects
        .find(scope)
        .projection(doc! {"userId":1,"token":1,"name":1,"workspace.directoryName":1})
        .sort(doc! {"_id":1})
        .await?;
    while let Some(row) = rows.try_next().await? {
        let (Ok(owner), Ok(token), Ok(workspace)) = (
            row.get_str("userId"),
            row.get_str("token"),
            row.get_document("workspace"),
        ) else {
            continue;
        };
        let Ok(old) = workspace.get_str("directoryName") else {
            continue;
        };
        if !generated(old, token) {
            continue;
        }
        let dir = allocate(db, owner, token, row.get_str("name").unwrap_or_default()).await?;
        projects
            .update_one(
                doc! {"_id":&row["_id"],"userId":owner,"token":token,"workspace.kind":"remote-vm",
                "workspace.directoryName":old,"workspace.legacyDirectoryName":null},
                doc! {"$set":{"workspace.directoryName":dir,"workspace.legacyDirectoryName":old}},
            )
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
