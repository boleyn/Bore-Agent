//! A single public Rust process owns the renderer and plugin process. Child
//! environments are allowlists, not copies of the server's credentials.
use anyhow::{Context, Result, bail};
use futures_util::future::{join_all, select_all};
use std::{env, future::Future, sync::OnceLock, time::Duration};
use tokio::process::{Child, Command};

pub struct Supervisor {
    dev: bool,
    pub internal: String,
    viewer: String,
}

static MANAGED: OnceLock<Supervisor> = OnceLock::new();

/// Called before starting Tokio. dotenvy only fills unset variables.
pub fn init() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let dev = match args.as_slice() {
        [] => return Ok(()), // An external supervisor supplies the service tokens.
        [name] if name == "serve" => false,
        [name, flag] if name == "serve" && flag == "--dev" => true,
        _ => bail!("usage: bore-server [serve [--dev]]"),
    };
    match dotenvy::from_path(".env") {
        Ok(()) => {}
        Err(err) if err.not_found() => {}
        // dotenv errors may contain the entire offending line.
        Err(_) => bail!("Cannot load .env. Check its format and permissions."),
    }
    // SAFETY: this runs synchronously in main, before Tokio or any other
    // threads are created. Cookie policy and HMR use the same mode as Next.
    unsafe { env::set_var("NODE_ENV", if dev { "development" } else { "production" }) };
    MANAGED
        .set(Supervisor::new(dev))
        .map_err(|_| anyhow::anyhow!("duplicate supervisor"))?;
    Ok(())
}

pub fn managed() -> Option<&'static Supervisor> {
    MANAGED.get()
}

pub fn viewer_token() -> String {
    managed()
        .map(|s| s.viewer.clone())
        .unwrap_or_else(|| env::var("BORE_VIEW_TOKEN").unwrap_or_default())
}

pub fn address() -> String {
    env::var("BORE_LISTEN").unwrap_or_else(|_| {
        let Some(s) = managed() else {
            return "127.0.0.1:3000".into();
        };
        let addr = if s.dev { "127.0.0.1" } else { "0.0.0.0" };
        let port = env::var("PORT").unwrap_or_else(|_| "3000".into());
        format!("{addr}:{port}")
    })
}

const BASE_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "LANG",
    "TMPDIR",
    "TMP",
    "TEMP",
    "SystemRoot",
    "NEXT_TELEMETRY_DISABLED",
];
const WORKER_ENV: &[&str] = &[
    "AGENT_BASH_TIMEOUT_MS",
    "AGENT_SANDBOX_MODE",
    "API_TIMEOUT_MS",
    "BORE_HOST_BINARY",
];

fn inherit(cmd: &mut Command, keys: &[&str]) {
    for key in keys {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
}

impl Supervisor {
    fn new(dev: bool) -> Self {
        let token = || hex::encode(rand::random::<[u8; 32]>());
        Self {
            dev,
            internal: token(),
            viewer: token(),
        }
    }

    fn node(&self) -> Command {
        let mut cmd = Command::new("node");
        cmd.kill_on_drop(true).env_clear();
        inherit(&mut cmd, BASE_ENV);
        cmd.env(
            "NODE_ENV",
            if self.dev {
                "development"
            } else {
                "production"
            },
        );
        // Watchers and Next can spawn their own children. Give each service
        // its own group so termination reaches the entire tree.
        #[cfg(unix)]
        cmd.process_group(0);
        cmd
    }

    fn commands(&self) -> Vec<(&'static str, Command)> {
        let mut renderer = self.node();
        renderer
            .arg("node_modules/next/dist/bin/next")
            .env("BORE_VIEW_TOKEN", &self.viewer)
            .env("__NEXT_PROCESSED_ENV", "true")
            .env(
                "NEXT_DIST_DIR",
                if self.dev { ".next-dev" } else { ".next" },
            );
        if self.dev {
            renderer.args(["dev", "--webpack"]);
        } else {
            renderer.arg("start");
        }
        renderer.args(["-H", "127.0.0.1", "-p", "3001"]);
        let mut services = vec![("renderer", renderer)];
        let mut worker = self.node();
        if self.dev {
            let mut watcher = self.node();
            watcher.args(["scripts/build-integrations.mjs", "--watch"]);
            services.push(("integration builder", watcher));
            worker.arg("--watch");
        }
        inherit(&mut worker, WORKER_ENV);
        worker
            .arg("dist/integrations.cjs")
            .env("BORE_INTERNAL_TOKEN", &self.internal);
        let configured = |name| env::var(name).is_ok_and(|s| !s.trim().is_empty());
        if configured("WEB_SEARCH_API_URL") {
            worker.env("BORE_WEB_SEARCH_ENABLED", "1");
        }
        if configured("BORE_TOOL_EMBEDDINGS_URL") && configured("BORE_TOOL_EMBEDDINGS_MODEL") {
            worker.env("BORE_TOOL_EMBEDDINGS_ENABLED", "1");
        }
        services.push(("integration worker", worker));
        services
    }
}

struct Service {
    name: &'static str,
    child: Child,
    #[cfg(unix)]
    group: i32,
}

impl Service {
    fn spawn(name: &'static str, mut command: Command) -> Result<Self> {
        let child = command
            .spawn()
            .with_context(|| format!("could not launch {name}"))?;
        #[cfg(unix)]
        let group = child
            .id()
            .context("child exited before launch")?
            .try_into()?;
        Ok(Self {
            name,
            child,
            #[cfg(unix)]
            group,
        })
    }

    fn stop(&mut self, force: bool) {
        #[cfg(unix)]
        {
            let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
            // SAFETY: group is the positive PID of our own child, started
            // with process_group(0). A negative PID targets only its group.
            unsafe {
                libc::kill(-self.group, signal);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = force;
            let _ = self.child.start_kill();
        }
    }
}

async fn stop(services: &mut [Service]) {
    for service in &mut *services {
        service.stop(false);
    }
    let waits = join_all(services.iter_mut().map(|s| s.child.wait()));
    if tokio::time::timeout(Duration::from_secs(6), waits)
        .await
        .is_err()
    {
        for service in &mut *services {
            service.stop(true);
        }
        join_all(services.iter_mut().map(|s| s.child.wait())).await;
    }
}

async fn signal() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {
            r=tokio::signal::ctrl_c()=>r?,
            _=term.recv()=>{},
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}

async fn wait(services: &mut [Service]) -> Result<()> {
    let pending = services
        .iter_mut()
        .map(|s| Box::pin(async move { (s.name, s.child.wait().await) }));
    let ((name, status), _, _) = select_all(pending).await;
    bail!("{} exited unexpectedly ({})", name, status?)
}

pub async fn run(server: impl Future<Output = Result<()>>) -> Result<()> {
    let Some(manager) = managed() else {
        return server.await;
    };
    let mut services = Vec::new();
    for (name, command) in manager.commands() {
        match Service::spawn(name, command) {
            Ok(service) => services.push(service),
            Err(err) => {
                stop(&mut services).await;
                return Err(err);
            }
        }
    }
    let result = tokio::select! {
        r=server=>r,
        r=signal()=>r,
        r=wait(&mut services)=>r,
    };
    stop(&mut services).await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn private_workers_receive_distinct_credentials_and_dev_only_watchers() {
        for dev in [false, true] {
            let manager = Supervisor::new(dev);
            assert_ne!(manager.internal, manager.viewer);
            assert_eq!(manager.internal.len(), 64);
            let commands = manager.commands();
            assert_eq!(commands.len(), if dev { 3 } else { 2 });
            for (name, command) in commands {
                let settings: HashMap<_, _> = command
                    .as_std()
                    .get_envs()
                    .map(|(k, v)| {
                        (
                            k.to_string_lossy().into_owned(),
                            v.unwrap().to_string_lossy().into_owned(),
                        )
                    })
                    .collect();
                for protected in [
                    "JWT_SECRET",
                    "MONGODB_URI",
                    "OPENAI_API_KEY",
                    "STORAGE_SECRET_ACCESS_KEY",
                    "WEB_SEARCH_API_KEY",
                    "BORE_TOOL_EMBEDDINGS_API_KEY",
                    "NODE_OPTIONS",
                ] {
                    assert!(!settings.contains_key(protected));
                }
                let args = command
                    .as_std()
                    .get_args()
                    .map(|v| v.to_string_lossy().into_owned())
                    .collect::<Vec<_>>();
                assert_eq!(settings.contains_key("BORE_VIEW_TOKEN"), name == "renderer");
                assert_eq!(
                    settings.contains_key("BORE_INTERNAL_TOKEN"),
                    name == "integration worker"
                );
                match name {
                    "renderer" => {
                        assert_eq!(settings["BORE_VIEW_TOKEN"], manager.viewer);
                        assert_eq!(settings["__NEXT_PROCESSED_ENV"], "true");
                        assert!(args.iter().any(|arg| arg == "127.0.0.1"));
                        assert!(
                            args.iter()
                                .any(|arg| arg == if dev { "dev" } else { "start" })
                        );
                    }
                    "integration worker" => {
                        assert_eq!(settings["BORE_INTERNAL_TOKEN"], manager.internal);
                        assert!(!settings.contains_key("AGENT_SANDBOX_EXEC_TOKEN"));
                        assert_eq!(args.iter().any(|arg| arg == "--watch"), dev);
                    }
                    "integration builder" => {
                        assert!(dev && args.iter().any(|arg| arg == "--watch"))
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_child_triggers_shutdown_and_all_processes_are_reaped() {
        let child = |name, script| {
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", script])
                .process_group(0)
                .kill_on_drop(true);
            Service::spawn(name, command).unwrap()
        };
        let mut services = [child("first", "exec sleep 30"), child("failed", "exit 1")];
        let failure = wait(&mut services).await.unwrap_err();
        assert!(failure.to_string().contains("failed exited unexpectedly"));
        stop(&mut services).await;
        for service in &mut services {
            assert!(service.child.try_wait().unwrap().is_some());
        }
    }
}
