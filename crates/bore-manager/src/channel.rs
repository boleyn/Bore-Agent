//! Each worker dials its own manager-owned socket. The connection runs HTTP/2
//! in reverse: the dialler serves requests and the manager opens streams.
//! Stream IDs, resets and PINGs are handled by Hyper on this single transport.
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, chown},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use axum::{
    body::{Body, Bytes, to_bytes},
    http::{Request, StatusCode},
};
use hyper::client::conn::http2::{Builder, SendRequest};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use tokio::{
    io::AsyncReadExt,
    net::{UnixListener, UnixStream},
    sync::watch,
    task::JoinHandle,
    time::{sleep, timeout},
};

type Sender = SendRequest<Body>;

pub struct Channel {
    socket: PathBuf,
    task: JoinHandle<()>,
    current: watch::Receiver<Option<Sender>>,
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.task.abort();
        let _ = fs::remove_file(&self.socket);
    }
}

impl Channel {
    pub fn listen(root: &Path, key: &str, uid: u32) -> Result<Self> {
        ensure!(crate::docker::valid_user(key), "invalid workspace");
        let folder = root.join(key);
        fs::DirBuilder::new()
            .mode(0o711)
            .recursive(true)
            .create(&folder)?;
        let meta = folder.symlink_metadata()?;
        ensure!(meta.is_dir(), "invalid control directory");
        // Take back ownership of directories from the legacy worker-listen
        // layout. The manager never follows paths provided by a worker.
        let owner = root.metadata()?.uid();
        if meta.uid() != owner {
            chown(&folder, Some(owner), None)?;
        }
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o711))?;
        let socket = folder.join("manager.sock");
        match fs::remove_file(&socket) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let listener = UnixListener::bind(&socket)?;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
        if socket.metadata()?.uid() != uid {
            chown(&socket, Some(uid), None)?;
        }
        let (tx, current) = watch::channel(None);
        let key = key.to_owned();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    sleep(Duration::from_millis(200)).await;
                    continue;
                };
                // Accept one authenticated registration at a time. Neither a
                // duplicate nor a stale close can replace a live connection.
                let _ = session(stream, &key, uid, &tx).await;
                tx.send_replace(None);
            }
        });
        Ok(Self {
            socket,
            task,
            current,
        })
    }

    pub fn connected(&self) -> bool {
        self.current
            .borrow()
            .as_ref()
            .is_some_and(|s| !s.is_closed())
    }

    pub async fn sender(&self) -> Result<Sender> {
        let mut rx = self.current.clone();
        let mut sender = timeout(Duration::from_secs(10), async {
            loop {
                if let Some(sender) = rx.borrow_and_update().as_ref().filter(|s| !s.is_closed()) {
                    return Ok::<_, anyhow::Error>(sender.clone());
                }
                rx.changed().await?;
            }
        })
        .await
        .context("worker registration timed out")??;
        sender.ready().await?;
        Ok(sender)
    }
}

async fn session(
    mut io: UnixStream,
    key: &str,
    uid: u32,
    tx: &watch::Sender<Option<Sender>>,
) -> Result<()> {
    ensure!(io.peer_cred()?.uid() == uid, "unexpected worker uid");
    let expected = format!("BORE/2 {key}\n");
    let mut hello = vec![0; expected.len()];
    timeout(Duration::from_secs(2), io.read_exact(&mut hello)).await??;
    ensure!(
        hello == expected.as_bytes(),
        "unexpected worker registration"
    );
    let (mut sender, connection) = Builder::new(TokioExecutor::new())
        .timer(TokioTimer::new())
        .keep_alive_interval(Duration::from_secs(15))
        .keep_alive_timeout(Duration::from_secs(5))
        .keep_alive_while_idle(true)
        .adaptive_window(true)
        .handshake::<_, Body>(TokioIo::new(io))
        .await?;
    // Do not publish a connection until the worker actually serves a request.
    tokio::pin!(connection);
    let health = sender.send_request(Request::get("http://worker/health").body(Body::empty())?);
    let response = tokio::select! {
        result = timeout(Duration::from_secs(3), health) => result??,
        result = &mut connection => return Ok(result?),
    };
    ensure!(
        response.status() == StatusCode::OK,
        "worker health check failed"
    );
    drop(response);
    tx.send_replace(Some(sender));
    connection.await?;
    Ok(())
}

/// Never retry a request on a new connection: a disconnected stream may have
/// already executed a tool. The external caller decides how to recover.
pub async fn forward(
    mut sender: Sender,
    endpoint: &str,
    body: Bytes,
    limit: Duration,
) -> Result<(StatusCode, Bytes)> {
    ensure!(
        matches!(endpoint, "/exec" | "/agent"),
        "unsupported worker endpoint"
    );
    let request = Request::post(format!("http://worker{endpoint}"))
        .header("content-type", "application/json")
        .body(Body::from(body))?;
    timeout(limit, async {
        let res = sender.send_request(request).await?;
        let status = res.status();
        let data = to_bytes(Body::new(res.into_body()), crate::docker::MAX_BODY).await?;
        Ok((status, data))
    })
    .await?
}
