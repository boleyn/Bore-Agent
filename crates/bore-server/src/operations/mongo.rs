//! A disposable Mongo database exercises the authenticated API with two owners.
//! Never read the application Mongo URI or the live customization directory.
use super::*;
use jsonwebtoken::{EncodingKey, Header, encode};
use mongodb::{Client, bson::oid::ObjectId};
use reqwest::Method;

struct User {
    base: String,
    token: String,
    http: reqwest::Client,
}
impl User {
    async fn call(&self, method: Method, path: &str, body: Value, code: u16) -> Value {
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.token);
        if !body.is_null() {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), code, "{path}");
        response.json().await.unwrap()
    }
    async fn get(&self, path: &str) -> Value {
        self.call(Method::GET, path, Value::Null, 200).await
    }
}
#[tokio::test]
#[ignore = "requires isolated BORE_TEST_MONGODB_URI and dummy AGENT_SANDBOX_EXEC_TOKEN"]
async fn scoped_operations_mongo_round_trip() {
    assert!(std::env::var_os("AISTUDIO_CUSTOMIZATION_DIR").is_none());
    let dir = tempfile::tempdir().unwrap();
    let builtin = dir.path().join("skills/sample");
    std::fs::create_dir_all(&builtin).unwrap();
    std::fs::write(builtin.join("SKILL.md"), "---\nname: sample\n---\nhello").unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("skills.json"),json!({
        "disabledTokens":[],"customSkills":[{"token":"legacy","name":"legacy","content":"old","enabled":false}]
    }).to_string()).unwrap();
    let db = Client::with_uri_str(std::env::var("BORE_TEST_MONGODB_URI").unwrap())
        .await
        .unwrap()
        .database(&format!("bore_operations_test_{}", Uuid::new_v4().simple()));
    ensure_indexes(&db).await.unwrap();
    let secret = Uuid::new_v4().to_string();
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let state = AppState {
        db: db.clone(),
        secret: secret.clone().into(),
        internal: Uuid::new_v4().to_string().into(),
        http: http.clone(),
        proxy: http.clone(),
        root: dir.path().to_path_buf().into(),
        cloud: crate::cloud::Cloud::new().unwrap(),
    };
    let alice = ObjectId::new();
    let bob = ObjectId::new();
    let col = |name: &str| db.collection::<Document>(name);
    col("users")
        .insert_many([
            doc! {"_id":alice,"username":"alice"},
            doc! {"_id":bob,"username":"bob"},
        ])
        .await
        .unwrap();
    col("projects")
        .insert_one(doc! {"token":"p","userId":alice.to_hex()})
        .await
        .unwrap();
    col("conversations")
        .insert_one(doc! {"token":"p","chatId":"c"})
        .await
        .unwrap();
    let stamp = bson::DateTime::now();
    col("conversation_items").insert_one(doc!{"time":stamp,"token":"p","chatId":"c","role":"assistant","additional_kwargs":{
        "contextWindow":{"model":"m","usedTokens":2,"usedPercent":5.0},
        "sdkMessage":{"message":{"directUsage":{"calls":2,"totalTokens":30},"runUsage":{"calls":9,"totalTokens":100}}}
    }}).await.unwrap();
    col("model_usage_events").insert_many([
        doc!{"time":stamp,"source":"background_agent","token":"p","modelId":"m","calls":1,"usedTokens":10},
        doc!{"time":stamp,"source":"image_vision","token":"p","modelId":"v","usedTokens":13}
    ]).await.unwrap();
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = server.local_addr().unwrap();
    let app = routes()
        .merge(models::routes())
        .merge(crate::skills::routes())
        .merge(crate::plugins::routes())
        .with_state(state);
    let task = tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
    let session = |uid: ObjectId| {
        User{base:format!("http://{addr}/api"),http:http.clone(),token:encode(&Header::default(),
        &json!({"sub":uid.to_hex(),"username":"test","iat":chrono::Utc::now().timestamp(),"exp":chrono::Utc::now().timestamp()+300}),
        &EncodingKey::from_secret(secret.as_bytes())).unwrap()}
    };
    let a = session(alice);
    let b = session(bob);
    let result = a
        .call(
            Method::PATCH,
            "/chat/model-config",
            json!({"models":[{"id":"m","baseUrl":"https://example.org/v1","key":"private-value"}]}),
            200,
        )
        .await;
    assert!(!result.to_string().contains("private-value"));
    let config = a.get("/chat/model-config").await;
    assert_eq!(config["models"][0]["key"], "••••••••");
    assert_eq!(b.get("/chat/model-config").await["models"], json!([]));
    let usage = a.get("/dashboard/model-usage").await;
    assert_eq!(usage["summary"]["totalCalls"], 3);
    assert_eq!(usage["summary"]["totalUsedTokens"], 40);
    assert_eq!(usage["toolUsage"]["summary"]["totalUsedTokens"], 13);
    assert_eq!(
        b.get("/dashboard/model-usage").await["summary"]["totalCalls"],
        0
    );
    assert_eq!(
        a.get("/dashboard/overview").await["sessions"]["totalMessages"],
        1
    );
    let schedule=a.call(Method::POST,"/schedules",json!({"action":"create","token":"p","chatId":"c","spec":{
        "title":"daily","prompt":"fixture","firstAt":"2037-01-01T00:00:00Z","timezone":"UTC","repeat":"daily",
        "interval":2,"model":"m","newChatEachRun":true
    }}),201).await;
    a.call(Method::POST,"/schedules",json!({"action":"edit","id":schedule["id"],"spec":{
        "title":"edited","prompt":"fixture","firstAt":"2037-01-01T00:00:00Z","timezone":"UTC","repeat":"daily"
    }}),200).await;
    let edited = &a.get("/schedules").await["tasks"][0];
    assert_eq!(edited["title"], "edited");
    assert_eq!(edited["interval"], 2);
    assert_eq!(edited["model"], "m");
    assert_eq!(edited["newChatEachRun"], true);
    let pause = json!({"action":"pause","id":schedule["id"]});
    b.call(Method::POST, "/schedules", pause.clone(), 404).await;
    a.call(Method::POST, "/schedules", pause, 200).await;
    a.call(
        Method::POST,
        "/schedules",
        json!({"action":"resume","id":schedule["id"]}),
        200,
    )
    .await;
    let ssh=a.call(Method::POST,"/core/resources/manage",json!({"action":"create","name":"example","kind":"ssh","host":"example.org","port":22,"secret":"private-value"}),200).await;
    assert_eq!(ssh["resource"]["hasSecret"], true);
    assert!(!ssh.to_string().contains("private-value"));
    assert_eq!(
        b.get("/core/resources/manage").await["resources"],
        json!([])
    );
    let sample = a.get("/agent/skills/sample").await;
    assert_eq!(sample["location"], "/skills/sample/SKILL.md");
    assert_eq!(sample["sampledFiles"][0], "/skills/sample/SKILL.md");
    assert!(!sample["body"].as_str().unwrap().is_empty());
    a.call(
        Method::PATCH,
        "/skills/sample",
        json!({"enabled":false}),
        200,
    )
    .await;
    a.call(
        Method::POST,
        "/skills",
        json!({"name":"mine","content":"secret"}),
        201,
    )
    .await;
    assert_eq!(a.get("/agent/skills").await["skills"][0]["name"], "mine");
    assert_eq!(b.get("/agent/skills").await["skills"][0]["name"], "sample");
    a.call(
        Method::PATCH,
        "/skills/legacy",
        json!({"enabled":true}),
        200,
    )
    .await;
    assert_eq!(
        a.get("/agent/skills").await["skills"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        b.get("/agent/skills").await["skills"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let plugin=a.call(Method::POST,"/plugins",json!({"name":"fixture","endpointUrl":"https://example.org/mcp","authHeader":"private-value"}),201).await;
    assert!(!plugin.to_string().contains("private-value"));
    assert_eq!(
        b.get("/plugins").await["plugins"].as_array().unwrap().len(),
        2
    );
    task.abort();
    db.drop().await.unwrap();
}
