//! Keep the existing customization directory and filenames. Each module
//! serializes its read-modify-write operations and publishes via rename.
use crate::{AppState, Error};
use serde_json::Value;
use std::{
    env,
    path::{Path, PathBuf},
};
use tokio::{fs, io::AsyncWriteExt};
use uuid::Uuid;

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
pub fn id(prefix: &str, name: &str, default: &str) -> String {
    let slug = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    let slug = &slug[..slug.len().min(60)];
    format!(
        "{prefix}-{}-{}",
        if slug.is_empty() { default } else { slug },
        &Uuid::new_v4().simple().to_string()[..12]
    )
}
pub fn file(state: &AppState, filename: &str) -> PathBuf {
    let data = env::var("AISTUDIO_CUSTOMIZATION_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "data".into());
    state.root.join(data.trim()).join(filename)
}

pub async fn read(path: &Path, default: Value) -> Result<Value, Error> {
    match fs::read(path).await {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(default),
        Err(e) => Err(e.into()),
    }
}
pub async fn save(path: &Path, value: &Value) -> Result<(), Error> {
    save_bytes(path, &serde_json::to_vec_pretty(value)?).await
}
pub(crate) async fn save_bytes(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let Some(parent) = path.parent() else {
        return Err(Error::internal("invalid customization path"));
    };
    fs::create_dir_all(parent).await?;
    let temp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let result = async {
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut f = options.open(&temp).await?;
        f.write_all(bytes).await?;
        f.sync_all().await?;
        drop(f);
        fs::rename(&temp, path).await?;
        Ok::<(), Error>(())
    }
    .await;
    if result.is_err() {
        let _ = fs::remove_file(temp).await;
    }
    result
}
