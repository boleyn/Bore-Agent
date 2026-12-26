//! A project's stable identity stays in storage. Its live directory is a
//! human-readable name reserved by the server for this cloud computer.
use crate::workspace::{Workspace, string};
use anyhow::{Result, ensure};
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
    fs::create_dir_all(&root)?;
    Workspace::new(root, home.home, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
