//! Read live files from the same host as the project terminal. Fetch only
//! metadata or explicitly requested chunks, independently of chat and PTY I/O.
use super::*;
use crate::cloud::Workspace;
use project::{Connection, denied, offline};
use tokio::sync::{Semaphore, SemaphorePermit};

const MAX_SIZE: usize = 25 << 20;
const CHUNK: usize = 512 << 10;

fn busy() -> Error {
    Error::new(
        StatusCode::TOO_MANY_REQUESTS,
        "正在读取其他文件，请稍后重试",
    )
}
fn changed() -> Error {
    Error::new(StatusCode::CONFLICT, "文件已变更，请刷新后重试")
}
fn unsupported() -> Error {
    Error::new(
        StatusCode::CONFLICT,
        "请使用支持本机文件的新版本 Bore CLI 重新连接",
    )
}
fn valid_path(path: &str) -> bool {
    path.len() <= 4096
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .strip_prefix('/')
            .is_some_and(|s| s.split('/').all(|p| !p.is_empty() && !p.starts_with('.')))
}

fn file_error(code: &str, fallback: fn() -> Error) -> Error {
    match code {
        "grant_scope_mismatch" | "grant_expired" => denied(),
        "files_missing" => missing("文件不存在或不允许访问"),
        "files_oversize" => Error::new(StatusCode::PAYLOAD_TOO_LARGE, "文件预览上限为 25 MiB"),
        "files_changed" => changed(),
        "files_busy" | "device_request_limit" => busy(),
        "files_invalid" => invalid(),
        _ => fallback(),
    }
}

enum Host<'a> {
    Local(Connection),
    Cloud(Box<Workspace>, &'a AppState, &'a Document),
}

impl<'a> Host<'a> {
    async fn connect(s: &'a AppState, uid: &str, project: &'a Document) -> Result<Self> {
        if project.get_str("userId") != Ok(uid) {
            return Err(Error::forbidden());
        }
        match project
            .get_document("workspace")
            .and_then(|w| w.get_str("kind"))
        {
            Ok("connector") => {
                let conn = Connection::connect(s, uid, project).await?;
                if !conn.peer.files {
                    return Err(unsupported());
                }
                Ok(Self::Local(conn))
            }
            Ok("remote-vm") => Ok(Self::Cloud(
                Box::new(Workspace::attach(s, uid, project).await?),
                s,
                project,
            )),
            _ => Err(Error::bad("该项目不支持实时文件")),
        }
    }

    fn permit(&self) -> Result<SemaphorePermit<'_>> {
        static CLOUD_READS: Semaphore = Semaphore::const_new(8);
        match self {
            Self::Local(conn) => conn.peer.file_slots.try_acquire(),
            Self::Cloud(..) => CLOUD_READS.try_acquire(),
        }
        .map_err(|_| busy())
    }

    async fn call(&self, mut req: Value) -> Result<Value> {
        match self {
            Self::Local(conn) => {
                let grant = &conn.grant;
                req["grantVersion"] = grant["version"].clone();
                conn.peer.call(json!({
                    "type":"files","operationId":id(),"grantId":grant["grantId"],"filesRequest":req
                })).await.map_err(|e| file_error(&e.1,offline))
            }
            Self::Cloud(host, s, project) => {
                let mut response = host.browse(s, project, req).await?;
                if response["filesResult"].is_object() {
                    Ok(response["filesResult"].take())
                } else {
                    Err(file_error(
                        response["filesError"].as_str().unwrap_or_default(),
                        || Error::new(StatusCode::SERVICE_UNAVAILABLE, "云电脑文件暂不可用"),
                    ))
                }
            }
        }
    }
}

fn validate(list: Value) -> Result<Value> {
    let rows = list["files"].as_array().ok_or_else(invalid)?;
    if !list["truncated"].is_boolean()
        || rows.len() > 100
        || rows.iter().any(|row| {
            !row["path"].as_str().is_some_and(valid_path)
                || !row["modifiedAt"].is_u64()
                || !row["size"].is_u64()
        })
    {
        return Err(invalid());
    }
    Ok(list)
}

pub(crate) async fn list(s: &AppState, uid: &str, project: &Document) -> Result<Value> {
    let host = Host::connect(s, uid, project).await?;
    let _permit = host.permit()?;
    validate(host.call(json!({"op":"list"})).await?)
}

pub(crate) async fn read(
    s: &AppState,
    uid: &str,
    project: &Document,
    path: &str,
) -> Result<Vec<u8>> {
    if !valid_path(path) {
        return Err(Error::bad("文件路径无效"));
    }
    let host = Host::connect(s, uid, project).await?;
    let _permit = host.permit()?;
    // Complete within one execution lease. Return no partial preview on
    // disconnect, denial, or modification during a multi-frame transfer.
    tokio::time::timeout(Duration::from_secs(40), async {
        let mut bytes = Vec::new();
        let mut original = None;
        loop {
            let reply = host
                .call(json!({"op":"read","path":path,"offset":bytes.len()}))
                .await?;
            let size = reply["size"]
                .as_u64()
                .filter(|n| *n <= MAX_SIZE as u64)
                .ok_or_else(invalid)? as usize;
            let stamp = field(&reply, "stamp", 32)?;
            let (old_size, old_stamp) = original.get_or_insert_with(|| (size, stamp.to_owned()));
            if size != *old_size || stamp != old_stamp {
                return Err(changed());
            }
            let data = reply["data"].as_str().ok_or_else(invalid)?;
            let chunk = B64.decode(data).map_err(|_| invalid())?;
            if chunk.len() != (size - bytes.len()).min(CHUNK) {
                return Err(invalid());
            }
            bytes.extend_from_slice(&chunk);
            if bytes.len() == size {
                return Ok(bytes);
            }
        }
    })
    .await
    .map_err(|_| Error::new(StatusCode::GATEWAY_TIMEOUT, "文件读取超时"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_paths_and_malformed_device_responses() {
        let mut listing =
            json!({"files":[{"path":"/docs/测试.txt","size":0,"modifiedAt":1}],"truncated":false});
        assert!(validate(listing.clone()).is_ok());
        for name in [
            "", "/", "//tmp", "a", "/../a", "/a/./b", "/a/.env", "/a\\b", "/a:b", "/a\nb",
        ] {
            listing["files"][0]["path"] = json!(name);
            assert!(validate(listing.clone()).is_err(), "{name:?}");
        }
        assert!(validate(json!({"files":[{}],"truncated":false})).is_err());
        assert!(validate(json!({"files":[]})).is_err());
    }
}
