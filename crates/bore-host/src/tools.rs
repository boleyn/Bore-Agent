use crate::workspace::{Workspace, string};
use anyhow::{Context, Result, bail, ensure};
use globset::GlobBuilder;
use regex::RegexBuilder;
use serde_json::{Value, json};
use std::path::Component;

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
                    let rows = entries
                        .iter()
                        .map(|entry| {
                            let kind = if entry["type"] == "file" { "-" } else { "d" };
                            let display = self.display_path(entry["path"].as_str().unwrap_or(""));
                            format!("{kind} {display}")
                        })
                        .collect::<Vec<_>>();
                    return Ok(json!({"content":rows.join("\n")}));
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
                let changed = if self.home.is_some() {
                    format!("/{}", path.strip_prefix(&self.root)?.to_string_lossy())
                } else {
                    namepath.to_owned()
                };
                let display = self.display_path(&changed);
                return Ok(
                    json!({"content":format!("Saved {display} ({} bytes)",next.len()),"changedPaths":[changed]}),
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
                let rooted = self.home.is_some() && glob.is_some_and(|g| g.starts_with('/'));
                let filter = glob
                    .map(|g| -> Result<_> {
                        let pattern = if rooted {
                            let relative = self.tool_relative(g)?;
                            ensure!(
                                !relative.components().any(|c| c == Component::ParentDir),
                                "path_outside_root"
                            );
                            relative.to_str().context("invalid_glob")?
                        } else {
                            g
                        };
                        Ok(GlobBuilder::new(pattern)
                            .literal_separator(true)
                            .build()?
                            .compile_matcher())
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
                    let project_path = path.strip_prefix(&self.root)?;
                    if filter.as_ref().is_some_and(|g| {
                        if rooted {
                            !g.is_match(project_path)
                        } else {
                            !g.is_match(rel) && !g.is_match(path.file_name().unwrap_or_default())
                        }
                    }) {
                        continue;
                    }
                    let display = self.display_path(&format!(
                        "/{}",
                        project_path.to_string_lossy().replace('\\', "/")
                    ));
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};
    use tempfile::{TempDir, tempdir};

    const PROJECT: &str = "/home/user/projects/示例";

    fn cloud() -> Result<(TempDir, Workspace)> {
        let tmp = tempdir()?;
        let home = tmp.path().canonicalize()?;
        let root = home.join("projects/示例");
        fs::create_dir_all(&root)?;
        Ok((tmp, Workspace::new(root, Some(home), true)?))
    }

    #[tokio::test]
    async fn cloud_tools_share_real_paths_but_report_virtual_changes() -> Result<()> {
        let (_tmp, ws) = cloud()?;
        let file = ws.root.join("src/check.txt");
        let actual = file.to_string_lossy();
        for input in [
            format!("{PROJECT}/src/check.txt"),
            "src/check.txt".into(),
            "/src/check.txt".into(),
        ] {
            let output = ws
                .execute_tool(
                    "Write",
                    &json!({"file_path":input, "content":"one"}),
                    "default",
                )
                .await?;
            assert_eq!(output["changedPaths"], json!(["/src/check.txt"]));
            assert_eq!(output["content"], format!("Saved {actual} (3 bytes)"));
            assert_eq!(fs::read_to_string(&file)?, "one");
        }
        let edit = ws
            .execute_tool(
                "Edit",
                &json!({"file_path":file, "old_string":"one", "new_string":"two"}),
                "default",
            )
            .await?;
        assert_eq!(edit["changedPaths"], json!(["/src/check.txt"]));
        assert_eq!(fs::read_to_string(&file)?, "two");
        let read = ws
            .execute_tool("Read", &json!({"file_path":file}), "plan")
            .await?;
        assert_eq!(read["content"], "     1\ttwo");
        let dir = format!("{PROJECT}/src");
        let entries = ws
            .execute_tool("Read", &json!({"file_path":dir}), "plan")
            .await?;
        assert_eq!(entries["content"], format!("- {actual}"));
        for args in [
            json!({"path":dir,"pattern":"*.txt"}),
            json!({"pattern":format!("{PROJECT}/src/*.txt")}),
            json!({"pattern":"/src/*.txt"}),
        ] {
            let result = ws.execute_tool("Glob", &args, "plan").await?;
            assert_eq!(result["content"], actual.as_ref());
        }
        let grep = ws.execute_tool("Grep", &json!({"path":dir, "glob":format!("{PROJECT}/**/*.txt"),"pattern":"two","output_mode":"content"}), "plan").await?;
        assert_eq!(grep["content"], format!("{actual}:1:two"));
        let shell = ws
            .execute_tool("Bash", &json!({"command":"pwd", "cwd":dir}), "default")
            .await?;
        assert_eq!(
            shell["content"],
            format!("{}/src\n[exit code: 0]", ws.root.display())
        );
        Ok(())
    }

    #[tokio::test]
    async fn outside_paths_and_symlinks_cannot_target_another_project_or_create_shadow_files()
    -> Result<()> {
        let (_tmp, ws) = cloud()?;
        let sibling = ws.root.with_file_name("示例二");
        fs::create_dir_all(&sibling)?;
        let private = sibling.join("check.txt");
        fs::write(&private, "private")?;
        symlink(&sibling, ws.root.join("link"))?;
        for path in [
            "/home/user/projects/示例二/check.txt",
            "/home/user/projects/示例/../示例二/check.txt",
            "/home/user/.hermes/USER.md",
            "/home/user/projects/示例/link/check.txt",
            "/home/other/check.txt",
            "/workspace/user-other/check.txt",
            "/etc/passwd",
            "/tmp/check.txt",
            "../示例二/check.txt",
            private.to_str().unwrap(),
        ] {
            for (tool, args) in [
                ("Write", json!({"file_path":path,"content":"overwritten"})),
                ("Read", json!({"file_path":path})),
                ("Grep", json!({"path":path,"pattern":"private"})),
            ] {
                assert!(
                    ws.execute_tool(tool, &args, "default").await.is_err(),
                    "{tool}: {path}"
                );
            }
        }
        assert!(
            ws.execute_tool(
                "Glob",
                &json!({"pattern":"/home/user/projects/示例二/*"}),
                "plan"
            )
            .await
            .is_err()
        );
        assert!(
            ws.execute_tool("Bash", &json!({"command":"pwd","cwd":sibling}), "default")
                .await
                .is_err()
        );
        assert_eq!(fs::read_to_string(private)?, "private");
        assert_eq!(fs::read_dir(&ws.root)?.count(), 1);
        Ok(())
    }

    #[test]
    fn cloud_rpc_keeps_virtual_paths_including_system_names() -> Result<()> {
        let (_tmp, ws) = cloud()?;
        let seed = ws.fs_rpc(
            &json!({"op":"seed","files":[{"path":"/tmp/check.txt","contentBase64":"b2s="}]}),
        )?;
        assert_eq!(seed, json!({"runtime":"hermes","projectRoot":ws.root}));
        assert_eq!(ws.resolve("tmp/check.txt")?, ws.root.join("tmp/check.txt"));
        assert_eq!(
            ws.resolve(&format!("{PROJECT}/tmp/check.txt"))?,
            ws.root.join("tmp/check.txt")
        );
        ws.fs_rpc(&json!({"op":"write","path":"/tmp/check.txt","contentBase64":"dHdv"}))?;
        assert_eq!(fs::read_to_string(ws.root.join("tmp/check.txt"))?, "two");
        let entries = ws.fs_rpc(&json!({"op":"readdir","path":"/tmp"}))?;
        assert_eq!(entries["entries"][0]["path"], "/tmp/check.txt");
        let manifest = ws.fs_rpc(&json!({"op":"manifest"}))?;
        assert_eq!(manifest["files"][0]["path"], "/tmp/check.txt");
        Ok(())
    }

    #[tokio::test]
    async fn desktop_file_tools_share_one_native_workspace() -> Result<()> {
        let tmp = tempdir()?;
        let ws = Workspace::new(tmp.path().to_owned(), None, false)?;
        let path = "/src/hello.ts";
        for (name, input) in [
            (
                "Write",
                json!({"file_path":path,"content":"const x = 1;\n"}),
            ),
            (
                "Edit",
                json!({"file_path":path,"old_string":"const x = 1;","new_string":"const x = 42;"}),
            ),
        ] {
            assert!(ws.execute_tool(name, &input, "plan").await.is_err());
            let result = ws.execute_tool(name, &input, "default").await?;
            assert_eq!(result["changedPaths"], json!([path]));
        }
        let read = ws
            .execute_tool("Read", &json!({"file_path":path}), "plan")
            .await?;
        assert!(read["content"].as_str().unwrap().contains("const x = 42;"));
        let glob = ws
            .execute_tool("Glob", &json!({"pattern":"**/*.ts"}), "plan")
            .await?;
        assert_eq!(glob["content"], path);
        let grep = ws
            .execute_tool(
                "Grep",
                &json!({"pattern":"42","output_mode":"content"}),
                "plan",
            )
            .await?;
        assert_eq!(grep["content"], "/src/hello.ts:1:const x = 42;");
        Ok(())
    }

    #[tokio::test]
    async fn desktop_paths_remain_virtual() -> Result<()> {
        let tmp = tempdir()?;
        let ws = Workspace::new(tmp.path().to_owned(), None, false)?;
        assert_eq!(ws.fs_rpc(&json!({"op":"seed","files":[]}))?, json!({}));
        let path = "/home/user/projects/示例/check.txt";
        let result = ws
            .execute_tool(
                "Write",
                &json!({"file_path":path,"content":"ok"}),
                "default",
            )
            .await?;
        assert_eq!(result["content"], format!("Saved {path} (2 bytes)"));
        assert_eq!(result["changedPaths"], json!([path]));
        assert!(ws.root.join("home/user/projects/示例/check.txt").is_file());
        Ok(())
    }
}
