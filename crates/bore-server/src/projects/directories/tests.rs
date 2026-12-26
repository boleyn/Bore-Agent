use super::*;
use crate::{AppState, auth, cloud::Cloud, projects};
use axum::{
    Json,
    extract::{Query, State},
    http::HeaderMap,
};
use futures_util::future::try_join_all;
use jsonwebtoken::{EncodingKey, Header, encode};
use mongodb::{Client, bson::oid::ObjectId};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[test]
fn safe_labels_and_short_suffixes() {
    assert_eq!(
        label("  客户   周报 v1.2_第三版  "),
        "客户 周报 v1.2_第三版"
    );
    assert_eq!(label("../a\\b//c...d"), "a-b-c.d");
    assert_eq!(label(".device-access"), "device-access");
    for bad in ["", " . ", "..", "../", "///", "\0", "**", " 🙈 "] {
        assert_eq!(label(bad), "项目");
    }
    assert_eq!(candidate("项目", 1), "项目");
    assert_eq!(candidate("项目", 2), "项目-2");
    assert_eq!(
        candidate(&label(&"甲".repeat(70)), 21),
        format!("{}-21", "甲".repeat(61))
    );
    assert_eq!(candidate(&label(&"𠀀".repeat(64)), 1).len(), 252);
}

#[test]
fn only_recognize_former_generated_names() {
    let token = "0123456789abcdef0123456789abcdef";
    assert!(generated(token, token));
    assert!(generated(&format!("中文-名称_{token}-{token}"), token));
    for custom in [
        "中文",
        "a-2",
        "another-0123456789abcdef",
        "0123456789abcdef0123456789abcdee",
    ] {
        assert!(!generated(custom, token));
    }
    for prefix in ["../", "hidden/", ".hidden-", "spaces here-", "-"] {
        assert!(!generated(&format!("{prefix}name-{token}"), token));
    }
    assert!(!generated("客户-abc", "abc"));
    let invalid = "z".repeat(32);
    assert!(!generated(&invalid, &invalid));
}

#[tokio::test]
#[ignore = "requires BORE_TEST_MONGODB_URI, temporary S3 and a dummy AGENT_SANDBOX_EXEC_TOKEN"]
async fn project_directories_mongo_round_trip() {
    assert_eq!(std::env::var("BORE_TEST_TEMP_STORAGE").as_deref(), Ok("1"));
    let client = Client::with_uri_str(std::env::var("BORE_TEST_MONGODB_URI").unwrap())
        .await
        .unwrap();
    let token = || Uuid::new_v4().simple().to_string();
    let db = client.database(&format!("bore_directories_test_{}", token()));
    auth::ensure_indexes(&db).await.unwrap();
    prepare_directories(&db).await.unwrap();
    let user = ObjectId::new();
    let uid = user.to_hex();
    let other = ObjectId::new().to_hex();
    db.collection::<Document>("users")
        .insert_one(doc! {"_id":user, "username":"fixture"})
        .await
        .unwrap();
    let projects = db.collection::<Document>("projects");
    let first = token();
    let second = token();
    let old = format!("旧名称-{first}");
    let local = token();
    let custom = format!("备注-{}", token());
    let cloud = |token: &str, dir: &str| {
        doc! {
            "userId":&uid, "name":"同名 项目", "token":token,
            "workspace":{"kind":"remote-vm", "directoryName":dir}
        }
    };
    projects.insert_many([
        cloud(&first, &old), cloud(&second, &second),
        cloud(&token(), "同名 项目"), cloud(&token(), &custom),
        doc! {"userId":&uid, "name":"本机", "token":&local, "workspace":{"kind":"connector","directoryName":&local}},
    ]).await.unwrap();
    prepare_directories(&db).await.unwrap();
    let snapshot = || projects.find(doc! {}).sort(doc! {"_id":1});
    let rows = snapshot()
        .await
        .unwrap()
        .try_collect::<Vec<_>>()
        .await
        .unwrap();
    let workspaces = rows
        .iter()
        .map(|d| d.get_document("workspace").unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        workspaces[0].get_str("directoryName").unwrap(),
        "同名 项目-2"
    );
    assert_eq!(workspaces[0].get_str("legacyDirectoryName").unwrap(), old);
    assert_eq!(
        workspaces[1].get_str("directoryName").unwrap(),
        "同名 项目-3"
    );
    assert_eq!(
        workspaces[1].get_str("legacyDirectoryName").unwrap(),
        second
    );
    for (workspace, expected) in workspaces[2..].iter().zip(["同名 项目", &custom, &local]) {
        assert_eq!(workspace.get_str("directoryName").unwrap(), expected);
        assert!(!workspace.contains_key("legacyDirectoryName"));
    }
    prepare_directories(&db).await.unwrap();
    assert_eq!(
        rows,
        snapshot()
            .await
            .unwrap()
            .try_collect::<Vec<_>>()
            .await
            .unwrap()
    );
    assert_eq!(
        allocate(&db, &uid, &first, "同名 项目").await.unwrap(),
        "同名 项目-2"
    );
    assert_eq!(
        allocate(&db, &other, &token(), "同名 项目").await.unwrap(),
        "同名 项目"
    );
    assert_ne!(allocate(&db, &uid, &token(), &old).await.unwrap(), old);

    let clients: Vec<_> = (0..12).map(|_| token()).collect();
    let names = try_join_all(clients.iter().map(|t| allocate(&db, &uid, t, "并发")))
        .await
        .unwrap();
    assert_eq!(
        names.into_iter().collect::<HashSet<_>>(),
        (1..=12).map(|n| candidate("并发", n)).collect()
    );

    let secret = token();
    let session = encode(
        &Header::default(),
        &json!({
            "sub":uid,"username":"fixture","iat":chrono::Utc::now().timestamp(),
            "exp":chrono::Utc::now().timestamp()+300
        }),
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let state = AppState {
        db: db.clone(),
        root: std::env::current_dir().unwrap().into(),
        secret: secret.into(),
        http: http.clone(),
        internal: token().into(),
        proxy: http,
        cloud: Cloud::new().unwrap(),
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        "authorization",
        format!("Bearer {session}").parse().unwrap(),
    );
    let create = async || {
        let (_, Json(project)) = projects::create(
            State(state.clone()),
            headers.clone(),
            Json(json!({"name":"编号 TEST"})),
        )
        .await
        .unwrap();
        project
    };
    let original = create().await;
    assert_eq!(original["workspace"]["directoryName"], "编号 TEST");
    let query = HashMap::from([("token".into(), original["token"].as_str().unwrap().into())]);
    let _ = projects::remove(State(state.clone()), headers.clone(), Query(query))
        .await
        .unwrap();
    prepare_directories(&db).await.unwrap();
    assert_eq!(create().await["workspace"]["directoryName"], "编号 TEST-2");
    db.drop().await.unwrap();
}
