use super::*;
use serde_json::Map;
use sha2::{Digest, Sha256};

const FILE_MAX: usize = 2 << 20;
const EXPORT_MAX: usize = 32 << 20;
const MAX_COUNT: usize = 2000;
type Fingerprints = HashMap<String, [u8; 32]>;

pub(super) struct Inputs {
    project: Fingerprints,
    overlay: Fingerprints,
}

pub(super) fn path(raw: &str) -> Result<String, Error> {
    let normalized = raw.replace('\\', "/");
    let mut out = String::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains('\0') {
            return Err(Error::bad("invalid_workspace_path"));
        }
        out.push('/');
        out.push_str(part);
    }
    if out.is_empty() {
        out.push('/');
    }
    Ok(out)
}

fn visible(name: &str) -> bool {
    let name = name.trim_start_matches('/');
    let first = name.split('/').next().unwrap_or_default();
    !name.is_empty()
        && !first.eq_ignore_ascii_case("skills")
        && !first.eq_ignore_ascii_case("workspace")
        && !name
            .split('/')
            .any(|part| part.starts_with('.') || matches!(part, "node_modules" | "__pycache__"))
}

fn file_bytes(file: &Value) -> std::borrow::Cow<'_, [u8]> {
    let code = file["code"].as_str().unwrap_or_default();
    if let Some((_, data)) = code
        .trim()
        .strip_prefix("data:")
        .and_then(|s| s.split_once(";base64,"))
        && let Ok(raw) = B64.decode(data)
    {
        return raw.into();
    }
    code.as_bytes().into()
}

// Pass the current attachment mirror to the paired device without copying
// unrelated cloud files into the desktop directory. Seed never overwrites.
pub(super) fn uploads(project: &Value) -> Result<Value, Error> {
    let mut entries = vec![];
    for (name, file) in project.as_object().into_iter().flatten() {
        let name = path(name)?;
        if name.starts_with("/.files/") {
            entries.push(json!({"path":name,"contentBase64":B64.encode(file_bytes(file))}));
        }
    }
    Ok(Value::Array(entries))
}

fn virtual_path(root: &str, name: &str) -> Result<String, Error> {
    let name = path(name)?;
    if root != "/" && name.starts_with("/home/user/projects/") {
        if name == root {
            return Ok("/".into());
        }
        return name
            .strip_prefix(root)
            .filter(|suffix| suffix.starts_with('/'))
            .map(str::to_owned)
            .ok_or_else(Error::forbidden);
    }
    Ok(name)
}

impl Inputs {
    pub(super) fn prepare(project: &Value, system: &Value) -> Result<(Self, Vec<Value>), Error> {
        let mut inputs = Self {
            project: HashMap::new(),
            overlay: HashMap::new(),
        };
        for (name, file) in project.as_object().into_iter().flatten() {
            inputs
                .project
                .insert(path(name)?, Sha256::digest(file_bytes(file)).into());
        }
        let mut runtime = Vec::new();
        for (name, file) in system.as_object().into_iter().flatten() {
            let name = path(name)?;
            if inputs.project.contains_key(&name) {
                continue;
            }
            let data = file_bytes(file);
            inputs
                .overlay
                .insert(name.clone(), Sha256::digest(&data).into());
            runtime.push(json!({"path":name,"contentBase64":B64.encode(data)}));
        }
        Ok((inputs, runtime))
    }

    fn eligible(&self, name: &str) -> bool {
        visible(name) || self.project.contains_key(name)
    }

    fn changed(&self, name: &str, file: &Value) -> bool {
        if !self.eligible(name) {
            return false;
        }
        let hash: [u8; 32] = Sha256::digest(file_bytes(file)).into();
        self.project.get(name).or_else(|| self.overlay.get(name)) != Some(&hash)
    }
}

pub(super) async fn manifest(host: &Host) -> Result<Option<HashMap<String, String>>, Error> {
    let data = host.rpc(json!({"op":"manifest"})).await?;
    if data["truncated"] == true {
        return Ok(None);
    }
    let mut result = HashMap::new();
    for item in data["files"]
        .as_array()
        .ok_or_else(|| Error::bad("invalid_manifest"))?
    {
        result.insert(path(param(item, "path")?)?, param(item, "hash")?.to_owned());
    }
    Ok(Some(result))
}

impl Workspace {
    pub async fn read(&self, name: &str) -> Result<Vec<u8>, Error> {
        let reply = self
            .rpc(json!({"op":"read","path":virtual_path(&self.root,name)?}))
            .await?;
        let raw = reply["contentBase64"]
            .as_str()
            .ok_or_else(|| Error::bad("invalid_workspace_file"))?;
        B64.decode(raw)
            .map_err(|_| Error::bad("invalid_workspace_file"))
    }

    pub async fn write(&self, name: &str, bytes: &[u8]) -> Result<(), Error> {
        self.rpc(json!({"op":"write","path":virtual_path(&self.root,name)?,"contentBase64":B64.encode(bytes)}))
            .await?;
        Ok(())
    }

    pub async fn list(&self, name: &str) -> Result<Vec<Value>, Error> {
        let mut reply = self
            .rpc(json!({"op":"readdir","path":virtual_path(&self.root,name)?}))
            .await?;
        match reply["entries"].take() {
            Value::Array(entries) => Ok(entries),
            _ => Err(Error::bad("invalid_workspace_entries")),
        }
    }

    async fn selected(
        &self,
        paths: impl Iterator<Item = String>,
    ) -> Result<Map<String, Value>, Error> {
        let mut output = Map::new();
        let mut total = 0;
        for name in paths.take(MAX_COUNT) {
            let Ok(name) = virtual_path(&self.root, &name) else {
                continue;
            };
            if !self.initial.eligible(&name) || output.contains_key(&name) {
                continue;
            }
            // A following command may already have removed or moved a file.
            let Ok(meta) = self.rpc(json!({"op":"stat","path":name})).await else {
                continue;
            };
            if meta["type"] != "file" || meta["size"].as_u64().is_none_or(|n| n > FILE_MAX as u64) {
                continue;
            }
            let Ok(bytes) = self.read(&name).await else {
                continue;
            };
            if bytes.len() > FILE_MAX || total + bytes.len() > EXPORT_MAX {
                continue;
            }
            total += bytes.len();
            output.insert(name, json!({"code":cloud::encode_file(&bytes)}));
        }
        Ok(output)
    }

    /// An explicit path list streams tool edits. The final call archives the
    /// project and filters unchanged inputs and bundled files.
    pub async fn changes(&self, paths: Option<&Value>) -> Result<Value, Error> {
        if let Some(paths) = paths {
            let rows = paths
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned);
            return Ok(Value::Object(self.selected(rows).await?));
        }
        let mut files = if self.cloud {
            let mut snapshot = self.rpc(json!({"op":"dump"})).await?;
            let Value::Object(files) = snapshot["files"].take() else {
                return Err(Error::bad("invalid_workspace_snapshot"));
            };
            files
        } else if let Some(before) = &self.desktop_manifest
            && let Some(after) = manifest(&self.host).await?
        {
            let paths = after
                .into_iter()
                .filter_map(|(name, hash)| (before.get(&name) != Some(&hash)).then_some(name));
            self.selected(paths).await?
        } else {
            // Never infer deletions or new files from an incomplete index.
            Map::new()
        };
        // The regular snapshot excludes the runtime skill tree. Explicit
        // project skills can still be edited by a command outside a file tool.
        let skills = self
            .initial
            .project
            .keys()
            .filter(|name| name.starts_with("/skills/"))
            .cloned();
        files.extend(self.selected(skills).await?);
        files.retain(|name, file| self.initial.changed(name, file));
        Ok(Value::Object(files))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_seed_only_receives_attachments_and_real_paths_are_project_bound() {
        let files = json!({"/src/main.rs":{"code":"ignored"},"/.files/sample":{"code":"data:application/pdf;base64,AP8="}});
        assert_eq!(
            uploads(&files).unwrap(),
            json!([{"path":"/.files/sample","contentBase64":"AP8="}])
        );
        let root = "/home/user/projects/项目";
        assert_eq!(
            virtual_path(root, &format!("{root}/check.txt")).unwrap(),
            "/check.txt"
        );
        assert!(virtual_path(root, &format!("{root}-2/check.txt")).is_err());
        assert!(virtual_path(root, &format!("{root}/../other")).is_err());
    }
    #[test]
    fn inputs_override_runtime_files_and_filter_unchanged_binary_and_private_paths() {
        let project = json!({"skills/custom/SKILL.md":{"code":"mine"},"/input.png":{"code":"data:image/png;base64,AP8="}});
        let runtime =
            json!({"/skills/custom/SKILL.md":{"code":"built-in"},"/notes.txt":{"code":"abc"}});
        let (inputs, overlay) = Inputs::prepare(&project, &runtime).unwrap();
        assert_eq!(
            overlay,
            json!([{"path":"/notes.txt","contentBase64":"YWJj"}])
                .as_array()
                .unwrap()
                .clone()
        );
        assert!(!inputs.changed(
            "/input.png",
            &json!({"code":"data:application/octet-stream;base64,AP8="})
        ));
        assert!(!inputs.changed("/notes.txt", &json!({"code":"abc"})));
        assert!(inputs.changed("/skills/custom/SKILL.md", &json!({"code":"edited"})));
        assert!(inputs.changed("/generated.md", &json!({"code":"file"})));
        for private in [
            "/.hermes/profile",
            "/skills/other/SKILL.md",
            "/nested/.env",
            "/src/node_modules/config",
        ] {
            assert!(!inputs.eligible(private));
        }
        assert!(path("/../secret").is_err());
        assert_eq!(path("sub\\file.md").unwrap(), "/sub/file.md");
    }
}
