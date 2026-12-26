use super::*;
use mongodb::{Client, bson::oid::ObjectId};
use tokio::fs;

#[test]
fn old_scope_paths_and_boundaries() {
    assert_eq!(
        legacy::directory(std::path::Path::new("."), "owner", "t", "周报")
            .file_name()
            .unwrap(),
        "ff15debd926eca98ed3a3941373d262a394e00d450c2323f26c8b68c309b9f3e"
    );
    assert!(key("../escape").is_err());
    assert!(key("000000000000000000000000000000000000").is_err());
    assert_eq!(truncate("abc🚀", 4), "abc");
    assert_eq!(truncate("abc🚀", 5), "abc🚀");
}

#[tokio::test]
#[ignore = "requires disposable MongoDB and dummy AGENT_SANDBOX_EXEC_TOKEN"]
async fn tasks_mongo_round_trip() {
    let root = tempfile::tempdir().unwrap();
    let uri = std::env::var("BORE_TEST_MONGODB_URI").unwrap();
    let db = Client::with_uri_str(uri)
        .await
        .unwrap()
        .database(&format!("bore_task_test_{}", Uuid::new_v4().simple()));
    ensure_indexes(&db).await.unwrap();
    ensure_indexes(&db).await.unwrap();
    let user = ObjectId::new();
    let uid = user.to_hex();
    db.collection::<Document>("users")
        .insert_one(doc! {"_id":user,"username":"me"})
        .await
        .unwrap();
    db.collection::<Document>("projects")
        .insert_one(doc! {"token":"p","userId":&uid})
        .await
        .unwrap();
    let http = reqwest::Client::new();
    let state = AppState {
        db: db.clone(),
        root: root.path().to_path_buf().into(),
        internal: Uuid::new_v4().to_string().into(),
        secret: Uuid::new_v4().to_string().into(),
        http: http.clone(),
        proxy: http,
        cloud: crate::cloud::Cloud::new().unwrap(),
    };
    let mut headers = HeaderMap::new();
    let args = json!({"token":"p","chatId":"c","action":"start","prompt":"generate"});
    assert_eq!(
        bridge(State(state.clone()), headers.clone(), Json(args.clone()))
            .await
            .unwrap_err()
            .0,
        401
    );
    headers.insert("x-bore-internal", state.internal.parse().unwrap());
    headers.insert("x-bore-user", uid.parse().unwrap());
    let rpc = |payload: Value| bridge(State(state.clone()), headers.clone(), Json(payload));
    let created = rpc(args).await.unwrap().0;
    let task = &created["task"];
    let id = task["id"].as_str().unwrap();
    let lease = &created["lease"];
    assert_eq!(task["status"], "running");
    assert!(task.get("worker").is_none());
    for chat in ["other", "0"] {
        let got = rpc(json!({"token":"p","chatId":chat,"action":"get","id":id}))
            .await
            .unwrap()
            .0;
        assert!(got.is_null());
    }
    assert!(
        rpc(json!({"token":"other","chatId":"c","action":"get","id":id}))
            .await
            .is_err()
    );
    assert!(
        rpc(json!({"token":"p","chatId":"c","action":"get","id":"../escape"}))
            .await
            .is_err()
    );
    let store = Store::new(&state, &uid, "p", "c");
    let peer = json!({"lease":lease});
    assert_eq!(
        store
            .worker(id, &json!({"lease":"wrong"}), true)
            .await
            .unwrap()["stop"],
        true
    );
    assert_eq!(store.worker(id, &peer, true).await.unwrap()["stop"], false);
    assert_eq!(store.lookup(id, true).await.unwrap()["status"], "running");
    assert_eq!(store.worker(id, &peer, true).await.unwrap()["stop"], true);
    let finished = json!({"status":"completed","lease":lease,"result":"done","usage":{"calls":2,"totalTokens":20}});
    store.worker(id, &finished, false).await.unwrap();
    assert_eq!(store.worker(id, &finished, false).await.unwrap_err().0, 409);
    let cancelled = store.lookup(id, false).await.unwrap();
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["usage"], finished["usage"]);
    assert!(cancelled.get("leaseUntil").is_none());

    // Concurrent starts contend on both partial indexes. No oversubscription.
    let starts = futures_util::future::join_all((0..6).map(|_| store.start("parallel"))).await;
    assert_eq!(starts.iter().filter(|r| r.is_ok()).count(), 2);
    assert!(
        starts
            .iter()
            .filter_map(|r| r.as_ref().err())
            .all(|e| e.0 == 429)
    );
    for i in 0..6 {
        Store::new(&state, &uid, "p", &format!("chat-{i}"))
            .start("running")
            .await
            .unwrap();
    }
    assert_eq!(
        Store::new(&state, &uid, "p", "more")
            .start("busy")
            .await
            .unwrap_err()
            .0,
        429
    );
    let started = starts.into_iter().find_map(Result::ok).unwrap();
    let expired_id = started["task"]["id"].as_str().unwrap();
    store
        .table
        .update_one(
            store.filter(expired_id),
            doc! {"$set":{"leaseUntil":42_i64}},
        )
        .await
        .unwrap();
    let stale = json!({"lease":started["lease"],"status":"completed"});
    assert_eq!(
        store.worker(expired_id, &stale, true).await.unwrap()["stop"],
        true
    );
    assert_eq!(
        store.worker(expired_id, &stale, false).await.unwrap_err().0,
        409
    );
    let interrupted = store.lookup(expired_id, false).await.unwrap();
    assert_eq!(interrupted["updatedAt"], 42);
    assert_eq!(interrupted["status"], "interrupted");
    assert_eq!(store.lookup(expired_id, false).await.unwrap(), interrupted);
    let next = store.start("next").await.unwrap();
    let task_id = next["task"]["id"].as_str().unwrap();
    store
        .worker(
            task_id,
            &json!({"lease":next["lease"],"status":"completed","result":"report"}),
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        store.lookup(task_id, true).await.unwrap()["status"],
        "completed"
    );

    // Existing file workers retain ownership until they finish. Completed
    // records remain available even if the legacy directory is then removed.
    let old = Store::new(&state, &uid, "p", "legacy");
    fs::create_dir_all(&old.directory).await.unwrap();
    let old_id = Uuid::new_v4().to_string();
    let path = old.directory.join(format!("{old_id}.json"));
    let mut row = json!({"id":old_id,"status":"running","prompt":"old job","updatedAt":7});
    fs::write(&path, row.to_string()).await.unwrap();
    assert_eq!(
        old.lookup(&old_id, false).await.unwrap()["status"],
        "interrupted"
    );
    row["leaseUntil"] = json!(now() + 60_000);
    fs::write(&path, row.to_string()).await.unwrap();
    assert_eq!(
        old.lookup(&old_id, true).await.unwrap()["status"],
        "running"
    );
    assert!(path.with_extension("json.cancel").exists());
    assert_eq!(old.list().await.unwrap()[0]["status"], "running");
    row["status"] = json!("cancelled");
    fs::write(&path, row.to_string()).await.unwrap();
    assert_eq!(old.list().await.unwrap()[0]["status"], "cancelled");
    fs::remove_dir_all(&old.directory).await.unwrap();
    assert_eq!(
        old.lookup(&old_id, false).await.unwrap()["status"],
        "cancelled"
    );
    db.drop().await.unwrap();
}
