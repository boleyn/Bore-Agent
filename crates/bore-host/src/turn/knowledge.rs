//! Build a fresh, private skill tree for the SDK and retain only this user's
//! memory roots. The caller supplies the authenticated project token, never a path.
use anyhow::{Result, ensure};
use bore_agent::skills::hermes_manifest;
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
    write_private(&dir.join(filename), text)?;
    Ok(true)
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?
        .write_all(text.as_bytes())
}

fn stage_skills(profile: &Path, skills: Value) -> Result<Vec<Value>> {
    let root = directory(profile, "skills")?;
    let mut staged = Vec::new();
    let Value::Array(skills) = skills else {
        return Ok(staged);
    };
    for mut skill in skills {
        if !skill.is_object() {
            continue;
        }
        let resources = skill["resources"].take();
        let (Some(name), Some(content)) = (skill["name"].as_str(), skill["content"].as_str())
        else {
            continue;
        };
        // MAX_NAME_LENGTH in the pinned Hermes skills_tool.
        if !component(name) || name.chars().count() > 64 {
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
        let description = skill["description"].as_str().unwrap_or_default();
        let manifest = hermes_manifest(name, description, content);
        write_private(&folder.join("SKILL.md"), &manifest)?;
        let mut files = Vec::new();
        if let Value::Object(mut resources) = resources {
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
        // The SDK receives only a catalog. Manifest and resource bytes remain
        // in the host's disposable profile, never duplicated on the wire.
        staged.push(json!({"name":name,"builtin":skill["source"]=="builtin","resources":files}));
    }
    Ok(staged)
}

fn memory_prompt(prompt: &mut Value, parent: bool, writable: bool) {
    let mut text = match prompt.take() {
        Value::String(text) => text,
        _ => String::new(),
    };
    text.push_str("\n\nMemory scope: 'memory' belongs only to this project. 'user' is shared across this account's projects, for durable user preferences only. Never save credentials, private project details in the user profile, or transient task progress.");
    if writable {
        text.push_str(
            "\n\nUse memory for durable facts, including corrections and requests to forget.",
        );
    }
    if parent {
        text.push_str("\n\nUse session_search to look up details from earlier conversations in this project. Prefer user messages over assistant summaries when retrieving original facts.");
    }
    *prompt = Value::String(text);
}

fn prepare_memory(input: &mut Value, home: &Path) -> Result<()> {
    input["memoryProject"] = Value::Null;
    let legacy = input["legacyMemory"].take();
    let Some(token) = input["projectToken"].as_str().filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    if input["memoryEnabled"] == false {
        return Ok(());
    }
    input["memoryProject"] = json!(memory_root(home, token)?);
    let parent = input["isSubagent"] != true;
    let mode = input["permissionMode"].as_str().unwrap_or("default");
    let writable = parent && matches!(mode, "default" | "goal");
    if parent && mode == "plan" && input["executionPrompt"].is_string() {
        memory_prompt(&mut input["executionPrompt"], true, true);
    }
    memory_prompt(&mut input["systemPrompt"], parent, writable);

    // Both legacy files were project-local. Import them into project memory
    // only, under the SDK's lock and security scanning in ProjectMemory.
    if writable && legacy.is_object() {
        let entries: Vec<_> = ["memory", "user"]
            .into_iter()
            .flat_map(|key| legacy[key].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .collect();
        input["legacyMemory"] = json!(entries);
    }
    Ok(())
}

pub(super) fn prepare(mut input: Value, home: &Path, scratch: &Path) -> Result<Value> {
    ensure!(
        input.is_object() && scratch.symlink_metadata()?.is_dir(),
        "invalid turn"
    );
    let profile = scratch.canonicalize()?.join("profile");
    fs::DirBuilder::new().mode(0o700).create(&profile)?;
    input["knowledgeProfile"] = json!(profile);
    prepare_memory(&mut input, home)?;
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
        let manifest = folder.join("SKILL.md");
        let staged = fs::read_to_string(&manifest).unwrap();
        assert_eq!(
            bore_agent::skills::metadata(&staged),
            ("项目 guide".into(), "项目 guide".into())
        );
        assert!(staged.ends_with("\nuse it"));
        assert_eq!(
            manifest.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(skills[0].get("content").is_none());
        assert!(!skills[0]["builtin"].as_bool().unwrap());
        assert!(write_private(&manifest, "replacement").is_err());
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
    fn authorization_controls_imports_and_both_prompts() {
        let home = tempdir().unwrap();
        for (mode, child, writable) in [
            ("default", false, true),
            ("goal", false, true),
            ("plan", false, false),
            ("default", true, false),
        ] {
            let mut input = json!({"projectToken":"alpha","isSubagent":child,"permissionMode":mode,
                "legacyMemory":{"memory":["first","",25],"user":["second"]},
                "systemPrompt":"Start.","executionPrompt":"Execute."});
            prepare_memory(&mut input, home.path()).unwrap();
            let prompt = input["systemPrompt"].as_str().unwrap();
            assert!(prompt.starts_with("Start.") && prompt.contains("Memory scope"));
            assert_eq!(prompt.contains("Use memory"), writable);
            assert_eq!(prompt.contains("session_search"), !child);
            if mode == "plan" {
                assert!(
                    input["executionPrompt"]
                        .as_str()
                        .unwrap()
                        .contains("Use memory")
                );
            }
            assert_eq!(
                input["legacyMemory"],
                if writable {
                    json!(["first", "second"])
                } else {
                    Value::Null
                }
            );
        }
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
