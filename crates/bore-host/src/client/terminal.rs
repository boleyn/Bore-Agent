use anyhow::{Result, ensure};
use std::io::{self, IsTerminal, Write};

#[cfg(unix)]
struct Echo(libc::termios);
#[cfg(unix)]
impl Echo {
    fn hide() -> io::Result<Self> {
        // stdin is a verified terminal. Restore its original mode on every exit path.
        unsafe {
            let mut t = std::mem::zeroed();
            if libc::tcgetattr(0, &mut t) != 0 {
                return Err(io::Error::last_os_error());
            }
            let original = Self(t);
            t.c_lflag &= !libc::ECHO;
            if libc::tcsetattr(0, libc::TCSANOW, &t) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(original)
        }
    }
}
#[cfg(unix)]
impl Drop for Echo {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &self.0);
        }
    }
}

#[cfg(windows)]
use windows_sys::Win32::{Foundation::HANDLE, System::Console::*};
#[cfg(windows)]
struct Echo(HANDLE, u32);
#[cfg(windows)]
impl Echo {
    fn hide() -> io::Result<Self> {
        unsafe {
            let stdin = GetStdHandle(STD_INPUT_HANDLE);
            let mut old = 0;
            if GetConsoleMode(stdin, &mut old) == 0
                || SetConsoleMode(stdin, old & !ENABLE_ECHO_INPUT) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(stdin, old))
        }
    }
}
#[cfg(windows)]
impl Drop for Echo {
    fn drop(&mut self) {
        unsafe {
            SetConsoleMode(self.0, self.1);
        }
    }
}

// Stop waiting on signals without blocking runtime shutdown on an idle
// stdin. The guard belongs to the async caller so it always restores echo.
pub async fn read_line() -> Result<String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = tx.send(io::stdin().read_line(&mut line).map(|_| line));
    });
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut sig) = signal(SignalKind::terminate()) {
            sig.recv().await;
        }
    };
    #[cfg(windows)]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        line=rx=>Ok(line??),
        _=tokio::signal::ctrl_c()=>anyhow::bail!("已取消"),
        _=terminate=>anyhow::bail!("已取消"),
    }
}

pub async fn read_secret(prompt: &str) -> Result<String> {
    ensure!(io::stdin().is_terminal(), "请在本机交互式终端输入邀请链接");
    let guard = Echo::hide()?;
    eprint!("{prompt}（输入已隐藏）  ");
    io::stderr().flush()?;
    let line = read_line().await?;
    drop(guard);
    eprintln!();
    Ok(line.trim().to_owned())
}
