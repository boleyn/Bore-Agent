//! A live page keeps its identity as its text changes. Uploaded or generated
//! files are immutable snapshots whose IDs include both owner and content.
use super::*;
use crate::library::{files, hex_id};
use axum::body::Bytes;
use mongodb::{
    bson::{Bson, oid::ObjectId},
    options::ReturnDocument,
};
use object_store::{ObjectStore, path::Path as Key};
use sha2::{Digest, Sha256};

const TABLE: &str = "artifact_shares";

fn unavailable() -> Error {
    Error::new(StatusCode::NOT_FOUND, "共享文件不可用")
}

fn snapshot(key: &str) -> Key {
    Key::from(format!("artifact-shares/{key}/snapshot"))
}

fn identity(owner: &str, scope: &str, name: &str, bytes: Option<&[u8]>) -> String {
    let prefix = if bytes.is_some() {
        json!([scope, owner, name])
    } else {
        json!(["library-page", owner, scope])
    };
    let mut hash = Sha256::new();
    hash.update(prefix.to_string());
    if let Some(content) = bytes {
        hash.update(content);
    }
    hex::encode(hash.finalize())
}

async fn native(s: &AppState, owner: &str, key: &str) -> Result<Document, Error> {
    if !hex_id(key, 24) {
        return Err(Error::bad("文件引用无效，请从资料空间重新选择文件"));
    }
    let oid = ObjectId::parse_str(key).map_err(|_| unavailable())?;
    let row = collection(s, "library_pages")
        .find_one(doc! {
            "_id":oid,"owner":owner,"deleted":{"$ne":true},"purging":{"$ne":true}
        })
        .await?
        .ok_or_else(unavailable)?;
    if !matches!(row.get_str("kind").unwrap_or("页面"), "上传" | "页面") {
        return Err(unavailable());
    }
    Ok(row)
}

async fn check_source(s: &AppState, owner: &str, token: &str, upload: bool) -> Result<(), Error> {
    if !library::valid_key(token) {
        return Err(unavailable());
    }
    if upload {
        projects::access(s, owner, token).await.map_err(|e| {
            if e.0.is_client_error() {
                unavailable()
            } else {
                e
            }
        })
    } else {
        collection(s, "projects")
            .find_one(doc! {"token":token,"userId":owner})
            .projection(doc! {"_id":1})
            .await?
            .map(|_| ())
            .ok_or_else(unavailable)
    }
}

async fn read(key: &Key) -> Result<Bytes, Error> {
    storage::store(false)?
        .get(key)
        .await
        .map_err(files::storage_error)?
        .bytes()
        .await
        .map_err(files::storage_error)
}

pub(super) async fn create(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), Error> {
    let user = auth::user(&s, &h).await?;
    let owner = id(&user)?;
    let item = body["libraryItemId"].as_str().filter(|id| !id.is_empty());
    let mut origin = "生成";
    let (token, name, content) = if let Some(key) = item {
        let row = native(&s, &owner, key).await?;
        let title = row.get_str("name").map_err(|_| unavailable())?;
        if row.get_str("kind") == Ok("上传") {
            let expected = format!("library/{owner}/{key}");
            if row.get_str("storageKey") != Ok(expected.as_str()) {
                return Err(unavailable());
            }
            if !row.contains_key("sourceChat") && row.get_bool("fromTemplate") != Ok(true) {
                origin = "上传";
            }
            (
                "",
                title.to_owned(),
                Some(read(&Key::from(expected)).await?),
            )
        } else {
            ("", files::markdown(title), None)
        }
    } else {
        let token = param(&body, "token")?;
        let path = param(&body, "path")?;
        let upload = body["chatUpload"] == true;
        check_source(&s, &owner, token, upload).await?;
        let key = if upload {
            origin = "上传";
            crate::files::path::scoped(path, token, Some(param(&body, "chatId")?))?
        } else {
            let rel = path.trim_start_matches('/');
            if rel.contains(['\\', '\0']) || rel.split('/').any(|p| matches!(p, "" | "." | "..")) {
                return Err(Error::bad("文件路径无效"));
            }
            let root = match body["version"].as_str().unwrap_or_default() {
                "" => "files".to_owned(),
                version if hex_id(version, 32) => format!("artifact-versions/{version}"),
                _ => return Err(Error::bad("无效的成果版本")),
            };
            Key::parse(format!("projects/{token}/{root}/{rel}"))
                .map_err(|_| Error::bad("文件路径无效"))?
        };
        (token, path.to_owned(), Some(read(&key).await?))
    };
    let key = identity(&owner, item.unwrap_or(token), &name, content.as_deref());
    let table = collection(&s, TABLE);
    let filter = doc! {"_id":&key,"ownerId":&owner};
    let mut init = doc! {"ownerName":user.get_str("username").map_err(Error::internal)?,"projectToken":token,"members":[]};
    if let Some(key) = item {
        init.insert("libraryItemId", key);
    }
    let filename = name
        .rsplit('/')
        .next()
        .filter(|v| !v.is_empty())
        .unwrap_or("file");
    let mut update = doc! {"filename":filename};
    if let Some(content) = content {
        // Reusing a share must preserve both existing grants and the original bytes.
        if table
            .find_one(filter.clone())
            .projection(doc! {"_id":1})
            .await?
            .is_none()
        {
            storage::store(false)?
                .put(&snapshot(&key), content.into())
                .await
                .map_err(files::storage_error)?;
        }
        update.insert("fileOrigin", origin);
    } else {
        init.insert("livePage", true);
    }
    let row = table
        .find_one_and_update(filter, doc! {"$setOnInsert":init,"$set":update})
        .upsert(true)
        .return_document(ReturnDocument::After)
        .await?
        .ok_or_else(unavailable)?;
    let mut out = json!({"id":key,"filename":filename,"owner":row.get("ownerName"),"members":row.get("members")});
    if row.get_bool("livePage") == Ok(true) {
        out["livePage"] = json!(true);
    }
    Ok((StatusCode::CREATED, Json(out)))
}

#[derive(Deserialize)]
pub(super) struct Lookup {
    #[serde(default)]
    id: String,
    file: Option<String>,
}

struct Access {
    row: Document,
    owner: bool,
    page: Option<Document>,
    editable: bool,
}

async fn access(s: &AppState, uid: &str, key: &str) -> Result<Access, Error> {
    if !hex_id(key, 64) {
        return Err(unavailable());
    }
    let row = collection(s, TABLE)
        .find_one(doc! {"_id":key,"$or":[{"ownerId":uid},{"members.userId":uid}]})
        .await?
        .ok_or_else(unavailable)?;
    let owner_id = row.get_str("ownerId").map_err(|_| unavailable())?;
    let owner = owner_id == uid;
    let page = if let Ok(item) = row.get_str("libraryItemId") {
        Some(native(s, owner_id, item).await?)
    } else {
        check_source(
            s,
            owner_id,
            row.get_str("projectToken").map_err(|_| unavailable())?,
            row.get_str("fileOrigin") == Ok("上传"),
        )
        .await?;
        None
    };
    let editable = owner
        || row
            .get_array("members")
            .into_iter()
            .flatten()
            .filter_map(Bson::as_document)
            .any(|d| d.get_str("userId") == Ok(uid) && d.get_bool("canEdit") == Ok(true));
    Ok(Access {
        row,
        owner,
        page,
        editable,
    })
}

pub(super) async fn show(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Query<Lookup>,
) -> Result<Response, Error> {
    let uid = id(&auth::user(&s, &h).await?)?;
    let Access {
        row,
        owner,
        page,
        editable,
    } = access(&s, &uid, &q.id).await?;
    let live = row.get_bool("livePage") == Ok(true);
    let title = page
        .as_ref()
        .and_then(|d| d.get_str("name").ok())
        .unwrap_or_default();
    let original = page
        .as_ref()
        .and_then(|d| d.get_str("originalName").ok())
        .unwrap_or_default();
    let name = if live {
        files::markdown(title)
    } else {
        row.get_str("filename").unwrap_or("file").to_owned()
    };
    let preview = files::preview(&name, original);
    if q.file.as_deref() == Some("1") {
        let bytes = if live {
            let body = page
                .as_ref()
                .and_then(|d| d.get_str("body").ok())
                .ok_or_else(|| {
                    Error::new(StatusCode::UNPROCESSABLE_ENTITY, "共享页面正文无法读取")
                })?;
            Bytes::from(format!("# {title}\n\n{body}"))
        } else {
            read(&snapshot(&q.id)).await?
        };
        return files::attachment(&preview, bytes);
    }
    let mut out =
        json!({"filename":name,"previewName":preview,"livePage":live,"owner":row.get("ownerName")});
    if let Some(key) = if owner {
        row.get_str("libraryItemId").ok()
    } else {
        Some(q.id.as_str())
    } {
        out["viewerLibraryId"] = json!(key);
    }
    if live && editable {
        out["editablePageId"] = json!(row.get("libraryItemId"));
    }
    Ok(Json(out).into_response())
}

pub(super) async fn update(
    State(s): State<AppState>,
    h: HeaderMap,
    Query(q): Query<Lookup>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let uid = id(&auth::user(&s, &h).await?)?;
    let access = access(&s, &uid, &q.id).await?;
    if !access.owner {
        return Err(Error::new(StatusCode::FORBIDDEN, "仅所有者可管理访问权限"));
    }
    let table = collection(&s, TABLE);
    let filter = doc! {"_id":q.id, "ownerId":&uid};
    let invalid = || Error::bad("请选择有效的 Hermes 账号");
    let username = body["username"].as_str().unwrap_or_default().trim();
    let remove = body["remove"] == true;
    let invite = !remove && body.get("userId").is_none();
    let member = if invite {
        if username.is_empty() || username.encode_utf16().count() > 100 {
            return Err(invalid());
        }
        let user = auth::users(&s)
            .find_one(doc! {"username":username})
            .projection(doc! {"_id":1})
            .await?
            .ok_or_else(invalid)?;
        id(&user)?
    } else {
        let (field, value) = match body.get("userId") {
            Some(v) => ("userId", v.as_str().ok_or_else(invalid)?),
            None => ("username", username),
        };
        access
            .row
            .get_array("members")
            .into_iter()
            .flatten()
            .filter_map(Bson::as_document)
            .find(|m| m.get_str(field) == Ok(value))
            .and_then(|m| m.get_str("userId").ok())
            .ok_or_else(invalid)?
            .to_owned()
    };
    if member == uid {
        return Err(invalid());
    }
    if remove {
        table
            .update_one(
                filter.clone(),
                doc! {"$pull":{"members":{"userId":&member}}},
            )
            .await?;
    } else {
        let edit = if access.row.get_bool("livePage") == Ok(true) {
            body["canEdit"].as_bool()
        } else {
            None
        };
        if invite {
            let mut where_new = filter.clone();
            where_new.insert("members.userId", doc! {"$ne":&member});
            let mut entry = doc! {"userId":&member,"username":username,"invitedAt":now()};
            if let Some(value) = edit {
                entry.insert("canEdit", value);
            }
            table
                .update_one(where_new, doc! {"$push":{"members":entry}})
                .await?;
        }
        if let Some(edit) = edit {
            let mut existing = filter.clone();
            existing.insert("members.userId", &member);
            table
                .update_one(existing, doc! {"$set":{"members.$.canEdit":edit}})
                .await?;
        }
    }
    let row = table
        .find_one(filter)
        .projection(doc! {"_id":0,"members":1})
        .await?
        .ok_or_else(unavailable)?;
    Ok(Json(json!(row)))
}

#[test]
fn existing_snapshot_and_page_ids_stay_valid() {
    assert_eq!(
        identity("owner", "id", "mutable.md", None),
        "3b334fcce2bb29b153ac446a8c15190d1deb5f2a730d62f1a923fe015e9bccbc"
    );
    assert_eq!(
        identity("owner", "token", "/周报.md", Some("你好".as_bytes())),
        "5ab88129223ba320baaf32f779ad888d53039ad13722423679dc1e57f7b7f8ee"
    );
    assert_ne!(
        identity("owner", "token", "a", Some(b"")),
        identity("owner", "token", "a", None)
    );
}
