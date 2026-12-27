//! Build a fresh, private skill tree for the SDK and retain only this user's
//! memory roots. The caller supplies the authenticated project token, never a path.
use anyhow::{Result, ensure};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::LazyLock,
};

fn directory(parent: &Path, name: &str) -> std::io::Result<PathBuf> {
    let dir = parent.join(name);
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => (),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            if !dir.symlink_metadata()?.is_dir() {
                return Err(ErrorKind::NotADirectory.into());
            }
        }
        Err(e) => return Err(e),
    }
    Ok(dir)
}

fn memory_root(home: &Path, token: &str) -> Result<PathBuf> {
    ensure!(home.symlink_metadata()?.is_dir(), "invalid profile");
    let memory = directory(home, "memories")?;
    let projects = directory(&memory, "projects")?;
    // Keep the exact on-disk layout used by the previous Hermes adapter.
    let project = directory(
        &projects,
        &format!("{:x}", Sha256::digest(token.as_bytes())),
    )?;
    for path in [
        memory.join("USER.md"),
        project.join("MEMORY.md"),
        project.join(".bore-imported"),
    ] {
        match path.symlink_metadata() {
            Ok(meta) => ensure!(meta.is_file(), "invalid memory path"),
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(project)
}

// Mirrors Python str.isprintable(), which permits ASCII space but excludes
// other Unicode separators, control characters and invisible formatting marks.
fn component(name: &str) -> bool {
    static NON_PRINTABLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[[\p{C}\p{Z}]--[ ]]").unwrap());
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && !NON_PRINTABLE.is_match(name)
}

fn save_resource(root: &Path, relative: &str, text: &str) -> std::io::Result<bool> {
    if relative.len() >= 768
        || !relative
            .split('/')
            .all(|part| component(part) && !part.eq_ignore_ascii_case("SKILL.md"))
    {
        return Ok(false);
    }
    let mut parts = relative.split('/');
    let filename = parts
        .next_back()
        .expect("a split yields at least one element");
    let dir = parts.try_fold(root.to_owned(), |parent, part| directory(&parent, part))?;
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(dir.join(filename))?
        .write_all(text.as_bytes())?;
    Ok(true)
}

fn stage_skills(profile: &Path, skills: Value) -> Result<Vec<Value>> {
    let root = directory(profile, "skills")?;
    let mut staged = Vec::new();
    let Value::Array(skills) = skills else {
        return Ok(staged);
    };
    for mut skill in skills {
        let Some(name) = skill["name"].as_str() else {
            continue;
        };
        // MAX_NAME_LENGTH in the pinned Hermes skills_tool.
        if !component(name) || name.chars().count() > 64 || !skill["content"].is_string() {
            continue;
        }
        let folder = root.join(name);
        match fs::DirBuilder::new().mode(0o700).create(&folder) {
            Ok(()) => (),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
        // Hermes will parse and scan the manifest. A resource may never
        // supply another manifest or replace anything already staged.
        let mut files = Vec::new();
        if let Value::Object(mut resources) = skill["resources"].take() {
            // Resolve file vs. subdirectory conflicts consistently even if a
            // different workspace dependency enables serde_json/preserve_order.
            resources.sort_keys();
            for (path, value) in resources {
                let Some(text) = value.as_str() else { continue };
                match save_resource(&folder, &path, text) {
                    Ok(true) => files.push(path),
                    Ok(false) => (),
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::AlreadyExists | ErrorKind::NotADirectory
                        ) => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        skill["resources"] = Value::from(files);
        staged.push(skill);
    }
    Ok(staged)
}

pub(super) fn prepare(mut input: Value, home: &Path, scratch: &Path) -> Result<Value> {
    ensure!(
        input.is_object() && scratch.symlink_metadata()?.is_dir(),
        "invalid turn"
    );
    let profile = scratch.canonicalize()?.join("profile");
    fs::DirBuilder::new().mode(0o700).create(&profile)?;
    input["knowledgeProfile"] = json!(profile);
    input["memoryProject"] = Value::Null;
    if input["memoryEnabled"] != false
        && let Some(token) = input["projectToken"].as_str().filter(|s| !s.is_empty())
    {
        input["memoryProject"] = json!(memory_root(home, token)?);
    }
    let skills = input["skills"].take();
    input["skills"] = if input["skillsEnabled"] == false {
        json!([])
    } else {
        Value::Array(stage_skills(&profile, skills)?)
    };
    Ok(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use tempfile::tempdir;

    #[test]
    fn trusted_memory_scope_preserves_existing_projects() {
        let home = tempdir().unwrap();
        let old = home.path().join(
            "memories/projects/8ed3f6ad685b959ead7022518e1af76cd816f8e8ec7ccdda1ed4018e8f2223f8",
        );
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("MEMORY.md"), "project facts").unwrap();
        let scratch = tempdir().unwrap();
        let input = prepare(
            json!({
                "projectToken":"alpha",
                "memoryProject":"/untrusted",
                "knowledgeProfile":"../../elsewhere"
            }),
            home.path(),
            scratch.path(),
        )
        .unwrap();
        assert_eq!(input["memoryProject"], json!(old));
        assert_eq!(
            fs::read_to_string(old.join("MEMORY.md")).unwrap(),
            "project facts"
        );
        assert_eq!(
            input["knowledgeProfile"],
            json!(scratch.path().canonicalize().unwrap().join("profile"))
        );
        let escaped = memory_root(home.path(), "../../outside").unwrap();
        assert_eq!(escaped.parent(), old.parent());
        assert_ne!(escaped, old);
        assert_eq!(
            escaped.metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[test]
    fn memory_and_profile_links_are_rejected() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        let outside = tempdir().unwrap();
        symlink(outside.path(), home.join("memories")).unwrap();
        assert!(memory_root(home, "id").is_err());
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
        fs::remove_file(home.join("memories")).unwrap();
        let project = memory_root(home, "id").unwrap();
        for path in [
            project.join("MEMORY.md"),
            home.join("memories/USER.md"),
            project.join(".bore-imported"),
        ] {
            symlink(outside.path().join("file"), &path).unwrap();
            assert!(memory_root(home, "id").is_err());
            fs::remove_file(path).unwrap();
        }
        let scratch = tempdir().unwrap();
        symlink(outside.path(), scratch.path().join("profile")).unwrap();
        assert!(prepare(json!({}), home, scratch.path()).is_err());
    }

    #[test]
    fn resources_are_private_and_cannot_override_the_manifest() {
        let home = tempdir().unwrap();
        let scratch = tempdir().unwrap();
        let skill = json!({"name":"项目 guide","source":"project","content":"use it","resources":{
            "references/item.md":"safe","../escape":"bad","a/SKILL.md":"injected","sKiLl.Md":"bad",
            "a/./hidden":"hidden","a//b":"bad","/absolute":"bad","bad\\file":"bad","a/\u{200b}file":"bad",
            "hidden:value":"bad","data":"first","data/child":"conflict"
        }});
        let prepared = prepare(
            json!({"skills":[skill,skill,{"name":"../escape","content":"hidden"},
            {"name":"a".repeat(65),"content":"hidden"}]}),
            home.path(),
            scratch.path(),
        )
        .unwrap();
        let skills = prepared["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(
            skills[0]["resources"],
            json!(["data", "references/item.md"])
        );
        let root = Path::new(prepared["knowledgeProfile"].as_str().unwrap()).join("skills");
        let folder = root.join("项目 guide");
        assert_eq!(
            fs::read_to_string(folder.join("references/item.md")).unwrap(),
            "safe"
        );
        assert_eq!(fs::read_to_string(folder.join("data")).unwrap(), "first");
        assert!(!folder.join("SKILL.md").exists());
        assert!(!folder.join("a").exists());
        assert!(!root.join("escape").exists());
        assert!(!save_resource(&folder, &"a".repeat(256), "bad").unwrap());
        assert!(!save_resource(&folder, &"a/".repeat(385), "bad").unwrap());
        symlink(home.path(), folder.join("link")).unwrap();
        assert!(save_resource(&folder, "link/file", "bad").is_err());
        assert!(!home.path().join("file").exists());
        drop(scratch);
        assert!(!root.exists());
    }

    #[test]
    fn disabled_capabilities_cannot_inject_a_profile() {
        let home = tempdir().unwrap();
        let scratch = tempdir().unwrap();
        let input = prepare(
            json!({"projectToken":"alpha","memoryEnabled":false,"memoryProject":"fake",
            "skillsEnabled":false,"skills":[{"name":"hidden","content":"details"}]}),
            home.path(),
            scratch.path(),
        )
        .unwrap();
        assert_eq!(input["memoryProject"], Value::Null);
        assert_eq!(input["skills"], json!([]));
        assert!(!home.path().join("memories").exists());
        assert!(!scratch.path().join("profile/skills").exists());
    }
}
