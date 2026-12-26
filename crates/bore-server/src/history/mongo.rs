//! Opt-in round trip against a separate test MongoDB instance. The application
//! Mongo URL is deliberately never used. All fixtures live in a fresh database.
use super::*;
use jsonwebtoken::{EncodingKey, Header, encode};
use mongodb::{Client, bson::oid::ObjectId};
use uuid::Uuid;

struct Fixture {
    base: String,
    client: reqwest::Client,
    session: String,
}

impl Fixture {
    async fn call(&self, path: &str, method: Method, payload: Value, status: u16) -> Value {
        let request = self
            .client
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.session);
        let req = if payload.is_null() {
            request
        } else {
            request.json(&payload)
        };
        let res = req.send().await.unwrap();
        let code = res.status();
        let data = res.json::<Value>().await.unwrap();
        assert_eq!(code, status, "{path} {data}");
        data
    }
    async fn post(&self, path: &str, data: Value) -> Value {
        self.call(path, Method::POST, data, 200).await
    }
}

#[tokio::test]
#[ignore = "requires BORE_TEST_MONGODB_URI and a dummy AGENT_SANDBOX_EXEC_TOKEN"]
async fn history_mongo_round_trip() {
    let uri = std::env::var("BORE_TEST_MONGODB_URI").expect("provide a test MongoDB");
    let client = Client::with_uri_str(uri).await.unwrap();
    let db = client.database(&format!("bore_test_{}", Uuid::new_v4().simple()));
    ensure_indexes(&db).await.unwrap();
    // MongoDB must accept the index definitions again on every restart.
    ensure_indexes(&db).await.unwrap();
    let uid = ObjectId::new();
    db.collection::<Document>("users")
        .insert_one(doc! {"_id":uid,"username":"owner"})
        .await
        .unwrap();
    db.collection::<Document>("projects")
        .insert_many([
            doc! {"token":"p","userId":uid.to_hex()},
            doc! {"token":"foreign","userId":ObjectId::new().to_hex()},
        ])
        .await
        .unwrap();
    db.collection::<Document>("skills")
        .insert_one(doc! {"token":"skill","userId":uid.to_hex()})
        .await
        .unwrap();
    let secret = Uuid::new_v4().to_string();
    let session = encode(
        &Header::default(),
        &json!({"sub":uid.to_hex(),"username":"owner",
        "iat":chrono::Utc::now().timestamp(),"exp":chrono::Utc::now().timestamp()+300}),
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let state = AppState {
        db: db.clone(),
        root: std::env::current_dir().unwrap().into(),
        secret: secret.into(),
        http: http.clone(),
        internal: Uuid::new_v4().to_string().into(),
        proxy: http.clone(),
        cloud: crate::cloud::Cloud::new().unwrap(),
    };
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = Fixture {
        base: format!("http://{}/api", socket.local_addr().unwrap()),
        client: http,
        session,
    };
    let state_for_chat = state.clone();
    let server = tokio::spawn(async move {
        axum::serve(socket, routes().with_state(state))
            .await
            .unwrap()
    });
    let f = &fixture;
    let mut base = json!({"token":"p","chatId":"c"});
    let mut history = base.clone();
    history["messages"] = json!([
        {"id":"one","role":"user","content":"First"},
        {"id":"two","role":"assistant","content":"Answer","additional_kwargs":null},
        {"id":"three","role":"user","content":"[a](SKILLTAG:item) Second"},
        {"id":"four","role":"assistant","content":"Done","message":{"model":"gpt-6","usage":{"input_tokens":5,"output_tokens":3}}}
    ]);
    let saved = f
        .call(
            "/core/chat/history/updateHistory",
            Method::PUT,
            history.clone(),
            200,
        )
        .await;
    assert_eq!(saved["history"]["messages"][3]["id"], "four");
    f.call(
        "/core/chat/getHistories?token=foreign",
        Method::GET,
        Value::Null,
        403,
    )
    .await;
    f.call(
        "/chat/feedback",
        Method::POST,
        json!({"token":"foreign","chatId":"c","messageId":"two","feedback":"up"}),
        403,
    )
    .await;
    let list = f.post("/core/chat/getHistories", base.clone()).await;
    assert_eq!(list["list"][0]["title"], "Second");
    let init = f
        .call(
            "/core/chat/init?token=p&chatId=c",
            Method::GET,
            Value::Null,
            200,
        )
        .await;
    assert_eq!(init["title"], "Second");
    let page = f
        .post(
            "/core/chat/record/getRecords_v2",
            json!({"token":"p","chatId":"c","pageSize":2,"prevId":"four"}),
        )
        .await;
    assert_eq!(page["list"][0]["id"], "two");
    assert_eq!(page["total"], 4);
    assert_eq!(page["contextWindow"]["usedTokens"], 8);
    f.post(
        "/chat/feedback",
        json!({"token":"p","conversationId":"c","messageId":"two","feedback":"up"}),
    )
    .await;
    f.post("/core/chat/history/rewindLatestTurn", base.clone())
        .await;
    let page = f
        .post("/core/chat/record/getRecords_v2", base.clone())
        .await;
    assert_eq!(page["total"], 2);
    assert_eq!(page["list"][1]["additional_kwargs"]["userFeedback"], "up");
    f.post("/core/chat/updateHistory", history.clone()).await;
    f.post(
        "/core/chat/history/truncateFromMessage",
        json!({"token":"p","chatId":"c","messageId":"gone","afterMessageId":"two"}),
    )
    .await;
    f.post(
        "/core/chat/history/deleteMessage",
        json!({"token":"p","chatId":"c","messageId":"two"}),
    )
    .await;
    let page = f
        .post("/core/chat/record/getRecords_v2", base.clone())
        .await;
    assert_eq!(page["total"], 1);
    f.post("/core/chat/history/delHistory", base.clone()).await;
    assert_eq!(
        f.post("/core/chat/record/getRecords_v2", base.clone())
            .await["total"],
        0
    );
    base["includeDeleted"] = json!(true);
    assert_eq!(
        f.post("/core/chat/record/getRecords_v2", base.clone())
            .await["total"],
        1
    );
    history["token"] = json!("skill");
    f.post("/core/chat/updateHistory", history).await;
    db.collection::<Document>("chat_file_snapshots").insert_one(doc!{"token":"skill","chatId":"c","assistantMessageId":"four","files":{"SKILL.md":{"code":"restored"}}}).await.unwrap();
    let rewind = f
        .post(
            "/core/chat/history/rewindLatestTurn",
            json!({"token":"skill","chatId":"c"}),
        )
        .await;
    assert_eq!(rewind["files"]["/SKILL.md"]["code"], "restored");
    db.collection::<Document>(SIDE)
        .insert_one(
            doc! {"token":"skill","chatId":"c","threadId":"t","quoteText":"example","messages":[]},
        )
        .await
        .unwrap();
    let side = "/v2/chat/side-chats?token=skill&conversation_id=c";
    let rows = f.call(side, Method::GET, Value::Null, 200).await;
    assert_eq!(rows["threads"][0]["title"], "example");
    let deleted = f
        .call(
            &format!("{side}&threadId=t"),
            Method::DELETE,
            Value::Null,
            200,
        )
        .await;
    assert_eq!(deleted["deleted"], true);
    let cleared = f
        .post("/core/chat/clearHistories", json!({"token":"skill"}))
        .await;
    assert_eq!(cleared["deletedCount"], 1);
    let owner = doc! {"_id":uid};
    let c = Chat {
        state: &state_for_chat,
        user: &owner,
        token: "skill",
        chat: "c",
    };
    let late = json!({"id":"late","role":"assistant","content":"Late reply"});
    for existing_only in [true, false] {
        assert!(
            c.append(std::slice::from_ref(&late), None, existing_only)
                .await
                .is_err()
        );
    }
    assert!(c.lookup(false).await.unwrap().is_none());
    server.abort();
    db.drop().await.unwrap();
}
