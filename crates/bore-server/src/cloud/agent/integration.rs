use super::*;
use mongodb::bson::oid::ObjectId;
use tokio::sync::mpsc;

async fn serve(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    (base, server)
}

/// Exercise both HTTP hops, including cancellation of the worker response.
/// Only the Docker manager is replaced, leaving real Mongo and S3 I/O.
#[tokio::test]
#[ignore = "requires the isolated databases provided by scripts/check-server.sh"]
async fn cloud_session_mongo_round_trip() {
    assert_eq!(env::var("BORE_TEST_TEMP_STORAGE").as_deref(), Ok("1"));
    assert!(
        env::var("STORAGE_S3_ENDPOINT")
            .unwrap()
            .starts_with("http://127.0.0.1:")
    );
    assert_eq!(
        env::var("STORAGE_PRIVATE_BUCKET").unwrap(),
        "bore-library-fixture"
    );
    let uri = env::var("BORE_TEST_MONGODB_URI").unwrap();
    let mongo = Client::with_uri_str(uri).await.unwrap();
    let db = mongo.database(&format!("bore_test_{}", Uuid::new_v4().simple()));
    let (me, other) = (ObjectId::new(), ObjectId::new());
    db.collection::<Document>("users")
        .insert_many([doc! {"_id":me}, doc! {"_id":other}])
        .await
        .unwrap();
    let token = Uuid::new_v4().simple().to_string();
    let legacy = format!("旧目录-{token}");
    db.collection::<Document>("projects")
        .insert_one(doc! {
            "token": &token, "userId":me.to_hex(), "workspace":{
                "kind":"remote-vm","directoryName":"项目","legacyDirectoryName":&legacy
            }
        })
        .await
        .unwrap();
    let (events, mut log) = mpsc::unbounded_channel();
    let app = Router::new().route("/{action}", post(move |Path(action):Path<String>, h:HeaderMap, Json(body):Json<Value>| async move {
        assert_eq!(h["x-fastgpt-exec-token"], "manager-test");
        assert_eq!(body["workspaceKey"], format!("user-{}",me.to_hex()));
        assert!(h.get("x-bore-internal").is_none());
        let response = match action.as_str() {
            "ensure" => json!({"status":"ready","sandboxId":"active"}),
            "finish" => json!({}),
            "agent" if body["frame"]["op"]=="seed" => json!({"ok":true,"protocolVersion":1,"runtime":"hermes","projectRoot":"/home/user/projects/项目"}),
            "agent" if body["frame"]["op"]=="dump" => json!({"ok":true,"protocolVersion":1,"files":[
                {"path":"note.md","contentBase64":"b2s="},
                {"path":"skills/test/SKILL.md","contentBase64":"YWJj"}
            ]}),
            _ => panic!("unexpected action"),
        };
        events.send((action,body)).unwrap();
        Json(response)
    }));
    let (manager, manager_task) = serve(app).await;
    let root = tempfile::tempdir().unwrap();
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();
    let mut cloud = Cloud::new().unwrap();
    cloud.token = "manager-test".into();
    cloud.url = manager.parse().unwrap();
    let state = AppState {
        db: db.clone(),
        secret: "test".into(),
        internal: "worker-test".into(),
        root: root.path().to_path_buf().into(),
        cloud,
        http: http.clone(),
        proxy: http.clone(),
    };
    let (base, bridge_task) = serve(
        Router::new()
            .route("/sandbox/{action}", post(bridge))
            .with_state(state),
    )
    .await;
    let call = |id: ObjectId, action: &str| {
        http.post(format!("{base}/sandbox/{action}"))
            .header("x-bore-internal", "worker-test")
            .header("x-bore-user", id.to_hex())
    };
    let open = |id, dir: &str| {
        call(id, "lease")
            .json(&json!({"token":token,"directory":dir}))
            .send()
    };
    assert_eq!(open(other, "项目").await.unwrap().status(), 403);
    assert_eq!(open(me, "伪造").await.unwrap().status(), 403);
    let mut lease = open(me, "项目").await.unwrap().error_for_status().unwrap();
    let id = lease.headers()["x-bore-lease"].to_str().unwrap().to_owned();
    assert_eq!(lease.chunk().await.unwrap().unwrap(), "\n");
    let (action, start) = log.recv().await.unwrap();
    assert_eq!(action, "ensure");
    let rpc = |owner, frame: Value| {
        call(owner, "agent")
            .json(&json!({"lease":id,"message":{
                "op":"rpc","frame":frame,"projectDirectory":"伪造"
            }}))
            .send()
    };
    assert_eq!(
        rpc(other, json!({"op":"dump"})).await.unwrap().status(),
        403
    );
    let seed = |files: Value| {
        rpc(
            me,
            json!({"op":"seed","files":files,"legacyProjectDirectory":"伪造"}),
        )
    };
    let result = seed(json!({"/input.txt":{"code":"seed"}}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(result["runtime"], "hermes");
    let (_, sent) = log.recv().await.unwrap();
    assert_eq!(sent["projectDirectory"], "项目");
    assert_eq!(sent["frame"]["legacyProjectDirectory"], legacy);
    assert_eq!(sent["frame"]["files"][0]["contentBase64"], "c2VlZA==");
    let dump = rpc(me, json!({"op":"dump"}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(dump["files"], json!({"/note.md":{"code":"ok"}}));
    log.recv().await.unwrap();
    let mirror = root.path().join(format!(
        ".aistudio/sandboxes/user-{}/projects/{legacy}",
        me.to_hex()
    ));
    assert_eq!(
        std::fs::read_to_string(mirror.join("note.md")).unwrap(),
        "ok"
    );
    // A cold start must recover both the editor document and private skill from S3.
    std::fs::remove_dir_all(&mirror).unwrap();
    seed(json!({})).await.unwrap().error_for_status().unwrap();
    let (_, sent) = log.recv().await.unwrap();
    assert_eq!(sent["frame"]["files"][1]["path"], "skills/test/SKILL.md");
    db.collection::<Document>("projects")
        .delete_one(doc! {"token":&token})
        .await
        .unwrap();
    assert_eq!(rpc(me, json!({"op":"dump"})).await.unwrap().status(), 404);
    log.recv().await.unwrap();
    assert!(!mirror.exists());
    drop(lease);
    let (action, end) = tokio::time::timeout(Duration::from_secs(5), log.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(action, "finish");
    assert_eq!(end["lease"], start["lease"]);
    assert_eq!(rpc(me, json!({"op":"dump"})).await.unwrap().status(), 403);
    bridge_task.abort();
    manager_task.abort();
    db.drop().await.unwrap();
}
