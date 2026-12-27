//! Durable tasks outlive the originating SSE connection. The lease is renewed
//! while the task runs. Losing it drops the child future and its host lease.
use super::*;
use tokio::time::{sleep, timeout};

async fn call(ctx: &Context, mut body: Value) -> Result<Value, Error> {
    body["token"] = json!(ctx.token);
    body["chatId"] = json!(ctx.chat);
    crate::tasks::bridge(&ctx.s, &ctx.uid, body).await
}

pub(super) async fn lookup(ctx: &Context, action: &str, id: &str) -> Result<Value, Error> {
    if !matches!(action, "get" | "wait" | "list" | "cancel") {
        return Err(Error::bad("invalid_task_action"));
    }
    let wait = action == "wait";
    let action = if wait { "get" } else { action };
    loop {
        let task = call(ctx, json!({"action":action,"id":id})).await?;
        if !wait || task["status"] != "running" {
            return Ok(task);
        }
        sleep(Duration::from_millis(300)).await;
    }
}

pub(super) async fn updates(
    ctx: &Context,
    checkpoint: &Value,
) -> Result<(Vec<String>, Vec<Value>), Error> {
    let tasks = lookup(ctx, "list", "").await?;
    let mut receipts = vec![];
    let mut unseen = vec![];
    for task in tasks.as_array().into_iter().flatten() {
        let receipt = format!(
            "{}:{}:{}",
            param(task, "id")?,
            param(task, "status")?,
            task["updatedAt"]
        );
        if !checkpoint["taskReceipts"]
            .as_array()
            .is_some_and(|old| old.iter().any(|r| r == &receipt))
        {
            let mut update = task.clone();
            if let Some(obj) = update.as_object_mut() {
                obj.remove("prompt");
            }
            unseen.push(update);
        }
        receipts.push(receipt);
    }
    Ok((receipts, unseen))
}

pub(super) async fn launch(ctx: &Context, p: Value, prompt: &str) -> Result<Value, Error> {
    let ticket = call(ctx, json!({"action":"start","prompt":prompt})).await?;
    let id = param(&ticket["task"], "id")?.to_string();
    let lease = param(&ticket, "lease")?.to_owned();
    let mut detached = ctx.detached();
    detached.task_usage = Some(Arc::default());
    tokio::spawn(async move {
        if let Err(error) = worker(&detached, &p, &id, &lease).await {
            eprintln!("background task persistence failed ({})", error.0);
        }
    });
    Ok(ticket["task"].clone())
}

async fn worker(ctx: &Context, p: &Value, id: &str, lease: &str) -> Result<(), Error> {
    let heartbeat = async {
        loop {
            sleep(Duration::from_secs(1)).await;
            let check = call(ctx, json!({"action":"heartbeat","lease":lease,"id":id}));
            if !matches!(timeout(Duration::from_secs(5),check).await,Ok(Ok(reply)) if reply["stop"]==false)
            {
                break;
            }
        }
    };
    let mut finish = json!({"action":"finish","lease":lease,"id":id});
    let (status, result) = tokio::select! {
        _=heartbeat=>("cancelled",json!("Task cancelled")),
        _=sleep(Duration::from_secs(600))=>("failed",json!("Task timed out")),
        done=session::child(ctx,p,None)=>match done{
            Ok(value)=>{
                finish["usage"]=value["runUsage"].clone();
                ("completed",value["content"].clone())
            }
            Err(error)=>("failed",json!(error.1))
        }
    };
    finish["status"] = json!(status);
    finish["result"] = result;
    if !finish["usage"].is_object()
        && let Some(usage) = ctx.task_usage.as_ref().and_then(|meter| meter.snapshot())
    {
        finish["usage"] = usage;
    }
    let usage = finish["usage"].clone();
    // Losing the lease or failing to save the task must not skip accounting.
    let saved = call(ctx, finish).await;
    if usage.is_object() {
        crate::history::bridge(
            &ctx.s,
            &ctx.uid,
            json!({"token":ctx.token,"chatId":ctx.chat,"action":"usage","id":id,
            "modelId":ctx.profile["id"],"calls":usage["calls"],"totalTokens":usage["totalTokens"]}),
        )
        .await?;
    }
    saved.map(|_| ())
}
