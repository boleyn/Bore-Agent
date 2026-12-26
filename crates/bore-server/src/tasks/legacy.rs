//! Import completed file-backed tasks on demand. A previous worker may still
//! be writing a running task, so observe it in place until it actually exits.
use super::*;
use sha2::{Digest, Sha256};
use std::{io::ErrorKind, path::Path};
use tokio::fs;

pub(super) fn directory(root: &Path, user: &str, token: &str, chat: &str) -> PathBuf {
    // Matches contextIdentity(JSON string) in the old TypeScript task store.
    let encoded = json!(format!("{user}:{token}:{chat}")).to_string();
    root.join(".aistudio/agent-tasks")
        .join(hex::encode(Sha256::digest(encoded)))
}

impl Store {
    pub(super) async fn legacy_tasks(&self) -> Result<Vec<Value>, Error> {
        let mut files = match fs::read_dir(&self.directory).await {
            Ok(d) => d,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut filter = self.scope.clone();
        filter.insert("legacy", true);
        let imported = self
            .table
            .distinct("_id", filter)
            .await?
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect::<std::collections::HashSet<_>>();
        let mut live = Vec::new();
        while let Some(entry) = files.next_entry().await? {
            let name = entry.file_name();
            if let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json"))
                && key(id).is_ok()
                && !imported.contains(id)
                && let Some(task) = self.legacy_task(id, false).await?
                && matches!(task["status"].as_str(), Some("running" | "interrupted"))
            {
                live.push(task);
            }
        }
        Ok(live)
    }

    pub(super) async fn legacy_task(&self, id: &str, cancel: bool) -> Result<Option<Value>, Error> {
        let path = self.directory.join(format!("{id}.json"));
        match fs::symlink_metadata(&path).await {
            Ok(meta) if meta.is_file() && meta.len() <= 1 << 20 => {}
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
            _ => return Ok(None),
        }
        let bytes = fs::read(&path).await?;
        let Ok(record) = serde_json::from_slice::<Value>(&bytes) else {
            return Ok(None);
        };
        if record["id"] != id {
            return Ok(None);
        }
        let mut row = self.filter(id);
        for field in [
            "status",
            "prompt",
            "createdAt",
            "updatedAt",
            "leaseUntil",
            "result",
            "usage",
        ] {
            if let Some(v) = record.get(field) {
                row.insert(field, bson::to_bson(v)?);
            }
        }
        match row.get_str("status").unwrap_or_default() {
            "running" => {
                let lease = record["leaseUntil"].as_i64().unwrap_or_default();
                if lease <= now() {
                    row.insert("status", "interrupted");
                    row.insert("result", INTERRUPTED);
                    if lease > 0 {
                        row.insert("updatedAt", lease);
                    }
                    row.remove("leaseUntil");
                } else if cancel {
                    let marker = path.with_extension("json.cancel");
                    match fs::File::create_new(marker).await {
                        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e.into()),
                        _ => {}
                    }
                }
            }
            "completed" | "cancelled" | "failed" => {
                row.insert("legacy", true);
                self.table
                    .update_one(self.filter(id), doc! {"$setOnInsert":&row})
                    .upsert(true)
                    .await?;
            }
            _ => return Ok(None),
        }
        Ok(Some(view(row)))
    }
}
