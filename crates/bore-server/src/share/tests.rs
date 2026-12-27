//! Uses the loopback-only Mongo and S3 fixtures provided by scripts/check-server.sh.
use super::*;
use jsonwebtoken::{EncodingKey, Header, encode};
use mongodb::{Client, bson::oid::ObjectId};
use reqwest::Method;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires disposable MongoDB and S3"]
async fn share_mongo_round_trip() {
    assert_eq!(std::env::var("BORE_TEST_TEMP_STORAGE").unwrap(), "1");
    assert_eq!(
        std::env::var("STORAGE_PRIVATE_BUCKET").unwrap(),
        "bore-library-fixture"
    );
    assert!(
        std::env::var("STORAGE_S3_ENDPOINT")
            .unwrap()
            .starts_with("http://127.0.0.1:")
    );
    let db = Client::with_uri_str(std::env::var("BORE_TEST_MONGODB_URI").unwrap())
        .await
        .unwrap()
        .database(&format!("bore_share_test_{}", Uuid::new_v4().simple()));
    projects::prepare_directories(&db).await.unwrap();
    let me = ObjectId::new();
    let other = ObjectId::new();
    let owner = me.to_hex();
    let token = Uuid::new_v4().simple().to_string();
    let temp = tempfile::tempdir().unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let s = AppState {
        db: db.clone(),
        root: temp.path().to_path_buf().into(),
        secret: Uuid::new_v4().to_string().into(),
        http: http.clone(),
        proxy: http.clone(),
        cloud: crate::cloud::Cloud::new().unwrap(),
    };
    let col = |name: &str| collection(&s, name);
    col("users")
        .insert_many([
            doc! {"_id":me,"username":"owner"},
            doc! {"_id":other,"username":"viewer"},
        ])
        .await
        .unwrap();
    storage::upload(
        &token,
        &json!({"/index.html":{"code":"hello"},"/data.txt":{"code":"first"},
                "/.env":{"code":"private"},"/.env.example":{"code":"template"},
                "/.files/input.txt":{"code":"private"},"/.aistudio/notes":{"code":"private"}}),
    )
    .await
    .unwrap();
    col("projects").insert_one(doc!{"token":&token,"userId":&owner,"name":"Source","template":"react",
        "workspace":{"kind":"connector","deviceId":"do-not-clone"}, "createdAt":"now","updatedAt":"first",
        "dependencies":{},"filesPath":format!("projects/{token}/files")}).await.unwrap();
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let app = routes().with_state(s.clone());
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let request =
        |who: ObjectId, method: Method, path: &str| {
            let session = encode(&Header::default(),
            &json!({"sub":who.to_hex(),"username":"fixture","iat":chrono::Utc::now().timestamp(),
                    "exp":chrono::Utc::now().timestamp()+300}),
            &EncodingKey::from_secret(s.secret.as_bytes())).unwrap();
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
            let status = response.status();
            let text = response.text().await.unwrap();
            assert_eq!(status, expected, "{text}");
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        }
    };
    let args = json!({"token":token,"mode":"preview"});
    call(other, Method::POST, "/api/share", args.clone(), 403).await;
    let link = call(me, Method::POST, "/api/share", args, 201).await;
    assert_eq!(link["buildStatus"], "success", "{link}");
    let key = link["shareId"].as_str().unwrap();
    let site = format!("/api/sites/{key}");
    let resource = format!("/api/share/{key}");
    let members = format!("{resource}/members");
    assert_eq!(link["url"], format!("{base}/share/preview/{key}"));
    let (project, _) = preview(&s, key, None).await.unwrap();
    record_visit(&s, &project, Some(&owner)).await.unwrap();
    assert_eq!(
        col("site_daily_visits")
            .count_documents(doc! {})
            .await
            .unwrap(),
        0
    );
    record_visit(&s, &project, None).await.unwrap();
    assert_eq!(
        col("site_daily_visits")
            .count_documents(doc! {})
            .await
            .unwrap(),
        1
    );
    let shared = call(me, Method::GET, &resource, Value::Null, 200).await;
    assert_eq!(shared["project"]["name"], "Source");
    let files = &shared["project"]["files"];
    assert_eq!(files["/.env.example"]["code"], "template");
    for path in ["/.env", "/.files/input.txt", "/.aistudio/notes"] {
        assert!(files.get(path).is_none());
        call(
            other,
            Method::GET,
            &format!("{site}{path}"),
            Value::Null,
            404,
        )
        .await;
    }
    assert_eq!(
        projects::files(&s, &project).await.unwrap()["/.env"]["code"],
        "private"
    );
    call(
        me,
        Method::POST,
        &format!("{resource}/clone"),
        Value::Null,
        403,
    )
    .await;
    for path in ["", "/", "/deep/link", "/index.html"] {
        assert_eq!(
            call(
                other,
                Method::GET,
                &format!("{site}{path}"),
                Value::Null,
                200
            )
            .await,
            "hello"
        );
    }
    call(
        other,
        Method::GET,
        &format!("{site}/build-meta.json"),
        Value::Null,
        404,
    )
    .await;
    assert_eq!(call(me, Method::HEAD, &site, Value::Null, 200).await, "");
    call(me, Method::PATCH, &members, json!({"restricted":true}), 200).await;
    assert_eq!(
        http.get(format!("{base}{site}"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    call(other, Method::GET, &site, Value::Null, 403).await;
    call(
        me,
        Method::PATCH,
        &members,
        json!({"username":"viewer"}),
        200,
    )
    .await;
    assert_eq!(
        call(other, Method::GET, &site, Value::Null, 200).await,
        "hello"
    );
    let run_tool = async |who: ObjectId, name: &str| {
        tool(
            &s,
            &who.to_hex(),
            json!({"name":name,"projectToken":token,"input":{"userId":other.to_hex()}}),
        )
        .await
    };
    assert_eq!(
        run_tool(ObjectId::new(), "get_site_status")
            .await
            .unwrap_err()
            .0,
        401
    );
    assert_eq!(run_tool(other, "unpublish_site").await.unwrap_err().0, 404);
    let published = run_tool(me, "publish_site").await.unwrap();
    assert_eq!(published["shareId"], key, "{published}");
    assert_eq!(published["ok"], true);
    assert_eq!(
        run_tool(me, "unpublish_site").await.unwrap()["unpublished"],
        true
    );
    call(me, Method::GET, &site, Value::Null, 404).await;
    let edit = call(
        me,
        Method::POST,
        "/api/share",
        json!({"token":token,"mode":"editable"}),
        201,
    )
    .await;
    let copy = call(
        other,
        Method::POST,
        &format!("/api/share/{}/clone", edit["shareId"].as_str().unwrap()),
        Value::Null,
        201,
    )
    .await;
    let project = col("projects")
        .find_one(doc! {"userId":other.to_hex(),"token":copy["token"].as_str().unwrap()})
        .await
        .unwrap()
        .unwrap();
    assert_eq!(project.get_str("name").unwrap(), "Source 副本");
    let workspace = project.get_document("workspace").unwrap();
    assert_eq!(workspace.get_str("kind").unwrap(), "remote-vm");
    assert!(!workspace.contains_key("deviceId"));
    let cloned = projects::files(&s, &project).await.unwrap();
    assert_eq!(cloned["/data.txt"]["code"], "first");
    assert_eq!(cloned, *files);

    // A generated file is frozen, while a live page follows edits and role changes.
    let file = "/api/artifact-share";
    let args = json!({"token":token,"path":"/data.txt"});
    call(other, Method::POST, file, args.clone(), 404).await;
    let saved = call(me, Method::POST, file, args, 201).await;
    let snapshot = format!("{file}?id={}&file=1", saved["id"].as_str().unwrap());
    storage::upload(&token, &json!({"/data.txt":{"code":"second"}}))
        .await
        .unwrap();
    assert_eq!(
        call(me, Method::GET, &snapshot, Value::Null, 200).await,
        "first"
    );
    let page = ObjectId::new();
    col("library_pages")
        .insert_one(doc! {"_id":page,"owner":&owner,"kind":"页面","name":"Title","body":"Body"})
        .await
        .unwrap();
    let saved = call(
        me,
        Method::POST,
        file,
        json!({"libraryItemId":page.to_hex()}),
        201,
    )
    .await;
    let live = format!("{file}?id={}", saved["id"].as_str().unwrap());
    call(other, Method::GET, &live, Value::Null, 404).await;
    call(
        me,
        Method::PATCH,
        &live,
        json!({"username":"viewer","canEdit":true}),
        200,
    )
    .await;
    assert_eq!(
        call(other, Method::GET, &live, Value::Null, 200).await["editablePageId"],
        page.to_hex()
    );
    let change = json!({"userId":other.to_hex(),"canEdit":false});
    call(other, Method::PATCH, &live, change.clone(), 403).await;
    call(me, Method::PATCH, &live, change, 200).await;
    assert!(
        call(other, Method::GET, &live, Value::Null, 200)
            .await
            .get("editablePageId")
            .is_none()
    );
    col("library_pages")
        .update_one(doc! {"_id":page}, doc! {"$set":{"body":"Revised"}})
        .await
        .unwrap();
    assert_eq!(
        call(
            other,
            Method::GET,
            &format!("{live}&file=1"),
            Value::Null,
            200
        )
        .await,
        "# Title\n\nRevised"
    );
    call(
        me,
        Method::PATCH,
        &live,
        json!({"userId":other.to_hex(),"remove":true}),
        200,
    )
    .await;
    call(other, Method::GET, &live, Value::Null, 404).await;
    col("library_pages")
        .update_one(doc! {"_id":page}, doc! {"$set":{"deleted":true}})
        .await
        .unwrap();
    call(me, Method::GET, &live, Value::Null, 404).await;
    server.abort();
    db.drop().await.unwrap();
}
