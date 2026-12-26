use crate::workspace::{Workspace, string};
use anyhow::{Result, bail, ensure};
use globset::GlobBuilder;
use regex::RegexBuilder;
use serde_json::{Value, json};

pub fn native(name: &str) -> bool {
    matches!(name, "Read" | "Write" | "Edit" | "Bash" | "Glob" | "Grep")
}

impl Workspace {
    pub async fn execute_tool(&self, name: &str, args: &Value, mode: &str) -> Result<Value> {
        if mode == "plan" && !matches!(name, "Read" | "Grep" | "Glob") {
            bail!("Read-only planning mode")
        }
        let file = || string(args, "file_path");
        let content = match name {
            "Bash" => {
                let result = self.exec(args).await?;
                let code = result["code"].as_i64().unwrap_or(1);
                let mut parts = vec![];
                for key in ["stdout", "stderr"] {
                    let text = string(&result, key)?.trim_end();
                    if !text.is_empty() {
                        parts.push(if key == "stdout" {
                            text.to_owned()
                        } else {
                            format!("[stderr]\n{text}")
                        });
                    }
                }
                parts.push(format!("[exit code: {code}]"));
                return Ok(json!({"content":parts.join("\n"),"isError":code!=0}));
            }
            "Read" => {
                let path = self.resolve(file()?)?;
                if path.is_dir() {
                    let entries = self.entries(&path)?;
                    return Ok(
                        json!({"content":entries.iter().map(|v|format!("{} {}",if v["type"]=="file"{"-"}else{"d"},v["path"].as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n")}),
                    );
                }
                let bytes = self.read(&path)?;
                ensure!(!bytes.contains(&0), "Binary file: {} bytes", bytes.len());
                let text = String::from_utf8_lossy(&bytes);
                if let Some(start) = args["char_offset"].as_u64() {
                    text.chars()
                        .skip(start as usize)
                        .take(args["char_limit"].as_u64().unwrap_or(6000).min(12000) as usize)
                        .collect()
                } else {
                    let start = args["offset"].as_u64().unwrap_or(1).saturating_sub(1);
                    text.split('\n')
                        .enumerate()
                        .skip(start as usize)
                        .take(args["limit"].as_u64().unwrap_or(2000).min(4000) as usize)
                        .map(|(i, line)| {
                            format!(
                                "{:6}\t{}",
                                i + 1,
                                line.chars().take(2000).collect::<String>()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            }
            "Write" | "Edit" => {
                let namepath = file()?;
                let path = self.resolve(namepath)?;
                let next = if name == "Write" {
                    string(args, "content")?.to_owned()
                } else {
                    let old = string(args, "old_string")?;
                    let new = string(args, "new_string")?;
                    if !path.exists() && old.is_empty() {
                        new.to_owned()
                    } else {
                        ensure!(
                            !old.is_empty() && old != new,
                            "Invalid edit, provide distinct exact text"
                        );
                        let src = String::from_utf8(self.read(&path)?)?;
                        let count = src.matches(old).count();
                        ensure!(count > 0, "old_string not found");
                        ensure!(
                            count == 1 || args["replace_all"] == true,
                            "old_string is ambiguous"
                        );
                        ensure!(
                            new.len().saturating_mul(count) <= 25 * 1024 * 1024,
                            "Edit exceeds limit"
                        );
                        src.replace(old, new)
                    }
                };
                self.write(namepath, next.as_bytes())?;
                return Ok(
                    json!({"content":format!("Saved {namepath} ({} bytes)",next.len()),"changedPaths":[namepath]}),
                );
            }
            "Glob" | "Grep" => {
                let base = self.resolve(args["path"].as_str().unwrap_or("/"))?;
                let pattern = string(args, "pattern")?;
                let glob = if name == "Glob" {
                    Some(pattern)
                } else {
                    args["glob"].as_str()
                };
                let filter = glob
                    .map(|g| {
                        GlobBuilder::new(g)
                            .literal_separator(true)
                            .build()
                            .map(|s| s.compile_matcher())
                    })
                    .transpose()?;
                let re = if name == "Grep" {
                    Some(
                        RegexBuilder::new(pattern)
                            .case_insensitive(args["case_insensitive"] == true)
                            .build()?,
                    )
                } else {
                    None
                };
                let mut hits = vec![];
                for path in self.walk(&base, true).take(5000) {
                    let rel = path.strip_prefix(&base)?;
                    if filter.as_ref().is_some_and(|g| {
                        !g.is_match(rel) && !g.is_match(path.file_name().unwrap_or_default())
                    }) {
                        continue;
                    }
                    let display = format!(
                        "/{}",
                        path.strip_prefix(&self.root)?
                            .to_string_lossy()
                            .replace('\\', "/")
                    );
                    if let Some(re) = &re {
                        let Ok(data) = self.read(&path) else { continue };
                        let Ok(text) = std::str::from_utf8(&data) else {
                            continue;
                        };
                        let mut count = 0;
                        for (i, line) in text.lines().enumerate() {
                            if re.is_match(line) {
                                count += 1;
                                if args["output_mode"] == "content" {
                                    hits.push(format!(
                                        "{display}:{}:{}",
                                        i + 1,
                                        line.chars().take(2000).collect::<String>()
                                    ));
                                    if hits.len() >= 500 {
                                        break;
                                    }
                                } else if args["output_mode"] != "count" {
                                    hits.push(display.clone());
                                    break;
                                }
                            }
                        }
                        if count > 0 && args["output_mode"] == "count" {
                            hits.push(format!("{display}:{count}"))
                        }
                    } else {
                        hits.push(display)
                    }
                    if hits.len() >= 500 {
                        break;
                    }
                }
                hits.join("\n")
            }
            _ => bail!("unknown_tool"),
        };
        Ok(json!({"content":content}))
    }
}
