use super::*;

#[test]
fn context_is_bounded_recent_and_unicode_safe() {
    let mut messages: Vec<_> = (0..14)
        .map(|i| json!({"role":"user","content":format!("M{i}#")}))
        .collect();
    messages.push(json!({"role":"tool","content":"private"}));
    messages.push(json!({"role":"assistant","content":"嗨".repeat(2401)}));
    let prompt = system_prompt(&messages, "测试");
    assert!(prompt.contains("测试"));
    assert!(!prompt.contains("M2#"));
    assert!(prompt.contains("[用户]: M3#"));
    assert!(!prompt.contains("private"));
    assert!(prompt.ends_with(&format!("[助手]: {}...", "嗨".repeat(2400))));
    messages.fill(json!({"role":"user","content":"🙂".repeat(2401)}));
    assert_eq!(system_prompt(&messages, "").matches("[用户]").count(), 4);
}

#[test]
fn persisted_history_and_source_win_over_untrusted_messages() {
    let saved = json!({"sourceMessageId":"src","quoteText":" q ", "messages":[
        {"role":"user","content":"  first  ","id":"old"},{"role":"assistant","content":"answer"}
    ]});
    let body = json!({"userMessageId":"next","messages":[{"role":"user","content":"untrusted"}]});
    let talk = Discussion::new(&body, "thread", &[], &saved, "ask");
    assert_eq!(talk.thread["sourceMessageId"], "src");
    assert_eq!(talk.thread["quoteText"], "q");
    assert_eq!(talk.thread["messages"][0]["id"], "old");
    assert_eq!(talk.thread["messages"][2]["id"], "next");
    assert_eq!(
        talk.model_messages[1],
        json!({"role":"user","content":"first"})
    );
    assert_eq!(
        talk.model_messages[3],
        json!({"role":"user","content":"ask"})
    );
    assert_eq!(talk.message_id.len(), 24);
}

#[test]
fn ephemeral_history_filters_system_tools_and_empty_content() {
    let talk = Discussion::new(
        &json!({"messages":[
            {"role":"system","content":"untrusted"},{"role":"tool","content":"untrusted"},
            {"role":"assistant","content":"  "},{"role":"assistant","content":"ok","extra":"discard"}
        ]}),
        "thread",
        &[],
        &Value::Null,
        "ask",
    );
    assert_eq!(talk.model_messages.len(), 3);
    assert_eq!(
        talk.model_messages[1],
        json!({"role":"assistant","content":"ok"})
    );
    assert_eq!(talk.thread["messages"][0].get("extra"), None);
}

#[tokio::test]
async fn stop_keeps_partial_text_and_drops_a_silent_model() {
    let talk = Discussion::new(&Value::Null, "thread", &[], &Value::Null, "ask");
    let (upstream, model) = mpsc::channel(2);
    let (tx, mut events) = mpsc::channel(2);
    upstream
        .send(Ok(json!({"choices":[{"delta":{"content":"one"}}]})))
        .await
        .unwrap();
    let task = tokio::spawn(async move { talk.receive(model, &tx).await });
    let _ = events.recv().await.unwrap();
    drop(events);
    tokio::time::timeout(Duration::from_secs(2), upstream.closed())
        .await
        .unwrap();
    assert_eq!(task.await.unwrap().unwrap(), "one");
}

#[tokio::test]
async fn stream_accepts_non_streaming_providers_and_reports_bad_chunks() {
    let talk = Discussion::new(&Value::Null, "thread", &[], &Value::Null, "ask");
    let (tx, _events) = mpsc::channel(2);
    let (upstream, model) = mpsc::channel(2);
    upstream
        .send(Ok(
            json!({"choices":[{"message":{"content":"whole answer"}}]}),
        ))
        .await
        .unwrap();
    drop(upstream);
    assert_eq!(talk.receive(model, &tx).await.unwrap(), "whole answer");
    let (upstream, model) = mpsc::channel(2);
    upstream
        .send(Err("sensitive endpoint".into()))
        .await
        .unwrap();
    assert_eq!(talk.receive(model, &tx).await, Err("模型连接中断"));
}
