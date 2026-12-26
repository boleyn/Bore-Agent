//! Side discussions receive a read-only excerpt from the main conversation.
//! They have no tools and persist only in their own thread.
use super::*;
use axum::response::{
    Sse,
    sse::{Event, KeepAlive},
};
use futures_util::stream;
use std::convert::Infallible;
use tokio::sync::mpsc;

#[cfg(test)]
mod tests;

fn field<'a>(v: &'a Value, name: &str) -> Option<&'a str> {
    v[name].as_str().map(str::trim).filter(|s| !s.is_empty())
}
fn key(v: &Value, name: &str) -> String {
    field(v, name)
        .map(str::to_owned)
        .unwrap_or_else(history::new_id)
}
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
fn system_prompt(main: &[Value], quote: &str) -> String {
    let mut prompt = String::from(
        "你正在一个「侧边聊天（Side Chat）」窗口中协助用户。这是用户从主对话中选中某段内容后发起的独立子讨论，不会打断或污染主对话。\n\n你的任务是紧密围绕用户选中的引用片段，结合主对话背景，直接、清晰、有条理地回答用户在侧边聊天中的提问。优先使用与用户相同的语言回复。",
    );
    if !quote.is_empty() {
        prompt.push_str(&format!(
            "\n\n【用户选中的核心引用片段】\n\"\"\"\n{quote}\n\"\"\""
        ));
    }
    let mut lines = Vec::new();
    let mut remaining = 12_000;
    for row in main
        .iter()
        .rev()
        .filter(|m| matches!(m["role"].as_str(), Some("user" | "assistant")))
        .take(12)
    {
        let Some(text) = field(row, "content") else {
            continue;
        };
        let role = if row["role"] == "user" {
            "用户"
        } else {
            "助手"
        };
        let mut chars = text.chars();
        let mut line = format!(
            "[{role}]: {}",
            chars.by_ref().take(2400).collect::<String>()
        );
        if chars.next().is_some() {
            line.push_str("...");
        }
        let count = line.chars().count();
        if count > remaining {
            break;
        }
        remaining -= count;
        lines.push(line);
    }
    if !lines.is_empty() {
        lines.reverse();
        prompt.push_str("\n\n【主对话近期背景参考】\n");
        prompt.push_str(&lines.join("\n\n"));
    }
    prompt
}

struct Discussion {
    thread: Value,
    model_messages: Vec<Value>,
    message_id: String,
}

impl Discussion {
    fn new(body: &Value, thread_id: &str, main: &[Value], saved: &Value, prompt: &str) -> Self {
        let inherited = |name: &str| field(body, name).or_else(|| field(saved, name));
        let quote = inherited("quoteText").unwrap_or_default();
        let mut thread = json!({"id":thread_id, "quoteText":quote});
        if let Some(id) = inherited("sourceMessageId") {
            thread["sourceMessageId"] = json!(id);
        }
        let prior = saved["messages"]
            .as_array()
            .filter(|v| !v.is_empty())
            .or_else(|| body["messages"].as_array());
        let mut messages: Vec<_> = prior
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let role = row["role"].as_str()?;
                if !matches!(role, "user" | "assistant") {
                    return None;
                }
                let content = field(row, "content")?;
                Some(json!({"role":role,"content":content, "id":key(row,"id"),
                "createdAt":field(row,"createdAt").map(str::to_owned).unwrap_or_else(now)}))
            })
            .collect();
        messages.push(json!({"role":"user","id":key(body,"userMessageId"),"createdAt":now(),"content":prompt}));
        let mut model_messages = vec![json!({"role":"system","content":system_prompt(main,quote)})];
        model_messages.extend(
            messages
                .iter()
                .map(|m| json!({"role":m["role"],"content":m["content"]})),
        );
        thread["messages"] = Value::Array(messages);
        Self {
            thread,
            model_messages,
            message_id: history::new_id(),
        }
    }
    fn event(&self, name: &str, mut payload: Value) -> Event {
        payload["threadId"] = self.thread["id"].clone();
        payload["messageId"] = json!(self.message_id);
        Event::default().event(name).data(payload.to_string())
    }

    // Dropping ModelStream also cancels a silent upstream request. A browser
    // stop closes the response body; keep only the already delivered text.
    async fn receive(
        &self,
        mut upstream: bore_agent::ModelStream,
        tx: &mpsc::Sender<Event>,
    ) -> Result<String, &'static str> {
        let mut text = String::new();
        loop {
            let chunk = tokio::select! {
                biased;
                _=tx.closed()=>break,
                chunk=upstream.recv()=>chunk,
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|_| "模型连接中断")?;
            if !chunk["error"].is_null() {
                return Err("侧边聊天请求失败");
            }
            let choice = &chunk["choices"][0];
            let Some(piece) = choice["delta"]["content"]
                .as_str()
                .or_else(|| choice["message"]["content"].as_str())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if text.len() + piece.len() > 8 << 20 {
                return Err("模型回复过长");
            }
            if tx
                .send(self.event("delta", json!({"text":piece})))
                .await
                .is_err()
            {
                break;
            }
            text.push_str(piece);
        }
        Ok(text)
    }
}

/// The gateway authenticates the request and verifies token ownership first.
pub(crate) async fn handle(
    s: AppState,
    user: Document,
    token: &str,
    body: &Value,
) -> Result<Response, Error> {
    let prompt = field(body, "prompt").ok_or_else(|| Error::bad("缺少提问内容"))?;
    let chat = field(body, "conversationId")
        .or_else(|| field(body, "conversation_id"))
        .unwrap_or_default()
        .to_owned();
    let thread = key(body, "threadId");
    let (main, saved) = if chat.is_empty() {
        (Vec::new(), None)
    } else {
        history::side_context(&s, token, &chat, &thread).await?
    };
    let mut discussion = Discussion::new(body, &thread, &main, &saved.unwrap_or_default(), prompt);
    let channel = field(body, "channel").unwrap_or_default().to_owned();
    let model = match field(body, "model") {
        Some(name) => json!(name),
        None => {
            let available = models::catalog(&s, &user, "").await;
            field(&available, "toolCallModel")
                .map(Value::from)
                .unwrap_or_else(|| available["defaultModel"].clone())
        }
    };
    let mut request = json!({"model":model,"stream":true});
    request["messages"] = Value::Array(std::mem::take(&mut discussion.model_messages));
    let token = token.to_owned();
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(async move {
        let result = async {
            let response = tokio::select! {
                _=tx.closed()=>return Ok(()),
                response=models::relay(&s,&user,request,&channel)=>response.map_err(|e|e.1)?,
            };
            let text = discussion.receive(bore_agent::model_stream(response),&tx).await?;
            let mut saved = Value::Null;
            if !chat.is_empty() && !text.trim().is_empty() {
                discussion.thread["messages"].as_array_mut().ok_or("无效的侧边聊天记录")?.push(json!({
                    "id":discussion.message_id,"content":text,"role":"assistant","createdAt":now()
                }));
                saved = history::save_side(&s,&token,&chat,&discussion.thread).await.map_err(|_|"侧边聊天保存失败")?;
            }
            let _ = tx.send(discussion.event("done",json!({"thread":saved}))).await;
            Ok::<_,String>(())
        }.await;
        if let Err(message) = result {
            let _ = tx
                .send(
                    Event::default()
                        .event("error")
                        .data(json!({"message":message}).to_string()),
                )
                .await;
        }
    });
    let events = stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|event| (Ok::<_, Infallible>(event), rx))
    });
    let mut response = Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response();
    response
        .headers_mut()
        .insert("x-accel-buffering", "no".parse().unwrap());
    Ok(response)
}
