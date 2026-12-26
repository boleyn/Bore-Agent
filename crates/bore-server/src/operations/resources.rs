use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use rand::RngCore;
use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use sha2::{Digest, Sha256};
use std::{
    env,
    net::IpAddr,
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncReadExt,
    net::{TcpStream, lookup_host},
};

fn resources(s: &AppState) -> Collection<Document> {
    s.db.collection("user_infra_resources")
}
fn invalid() -> Error {
    Error::bad("invalid_request")
}
fn missing() -> Error {
    Error::new(StatusCode::NOT_FOUND, "resource_not_found")
}

// Same envelope as the existing Node store: base64(nonce):base64(tag):base64(ciphertext).
fn seal(seed: &str, plain: &str) -> Result<String, Error> {
    let key =
        UnboundKey::new(&aead::AES_256_GCM, &Sha256::digest(seed)).map_err(Error::internal)?;
    let mut iv = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut iv);
    let mut data = plain.as_bytes().to_vec();
    let tag = LessSafeKey::new(key)
        .seal_in_place_separate_tag(Nonce::assume_unique_for_key(iv), Aad::empty(), &mut data)
        .map_err(Error::internal)?;
    Ok(format!(
        "{}:{}:{}",
        STANDARD.encode(iv),
        STANDARD.encode(tag.as_ref()),
        STANDARD.encode(data)
    ))
}

fn fields(body: &Value, create: bool, secret: &str) -> Result<Document, Error> {
    let mut patch = doc! {"updatedAt":bson::DateTime::now()};
    let ssh = body["kind"] == "ssh";
    if create {
        if !ssh && body["kind"] != "database" {
            return Err(invalid());
        }
        patch.insert("kind", body["kind"].as_str().unwrap());
        if ssh {
            patch.insert("authType", "password");
        } else {
            patch.insert("dbType", "postgresql");
        }
    }
    for (name, max, required) in [
        ("name", 64, true),
        ("host", 255, true),
        ("username", 128, false),
        ("database", 128, false),
        ("remark", 128, false),
        ("authType", 16, false),
        ("dbType", 16, false),
    ] {
        if body.get(name).is_none() && !(required && create) {
            continue;
        }
        let value = body[name].as_str().ok_or_else(invalid)?.trim();
        if value.chars().count() > max || required && value.is_empty() {
            return Err(invalid());
        }
        if name == "authType" && !matches!(value, "password" | "privateKey")
            || name == "dbType" && !matches!(value, "postgresql" | "mysql" | "mongodb" | "redis")
        {
            return Err(invalid());
        }
        if create && (ssh && matches!(name, "dbType" | "database") || !ssh && name == "authType") {
            continue;
        }
        patch.insert(name, value);
    }
    if create || body.get("port").is_some() {
        let port = body["port"]
            .as_i64()
            .filter(|v| (1..=65535).contains(v))
            .ok_or_else(invalid)?;
        patch.insert("port", port as i32);
    }
    if let Some(value) = body.get("secret") {
        let plain = value
            .as_str()
            .filter(|s| s.chars().count() <= 16384)
            .ok_or_else(invalid)?;
        if !plain.is_empty() {
            let seed = ["RESOURCE_SECRET_KEY", "SESSION_SECRET", "NEXTAUTH_SECRET"]
                .into_iter()
                .find_map(|k| env::var(k).ok().filter(|v| !v.is_empty()));
            patch.insert(
                "encryptedSecret",
                seal(seed.as_deref().unwrap_or(secret), plain)?,
            );
        }
    }
    Ok(patch)
}
fn public(mut d: Document) -> Value {
    let has = d
        .remove("encryptedSecret")
        .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()));
    d.remove("secret");
    let mut value = json!(d);
    value["hasSecret"] = json!(has);
    if let Ok(key) = d.get_object_id("_id") {
        value["_id"] = json!(key.to_hex());
    }
    for field in ["createdAt", "updatedAt", "lastTestedAt"] {
        if let Ok(date) = d.get_datetime(field) {
            value[field] = json!(iso(date));
        }
    }
    value
}
pub(super) async fn list(
    State(s): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, Error> {
    let owner = id(&auth::user(&s, &headers).await?)?;
    let mut cursor = resources(&s)
        .find(doc! {"userId":owner})
        .sort(doc! {"updatedAt":-1})
        .await?;
    let mut items = vec![];
    while let Some(row) = cursor.try_next().await? {
        items.push(public(row));
    }
    Ok(Json(json!({"resources":items})))
}

// Check the single saved endpoint without transmitting any stored credential.
async fn connect(host: &str, port: u16, ssh: bool) -> Result<&'static str, &'static str> {
    let private = env::var("BORE_ALLOW_PRIVATE_RESOURCE_ENDPOINTS").as_deref() == Ok("1");
    let addrs: Vec<_> = lookup_host((host, port))
        .await
        .map_err(|_| "域名解析失败")?
        .filter(|a| {
            private || matches!(a.ip(),IpAddr::V4(ip) if crate::plugins::network::public_v4(ip))
        })
        .collect();
    if addrs.is_empty() {
        return Err("无法连接私有或保留地址。");
    }
    let mut stream = TcpStream::connect(addrs.as_slice())
        .await
        .map_err(|_| "连接失败")?;
    if !ssh {
        return Ok("TCP 连接成功");
    }
    let mut prefix = [0; 4];
    stream
        .read_exact(&mut prefix)
        .await
        .map_err(|_| "连接中断")?;
    if &prefix == b"SSH-" {
        Ok("SSH 握手成功")
    } else {
        Err("目标端口已连通，但未返回 SSH 协议标识")
    }
}
pub(super) async fn change(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let uid = id(&auth::user(&s, &headers).await?)?;
    let table = resources(&s);
    let action = param(&body, "action")?;
    if action == "create" {
        let mut row = fields(&body, true, &s.secret)?;
        row.insert("userId", uid);
        row.insert("resourceId", Uuid::new_v4().to_string());
        row.insert("createdAt", bson::DateTime::now());
        let key = table.insert_one(&row).await?.inserted_id;
        row.insert("_id", key);
        return Ok(Json(json!({"resource":public(row)})));
    }
    let filter = doc! {"userId":uid,"resourceId":uuid(&body,"resourceId")?};
    match action {
        "update" => {
            let patch = fields(&body, false, &s.secret)?;
            let row = table
                .find_one_and_update(filter, doc! {"$set":patch})
                .return_document(mongodb::options::ReturnDocument::After)
                .await?
                .ok_or_else(missing)?;
            Ok(Json(json!({"resource":public(row)})))
        }
        "delete" => {
            if table.delete_one(filter).await?.deleted_count == 0 {
                return Err(missing());
            }
            Ok(Json(json!({"success":true})))
        }
        "test" => {
            let row = table
                .find_one(filter.clone())
                .projection(doc! {"kind":1,"host":1,"port":1})
                .await?
                .ok_or_else(missing)?;
            let host = row.get_str("host").map_err(Error::internal)?;
            let port = json!(row.get("port"))
                .as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .ok_or_else(invalid)?;
            let start = Instant::now();
            let result = tokio::time::timeout(
                Duration::from_millis(4500),
                connect(host, port, row.get_str("kind") == Ok("ssh")),
            )
            .await
            .unwrap_or(Err("连接超时 (4500ms)"));
            let latency = start.elapsed().as_millis() as u64;
            let message = match result {
                Ok(s) => format!("{s} ({latency}ms)"),
                Err(s) => s.to_string(),
            };
            let status = if result.is_ok() { "ok" } else { "error" };
            table.update_one(filter,doc!{"$set":{"lastTestStatus":status,"lastTestMessage":&message,"lastTestedAt":bson::DateTime::now()}}).await?;
            Ok(Json(
                json!({"ok":result.is_ok(),"message":message,"latencyMs":latency}),
            ))
        }
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encryption_uses_the_node_envelope_without_exposing_private_fields() {
        let record=fields(&json!({"name":"example","kind":"ssh","host":"example.org","port":22,"secret":"example-secret"}),true,"fixture").unwrap();
        let encrypted = record.get_str("encryptedSecret").unwrap();
        let parts = encrypted
            .split(':')
            .map(|v| STANDARD.decode(v).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(parts[0].len(), 12);
        assert_eq!(parts[1].len(), 16);
        assert_eq!(parts[2].len(), "example-secret".len());
        let view = public(record);
        assert!(view.get("encryptedSecret").is_none());
        assert!(!view.to_string().contains("example-secret"));
        assert_eq!(view["hasSecret"], true);
        assert_eq!(view["authType"], "password");
        assert!(fields(&json!({"port":0}), false, "fixture").is_err());
        assert!(
            fields(&json!({"secret":""}), false, "fixture")
                .unwrap()
                .get("encryptedSecret")
                .is_none()
        );
    }
}
