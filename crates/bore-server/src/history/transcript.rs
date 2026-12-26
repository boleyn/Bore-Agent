//! Private SDK checkpoints are bound to the visible transcript. Changing a
//! message or its attachments invalidates replay; collapsing tool traces does not.
use super::*;
use serde::Serialize;
use sha2::{Digest, Sha256};

#[derive(Serialize)]
struct Visible<'a> {
    role: &'a str,
    text: &'a str,
    #[serde(rename = "nonText")]
    non_text: Vec<&'a Value>,
}

fn fingerprint(messages: &[Value]) -> Result<String, Error> {
    let mut hash = Sha256::new();
    hash.update(b"[");
    for (i, row) in messages.iter().enumerate() {
        if i != 0 {
            hash.update(b",");
        }
        let role = [&row["role"], &row["message"]["role"], &row["type"]]
            .into_iter()
            .find_map(|v| v.as_str().and_then(nonempty))
            .unwrap_or_default();
        let content = if row["content"].is_null() {
            &row["message"]["content"]
        } else {
            &row["content"]
        };
        let blocks = content
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(content));
        let mut non_text = vec![];
        let mut text = String::new();
        for block in blocks {
            if let Some(value) = block.as_str() {
                text.push_str(value);
            } else if block["type"] == "text" {
                text.push_str(block["text"].as_str().unwrap_or_default());
            } else if role != "assistant" && !block.is_null() {
                non_text.push(block);
            }
        }
        // Field order matches the pre-migration JSON representation.
        hash.update(serde_json::to_vec(&Visible {
            role,
            text: text.trim(),
            non_text,
        })?);
    }
    hash.update(b"]");
    Ok(hex::encode(hash.finalize()))
}

fn message(sdk: &Value, role: &str, artifacts: &Value) -> Result<Value, Error> {
    let uuid = param(sdk, "uuid")?;
    let msg = &sdk["message"];
    let mut kwargs = json!({"sdkMessage":sdk});
    if let Some(quotes) = sdk["meta"]["selectionQuotes"]
        .as_array()
        .filter(|xs| !xs.is_empty())
    {
        kwargs["selectionQuotes"] = json!(quotes);
    }
    if role == "assistant" {
        kwargs["planModeState"] = json!(msg["permissionMode"] == "plan");
        if let Some(mode) = msg.get("permissionMode") {
            kwargs["chatMode"] = mode.clone();
        }
        let usage = &msg["usage"];
        if let (Some(model), Some(input), Some(output)) = (
            msg["model"].as_str().and_then(nonempty),
            usage["input_tokens"].as_u64(),
            usage["output_tokens"].as_u64(),
        ) && input.saturating_add(output) > 0
        {
            let used = input.saturating_add(output);
            let max = msg["maxContext"]
                .as_u64()
                .filter(|n| *n > 0)
                .unwrap_or_else(|| read::default_window(model));
            let percent = (used as f64 / max as f64 * 100.).min(100.);
            kwargs["contextWindow"] = json!({"model":model,"usedTokens":used,"used":used,"maxContext":max,"total":max,"remainingTokens":max.saturating_sub(used),"usedPercent":percent,"percentage":percent});
        }
        if let Some(version) = artifacts["version"].as_str() {
            let sizes = artifacts["sizes"]
                .as_array()
                .ok_or_else(|| Error::bad("无效的文件版本"))?;
            let mut paths = sizes
                .iter()
                .filter_map(|v| v["path"].as_str())
                .collect::<Vec<_>>();
            paths.sort_unstable();
            kwargs["workspaceArtifactVersion"] = json!(version);
            kwargs["workspaceArtifactSizes"] = json!(sizes);
            kwargs["workspaceArtifactPaths"] = json!(paths);
        }
    }
    let mut row = json!({"id":uuid,"role":role,"content":msg.get("content").cloned().unwrap_or_else(||json!("")),"additional_kwargs":kwargs});
    for key in ["uuid", "type", "message", "timestamp", "meta"] {
        if let Some(value) = sdk.get(key) {
            row[key] = value.clone();
        }
    }
    Ok(row)
}

impl Chat<'_> {
    fn checkpoints(&self) -> Collection<Document> {
        self.state.db.collection("agent_context_checkpoints")
    }
    pub(super) async fn transcript(&self) -> Result<Value, Error> {
        let messages = if self.lookup(false).await?.is_some() {
            self.messages(None).await?
        } else {
            vec![]
        };
        let mut filter = self.filter();
        filter.insert("historyHash", fingerprint(&messages)?);
        let checkpoint = self
            .checkpoints()
            .find_one(filter)
            .projection(doc! {"checkpoint":1})
            .await?;
        Ok(
            json!({"messages":messages,"checkpoint":checkpoint.as_ref().and_then(|d|d.get("checkpoint"))}),
        )
    }
    pub(super) async fn save_goal(&self, body: &Value) -> Result<Value, Error> {
        let table = self.checkpoints();
        if let Some(data) = body.get("value") {
            table
                .update_one(
                    self.filter(),
                    doc! {"$set":{"goal":bson::to_bson(data)?,"updatedAt":DateTime::now()}},
                )
                .upsert(true)
                .await?;
            return Ok(Value::Null);
        }
        Ok(json!(
            table
                .find_one(self.filter())
                .projection(doc! {"goal":1})
                .await?
                .as_ref()
                .and_then(|d| d.get("goal"))
        ))
    }
    pub(super) async fn commit_turn(&self, body: &Value) -> Result<(), Error> {
        let messages = [
            message(&body["user"], "user", &Value::Null)?,
            message(&body["assistant"], "assistant", &body["artifacts"])?,
        ];
        self.append(&messages, None, false).await?;
        if body["checkpoint"].is_object()
            && self
                .checkpoint(&body["checkpoint"], &messages[1]["id"])
                .await
                .is_err()
        {
            // The visible transcript is durable even if the optional replay cache is unavailable.
            eprintln!("chat: checkpoint could not be saved");
        }
        Ok(())
    }
    async fn checkpoint(&self, checkpoint: &Value, last_id: &Value) -> Result<(), Error> {
        let _guard = self.edit_lock().await;
        let history = self.messages(None).await?;
        if history.last().is_none_or(|m| &m["id"] != last_id) {
            return Ok(());
        }
        self.checkpoints().update_one(self.filter(),doc!{"$set":{"historyHash":fingerprint(&history)?,"checkpoint":bson::to_bson(checkpoint)?,"updatedAt":DateTime::now()}}).upsert(true).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn visible_text_survives_trace_flattening_but_edits_and_attachments_invalidate_replay() {
        let user = json!({"role":"user","content":[{"type":"text","text":"inspect"},{"type":"image_url","image_url":{"url":"fixture:a"}}]});
        let assistant = json!({"role":"assistant","content":[{"type":"thinking","thinking":"internal"},{"type":"tool_use","name":"Read","input":{}},{"type":"text","text":"Verified.\n"}]});
        let expected = fingerprint(&[user.clone(), assistant]).unwrap();
        let mut flat = [user, json!({"role":"assistant","content":"Verified."})];
        assert_eq!(expected, fingerprint(&flat).unwrap());
        assert_ne!(expected, fingerprint(&flat[..1]).unwrap());
        flat[0]["content"][1]["image_url"]["url"] = json!("fixture:b");
        assert_ne!(expected, fingerprint(&flat).unwrap());
        assert_eq!(
            fingerprint(&[json!({"role":"user","content":"inspect"})]).unwrap(),
            fingerprint(&[json!({"role":"user","content":[{"type":"text","text":"inspect"}]})])
                .unwrap()
        );
        assert_eq!(
            fingerprint(&[json!({"role":"user","content":"inspect"})]).unwrap(),
            hex::encode(Sha256::digest(
                br#"[{"role":"user","text":"inspect","nonText":[]}]"#
            ))
        );
    }
    #[test]
    fn assistant_metadata_and_artifacts_survive_storage() {
        let row=message(&json!({"uuid":"a","message":{"model":"test","maxContext":100,"usage":{"input_tokens":10,"output_tokens":5},"permissionMode":"plan"}}),"assistant",&json!({"version":"v","sizes":[{"path":"/z","size":4},{"path":"/a","size":2}]})).unwrap();
        let meta = &row["additional_kwargs"];
        assert_eq!(meta["contextWindow"]["remainingTokens"], 85);
        assert_eq!(meta["planModeState"], true);
        assert_eq!(meta["workspaceArtifactPaths"], json!(["/a", "/z"]));
    }
}
