//! The cloud worker is a dialler. It exposes no listening socket or HTTP port.
//! The manager is the HTTP/2 client on the outbound connection.
use std::{path::Path, time::Duration};

use anyhow::Result;
use axum::Router;
use hyper::server::conn::http2::Builder;
use hyper_util::{
    rt::{TokioExecutor, TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use tokio::{
    io::AsyncWriteExt,
    net::UnixStream,
    time::{Instant, sleep},
};

pub async fn run(path: &Path, owner: &str, router: Router) -> Result<()> {
    let mut delay = Duration::from_millis(100);
    loop {
        let since = Instant::now();
        let _ = serve(path, owner, router.clone()).await;
        if since.elapsed() >= Duration::from_secs(5) {
            delay = Duration::from_millis(100);
        }
        sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(2));
    }
}

async fn serve(path: &Path, owner: &str, router: Router) -> Result<()> {
    let mut stream = UnixStream::connect(path).await?;
    stream
        .write_all(format!("BORE/2 {owner}\n").as_bytes())
        .await?;
    Builder::new(TokioExecutor::new())
        .timer(TokioTimer::new())
        .keep_alive_interval(Duration::from_secs(15))
        .keep_alive_timeout(Duration::from_secs(5))
        .adaptive_window(true)
        .max_concurrent_streams(128)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncReadExt, net::UnixListener, time::timeout};

    #[tokio::test]
    async fn dials_and_reregisters_when_manager_restarts() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("manager.sock");
        let owner = "user-0123456789abcdef01234567";
        let worker_path = path.clone();
        let worker =
            tokio::spawn(async move { run(&worker_path, owner, Router::new()).await.unwrap() });
        timeout(Duration::from_secs(5), async {
            for _ in 0..2 {
                let listener = UnixListener::bind(&path).unwrap();
                let (mut stream, _) = listener.accept().await.unwrap();
                let expected = format!("BORE/2 {owner}\n");
                let mut hello = vec![0; expected.len()];
                stream.read_exact(&mut hello).await.unwrap();
                assert_eq!(hello, expected.as_bytes());
                drop(listener);
                std::fs::remove_file(&path).unwrap();
                drop(stream);
            }
        })
        .await
        .unwrap();
        worker.abort();
    }
}
