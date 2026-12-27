use super::*;
use axum::{Json, Router, http::HeaderMap, response::IntoResponse, routing::post};
use tokio::sync::Notify;

async fn server() -> (Session, Arc<Notify>, tokio::task::JoinHandle<()>) {
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = server.local_addr().unwrap();
    let closed = Arc::new(Notify::new());
    let signal = closed.clone();
    let app = Router::new().route(
        "/mcp",
        post(|headers: HeaderMap, uri: axum::http::Uri, Json(body): Json<Value>| async move {
            assert_eq!(headers["authorization"],"Bearer fixture");
            if body["method"] == "initialize" {
                return (
                    [("mcp-session-id", "abc")],
                    Json(json!({"id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}})),
                ).into_response();
            }
            assert_eq!(headers["mcp-session-id"], "abc");
            assert_eq!(headers["mcp-protocol-version"], "2025-06-18");
            if body["method"] == "notifications/initialized" {
                return StatusCode::ACCEPTED.into_response();
            }
            if body["method"] == "tools/call" {
                assert_eq!(body["params"]["name"],"second");
                let value = &body["params"]["arguments"]["text"];
                return Json(json!({"id":body["id"],"result":{"content":[{"type":"text","text":value},{"type":"resource","uri":"fixture"}],"isError":true}})).into_response();
            }
            assert_eq!(body["method"],"tools/list");
            let output = match uri.query() {
                Some("repeat") => json!({"tools":[],"nextCursor":"again"}),
                Some("duplicate") => json!({"tools":[{"name":"one"},{"name":"ONE"}]}),
                Some("excess") => json!({"tools":(0..101).map(|n|json!({"name":n.to_string()})).collect::<Vec<_>>()}),
                _ if body["params"]["cursor"] == "more" => json!({"tools":[{"name":"second","annotations":{"readOnlyHint":true}}]}),
                _ => json!({"tools":[{"name":"first","inputSchema":{"type":"object","properties":{"text":{"type":"string"}},"required":["text"],"additionalProperties":false}}],"nextCursor":"more"}),
            };
            let event = json!({"id":body["id"],"result":output});
            (
                [("content-type", "text/event-stream")],
                format!("data: {{\"method\":\"notification\"}}\n\ndata: {event}\r\n\r\n"),
            ).into_response()
        }).delete(move |headers: HeaderMap| async move {
            assert_eq!(headers["mcp-session-id"],"abc");
            assert_eq!(headers["authorization"],"Bearer fixture");
            signal.notify_one();
            StatusCode::NO_CONTENT
        }),
    );
    let task = tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
    let session = Session {
        client: Client::builder().no_proxy().build().unwrap(),
        url: Url::parse(&format!("http://{addr}/mcp")).unwrap(),
        key: "fixture".into(),
        id: None,
        protocol: "2025-03-26".into(),
    };
    (session, closed, task)
}

#[tokio::test]
async fn paginated_sse_discovery_and_owner_bound_calls() {
    let (mut session, closed, task) = server().await;
    let tools = session.discover().await.unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].parameters["additionalProperties"], false);
    assert_eq!(tools[0].parameters["required"][0], "text");
    assert_eq!(
        tools[1].parameters,
        json!({"type":"object","properties":{}})
    );
    let handle = register(Connection::new(
        "owner".into(),
        "fixture".into(),
        session,
        &tools,
    ))
    .await
    .unwrap();
    assert!(lookup("other", &handle, true).await.is_err());
    let conn = lookup("owner", &handle, false).await.unwrap();
    assert!(
        conn.call(json!({"tool":"unknown","arguments":{},"plan":false}))
            .await
            .is_err()
    );
    assert!(
        conn.call(json!({"tool":"first","arguments":{},"plan":true}))
            .await
            .is_err()
    );
    let value = conn
        .call(json!({"tool":"second","arguments":{"text":"from second page"},"plan":true}))
        .await
        .unwrap();
    assert_eq!(
        value["content"],
        "from second page\n{\"type\":\"resource\",\"uri\":\"fixture\"}"
    );
    assert_eq!(value["isError"], true);
    drop(conn);
    lookup("owner", &handle, true).await.unwrap();
    assert!(lookup("owner", &handle, false).await.is_err());
    tokio::time::timeout(Duration::from_secs(2), closed.notified())
        .await
        .unwrap();
    task.abort();
}

#[tokio::test]
async fn invalid_discovery_is_atomic_and_releases_sessions() {
    for query in ["duplicate", "repeat", "excess"] {
        let (mut session, closed, task) = server().await;
        session.url.set_query(Some(query));
        assert!(session.discover().await.is_err());
        drop(session);
        tokio::time::timeout(Duration::from_secs(2), closed.notified())
            .await
            .unwrap();
        task.abort();
    }
}
