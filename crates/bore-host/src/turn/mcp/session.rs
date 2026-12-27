use super::{Plugin, Workspace};
use anyhow::{Context, Result, bail, ensure};
use bore_agent::mcp::{Discovery, Tool, call_result};
use serde_json::{Value, json};
use std::{
    env,
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
};

const MAX_FRAME: usize = 2 * 1024 * 1024;

pub(super) struct Session {
    #[cfg(unix)]
    _group: crate::workspace::Group,
    _child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next: u64,
    tools: Vec<Tool>,
}

// Resolve explicitly. Some platforms include the caller's working directory
// in executable lookup even when the child has a different working directory.
fn resolve(command: &str, paths: &[PathBuf]) -> Result<PathBuf> {
    let path = Path::new(command);
    let executable = if path.is_absolute() {
        path.to_owned()
    } else {
        paths
            .iter()
            .map(|p| {
                let p = p.join(path);
                #[cfg(windows)]
                if p.extension().is_none() {
                    return p.with_extension("exe");
                }
                p
            })
            .find(|p| p.is_file())
            .context("missing executable")?
    };
    #[cfg(windows)]
    ensure!(
        executable
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("exe")),
        "use an executable"
    );
    Ok(executable)
}

impl Session {
    pub(super) async fn open(plugin: &Plugin) -> Result<Self> {
        let Plugin {
            program,
            home,
            project,
            ..
        } = plugin;
        let mut paths = vec![home.join(".local/bin"), home.join(".cargo/bin")];
        paths.extend(
            env::split_paths(&env::var_os("PATH").unwrap_or_default())
                .filter(|p| p.is_absolute() && !p.starts_with(project)),
        );
        let mut cmd = Command::new(resolve(&program.command, &paths)?);
        cmd.args(&program.args)
            .current_dir(home)
            .env_clear()
            .env("PATH", env::join_paths(paths)?)
            .env("LANG", "C.UTF-8")
            .env("BORE_PROJECT_ROOT", project)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        cmd.env("HOME", home);
        for key in [
            "USER",
            "LOGNAME",
            "TMPDIR",
            "SystemRoot",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "TEMP",
            "TMP",
        ] {
            if let Some(v) = env::var_os(key) {
                cmd.env(key, v);
            }
        }
        if plugin.cloud {
            Workspace::set_shell_home(&mut cmd, home)?;
        }
        cmd.envs(&program.env);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn()?;
        let mut session = Self {
            #[cfg(unix)]
            _group: crate::workspace::Group(child.id().context("no pid")? as i32),
            input: child.stdin.take().context("missing stdin")?,
            output: BufReader::new(child.stdout.take().context("missing stdout")?),
            _child: child,
            next: 1,
            tools: vec![],
        };
        let init = session
            .request(
                "initialize",
                json!({
                    "protocolVersion":"2025-06-18","capabilities":{},
                    "clientInfo":{"name":"bore-host","version":env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;
        ensure!(
            matches!(
                init["protocolVersion"].as_str(),
                Some("2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25")
            ) && init["capabilities"]["tools"].is_object(),
            "unsupported MCP tools"
        );
        session
            .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?;
        let mut discovery = Discovery::default();
        let mut params = json!({});
        loop {
            let page = session.request("tools/list", params).await?;
            match discovery.push(&page).map_err(anyhow::Error::msg)? {
                Some(cursor) => params = json!({"cursor":cursor}),
                None => break,
            }
        }
        session.tools = discovery.finish();
        Ok(session)
    }

    async fn send(&mut self, frame: Value) -> Result<()> {
        let mut line = serde_json::to_vec(&frame)?;
        ensure!(line.len() < MAX_FRAME, "frame too large");
        line.push(b'\n');
        self.input.write_all(&line).await?;
        self.input.flush().await?;
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        let mut line = vec![];
        for _ in 0..128 {
            line.clear();
            (&mut self.output)
                .take(MAX_FRAME as u64 + 1)
                .read_until(b'\n', &mut line)
                .await?;
            ensure!(
                line.len() <= MAX_FRAME && line.last() == Some(&b'\n'),
                "invalid frame"
            );
            let mut msg: Value = serde_json::from_slice(&line)?;
            ensure!(msg["jsonrpc"] == "2.0", "invalid version");
            if let Some(request) = msg["method"].as_str() {
                if let Some(server_id) = msg.get("id") {
                    let reply = if request == "ping" {
                        json!({"jsonrpc":"2.0","id":server_id,"result":{}})
                    } else {
                        json!({"jsonrpc":"2.0","id":server_id,"error":{"code":-32601,"message":"Method not found"}})
                    };
                    self.send(reply).await?;
                }
                continue;
            }
            ensure!(
                msg["id"] == id && msg["result"].is_object() && msg.get("error").is_none(),
                "MCP request failed"
            );
            return Ok(msg["result"].take());
        }
        bail!("too many notifications")
    }

    pub(super) fn schemas(&self, source: &str) -> Vec<Value> {
        self.tools
            .iter()
            .map(|t| {
                json!({
                    "name":format!("mcp__{source}__{}",t.name),
                    "description":t.description,"toolset":"mcp","parameters":t.parameters,
                })
            })
            .collect()
    }

    pub(super) async fn call(&mut self, name: &str, args: &Value) -> Result<Value> {
        let Some(tool) = self.tools.iter().find(|tool| tool.name == name) else {
            return Ok(
                json!({"isError":true,"content":"Unknown local MCP tool. Check search_tools for the exact name."}),
            );
        };
        // Servers own validation of their full JSON Schema. Reject obvious
        // omissions before dispatch without attempting to resolve remote refs.
        let schema = &tool.parameters;
        if !args.is_object()
            || schema["required"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|key| key.as_str().is_none_or(|k| args.get(k).is_none()))
        {
            return Ok(json!({"isError":true,"content":"Missing required MCP tool arguments."}));
        }
        let result = self
            .request("tools/call", json!({"name":name,"arguments":args}))
            .await?;
        Ok(call_result(&result))
    }
}
