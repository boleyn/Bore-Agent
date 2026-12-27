//! Only the server selects the provider and reconstructs inference parameters.
//! A connected host supplies messages, never a URL, credentials or model policy.
use super::{Context, Error, Value, auth, json, models};
use bore_agent::ModelStream;
use std::sync::Mutex;
use tokio::time::{Duration, Instant, timeout_at};

pub(super) fn context_size(profile: &Value) -> Result<u64, Error> {
    if !profile["maxContext"].is_null() {
        return profile["maxContext"]
            .as_u64()
            .filter(|v| *v >= 1024)
            .ok_or_else(|| Error::bad("无效的模型上下文上限"));
    }
    let id = profile["id"].as_str().unwrap_or_default().to_lowercase();
    Ok(if id.contains("[1m]") {
        1_000_000
    } else if id.contains("gpt-6") {
        1_050_000
    } else if id.contains("gemini") {
        1_000_000
    } else {
        200_000
    })
}

// A background worker can drop the child future on timeout or cancellation.
// Keep provider counters on the worker, independent of the host's final reply.
#[derive(Default)]
pub(super) struct TaskUsage(Mutex<Counts>);

#[derive(Default)]
struct Counts {
    calls: u64,
    tokens: u64,
    current: Option<u64>,
}

impl TaskUsage {
    fn start_stream(&self) {
        self.0.lock().unwrap().current = None;
    }

    fn observe(&self, usage: &Value) {
        let parts = usage["prompt_tokens"]
            .as_u64()
            .unwrap_or(0)
            .saturating_add(usage["completion_tokens"].as_u64().unwrap_or(0));
        let total = parts.max(usage["total_tokens"].as_u64().unwrap_or(0));
        let mut counts = self.0.lock().unwrap();
        // Some providers repeat cumulative totals across multiple SSE chunks.
        let previous = counts.current.unwrap_or(0);
        if counts.current.is_none() {
            counts.calls += 1;
        }
        counts.current = Some(previous.max(total));
        counts.tokens = counts.tokens.saturating_add(total.saturating_sub(previous));
    }

    pub fn snapshot(&self) -> Option<Value> {
        let counts = self.0.lock().unwrap();
        (counts.calls != 0).then(|| {
            json!({
                "calls":counts.calls,
                "totalTokens":counts.tokens.min(i64::MAX as u64)
            })
        })
    }
}

#[derive(Default)]
pub(super) struct Inference {
    stream: Option<ModelStream>,
    calls: u64,
    summaries: u64,
    compacting: bool,
}

fn request(
    start: &Value,
    body: &Value,
    mut tools: Value,
    mode: &str,
    summary: bool,
) -> Result<Value, Error> {
    let messages = body["messages"]
        .as_array()
        .ok_or_else(|| Error::bad("模型消息格式无效"))?;
    let limit = start["maxContext"]
        .as_u64()
        .unwrap_or(200_000)
        .saturating_mul(15)
        / 100;
    let mut out = json!({"model":start["model"],"messages":messages,"stream":true,"stream_options":{"include_usage":true},
        "temperature":start["temperature"],"max_tokens":limit.min(8192)});
    if summary {
        out["temperature"] = json!(0);
        out["max_tokens"] = json!(limit.min(1200));
        return Ok(out);
    }
    if let Some(effort) = start["reasoningEffort"].as_str() {
        out["reasoning_effort"] = json!(effort);
    }
    let list = tools
        .as_array_mut()
        .ok_or_else(|| Error::bad("工具目录无效"))?;
    // The official cloud SDK owns these three functions. Expose each once,
    // only for an authorized mode. All other schemas come from our catalog.
    let mut allowed = vec![];
    if start["skillsEnabled"] == true {
        allowed.extend(["skills_list", "skill_view"]);
    }
    if start["memoryEnabled"] == true
        && start["isSubagent"] != true
        && matches!(mode, "default" | "goal")
    {
        allowed.push("memory");
    }
    for item in body["tools"].as_array().into_iter().flatten() {
        let Some(index) = allowed.iter().position(|n| item["function"]["name"] == *n) else {
            continue;
        };
        if item["type"] == "function"
            && item["function"]["parameters"].is_object()
            && item.to_string().len() <= 32768
        {
            list.push(item.clone());
            allowed.swap_remove(index);
        }
    }
    if !list.is_empty() {
        out["tools"] = tools;
        out["tool_choice"] = json!("auto");
    }
    Ok(out)
}

impl Inference {
    pub async fn next(
        &mut self,
        ctx: &Context,
        start: &Value,
        frame: &Value,
        tools: &Value,
        mode: &str,
    ) -> Result<Value, Error> {
        if frame["type"] == "model" {
            if self.stream.is_some() {
                return Err(Error::bad("模型流尚未结束"));
            }
            let body = &frame["body"];
            self.compacting = body["bore_compaction"] == true;
            let used = if self.compacting {
                &mut self.summaries
            } else {
                &mut self.calls
            };
            *used += 1;
            if *used > start["maxIterations"].as_u64().unwrap_or(0) {
                return Err(Error::bad("已达到模型调用上限"));
            }
            let payload = request(start, body, tools.clone(), mode, self.compacting)?;
            let owner = auth::by_id(&ctx.s, &ctx.uid).await?;
            let channel = ctx.profile["channel"]
                .as_str()
                .ok_or_else(Error::unauthorized)?;
            match models::relay(&ctx.s, &owner, payload, channel).await {
                Ok(upstream) => {
                    if let Some(usage) = &ctx.task_usage {
                        usage.start_stream();
                    }
                    self.stream = Some(bore_agent::model_stream(upstream));
                }
                Err(_) if self.compacting => {
                    return Ok(json!({"error":"context_summary_unavailable"}));
                }
                Err(e) => return Err(e),
            }
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| Error::bad("没有可继续读取的模型流"))?;
        match burst(stream, ctx.task_usage.as_deref()).await {
            Ok(batch) => {
                if batch["done"] == true {
                    self.stream = None;
                }
                Ok(batch)
            }
            Err(_) if self.compacting => {
                self.stream = None;
                Ok(json!({"error":"context_summary_unavailable"}))
            }
            Err(e) => Err(e),
        }
    }
}

// Wait for the first delta, then coalesce a bounded burst. Receiver::recv is
// cancel-safe: a timeout cannot discard a pending token or split a tool call.
async fn burst(stream: &mut ModelStream, usage: Option<&TaskUsage>) -> Result<Value, Error> {
    let mut chunks = Vec::new();
    let mut size = 0;
    let mut next = stream.recv().await;
    let until = Instant::now() + Duration::from_millis(24);
    loop {
        let Some(chunk) = next else {
            return Ok(json!({"chunks":chunks,"done":true}));
        };
        let mut chunk = chunk.map_err(|_| Error::bad("模型连接中断"))?;
        if let Some(meter) = usage.filter(|_| chunk["usage"].is_object()) {
            meter.observe(&chunk["usage"]);
        }
        if !chunk["error"].is_null() {
            return Err(Error::bad("模型请求失败"));
        }
        if chunk["choices"][0]["message"].is_object() && chunk["choices"][0]["delta"].is_null() {
            let msg = chunk["choices"][0]["message"].take();
            chunk["choices"][0]["delta"] = msg;
        }
        size += chunk.to_string().len();
        chunks.push(chunk);
        if chunks.len() >= 64 || size >= 512 * 1024 {
            break;
        }
        let Ok(item) = timeout_at(until, stream.recv()).await else {
            break;
        };
        next = item;
    }
    Ok(json!({"chunks":chunks,"done":false}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_limits_cannot_expand_to_model_defaults() {
        let mut profile = json!({"id":"gpt-6"});
        assert_eq!(context_size(&profile).unwrap(), 1_050_000);
        profile["maxContext"] = json!(1024);
        assert_eq!(context_size(&profile).unwrap(), 1024);
        profile["maxContext"] = json!(1023);
        assert!(context_size(&profile).is_err());
    }

    #[tokio::test]
    async fn task_usage_survives_stream_failure_and_cancellation() {
        use futures_util::FutureExt;
        let meter = TaskUsage::default();
        assert_eq!(meter.snapshot(), None);
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        meter.start_stream();
        for total in [10, 21, 21] {
            tx.send(Ok(json!({"usage":{"total_tokens":total}})))
                .await
                .unwrap();
        }
        tx.send(Err("connection lost".into())).await.unwrap();
        assert!(burst(&mut rx, Some(&meter)).await.is_err());
        assert_eq!(meter.snapshot(), Some(json!({"calls":1,"totalTokens":21})));

        // Cancel before the burst timer flushes an observed usage chunk.
        meter.start_stream();
        tx.send(Ok(
            json!({"usage":{"prompt_tokens":8,"completion_tokens":2}}),
        ))
        .await
        .unwrap();
        assert!(burst(&mut rx, Some(&meter)).now_or_never().is_none());
        assert_eq!(meter.snapshot(), Some(json!({"calls":2,"totalTokens":31})));
    }

    #[test]
    fn rebuilds_model_body_and_never_grants_tools_from_host() {
        let start = json!({"model":"authorized","temperature":0.4,"maxContext":10000,"skillsEnabled":true,"memoryEnabled":true});
        let schema =
            |name: &str| json!({"type":"function","function":{"name":name,"parameters":{}}});
        let body = json!({"messages":[],"model":"foreign","base_url":"invalid","max_tokens":9999999,
            "tools":[schema("memory"),schema("Bash"),schema("skill_view"),schema("skill_view")]});
        let plan = request(&start, &body, json!([]), "plan", false).unwrap();
        assert_eq!(plan["model"], "authorized");
        assert!(plan.get("base_url").is_none());
        assert_eq!(plan["max_tokens"], 1500);
        assert_eq!(plan["tools"], json!([schema("skill_view")]));
        let short = request(&start, &body, json!([schema("Read")]), "default", true).unwrap();
        assert!(short.get("tools").is_none());
        assert_eq!(short["max_tokens"], 1200);
    }
    #[tokio::test]
    async fn preserves_order_and_rejects_interrupted_tool_calls() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(72);
        for i in 0..66 {
            tx.send(Ok(json!({"id":i}))).await.unwrap();
        }
        drop(tx);
        let a = burst(&mut rx, None).await.unwrap();
        assert_eq!(a["chunks"][63]["id"], 63);
        assert_eq!(a["done"], false);
        let b = burst(&mut rx, None).await.unwrap();
        assert_eq!(b["chunks"][0]["id"], 64);
        assert_eq!(b["done"], true);
        let (tx, mut rx) = tokio::sync::mpsc::channel(2);
        tx.send(Err("interrupted".into())).await.unwrap();
        assert!(burst(&mut rx, None).await.is_err());
    }
}
