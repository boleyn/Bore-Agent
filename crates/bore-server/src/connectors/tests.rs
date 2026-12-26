use super::*;
use axum::http::HeaderValue;
use mongodb::bson::oid::ObjectId;
use url::Url;

fn fixture(provider: Provider, upstream: &str) -> Connector {
    let name = provider.name();
    Connector {
        provider,
        client_id: "client".into(),
        secret: "fixture".into(),
        redirect: format!("https://bore.example/api/library/connectors/{name}"),
        key: Some([7; 32]),
        api: format!("{upstream}/{name}"),
        token_url: format!("{upstream}/{name}/token"),
        dropbox_download: format!("{upstream}/dropbox/content"),
    }
}

#[test]
fn node_refresh_envelope_is_bound_to_provider_and_owner() {
    let google = fixture(Google, "");
    let box_store = fixture(Box, "");
    // Node createCipheriv, owner "owner", test key [7;32] and IV [1;12].
    assert_eq!(
        google
            .open("owner", "AQEBAQEBAQEBAQEBUmvunEs+YbvcZj48hiWVGASE78X1zIQ=")
            .unwrap(),
        "refresh"
    );
    assert_eq!(
        box_store
            .open("owner", "AQEBAQEBAQEBAQEBe/wRPppy67zyoA0LoReXdQSE78X1zIQ=")
            .unwrap(),
        "refresh"
    );
    let token = google.seal("owner", "refresh").unwrap();
    assert_eq!(google.open("owner", &token).unwrap(), "refresh");
    assert!(google.open("other", &token).is_err());
    assert!(box_store.open("owner", &token).is_err());
    assert!(google.open("owner", "YWJj").is_err());
}

#[test]
fn authorization_cookie_and_scopes_match_the_provider() {
    for provider in [Google, Dropbox, Box, SharePoint] {
        let config = fixture(provider, "");
        let r = config
            .authorize("user", &json!({"allowRename":true,"returnTo":"plugins"}))
            .unwrap();
        let cookie = r.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(cookie.starts_with(&format!("library_{}_state=user.", provider.name())));
        assert!(cookie.contains(&format!(
            "Path=/api/library/connectors/{};",
            provider.name()
        )));
        assert!(cookie.contains(".plugins; Max-Age=600;"));
        assert!(cookie.ends_with("HttpOnly; SameSite=Lax; Secure"));
    }
}

async fn mock_cloud(method: Method, uri: Uri, h: HeaderMap, body: Bytes) -> Response {
    let path = uri.path();
    if path.ends_with("/token") {
        let data: Params = url::form_urlencoded::parse(&body).into_owned().collect();
        assert_eq!(data["client_secret"], "fixture");
        assert_eq!(data["client_id"], "client");
        if data["grant_type"] == "authorization_code" {
            if path.starts_with("/sharepoint/") {
                assert_eq!(data["code_verifier"].len(), 43);
            }
            return Json(json!({"refresh_token":"initial","scope":if data["code"]=="grant"{"https://www.googleapis.com/auth/drive.metadata"}else{""}})).into_response();
        }
        assert!(matches!(
            data["refresh_token"].as_str(),
            "initial" | "renewed"
        ));
        return Json(json!({"refresh_token":"renewed","access_token":"access"})).into_response();
    }
    assert_eq!(h[header::AUTHORIZATION], "Bearer access");
    let q = params(&uri).unwrap();
    let content = match path {
        "/google" => {
            assert_eq!(
                q["q"],
                "trashed = false and 'me' in owners and name contains 'test\\'case'"
            );
            assert_eq!(q["pageToken"], "g");
            assert_eq!(q["orderBy"], "folder,quotaBytesUsed desc");
            json!({"files":[{"id":"g","name":"报告"}],"nextPageToken":"page2"})
        }
        "/google/g" if method == Method::PATCH => serde_json::from_slice(&body).unwrap(),
        "/google/g" => {
            json!({"name":"报告","size":"12000000","mimeType":"application/vnd.google-apps.document","capabilities":{"canDownload":true}})
        }
        "/google/g/export" => {
            assert_eq!(q["mimeType"], "text/markdown");
            return "# ok".into_response();
        }
        "/box/folders/0/items" => {
            json!({"entries":[{"id":"12","name":"b","type":"folder"}],"next_marker":"marker"})
        }
        "/box/files/12" => json!({"name":"b","size":12000000}),
        "/dropbox/search_v2" => {
            json!({"matches":[{"metadata":{"metadata":{"id":"id:x","name":"d",".tag":"file"}}}],"cursor":"next","has_more":true})
        }
        "/dropbox/content" => {
            assert_eq!(h["dropbox-api-arg"], r#"{"path":"id:x"}"#);
            return ([("dropbox-api-result", r#"{"name":"d","size":2}"#)], "ok").into_response();
        }
        "/sharepoint/search/query" => json!({"value":[{"hitsContainers":[{"hits":[
            {"resource":{"id":"a","name":"s","parentReference":{"driveId":"d!"}}},
            {"resource":{"name":"b","parentReference":{"siteId":"e,a,b","sharepointIds":{"listId":"l","listItemId":"1"}}}},
            {"resource":{"id":"c","name":"folder","folder":{},"parentReference":{"driveId":"d"}}}
        ],"moreResultsAvailable":true}]}]}),
        "/sharepoint/drives/d!/items/a" => json!({"name":"s","size":2,"file":{}}),
        "/sharepoint/drives/d!/items/a/content" => return "ok".into_response(),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(content).into_response()
}

async fn serve(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, task)
}

#[tokio::test]
#[ignore = "requires BORE_TEST_MONGODB_URI and a dummy AGENT_SANDBOX_EXEC_TOKEN"]
async fn connectors_mongo_round_trip() {
    let uri = env::var("BORE_TEST_MONGODB_URI").unwrap();
    let client = mongodb::Client::with_uri_str(uri).await.unwrap();
    let db = client.database(&format!("bore_test_{}", uuid::Uuid::new_v4().simple()));
    let (me, other) = (ObjectId::new(), ObjectId::new());
    db.collection::<Document>("users")
        .insert_many([doc! {"_id":me}, doc! {"_id":other}])
        .await
        .unwrap();
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let s = AppState {
        db: db.clone(),
        secret: "test-only".into(),
        root: root.path().to_path_buf().into(),
        http: http.clone(),
        proxy: http.clone(),
        internal: uuid::Uuid::new_v4().to_string().into(),
        cloud: crate::cloud::Cloud::new().unwrap(),
    };
    let (upstream, provider_server) = serve(Router::new().fallback(mock_cloud)).await;
    let providers = [Google, Dropbox, Box, SharePoint];
    let app = providers.into_iter().fold(Router::new(), |app, provider| {
        app.merge(fixture(provider, &upstream).routes())
    });
    let (base, server) = serve(app.with_state(s.clone())).await;
    let url = |path: &str| format!("{base}/api/library/connectors/{path}");
    let request = |who: ObjectId, method: Method, path: &str| {
        let now = chrono::Utc::now().timestamp();
        let jwt = jsonwebtoken::encode(
            &jsonwebtoken::Header::default(),
            &json!({"sub":who.to_hex(),"username":"test","iat":now,"exp":now+300}),
            &jsonwebtoken::EncodingKey::from_secret(s.secret.as_bytes()),
        )
        .unwrap();
        http.request(method, url(path)).bearer_auth(jwt)
    };
    let get = |path: &str| request(me, Method::GET, path);
    for p in providers {
        let name = p.name();
        let file_path = if p == Google {
            "drive-files".into()
        } else {
            format!("{name}-files")
        };
        assert_eq!(http.get(url(name)).send().await.unwrap().status(), 401);
        assert_eq!(get(&file_path).send().await.unwrap().status(), 409);
        let status = get(&format!("{name}?status=1"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(status, json!({"configured":true,"connected":false}));
        let start = request(me, Method::POST, name)
            .json(&json!({"returnTo":"plugins"}))
            .send()
            .await
            .unwrap();
        let cookie = start.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let info = start.json::<Value>().await.unwrap();
        let auth = Url::parse(info["url"].as_str().unwrap()).unwrap();
        let query: Params = auth.query_pairs().into_owned().collect();
        assert_eq!(query.contains_key("code_challenge"), p == SharePoint);
        let callback = format!("{name}?state={}&code=read", query["state"]);
        let stale = request(other, Method::GET, &callback)
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap();
        assert!(
            stale.headers()[header::LOCATION]
                .to_str()
                .unwrap()
                .ends_with("invalid-session")
        );
        assert!(!stale.headers().contains_key(header::SET_COOKIE));
        let completed = get(&callback)
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(completed.status(), 303);
        assert_eq!(
            completed.headers()[header::LOCATION],
            HeaderValue::from_str(&format!("/plugins?connector={name}&connection=connected"))
                .unwrap()
        );
        assert!(
            completed.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .contains("Max-Age=0")
        );
        assert_eq!(
            request(other, Method::GET, &file_path)
                .send()
                .await
                .unwrap()
                .status(),
            409
        );
    }
    for path in [
        "drive-files?file=..",
        "box-files?folder=x",
        "box-files?folder=1&folder=2",
        "dropbox-files?file=bad",
        "sharepoint-files?file=list:..:l:1",
    ] {
        assert_eq!(get(path).send().await.unwrap().status(), 400);
    }
    let renamed =
        || request(me, Method::PATCH, "drive-files?file=g").json(&json!({"name":" Update "}));
    let denied = renamed().send().await.unwrap();
    assert_eq!(denied.status(), 403);
    assert_eq!(denied.json::<Value>().await.unwrap()["authorize"], true);
    Google
        .collection(&s)
        .update_one(doc! {"_id":me.to_hex()}, doc! {"$set":{"canRename":true}})
        .await
        .unwrap();
    assert_eq!(
        renamed()
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["name"],
        "Update"
    );
    let listing = get("drive-files?query=test%27case&page=g&sort=size&direction=desc")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(listing["nextPageToken"], "page2");
    let content = get("drive-files?file=g").send().await.unwrap();
    assert_eq!(content.headers()["x-attachment-type"], "text/markdown");
    assert_eq!(
        content.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert!(
        content.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .ends_with(".md")
    );
    assert_eq!(content.text().await.unwrap(), "# ok");
    let lists = [
        (
            "box-files",
            json!({"files":[{"id":"12","name":"b","folder":true}],"nextCursor":"marker"}),
        ),
        (
            "dropbox-files?query=test",
            json!({"files":[{"id":"id:x","name":"d","folder":false}],"nextCursor":"next"}),
        ),
        (
            "sharepoint-files?query=test",
            json!({"files":[{"id":"d!:a","name":"s","folder":false},{"id":"list:e,a,b:l:1","name":"b","folder":false}],"nextCursor":"50"}),
        ),
    ];
    for (path, expected) in lists {
        assert_eq!(
            get(path)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap(),
            expected
        );
    }
    for path in ["dropbox-files?file=id:x", "sharepoint-files?file=d!:a"] {
        assert_eq!(get(path).send().await.unwrap().text().await.unwrap(), "ok");
    }
    assert_eq!(get("box-files?file=12").send().await.unwrap().status(), 413);
    for p in [Box, SharePoint] {
        let row = p
            .collection(&s)
            .find_one(doc! {"_id":me.to_hex()})
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            fixture(p, &upstream)
                .open(&me.to_hex(), row.get_str("token").unwrap())
                .unwrap(),
            "renewed"
        );
        assert!(!row.contains_key("refreshingUntil"));
    }
    Box.collection(&s).update_one(doc!{"_id":me.to_hex()},doc!{"$set":{"refreshingUntil":DateTime::from_millis(DateTime::now().timestamp_millis()+20_000)}}).await.unwrap();
    assert_eq!(get("box-files").send().await.unwrap().status(), 409);
    server.abort();
    provider_server.abort();
    db.drop().await.unwrap();
}
