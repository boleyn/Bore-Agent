//! Opt-in Bun/Go integration peer. Stub account and grant storage, then
//! run the same Rust dispatch and WebSocket loops as the real listener.
use super::*;

#[tokio::test]
#[ignore = "spawned by the local-device integration tests"]
async fn desktop_bridge() {
    let Ok(key) = std::env::var("BORE_TEST_BRIDGE_TOKEN") else {
        return;
    };
    assert_eq!(key.len(), 43);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app = Router::new()
        .route("/local-device/connect", get(connect))
        .route("/device", post(request).get(open))
        .with_state(Fixture {
            key,
            grant: Default::default(),
        });
    println!("BRIDGE_PORT={}", listener.local_addr().unwrap().port());
    let stop = async {
        use tokio::io::AsyncReadExt;
        let _ = tokio::io::stdin().read_u8().await;
    };
    tokio::select! {
        _ = stop => {},
        _ = tokio::time::sleep(Duration::from_secs(150)) => panic!("fixture timed out"),
        result = axum::serve(listener,app) => result.unwrap(),
    }
}

#[derive(Clone)]
struct Fixture {
    key: String,
    grant: Arc<Mutex<Option<Value>>>,
}
impl Fixture {
    fn check(&self, h: &HeaderMap) -> Result<()> {
        if header(h, "x-bore-internal") != Some(&self.key)
            || header(h, "x-bore-user") != Some("owner")
        {
            return Err(invalid());
        }
        Ok(())
    }
    fn authorize(&self, req: &Value) -> Result<Value> {
        let grant = self
            .grant
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(runtime::denied)?;
        let mut doc = bson::to_document(&grant)?;
        doc.extend(doc! {"capabilities":["exec"],"locallyApproved":true});
        runtime::verify("owner", req, &doc)
    }
}
async fn open(
    State(f): State<Fixture>,
    h: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse> {
    f.check(&h)?;
    Ok(desktop::upgrade(ws, move |req| {
        std::future::ready(f.authorize(&req))
    }))
}
async fn request(State(f): State<Fixture>, h: HeaderMap, Json(body): Json<Value>) -> Response {
    f.check(&h)?;
    let connection = peer("owner", "desktop");
    match body["op"].as_str() {
        Some("status") => Ok(Json(json!({"online":connection.is_ok()}))),
        Some("disconnect") => {
            disconnect("owner", "desktop");
            Ok(Json(json!({})))
        }
        Some("approve") => {
            let mut grant = json!({"grantId":"lease","version":1,"appId":"app","chatId":"chat","sourceTarget":"project:app",
                "teamId":"owner","memberId":"owner","deviceId":"desktop","workdir":"","expiresAt":0,"revoked":false});
            grant = connection?
                .call(json!({"type":"grant_request","grantId":"lease","grant":grant}))
                .await?;
            *f.grant.lock().unwrap() = Some(grant.clone());
            Ok(Json(grant))
        }
        Some("workdir") => Ok(Json(f.authorize(&body)?)),
        Some("browser") => {
            let grant = json!({"grantId":"browser","version":1,"memberId":"owner","deviceId":"desktop","teamId":"owner",
                "appId":"app","sourceTarget":"browser:app:dedicated","chatId":"chat","expiresAt":0,"workdir":"","revoked":false,"browserMode":"dedicated"});
            let result =
                runtime::browser_call(connection?.as_ref(), &grant, &body, || async { Ok(()) })
                    .await?;
            Ok(Json(json!({"data":result})))
        }
        _ => Err(invalid()),
    }
}
async fn connect(
    State(f): State<Fixture>,
    h: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse> {
    if header(&h, "authorization").and_then(|h| h.strip_prefix("Bearer ")) != Some(&f.key) {
        return Err(invalid());
    }
    let (peer, rx) = Peer::new(&h, "owner".into(), now() + 120_000);
    Ok(ws.on_upgrade(move |mut socket| async move {
        PEERS.lock().unwrap().insert("desktop".into(), peer.clone());
        tokio::select! {
            _ = peer.stop.cancelled() => {},
            _ = peer.serve(&mut socket,rx,"desktop",|_|async{Err(invalid())}) => {},
        }
        PEERS.lock().unwrap().remove("desktop");
    }))
}
