//! Chromium Native Messaging is a separate execution mode. It never enters the
//! agent loop, opens a workspace, or grants access to a tab. The connector
//! checks the user's approval, grant and origin after receiving the offer.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

#[cfg(windows)]
mod windows;

const NAME: &str = "ai.studio.browser";
const COMMAND: &str = "browser-native-host";
const MAX_FRAME: usize = 1024 * 1024;

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| matches!(byte, b'a'..=b'p'))
}

fn valid_origin(origin: &str) -> bool {
    origin
        .strip_prefix("chrome-extension://")
        .and_then(|rest| rest.strip_suffix('/'))
        .is_some_and(valid_id)
}

// Existing installers expose browser-native-host as an alias. Chromium itself
// passes only the extension origin (plus --parent-window on Windows).
pub(super) fn dispatch() -> Option<Result<()>> {
    let mut args = env::args();
    let alias = args.next().is_some_and(|arg| {
        Path::new(&arg)
            .file_stem()
            .is_some_and(|name| name == COMMAND)
    });
    let mut args = args.peekable();
    if args.peek().is_some_and(|arg| arg == COMMAND) {
        args.next();
    } else if !alias
        && !args
            .peek()
            .is_some_and(|arg| arg.starts_with("chrome-extension://"))
    {
        return None;
    }
    let args: Vec<_> = args.collect();
    Some(run(&args.iter().map(String::as_str).collect::<Vec<_>>()))
}

fn run(args: &[&str]) -> Result<()> {
    match args {
        ["register", browser, id] => register(browser, id, &env::current_exe()?),
        // Single-file connectors stay registered at their installed location.
        // They verify and materialize the embedded host on every launch.
        ["register", browser, id, "--launcher", launcher] => {
            register(browser, id, Path::new(launcher))
        }
        ["unregister", browser] => unregister(browser),
        [origin, ..] if valid_origin(origin) => session(),
        [] => session(),
        _ => bail!("invalid_browser_host_arguments"),
    }
}

#[derive(Clone, Copy)]
enum Browser {
    Chrome,
    Edge,
}

impl Browser {
    fn parse(browser: &str) -> Result<Self> {
        match browser {
            "chrome" => Ok(Self::Chrome),
            "edge" => Ok(Self::Edge),
            _ => bail!("unsupported_browser"),
        }
    }

    fn path(self) -> Result<PathBuf> {
        #[cfg(target_os = "macos")]
        let directory = home()?
            .join("Library/Application Support")
            .join(match self {
                Self::Chrome => "Google/Chrome",
                Self::Edge => "Microsoft Edge",
            })
            .join("NativeMessagingHosts");
        #[cfg(all(unix, not(target_os = "macos")))]
        let directory = match env::var_os("XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => home()?.join(".config"),
        }
        .join(match self {
            Self::Chrome => "google-chrome",
            Self::Edge => "microsoft-edge",
        })
        .join("NativeMessagingHosts");
        #[cfg(windows)]
        let directory = PathBuf::from(env::var_os("APPDATA").context("missing_appdata")?)
            .join("AI Studio/Browser")
            .join(match self {
                Self::Chrome => "chrome",
                Self::Edge => "edge",
            });
        ensure!(directory.is_absolute(), "invalid_browser_config");
        Ok(directory.join(format!("{NAME}.json")))
    }
}

fn manifest(executable: &Path, id: &str) -> Result<Value> {
    ensure!(valid_id(id), "invalid_browser_extension_id");
    ensure!(
        executable.is_absolute(),
        "invalid_browser_host_configuration"
    );
    Ok(json!({
        "name": NAME, "description": "AI Studio 共享标签页", "type": "stdio",
        "path": executable.to_str().context("invalid_browser_host_path")?,
        "allowed_origins": [format!("chrome-extension://{id}/")],
    }))
}

fn register(browser: &str, id: &str, executable: &Path) -> Result<()> {
    let payload = manifest(executable, id)?;
    let browser = Browser::parse(browser)?;
    let path = browser.path()?;
    let directory = path.parent().context("invalid_browser_config")?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(directory)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(&mut temp, &payload)?;
    temp.persist(&path)?;
    #[cfg(windows)]
    windows::register(browser, &path)?;
    Ok(())
}

fn unregister(browser: &str) -> Result<()> {
    let browser = Browser::parse(browser)?;
    let path = browser.path()?;
    #[cfg(windows)]
    windows::unregister(browser)?;
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => Ok(result?),
    }
}

#[cfg(unix)]
fn home() -> Result<PathBuf> {
    let home = PathBuf::from(env::var_os("HOME").context("missing_home")?);
    ensure!(home.is_absolute(), "invalid_home");
    Ok(home)
}

#[cfg(unix)]
async fn connect() -> Result<tokio::net::UnixStream> {
    use std::os::unix::fs::MetadataExt;
    let directory = home()?.join(".aistudio-browser");
    let info = directory.symlink_metadata()?;
    // SAFETY: geteuid takes no arguments and has no preconditions.
    let user = unsafe { libc::geteuid() };
    ensure!(
        info.is_dir() && info.mode() & 0o777 == 0o700 && info.uid() == user,
        "browser_socket_directory_not_private"
    );
    Ok(tokio::net::UnixStream::connect(directory.join("connector.sock")).await?)
}

#[cfg(windows)]
use windows::connect;

fn session() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        let connector = connect()
            .await
            .map_err(|_| anyhow::anyhow!("browser connector unavailable"))?;
        let (reader, writer) = tokio::io::split(connector);
        tokio::select! {
            result = forward(tokio::io::stdin(), writer) => result,
            result = forward(reader, tokio::io::stdout()) => result,
        }
    });
    // Tokio uses a blocking read for stdin. A connector closing first must
    // terminate this single-purpose process even with Chromium's pipe open.
    runtime.shutdown_background();
    result
}

async fn forward(
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> Result<()> {
    let mut header = [0; 4];
    let mut payload = Vec::new();
    loop {
        if input.read(&mut header[..1]).await? == 0 {
            return Ok(());
        }
        input.read_exact(&mut header[1..]).await?;
        let length = u32::from_ne_bytes(header) as usize;
        ensure!(
            (1..=MAX_FRAME).contains(&length),
            "invalid_native_browser_message"
        );
        payload.resize(length, 0);
        input.read_exact(&mut payload).await?;
        ensure!(
            serde_json::from_slice::<Value>(&payload).is_ok(),
            "invalid_native_browser_message"
        );
        output.write_all(&header).await?;
        output.write_all(&payload).await?;
        output.flush().await?;
    }
}

#[cfg(test)]
mod tests;
