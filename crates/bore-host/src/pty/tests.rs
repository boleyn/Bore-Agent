use super::*;
use crate::{Server, project};

fn cloud(home: &std::path::Path, allow: bool) -> Result<Arc<Server>> {
    Ok(Server::new(
        Workspace::new(home.into(), Some(home.into()), allow)?,
        Some("owner".into()),
        None,
    ))
}

async fn until(server: &Server, ws: &Workspace, id: &Value, marker: &str) -> Result<String> {
    let mut buffer = Vec::new();
    let result = timeout(Duration::from_secs(4), async {
        loop {
            let reply = server
                .rpc(ws.clone(), &json!({"op":"pty_read", "sessionId": id}))
                .await?;
            buffer.extend(B64.decode(string(&reply, "data")?)?);
            if String::from_utf8_lossy(&buffer).contains(marker) {
                return Ok(());
            }
            ensure!(
                reply["exited"] == false,
                "unexpected shell exit: {:?}",
                String::from_utf8_lossy(&buffer)
            );
        }
    })
    .await;
    result
        .with_context(|| format!("no {marker:?} in {:?}", String::from_utf8_lossy(&buffer)))??;
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

async fn send(server: &Server, ws: &Workspace, id: &Value, text: &str) -> Result<()> {
    server
        .rpc(
            ws.clone(),
            &json!({"op":"pty_write", "sessionId":id,"data":B64.encode(text)}),
        )
        .await?;
    Ok(())
}

#[tokio::test]
async fn interactive_shell_preserves_state_resizes_and_interrupts() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = cloud(home.path(), true)?;
    let ws = project::open(server.root.clone(), "中文 空间", None)?;
    let id = server
        .rpc(ws.clone(), &json!({"op":"pty_open","cols":80,"rows":24}))
        .await?["sessionId"]
        .clone();
    let prompt = until(&server, &ws, &id, " % ").await?;
    assert!(
        prompt.contains("\x1b]133;A\x07") && prompt.contains("\x1b]0;中文 空间\x07"),
        "{prompt:?}"
    );

    send(&server, &ws, &id, "cd .. && export DEMO=Hello\r").await?;
    let next = until(&server, &ws, &id, "projects % ").await?;
    assert!(next.contains("\x1b]0;projects\x07"));
    server
        .rpc(
            ws.clone(),
            &json!({"op":"pty_resize","sessionId":id,"cols":100,"rows":31}),
        )
        .await?;
    send(
        &server,
        &ws,
        &id,
        "printf '%s:%s\\n' \"$DEMO\" \"$TERM\"; stty size\r",
    )
    .await?;
    // Readline can redraw the old prompt on SIGWINCH before running the command.
    let output = until(&server, &ws, &id, "\x1b]133;A\x07").await?;
    assert!(
        output.contains("Hello:xterm-256color") && output.contains("31 100"),
        "{output:?}"
    );

    send(&server, &ws, &id, "echo ready; sleep 20\r").await?;
    until(&server, &ws, &id, "ready\r\n").await?;
    let (reply, _) = tokio::try_join!(until(&server, &ws, &id, "projects % "), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        send(&server, &ws, &id, "\x03").await
    })?;
    assert!(reply.contains("\x1b]133;A\x07"));
    send(&server, &ws, &id, "exit\r").await?;
    timeout(Duration::from_secs(3), async {
        loop {
            let reply = server
                .rpc(ws.clone(), &json!({"op":"pty_read","sessionId":id}))
                .await
                .unwrap();
            if reply["exited"] == true {
                break;
            }
        }
    })
    .await?;
    assert!(server.terminals.0.lock().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn project_scope_input_and_expiry_are_enforced() -> Result<()> {
    let root = tempfile::tempdir()?;
    let server = cloud(root.path(), true)?;
    let ws = project::open(server.root.clone(), "one", None)?;
    let other = project::open(server.root.clone(), "two", None)?;
    let open = json!({"op":"pty_open","cols":80,"rows":24});
    let disabled = cloud(root.path(), false)?;
    let local = Server::new(ws.clone(), None, None);
    assert!(local.rpc(other.clone(), &open).await.is_err());
    assert!(disabled.rpc(ws.clone(), &open).await.is_err());
    assert!(server.rpc(server.root.clone(), &open).await.is_err());
    assert!(
        server
            .rpc(ws.clone(), &json!({"op":"pty_open","cols":0,"rows":24}))
            .await
            .is_err()
    );
    let id = server.rpc(ws.clone(), &open).await?["sessionId"].clone();
    let close = json!({"op":"pty_close","sessionId":id});
    assert!(server.rpc(other, &close).await.is_err());
    assert!(
        send(&server, &ws, &id, &"x".repeat(MAX_BYTES + 1))
            .await
            .is_err()
    );
    server.rpc(ws.clone(), &close).await?;
    assert!(server.rpc(ws.clone(), &close).await.is_err());
    server.rpc(ws, &open).await?;
    for s in server.terminals.0.lock().unwrap().values_mut() {
        s.active -= IDLE;
    }
    server.terminals.expire();
    assert!(server.terminals.0.lock().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn closing_with_a_pending_read_hangs_up_foreground_job() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = cloud(home.path(), true)?;
    let ws = project::open(server.root.clone(), "demo", None)?;
    let id = server
        .rpc(ws.clone(), &json!({"op":"pty_open","cols":80,"rows":24}))
        .await?["sessionId"]
        .clone();
    until(&server, &ws, &id, " % ").await?;
    send(
        &server,
        &ws,
        &id,
        "sh -c 'echo started; sleep .4; touch late'\r",
    )
    .await?;
    until(&server, &ws, &id, "started\r\n").await?;
    let read = json!({"op":"pty_read","sessionId": id});
    let close = json!({"op":"pty_close","sessionId": id});
    timeout(Duration::from_secs(2), async {
        tokio::try_join!(
            server.rpc(ws.clone(), &read),
            server.rpc(ws.clone(), &close)
        )
    })
    .await??;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!ws.root.join("late").exists());
    Ok(())
}
