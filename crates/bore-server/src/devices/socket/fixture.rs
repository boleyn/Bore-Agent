//! Exercise the native gateway with the real CLI in a pseudo-terminal.
//! Pairing and connection tickets are in memory for this isolated test.
use super::*;

#[cfg(unix)]
mod cli {
    use super::*;
    use ring::signature::{ED25519, UnparsedPublicKey};
    use std::{
        fs::{self, File},
        io::{Read, Write},
        os::fd::FromRawFd,
        path::Path,
    };
    use tokio::{process::Command, time::sleep};

    struct Platform {
        public: Mutex<Option<Vec<u8>>>,
        challenge: String,
        nonce: String,
        expiry: i64,
        key: String,
        ticket_expires: i64,
    }

    async fn invite(State(p): State<Arc<Platform>>, Json(v): Json<Value>) -> Response {
        assert_eq!(v["code"], "0123456789ABCDEF0123");
        match v["action"].as_str() {
            Some("preview") => Ok(Json(json!({"account":"fixture"}))),
            Some("redeem") => {
                let der = B64
                    .decode(v["publicKey"].as_str().unwrap().lines().nth(1).unwrap())
                    .unwrap();
                assert_eq!(der.len(), 44);
                *p.public.lock().unwrap() = Some(der[12..].to_vec());
                Ok(Json(json!({"deviceId":"desktop"})))
            }
            _ => Err(invalid()),
        }
    }
    async fn issue(State(p): State<Arc<Platform>>, Json(v): Json<Value>) -> Response {
        assert_eq!(v["deviceId"], "desktop");
        let purpose = "local-device-connect-v1";
        let audience = "local-device-gateway-v1";
        match v["action"].as_str() {
            Some("challenge") => Ok(Json(
                json!({"action":"challenge","proof":{"challengeId":p.challenge,
            "deviceId":"desktop","purpose":purpose,"audience":audience,"nonce":p.nonce,"expiresAt":p.expiry}}),
            )),
            Some("exchange") => {
                assert_eq!(v["challengeId"], p.challenge);
                let proof = serde_json::to_vec(&json!([
                    purpose,
                    p.challenge,
                    p.nonce,
                    "desktop",
                    audience,
                    p.expiry
                ]))
                .unwrap();
                let signed = URL64.decode(v["signature"].as_str().unwrap()).unwrap();
                let key = p.public.lock().unwrap();
                UnparsedPublicKey::new(&ED25519, key.as_ref().unwrap())
                    .verify(&proof, &signed)
                    .unwrap();
                Ok(Json(
                    json!({"ticket":p.key,"expiresAt":p.ticket_expires,"profile":{"account":"owner"}}),
                ))
            }
            _ => Err(invalid()),
        }
    }
    async fn connect(
        State(p): State<Arc<Platform>>,
        h: HeaderMap,
        ws: WebSocketUpgrade,
    ) -> Result<impl IntoResponse> {
        if header(&h, "authorization").and_then(|h| h.strip_prefix("Bearer "))
            != Some(p.key.as_str())
        {
            return Err(invalid());
        }
        let (peer, rx) = Peer::new(&h, "owner".into(), p.ticket_expires);
        assert!(peer.agent && peer.clock && peer.scoped && peer.pty && peer.files && !peer.browser);
        Ok(ws.on_upgrade(move |mut socket| async move {
            PEERS.lock().unwrap().insert("desktop".into(), peer.clone());
            tokio::select! {
                _=peer.stop.cancelled()=>{},
                _=peer.serve(&mut socket,rx,"desktop",|_|async{Err(invalid())})=>{},
            }
            PEERS.lock().unwrap().remove("desktop");
        }))
    }

    // PTY drives the same hidden-input and positive confirmation path used in
    // production. No environment variable or CLI option skips local consent.
    fn terminal() -> (File, File) {
        let (mut master, mut slave) = (-1, -1);
        unsafe {
            assert_eq!(
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                0
            );
            assert_eq!(libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK), 0);
            for fd in [master, slave] {
                assert_eq!(libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC), 0);
            }
            (File::from_raw_fd(master), File::from_raw_fd(slave))
        }
    }
    async fn prompt(tty: &mut File, marker: &str) -> String {
        let mut bytes = vec![];
        timeout(Duration::from_secs(8), async {
            let mut buf = [0; 2048];
            loop {
                match tty.read(&mut buf) {
                    Ok(0) => panic!("CLI exited before {marker}"),
                    Ok(n) => {
                        bytes.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&bytes);
                        if text.contains(marker) {
                            return text.into_owned();
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        sleep(Duration::from_millis(10)).await
                    }
                    Err(e) => panic!("CLI stopped before {marker}: {e}"),
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("unseen prompt {marker}"))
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

    async fn pty(peer: &Peer, grant: &str, mut request: Value) -> Result<Value> {
        request["grantVersion"] = json!(1);
        peer.call(json!({"type":"pty","operationId":id(),"grantId":grant,"ptyRequest":request}))
            .await
    }

    async fn read_until(peer: &Peer, sid: &Value, marker: &str) -> String {
        let mut bytes = vec![];
        timeout(Duration::from_secs(6), async {
            loop {
                let reply = pty(peer, "lease", json!({"op":"pty_read","sessionId":sid}))
                    .await
                    .unwrap();
                bytes.extend(B64.decode(reply["data"].as_str().unwrap()).unwrap());
                let text = String::from_utf8_lossy(&bytes);
                if text.contains(marker) {
                    return text.into_owned();
                }
                assert_eq!(reply["exited"], false, "{text}");
            }
        })
        .await
        .unwrap_or_else(|_| panic!("missing {marker} in {:?}", String::from_utf8_lossy(&bytes)))
    }

    async fn interactive_shell(peer: &Peer, root: &Path, session: &desktop::Session) -> i32 {
        let open = json!({"op":"pty_open","cols":80,"rows":24});
        assert!(pty(peer, "picker", open.clone()).await.is_err());
        let sid = pty(peer, "lease", open).await.unwrap()["sessionId"].clone();
        let write = async |s: &str| {
            pty(
                peer,
                "lease",
                json!({"op":"pty_write","sessionId":sid,"data":B64.encode(s)}),
            )
            .await
            .unwrap();
        };
        write("printf 'test-%s\\n' ready; read line; pwd -P; stty size; printf 'pid:%s\\n<%s>\\n' \"$$\" \"$line\"\r").await;
        read_until(peer, &sid, "test-ready").await;

        // A blocked read must not serialize the agent, resize or input.
        let (output, reply, ()) = tokio::join!(
            biased;
            read_until(peer, &sid, "<hello>"),
            command(session, json!({"op":"exec","command":"echo desktop"})),
            async {
                pty(peer, "lease", json!({"op":"pty_resize","sessionId":sid,"cols":101,"rows":33}))
                    .await.unwrap();
                write("hello\r").await;
            }
        );
        assert_eq!(reply["stdout"].as_str().unwrap().trim(), "desktop");
        assert!(
            output.lines().any(|l| l == root.to_str().unwrap()),
            "{output}"
        );
        assert!(output.contains("33 101"), "{output}");
        output
            .lines()
            .find_map(|l| l.strip_prefix("pid:")?.parse().ok())
            .unwrap()
    }

    #[tokio::test]
    #[ignore = "requires BORE_HOST_TEST_BINARY"]
    async fn desktop_bridge() {
        let exe = std::env::var("BORE_HOST_TEST_BINARY").unwrap();
        assert!(Path::new(&exe).is_absolute() && Path::new(&exe).is_file());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/api/core/localDevice/discovery", post(discovery))
            .route("/api/core/localDevice/connect", post(issue))
            .route("/api/core/localDevice/invite", post(invite))
            .route("/local-device/connect", get(connect))
            .with_state(Arc::new(Platform {
                public: Mutex::new(None),
                challenge: URL64.encode(rand::random::<[u8; 24]>()),
                nonce: URL64.encode(rand::random::<[u8; 32]>()),
                expiry: now() + 60_000,
                key: URL64.encode(rand::random::<[u8; 32]>()),
                ticket_expires: now() + 120_000,
            }));
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("工作区");
        fs::create_dir(&root).unwrap();
        let home = temp.path().join("credentials");
        let launch = || {
            let (tty, slave) = terminal();
            let proc = Command::new(&exe)
                .arg("connect")
                .arg(&root)
                .env("BORE_HOME", &home)
                .env("HOME", temp.path())
                .env("SHELL", "/bin/bash")
                .env_remove("BORE_MODEL_BASE_URL")
                .env_remove("BORE_HOST_MCP_CONFIG")
                .stdin(slave.try_clone().unwrap())
                .stdout(slave.try_clone().unwrap())
                .stderr(slave)
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            (proc, tty)
        };
        let non_interactive = Command::new(&exe)
            .arg("connect")
            .arg(&root)
            .env("BORE_HOME", &home)
            .output()
            .await
            .unwrap();
        assert!(!non_interactive.status.success());
        assert!(!home.join("device").exists());
        let (mut cli, mut tty) = launch();
        prompt(&mut tty, "请粘贴设备邀请链接").await;
        writeln!(tty, "{url}/account/devices#connect=0123456789ABCDEF0123").unwrap();
        let message = prompt(&mut tty, "yes").await;
        assert!(
            message.contains("fixture")
                && message.contains("工作区")
                && !message.contains("0123456789ABCDEF0123")
        );
        assert!(!home.join("device").exists());
        writeln!(tty, "yes").unwrap();
        prompt(&mut tty, "设备已连接").await;
        let connection = peer("owner", "desktop").unwrap();
        assert!(home.join("device").is_file());
        fs::create_dir(root.join("child")).unwrap();
        std::os::unix::fs::symlink(temp.path(), root.join("escape")).unwrap();
        let picker = json!({"grantId":"picker","version":1,"appId":"workspace-directory-picker","chatId":"chat",
        "sourceTarget":"project:workspace-directory-picker","teamId":"owner","memberId":"owner",
        "deviceId":"desktop","workdir":"","expiresAt":0,"revoked":false});
        let picker = connection
            .call(json!({"type":"grant_request","grantId":"picker","grant":picker}))
            .await
            .unwrap();
        grants::renew(&connection, &picker).await.unwrap();
        let list = async |dir: &Path| {
            connection.call(json!({"type":"exec_start","operationId":"list","request":{
            "operationId":"list","grantId":"picker","grantVersion":1,"deadline":now()+5000,
            "workdir":root,"command":format!("exit 97\n# ai-studio-directories-v1 {}",B64.encode(dir.to_str().unwrap()))
        }})).await
        };
        assert_eq!(
            list(&root).await.unwrap()["result"]["stdout"],
            B64.encode(b"child\0")
        );
        assert!(list(temp.path()).await.is_err());
        assert!(list(&root.join("escape")).await.is_err());
        let grant = json!({"grantId":"lease","version":1,"appId":"app","chatId":"chat",
        "sourceTarget":"project:app","teamId":"owner","memberId":"owner","deviceId":"desktop",
        "workdir":"","expiresAt":0,"revoked":false});
        for invalid in [
            json!({"teamId":"other"}),
            json!({"workdir":temp.path()}),
            json!({"browserMode":"dedicated"}),
        ] {
            let mut changed = grant.clone();
            changed
                .as_object_mut()
                .unwrap()
                .extend(invalid.as_object().unwrap().clone());
            assert!(
                connection
                    .call(json!({"type":"grant_request","grantId":"lease","grant":changed}))
                    .await
                    .is_err()
            );
        }
        let grant = connection
            .call(json!({"type":"grant_request","grantId":"lease","grant":grant}))
            .await
            .unwrap();
        assert_eq!(grant["workdir"], root.to_str().unwrap());
        let mut doc = bson::to_document(&grant).unwrap();
        doc.extend(doc! {"capabilities":["exec"],"locallyApproved":true});
        let req =
            json!({"deviceId":"desktop","projectToken":"app","grantId":"lease","workdir":root});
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
        // File browsing must be independent of the existing agent session.
        let browse = async |version: u64, mut request: Value| {
            request["grantVersion"] = json!(version);
            connection.call(json!({"type":"files","operationId":id(),"grantId":"lease","filesRequest":request})).await
        };
        let listing = browse(1, json!({"op":"list"})).await.unwrap();
        assert_eq!(listing["files"][0]["path"], name);
        assert_eq!(listing["files"][0]["size"], 220000);
        assert_eq!(listing["files"].as_array().unwrap().len(), 1);
        let read = json!({"op":"read","path":name,"offset":0});
        assert_eq!(browse(1, read.clone()).await.unwrap()["data"], big);
        assert!(browse(2, read).await.is_err());
        assert!(
            browse(1, json!({"op":"read","path":"/escape/file","offset":0}))
                .await
                .is_err()
        );
        let shell = interactive_shell(&connection, &root, &session).await;

        {
            let write =
                session.exchange(json!({"protocolVersion":2,"runId":id(),"op":"rpc","frame":{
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
        assert!(home.join("grants").exists());
        // Simulate a transport failure. The CLI reauthenticates without
        // replaying the dropped session, then renews its persisted grant.
        disconnect("owner", "desktop");
        timeout(Duration::from_secs(4), async {
            // Signal zero probes existence without changing the child.
            while unsafe { libc::kill(shell, 0) } == 0 {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("local PTY shell survived disconnect");
        prompt(&mut tty, "设备已连接").await;
        let second = peer("owner", "desktop").unwrap();
        grants::renew(&second, &grant).await.unwrap();
        let mut altered = grant.clone();
        altered["workdir"] = json!(root.join("child"));
        assert!(grants::renew(&second, &altered).await.is_err());
        // Ending the foreground session preserves identity but never
        // bypasses a new TTY confirmation, even for the same directory.
        assert_eq!(
            unsafe { libc::kill(cli.id().unwrap() as i32, libc::SIGHUP) },
            0
        );
        assert!(
            timeout(Duration::from_secs(6), cli.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        assert!(home.join("device").is_file());
        let (mut declined, mut deny_tty) = launch();
        let prompt_text = prompt(&mut deny_tty, "yes").await;
        assert!(prompt_text.contains("fixture") && !prompt_text.contains("邀请链接"));
        writeln!(deny_tty, "no").unwrap();
        assert!(
            !timeout(Duration::from_secs(6), declined.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        let (mut cli, mut tty) = launch();
        prompt(&mut tty, "yes").await;
        writeln!(tty, "yes").unwrap();
        prompt(&mut tty, "设备已连接").await;
        let second = peer("owner", "desktop").unwrap();
        grants::renew(&second, &grant).await.unwrap();
        let open = json!({"op":"pty_open","cols":80,"rows":24});
        let sid = pty(&second, "lease", open.clone()).await.unwrap()["sessionId"].clone();
        let close = json!({"op":"pty_close","sessionId":sid});
        pty(&second, "lease", close.clone()).await.unwrap();
        assert!(pty(&second, "lease", close).await.is_err());
        second
            .call(json!({"type":"grant_revoke","grantId":"lease","grant":grant}))
            .await
            .unwrap();
        assert!(grants::renew(&second, &grant).await.is_err());
        assert!(pty(&second, "lease", open).await.is_err());
        let disconnect = Command::new(&exe)
            .arg("disconnect")
            .env("BORE_HOME", &home)
            .output()
            .await
            .unwrap();
        assert!(disconnect.status.success());
        assert!(
            timeout(Duration::from_secs(6), cli.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        assert!(!home.join("device").exists() && !home.join("grants").exists());
        task.abort();
    }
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
