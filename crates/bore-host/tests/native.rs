#![cfg(unix)]
// All registrations live under temporary homes. Do not touch installed browsers.
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
    time::timeout,
};

const HOST: &str = env!("CARGO_BIN_EXE_bore-host");
const ID: &str = "abcdefghijklmnopabcdefghijklmnop";

fn isolated(host: &Path, home: &Path) -> Command {
    let mut command = Command::new(host);
    command
        .env_clear()
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"));
    command
}

#[test]
fn native_registration_alias_is_scoped_and_atomic() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let alias = home.join("browser-native-host");
    symlink(HOST, &alias).unwrap();
    let invoke = |args: &[&str]| isolated(&alias, home).args(args).output().unwrap();
    let path = home
        .join(if cfg!(target_os = "macos") {
            "Library/Application Support/Google/Chrome"
        } else {
            ".config/google-chrome"
        })
        .join("NativeMessagingHosts/ai.studio.browser.json");
    assert!(invoke(&["register", "chrome", ID]).status.success());
    let payload = fs::read(&path).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(
        manifest["allowed_origins"],
        serde_json::json!([format!("chrome-extension://{ID}/")])
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!invoke(&["register", "chrome", "*"]).status.success());
    assert!(invoke(&["unregister", "edge"]).status.success());
    assert_eq!(fs::read(&path).unwrap(), payload);
    for _ in 0..2 {
        assert!(invoke(&["unregister", "chrome"]).status.success());
        assert!(!path.exists());
    }
}

#[tokio::test]
async fn native_relay_closes_when_either_peer_disconnects() {
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let home = temp.path();
    let directory = home.join(".aistudio-browser");
    fs::create_dir(&directory).unwrap();
    let listener = UnixListener::bind(directory.join("connector.sock")).unwrap();
    let origin = format!("chrome-extension://{ID}/");
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        !isolated(Path::new(HOST), home)
            .arg(&origin)
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    for close_extension in [true, false] {
        timeout(Duration::from_secs(5), async {
            let mut command = isolated(Path::new(HOST), home);
            if close_extension {
                command.arg("browser-native-host");
            }
            command
                .args([&origin, "--parent-window=0"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            let mut child = tokio::process::Command::from(command)
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut input = child.stdin.take().unwrap();
            let mut output = child.stdout.take().unwrap();
            let (mut peer, _) = listener.accept().await.unwrap();
            let offer = br#"{"type":"offer"}"#;
            input
                .write_all(&(offer.len() as u32).to_ne_bytes())
                .await
                .unwrap();
            input.write_all(offer).await.unwrap();
            let mut header = [0; 4];
            peer.read_exact(&mut header).await.unwrap();
            assert_eq!(u32::from_ne_bytes(header), offer.len() as u32);
            let mut data = vec![0; offer.len()];
            peer.read_exact(&mut data).await.unwrap();
            assert_eq!(data, offer);
            let reply = br#"{"type":"approved"}"#;
            peer.write_all(&(reply.len() as u32).to_ne_bytes())
                .await
                .unwrap();
            peer.write_all(reply).await.unwrap();
            output.read_exact(&mut header).await.unwrap();
            assert_eq!(u32::from_ne_bytes(header), reply.len() as u32);
            data.resize(reply.len(), 0);
            output.read_exact(&mut data).await.unwrap();
            assert_eq!(data, reply);
            if close_extension {
                drop(input);
            } else {
                drop(peer);
            }
            assert!(child.wait().await.unwrap().success());
        })
        .await
        .expect("native host did not exit on disconnect");
    }
}
