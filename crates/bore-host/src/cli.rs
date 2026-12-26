use crate::{turn::Turn, workspace::Workspace};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::env;
use tokio::io::{AsyncWriteExt, stdout};

fn function(name: &str, desc: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "type":"function",
        "function":{
            "name":name, "description":desc,
            "parameters":{"type":"object","properties":properties,"required":required}
        }
    })
}

fn native_tools() -> Vec<Value> {
    let text = json!({"type":"string"});
    let count = json!({"type":"integer","minimum":1});
    let boolean = json!({"type":"boolean"});
    vec![
        function(
            "Read",
            "Read a file with 1-based line numbers, or list a directory. Use char_offset for long lines.",
            json!({
                "file_path":text, "offset":count, "limit":count,
                "char_offset":{"type":"integer","minimum":0}, "char_limit":count
            }),
            &["file_path"],
        ),
        function(
            "Write",
            "Create or overwrite a UTF-8 file.",
            json!({
                "file_path":text, "content":text
            }),
            &["file_path", "content"],
        ),
        function(
            "Edit",
            "Replace exact text in a UTF-8 file. Use a unique match unless replacing all.",
            json!({
                "file_path":text, "old_string":text, "new_string":text, "replace_all":boolean
            }),
            &["file_path", "old_string", "new_string"],
        ),
        function(
            "Glob",
            "Find workspace paths by glob pattern.",
            json!({
                "pattern":text, "path":text
            }),
            &["pattern"],
        ),
        function(
            "Grep",
            "Find text using a regular expression. Optionally filter by glob.",
            json!({
                "pattern":text, "path":text, "glob":text, "case_insensitive":boolean,
                "output_mode":{"type":"string","enum":["files_with_matches","content","count"]}
            }),
            &["pattern"],
        ),
        function(
            "Bash",
            "Run a native shell command in the workspace. timeout is milliseconds.",
            json!({
                "command":text, "cwd":text, "timeout":count
            }),
            &["command"],
        ),
    ]
}

fn required(name: &str) -> Result<String> {
    env::var(name)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("Set {name} for bore-host run"))
}

pub async fn run(prompt: String) -> Result<()> {
    ensure!(!prompt.trim().is_empty(), "Usage: bore-host run <prompt>");
    required("BORE_MODEL_BASE_URL")?;
    let model = required("BORE_MODEL_NAME")?;
    let ws = Workspace::new(env::current_dir()?, None, true)?;
    eprintln!("Bore 本地模式 · 工作目录 {}", ws.root.display());
    eprintln!("允许读写文件并自动执行命令。命令拥有当前用户的宿主权限，可访问工作目录以外的路径。");
    let tools = native_tools();
    let names: Vec<_> = tools.iter().map(|t| &t["function"]["name"]).collect();
    let shell = if cfg!(windows) { "PowerShell" } else { "bash" };
    let input = json!({
        "model":model,
        "systemPrompt":format!("You are Bore, a local coding agent. Work in the current directory. File tools and cwd use virtual paths rooted at /. Commands use {shell} on the user's host: use relative paths, respect the requested scope, and avoid exposing secrets. Check results before reporting success."),
        "messages":[{"role":"user","content":prompt}],
        "tools":tools, "hostTools":names
    });
    let turn = Turn::start(ws, input);
    let mut turn = turn.lock().await;
    let mut output = stdout();
    let mut text_open = false;
    let interrupt = tokio::signal::ctrl_c();
    tokio::pin!(interrupt);
    loop {
        let frame = tokio::select! {
            result = &mut interrupt => { result?; bail!("cancelled"); }
            frame = turn.exchange(None) => frame,
        };
        for event in frame["events"].as_array().into_iter().flatten() {
            let data = &event["data"];
            match data["subtype"].as_str() {
                Some("text_delta") => {
                    output
                        .write_all(data["text"].as_str().unwrap_or_default().as_bytes())
                        .await?;
                    output.flush().await?;
                    text_open = true;
                }
                Some("tool_result") => {
                    if text_open {
                        output.write_all(b"\n").await?;
                        text_open = false;
                    }
                    let state = if data["is_error"] == true {
                        "failed"
                    } else {
                        "ok"
                    };
                    eprintln!("[{}] {state}", data["name"].as_str().unwrap_or("tool"));
                }
                _ => {}
            }
        }
        match frame["type"].as_str() {
            Some("poll") => continue,
            Some("done") => {
                if text_open {
                    output.write_all(b"\n").await?;
                }
                output.flush().await?;
                if let Some(reason @ ("iteration_limit" | "length" | "content_filter")) =
                    frame["result"]["stopReason"].as_str()
                {
                    bail!("Agent stopped before completion ({reason})")
                }
                return Ok(());
            }
            Some("error") => bail!("{}", frame["error"].as_str().unwrap_or("agent failed")),
            _ => bail!("unexpected remote request in local mode"),
        }
    }
}
