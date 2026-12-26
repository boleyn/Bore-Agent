use super::*;
use axum::http::Method;
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::TryStreamExt;
use object_store::{
    Attribute, Attributes, ObjectStore, PutOptions,
    aws::{AmazonS3, AmazonS3Builder},
    path::Path,
    signer::Signer,
};

pub fn bucket(public: bool) -> Result<String, Error> {
    env::var(if public {
        "STORAGE_PUBLIC_BUCKET"
    } else {
        "STORAGE_PRIVATE_BUCKET"
    })
    .map_err(|_| Error::bad("未配置对象存储桶"))
}
pub fn store(public: bool) -> Result<AmazonS3, Error> {
    let endpoint = env::var("STORAGE_S3_ENDPOINT").unwrap_or_default();
    let mut builder = AmazonS3Builder::new()
        .with_bucket_name(bucket(public)?)
        .with_region(env::var("STORAGE_REGION").unwrap_or_else(|_| "us-east-1".into()))
        .with_access_key_id(env::var("STORAGE_ACCESS_KEY_ID").map_err(Error::internal)?)
        .with_secret_access_key(env::var("STORAGE_SECRET_ACCESS_KEY").map_err(Error::internal)?);
    if !endpoint.is_empty() {
        builder = builder
            .with_endpoint(endpoint.trim_end_matches('/'))
            .with_allow_http(endpoint.starts_with("http://"));
    }
    Ok(builder.build()?)
}
pub async fn upload(token: &str, files: &Value) -> Result<(), Error> {
    let files = files
        .as_object()
        .ok_or_else(|| Error::bad("files 格式无效"))?;
    if files.is_empty() {
        return Ok(());
    }
    if files.len() > 5000 {
        return Err(Error::bad("文件数量超限"));
    }
    let db = store(false)?;
    let mut keys = std::collections::HashSet::new();
    let mut uploads = Vec::new();
    for (name, file) in files {
        let rel = name.trim_start_matches('/');
        if rel.is_empty()
            || rel.contains(['\\', '\0'])
            || rel.split('/').any(|p| matches!(p, "" | "." | ".."))
            || !keys.insert(rel)
        {
            return Err(Error::bad("文件路径无效"));
        }
        let key = Path::parse(format!("projects/{token}/files/{rel}"))
            .map_err(|_| Error::bad("文件路径无效"))?;
        let code = file["code"]
            .as_str()
            .ok_or_else(|| Error::bad("文件内容无效"))?;
        let (mime, body) = if let Some((mime, b64)) = code
            .strip_prefix("data:")
            .and_then(|v| v.split_once(";base64,"))
        {
            (
                mime,
                STANDARD
                    .decode(b64)
                    .map_err(|_| Error::bad("文件编码无效"))?,
            )
        } else {
            ("text/plain; charset=utf-8", code.as_bytes().to_vec())
        };
        let mut attributes = Attributes::new();
        attributes.insert(Attribute::ContentType, mime.to_owned().into());
        uploads.push((key, body, attributes));
    }
    futures_util::stream::iter(uploads.into_iter().map(Ok::<_, object_store::Error>))
        .try_for_each_concurrent(6, |(key, body, attributes)| {
            let db = &db;
            async move {
                db.put_opts(
                    &key,
                    body.into(),
                    PutOptions {
                        attributes,
                        ..Default::default()
                    },
                )
                .await?;
                Ok(())
            }
        })
        .await?;
    Ok(())
}
pub async fn purge(token: &str, shares: Vec<String>) -> Result<(), Error> {
    let db = store(false)?;
    for prefix in [format!("projects/{token}"), format!("chat_uploads/{token}")]
        .into_iter()
        .chain(
            shares
                .into_iter()
                .map(|share| format!("artifact-shares/{share}")),
        )
    {
        let path = Path::parse(&prefix).map_err(Error::internal)?;
        let list = db
            .list(Some(&path))
            .map_ok(|o| o.location)
            .try_collect::<Vec<_>>()
            .await?;
        for item in list {
            db.delete(&item).await?
        }
    }
    Ok(())
}
pub async fn avatar(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, Error> {
    let uid = id(&auth::user(&s, &h).await?)?;
    let content = param(&b, "contentType")?;
    let _ = param(&b, "filename")?;
    let ext = match content {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => return Err(Error::bad("不支持的头像格式")),
    };
    let key = format!("user_avatars/{uid}/{}.{ext}", uuid::Uuid::new_v4());
    let signed = store(true)?
        .signed_url(
            Method::PUT,
            &Path::from(key.as_str()),
            Duration::from_secs(900),
        )
        .await?;
    let public = if let Ok(base) = env::var("STORAGE_PUBLIC_BASE_URL")
        && !base.trim().is_empty()
    {
        format!("{}/{key}", base.trim_end_matches('/'))
    } else {
        let mut public = signed.clone();
        public.set_query(None);
        public.to_string()
    };
    Ok(Json(
        json!({"key":key,"url":signed.as_str(),"bucket":bucket(true)?,"headers":{"Content-Type":content},"method":"PUT","publicUrl":public}),
    ))
}
pub async fn replace(token: &str, files: &Value) -> Result<(), Error> {
    let store = store(false)?;
    let root = Path::parse(format!("projects/{token}/files")).map_err(Error::internal)?;
    let existing = store
        .list(Some(&root))
        .map_ok(|m| m.location)
        .try_collect::<Vec<_>>()
        .await?;
    upload(token, files).await?;
    for path in existing {
        let Some(relative) = path.as_ref().strip_prefix(root.as_ref()) else {
            continue;
        };
        if files
            .get(relative)
            .or_else(|| files.get(relative.trim_start_matches('/')))
            .is_none()
        {
            store.delete(&path).await?
        }
    }
    Ok(())
}
