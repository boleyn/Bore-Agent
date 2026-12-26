//! Project-local memory for desktop sessions and read-only migration input
//! for cloud sessions. Hermes itself owns cloud profiles and imports these
//! two legacy files into *project* memory once, under its own lock.
use super::*;
use std::path::Path;
use tokio::{fs, sync::Mutex};

const DELIMITER: &str = "\n§\n";
const MAX_CHARS: usize = 2800;
static LOCK: Mutex<()> = Mutex::const_new(());

fn directory(root: &Path, token: &str) -> Result<PathBuf, Error> {
    // Accept only tokens that the legacy path mapping preserved verbatim.
    // Never alias distinct project identifiers onto one directory.
    if matches!(token, "" | "." | "..")
        || token.len() > 120
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(Error::bad("无效的项目标识"));
    }
    Ok(root.join(".aistudio/projects").join(token).join("memory"))
}
async fn entries(path: &Path) -> Result<Vec<String>, Error> {
    match fs::symlink_metadata(path).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
        Ok(m) if !m.is_file() || m.len() > 1 << 20 => return Err(Error::bad("无效的记忆文件")),
        Ok(_) => {}
    }
    let text = fs::read_to_string(path).await?.replace("\r\n", "\n");
    Ok(text
        .split(DELIMITER)
        .flat_map(|s| s.split("\n---\n"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect())
}
fn output(message: impl Into<String>, error: bool) -> Value {
    json!({"content":message.into(),"isError":error})
}
async fn tool(dir: &Path, input: &Value, read_only: bool) -> Result<Value, Error> {
    let (target, file) = match input["target"].as_str() {
        None | Some("memory") => ("memory", "MEMORY.md"),
        Some("user") => ("user", "USER.md"),
        _ => return Err(Error::bad("无效的记忆类别")),
    };
    let path = dir.join(file);
    let mut lines = entries(&path).await?;
    let action = param(input, "action")?;
    if action == "read" {
        let body = if lines.is_empty() {
            format!("(no {target} entries)")
        } else {
            lines
                .iter()
                .enumerate()
                .map(|(i, line)| format!("{}. {line}", i + 1))
                .collect::<Vec<_>>()
                .join("\n")
        };
        return Ok(output(body, false));
    }
    if read_only {
        return Ok(output(
            "Memory updates require a parent outside plan mode.",
            true,
        ));
    }
    let value = |k: &str| input[k].as_str().unwrap_or_default().trim();
    let old = value("old_text");
    let content = value("content");
    if (content.is_empty() && (action != "remove" || old.is_empty()))
        || (action == "replace" && old.is_empty())
    {
        return Ok(output("Memory content cannot be empty.", true));
    }
    let missing = |needle: &str| output(format!("No {target} entry matched \"{needle}\"."), true);
    let status = match action {
        "add" => {
            if lines.iter().any(|s| s == content) {
                return Ok(output("Entry already exists.", false));
            }
            lines.push(content.into());
            None
        }
        "replace" => {
            let Some(i) = lines.iter().position(|s| s.contains(old)) else {
                return Ok(missing(old));
            };
            lines[i] = content.into();
            Some(format!("Updated {target} entry #{}.", i + 1))
        }
        "remove" => {
            let needle = if content.is_empty() { old } else { content };
            let previous = lines.len();
            lines.retain(|s| !s.contains(needle));
            if previous == lines.len() {
                return Ok(missing(needle));
            }
            Some(format!(
                "Removed {} entry(s) from {target}.",
                previous - lines.len()
            ))
        }
        _ => return Ok(output(format!("Unsupported action: {action}"), true)),
    };
    let raw = lines.join(DELIMITER);
    // Preserve the previous JS budget in UTF-16 code units.
    let total = raw.encode_utf16().count();
    if action != "remove" && total > MAX_CHARS {
        let hint = if action == "add" {
            " Remove or replace older entries first."
        } else {
            ""
        };
        return Ok(output(
            format!("Memory budget exceeded ({total}/{MAX_CHARS} chars).{hint}"),
            true,
        ));
    }
    plugins::store::save_bytes(&path, raw.as_bytes()).await?;
    Ok(output(
        status.unwrap_or_else(|| {
            format!(
                "Saved to {target} ({} entries, {total}/{MAX_CHARS} chars).",
                lines.len()
            )
        }),
        false,
    ))
}

async fn run(dir: &Path, body: &Value, cloud: bool) -> Result<Value, Error> {
    let read_only = body["permissionMode"] == "plan" || body["subagent"] == true;
    if cloud {
        if body.get("input").is_some() {
            return Err(Error::forbidden());
        }
        if read_only {
            return Ok(json!({}));
        }
    }
    let _lock = LOCK.lock().await;
    for part in dir.ancestors().take(4) {
        match fs::symlink_metadata(part).await {
            Ok(m) if !m.is_dir() => return Err(Error::bad("无效的记忆目录")),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    if let Some(input) = body.get("input") {
        return tool(dir, input, read_only).await;
    }
    let project_file = dir.join("MEMORY.md");
    let user_file = dir.join("USER.md");
    let (memory, user) = tokio::try_join!(entries(&project_file), entries(&user_file))?;
    if memory.is_empty() && user.is_empty() {
        return Ok(json!({}));
    }
    if cloud {
        return Ok(json!({"legacyMemory":{"memory":memory,"user":user}}));
    }
    let mut sections = Vec::new();
    for (name, rows) in [("Project Memory", memory), ("User Preferences", user)] {
        if !rows.is_empty() {
            sections.push(format!("[{name}]\n- {}", rows.join("\n- ")))
        }
    }
    Ok(json!({"memoryBlock":sections.join("\n\n")}))
}

pub(crate) async fn handle(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let uid = id(&internal_user(&s, &h).await?)?;
    let token = param(&body, "projectToken")?;
    let dir = directory(&s.root, token)?;
    let cloud = body["cloud"]
        .as_bool()
        .ok_or_else(|| Error::bad("缺少记忆范围"))?;
    if cloud {
        projects::access(&s, &uid, token).await?;
    } else if s
        .db
        .collection::<Document>("projects")
        .find_one(doc! {"token":token,"userId":&uid,"workspace.kind":{"$in":["connector","local"]}})
        .projection(doc! {"_id":1})
        .await?
        .is_none()
    {
        return Err(Error::forbidden());
    }
    Ok(Json(run(&dir, &body, cloud).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    async fn call(dir: &Path, input: Value) -> Value {
        run(dir, &json!({"input":input}), false).await.unwrap()
    }
    #[tokio::test]
    async fn desktop_updates_and_renders_a_project_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let dir = directory(root.path(), "proj-1").unwrap();
        let add = json!({"action":"add","content":"Use bun instead of npm"});
        assert_eq!(call(&dir, add.clone()).await["isError"], false);
        assert_eq!(call(&dir, add).await["content"], "Entry already exists.");
        assert_eq!(
            call(
                &dir,
                json!({"action":"add","target":"user","content":"Reply in Chinese"})
            )
            .await["isError"],
            false
        );
        let snapshot = run(&dir, &json!({}), false).await.unwrap();
        assert_eq!(
            snapshot["memoryBlock"],
            "[Project Memory]\n- Use bun instead of npm\n\n[User Preferences]\n- Reply in Chinese"
        );
        assert!(snapshot["legacyMemory"].is_null());
        assert_eq!(
            call(
                &dir,
                json!({"action":"replace","old_text":"bun instead","content":"Use bun@1.3"})
            )
            .await["isError"],
            false
        );
        assert_eq!(
            call(&dir, json!({"action":"read"})).await["content"],
            "1. Use bun@1.3"
        );
        assert_eq!(
            call(&dir, json!({"action":"remove","content":"bun@1.3"})).await["isError"],
            false
        );
        assert_eq!(
            call(&dir, json!({"action":"read"})).await["content"],
            "(no memory entries)"
        );
    }

    #[tokio::test]
    async fn migration_reads_legacy_delimiters_without_exposing_or_modifying_preferences() {
        let root = tempfile::tempdir().unwrap();
        let dir = directory(root.path(), "proj-1").unwrap();
        fs::create_dir_all(&dir).await.unwrap();
        fs::write(dir.join("MEMORY.md"), "A\n---\nB\r\n§\r\n C ")
            .await
            .unwrap();
        fs::write(dir.join("USER.md"), "旧项目偏好").await.unwrap();
        let response = run(&dir, &json!({}), true).await.unwrap();
        assert_eq!(
            response,
            json!({"legacyMemory":{"memory":["A","B","C"],"user":["旧项目偏好"]}})
        );
        for body in [json!({"permissionMode":"plan"}), json!({"subagent":true})] {
            assert_eq!(run(&dir, &body, true).await.unwrap(), json!({}));
        }
        let write = json!({"input":{"target":"user","action":"remove","content":"偏好"},"permissionMode":"plan"});
        assert!(run(&dir, &write, true).await.is_err());
        assert_eq!(run(&dir, &write, false).await.unwrap()["isError"], true);
        let child = json!({"subagent":true,"input":write["input"]});
        assert_eq!(run(&dir, &child, false).await.unwrap()["isError"], true);
        let read = json!({"subagent":true,"input":{"action":"read","target":"user"}});
        assert_eq!(
            run(&dir, &read, false).await.unwrap()["content"],
            "1. 旧项目偏好"
        );
        assert_eq!(
            fs::read_to_string(dir.join("USER.md")).await.unwrap(),
            "旧项目偏好"
        );
        assert_eq!(
            run(&directory(root.path(), "proj-2").unwrap(), &json!({}), true)
                .await
                .unwrap(),
            json!({})
        );
    }

    #[tokio::test]
    async fn serialized_updates_preserve_entries_and_enforce_the_utf16_budget() {
        let root = tempfile::tempdir().unwrap();
        let dir = directory(root.path(), "project").unwrap();
        let (first, second) = tokio::join!(
            call(&dir, json!({"action":"add","content":"a"})),
            call(&dir, json!({"action":"add","content":"b"}))
        );
        assert_eq!(first["isError"], false);
        assert_eq!(second["isError"], false);
        for rejected in [
            json!({"action":"remove","content":" "}),
            json!({"action":"replace","old_text":"","content":"erase"}),
            json!({"action":"add","content":"🙂".repeat(1400)}),
        ] {
            assert_eq!(call(&dir, rejected).await["isError"], true);
        }
        let mut actual = entries(&dir.join("MEMORY.md")).await.unwrap();
        actual.sort();
        assert_eq!(actual, ["a", "b"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn invalid_project_keys_and_symlinks_do_not_escape_the_legacy_store() {
        let root = tempfile::tempdir().unwrap();
        for key in ["", ".", "..", "a/b", "a\\b", "a b"] {
            assert!(directory(root.path(), key).is_err());
        }
        let dir = directory(root.path(), "project").unwrap();
        fs::create_dir_all(&dir).await.unwrap();
        let outside = root.path().join("private");
        fs::write(&outside, "unchanged").await.unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("MEMORY.md")).unwrap();
        assert!(run(&dir, &json!({}), true).await.is_err());
        assert!(
            run(
                &dir,
                &json!({"input":{"action":"add","content":"x"}}),
                false
            )
            .await
            .is_err()
        );
        assert_eq!(fs::read_to_string(&outside).await.unwrap(), "unchanged");
    }
}
