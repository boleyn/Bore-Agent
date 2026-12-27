use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::{Duration, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};
use uuid::Uuid;
use walkdir::WalkDir;

#[derive(Clone)]
pub struct Workspace {
    pub root: PathBuf,
    pub home: Option<PathBuf>,
    pub allow_exec: bool,
}
const MAX_FILE: u64 = 25 * 1024 * 1024;
const MAX_TOTAL: usize = 100 * 1024 * 1024;

pub fn string<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().with_context(|| format!("missing {key}"))
}
fn rel(path: &Path, base: &Path) -> String {
    path.strip_prefix(base)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

impl Workspace {
    pub fn new(root: PathBuf, home: Option<PathBuf>, allow_exec: bool) -> Result<Self> {
        let root = root.canonicalize()?;
        ensure!(root.is_dir(), "invalid_root");
        let home = home.map(|dir| dir.canonicalize()).transpose()?;
        if let Some(dir) = &home {
            ensure!(root.starts_with(dir), "path_outside_root");
        }
        Ok(Self {
            root,
            home,
            allow_exec,
        })
    }

    // Cloud tools use real absolute paths, relative paths, and the original
    // /file spelling. Reject other projects instead of creating a shadow copy
    // such as <project>/home/user/projects/another/file.
    pub(crate) fn tool_relative<'a>(&self, input: &'a str) -> Result<&'a Path> {
        let path = Path::new(input);
        if let Some(home) = &self.home
            && path.is_absolute()
        {
            if let Ok(in_home) = path
                .strip_prefix(home)
                .or_else(|_| path.strip_prefix("/home/user"))
            {
                let project = self.root.strip_prefix(home)?;
                return in_home.strip_prefix(project).context("path_outside_root");
            }
            // An absolute system path must never silently become a project
            // write. Project folders with these names remain accessible via
            // relative paths, the full project path, or virtual filesystem RPC.
            const SYSTEM_ROOTS: &[&str] = &[
                "bin",
                "boot",
                "dev",
                "etc",
                "home",
                "lib",
                "lib32",
                "lib64",
                "libx32",
                "media",
                "mnt",
                "opt",
                "proc",
                "root",
                "run",
                "sbin",
                "srv",
                "sys",
                "tmp",
                "usr",
                "var",
                "workspace",
            ];
            let first = path
                .components()
                .nth(1)
                .and_then(|c| c.as_os_str().to_str());
            ensure!(
                !first.is_some_and(|name| SYSTEM_ROOTS.contains(&name)),
                "path_outside_root"
            );
        }
        Ok(Path::new(input.trim_start_matches('/')))
    }

    pub fn resolve(&self, path: &str) -> Result<PathBuf> {
        let clean = path.replace('\\', "/");
        self.checked_path(self.tool_relative(&clean)?)
    }

    // Snapshot paths and filesystem RPC always use the project namespace.
    fn resolve_virtual(&self, path: &str) -> Result<PathBuf> {
        let clean = path.replace('\\', "/");
        self.checked_path(Path::new(clean.trim_start_matches('/')))
    }

    fn checked_path(&self, relative: &Path) -> Result<PathBuf> {
        let mut full = self.root.clone();
        if self.home.is_some() {
            ensure!(full.canonicalize()? == full, "path_outside_root");
        }
        for segment in relative.components() {
            let Component::Normal(name) = segment else {
                if segment == Component::CurDir {
                    continue;
                }
                bail!("path_outside_root")
            };
            if name == ".hermes" && self.home.as_ref() == Some(&full) {
                bail!("reserved_profile");
            }
            full.push(name);
            match full.symlink_metadata() {
                Ok(m) => ensure!(!m.is_symlink(), "path_outside_root"),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(full)
    }
    pub fn write(&self, path: &str, bytes: &[u8]) -> Result<()> {
        self.write_file(&self.resolve(path)?, bytes)
    }
    fn write_file(&self, full: &Path, bytes: &[u8]) -> Result<()> {
        ensure!(
            full != self.root && bytes.len() <= MAX_FILE as usize,
            "bad_file"
        );
        fs::create_dir_all(full.parent().unwrap())?;
        fs::write(full, bytes)?;
        Ok(())
    }
    // Keep model-facing cloud paths round-trippable through the file tools
    // and Bash. Manifests, RPC, and changedPaths keep virtual /file paths.
    pub(crate) fn display_path(&self, virtual_path: &str) -> String {
        if self.home.is_some() {
            format!("{}{virtual_path}", self.root.display())
        } else {
            virtual_path.to_owned()
        }
    }
    pub fn archive(&self, bytes: &[u8], ext: &str) -> Result<String> {
        let path = format!("/.aistudio/context/exec-{}.{}.txt", Uuid::new_v4(), ext);
        self.write(&path, bytes)?;
        Ok(self.display_path(&path))
    }
    pub fn read(&self, path: &Path) -> Result<Vec<u8>> {
        let meta = path.metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= MAX_FILE,
            "invalid_or_oversize_file"
        );
        Ok(fs::read(path)?)
    }
    pub fn seed(&self, files: &Value, overwrite: bool) -> Result<()> {
        let files = files.as_array().context("expected files")?;
        ensure!(files.len() <= 5000, "snapshot_file_limit");
        let mut total = 0;
        for file in files {
            let name = string(file, "path")?;
            let path = self.resolve_virtual(name)?;
            if !overwrite && path.exists() {
                continue;
            }
            let bytes = B64.decode(string(file, "contentBase64")?)?;
            total += bytes.len();
            ensure!(total <= MAX_TOTAL, "snapshot_size_limit");
            self.write_file(&path, &bytes)?;
            #[cfg(unix)]
            if let Some(mode) = file["mode"].as_u64() {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(mode as u32 & 0o777))?;
            }
        }
        Ok(())
    }
    pub fn entries(&self, base: &Path) -> Result<Vec<Value>> {
        let mut out = vec![];
        for item in fs::read_dir(base)? {
            let item = item?;
            let t = item.file_type()?;
            if t.is_file() || t.is_dir() {
                out.push(json!({"name":item.file_name().to_string_lossy(),"type":if t.is_dir(){"directory"}else{"file"},"path":format!("/{}",rel(&item.path(),&self.root))}));
            }
        }
        Ok(out)
    }
    pub fn walk(&self, base: &Path, hidden: bool) -> impl Iterator<Item = PathBuf> {
        WalkDir::new(base)
            .follow_links(false)
            .into_iter()
            .filter_entry(move |e| {
                if e.depth() == 0 {
                    return true;
                }
                let n = e.file_name().to_string_lossy();
                // A cloud home can also be snapshotted by the legacy /exec
                // path. Never project Hermes profiles or session DBs into it.
                if self.home.is_some() && n == ".hermes" {
                    return false;
                }
                !matches!(
                    n.as_ref(),
                    ".git"
                        | "node_modules"
                        | "__pycache__"
                        | ".next"
                        | ".cache"
                        | ".config"
                        | ".state"
                        | ".tmp"
                        | ".npm"
                        | ".aistudio-home"
                ) && (hidden
                    || !(n.starts_with('.')
                        || e.depth() == 1 && matches!(n.as_ref(), "skills" | "workspace")))
            })
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
            .map(|e| e.into_path())
    }
    pub fn snapshot(&self, manifest: bool) -> Result<Value> {
        let mut files = vec![];
        let mut total = 0;
        for path in self.walk(&self.root, !manifest) {
            let name = rel(&path, &self.root);
            if manifest && path.metadata()?.len() > 2097152 {
                continue;
            }
            if !manifest
                && name.starts_with(".aistudio/")
                && !name.starts_with(".aistudio/context/")
                && !name.starts_with(".aistudio/skills/")
            {
                continue;
            }
            let bytes = self.read(&path)?;
            total += bytes.len();
            if manifest && (files.len() >= 2000 || total > 32 * 1024 * 1024) {
                return Ok(json!({"files":[],"truncated":true}));
            }
            ensure!(
                files.len() < 5000 && total <= MAX_TOTAL,
                "snapshot_size_limit"
            );
            if manifest {
                files.push(json!({"path":format!("/{name}"),"hash":format!("{:x}",Sha256::digest(&bytes))}));
            } else {
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    path.metadata()?.permissions().mode() & 0o777
                };
                #[cfg(not(unix))]
                let mode = 0o644;
                files.push(json!({"path":name,"contentBase64":B64.encode(bytes),"mode":mode}));
            }
        }
        Ok(json!({"files":files}))
    }
    pub fn fs_rpc(&self, v: &Value) -> Result<Value> {
        let name = v["path"].as_str().unwrap_or("/");
        let path = self.resolve_virtual(name)?;
        Ok(match string(v, "op")? {
            "manifest" => self.snapshot(true)?,
            "dump" => {
                ensure!(self.home.is_some(), "cloud_only");
                self.snapshot(false)?
            }
            "seed" => {
                self.seed(&v["files"], false)?;
                if let Some(files) = v.get("runtime") {
                    if let Some(home) = &self.home {
                        let global = Workspace::new(home.clone(), Some(home.clone()), false)?;
                        global.seed(files, true)?;
                    } else {
                        self.seed(files, false)?;
                    }
                }
                if self.home.is_some() {
                    json!({"runtime":"hermes","projectRoot":self.root})
                } else {
                    json!({})
                }
            }
            "read" => json!({"contentBase64":B64.encode(self.read(&path)?)}),
            "write" => {
                self.write_file(&path, &B64.decode(string(v, "contentBase64")?)?)?;
                json!({})
            }
            "stat" => match path.metadata() {
                Ok(m) => {
                    json!({"exists":true,"type":if m.is_dir(){"directory"}else{"file"},"size":m.len(),"mtimeMs":m.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis()})
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => json!({"exists":false}),
                Err(e) => return Err(e.into()),
            },
            "readdir" => json!({"entries":self.entries(&path)?}),
            "mkdir" => {
                fs::create_dir_all(path)?;
                json!({})
            }
            "remove" => {
                ensure!(path != self.root, "cannot_remove_root");
                if path.is_dir() {
                    fs::remove_dir_all(path)?
                } else if path.exists() {
                    fs::remove_file(path)?
                };
                json!({})
            }
            _ => bail!("unknown_op"),
        })
    }
    pub(crate) fn set_shell_home(proc: &mut Command, home: &Path) -> Result<()> {
        proc.env("HOME", home).env("SANDBOX_WORKSPACE_ROOT", home);
        for (k, n) in [
            ("TMPDIR", ".tmp"),
            ("XDG_CACHE_HOME", ".cache"),
            ("XDG_STATE_HOME", ".state"),
            ("XDG_CONFIG_HOME", ".config"),
        ] {
            fs::create_dir_all(home.join(n))?;
            proc.env(k, home.join(n));
        }
        Ok(())
    }
    pub async fn exec(&self, v: &Value) -> Result<Value> {
        ensure!(self.allow_exec, "exec_disabled");
        let cwd = self.resolve(v["cwd"].as_str().unwrap_or("/"))?;
        let mut command = string(v, "command")?.to_owned();
        let timeout = v["timeoutMs"]
            .as_u64()
            .or_else(|| v["timeout"].as_u64())
            .unwrap_or(120000)
            .clamp(1000, 600000);
        #[cfg(unix)]
        let mut proc = Command::new("/bin/bash");
        #[cfg(windows)]
        let mut proc = Command::new("powershell.exe");
        for k in [
            "AISTUDIO_CONNECTOR_TOKEN",
            "BORE_HOST_MCP_CONFIG",
            "BORE_MODEL_BASE_URL",
            "BORE_MODEL_NAME",
            "BORE_MODEL_KEY",
            "OPENAI_API_KEY",
            "CHAT_API_KEY",
            "FASTGPT_EXEC_TOKEN",
            "AGENT_SANDBOX_EXEC_TOKEN",
        ] {
            proc.env_remove(k);
        }
        if let Some(home) = &self.home {
            static PATHS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                regex::Regex::new(r#"(^|[\s'"=:(,\[])/([.]files|skills|[.]aistudio)\b"#).unwrap()
            });
            command = PATHS
                .replace_all(&command, |caps: &regex::Captures| {
                    let base = if &caps[2] == "skills" {
                        home
                    } else {
                        &self.root
                    };
                    format!("{}{}/{}", &caps[1], base.display(), &caps[2])
                })
                .to_string();
            Self::set_shell_home(&mut proc, home)?;
        }
        #[cfg(unix)]
        proc.process_group(0).args(["-c", &command]);
        #[cfg(windows)]
        proc.args(["-NoProfile", "-NonInteractive", "-Command", &command]);
        let mut child = proc
            .kill_on_drop(true)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        #[cfg(unix)]
        let _group = Group(child.id().context("missing_pid")? as i32);
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let work = async { tokio::try_join!(capture(stdout), capture(stderr), child.wait()) };
        let Ok(res) = tokio::time::timeout(Duration::from_millis(timeout), work).await else {
            return Ok(json!({"code":124,"stdout":"","stderr":"Command timed out"}));
        };
        let (out, err, status) = res?;
        let preview = |data: Vec<u8>, ext: &str| -> Result<String> {
            let mut text = String::from_utf8_lossy(&data[..data.len().min(6000)]).to_string();
            if data.len() > 6000 {
                let p = self.archive(&data, ext)?;
                text += &format!("\n[Full output: {p}; {} bytes]", data.len())
            }
            Ok(text)
        };
        Ok(
            json!({"code":status.code().unwrap_or(1),"stdout":preview(out,"stdout")?,"stderr":preview(err,"stderr")?}),
        )
    }
}
async fn capture(r: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut data = vec![];
    r.take(16777217).read_to_end(&mut data).await?;
    if data.len() > 16777216 {
        return Err(io::Error::other("Command output limit exceeded"));
    }
    Ok(data)
}
#[cfg(unix)]
pub(crate) struct Group(pub(crate) i32);
#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        // Child was launched as a new process group. Reap descendants on cancel and timeout too.
        unsafe {
            libc::kill(-self.0, libc::SIGKILL);
        }
    }
}
