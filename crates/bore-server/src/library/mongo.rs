//! Explicitly opt in with a test Mongo URI. The application database is never used.
use super::*;
use jsonwebtoken::{EncodingKey, Header, encode};
use mongodb::Client;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires BORE_TEST_MONGODB_URI and a dummy AGENT_SANDBOX_EXEC_TOKEN"]
async fn library_mongo_round_trip() {
    let uri = std::env::var("BORE_TEST_MONGODB_URI").unwrap();
    let client = Client::with_uri_str(uri).await.unwrap();
    let db = client.database(&format!("bore_test_{}", Uuid::new_v4().simple()));
    let me = ObjectId::new();
    let other = ObjectId::new();
    let secret = Uuid::new_v4().to_string();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let state = AppState {
        db: db.clone(),
        root: tmp.path().to_path_buf().into(),
        secret: secret.clone().into(),
        http: http.clone(),
        internal: Uuid::new_v4().to_string().into(),
        proxy: http.clone(),
        cloud: crate::cloud::Cloud::new().unwrap(),
    };
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/library", socket.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(socket, routes().with_state(state))
            .await
            .unwrap()
    });
    db.collection::<Document>("users")
        .insert_many([
            doc! {"_id":me,"username":"owner"},
            doc! {"_id":other,"username":"viewer"},
        ])
        .await
        .unwrap();
    let request = |who: ObjectId, method: Method, path: &str| {
        let session = encode(
            &Header::default(),
            &json!({"sub":who.to_hex(),"username":"fixture",
            "iat":chrono::Utc::now().timestamp(),"exp":chrono::Utc::now().timestamp()+300}),
            &EncodingKey::from_secret(secret.as_bytes()),
        )
        .unwrap();
        http.request(method, format!("{base}{path}"))
            .bearer_auth(session)
    };
    let call = |who, method, path: &str, body: Value, expected: u16| {
        let req = request(who, method, path);
        async move {
            let response = if body.is_null() { req } else { req.json(&body) }
                .send()
                .await
                .unwrap();
            let code = response.status().as_u16();
            let payload = response.text().await.unwrap();
            assert_eq!(code, expected, "{payload}");
            if payload.is_empty() {
                Value::Null
            } else {
                serde_json::from_str(&payload).unwrap()
            }
        }
    };
    let space = call(
        me,
        Method::POST,
        "/pages",
        json!({"name":"space","body":"","kind":"资料空间","invitees":["viewer"]}),
        201,
    )
    .await;
    let page = call(
        me,
        Method::POST,
        "/pages",
        json!({"name":"title","body":"first","folderId":space["id"]}),
        201,
    )
    .await;
    let page_url = format!("/pages?id={}", string(&page, "id"));
    let space_url = format!("/space-share?id={}", string(&space, "id"));
    let read_url = format!("{space_url}&contents=1&page={}", string(&page, "id"));
    call(other, Method::GET, &page_url, Value::Null, 404).await;
    let saved = call(
        me,
        Method::PATCH,
        &page_url,
        json!({"body":"second","expectedRevision":0}),
        200,
    )
    .await;
    assert_eq!(saved["revision"], 1);
    let stale = call(
        me,
        Method::PATCH,
        &page_url,
        json!({"body":"stale","expectedRevision":0}),
        409,
    )
    .await;
    assert_eq!(stale["body"], "second");
    let open = call(other, Method::GET, &read_url, Value::Null, 200).await;
    assert_eq!(open["body"], "second");
    call(
        me,
        Method::PATCH,
        &space_url,
        json!({"remove":true,"username":"viewer"}),
        200,
    )
    .await;
    call(other, Method::GET, &read_url, Value::Null, 404).await;
    call(me, Method::POST, "", json!({"openedId":page["id"]}), 204).await;
    let root = format!("/pages?id={}", string(&space, "id"));
    call(me, Method::PATCH, &root, json!({"deleted":true}), 200).await;
    let rows = call(me, Method::GET, "", Value::Null, 200).await;
    assert!(
        rows.as_array()
            .unwrap()
            .iter()
            .all(|row| row["deleted"] == true)
    );
    call(
        me,
        Method::DELETE,
        &format!("?id={}", string(&space, "id")),
        Value::Null,
        409,
    )
    .await;
    call(me, Method::PATCH, &root, json!({"deleted":false}), 200).await;
    let rows = call(me, Method::GET, "", Value::Null, 200).await;
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert!(
        rows.as_array()
            .unwrap()
            .iter()
            .all(|row| row["deleted"] == false)
    );
    db.collection::<Document>("projects")
        .insert_one(doc! {"token":"p","userId":me.to_hex(),"name":"demo"})
        .await
        .unwrap();
    db.collection::<Document>("share_links")
        .insert_one(
            doc! {"ownerUserId":me.to_hex(),"projectToken":"p","mode":"preview",
            "shareId":"link","createdAt":now(),"members":[{"userId":other.to_hex()}]},
        )
        .await
        .unwrap();
    call(
        me,
        Method::PATCH,
        "/sites",
        json!({"id":"link","slug":"new-site"}),
        204,
    )
    .await;
    let sites = call(other, Method::GET, "/sites", Value::Null, 200).await;
    assert_eq!(sites[0]["slug"], "new-site");
    assert_eq!(sites[0]["memberCount"], 1);
    assert!(sites[0].get("projectToken").is_none());
    let member_rows = call(other, Method::GET, "", Value::Null, 200).await;
    assert_eq!(member_rows.as_array().unwrap().len(), 1);
    let recipient = call(
        me,
        Method::GET,
        "/recipient?account=viewer",
        Value::Null,
        200,
    )
    .await;
    assert_eq!(recipient["recipient"]["name"], "viewer");
    call(
        me,
        Method::DELETE,
        "/templates",
        json!({"name":"Project Tracker"}),
        204,
    )
    .await;
    assert_eq!(
        call(me, Method::GET, "/templates", Value::Null, 200).await,
        json!(["Project Tracker"])
    );
    assert_eq!(
        call(other, Method::GET, "/templates", Value::Null, 200).await,
        json!([])
    );
    if std::env::var("BORE_TEST_TEMP_STORAGE").as_deref() == Ok("1") {
        assert!(
            std::env::var("STORAGE_S3_ENDPOINT")
                .unwrap()
                .starts_with("http://127.0.0.1:")
        );
        assert_eq!(
            std::env::var("STORAGE_PRIVATE_BUCKET").unwrap(),
            "bore-library-fixture"
        );
        let uploaded = request(me, Method::POST, "/files?name=report.md")
            .body("ok")
            .send()
            .await
            .unwrap();
        assert_eq!(uploaded.status(), StatusCode::CREATED);
        let f = uploaded.json::<Value>().await.unwrap();
        let path = format!("/files?id={}", string(&f, "id"));
        call(other, Method::GET, &path, Value::Null, 404).await;
        let downloaded = request(me, Method::GET, &path).send().await.unwrap();
        assert_eq!(downloaded.text().await.unwrap(), "ok");
        use object_store::{ObjectStore, path::Path};
        let store = storage::store(false).unwrap();
        let token = Uuid::new_v4().simple().to_string();
        db.collection::<Document>("projects")
            .insert_one(doc! {"token":&token,"name":"fixture","userId":me.to_hex()})
            .await
            .unwrap();
        db.collection::<Document>("conversations")
            .insert_one(doc! {"token":&token,"chatId":"chat"})
            .await
            .unwrap();
        let key = Path::from(format!("projects/{token}/files/report.md"));
        store.put(&key, "current".into()).await.unwrap();
        for (day, text) in [(1, "previous"), (2, "current")] {
            let version = Uuid::new_v4().simple().to_string();
            let archived = Path::from(format!(
                "projects/{token}/artifact-versions/{version}/report.md"
            ));
            store.put(&archived, text.into()).await.unwrap();
            db.collection::<Document>("conversation_items").insert_one(doc!{
                "token":&token,"chatId":"chat","time":bson::DateTime::from_millis(day*86400000),
                "additional_kwargs":{"workspaceArtifactVersion":version,"workspaceArtifactPaths":["/report.md"]}
            }).await.unwrap();
        }
        let items = call(me, Method::GET, "", Value::Null, 200).await;
        let versions = items
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["token"] == token)
            .collect::<Vec<_>>();
        let restore = json!({"id":versions[1]["id"],"head":versions[0]["id"]});
        let route = "?action=restore-version";
        call(other, Method::POST, route, restore.clone(), 404).await;
        let saved = call(me, Method::POST, route, restore.clone(), 200).await;
        assert_eq!(saved["version"], versions[1]["version"]);
        let retry = call(me, Method::POST, route, restore, 200).await;
        assert_eq!(retry["id"], saved["id"]);
        let restored = store.get(&key).await.unwrap().bytes().await.unwrap();
        assert_eq!(restored, "previous");
    }
    server.abort();
    db.drop().await.unwrap();
}
