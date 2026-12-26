//! Opt-in Bun/Go integration peer. Stub initial authentication only, then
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
        .route("/device", post(request))
        .with_state(key);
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

async fn request(State(key): State<String>, h: HeaderMap, Json(body): Json<Value>) -> Response {
    if header(&h, "x-bore-internal") != Some(&key) {
        return Err(invalid());
    }
    dispatch_frame(body).await.map(Json)
}

async fn connect(
    State(key): State<String>,
    h: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse> {
    if header(&h, "authorization").and_then(|h| h.strip_prefix("Bearer ")) != Some(&key) {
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
