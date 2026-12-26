use super::*;
use axum::http::Method;
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::TryStreamExt;
use object_store::{
    Attribute, Attributes, ClientOptions, ObjectStore, PutOptions, RetryConfig,
    aws::{AmazonS3, AmazonS3Builder},
    client::{HttpClient, HttpConnector},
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
// Keep TLS verification, SNI and the signed Host header on the configured
// endpoint even when deployments route requests to an internal IP.
#[derive(Debug)]
struct Direct(reqwest::Client);
impl HttpConnector for Direct {
    fn connect(&self, _: &ClientOptions) -> object_store::Result<HttpClient> {
        Ok(HttpClient::new(self.0.clone()))
    }
}

fn endpoint_url(endpoint: &str, bucket: &str, virtual_host: bool) -> Result<url::Url, Error> {
    let invalid = || Error::bad("对象存储端点无效");
    let mut url = url::Url::parse(endpoint).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    if virtual_host {
        let host = url.domain().ok_or_else(invalid)?;
        if !host.starts_with(&format!("{bucket}.")) {
            let prefixed = format!("{bucket}.{host}");
            url.set_host(Some(&prefixed)).map_err(|_| invalid())?;
        }
    }
    Ok(url)
}

fn direct(url: &url::Url, ip: &str) -> Result<Direct, Error> {
    let invalid = || Error::bad("对象存储直连需要 HTTPS 域名和有效 IP 地址");
    if url.scheme() != "https" {
        return Err(invalid());
    }
    let ip = ip.parse::<std::net::IpAddr>().map_err(|_| invalid())?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .no_gzip()
        .no_deflate()
        .no_brotli()
        .no_zstd()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .resolve(url.domain().ok_or_else(invalid)?, (ip, 0).into())
        .build()?;
    Ok(Direct(client))
}

pub fn store(public: bool) -> Result<AmazonS3, Error> {
    let name = bucket(public)?;
    let endpoint = env::var("STORAGE_S3_ENDPOINT").unwrap_or_default();
    let connect_ip = env::var("STORAGE_S3_CONNECT_IP").unwrap_or_default();
    let virtual_host = env::var("STORAGE_S3_FORCE_PATH_STYLE")
        .is_ok_and(|v| matches!(v.trim().to_lowercase().as_str(), "false" | "0" | "no"));
    // The previous client interpreted this setting as total attempts, including the first.
    let attempts = env::var("STORAGE_S3_MAX_RETRIES")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(3);
    let mut builder = AmazonS3Builder::new()
        .with_bucket_name(&name)
        .with_virtual_hosted_style_request(virtual_host)
        .with_retry(RetryConfig {
            max_retries: attempts - 1,
            ..Default::default()
        })
        .with_region(env::var("STORAGE_REGION").unwrap_or_else(|_| "us-east-1".into()))
        .with_access_key_id(env::var("STORAGE_ACCESS_KEY_ID").map_err(Error::internal)?)
        .with_secret_access_key(env::var("STORAGE_SECRET_ACCESS_KEY").map_err(Error::internal)?);
    if !endpoint.trim().is_empty() || !connect_ip.trim().is_empty() {
        let url = endpoint_url(endpoint.trim(), &name, virtual_host)?;
        builder = builder
            .with_endpoint(url.as_str().trim_end_matches('/'))
            .with_allow_http(url.scheme() == "http");
        if !connect_ip.trim().is_empty() {
            builder = builder.with_http_connector(direct(&url, connect_ip.trim())?);
        }
    }
    Ok(builder.build()?)
}

pub async fn upload(token: &str, files: &Value) -> Result<(), Error> {
    upload_to(&format!("projects/{token}/files"), files).await
}

pub(crate) async fn upload_to(prefix: &str, files: &Value) -> Result<(), Error> {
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
        let key = Path::parse(format!("{prefix}/{rel}")).map_err(|_| Error::bad("文件路径无效"))?;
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

#[cfg(test)]
mod endpoints {
    use super::*;
    #[tokio::test]
    async fn virtual_hosts_and_ip_routes_preserve_tls_identity() {
        let url = endpoint_url("https://storage.example:9443", "private", true).unwrap();
        assert_eq!(url.as_str(), "https://private.storage.example:9443/");
        assert_eq!(endpoint_url(url.as_str(), "private", true).unwrap(), url);
        assert!(direct(&url, "192.0.2.1").is_ok());
        assert!(direct(&url, "arbitrary-host").is_err());
        let local = endpoint_url("http://127.0.0.1:14568", "private", false).unwrap();
        assert_eq!(local.host_str(), Some("127.0.0.1"));
        assert!(direct(&local, "192.0.2.1").is_err());
        assert!(endpoint_url("https://bad.example/?token=test", "private", false).is_err());
    }
}
