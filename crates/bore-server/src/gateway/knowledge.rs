//! Build one account-scoped skill snapshot for both the cloud SDK and the
//! desktop Skill tool. Only manifests are advertised until a skill is selected.
use super::{workspace::Workspace, *};
use std::collections::{BTreeMap, VecDeque};

const MAX_FILE: usize = 128 * 1024;
const MAX_SNAPSHOT: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Skills(BTreeMap<String, Value>);

fn component(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', '\\', '\0'])
        && name != "node_modules"
}

async fn resource_files(ws: &Workspace, root: &str, remaining: &mut usize) -> Value {
    let mut queue = VecDeque::from([String::new()]);
    let mut out = json!({});
    let mut count = 0;
    for _ in 0..100 {
        let Some(dir) = queue.pop_front() else { break };
        let Ok(files) = ws.list(&format!("{root}/{dir}")).await else {
            continue;
        };
        for f in files {
            let Some(name) = f["name"].as_str().filter(|s| component(s)) else {
                continue;
            };
            let path = format!("{dir}{name}");
            if f["type"] == "directory" {
                if queue.len() < 100 {
                    queue.push_back(format!("{path}/"));
                }
                continue;
            }
            if path == "SKILL.md"
                || f["type"] != "file"
                || f["size"].as_u64().unwrap_or_default() > MAX_FILE as u64
            {
                continue;
            }
            let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
            if !matches!(
                ext.as_str(),
                "md" | "txt" | "json" | "yaml" | "yml" | "py" | "sh" | "js" | "ts" | "csv"
            ) {
                continue;
            }
            let Ok(bytes) = ws.read(&format!("{root}/{path}")).await else {
                continue;
            };
            if bytes.len() > MAX_FILE {
                continue;
            }
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            let size = json!({&path:&text}).to_string().len();
            if size > *remaining {
                continue;
            }
            *remaining -= size;
            out[&path] = Value::String(text);
            count += 1;
            if count == 100 {
                return out;
            }
        }
    }
    out
}

impl Skills {
    pub async fn load(ws: &Workspace, prepared: &Value, runtime: &Value) -> Self {
        let mut result = Self::default();
        let mut remaining = MAX_SNAPSHOT;
        for row in runtime["skills"].as_array().into_iter().flatten().take(256) {
            let Some(name) = row["name"].as_str() else {
                continue;
            };
            let size = row.to_string().len();
            if size > remaining || row["content"].as_str().is_none_or(|s| s.len() > MAX_FILE) {
                continue;
            }
            let mut item = row.clone();
            let builtin = row["path"]
                .as_str()
                .unwrap_or_default()
                .starts_with("builtin:");
            item["source"] = json!(if builtin { "builtin" } else { "user" });
            remaining -= size;
            result.0.entry(name.to_lowercase()).or_insert(item);
        }
        let Ok(dirs) = ws.list("/skills").await else {
            return result;
        };
        for dir in dirs.iter().filter(|f| f["type"] == "directory").take(256) {
            let Some(token) = dir["name"].as_str().filter(|s| component(s)) else {
                continue;
            };
            let root = format!("/skills/{token}");
            let path = format!("{root}/SKILL.md");
            if prepared["projectFiles"].get(&path).is_none()
                && (runtime["files"].get(&path).is_some()
                    || runtime["disabled"]
                        .as_array()
                        .is_some_and(|l| l.contains(&json!(token))))
            {
                continue;
            }
            let Ok(bytes) = ws.read(&path).await else {
                continue;
            };
            if bytes.is_empty() || bytes.len() > MAX_FILE {
                continue;
            }
            let Ok(content) = String::from_utf8(bytes) else {
                continue;
            };
            let (mut name, description) = skills::metadata(&content);
            if name.is_empty() {
                name = token.to_owned();
            }
            let mut item = json!({"name":name,"description":description,"path":path,"source":"project","content":content});
            let size = item.to_string().len();
            if size > remaining {
                continue;
            }
            remaining -= size;
            item["resources"] = resource_files(ws, &root, &mut remaining).await;
            result.0.insert(name.to_lowercase(), item);
        }
        result
    }

    pub fn snapshot(&self) -> Value {
        Value::Array(
            self.0
                .values()
                .take(256)
                .map(|row| {
                    let mut item = row.clone();
                    if let Some(fields) = item.as_object_mut() {
                        fields.remove("path");
                    }
                    item
                })
                .collect(),
        )
    }

    pub fn selected(&self, requested: &Value) -> Vec<String> {
        let mut result = vec![];
        for entry in requested
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(skill) = self.0.get(&entry.trim().to_lowercase())
                && let Some(name) = skill["name"].as_str()
                && !result.iter().any(|n| n == name)
            {
                result.push(name.to_owned());
            }
        }
        result
    }

    pub fn instructions(&self, selected: &[String]) -> String {
        let mut out = String::new();
        let mut remaining = 12000;
        if !self.0.is_empty() {
            out.push_str("\nAvailable skills:\n");
            out.push_str(&self.list("", 0, 40));
        }
        for key in selected {
            if remaining == 0 {
                break;
            }
            let Some(skill) = self.0.get(&key.to_lowercase()) else {
                continue;
            };
            let text = skill["content"].as_str().unwrap_or_default();
            let body = text.chars().take(remaining).collect::<String>();
            remaining -= body.chars().count();
            let mut item = json!({"name":key,"body":body,"references":references(skill)});
            if body.len() < text.len() {
                item["continuation"] = json!("Load the full instructions with Skill.");
            }
            out.push_str(&format!("\nSelected skill instructions: {item}"));
        }
        out
    }

    fn list(&self, query: &str, offset: usize, limit: usize) -> String {
        self.0
            .values()
            .map(|s| {
                format!(
                    "- {}: {} ({})",
                    s["name"].as_str().unwrap_or_default(),
                    s["description"].as_str().unwrap_or_default(),
                    s["path"].as_str().unwrap_or_default()
                )
            })
            .filter(|s| s.to_lowercase().contains(query))
            .skip(offset)
            .take(limit)
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn invoke(&self, args: &Value) -> Result<Value, Error> {
        let requested = param(args, "skill")?.trim().to_lowercase();
        let offset = args["offset"].as_u64().unwrap_or(1).saturating_sub(1) as usize;
        let limit = args["limit"].as_u64().unwrap_or(40).min(200) as usize;
        if requested == "list" {
            let query = args["query"].as_str().unwrap_or_default().to_lowercase();
            return Ok(json!({"content":self.list(&query,offset,limit)}));
        }
        let skill = self
            .0
            .get(&requested)
            .ok_or_else(|| Error::bad("Skill not found"))?;
        let text = if let Some(path) = args["resource"].as_str() {
            if !path.split('/').all(component) {
                return Err(Error::bad("Invalid skill reference path"));
            }
            let data = skill["resources"][path]
                .as_str()
                .ok_or_else(|| Error::bad("Skill reference not found"))?;
            let mut text = format!(
                "Reference {requested}/{path}; {} lines",
                data.lines().count()
            );
            for (i, line) in data.lines().enumerate().skip(offset).take(limit) {
                text.push_str(&format!(
                    "\n{}: {}",
                    i + 1,
                    line.chars().take(2000).collect::<String>()
                ));
            }
            text
        } else {
            let mut text = format!(
                "# Skill: {} ({})\n\n{}",
                param(skill, "name")?,
                param(skill, "path")?,
                param(skill, "content")?
            );
            if let Some(input) = args["args"].as_str() {
                text.push_str(&format!("\n\n[Skill Arguments]\n{input}"));
            }
            text.push_str(&format!(
                "\n\nReferences:\n{}",
                references(skill).join("\n")
            ));
            text
        };
        Ok(json!({"content":text}))
    }
}

fn references(entry: &Value) -> Vec<&str> {
    entry["resources"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys().map(String::as_str))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_known_resources_are_read_and_selection_is_deduplicated() {
        let skills = Skills(BTreeMap::from([(
            "manual".into(),
            json!({"name":"Manual","path":"builtin:manual/SKILL.md","content":"private","resources":{"guide.md":"one\ntwo\nthree"}}),
        )]));
        assert_eq!(
            skills.selected(&json!(["manual", " MANUAL", "unknown"])),
            ["Manual"]
        );
        assert!(
            skills
                .invoke(&json!({"skill":"Manual","resource":"../hidden"}))
                .is_err()
        );
        let page = skills
            .invoke(&json!({"skill":"Manual","resource":"guide.md","offset":2,"limit":1}))
            .unwrap();
        assert!(page["content"].as_str().unwrap().ends_with("2: two"));
        assert!(skills.snapshot()[0].get("path").is_none());
        assert!(!skills.instructions(&[]).contains("private"));
    }
}
