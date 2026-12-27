//! The Rust server supervises only the page renderer. Child
//! environments are allowlists, not copies of the server's credentials.
use anyhow::{Context, Result, bail};
use std::{env, future::Future, sync::OnceLock, time::Duration};
use tokio::process::{Child, Command};

pub struct Supervisor {
    dev: bool,
    viewer: String,
}

static MANAGED: OnceLock<Supervisor> = OnceLock::new();

/// Called before starting Tokio. dotenvy only fills unset variables.
pub fn init() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let dev = match args.as_slice() {
        [] => return Ok(()), // An external supervisor supplies the page token.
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
        // Termination must reach Next and its children together.
        #[cfg(unix)]
        cmd.process_group(0);
        cmd
    }

    fn renderer(&self) -> Command {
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
        renderer
    }
}

struct Service {
    child: Child,
    #[cfg(unix)]
    group: i32,
}

impl Service {
    fn spawn(mut command: Command) -> Result<Self> {
        let child = command.spawn().context("could not launch renderer")?;
        #[cfg(unix)]
        let group = child
            .id()
            .context("child exited before launch")?
            .try_into()?;
        Ok(Self {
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

async fn stop(renderer: &mut Service) {
    renderer.stop(false);
    if tokio::time::timeout(Duration::from_secs(6), renderer.child.wait())
        .await
        .is_err()
    {
        renderer.stop(true);
        let _ = renderer.child.wait().await;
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

async fn supervise(server: impl Future<Output = Result<()>>, mut renderer: Service) -> Result<()> {
    let result = tokio::select! {
        r = server => r,
        r = signal() => r,
        status = renderer.child.wait() => Err(anyhow::anyhow!("renderer exited unexpectedly ({})", status?)),
    };
    stop(&mut renderer).await;
    result
}

pub async fn run(server: impl Future<Output = Result<()>>) -> Result<()> {
    match managed() {
        Some(manager) => supervise(server, Service::spawn(manager.renderer())?).await,
        None => server.await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn only_renderer_runs_and_cannot_access_agent_credentials() {
        for dev in [false, true] {
            let manager = Supervisor::new(dev);
            assert_eq!(manager.viewer.len(), 64);
            let command = manager.renderer();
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
            assert!(!settings.contains_key("BORE_INTERNAL_TOKEN"));
            assert_eq!(settings["BORE_VIEW_TOKEN"], manager.viewer);
            assert_eq!(settings["__NEXT_PROCESSED_ENV"], "true");
            assert!(args.iter().any(|arg| arg == "127.0.0.1"));
            assert!(
                args.iter()
                    .any(|arg| arg == if dev { "dev" } else { "start" })
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn renderer_failure_propagates_and_shutdown_reaps_child() {
        let child = |script: &str| {
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", script])
                .process_group(0)
                .kill_on_drop(true);
            Service::spawn(command).unwrap()
        };
        let failure = supervise(std::future::pending(), child("exit 1"))
            .await
            .unwrap_err();
        assert!(failure.to_string().contains("renderer exited unexpectedly"));
        let mut renderer = child("exec sleep 30");
        stop(&mut renderer).await;
        assert!(renderer.child.try_wait().unwrap().is_some());
    }
}
