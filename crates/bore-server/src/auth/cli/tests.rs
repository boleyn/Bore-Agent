use super::*;

#[test]
fn codes_are_case_insensitive_and_rate_budgets_are_separate() {
    for _ in 0..20 {
        let code = user_code();
        let formatted = format!("{}-{}", &code[..5], &code[5..]).to_ascii_lowercase();
        assert_eq!(normalize(&formatted).unwrap(), code);
    }
    for code in ["ABC", "0000000000", "ABCDEF#GHI", "ABCDEFGHIJX"] {
        assert!(normalize(code).is_err());
    }
    let key = random("test");
    limit("approve", key.clone(), 1).unwrap();
    assert_eq!(limit("approve", key.clone(), 1).unwrap_err().0, 429);
    limit("pending", key, 1).unwrap();
}

struct Fixture {
    server: String,
    client: reqwest::Client,
}

impl Fixture {
    async fn request(&self, path: &str, bearer: &str, body: Value) -> (u16, Value) {
        let url = format!("{}/api/{path}", self.server);
        let mut req = if body.is_null() {
            self.client.get(url)
        } else {
            self.client.post(url).json(&body)
        };
        if !bearer.is_empty() {
            req = req.bearer_auth(bearer);
        }
        let res = req.send().await.unwrap();
        let status = res.status().as_u16();
        (status, res.json().await.unwrap())
    }
    async fn call(&self, path: &str, bearer: &str, body: Value, expected: u16) -> Value {
        let (status, response) = self.request(path, bearer, body).await;
        assert_eq!(status, expected, "{path}");
        response
    }
    async fn start(&self) -> Value {
        let codes = self.call("cli/start", "", json!({}), 200).await;
        assert_eq!(codes["expiresIn"], 600);
        assert_eq!(codes["interval"], 3);
        codes
    }
    async fn approve(&self, jwt: &str, codes: &Value, project: &str, expected: u16) {
        self.call(
            "cli/approve",
            jwt,
            json!({"userCode":codes["userCode"],"projectToken":project}),
            expected,
        )
        .await;
    }
    async fn issue(&self, jwt: &str) -> String {
        let codes = self.start().await;
        self.approve(jwt, &codes, "cloud", 200).await;
        let record = self
            .call(
                "cli/token",
                "",
                json!({"deviceCode":codes["deviceCode"]}),
                200,
            )
            .await;
        record["token"].as_str().unwrap().to_owned()
    }
}

#[tokio::test]
#[ignore = "requires disposable BORE_TEST_MONGODB_URI and dummy AGENT_SANDBOX_EXEC_TOKEN"]
async fn cli_authorization_mongo_round_trip() {
    let client = Client::with_uri_str(env::var("BORE_TEST_MONGODB_URI").unwrap())
        .await
        .unwrap();
    let db = client.database(&format!("bore_cli_test_{}", uuid::Uuid::new_v4().simple()));
    auth::ensure_indexes(&db).await.unwrap();
    auth::ensure_indexes(&db).await.unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let root = tempfile::tempdir().unwrap();
    let state = AppState {
        db: db.clone(),
        root: root.path().to_owned().into(),
        secret: random("secret").into(),
        http: http.clone(),
        proxy: http.clone(),
        cloud: cloud::Cloud::new().unwrap(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let f = Fixture {
        server: format!("http://{}", listener.local_addr().unwrap()),
        client: http,
    };
    let app = public_api(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let me = ObjectId::new();
    let other = ObjectId::new();
    users(&state)
        .insert_many([
            doc! {"_id":me,"username":"me","passwordHash":hash("before").await.unwrap()},
            doc! {"_id":other,"username":"other"},
        ])
        .await
        .unwrap();
    let projects = db.collection::<Document>("projects");
    projects.insert_many([
        doc!{"userId":me.to_hex(),"token":"cloud","name":"云项目","workspace":{"kind":"remote-vm"}},
        doc!{"userId":me.to_hex(),"token":"local","name":"本机","workspace":{"kind":"connector"}},
        doc!{"userId":other.to_hex(),"token":"foreign","name":"同名","workspace":{"kind":"remote-vm"}},
    ]).await.unwrap();
    let jwt = issue(&state.secret, me.to_hex(), "me".into(), "").unwrap();
    let foreign = issue(&state.secret, other.to_hex(), "other".into(), "").unwrap();
    let table = grants(&state);

    let codes = f.start().await;
    let pending = table.find_one(doc! {}).await.unwrap().unwrap().to_string();
    assert!(!pending.contains(codes["userCode"].as_str().unwrap()));
    assert!(!pending.contains(codes["deviceCode"].as_str().unwrap()));
    let poll = json!({"deviceCode":codes["deviceCode"]});
    assert_eq!(
        f.call("cli/token", "", poll.clone(), 200).await,
        json!({"pending":true})
    );
    f.approve("", &codes, "cloud", 401).await;
    f.approve(&jwt, &codes, "local", 403).await;
    f.approve(&jwt, &codes, "foreign", 403).await;
    f.approve(&jwt, &codes, "cloud", 200).await;
    f.approve(&foreign, &codes, "foreign", 400).await;
    let (a, b) = tokio::join!(
        f.request("cli/token", "", poll.clone()),
        f.request("cli/token", "", poll.clone()),
    );
    let (success, replayed) = if a.0 == 200 { (a, b) } else { (b, a) };
    assert_eq!((success.0, replayed.0), (200, 400));
    let mut login = success.1;
    let token = login.as_object_mut().unwrap().remove("token").unwrap();
    let token = token.as_str().unwrap();
    assert!(
        !table
            .find_one(doc! {})
            .await
            .unwrap()
            .unwrap()
            .to_string()
            .contains(token)
    );
    assert_eq!(login["project"], "云项目");
    assert_eq!(login["username"], "me");
    let ttl = login["expiresAt"].as_i64().unwrap() - chrono::Utc::now().timestamp();
    assert!((TTL - 10..=TTL).contains(&ttl));
    assert_eq!(f.call("cli/me", token, Value::Null, 200).await, login);
    f.call("cli/me", &jwt, Value::Null, 401).await;
    f.call("auth/me", token, Value::Null, 401).await;
    f.call("cli/sessions", token, Value::Null, 401).await;
    f.call(
        "cli/chat",
        token,
        json!({"messages":[{"role":"user","content":"x"}],"token":"foreign"}),
        400,
    )
    .await;
    let own = f.call("cli/sessions", &jwt, Value::Null, 200).await;
    assert_eq!(own["projects"], json!([{"token":"cloud","name":"云项目"}]));
    assert_eq!(own["sessions"][0]["project"], "云项目");
    assert_eq!(own["sessions"][0]["expiresAt"], login["expiresAt"]);
    assert_eq!(
        f.call("cli/sessions", &foreign, Value::Null, 200).await["sessions"],
        json!([])
    );
    let revoke = json!({"id":own["sessions"][0]["id"]});
    f.call("cli/revoke", &foreign, revoke.clone(), 404).await;
    f.call("cli/revoke", &jwt, revoke, 200).await;
    f.call("cli/me", token, Value::Null, 401).await;

    let token = f.issue(&jwt).await;
    f.call("cli/logout", &token, json!({}), 200).await;
    f.call("cli/me", &token, Value::Null, 401).await;
    let token = f.issue(&jwt).await;
    let pending = f.start().await;
    table
        .update_many(doc! {}, doc! {"$set":{"expiresAt":expires(-1)}})
        .await
        .unwrap();
    f.call("cli/me", &token, Value::Null, 401).await;
    f.approve(&jwt, &pending, "cloud", 400).await;
    f.call(
        "cli/token",
        "",
        json!({"deviceCode":pending["deviceCode"]}),
        400,
    )
    .await;

    let token = f.issue(&jwt).await;
    let pending = f.start().await;
    f.approve(&jwt, &pending, "cloud", 200).await;
    f.call(
        "auth/change-password",
        &jwt,
        json!({"oldPassword":"before","newPassword":"after!"}),
        200,
    )
    .await;
    f.call("cli/me", &token, Value::Null, 401).await;
    f.call(
        "cli/token",
        "",
        json!({"deviceCode":pending["deviceCode"]}),
        401,
    )
    .await;
    let pending = f.start().await;
    f.approve(&jwt, &pending, "cloud", 401).await;
    let account = by_id(&state, &me.to_hex()).await.unwrap();
    let refreshed = issue(&state.secret, me.to_hex(), "me".into(), epoch(&account)).unwrap();
    let token = f.issue(&refreshed).await;
    projects
        .update_one(
            doc! {"token":"cloud"},
            doc! {"$set":{"workspace.kind":"connector"}},
        )
        .await
        .unwrap();
    f.call(
        "cli/chat",
        &token,
        json!({"messages":[{"role":"user","content":"x"}]}),
        403,
    )
    .await;
    task.abort();
    db.drop().await.unwrap();
}
