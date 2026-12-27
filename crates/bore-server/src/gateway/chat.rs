//! Prepare an authenticated turn before starting SSE. Only the final user
//! message comes from the web client. The stateless /v1 route supplies its
//! own validated text history and never loads or saves a Bore conversation.
mod files;
mod messages;
#[cfg(test)]
mod tests;

use super::Context;
use crate::{Error, history::new_id};
use serde_json::{Value, json};
use uuid::{Uuid, Variant};

pub(super) use files::file_event;
pub(super) use messages::{assistant, history, identity, text};

fn trimmed(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|v| !v.is_empty())
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn device_access(device: Option<&Value>) -> Result<Value, Error> {
    fn valid_id(raw: &Value) -> bool {
        let Some(s) = raw.as_str().filter(|s| s.len() == 36) else {
            return false;
        };
        Uuid::parse_str(s).is_ok_and(|id| {
            id.is_nil()
                || id.is_max()
                || (id.get_variant() == Variant::RFC4122 && (1..=8).contains(&id.get_version_num()))
        })
    }
    let Some(device) = device else {
        return Ok(Value::Null);
    };
    let len = device.as_object().map_or(0, |v| v.len());
    match device["kind"].as_str() {
        Some("remote-vm") if len == 1 => Ok(device.clone()),
        Some("connector")
            if len == 3 && valid_id(&device["deviceId"]) && valid_id(&device["grantId"]) =>
        {
            Ok(device.clone())
        }
        _ => Err(Error::bad("设备访问配置无效")),
    }
}

fn selected_skills(body: &Value) -> Vec<&str> {
    if let Some(list) = body["selectedSkills"].as_array() {
        list.iter().filter_map(trimmed).collect()
    } else {
        trimmed(&body["selectedSkill"]).into_iter().collect()
    }
}

fn reasoning_effort(body: &Value) -> Option<String> {
    body["reasoningEffort"]
        .as_str()
        .or_else(|| body["reasoning_effort"].as_str())
        .map(|raw| raw.trim().to_ascii_lowercase())
        .filter(|effort| matches!(effort.as_str(), "low" | "medium" | "high" | "xhigh"))
}

pub(super) async fn prepare(ctx: &Context, body: &Value) -> Result<Value, Error> {
    let mut target = crate::projects::bridge(
        &ctx.s,
        &ctx.uid,
        json!({
            "action":"load", "token":ctx.token, "messages":body["messages"]
        }),
    )
    .await?;
    let project = target["kind"] == "project";
    let device = if project {
        device_access(body.get("deviceAccess"))?
    } else {
        Value::Null
    };
    let (user, mut messages) =
        messages::incoming(&body["messages"], target["imageBlocks"].take(), ctx.hermes)?;
    let mode = trimmed(&body["permissionMode"])
        .or_else(|| trimmed(&body["mode"]))
        .unwrap_or("default");
    if !matches!(mode, "default" | "plan" | "goal") {
        return Err(Error::bad("无效的会话模式"));
    }
    let conversation = body["conversation_id"]
        .as_str()
        .or_else(|| body["conversationId"].as_str())
        .filter(|s| !s.is_empty() && !ctx.hermes);
    let mut transcript = Value::Null;
    let mut goal = Value::Null;
    if conversation.is_some() {
        transcript = crate::history::bridge(
            &ctx.s,
            &ctx.uid,
            json!({"action":"read","token":ctx.token,"chatId":ctx.chat}),
        )
        .await?;
        messages = messages::payloads(&transcript["messages"]);
        if mode == "goal" {
            goal = crate::history::bridge(
                &ctx.s,
                &ctx.uid,
                json!({"action":"goal","token":ctx.token,"chatId":ctx.chat}),
            )
            .await?;
        }
    }
    let current = messages::payload(&user);
    let attachments = messages::attachments(&current["content"]);
    messages.push(current.clone());
    let mut base = target["files"].take();
    if !project {
        base = files::stored(base, &target["name"]);
    }
    if !base.is_object() {
        base = json!({});
    }
    // Never include uploaded inputs in the pre-turn rollback snapshot.
    let project_files = files::with_uploads(&base, target["attachments"].take());
    let workspace = &target["workspace"];
    let mut prepared = json!({
        "conversationId":conversation, "permissionMode":mode, "deviceAccess":device,
        "selectedSkills":selected_skills(body), "reasoningEffort":reasoning_effort(body),
        "sandboxKind":"remote-vm",
        "systemDirectives":messages::directives(&messages), "currentAttachments":attachments
    });
    if project && workspace["kind"] == "connector" {
        prepared["sandboxKind"] = json!("connector");
        prepared["connector"] = workspace.clone();
    }
    prepared["target"] = target;
    prepared["baseFiles"] = base;
    prepared["projectFiles"] = project_files;
    prepared["previousGoal"] = goal;
    prepared["lastUser"] = user;
    prepared["currentMessages"] = Value::Array(vec![current]);
    prepared["messages"] = Value::Array(messages);
    prepared["historyMessages"] = transcript
        .get_mut("messages")
        .filter(|v| v.is_array())
        .map(Value::take)
        .unwrap_or_else(|| json!([]));
    prepared["checkpoint"] = transcript
        .get_mut("checkpoint")
        .map(Value::take)
        .unwrap_or_default();
    Ok(prepared)
}

/// Persist files first so the assistant turn can refer to an immutable version.
/// Library imports are best effort and must not roll back a completed turn.
pub(super) async fn finish(ctx: &Context, prepared: &Value, result: &Value) -> Result<(), Error> {
    let assistant = &result["assistantMessage"];
    let id = trimmed(&assistant["uuid"])
        .map(str::to_owned)
        .unwrap_or_else(new_id);
    let (artifacts, deliverables) = files::commit(ctx, prepared, result, &id).await?;
    let selected = &prepared["selectedSkills"];
    if !rows(selected).is_empty() {
        ctx.emit(
            "status",
            json!({"phase":"skills_selected","selectedSkills":selected}),
        )
        .await?;
    }
    ctx.emit("message", json!({"message":assistant})).await?;
    if let Some(conversation) = prepared["conversationId"].as_str() {
        crate::history::bridge(
            &ctx.s,
            &ctx.uid,
            json!({
                "action":"turn","token":ctx.token,"chatId":ctx.chat,
                "user":prepared["lastUser"],"assistant":assistant,
                "checkpoint":result["checkpoint"],"artifacts":artifacts,
            }),
        )
        .await?;
        if let Some(files) = deliverables {
            let mut request = json!({
                "token":ctx.token,"chatId":conversation,"messageId":id,
                "reply":text(&assistant["message"]["content"]),
            });
            request["files"] = files;
            let warning = match crate::library::deliverables(&ctx.s, &ctx.uid, request).await {
                Ok(failed) if !rows(&failed).is_empty() => {
                    Some(json!({"phase":"library_save_failed","failed":failed}))
                }
                Err(_) => Some(json!({"phase":"library_save_failed"})),
                _ => None,
            };
            if let Some(data) = warning {
                ctx.emit("status", data).await?;
            }
        }
    }
    Ok(())
}
