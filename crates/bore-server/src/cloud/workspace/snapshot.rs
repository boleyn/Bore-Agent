//! Mirror only this project's namespace. The worker volume is authoritative;
//! the mirror is for cold starts and for other workspace clients.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde_json::Map;
use sha2::{Digest, Sha256};
use std::{fs, path::Path, sync::LazyLock};

#[derive(Clone)]
pub(super) struct Mirror {
    root: PathBuf,
    backup: Option<Key>,
}
type Entries = BTreeMap<String, File>;
pub(super) struct File {
    bytes: Bytes,
    mode: Option<u32>,
}
#[derive(Default)]
struct Snapshot {
    files: Entries,
    size: usize,
}
fn limit(name: &str, default: usize) -> usize {
    env::var(name)
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}
fn valid(name: &str) -> bool {
    !name.contains(['\0', '\\']) && name.split('/').all(valid_dir)
}
fn managed(name: &str) -> bool {
    !name.split('/').any(|part| {
        matches!(
            part,
            ".git"
                | ".tmp"
                | ".cache"
                | ".state"
                | ".config"
                | ".npm"
                | ".aistudio-home"
                | ".hermes"
                | "node_modules"
                | "__pycache__"
                | ".next"
        )
    }) && (!name.starts_with(".aistudio/")
        || name.starts_with(".aistudio/context/")
        || name.starts_with(".aistudio/skills/"))
}
fn visible(name: &str) -> bool {
    !name.split('/').next().is_some_and(|first| {
        first.eq_ignore_ascii_case("skills") || first.eq_ignore_ascii_case("workspace")
    }) && !name
        .split('/')
        .any(|part| part.starts_with('.') || matches!(part, "node_modules" | "__pycache__"))
}
fn persistent(name: &str) -> bool {
    static CONTEXT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"^\.aistudio/context/(?:[a-f0-9]{64}|exec-[a-f0-9-]+\.(?:stdout|stderr))\.txt$",
        )
        .unwrap()
    });
    !name.split('/').any(|p| p.starts_with('.')) || CONTEXT.is_match(name)
}
impl Snapshot {
    fn add(&mut self, name: &str, bytes: Bytes, mode: Option<u32>) -> Result<(), Error> {
        if !valid(name) {
            return Err(Error::bad("无效的快照路径"));
        }
        if !managed(name) {
            return Ok(());
        }
        if let Some(previous) = self.files.get(name) {
            self.size -= previous.bytes.len();
        }
        self.size += bytes.len();
        if bytes.len() > limit("AGENT_SANDBOX_SYNC_MAX_FILE_BYTES", 25 << 20)
            || self.size > limit("AGENT_SANDBOX_SYNC_MAX_TOTAL_BYTES", 100 << 20)
            || (!self.files.contains_key(name)
                && self.files.len() >= limit("AGENT_SANDBOX_SYNC_MAX_FILES", 5000))
        {
            return Err(Error::bad("项目快照超出限制"));
        }
        self.files.insert(name.into(), File { bytes, mode });
        Ok(())
    }
}

fn code_bytes(code: &str) -> Bytes {
    if let Some((_, raw)) = code
        .trim()
        .strip_prefix("data:")
        .and_then(|s| s.split_once(";base64,"))
        && let Ok(bytes) = B64.decode(raw)
    {
        return bytes.into();
    }
    Bytes::copy_from_slice(code.as_bytes())
}
pub(super) fn decode(response: &Value) -> Result<Entries, Error> {
    if response["truncated"] == true {
        return Err(Error::bad("快照被截断"));
    }
    let mut result = Snapshot::default();
    for file in response["files"].as_array().ok_or_else(disconnected)? {
        let name = param(file, "path")?;
        if result.files.contains_key(name) || !managed(name) {
            return Err(Error::bad("无效的云电脑文件快照"));
        }
        let content = file["contentBase64"].as_str().ok_or_else(disconnected)?;
        let bytes = B64.decode(content).map_err(Error::internal)?;
        result.add(
            name,
            bytes.into(),
            file["mode"].as_u64().map(|v| (v & 0o777) as u32),
        )?;
    }
    Ok(result.files)
}
fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
pub(super) fn export(snapshot: &Entries, before: &Manifest) -> (Manifest, Map<String, Value>) {
    let mut outputs = Map::new();
    let mut hashes = Manifest::new();
    let mut total = 0;
    for (name, file) in snapshot {
        let bytes = &file.bytes;
        if hashes.len() >= 2000 || total >= 32 << 20 {
            break;
        }
        if !visible(name) || bytes.len() > 2 << 20 || total + bytes.len() > 32 << 20 {
            continue;
        }
        total += bytes.len();
        let path = format!("/{name}");
        let hash = digest(bytes);
        if before.get(&path) != Some(&hash) {
            outputs.insert(path.clone(), json!({"code":encode_file(bytes)}));
        }
        hashes.insert(path, hash);
    }
    (hashes, outputs)
}

impl Mirror {
    pub fn new(s: &AppState, uid: &str, directory: &str) -> Result<Self, Error> {
        if !valid_dir(uid) || !valid_dir(directory) {
            return Err(Error::bad("无效的工作区"));
        }
        let relative = format!("user-{uid}/projects/{directory}");
        let enabled = match env::var("AGENT_SANDBOX_S3_ENABLED")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "false" | "no" | "0" => false,
            "true" | "yes" | "1" => true,
            _ => [
                "STORAGE_ACCESS_KEY_ID",
                "STORAGE_SECRET_ACCESS_KEY",
                "STORAGE_PRIVATE_BUCKET",
            ]
            .iter()
            .all(|name| env::var(name).is_ok_and(|v| !v.trim().is_empty())),
        };
        let backup = if enabled {
            let prefix = env::var("AGENT_SANDBOX_S3_PREFIX").unwrap_or_default();
            let prefix = prefix.trim().trim_matches('/');
            let prefix = if prefix.is_empty() {
                "agent_sandbox_workspaces"
            } else {
                prefix
            };
            Some(
                Key::parse(format!("{prefix}/user-{uid}/files/projects/{directory}"))
                    .map_err(Error::internal)?,
            )
        } else {
            None
        };
        Ok(Self {
            root: s.root.join(".aistudio/sandboxes").join(relative),
            backup,
        })
    }
    pub async fn seed(&self, project: Value) -> Result<(Value, Manifest), Error> {
        let root = self.root.clone();
        let (mut snapshot, hydrated, hashes) = tokio::task::spawn_blocking(move || {
            let mut snapshot = Snapshot::default();
            for (name, file) in project.as_object().ok_or_else(Error::missing)? {
                let bytes = code_bytes(file["code"].as_str().unwrap_or_default());
                snapshot.add(name.trim_start_matches('/'), bytes, None)?;
            }
            let hashes = snapshot
                .files
                .iter()
                .filter(|(name, f)| visible(name) && f.bytes.len() <= 2 << 20)
                .map(|(name, f)| (format!("/{name}"), digest(&f.bytes)))
                .collect();
            check_root(&root)?;
            for (name, entry) in local_files(&root)? {
                let bytes = fs::read(&entry)?;
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    Some(entry.metadata()?.permissions().mode() & 0o777)
                };
                #[cfg(not(unix))]
                let mode = None;
                snapshot.add(&name, bytes.into(), mode)?;
            }
            let hydrated = root
                .ancestors()
                .nth(2)
                .is_some_and(|dir| dir.join(".hydrated").is_file());
            Ok::<_, Error>((snapshot, hydrated, hashes))
        })
        .await
        .map_err(Error::internal)??;
        if !hydrated && let Some(root) = &self.backup {
            let store = storage::store(false)?;
            let mut list = store.list(Some(root));
            let prefix = format!("{root}/");
            while let Some(object) = list.try_next().await? {
                let Some(name) = object.location.as_ref().strip_prefix(&prefix) else {
                    continue;
                };
                if !persistent(name) || !valid(name) || !managed(name) {
                    continue;
                }
                let bytes = store.get(&object.location).await?.bytes().await?;
                snapshot.add(name, bytes, None)?;
            }
        }
        let mut entries = Vec::with_capacity(snapshot.files.len());
        for (name, file) in snapshot.files {
            let mut data = json!({"path":name,"contentBase64":B64.encode(file.bytes)});
            if let Some(mode) = file.mode {
                data["mode"] = json!(mode);
            }
            entries.push(data);
        }
        Ok((Value::Array(entries), hashes))
    }
    pub async fn persist(&self, files: &Entries) -> Result<(), Error> {
        let root = self.root.clone();
        let local: Vec<_> = files
            .iter()
            .map(|(name, f)| (name.clone(), f.bytes.clone(), f.mode))
            .collect();
        tokio::task::spawn_blocking(move || write_local(&root, local))
            .await
            .map_err(Error::internal)??;
        let Some(root) = &self.backup else {
            return Ok(());
        };
        let store = storage::store(false)?;
        let mut stale = store
            .list(Some(root))
            .map_ok(|m| m.location)
            .try_collect::<HashSet<_>>()
            .await?;
        for (name, file) in files {
            if !persistent(name) {
                continue;
            }
            let key = Key::parse(format!("{root}/{name}")).map_err(Error::internal)?;
            store.put(&key, file.bytes.clone().into()).await?;
            stale.remove(&key);
        }
        for key in stale {
            store.delete(&key).await?;
        }
        Ok(())
    }
}

fn check_root(root: &Path) -> Result<(), Error> {
    for part in root.ancestors().take(5) {
        match part.symlink_metadata() {
            Ok(info) if !info.file_type().is_dir() => return Err(Error::bad("无效的镜像路径")),
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok(())
}
fn local_files(root: &Path) -> Result<BTreeMap<String, PathBuf>, Error> {
    let mut result = BTreeMap::new();
    if !root.try_exists()? {
        return Ok(result);
    }
    for entry in walkdir::WalkDir::new(root)
        .follow_root_links(false)
        .min_depth(1)
    {
        let entry = entry.map_err(Error::internal)?;
        if entry.file_type().is_symlink() {
            return Err(Error::bad("镜像目录不支持符号链接"));
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry
            .path()
            .strip_prefix(root)
            .map_err(Error::internal)?
            .to_str()
            .ok_or_else(disconnected)?
            .replace(std::path::MAIN_SEPARATOR, "/");
        if managed(&name) {
            result.insert(name, entry.into_path());
        }
    }
    Ok(result)
}
fn write_local(root: &Path, files: Vec<(String, Bytes, Option<u32>)>) -> Result<(), Error> {
    check_root(root)?;
    let previous = local_files(root)?;
    let wanted: HashSet<_> = files.iter().map(|(n, _, _)| n.as_str()).collect();
    // Remove only tracked files and empty directories, allowing a file to
    // become a directory or the reverse. Unmanaged paths are never recursed.
    for (name, path) in previous {
        if wanted.contains(name.as_str()) {
            continue;
        }
        fs::remove_file(&path)?;
        for parent in path.ancestors().skip(1) {
            if parent == root || fs::remove_dir(parent).is_err() {
                break;
            }
        }
    }
    fs::create_dir_all(root)?;
    for (name, bytes, mode) in files {
        let path = root.join(&name);
        if path.is_dir() {
            fs::remove_dir(&path)?;
        }
        let parent = path.parent().ok_or_else(disconnected)?;
        fs::create_dir_all(parent)?;
        let tmp = parent.join(format!(".{}.tmp", Uuid::new_v4()));
        let save = || -> Result<(), Error> {
            use std::io::Write;
            let mut output = fs::File::create_new(&tmp)?;
            output.write_all(&bytes)?;
            #[cfg(unix)]
            if let Some(mode) = mode {
                use std::os::unix::fs::PermissionsExt;
                output.set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
            }
            drop(output);
            fs::rename(&tmp, &path)?;
            Ok(())
        };
        if let Err(e) = save() {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mirror(root: &Path) -> Mirror {
        Mirror {
            root: root.join("sandboxes/user-abc/projects/测试"),
            backup: None,
        }
    }
    #[test]
    fn reject_partial_unsafe_or_duplicate_snapshots() {
        for name in [
            "",
            "/root",
            "x/../y",
            "a//b",
            "x\\y",
            "sub/.hermes/session",
            "a/.git/index",
            ".aistudio/token",
        ] {
            assert!(
                decode(&json!({"files":[{"path":name,"contentBase64":""}]})).is_err(),
                "{name}"
            );
        }
        let file = json!({"path":"a","contentBase64":""});
        assert!(decode(&json!({"truncated":true,"files":[]})).is_err());
        assert!(decode(&json!({"files":[file,file]})).is_err());
    }

    #[tokio::test]
    async fn mirror_tracks_file_directory_changes_and_preserves_binary_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let mirror = mirror(dir.path());
        let mut files = Snapshot::default();
        for name in ["file", "dir/子文件", ".env", "skills/fixture"] {
            files
                .add(name, Bytes::from_static(&[0, 255]), Some(0o644))
                .unwrap();
        }
        mirror.persist(&files.files).await.unwrap();
        let (hashes, delta) = export(&files.files, &Manifest::new());
        assert_eq!(delta.len(), 2);
        assert_eq!(
            delta["/file"]["code"],
            "data:application/octet-stream;base64,AP8="
        );
        assert!(export(&files.files, &hashes).1.is_empty());
        let (seed, base) = mirror.seed(Value::Object(delta)).await.unwrap();
        assert_eq!(base, hashes);
        assert_eq!(
            decode(&json!({"files":seed})).unwrap()["file"]
                .bytes
                .as_ref(),
            &[0, 255]
        );
        let mut after = Snapshot::default();
        after.add("file/child", Bytes::new(), None).unwrap();
        after
            .add("dir", Bytes::from_static(b"restored"), None)
            .unwrap();
        mirror.persist(&after.files).await.unwrap();
        assert!(mirror.root.join("file/child").is_file());
        assert_eq!(fs::read(mirror.root.join("dir")).unwrap(), b"restored");
        for bytes in [
            b"data:text/plain;base64,YQ==".as_slice(),
            "测试".as_bytes(),
            &[0, 255],
            b"",
        ] {
            assert_eq!(code_bytes(&encode_file(bytes)).as_ref(), bytes);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinks_cannot_read_or_replace_unrelated_files() {
        let dir = tempfile::tempdir().unwrap();
        let mirror = mirror(dir.path());
        fs::create_dir_all(&mirror.root).unwrap();
        std::os::unix::fs::symlink(dir.path(), mirror.root.join("link")).unwrap();
        assert!(mirror.seed(json!({})).await.is_err());
        assert!(mirror.persist(&Entries::new()).await.is_err());
    }
}
