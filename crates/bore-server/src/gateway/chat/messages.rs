use super::{Error, new_id, rows, trimmed};
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn sdk(role: &str, message: Value, source: &Value) -> Value {
    let id = source["uuid"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(new_id);
    let timestamp = source["timestamp"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true));
    let mut out = json!({"type":role,"uuid":id,"timestamp":timestamp});
    out["message"] = message;
    out
}

pub(crate) fn assistant(content: Value, mut extras: Value) -> Value {
    if !extras.is_object() {
        extras = json!({});
    }
    extras["role"] = json!("assistant");
    extras["content"] = content;
    sdk("assistant", extras, &Value::Null)
}

fn quotes(source: &Value) -> Vec<Value> {
    let raw = source["meta"]
        .get("selectionQuotes")
        .filter(|v| !v.is_null())
        .unwrap_or(&source["additional_kwargs"]["selectionQuotes"]);
    let mut out = vec![];
    for item in rows(raw) {
        let Some(text) = trimmed(&item["text"]) else {
            continue;
        };
        let id = trimmed(&item["id"])
            .map(str::to_owned)
            .unwrap_or_else(|| format!("quote-{}", out.len() + 1));
        let mut quote = json!({"id":id,"text":text});
        if let Some(message) = trimmed(&item["messageId"]) {
            quote["messageId"] = json!(message);
        }
        if matches!(item["role"].as_str(), Some("user" | "assistant" | "system")) {
            quote["role"] = item["role"].clone();
        }
        out.push(quote);
    }
    out
}

fn role(row: &Value) -> Option<&str> {
    [&row["type"], &row["role"], &row["message"]["role"]]
        .into_iter()
        .find_map(trimmed)
        .filter(|r| matches!(*r, "user" | "assistant" | "system" | "tool"))
}

fn sdk_message(source: &Value, role: &str) -> Value {
    let raw = source["message"]
        .get("content")
        .filter(|v| !v.is_null())
        .unwrap_or(&source["content"]);
    let content = match raw {
        Value::String(_) | Value::Array(_) => raw.clone(),
        Value::Number(_) | Value::Bool(_) => Value::String(raw.to_string()),
        _ => Value::String(crate::history::extract_text(raw)),
    };
    let mut msg = json!({"role":role});
    msg["content"] = content;
    let mut out = sdk(if role == "tool" { "assistant" } else { role }, msg, source);
    if source["meta"].is_object() {
        out["meta"] = source["meta"].clone();
    }
    let selected = quotes(source);
    if !selected.is_empty() {
        out["meta"]["selectionQuotes"] = Value::Array(selected);
    }
    out
}

/// Only the stateless API accepts history from the wire. Attach server-loaded
/// images once, to the most recent user message, preserving the persisted SDK
/// content separately from prompt-only quote prefixes.
pub(super) fn incoming(
    input: &Value,
    images: Value,
    stateless: bool,
) -> Result<(Value, Vec<Value>), Error> {
    let items = rows(input);
    let Some(index) = items.iter().rposition(|m| role(m) == Some("user")) else {
        return Err(Error::bad(if items.iter().any(|m| role(m).is_some()) {
            "缺少用户消息"
        } else {
            "缺少 messages"
        }));
    };
    let mut user = sdk_message(&items[index], "user");
    let content = &mut user["message"]["content"];
    if let Value::Array(mut blocks) = images
        && !blocks.is_empty()
        && !rows(content).iter().any(|b| b["type"] == "image")
    {
        match content.take() {
            Value::Array(parts) => blocks.extend(parts),
            Value::String(s) if !s.trim().is_empty() => {
                blocks.push(json!({"type":"text","text":s}))
            }
            _ => {}
        }
        *content = Value::Array(blocks);
    }
    let prior = if stateless {
        items[..index].iter().filter_map(project).collect()
    } else {
        vec![]
    };
    Ok((user, prior))
}

fn project(raw: &Value) -> Option<Value> {
    Some(payload(&sdk_message(raw, role(raw)?)))
}

pub(super) fn payloads(items: &Value) -> Vec<Value> {
    rows(items).iter().filter_map(project).collect()
}

pub(super) fn payload(user: &Value) -> Value {
    let mut msg = user["message"].clone();
    if msg["role"] == "tool" {
        return json!({"role":"tool","tool_call_id":new_id(),"content":text(&msg["content"])});
    }
    let quotes = rows(&user["meta"]["selectionQuotes"]);
    if msg["role"] != "user" || quotes.is_empty() {
        return msg;
    }
    let mut prefix = String::new();
    for (index, quote) in quotes.iter().enumerate() {
        let Some(value) = trimmed(&quote["text"]) else {
            continue;
        };
        if quotes.len() == 1 {
            prefix.push_str("[用户引用的对话片段]\n");
        } else {
            prefix.push_str(&format!("[引用片段 {}]\n", index + 1));
        }
        prefix.push_str("> ");
        prefix.push_str(&value.replace('\n', "\n> "));
        prefix.push_str("\n\n");
    }
    if prefix.is_empty() {
        return msg;
    }
    prefix.push_str("请重点围绕以上引用的内容回答下面的问题：");
    if let Some(list) = msg["content"].as_array_mut() {
        list.insert(0, json!({"type":"text","text":prefix}));
    } else {
        if let Some(original) = msg["content"].as_str().filter(|s| !s.trim().is_empty()) {
            prefix.push_str("\n\n");
            prefix.push_str(original);
        }
        msg["content"] = Value::String(prefix);
    }
    msg
}

/// SDK fallback for non-text content. Deliberately excludes tool inputs.
pub(crate) fn text(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    rows(content)
        .iter()
        .filter_map(|part| match part["type"].as_str()? {
            "text" => part["text"].as_str(),
            "thinking" => part["thinking"].as_str(),
            "tool_result" => part["content"].as_str(),
            _ => None,
        })
        .collect()
}

fn normalized(content: &Value) -> String {
    let mut parts = Vec::new();
    for part in rows(content) {
        if part["type"] == "text"
            && let Some(s) = trimmed(&part["text"])
        {
            parts.push(s.to_owned());
        } else if part["type"] == "attachment" {
            let name = trimmed(&part["name"]);
            let path = trimmed(&part["storage_path"]);
            if name.is_some() || path.is_some() {
                let mime = trimmed(&part["mime_type"])
                    .map(|s| format!(" mime={s}"))
                    .unwrap_or_default();
                parts.push(format!(
                    "[attachment] name={} path={}{mime}",
                    name.unwrap_or("file"),
                    path.unwrap_or("unknown")
                ));
            }
        }
    }
    if parts.is_empty() {
        text(content).trim().to_owned()
    } else {
        parts.join("\n")
    }
}

pub(super) fn directives(messages: &[Value]) -> Vec<String> {
    messages
        .iter()
        .filter(|m| m["role"] == "system")
        .map(|m| normalized(&m["content"]))
        .filter(|s| !s.is_empty())
        .collect()
}

pub(super) fn attachments(content: &Value) -> Vec<String> {
    rows(content)
        .iter()
        .filter(|b| b["type"] == "attachment")
        .map(|part| {
            let name = part["name"].as_str().map(str::trim).unwrap_or("file");
            trimmed(&part["storage_path"])
                .map(|s| format!("{name}: {s}"))
                .unwrap_or_else(|| name.to_owned())
        })
        .collect()
}

fn openai(entry: &Value) -> Option<Value> {
    let role = entry["role"].as_str()?;
    if !matches!(role, "user" | "assistant") {
        return None;
    }
    let content = &entry["content"];
    let plain = normalized(content);
    if role == "user" {
        let mut images = vec![];
        for block in rows(content) {
            let source = &block["source"];
            if block["type"] == "image"
                && source["type"] == "base64"
                && let Some(media @ ("image/png" | "image/jpeg" | "image/gif" | "image/webp")) =
                    source["media_type"].as_str()
                && let Some(data) = source["data"].as_str().filter(|s| !s.is_empty())
            {
                images.push(json!({"type":"image_url","image_url":{"url":format!("data:{media};base64,{data}")}}));
            }
        }
        if !images.is_empty() {
            if !plain.is_empty() {
                images.insert(0, json!({"type":"text","text":plain}));
            }
            return Some(json!({"role":role,"content":images}));
        }
    }
    (!plain.is_empty()).then(|| json!({"role":role,"content":plain}))
}

fn interaction_notes(history: &Value) -> Vec<String> {
    let mut notes = vec![];
    for raw in rows(history) {
        let extra = &raw["additional_kwargs"];
        if let Some(answers) = extra["planQuestionResponse"]["answers"].as_object() {
            let pairs: Vec<_> = answers
                .iter()
                .filter_map(|(key, value)| trimmed(value).map(|s| format!("\"{key}\"=\"{s}\"")))
                .collect();
            if !pairs.is_empty() {
                notes.push(format!(
                    "[User answered clarifying questions]: {}",
                    pairs.join(", ")
                ));
            }
        }
        let plan = &extra["planModeApprovalResponse"];
        if plan.is_object() {
            notes.push(
                if plan["decision"] == "reject" {
                    "[User rejected the plan. Refine it before coding.]"
                } else {
                    "[User approved the plan. You can now start implementing.]"
                }
                .to_owned(),
            );
        }
        let permission = &extra["permissionApprovalResponse"];
        if permission.is_object() {
            let action = if permission["decision"] == "reject" {
                "rejected"
            } else {
                "approved"
            };
            let tool = trimmed(&permission["toolName"])
                .map(|name| format!(" for {name}"))
                .unwrap_or_default();
            notes.push(format!("[User {action} permission{tool}.]"));
        }
    }
    notes
}

pub(crate) fn identity(context: &Value) -> String {
    hex::encode(Sha256::digest(context.to_string().as_bytes()))
}

/// A checkpoint has already passed the database's transcript fingerprint
/// check. Also bind it to the active model, permissions, tools and workspace.
pub(crate) fn history(prepared: &Value, context: &Value) -> Vec<Value> {
    let checkpoint = &prepared["checkpoint"];
    if checkpoint["version"] == 1
        && checkpoint["identity"]
            == context
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| identity(context))
        && let Some(saved) = checkpoint["messages"].as_array()
        && saved
            .iter()
            .all(|m| matches!(m["role"].as_str(), Some("assistant" | "user" | "tool")))
        && bore_agent::conversation_groups(saved).is_ok()
    {
        let mut messages = saved.clone();
        if let Some(current) = prepared["currentMessages"].as_array() {
            messages.extend(current.iter().filter_map(openai));
        } else if let Some(last) = rows(&prepared["messages"]).last().and_then(openai) {
            messages.push(last);
        }
        return messages;
    }
    let mut messages: Vec<_> = rows(&prepared["messages"])
        .iter()
        .filter_map(openai)
        .collect();
    let notes = interaction_notes(&prepared["historyMessages"]);
    if !notes.is_empty()
        && let Some(last) = messages.last_mut()
    {
        let note = notes.join("\n");
        if last["role"] != "user" {
            messages.push(json!({"role":"user","content":note}));
        } else if let Some(parts) = last["content"].as_array_mut() {
            parts.push(json!({"type":"text","text":note}));
        } else if let Value::String(s) = &mut last["content"] {
            s.push_str("\n\n");
            s.push_str(&note);
        }
    }
    messages
}
