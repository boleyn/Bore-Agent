//! The foreground user approves one tree. A grant can select a subdirectory
//! of that tree. A renewal can only extend the exact grant already saved.
use super::*;
use std::{collections::HashMap, fs, path::Component};

const PICKER: &str = "workspace-directory-picker";

pub(super) fn directory(root: &Path, input: &str) -> Result<PathBuf> {
    let mut current = root.to_owned();
    ensure!(
        root.is_dir() && root.canonicalize()? == root,
        "invalid_workdir"
    );
    if !input.is_empty() {
        let path = Path::new(input);
        for part in path
            .strip_prefix(root)
            .context("workdir_outside_root")?
            .components()
        {
            let Component::Normal(part) = part else {
                bail!("invalid_workdir")
            };
            current.push(part);
            let kind = current.symlink_metadata()?.file_type();
            ensure!(kind.is_dir() && !kind.is_symlink(), "invalid_workdir");
        }
        ensure!(current.canonicalize()? == current, "invalid_workdir");
    }
    Ok(current)
}

pub(super) struct Scope<'a> {
    root: &'a Path,
    device: &'a str,
    owner: &'a str,
    grants: HashMap<String, Value>,
    leases: HashMap<String, Instant>,
}

impl<'a> Scope<'a> {
    pub fn load(root: &'a Path, device: &'a str, owner: &'a str) -> Result<Self> {
        let grants = client::load("grants")?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        Ok(Self {
            root,
            device,
            owner,
            grants,
            leases: HashMap::new(),
        })
    }
    pub fn active(&self, id: &str, version: u64, picker: bool) -> Result<&Value> {
        let g = self.grants.get(id).context("grant_unavailable")?;
        ensure!(
            g["version"] == version && (g["appId"] == PICKER) == picker,
            "grant_scope_mismatch"
        );
        ensure!(
            self.leases.get(id).is_some_and(|t| *t > Instant::now()),
            "grant_expired"
        );
        Ok(g)
    }
    pub fn deadline(&self, id: &str) -> Instant {
        self.leases.get(id).copied().unwrap_or_else(Instant::now)
    }

    pub fn control(&mut self, v: &Value) -> Result<Value> {
        let id = identifier(v, "grantId")?;
        let kind = string(v, "type")?;
        let mut g = v["grant"].clone();
        let app = identifier(&g, "appId")?;
        identifier(&g, "chatId")?;
        ensure!(
            g["deviceId"] == self.device
                && g["teamId"] == self.owner
                && g["memberId"] == self.owner
                && g["grantId"] == id
                && g["sourceTarget"] == format!("project:{app}")
                && g["version"].as_u64().is_some_and(|v| v > 0)
                && g["revoked"] == false
                && g.get("browserMode").is_none(),
            "grant_scope_mismatch"
        );
        let picker = app == PICKER;
        let now = v["serverTime"].as_u64().context("invalid_server_time")?;
        let expires = g["expiresAt"].as_u64().context("invalid_grant")?;
        if kind != "grant_revoke" {
            ensure!(expires == 0 || expires > now, "grant_expired");
        }
        if kind == "grant_request" {
            let suggested = string(&g, "workdir")?;
            ensure!(suggested.len() <= 4096, "invalid_workdir");
            let path = directory(self.root, suggested)?;
            if let Some(initial) = g["display"]["initialWorkdir"].as_str() {
                ensure!(
                    directory(self.root, initial)? == path,
                    "grant_scope_mismatch"
                );
            }
            ensure!(!picker || path == self.root, "grant_scope_mismatch");
            g.as_object_mut().unwrap().remove("display");
            g["workdir"] = json!(path);
            if let Some(approved) = self.grants.get(id) {
                ensure!(*approved == g, "grant_scope_mismatch");
            } else {
                let mut grants = self.grants.clone();
                grants.retain(|_, old| {
                    old["deviceId"] == self.device
                        && old["memberId"] == self.owner
                        && old["expiresAt"].as_u64().is_some_and(|e| e == 0 || e > now)
                        && !(picker && old["appId"] == PICKER)
                });
                ensure!(grants.len() < 128, "local_grant_limit");
                grants.insert(id.to_owned(), g.clone());
                client::save("grants", &json!(grants))?;
                self.grants = grants;
            }
            return Ok(g);
        }
        ensure!(self.grants.get(id) == Some(&g), "grant_scope_mismatch");
        if kind == "grant_revoke" {
            self.leases.remove(id);
            self.grants.remove(id);
            client::save("grants", &json!(self.grants))?;
            g["revoked"] = json!(true);
            return Ok(g);
        }
        ensure!(kind == "grant_renew", "unsupported_grant_control");
        let path = directory(self.root, string(&g, "workdir")?)?;
        ensure!(!picker || path == self.root, "grant_scope_mismatch");
        let end = v["leaseExpiresAt"]
            .as_u64()
            .context("invalid_execution_lease")?;
        ensure!(
            (1..=60000).contains(&end.saturating_sub(now)) && (expires == 0 || end <= expires),
            "invalid_execution_lease"
        );
        self.leases.insert(
            id.to_owned(),
            Instant::now() + Duration::from_millis(end - now),
        );
        Ok(g)
    }

    pub fn workdir(&self, id: &str, version: u64) -> Result<PathBuf> {
        let g = self.active(id, version, false)?;
        directory(self.root, string(g, "workdir")?)
    }

    // Legacy directory picking travels in an exec_start envelope. Never
    // run its command through a shell, including on Windows.
    pub fn listing(&self, v: &Value) -> Result<Value> {
        let op = identifier(v, "operationId")?;
        let request = &v["request"];
        let id = identifier(request, "grantId")?;
        let version = request["grantVersion"]
            .as_u64()
            .context("invalid_version")?;
        let g = self.active(id, version, true)?;
        ensure!(
            request["operationId"] == op
                && request["workdir"] == g["workdir"]
                && request["deadline"]
                    .as_u64()
                    .is_some_and(|end| end > v["serverTime"].as_u64().unwrap_or(u64::MAX)),
            "invalid_request"
        );
        let encoded = string(request, "command")?
            .strip_prefix("exit 97\n# ai-studio-directories-v1 ")
            .context("unsupported_command")?;
        ensure!(encoded.len() <= 8192, "invalid_directory");
        let requested = String::from_utf8(B64.decode(encoded)?)?;
        let path = directory(self.root, &requested)?;
        let mut names = Vec::new();
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && directory(self.root, entry.path().to_str().context("invalid_path")?).is_ok()
            {
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| anyhow!("invalid_path"))?;
                names.extend_from_slice(name.as_bytes());
                names.push(0);
                ensure!(names.len() <= 384 * 1024, "listing_too_large");
            }
        }
        Ok(
            json!({"operationId":op,"result":{"exitCode":0,"stdout":B64.encode(names),"stderr":"","outputTruncated":false}}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_directory_is_a_bounded_tree() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().canonicalize().unwrap();
        let child = root.join("合法目录");
        fs::create_dir(&child).unwrap();
        assert_eq!(directory(&root, child.to_str().unwrap()).unwrap(), child);
        for bad in [
            "/",
            "../",
            "child",
            root.parent().unwrap().to_str().unwrap(),
            root.join("合法目录/..").to_str().unwrap(),
        ] {
            assert!(directory(&root, bad).is_err());
        }
        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink(child, &link).unwrap();
            assert!(directory(&root, link.to_str().unwrap()).is_err());
        }
    }
}
