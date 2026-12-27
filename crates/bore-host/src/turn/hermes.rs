//! One official Hermes process per cloud turn. Its only channel to the
//! authenticated gateway is this JSON-lines bridge. Neither credentials nor
//! the manager socket are forwarded to the model.
use super::{Bridge, Host, ask};
mod state;
use crate::workspace::Group;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use state::TurnState;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

const PYTHON: &str = "/opt/hermes/venv/bin/python";
const RUNNER: &str = "/opt/bore/hermes-runtime/runner.py";
const MAX_FRAME: usize = 32 << 20;
const INVALID: &str = "hermes_invalid_frame";

fn profile(home: &Path) -> Result<PathBuf> {
    ensure!(home.symlink_metadata()?.is_dir(), "invalid_home");
    let dir = home.join(".hermes");
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    ensure!(dir.symlink_metadata()?.is_dir(), "invalid_hermes_home");
    Ok(dir)
}

/// A missing image component must not look like a healthy cloud worker.
pub(crate) fn check_install(home: &Path) -> Result<()> {
    ensure!(
        std::env::var("BORE_CLOUD_RUNTIME").as_deref() == Ok("hermes")
            && Path::new(PYTHON).is_file()
            && Path::new(RUNNER).is_file(),
        "hermes_runtime_unavailable"
    );
    profile(home)?;
    Ok(())
}

pub(super) async fn run(input: Value, host: &Bridge) -> Result<Value, String> {
    let mut cmd = Command::new(PYTHON);
    cmd.args(["-I", "-u", RUNNER]);
    launch(cmd, input, host).await
}

async fn launch(mut cmd: Command, input: Value, host: &Bridge) -> Result<Value, String> {
    let home = host.ws.home.as_deref().ok_or("hermes_missing_home")?;
    let dir = profile(home).map_err(|_| "invalid_hermes_home")?;
    // Kill the process group before dropping this guard. Python cannot clean
    // up its temporary skills and resources when a turn is cancelled.
    let scratch = tempfile::Builder::new()
        .prefix("bore-hermes-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
        .map_err(|_| "hermes_tmpdir_failed")?;
    let input = super::knowledge::prepare(input, &dir, scratch.path())
        .map_err(|_| "hermes_profile_failed")?;
    let mut child = cmd
        .current_dir(&host.ws.root)
        .env_clear()
        .env("HOME", home)
        .env("HERMES_HOME", &dir)
        .env("HERMES_DISABLE_LAZY_INSTALLS", "1")
        .env("TMPDIR", scratch.path())
        .env("LANG", "C.UTF-8")
        .env("PATH", "/opt/hermes/venv/bin:/usr/local/bin:/usr/bin:/bin")
        .process_group(0)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "hermes_start_failed")?;
    let _group = Group(child.id().ok_or("hermes_start_failed")? as i32);
    let mut input_pipe = child.stdin.take().ok_or("hermes_start_failed")?;
    let mut output_pipe = BufReader::new(child.stdout.take().ok_or("hermes_start_failed")?);
    let result = serve(&mut output_pipe, &mut input_pipe, input, host).await?;
    drop(input_pipe);
    // Give the interpreter a short window to flush state on normal completion.
    // On cancellation the owning turn is dropped, killing the entire group.
    let _ = timeout(Duration::from_secs(2), child.wait()).await;
    Ok(result)
}

async fn write_frame(pipe: &mut (impl AsyncWrite + Unpin), frame: &Value) -> Result<(), String> {
    let mut raw = serde_json::to_vec(frame).map_err(|_| INVALID)?;
    if raw.len() > MAX_FRAME {
        return Err("hermes_frame_too_large".into());
    }
    raw.push(b'\n');
    pipe.write_all(&raw).await.map_err(|_| "hermes_closed")?;
    pipe.flush().await.map_err(|_| "hermes_closed".into())
}

async fn read_frame(pipe: &mut (impl AsyncBufRead + Unpin)) -> Result<Value, String> {
    let mut raw = Vec::new();
    let n = pipe
        .take((MAX_FRAME + 1) as u64)
        .read_until(b'\n', &mut raw)
        .await
        .map_err(|_| "hermes_closed")?;
    if n == 0 {
        return Err("hermes_stopped".into());
    }
    if raw.last() != Some(&b'\n') {
        return Err(INVALID.into());
    }
    serde_json::from_slice(&raw).map_err(|_| INVALID.into())
}

async fn serve(
    reader: &mut (impl AsyncBufRead + Unpin),
    writer: &mut (impl AsyncWrite + Unpin),
    mut input: Value,
    host: &Bridge,
) -> Result<Value, String> {
    let mut state = TurnState::new(&mut input);
    write_frame(writer, &input).await?;
    drop(input);
    loop {
        let mut frame = read_frame(reader).await?;
        let response = match frame["type"].as_str() {
            Some("model" | "more") => state.model(host, frame).await?,
            Some("tool") => state.dispatch(host, &frame).await?,
            Some("text" | "reasoning" | "tool_start" | "tool_end") => {
                state.callback(host, frame).await?;
                continue;
            }
            Some("done") if frame["result"].is_object() => {
                return state.finish(host, frame["result"].take()).await;
            }
            // Never forward arbitrary stderr, Python exceptions or model bodies.
            Some("error") => return Err("hermes_agent_failed".into()),
            _ => return Err(INVALID.into()),
        };
        write_frame(writer, &response).await?;
    }
}

async fn tool(
    host: &Bridge,
    frame: &Value,
    mode: &mut String,
    subagent: bool,
) -> Result<Value, String> {
    let id = frame["id"].as_str().ok_or(INVALID)?;
    let name = frame["name"].as_str().ok_or(INVALID)?;
    let args = &frame["input"];
    if !args.is_object() || id.is_empty() || name.is_empty() {
        return Err(INVALID.into());
    }
    let effective = if name == "call_dynamic_tool" {
        args["tool_name"].as_str().ok_or(INVALID)?
    } else {
        name
    };
    // The process can request actions but cannot authorize a mode transition.
    // ExitPlanMode must be approved through the real gateway interaction.
    if frame.get("mode").is_some_and(|m| m != mode.as_str())
        || effective == "call_dynamic_tool"
        || (subagent && bore_agent::parent_only_tool(effective))
        || (mode == "plan"
            && matches!(
                effective,
                "Bash" | "DeviceBash" | "Write" | "Edit" | "LocalBrowser"
            ))
        || (mode == "plan"
            && subagent
            && !matches!(
                effective,
                "Read" | "Glob" | "Grep" | "WebSearch" | "WebFetch" | "search_tools"
            ))
        || (mode != "plan" && effective == "ExitPlanMode")
    {
        return Ok(json!({"content":"Tool disabled in this permission mode","isError":true}));
    }
    let result = host.tool(name, id, args.clone(), mode).await?;
    if effective == "ExitPlanMode" && result["approved"] == true && result["isError"] != true {
        *mode = "default".into();
    }
    Ok(result)
}

#[cfg(test)]
mod tests;
