use super::*;
use hmac::{Hmac, Mac};
use sha2::Sha256;

// The input order, string expiry and lowercase hex encoding are the same as
// storage/chatUploadTicket.ts, including already-issued browser PUT tickets.
fn mac(secret: &str, key: &str, mime: &str, expiry: &str) -> Result<Hmac<Sha256>, Error> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(Error::internal)?;
    mac.update(&serde_json::to_vec(&["chat-upload-v1", key, mime, expiry])?);
    Ok(mac)
}
fn secret() -> Result<String, Error> {
    env::var("STORAGE_SECRET_ACCESS_KEY")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::bad("文件存储未配置"))
}
pub(super) fn issue(key: &str, mime: &str) -> Result<String, Error> {
    let expiry = (now() + 900000).to_string();
    let signature = hex::encode(mac(&secret()?, key, mime, &expiry)?.finalize().into_bytes());
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("key", key)
        .append_pair("type", mime)
        .append_pair("expiry", &expiry)
        .append_pair("signature", &signature)
        .finish();
    Ok(format!("/api/core/chat/files/put?{query}"))
}
pub(super) fn verify(key: &str, mime: &str, expiry: &str, signature: &str) -> Result<(), Error> {
    let denied = || Error::new(StatusCode::FORBIDDEN, "上传凭证无效或已过期");
    if expiry.len() != 13
        || !expiry.bytes().all(|b| b.is_ascii_digit())
        || expiry.parse::<i64>().unwrap_or_default() <= now()
        || signature.len() != 64
        || signature.bytes().any(|b| b.is_ascii_uppercase())
    {
        return Err(denied());
    }
    let raw = hex::decode(signature).map_err(|_| denied())?;
    mac(&secret()?, key, mime, expiry)?
        .verify_slice(&raw)
        .map_err(|_| denied())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_node_chat_upload_ticket() {
        // Reference output from the original Node chatUploadSignature.
        let tag = mac(
            "local-test",
            "chat_uploads/demo/1/.files/中文 +#.csv",
            "text/csv; charset=utf-8",
            "1876543210123",
        )
        .unwrap();
        assert_eq!(
            hex::encode(tag.finalize().into_bytes()),
            "c256ac62c51495a45f5fd656987277327654f2d51b7e2ac743b9f96d1d0c08cf"
        );
        assert!(verify("a", "text/plain", "1000000000000", &"0".repeat(64)).is_err());
    }
}
