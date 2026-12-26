//! One official Hermes process per cloud turn. Its only channel to the
//! authenticated gateway is this JSON-lines bridge. Neither credentials nor
//! the manager socket are forwarded to the model.
use super::{Bridge, Host, ask};
use crate::workspace::Group;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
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
    let mut child = cmd
        .current_dir(&host.ws.root)
        .env_clear()
        .env("HOME", home)
        .env("HERMES_HOME", dir)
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
    input: Value,
    host: &Bridge,
) -> Result<Value, String> {
    let mut mode = input["permissionMode"]
        .as_str()
        .unwrap_or("default")
        .to_owned();
    let subagent = input["isSubagent"] == true;
    write_frame(writer, &input).await?;
    drop(input);
    loop {
        let mut frame = read_frame(reader).await?;
        let response = match frame["type"].as_str() {
            Some("model") if frame["body"].is_object() => ask(&host.tx, frame).await?,
            Some("more") => ask(&host.tx, frame).await?,
            Some("tool") => tool(host, &frame, &mut mode, subagent).await?,
            Some("event") if frame["data"].is_object() => {
                let event = frame["event"].as_str().ok_or(INVALID)?.to_owned();
                host.emit(&event, frame["data"].take()).await?;
                continue;
            }
            Some("done") if frame["result"].is_object() => return Ok(frame["result"].take()),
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
mod tests {
    use super::*;
    use crate::{turn::Reply, workspace::Workspace};
    use std::os::unix::fs::symlink;
    use tempfile::{TempDir, tempdir};
    use tokio::sync::mpsc;

    fn fixture() -> (TempDir, Bridge, mpsc::Receiver<(Value, Option<Reply>)>) {
        let dir = tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let project = home.join("projects/测试");
        fs::create_dir_all(&project).unwrap();
        let (tx, rx) = mpsc::channel(8);
        let host = Bridge {
            ws: Workspace::new(project, Some(home), true).unwrap(),
            tx,
            allowed: ["Write".to_owned()].into(),
            direct: None,
        };
        (dir, host, rx)
    }

    fn script(src: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.env("BORE_MODEL_KEY", "do-not-inherit")
            .args(["-ec", src]);
        cmd
    }

    #[tokio::test]
    async fn child_uses_scoped_home_and_bidirectional_frames() {
        let (_dir, host, mut rx) = fixture();
        let cmd = script(
            r#"
            test -z "$BORE_MODEL_KEY"
            test "$HOME/.hermes" = "$HERMES_HOME"
            test "$HOME/projects/测试" = "$PWD"
            echo private > "$HERMES_HOME/MEMORY.md"
            echo "$TMPDIR" > "$HERMES_HOME/tmpdir"
            touch "$TMPDIR/skill"
            read -r input
            test "$input" = '{"model":"fixture"}'
            echo '{"type":"event","event":"status","data":{"phase":"test"}}'
            echo '{"type":"model","body":{"messages":[]}}'
            read -r result
            test "$result" = '{"done":false}'
            echo '{"type":"more"}'
            read -r result
            test "$result" = '{"done":true}'
            echo '{"type":"tool","name":"Write","id":"t1","input":{"file_path":"/ok","content":"你好"}}'
            read -r result
            test -n "$result"
            echo '{"type":"done","result":{"assistantText":"ok"}}'
        "#,
        );
        let runner = launch(cmd, json!({"model":"fixture"}), &host);
        let gateway = async {
            let (event, reply) = rx.recv().await.unwrap();
            assert!(reply.is_none());
            assert_eq!(event["data"]["phase"], "test");
            for (kind, done) in [("model", false), ("more", true)] {
                let (frame, reply) = rx.recv().await.unwrap();
                assert_eq!(frame["type"], kind);
                reply.unwrap().send(json!({"done":done})).unwrap();
            }
            let (event, reply) = rx.recv().await.unwrap();
            assert!(reply.is_none());
            assert_eq!(event["data"]["phase"], "host_files");
        };
        let (result, ()) = timeout(Duration::from_secs(5), async {
            tokio::join!(runner, gateway)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap()["assistantText"], "ok");
        assert_eq!(fs::read_to_string(host.ws.root.join("ok")).unwrap(), "你好");
        let home = host.ws.home.clone().unwrap();
        let root = Workspace::new(home.clone(), Some(home.clone()), true).unwrap();
        assert!(home.join(".hermes/MEMORY.md").is_file());
        let scratch = fs::read_to_string(home.join(".hermes/tmpdir")).unwrap();
        assert!(!Path::new(scratch.trim()).exists());
        // Neither path used for automatic hydration may overwrite the profile.
        let stale = json!([{"path":"/.hermes/MEMORY.md","contentBase64":"b2xk"}]);
        assert!(root.seed(&stale, true).is_err());
        assert!(
            host.ws
                .fs_rpc(&json!({"op":"seed","files":[],"runtime":stale}))
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(home.join(".hermes/MEMORY.md")).unwrap(),
            "private\n"
        );
        let snapshot = root.snapshot(false).unwrap();
        assert_eq!(snapshot["files"].as_array().unwrap().len(), 1);
        assert_eq!(snapshot["files"][0]["path"], "projects/测试/ok");
    }

    #[tokio::test]
    async fn general_children_cannot_relay_parent_connections() {
        let (_dir, host, mut rx) = fixture();
        let mut mode = "default".to_owned();
        for name in [
            "DeviceBash",
            "LocalBrowser",
            "mcp__books__list",
            "MCP__BOOKS__LIST",
        ] {
            for frame in [
                json!({"name":name,"id":"direct","input":{}}),
                json!({"name":"call_dynamic_tool","id":"dynamic","input":{"tool_name":name,"arguments":{}}}),
            ] {
                let blocked = tokio::time::timeout(
                    Duration::from_secs(1),
                    tool(&host, &frame, &mut mode, true),
                )
                .await
                .unwrap()
                .unwrap();
                assert_eq!(blocked["isError"], true);
                assert!(rx.try_recv().is_err());
            }
        }
    }

    #[tokio::test]
    async fn only_gateway_approval_unlocks_writes() {
        let (_dir, host, mut rx) = fixture();
        let mut mode = "plan".to_owned();
        let exit = json!({"name":"call_dynamic_tool","id":"t1","input":{"tool_name":"ExitPlanMode","arguments":{}}});
        let mut write = json!({"name":"call_dynamic_tool","id":"t2","input":{"tool_name":"Write","arguments":{"file_path":"/ok","content":"saved"}}});
        assert_eq!(
            tool(&host, &write, &mut mode, false).await.unwrap()["isError"],
            true
        );
        write["mode"] = json!("default");
        assert_eq!(
            tool(&host, &write, &mut mode, false).await.unwrap()["isError"],
            true
        );
        assert_eq!(
            tool(&host, &exit, &mut mode, true).await.unwrap()["isError"],
            true
        );
        assert!(!host.ws.root.join("ok").exists());
        for approved in [false, true] {
            let (r, ()) = tokio::join!(tool(&host, &exit, &mut mode, false), async {
                let (frame, reply) = rx.recv().await.unwrap();
                assert_eq!(frame["mode"], "plan");
                reply.unwrap().send(json!({"approved":approved})).unwrap();
            });
            assert_eq!(r.unwrap()["approved"], approved);
            assert_eq!(mode, if approved { "default" } else { "plan" });
            tool(&host, &write, &mut mode, false).await.unwrap();
            assert_eq!(host.ws.root.join("ok").exists(), approved);
        }
    }

    #[tokio::test]
    async fn cancellation_stops_child_and_descendants() {
        let (_dir, host, _rx) = fixture();
        let root = host.ws.root.clone();
        let cmd = script(
            r#"
            read -r input
            mkdir "$TMPDIR/skills"
            echo private > "$TMPDIR/skills/SKILL.md"
            echo "$TMPDIR" > tmpdir
            (sleep 0.4; touch late) & touch started; wait
            "#,
        );
        let task = tokio::spawn(async move { launch(cmd, json!({}), &host).await });
        timeout(Duration::from_secs(5), async {
            while !root.join("started").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let scratch = PathBuf::from(fs::read_to_string(root.join("tmpdir")).unwrap().trim());
        assert_eq!(
            scratch.metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(scratch.join("skills/SKILL.md").is_file());
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(!scratch.exists());
        tokio::time::sleep(Duration::from_millis(550)).await;
        assert!(!root.join("late").exists());
    }

    #[tokio::test]
    async fn invalid_process_output_does_not_reveal_details_or_switch_engines() {
        let (_dir, host, mut rx) = fixture();
        for (payload, expected) in [
            ("traceback with private data", INVALID),
            (
                r#"{"type":"error","error":"private data"}"#,
                "hermes_agent_failed",
            ),
        ] {
            let cmd = script(&format!("read -r input; echo '{payload}'"));
            assert_eq!(launch(cmd, json!({}), &host).await.unwrap_err(), expected);
        }
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn profile_is_per_user_and_refuses_symlinks() {
        let a = tempdir().unwrap();
        let b = tempdir().unwrap();
        let dir = profile(a.path()).unwrap();
        assert_eq!(profile(a.path()).unwrap(), dir);
        symlink(dir, b.path().join(".hermes")).unwrap();
        assert!(profile(b.path()).is_err());
    }
}
