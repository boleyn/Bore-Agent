//! A project's stable identity stays in storage. Its live directory is a
//! human-readable name reserved by the server for this cloud computer.
use crate::workspace::{Workspace, string};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{fs, path::PathBuf, sync::Mutex};

fn directory(home: &Workspace, name: &str) -> Result<PathBuf> {
    ensure!(
        !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', '\0']),
        "invalid_project"
    );
    home.resolve(&format!("projects/{name}"))
}

pub fn open(home: Workspace, name: &str, seed: Option<&Value>) -> Result<Workspace> {
    resolve(home, name, seed, true)?.context("invalid_project")
}

// The file panel can be the first client after a cold start. Never create
// a placeholder directory or reseed an existing (even empty) live project.
pub fn existing(home: Workspace, name: &str, frame: &Value) -> Result<Option<Workspace>> {
    resolve(home, name, Some(frame), false)
}

fn resolve(
    home: Workspace,
    name: &str,
    seed: Option<&Value>,
    create: bool,
) -> Result<Option<Workspace>> {
    // A worker owns one account. Keep concurrent initial turns from creating
    // an empty target between the existence check and the move.
    static OPEN: Mutex<()> = Mutex::new(());
    let _guard = OPEN.lock().expect("cloud directory lock");
    let root = directory(&home, name)?;
    if let Some(frame) = seed
        && let Some(old) = frame.get("legacyProjectDirectory")
    {
        let old = old
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("invalid_project"))?;
        let token = string(frame, "projectToken")?;
        ensure!(
            token.len() == 32
                && token.bytes().all(|b| b.is_ascii_hexdigit())
                && (old == token || old.ends_with(&format!("-{token}")))
                && old != name,
            "invalid_legacy_directory"
        );
        let previous = directory(&home, old)?;
        if previous.try_exists()? {
            // Move the entire directory including .git, unexported binaries,
            // executables and hidden files. Never merge two existing folders.
            ensure!(
                previous.is_dir() && !root.try_exists()?,
                "project_directory_conflict"
            );
            fs::rename(previous, &root)?;
        }
    }
    if create {
        fs::create_dir_all(&root)?;
    } else if !root.try_exists()? {
        return Ok(None);
    }
    Workspace::new(root, home.home, true).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn workspace_files_follow_live_edits_and_do_not_reseed_an_empty_directory() -> Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().canonicalize()?;
        let home = Workspace::new(path.clone(), Some(path), true)?;
        let server = crate::Server::new(home.clone(), Some("owner".into()), None);
        let rpc = |req: Value| {
            json!({
                "op":"rpc", "protocolVersion":2, "runId":uuid::Uuid::new_v4().to_string(),
                "workspaceKey":"owner", "projectDirectory":"云项目",
                "frame":{"op":"workspace_files","filesRequest":req}
            })
        };
        let list = rpc(json!({"op":"list"}));
        let read = rpc(json!({"op":"read","path":"/live.txt","offset":0}));
        assert_eq!(
            server.process("/agent", list.clone()).await?["uninitialized"],
            true
        );
        assert!(!home.root.join("projects/云项目").exists());

        let ws = open(home.clone(), "云项目", None)?;
        ws.write("live.txt", b"first")?;
        ws.write(".env", b"private")?;
        open(home, "另一个项目", None)?.write("live.txt", b"other")?;
        let files = server.process("/agent", list.clone()).await?;
        assert_eq!(files["filesResult"]["files"].as_array().unwrap().len(), 1);
        assert_eq!(files["filesResult"]["files"][0]["path"], "/live.txt");
        assert_eq!(
            server.process("/agent", read.clone()).await?["filesResult"]["data"],
            "Zmlyc3Q="
        );
        ws.write("live.txt", b"edited")?;
        assert_eq!(
            server.process("/agent", read.clone()).await?["filesResult"]["data"],
            "ZWRpdGVk"
        );
        for name in ["/.env", "/../另一个项目/live.txt"] {
            let invalid = rpc(json!({"op":"read","path":name,"offset":0}));
            assert_eq!(
                server.process("/agent", invalid).await?["filesError"],
                "files_missing"
            );
        }
        for (key, value) in [("workspaceKey", "other"), ("projectDirectory", "..")] {
            let mut wrong = list.clone();
            wrong[key] = json!(value);
            assert!(server.process("/agent", wrong).await.is_err());
        }
        fs::remove_file(ws.root.join("live.txt"))?;
        fs::remove_file(ws.root.join(".env"))?;
        assert_eq!(
            server.process("/agent", read).await?["filesError"],
            "files_missing"
        );
        assert_eq!(
            server.process("/agent", list).await?["filesResult"]["files"],
            json!([])
        );
        Ok(())
    }

    #[test]
    fn migrate_once_without_merging_or_losing_unexported_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().canonicalize()?;
        let home = Workspace::new(path.clone(), Some(path), true)?;
        let token = "0123456789abcdef0123456789abcdef";
        let old = format!("项目-{token}");
        let seed = json!({"projectToken":token,"legacyProjectDirectory":old});
        let before = open(home.clone(), &old, None)?;
        before.write(".git/config", b"preserve")?;
        assert!(existing(home.clone(), "项目", &seed)?.is_some());
        for _ in 0..2 {
            let after = open(home.clone(), "项目", Some(&seed))?;
            assert_eq!(after.root, home.root.join("projects/项目"));
            assert_eq!(fs::read(after.root.join(".git/config"))?, b"preserve");
            assert!(!before.root.exists());
        }
        let conflict = open(home.clone(), &old, None)?;
        conflict.write("other", b"unrelated")?;
        assert!(open(home.clone(), "项目", Some(&seed)).is_err());
        assert_eq!(fs::read(conflict.root.join("other"))?, b"unrelated");
        assert!(
            open(
                home.clone(),
                "新目录",
                Some(&json!({
                    "projectToken":token,"legacyProjectDirectory":format!("../{old}")
                }))
            )
            .is_err()
        );
        assert!(
            open(
                home,
                "新目录",
                Some(&json!({
                    "projectToken":token,"legacyProjectDirectory":"another"
                }))
            )
            .is_err()
        );
        Ok(())
    }
}
