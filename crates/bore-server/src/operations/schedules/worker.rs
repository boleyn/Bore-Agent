use super::*;
use crate::history;
use mongodb::options::ReturnDocument;
use std::time::Duration;

fn excerpt(m: Value) -> Option<Value> {
    let content = &m["content"];
    let text = if let Some(s) = content.as_str() {
        s.to_owned()
    } else {
        content
            .as_array()?
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let start = text
        .char_indices()
        .rev()
        .nth(1999)
        .map(|(n, _)| n)
        .unwrap_or(0);
    (!text.is_empty()).then(|| json!({"role":m["role"],"content":&text[start..]}))
}

async fn run(s: &AppState, task: &Document, run_id: &str) -> Result<Document, Error> {
    let spec = validate(&json!(stored_spec(task)))?;
    if spec.repeat != "once"
        && let Some(end) = spec.end_date
        && Utc::now()
            .with_timezone(&spec.timezone.parse::<Tz>().map_err(|_| invalid())?)
            .date_naive()
            > end
    {
        return Ok(doc! {"state":"completed","lastResult":"已过结束日期，任务已结束"});
    }
    let uid = task.get_str("owner").map_err(|_| invalid())?;
    let token = task.get_str("token").map_err(|_| invalid())?;
    let chat = task.get_str("chatId").map_err(|_| invalid())?;
    let new_chat = spec.new_chat_each_run.unwrap_or(false);
    let user = auth::by_id(s, uid).await?;
    projects::code::load(s, uid, token, false).await?;
    let mut messages = vec![
        json!({"role":"system","content":"Complete the scheduled instruction using the supplied conversation. You have no external tools. Never claim to have taken external actions."}),
    ];
    if !new_chat {
        scope(s, uid, token, chat).await?;
        messages.extend(
            history::recent(s, token, chat, 16)
                .await?
                .into_iter()
                .filter_map(excerpt),
        );
    }
    messages.push(json!({"role":"user","content":spec.prompt}));
    // Unattended runs can only use the system catalogue.
    let catalog = models::catalog(s, &Document::new(), "").await;
    let model = spec
        .model
        .as_deref()
        .or_else(|| catalog["defaultModel"].as_str())
        .ok_or_else(invalid)?;
    let option = catalog["models"]
        .as_array()
        .and_then(|ms| ms.iter().find(|m| m["id"] == model))
        .ok_or_else(invalid)?;
    let mut body = json!({"model":model,"messages":messages,"max_tokens":2000});
    if let Some(effort) = &spec.reasoning_effort
        && option["reasoning"] == true
    {
        body["reasoning_effort"] = json!(effort);
    }
    let reply = tokio::time::timeout(
        Duration::from_secs(90),
        models::complete(s, &user, body, "system"),
    )
    .await
    .map_err(|_| Error::bad("模型请求超时"))??;
    let text = reply["choices"][0]["message"]["content"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(invalid)?;
    projects::code::load(s, uid, token, false).await?;
    let mut output = vec![];
    if new_chat {
        output.push(json!({"role":"user","id":Uuid::new_v4().to_string(),"content":spec.prompt}));
    }
    output.push(json!({"role":"assistant","id":run_id,"content":format!("定时任务 · {}\n\n{text}",spec.title)}));
    history::scheduled(
        s,
        &user,
        token,
        if new_chat { run_id } else { chat },
        &output,
        new_chat.then_some(spec.title.as_str()),
    )
    .await?;
    let mut result = doc! {"state":"completed","lastResult":"结果已发送至会话"};
    if let Some(next) = spec.next(Utc::now().timestamp_millis()) {
        result.insert("state", "active");
        result.insert("nextAt", next);
    }
    Ok(result)
}

pub(crate) async fn tick(s: &AppState) -> Result<(), Error> {
    let table = tasks(s);
    let now = Utc::now().timestamp_millis();
    table
        .update_many(
            doc! {"state":"running","claimedAt":{"$lt":now-600_000}},
            doc! {"$set":{"state":"paused","lastResult":"执行中断，请检查会话后恢复"}},
        )
        .await?;
    let run_id = Uuid::new_v4().to_string();
    let Some(task) = table
        .find_one_and_update(
            doc! {"state":"active","nextAt":{"$lte":now}},
            doc! {"$set":{"state":"running","claimedAt":now,"runId":&run_id}},
        )
        .sort(doc! {"nextAt":1})
        .return_document(ReturnDocument::After)
        .await?
    else {
        return Ok(());
    };
    let result = run(s, &task, &run_id).await.unwrap_or_else(
        |_| doc! {"state":"paused","lastResult":"运行失败，请检查会话和模型配置后恢复"},
    );
    table
        .update_one(
            doc! {"_id":task.get("_id"),"state":"running","runId":run_id},
            doc! {"$set":result},
        )
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scheduled_context_excludes_non_text_and_trims_unicode() {
        let m = json!({"role":"user","content":[{"type":"thinking","text":"secret"},{"type":"text","text":"x"},{"type":"text","text":"你".repeat(2000)}]});
        assert_eq!(excerpt(m).unwrap()["content"], "你".repeat(2000));
        assert!(excerpt(json!({"content":[{"type":"image"}]})).is_none());
    }
}
