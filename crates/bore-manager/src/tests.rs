use super::*;
use crate::{Fleet, Host, Manager, app};
use axum::{
    Json, Router,
    body::Body,
    extract::Request,
    response::Response,
    routing::{get, post},
};
use hyper::server::conn::http2::Builder;
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    service::TowerToHyperService,
};
use std::{fs, os::unix::fs::MetadataExt};
use std::{
    os::unix::fs::symlink,
    sync::{Arc, Mutex},
};
use tokio::{io::AsyncWriteExt, net::UnixStream, task::JoinHandle};
use tokio::{net::UnixListener, sync::Notify, time::timeout};
use tower::ServiceExt;

const USER: &str = "user-0123456789abcdef01234567";
const OTHER: &str = "user-aaaaaaaaaaaaaaaaaaaaaaaa";
const RUN: &str = "697e87f2-3277-4f7a-b8ed-20b5e9f80a91";

fn fixture(root: &Path) -> Docker {
    Docker {
        api: client(&root.join("docker.sock")).unwrap(),
        socket_root: root.into(),
        worker_uid: root.metadata().unwrap().uid(),
        socket_volume: "bore-local_worker-control".into(),
        scope: scope("bore-local_worker-control"),
        image: "pinned-image".into(),
        network: "isolated".into(),
    }
}
fn fleet() -> Fleet {
    Fleet {
        entries: Mutex::default(),
        max: 1,
    }
}
fn manager(root: &Path) -> Arc<Manager> {
    Arc::new(Manager {
        docker: fixture(root),
        fleet: fleet(),
        token: "fixture".into(),
        idle: Duration::from_millis(1),
    })
}

fn serve(path: &Path, router: Router) {
    let listener = UnixListener::bind(path).unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
}
async fn send(manager: Arc<Manager>, action: &str, payload: Value) -> Response {
    app(manager)
        .oneshot(
            Request::post(action)
                .header("x-fastgpt-exec-token", "fixture")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[test]
fn docker_identity_preserves_home_volumes_and_rejects_other_owners() {
    let docker = fixture(Path::new("/tmp"));
    assert_eq!(docker.scope, "bore-7e999226e3b1");
    let spec = docker.config(USER);
    assert_eq!(
        spec["HostConfig"]["Mounts"][0]["Source"],
        format!("bore-7e999226e3b1-{USER}-home")
    );
    assert_eq!(spec["HostConfig"]["Mounts"][0]["Target"], "/home");
    assert_eq!(
        spec["HostConfig"]["Mounts"][1]["VolumeOptions"]["Subpath"],
        USER
    );
    assert_eq!(spec["HostConfig"]["Mounts"][1]["ReadOnly"], true);
    assert_eq!(spec["HostConfig"]["CapDrop"], json!(["ALL"]));
    assert_ne!(spec["HostConfig"]["Privileged"], true);
    let caps = spec["HostConfig"]["CapAdd"].as_array().unwrap();
    assert!(caps.iter().any(|c| c == "SETUID") && caps.iter().any(|c| c == "SETGID"));
    assert!(
        !caps
            .iter()
            .any(|c| c == "SYS_ADMIN" || c == "NET_ADMIN" || c == "SYS_PTRACE")
    );
    assert_eq!(spec["Hostname"], "bore-cloud");
    assert_eq!(spec["User"], "1000:1000");
    assert_eq!(
        spec["Entrypoint"],
        json!(["/usr/local/bin/bore-host", "worker"])
    );
    assert_eq!(
        spec["Env"],
        json!([
            "USER=bore",
            "LOGNAME=bore",
            "HOME=/home/user",
            "FASTGPT_WORKDIR=/home/user",
            "BORE_CLOUD_RUNTIME=hermes",
            format!("BORE_WORKSPACE_KEY={USER}")
        ])
    );
    assert!(!spec.to_string().contains("docker.sock"));
    assert!(!spec.to_string().contains("FASTGPT_EXEC_TOKEN"));
    assert!(check_owner(&spec["Labels"], &docker.scope, USER).is_ok());
    assert!(check_owner(&spec["Labels"], &docker.scope, OTHER).is_err());
    assert!(check_owner(&spec["Labels"], "another", USER).is_err());
}

#[tokio::test]
async fn user_reservations_are_distinct_bounded_and_released() {
    let fleet = fleet();
    let a = fleet.get(USER, true).unwrap();
    let b = fleet.get(USER, true).unwrap();
    assert!(Arc::ptr_eq(&a, &b));
    assert!(fleet.get(OTHER, true).is_none());
    fleet.forget(USER, &a);
    assert!(fleet.get(OTHER, true).is_none());
    drop(b);
    fleet.forget(USER, &a);
    assert!(fleet.get(OTHER, true).is_some());
    assert!(fleet.get(USER, false).is_none());
}

#[test]
fn only_valid_workspace_keys_can_address_docker_objects() {
    assert!(valid_user(USER));
    for invalid in [
        "user-",
        "default",
        "user-0123456789abcdef01234567/..",
        "user-0123456789abcdef01234567\n",
        "user-0123456789ABCDEF01234567",
    ] {
        assert!(!valid_user(invalid));
    }
}

#[tokio::test]
async fn concurrent_lease_renewals_and_expiry() {
    let host = Host::new();
    let mut state = host.lifecycle.lock().await;
    let now = std::time::Instant::now();
    state.renew("A");
    state.renew("B");
    state.leases.remove("A");
    assert!(state.busy(now));
    assert!(!state.busy(now + Duration::from_secs(121)));
    assert!(state.leases.is_empty());
}

#[tokio::test]
async fn unauthorized_requests_and_invalid_frames_cannot_allocate_workers() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let payload = json!({"workspaceKey":USER,"protocolVersion":2});
    let res = app(m.clone())
        .oneshot(
            Request::post("/ensure")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let res = send(m.clone(), "/agent", payload.clone()).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let res = send(
        m.clone(),
        "/ensure",
        json!({"workspaceKey":USER,"protocolVersion":1}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let res = send(m.clone(), "/status", payload).await;
    assert_eq!(res.status(), StatusCode::OK);
    for op in ["next", "cancel"] {
        let res = send(
            m.clone(),
            "/agent",
            json!({"workspaceKey":USER,"protocolVersion":2,"op":op,"runId":RUN}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
    assert!(m.fleet.keys().is_empty());
}

fn worker(socket: PathBuf, owner: &str, router: Router) -> JoinHandle<()> {
    let hello = format!("BORE/2 {owner}\n");
    tokio::spawn(async move {
        let mut conn = loop {
            match UnixStream::connect(&socket).await {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                result => break result.unwrap(),
            }
        };
        if conn.write_all(hello.as_bytes()).await.is_ok() {
            let _ = Builder::new(TokioExecutor::new())
                .serve_connection(TokioIo::new(conn), TowerToHyperService::new(router))
                .await;
        }
    })
}

#[tokio::test]
async fn refuses_symlinked_control_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let docker = fixture(tmp.path());
    fs::create_dir(tmp.path().join(OTHER)).unwrap();
    symlink(tmp.path().join(OTHER), tmp.path().join(USER)).unwrap();
    assert!(docker.listen(USER).is_err());
    assert!(!tmp.path().join(OTHER).join("manager.sock").exists());
}

#[tokio::test]
async fn rejects_wrong_registration_and_recovers_after_disconnect() {
    let tmp = tempfile::tempdir().unwrap();
    let dock = fixture(tmp.path());
    let ch = dock.listen(USER).unwrap();
    let socket = tmp.path().join(USER).join("manager.sock");
    let worker_app = Router::new().route("/health", get(async || "ok"));
    timeout(Duration::from_secs(5), async {
        // The workspace in the greeting cannot change the socket's owner.
        worker(socket.clone(), OTHER, worker_app.clone())
            .await
            .unwrap();
        assert!(!ch.connected());
        let first = worker(socket.clone(), USER, worker_app.clone());
        let sender = ch.sender().await.unwrap();
        assert!(ch.connected());
        first.abort();
        while ch.connected() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(sender.is_closed());
        let second = worker(socket.clone(), USER, worker_app);
        let _fresh = ch.sender().await.unwrap();
        assert!(ch.connected());
        drop(ch);
        assert!(!socket.exists());
        second.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn terminal_io_reuses_the_worker_and_only_open_can_start_one() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let rpc = |frame: Value| json!({"protocolVersion":2, "workspaceKey":USER, "runId":RUN, "op":"rpc", "frame":frame});
    let io = ["pty_read", "pty_write", "pty_resize", "pty_close"];
    for op in io {
        let res = send(m.clone(), "/agent", rpc(json!({"op":op}))).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
    assert!(m.fleet.keys().is_empty());

    let inspections = Arc::new(AtomicUsize::new(0));
    let count = inspections.clone();
    let fake = json!({"Id":"a".repeat(64),"Config":{"Labels":m.docker.config(USER)["Labels"]},
        "State":{"Running":true},"Image":"pinned-image"});
    serve(
        &tmp.path().join("docker.sock"),
        Router::new().route(
            &format!("/v1.47/containers/{}/json", m.docker.name(USER)),
            get(async move || {
                count.fetch_add(1, Ordering::Relaxed);
                Json(fake)
            }),
        ),
    );
    let _worker = worker(
        tmp.path().join(USER).join("manager.sock"),
        USER,
        Router::new()
            .route("/health", get(async || "ok"))
            .route("/agent", post(async |body: Json<Value>| body)),
    );
    let ordinary = [
        json!({"op":"pty_open"}),
        json!({"op":"exec"}),
        json!("legacy"),
        json!(["pty_write"]),
        json!({"op":42}),
        Value::Null,
    ];
    let ordinary_count = ordinary.len();
    for frame in ordinary {
        let res = send(m.clone(), "/agent", rpc(frame)).await;
        assert_eq!(res.status(), StatusCode::OK);
    }
    assert_eq!(inspections.load(Ordering::Relaxed), ordinary_count);
    for op in io {
        let body = rpc(json!({"op":op, "data":"hi"}));
        let res = send(m.clone(), "/agent", body.clone()).await;
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), MAX_BODY)
            .await
            .unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), body);
    }
    assert_eq!(inspections.load(Ordering::Relaxed), ordinary_count);
}

#[tokio::test]
async fn a_pending_next_can_be_cancelled_over_the_same_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let fake = json!({"Id":"a".repeat(64),"Config":{"Labels":m.docker.config(USER)["Labels"]},
        "State":{"Running":true},"Image":"pinned-image"});
    serve(
        &tmp.path().join("docker.sock"),
        Router::new().route(
            &format!("/v1.47/containers/{}/json", m.docker.name(USER)),
            get(async move || Json(fake)),
        ),
    );
    let socket = tmp.path().join(USER).join("manager.sock");
    let polling = Arc::new(Notify::new());
    let started = polling.clone();
    let cancelled = Arc::new(Notify::new());
    let _worker = worker(
        socket,
        USER,
        Router::new().route("/health", get(async || "ok")).route(
            "/agent",
            post(
                move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                    let started = started.clone();
                    let cancelled = cancelled.clone();
                    async move {
                        assert!(headers.get("x-fastgpt-exec-token").is_none());
                        assert_eq!(body["projectDirectory"], "one");
                        assert_eq!(body["frame"]["number"], 23);
                        match body["op"].as_str().unwrap() {
                            "next" => {
                                started.notify_one();
                                cancelled.notified().await;
                            }
                            "cancel" => cancelled.notify_one(),
                            "rpc" | "start" => {}
                            _ => unreachable!(),
                        }
                        Json(body)
                    }
                },
            ),
        ),
    );
    let frame = |op: &str| json!({"protocolVersion":2,"workspaceKey":USER,"runId":RUN,"projectDirectory":"one","op":op,"frame":{"number":23}});
    timeout(Duration::from_secs(4), async {
        for op in ["start", "rpc"] {
            let res = send(m.clone(), "/agent", frame(op)).await;
            assert_eq!(res.status(), StatusCode::OK);
        }
        // Streaming and cancellation must not contact Docker for every token.
        fs::remove_file(tmp.path().join("docker.sock")).unwrap();
        let poll = tokio::spawn(send(m.clone(), "/agent", frame("next")));
        polling.notified().await;
        m.collect(USER, false).await.unwrap();
        let res = send(m.clone(), "/agent", frame("cancel")).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(poll.await.unwrap().status(), StatusCode::OK);
    })
    .await
    .unwrap();
}
