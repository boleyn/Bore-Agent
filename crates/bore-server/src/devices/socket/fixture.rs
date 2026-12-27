//! Exercise the native gateway with a real Go connector and bore-host.
//! Only ticket issuance and the approved grant are held in memory here.
use super::*;

async fn connect(
    State(key): State<String>,
    h: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse> {
    if header(&h, "authorization").and_then(|h| h.strip_prefix("Bearer ")) != Some(key.as_str()) {
        return Err(invalid());
    }
    let (peer, rx) = Peer::new(&h, "owner".into(), now() + 120_000);
    Ok(ws.on_upgrade(move |mut socket| async move {
        PEERS.lock().unwrap().insert("desktop".into(), peer.clone());
        tokio::select! {
            _=peer.stop.cancelled()=>{},
            _=peer.serve(&mut socket,rx,"desktop",|_|async{Err(invalid())})=>{},
        }
        PEERS.lock().unwrap().remove("desktop");
    }))
}

async fn command(session: &desktop::Session, frame: Value) -> Value {
    let response = session
        .exchange(json!({
            "protocolVersion":2,"runId":id(),"op":"rpc","frame":frame
        }))
        .await
        .unwrap();
    assert_eq!(response["ok"], true);
    assert_eq!(response["protocolVersion"], 1);
    response
}

#[tokio::test]
#[ignore = "requires Go and BORE_HOST_TEST_BINARY"]
async fn desktop_bridge() {
    use std::{fs, path::Path};
    use tokio::{process::Command, time::sleep};

    let exe = std::env::var("BORE_HOST_TEST_BINARY").unwrap();
    assert!(Path::new(&exe).is_absolute() && Path::new(&exe).is_file());
    let key = URL64.encode(rand::random::<[u8; 32]>());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "ws://{}/local-device/connect",
        listener.local_addr().unwrap()
    );
    let app = Router::new()
        .route("/local-device/connect", get(connect))
        .with_state(key.clone());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let temp = tempfile::Builder::new()
        .prefix("bore-bridge-")
        .tempdir()
        .unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut go = Command::new("go")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../projects/local-device"))
        .args([
            "test",
            "-count=1",
            "-run",
            "^TestDesktopBridge$",
            "./internal/connector",
        ])
        .env("BORE_HOST_BINARY", exe)
        .env("BORE_TEST_ROOT", &root)
        .env("BORE_MODEL_BASE_URL", "")
        .env("BORE_TEST_WEB_GATEWAY", url)
        .env("BORE_TEST_BRIDGE_TOKEN", key)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let connection = timeout(Duration::from_secs(90), async {
        loop {
            if let Ok(peer) = peer("owner", "desktop") {
                break peer;
            }
            assert!(go.try_wait().unwrap().is_none(), "Go connector quit early");
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let grant = json!({"grantId":"lease","version":1,"appId":"app","chatId":"chat",
        "sourceTarget":"project:app","teamId":"owner","memberId":"owner","deviceId":"desktop",
        "workdir":"","expiresAt":0,"revoked":false});
    let grant = connection
        .call(json!({"type":"grant_request","grantId":"lease","grant":grant}))
        .await
        .unwrap();
    assert_eq!(grant["workdir"], root.to_str().unwrap());
    let mut doc = bson::to_document(&grant).unwrap();
    doc.extend(doc! {"capabilities":["exec"],"locallyApproved":true});
    let req = json!({"deviceId":"desktop","projectToken":"app","grantId":"lease","workdir":root});
    let session = desktop::Session::open(req, move |r| {
        std::future::ready(runtime::verify("owner", &r, &doc))
    })
    .await
    .unwrap();
    fs::create_dir_all(root.join("skills/custom")).unwrap();
    fs::write(root.join("skills/custom/SKILL.md"), "custom").unwrap();
    command(
        &session,
        json!({"op":"seed","files":[],"runtime":[
            {"path":"skills/custom/SKILL.md","contentBase64":B64.encode("ignored")},
            {"path":"skills/test/SKILL.md","contentBase64":B64.encode("runtime")}
        ]}),
    )
    .await;
    assert_eq!(
        fs::read_to_string(root.join("skills/custom/SKILL.md")).unwrap(),
        "custom"
    );
    assert_eq!(
        fs::read_to_string(root.join("skills/test/SKILL.md")).unwrap(),
        "runtime"
    );
    let big = B64.encode((0..220000).map(|n| n as u8).collect::<Vec<_>>());
    let name = "/空 格'文件.bin";
    command(
        &session,
        json!({"op":"write","path":name,"contentBase64":big}),
    )
    .await;
    let (read, manifest) = tokio::join!(
        command(&session, json!({"op":"read","path":name})),
        command(&session, json!({"op":"manifest"}))
    );
    assert_eq!(read["contentBase64"], big);
    assert_eq!(manifest["files"][0]["path"], name);
    let reply = command(&session, json!({"op":"exec","command":"echo desktop"})).await;
    assert_eq!(reply["stdout"].as_str().unwrap().trim(), "desktop");

    #[cfg(unix)]
    {
        let write = session.exchange(json!({"protocolVersion":2,"runId":id(),"op":"rpc","frame":{
            "op":"exec","command":"(sleep 1 && touch orphan) & touch ready && wait"
        }}));
        tokio::select! {
            _=write=>panic!("command exited before cancellation"),
            _=async{while !root.join("ready").exists(){sleep(Duration::from_millis(10)).await;}}=>{}
        }
        session.close().await;
        sleep(Duration::from_millis(1100)).await;
        assert!(!root.join("orphan").exists());
    }
    session.close().await;
    assert!(session.exchange(json!({})).await.is_err());
    disconnect("owner", "desktop");
    assert!(
        timeout(Duration::from_secs(10), go.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    task.abort();
}

#[tokio::test]
async fn browser_renews_scoped_grant_and_drops_cancelled_operation() {
    let (peer, mut requests) = Peer::new(&HeaderMap::new(), "owner".into(), now() + 60_000);
    let grant = json!({"grantId":"browser","version":1,"expiresAt":0});
    let req = json!({"operationKey":"run:tool","action":{"action":"snapshot"}});
    let mut op = None;
    for cancel in [false, true] {
        let p = peer.clone();
        let g = grant.clone();
        let q = req.clone();
        let run =
            tokio::spawn(
                async move { runtime::browser_call(&p, &g, &q, || async { Ok(()) }).await },
            );
        let renewal = requests.recv().await.unwrap();
        assert_eq!(renewal.frame["type"], "grant_renew");
        assert!(renewal.frame["leaseExpiresAt"].as_i64().unwrap() <= now() + 50000);
        renewal.answer.send(Ok(grant.clone())).unwrap();
        let mut call = requests.recv().await.unwrap();
        assert_eq!(call.frame["type"], "browser_start");
        assert_eq!(call.frame["browserRequest"]["grantId"], "browser");
        assert_eq!(call.frame["browserRequest"]["browserAction"], req["action"]);
        if cancel {
            assert_eq!(Some(call.frame["operationId"].clone()), op);
            run.abort();
            timeout(Duration::from_secs(1), call.answer.closed())
                .await
                .unwrap();
        } else {
            op = Some(call.frame["operationId"].clone());
            call.answer.send(Ok(json!({"content":"test"}))).unwrap();
            assert_eq!(run.await.unwrap().unwrap()["content"], "test");
        }
    }
}
