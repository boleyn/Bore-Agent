//! Browsing never takes the chat's stdio slot or seeds the local checkout.
//! Only metadata is enumerated. File bytes require an explicit path.
use super::*;
use std::{
    cmp::Reverse,
    collections::BTreeSet,
    fs::{File, Metadata},
    io::{Read, Seek, SeekFrom},
    time::UNIX_EPOCH,
};
use tokio::task::JoinSet;

type Reply = std::result::Result<Value, &'static str>;
const CHUNK: usize = 512 << 10;
const MAX_SIZE: u64 = 25 << 20;

#[derive(Default)]
pub(super) struct Requests(JoinSet<(Value, Reply)>);

fn root(scope: &Scope<'_>, frame: &Value) -> Result<PathBuf> {
    let id = identifier(frame, "grantId")?;
    let version = frame["filesRequest"]["grantVersion"]
        .as_u64()
        .context("invalid_version")?;
    scope.workdir(id, version)
}

impl Requests {
    pub fn dispatch(&mut self, scope: &Scope<'_>, frame: &Value) -> Option<Value> {
        let Ok(dir) = root(scope, frame) else {
            return Some(response(frame, "files", Err("grant_scope_mismatch")));
        };
        if self.0.len() >= 3 {
            return Some(response(frame, "files", Err("files_busy")));
        }
        let frame = frame.clone();
        self.0.spawn_blocking(move || {
            let result = browse(&dir, &frame["filesRequest"]);
            (frame, result)
        });
        None
    }

    pub async fn next(&mut self, scope: &Scope<'_>) -> Result<Value> {
        let Some(job) = self.0.join_next().await else {
            return std::future::pending().await;
        };
        let (frame, reply) = job?;
        // A grant can expire or be revoked while a blocking read is running.
        let reply = root(scope, &frame)
            .map_err(|_| "grant_scope_mismatch")
            .and(reply);
        Ok(response(&frame, "files", reply))
    }
}

// Both a paired CLI and a cloud worker must apply exactly the same policy.
pub(crate) fn browse(root: &Path, request: &Value) -> Reply {
    match request["op"].as_str() {
        Some("list") => Ok(recent(root)),
        Some("read") => read_chunk(root, request),
        _ => Err("files_invalid"),
    }
}

fn visible(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('.')
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    #[cfg(windows)]
    if name.ends_with([' ', '.']) {
        return false;
    }
    let name = name.to_ascii_lowercase();
    let stem = name.split('.').next().unwrap_or_default();
    !matches!(
        name.as_str(),
        "target"
            | "dist"
            | "build"
            | "out"
            | "coverage"
            | "vendor"
            | "node_modules"
            | "__pycache__"
            | "venv"
            | "bower_components"
            | "pods"
            | "deriveddata"
            | "workspace"
            | "skills"
            | "kubeconfig"
            | "known_hosts"
    ) && !matches!(
        stem,
        "id_rsa"
            | "id_dsa"
            | "id_ecdsa"
            | "id_ed25519"
            | "env"
            | "credentials"
            | "credential"
            | "secret"
            | "secrets"
            | "password"
            | "passwords"
            | "tokens"
            | "token"
    ) && !matches!(
        name.rsplit('.').next(),
        Some("pem" | "key" | "p12" | "pfx" | "jks" | "keystore" | "env" | "kdbx" | "tsbuildinfo")
    )
}

#[cfg(windows)]
fn is_reparse(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn modified(meta: &Metadata) -> Option<Duration> {
    Some(
        meta.modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default(),
    )
}

fn recent(root: &Path) -> Value {
    let mut latest = BTreeSet::new();
    let mut truncated = false;
    let mut entries = walkdir::WalkDir::new(root)
        .follow_root_links(false)
        .min_depth(1)
        .into_iter();
    let deadline = Instant::now() + Duration::from_secs(3);
    for i in 0..=30_000 {
        let Some(item) = entries.next() else { break };
        if i == 30_000 || Instant::now() >= deadline {
            truncated = true;
            break;
        }
        let Ok(item) = item else { continue };
        let skip = !item.file_name().to_str().is_some_and(visible) || item.depth() > 32;
        #[cfg(windows)]
        let skip = skip || !item.metadata().is_ok_and(|meta| !is_reparse(&meta));
        if skip {
            if item.file_type().is_dir() {
                entries.skip_current_dir();
            }
            continue;
        }
        if !item.file_type().is_file() {
            continue;
        }
        let Ok(meta) = item.metadata() else { continue };
        let Some(time) = modified(&meta) else {
            continue;
        };
        let Ok(path) = item.path().strip_prefix(root) else {
            continue;
        };
        let path = format!("/{}", path.to_string_lossy().replace('\\', "/"));
        if path.len() > 4096 {
            continue;
        }
        latest.insert((Reverse(time), path, meta.len()));
        if latest.len() > 100 {
            latest.pop_last();
            truncated = true;
        }
    }
    let files: Vec<_> = latest.into_iter().map(|(Reverse(time),path,size)|
        json!({"path":path,"size":size,"modifiedAt":time.as_millis()})).collect();
    json!({"files":files,"truncated":truncated})
}

fn open(root: &Path, path: &str) -> Result<File> {
    let rel = path.strip_prefix('/').context("invalid_path")?;
    ensure!(
        path.len() <= 4096 && rel.split('/').all(visible),
        "invalid_path"
    );
    #[cfg(unix)]
    {
        use std::{
            ffi::CString,
            os::fd::{AsRawFd, FromRawFd},
            os::unix::fs::OpenOptionsExt,
        };
        // Pin each directory as we descend so a concurrent symlink swap
        // cannot redirect the subsequent open outside the approved tree.
        let mut file = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(root)?;
        let mut parts = rel.split('/').peekable();
        while let Some(part) = parts.next() {
            let name = CString::new(part)?;
            let mut flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
            if parts.peek().is_some() {
                flags |= libc::O_DIRECTORY;
            }
            // SAFETY: file and name are live for openat. A successful call
            // returns a fresh descriptor which we transfer to File once.
            let fd = unsafe { libc::openat(file.as_raw_fd(), name.as_ptr(), flags) };
            ensure!(fd >= 0, "invalid_file");
            file = unsafe { File::from_raw_fd(fd) };
        }
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        // Windows canonical paths use the verbatim prefix. Append one
        // component at a time, never interpreting a URL path as a drive.
        let mut target = root.to_path_buf();
        for part in rel.split('/') {
            target.push(part);
            #[cfg(windows)]
            ensure!(!is_reparse(&target.symlink_metadata()?), "invalid_file");
        }
        let parent = target
            .parent()
            .and_then(Path::to_str)
            .context("invalid_path")?;
        scope::directory(root, parent)?;
        ensure!(
            target.symlink_metadata()?.is_file() && target.canonicalize()? == target,
            "invalid_file"
        );
        Ok(File::open(target)?)
    }
}

fn read_chunk(root: &Path, req: &Value) -> Reply {
    let path = req["path"].as_str().ok_or("files_invalid")?;
    let offset = req["offset"].as_u64().ok_or("files_invalid")?;
    let mut file = open(root, path).map_err(|_| "files_missing")?;
    let meta = file.metadata().map_err(|_| "files_missing")?;
    if !meta.is_file() {
        return Err("files_missing");
    }
    let size = meta.len();
    if size > MAX_SIZE {
        return Err("files_oversize");
    }
    let len = size
        .checked_sub(offset)
        .ok_or("files_changed")?
        .min(CHUNK as u64);
    let mut buf = vec![0; len as usize];
    file.seek(SeekFrom::Start(offset))
        .and_then(|_| file.read_exact(&mut buf))
        .map_err(|_| "files_changed")?;
    let stamp = modified(&meta).ok_or("files_missing")?;
    let after = file.metadata().map_err(|_| "files_missing")?;
    if after.len() != size || modified(&after) != Some(stamp) {
        return Err("files_changed");
    }
    Ok(json!({"size":size,"stamp":stamp.as_nanos().to_string(),"data":B64.encode(buf)}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn recent_is_bounded_and_sorted_by_last_modification() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        for i in 0..102 {
            let path = root.join(format!("{i}.txt"));
            File::create(path)?.set_modified(UNIX_EPOCH + Duration::from_secs(1000 + i))?;
        }
        let listing = recent(&root);
        assert_eq!(listing["truncated"], true);
        let files = listing["files"].as_array().unwrap();
        assert_eq!(files.len(), 100);
        assert_eq!(
            files[0],
            json!({"path":"/101.txt","size":0,"modifiedAt":1101000})
        );
        assert_eq!(files[99]["path"], "/2.txt");
        Ok(())
    }

    #[test]
    fn private_files_and_links_are_excluded_from_both_listing_and_direct_reads() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        fs::create_dir(root.join("docs"))?;
        fs::write(root.join("docs/可见.md"), "hello")?;
        for name in [
            ".env",
            "docs/.private",
            "docs/.git/HEAD",
            "node_modules/pkg/index.js",
            "dist/a",
            "target/app",
            "tsconfig.tsbuildinfo",
            "docs/test.PEM",
            "id_ed25519",
            "credentials.json",
            "secrets/tokens.txt",
        ] {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, "private")?;
            assert!(open(&root, &format!("/{name}")).is_err(), "{name:?}");
        }
        for name in [
            "/docs/../.env",
            "/../file",
            "//docs/可见.md",
            "/docs\\可见.md",
            "/a:b",
        ] {
            assert!(open(&root, name).is_err(), "{name:?}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("docs"), root.join("alias"))?;
            std::os::unix::fs::symlink(root.join(".env"), root.join("a.txt"))?;
            assert!(open(&root, "/alias/可见.md").is_err());
            assert!(open(&root, "/a.txt").is_err());
        }
        let result = recent(&root);
        assert_eq!(result["files"].as_array().unwrap().len(), 1);
        assert_eq!(result["files"][0]["path"], "/docs/可见.md");
        assert_eq!(result["truncated"], false);
        Ok(())
    }

    #[test]
    fn bounded_chunks_include_empty_final_and_oversize_cases() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let file = root.join("a.txt");
        let read = |offset| read_chunk(&root, &json!({"path":"/a.txt","offset":offset}));
        let handle = File::create(&file)?;
        assert_eq!(read(0).unwrap()["data"], "");
        fs::write(&file, vec![127; CHUNK + 1])?;
        let head = read(0).unwrap();
        assert_eq!(head["data"], B64.encode(vec![127; CHUNK]));
        assert_eq!(read(CHUNK).unwrap()["data"], B64.encode([127]));
        assert_eq!(read(CHUNK + 2), Err("files_changed"));
        handle.set_len(MAX_SIZE + 1)?;
        assert_eq!(read(0), Err("files_oversize"));
        Ok(())
    }
}
