//! Exercise the command line against a loopback fixture, without developer
//! credentials, user keychains, a desktop, MongoDB or an actual model.
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode, header},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::Output,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{net::TcpListener, process::Command, time::timeout};

const TOKEN: &str = "bore_cli_0123456789012345678901234567890123456789012";
const DEVICE: &str = "test-device-private";
fn authorized(h: &HeaderMap) -> bool {
    h.get(header::AUTHORIZATION)
        .is_some_and(|v| v == &format!("Bearer {TOKEN}"))
}
fn info() -> Value {
    json!({"project":"Example","username":"Alex","expiresAt":2000000000})
}
async fn run(dir: &Path, args: &[&str], success: bool) -> Output {
    let out = timeout(
        Duration::from_secs(12),
        Command::new(env!("CARGO_BIN_EXE_bore-host"))
            .args(args)
            .current_dir(dir)
            .env("BORE_HOME", dir.join("private"))
            .env_remove("BORE_MODEL_NAME")
            .env_remove("BORE_MODEL_BASE_URL")
            .env_remove("BORE_MODEL_KEY")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    for bytes in [&out.stdout, &out.stderr] {
        let log = String::from_utf8_lossy(bytes);
        assert!(!log.contains(TOKEN) && !log.contains(DEVICE));
    }
    assert_eq!(
        out.status.success(),
        success,
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

#[tokio::test]
async fn isolated_cloud_login_chat_and_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let revoked = Arc::new(AtomicBool::new(false));
    let flag = revoked.clone();
    let app=Router::new()
        .route("/api/cli/start",post(||async{
            Json(json!({"deviceCode":DEVICE,"userCode":"ABCDE23456","expiresIn":10,"interval":1}))
        }))
        .route("/api/cli/token",post(|Json(body):Json<Value>|async move{
            assert_eq!(body,json!({"deviceCode":DEVICE}));
            let mut data=info();
            data["token"]=json!(TOKEN);
            Json(data)
        }))
        .route("/api/cli/me",get(|h:HeaderMap|async move{
            assert!(authorized(&h));Json(info())
        }))
        .route("/api/cli/chat",post(|h:HeaderMap,Json(body):Json<Value>|async move{
            assert!(authorized(&h));
            assert_eq!(body,json!({"stream":true,"messages":[{"role":"user","content":"hello"}]}));
            ([(header::CONTENT_TYPE,"text/event-stream")],concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"))
        }))
        .route("/api/cli/logout",post(move|h:HeaderMap|{
            let flag=flag.clone();
            async move{assert!(authorized(&h));flag.store(true,Ordering::Relaxed);StatusCode::OK}
        }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    run(root, &["cloud", "hello"], false).await;
    let login = run(root, &["login", &origin], true).await;
    let instructions = String::from_utf8(login.stderr).unwrap();
    assert!(instructions.contains("ABCDE-23456") && instructions.contains("/account/devices"));
    assert!(!root.join("private/device").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in ["private", "private/session"] {
            assert_eq!(
                root.join(file).metadata().unwrap().permissions().mode() & 0o077,
                0
            );
        }
    }
    run(root, &["login", &origin], false).await;
    run(root, &["status"], true).await;
    let result = run(root, &["cloud", "hello"], true).await;
    assert_eq!(String::from_utf8(result.stdout).unwrap(), "你好\n");
    run(root, &["logout"], true).await;
    assert!(revoked.load(Ordering::Relaxed));
    assert!(!root.join("private/session").exists());
    run(root, &["cloud", "hello"], false).await;
    task.abort();
}
