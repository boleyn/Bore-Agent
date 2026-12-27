//! Interactive PTYs for cloud workers and approved Unix CLI sessions. Keep the master
//! nonblocking so a long read never delays input, cancellation, or another tab.
use crate::workspace::{Workspace, string};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{Interest, unix::AsyncFd},
    process::Command,
    sync::{Mutex as AsyncMutex, oneshot},
    time::timeout,
};
use uuid::Uuid;

const MAX_BYTES: usize = 64 * 1024;
const IDLE: Duration = Duration::from_secs(600);
const POLL: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(crate) struct Sessions(Mutex<HashMap<Uuid, Session>>);

pub(crate) struct Session {
    pub(crate) root: PathBuf,
    active: Instant,
    pub(crate) terminal: Arc<Terminal>,
    // Dropping the registry entry signals the reaper even with a pending read.
    _stop: oneshot::Sender<()>,
}

pub(crate) struct Terminal {
    master: AsyncFd<File>,
    reader: AsyncMutex<()>,
    writer: AsyncMutex<()>,
}

impl Sessions {
    pub(crate) fn expire(&self) {
        self.0
            .lock()
            .unwrap()
            .retain(|_, s| s.active.elapsed() < IDLE);
    }

    pub(crate) async fn rpc(&self, ws: &Workspace, op: &str, frame: &Value) -> Result<Value> {
        if op == "pty_open" {
            let mut sessions = self.0.lock().unwrap();
            ensure!(sessions.len() < 8, "pty_limit");
            let id = Uuid::new_v4();
            sessions.insert(id, Session::open(ws, frame)?);
            return Ok(json!({"sessionId": id.to_string()}));
        }
        let id = Uuid::parse_str(string(frame, "sessionId")?)?;
        let terminal = {
            let mut sessions = self.0.lock().unwrap();
            let session = sessions.get_mut(&id).context("pty_not_found")?;
            ensure!(session.root == ws.root, "wrong_project");
            if op == "pty_close" {
                sessions.remove(&id);
                return Ok(json!({}));
            }
            session.active = Instant::now();
            session.terminal.clone()
        };
        let response = terminal.rpc(op, frame).await?;
        if response["exited"] == true {
            self.0.lock().unwrap().remove(&id);
        }
        Ok(response)
    }
}

impl Terminal {
    pub(crate) async fn rpc(&self, op: &str, frame: &Value) -> Result<Value> {
        match op {
            "pty_read" => return self.read().await,
            "pty_write" => {
                let raw = string(frame, "data")?;
                ensure!(raw.len() <= MAX_BYTES.div_ceil(3) * 4, "pty_bad_input");
                let data = B64.decode(raw)?;
                ensure!((1..=MAX_BYTES).contains(&data.len()), "pty_bad_input");
                timeout(POLL, self.write(&data))
                    .await
                    .context("pty_write_timeout")??;
            }
            "pty_resize" => resize(self.master.get_ref(), frame)?,
            _ => bail!("unknown_op"),
        }
        Ok(json!({}))
    }
}

impl Session {
    fn open(ws: &Workspace, frame: &Value) -> Result<Self> {
        let home = ws.home.as_deref().context("cloud_project_required")?;
        let mut shell = Command::new("/bin/bash");
        shell
            .args(["--noprofile", "--norc", "-i"])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").context("missing_path")?)
            .env("SHELL", "/bin/bash")
            .env("LANG", if cfg!(target_os = "macos") { "en_US.UTF-8" } else { "C.UTF-8" })
            // Use data expansion, never interpolate the name into shell syntax.
            .env("PROMPT_COMMAND", r#"__bore_dir=${PWD##*/}; __bore_dir=${__bore_dir:-/}; __bore_dir=${__bore_dir//[[:cntrl:]]/?}; printf '\033]133;A\007\033]0;%s\007' "$__bore_dir""#)
            .env("PS1", r"\u@\h ${__bore_dir} % ");
        Workspace::set_shell_home(&mut shell, home)?;
        Self::spawn(shell, &ws.root, frame)
    }

    pub(crate) fn local(root: &Path, frame: &Value) -> Result<Self> {
        // Only trust the local user's shell. The gateway never selects the
        // executable, environment, home directory or startup commands.
        let program = std::env::var_os("SHELL")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file())
            .unwrap_or_else(|| {
                if cfg!(target_os = "macos") {
                    "/bin/zsh".into()
                } else {
                    "/bin/sh".into()
                }
            });
        let home = std::env::var_os("HOME").context("missing_home")?;
        Self::spawn(
            Self::login_shell(&program, Path::new(&home), root)?,
            root,
            frame,
        )
    }

    fn login_shell(program: &Path, home: &Path, root: &Path) -> Result<Command> {
        ensure!(home.is_absolute(), "invalid_home");
        let mut shell = Command::new(program);
        shell
            .args(["-l", "-i"])
            .env_clear()
            .env("HOME", home)
            .env("SHELL", program)
            .env("PWD", root);
        for name in [
            "PATH",
            "TMPDIR",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "XDG_RUNTIME_DIR",
        ] {
            if let Some(value) = std::env::var_os(name) {
                shell.env(name, value);
            }
        }
        // A relative config directory could cause startup scripts to be
        // loaded from the repository instead of the local user's profile.
        for name in ["ZDOTDIR", "XDG_CONFIG_HOME"] {
            if let Some(path) = std::env::var_os(name).filter(|p| Path::new(p).is_absolute()) {
                shell.env(name, path);
            }
        }
        Ok(shell)
    }

    fn spawn(mut shell: Command, root: &Path, frame: &Value) -> Result<Self> {
        let (master, slave) = pair()?;
        resize(&master, frame)?;
        // SAFETY: this nonblocking File stays owned by AsyncFd with a stable fd.
        let master = unsafe { AsyncFd::register(master)? };
        shell
            .current_dir(root)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .stdin(slave)
            .kill_on_drop(true);
        for name in ["USER", "LOGNAME"] {
            if let Some(value) = std::env::var_os(name) {
                shell.env(name, value);
            }
        }
        // SAFETY: stdin has already been redirected to the slave in this child.
        // login_tty starts a new session, acquires its controlling terminal and
        // duplicates it onto stdout and stderr before exec.
        unsafe {
            shell.pre_exec(|| {
                if libc::login_tty(libc::STDIN_FILENO) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = shell.spawn()?;
        let (stop, closed) = oneshot::channel();
        tokio::spawn(async move {
            tokio::select! {
                _ = child.wait() => {},
                _ = closed => {
                    // An interactive shell propagates SIGHUP to its jobs. Do not
                    // wait indefinitely if the shell traps it or was replaced.
                    if let Some(pid) = child.id() {
                        // SAFETY: the child is owned and has not been reaped.
                        unsafe { libc::kill(pid as libc::pid_t, libc::SIGHUP); }
                        let _ = timeout(Duration::from_secs(1), child.wait()).await;
                    }
                }
            }
        });
        Ok(Self {
            root: root.to_owned(),
            active: Instant::now(),
            terminal: Arc::new(Terminal {
                master,
                reader: AsyncMutex::new(()),
                writer: AsyncMutex::new(()),
            }),
            _stop: stop,
        })
    }
}

impl Terminal {
    async fn read(&self) -> Result<Value> {
        let _guard = self.reader.try_lock().context("pty_read_busy")?;
        let mut buffer = vec![0; MAX_BYTES];
        let read = self
            .master
            .async_io(Interest::READABLE, |mut fd| fd.read(&mut buffer));
        let n = match timeout(POLL, read).await {
            Err(_) => return Ok(json!({"data":"","exited":false})),
            Ok(Ok(n)) => n,
            // Linux reports EIO when the final slave descriptor is closed.
            Ok(Err(e)) if e.raw_os_error() == Some(libc::EIO) => 0,
            Ok(Err(e)) => return Err(e.into()),
        };
        Ok(json!({"data": B64.encode(&buffer[..n]), "exited": n == 0}))
    }

    async fn write(&self, mut input: &[u8]) -> Result<()> {
        let _guard = self.writer.lock().await;
        while !input.is_empty() {
            let n = self
                .master
                .async_io(Interest::WRITABLE, |mut fd| fd.write(input))
                .await?;
            ensure!(n > 0, "pty_closed");
            input = &input[n..];
        }
        Ok(())
    }
}

fn resize(master: &File, frame: &Value) -> Result<()> {
    let cols = frame["cols"].as_u64().context("pty_bad_size")?;
    let rows = frame["rows"].as_u64().context("pty_bad_size")?;
    ensure!(
        (2..=1000).contains(&cols) && (1..=500).contains(&rows),
        "pty_bad_size"
    );
    let size = libc::winsize {
        ws_col: cols as u16,
        ws_row: rows as u16,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: the kernel reads the initialized winsize during this call.
    if unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &size) } == -1 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn pair() -> io::Result<(File, File)> {
    // Atomically set CLOEXEC on both fds in this multi-threaded worker.
    let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
    // SAFETY: successful calls each return a fresh fd owned once by File.
    unsafe {
        let fd = libc::posix_openpt(flags | libc::O_NONBLOCK);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let master = File::from_raw_fd(fd);
        if libc::grantpt(fd) != 0 || libc::unlockpt(fd) != 0 {
            return Err(io::Error::last_os_error());
        }
        let slave = libc::ioctl(fd, libc::TIOCGPTPEER, flags);
        if slave < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((master, File::from_raw_fd(slave)))
    }
}

#[cfg(not(target_os = "linux"))]
fn pair() -> io::Result<(File, File)> {
    use std::ptr::null_mut;
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty initializes two independent fds on success.
    unsafe {
        if libc::openpty(&mut master, &mut slave, null_mut(), null_mut(), null_mut()) != 0 {
            return Err(io::Error::last_os_error());
        }
        let pair = (File::from_raw_fd(master), File::from_raw_fd(slave));
        if libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC) < 0
            || libc::fcntl(slave, libc::F_SETFD, libc::FD_CLOEXEC) < 0
            || libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK) < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(pair)
    }
}

#[cfg(test)]
mod tests;
