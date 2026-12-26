use super::*;
use chrono::{SecondsFormat, Utc};
use std::{collections::HashSet, sync::LazyLock};

pub(super) const FIELDS: &[&str] = &[
    "role",
    "type",
    "subtype",
    "uuid",
    "parent_uuid",
    "is_sidechain",
    "session_id",
    "timestamp",
    "message",
    "meta",
    "content",
    "name",
    "tool_call_id",
    "tool_calls",
    "additional_kwargs",
    "status",
    "artifact",
];

fn iso(doc: &Document, field: &str, fallback: Option<&str>) -> String {
    if let Ok(date) = doc.get_datetime(field)
        && let Some(utc) = chrono::DateTime::<Utc>::from_timestamp_millis(date.timestamp_millis())
    {
        return utc.to_rfc3339_opts(SecondsFormat::Millis, true);
    }
    if let Ok(s) = doc.get_str(field)
        && let Ok(date) = chrono::DateTime::parse_from_rfc3339(s)
    {
        return date
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Millis, true);
    }
    fallback
        .map(str::to_owned)
        .unwrap_or_else(|| Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn text(d: &Document, key: &str) -> Option<String> {
    d.get_str(key).ok().and_then(nonempty).map(str::to_owned)
}

pub(super) fn summary(doc: &Document) -> Value {
    let title = text(doc, "customTitle")
        .or_else(|| text(doc, "title"))
        .unwrap_or_else(|| DEFAULT_TITLE.to_owned());
    let created = iso(doc, "createTime", None);
    json!({
        "id":doc.get_str("chatId").unwrap_or_default(),
        "title":title,
        "createdAt":created,
        "updatedAt":iso(doc,"updateTime",Some(&created))
    })
}

pub(crate) fn extract_text(content: &Value) -> String {
    fn block(v: &Value) -> String {
        if let Some(s) = v.as_str().or_else(|| {
            ["text", "thinking", "content"]
                .iter()
                .find_map(|k| v[*k].as_str())
        }) {
            return s.to_owned();
        }
        if v["type"] == "tool_use" {
            return format!("[tool_use:{}]", v["name"].as_str().unwrap_or("tool"));
        }
        String::new()
    }
    match content.as_array() {
        Some(parts) => parts.iter().map(block).collect(),
        None => block(content),
    }
}
fn title_from(content: &Value) -> Option<String> {
    static MARKERS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\[[^\]\n]+\]\((?:SKILLTAG|FILETAG):[^)\n]+\)").unwrap()
    });
    let raw = extract_text(content);
    let clean = MARKERS.replace_all(&raw, "");
    let mut chars = nonempty(&clean)?.chars();
    let mut title: String = chars.by_ref().take(40).collect();
    if chars.next().is_some() {
        title.push_str("...");
    }
    Some(title)
}

/// Callers must check project or skill ownership before passing the token.
pub async fn list(s: &AppState, token: &str) -> Result<Vec<Value>, Error> {
    let meta = s.db.collection::<Document>(META);
    let items = s.db.collection::<Document>(ITEMS);
    let docs = meta
        .find(active(token))
        .sort(doc! {"top":-1,"updateTime":-1})
        .limit(200)
        .await?
        .try_collect::<Vec<_>>()
        .await?;
    if docs.is_empty() {
        return Ok(vec![]);
    }
    let keys: Vec<&str> = docs
        .iter()
        .filter_map(|d| d.get_str("chatId").ok())
        .collect();
    let populated: HashSet<String> = items
        .distinct("chatId", doc! {"token":token,"chatId":{"$in":keys}})
        .await?
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let mut rows = Vec::with_capacity(docs.len());
    for d in docs {
        let Some(key) = d.get_str("chatId").ok().filter(|v| populated.contains(*v)) else {
            continue;
        };
        let mut value = summary(&d);
        if value["title"] == DEFAULT_TITLE {
            // Backfill legacy placeholder titles without overwriting a concurrent rename.
            if let Some(latest) = items
                .find_one(doc! {"token":token,"chatId":key,"role":"user"})
                .projection(doc! {"content":1})
                .sort(doc! {"time":-1,"_id":-1})
                .await?
                && let Some(title) = title_from(&json!(latest.get("content")))
            {
                value["title"] = json!(title);
                let mut filter = doc! {"token":token,"chatId":key,"deleteTime":null};
                for k in ["title", "customTitle"] {
                    filter.insert(k, d.get(k).cloned().unwrap_or(Bson::Null));
                }
                meta.update_one(
                    filter,
                    doc! {"$set":{"title":title,"updateTime":DateTime::now()}},
                )
                .await?;
            }
        }
        rows.push(value);
    }
    Ok(rows)
}

fn message(d: &Document) -> Value {
    let mut value = json!({"id":d.get_str("dataId").unwrap_or_default(),"time":iso(d,"time",None)});
    for key in FIELDS {
        if let Some(v) = d.get(*key) {
            value[*key] = json!(v);
        }
    }
    value
}

fn page(rows: &[Document], body: &Value) -> (std::ops::Range<usize>, bool, bool) {
    let total = rows.len();
    if total == 0 {
        return (0..0, false, false);
    }
    let size = body["pageSize"]
        .as_f64()
        .or_else(|| body["pageSize"].as_str()?.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(50.)
        .clamp(1., 2000.) as usize;
    let find = |id: &str| rows.iter().position(|v| v.get_str("dataId") == Ok(id));
    let cursor = |key: &str| body[key].as_str().and_then(nonempty);
    let range = if let Some(id) = cursor("prevId") {
        let Some(index) = find(id) else {
            return (0..0, false, true);
        };
        index.saturating_sub(size)..index
    } else if let Some(id) = cursor("nextId") {
        let Some(index) = find(id) else {
            return (0..0, true, false);
        };
        index + 1..(index + 1 + size).min(total)
    } else if let Some(id) = cursor("initialId") {
        let Some(index) = find(id) else {
            return (0..0, false, false);
        };
        let start = index.saturating_sub(size / 2);
        start..(start + size).min(total)
    } else {
        total.saturating_sub(size)..total
    };
    let (prev, next) = (range.start > 0, range.end < total);
    (range, prev, next)
}

fn stored(rows: &[Document]) -> Option<Value> {
    rows.iter().rev().find_map(|row| {
        let kwargs = row.get_document("additional_kwargs").ok()?;
        let window = json!(kwargs.get_document("contextWindow").ok()?);
        let keys = ["usedTokens", "maxContext", "remainingTokens", "usedPercent"];
        if !window["model"].is_string() || keys.iter().any(|k| !window[*k].is_number()) {
            return None;
        }
        let mut result = json!({"model":window["model"]});
        for k in keys {
            result[k] = window[k].clone();
        }
        Some(result)
    })
}

fn usage(rows: &[Document], model: &str) -> Option<(String, u64)> {
    rows.iter()
        .rev()
        .filter(|d| d.get_str("role") == Ok("assistant"))
        .find_map(|d| {
            let msg = json!(d.get("message"));
            let extra = json!(d.get("additional_kwargs"));
            let sdk = &extra["sdkMessage"]["message"];
            let usage = if msg["usage"].is_object() {
                &msg["usage"]
            } else {
                &sdk["usage"]
            };
            usage["input_tokens"].as_f64()?;
            let model = [&msg, sdk]
                .iter()
                .find_map(|v| v["model"].as_str().and_then(nonempty))
                .or_else(|| nonempty(model))
                .unwrap_or("agent");
            let count = [
                "input_tokens",
                "cache_creation_input_tokens",
                "cache_read_input_tokens",
                "output_tokens",
            ]
            .into_iter()
            .filter_map(|k| usage[k].as_f64())
            .sum::<f64>();
            Some((model.to_owned(), count as u64))
        })
}

pub(super) fn default_window(model: &str) -> u64 {
    let lower = model.to_ascii_lowercase();
    if lower.contains("[1m]") {
        1_000_000
    } else if lower.contains("gpt-6") {
        1_050_000
    } else if lower.contains("gemini") {
        1_000_000
    } else {
        200_000
    }
}
fn context(model: &str, used: u64, catalog: &Value) -> Value {
    let max = catalog["models"]
        .as_array()
        .and_then(|list| list.iter().find(|v| v["id"] == model))
        .and_then(|item| item["maxContext"].as_u64())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| default_window(model));
    json!({"model":model,"maxContext":max,"usedTokens":used,"remainingTokens":max.saturating_sub(used),
          "usedPercent":((used as f64/max as f64)*100.).round().min(100.) as u64})
}

impl Chat<'_> {
    pub(super) async fn messages(&self, ids: Option<Vec<Bson>>) -> Result<Vec<Value>, Error> {
        let mut filter = self.filter();
        if let Some(ids) = ids {
            if ids.is_empty() {
                return Ok(vec![]);
            }
            filter.insert("_id", doc! {"$in":ids});
        }
        let mut docs = self
            .items()
            .find(filter)
            .sort(doc! {"time":1,"_id":1})
            .await?;
        let mut rows = Vec::new();
        while let Some(d) = docs.try_next().await? {
            rows.push(message(&d));
        }
        Ok(rows)
    }

    pub(super) async fn records(&self, body: &Value) -> Result<Value, Error> {
        let empty = json!({"list":[],"total":0,"hasMorePrev":false,"hasMoreNext":false});
        if self.lookup(body["includeDeleted"] == true).await?.is_none() {
            return Ok(empty);
        }
        // Keep attachment and tool payloads off the cursor until the page is known.
        let rows = self
            .items()
            .find(self.filter())
            .sort(doc! {"time":1,"_id":1})
            .projection(
                doc! {"dataId":1,"role":1,"message.model":1,"message.usage":1,
                "additional_kwargs.contextWindow":1,"additional_kwargs.sdkMessage.message.model":1,
                "additional_kwargs.sdkMessage.message.usage":1},
            )
            .await?
            .try_collect::<Vec<_>>()
            .await?;
        let (range, prev, next) = page(&rows, body);
        if range.is_empty() {
            return Ok(json!({"list":[],"total":rows.len(),"hasMorePrev":prev,"hasMoreNext":next}));
        }
        let ids = rows[range]
            .iter()
            .filter_map(|r| r.get("_id").cloned())
            .collect();
        let list = self.messages(Some(ids)).await?;
        let mut data =
            json!({"list":list,"total":rows.len(),"hasMorePrev":prev,"hasMoreNext":next});
        if let Some(value) = stored(&rows) {
            data["contextWindow"] = value;
        } else if let Some((model, used)) = usage(&rows, body["model"].as_str().unwrap_or_default())
        {
            let catalog = crate::models::catalog(self.state, self.user, "").await;
            data["contextWindow"] = context(&model, used, &catalog);
        }
        Ok(data)
    }

    pub(super) async fn threads(&self, body: &Value, delete: bool) -> Result<Value, Error> {
        let col = self.state.db.collection::<Document>(SIDE);
        if delete {
            let mut filter = self.filter();
            filter.insert("threadId", param(body, "threadId")?.trim());
            return Ok(json!({"deleted":col.delete_one(filter).await?.deleted_count>0}));
        }
        let mut cursor = col
            .find(self.filter())
            .sort(doc! {"updateTime":-1})
            .limit(50)
            .await?;
        let mut threads = vec![];
        while let Some(d) = cursor.try_next().await? {
            threads.push(thread(d));
        }
        Ok(json!({"threads":threads}))
    }
}

pub(super) fn thread(d: Document) -> Value {
    let quote = d.get_str("quoteText").unwrap_or_default();
    let title = text(&d, "title")
        .or_else(|| nonempty(quote).map(|s| s.chars().take(32).collect()))
        .unwrap_or_else(|| "侧边聊天".into());
    let mut thread = json!({"id":d.get_str("threadId").unwrap_or_default(),"token":d.get_str("token").unwrap_or_default(),
                "chatId":d.get_str("chatId").unwrap_or_default(),"quoteText":quote,"title":title,
                "messages":d.get_array("messages").map(Vec::as_slice).unwrap_or(&[]),
                "createdAt":iso(&d,"createTime",None),"updatedAt":iso(&d,"updateTime",None)});
    if let Some(source) = text(&d, "sourceMessageId") {
        thread["sourceMessageId"] = json!(source);
    }
    thread
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_pages_exclude_anchors_and_report_edges() {
        let rows = ["a", "b", "c", "d", "e"].map(|id| doc! {"dataId":id});
        assert_eq!(page(&rows, &json!({"pageSize":"2"})), (3..5, true, false));
        assert_eq!(
            page(&rows, &json!({"initialId":"c","pageSize":3})),
            (1..4, true, true)
        );
        assert_eq!(
            page(&rows, &json!({"prevId":"d","pageSize":2})),
            (1..3, true, true)
        );
        assert_eq!(
            page(&rows, &json!({"nextId":"d","pageSize":2})),
            (4..5, true, false)
        );
        assert_eq!(page(&rows, &json!({"prevId":"a"})), (0..0, false, true));
        assert_eq!(
            page(&rows, &json!({"nextId":"missing"})),
            (0..0, true, false)
        );
        assert_eq!(
            page(&rows, &json!({"initialId":"missing"})),
            (0..0, false, false)
        );
    }

    #[test]
    fn metadata_and_messages_preserve_time_without_internal_ids() {
        let d = doc! {"_id":bson::oid::ObjectId::new(),"token":"scope","chatId":"chat","dataId":"message",
        "createTime":DateTime::from_millis(0),"time":DateTime::from_millis(42),"role":"assistant",
        "content":"ok","additional_kwargs":{"userFeedback":"up"},"customTitle":" title ","title":"fallback"};
        let meta = summary(&d);
        assert_eq!(meta["title"], "title");
        assert_eq!(meta["updatedAt"], "1970-01-01T00:00:00.000Z");
        assert_eq!(
            message(&d),
            json!({"role":"assistant","id":"message","time":"1970-01-01T00:00:00.042Z","content":"ok","additional_kwargs":{"userFeedback":"up"}})
        );
        assert_eq!(
            title_from(&json!([{"text":"[x](FILETAG:a) "},{"text":"你好"}])).unwrap(),
            "你好"
        );
    }

    #[test]
    fn context_counts_both_cache_classes_and_output() {
        let docs = [
            doc! {"role":"assistant","additional_kwargs":{"sdkMessage":{"message":{
                "model":"custom","usage":{"input_tokens":12,"output_tokens":4,"cache_read_input_tokens":3,"cache_creation_input_tokens":1}
            }}}},
        ];
        let (name, used) = usage(&docs, "other").unwrap();
        assert_eq!(name, "custom");
        assert_eq!(used, 20);
        let window = context(
            &name,
            used,
            &json!({"models":[{"id":"custom","maxContext":80}]}),
        );
        assert_eq!(window["remainingTokens"], 60);
        assert_eq!(window["usedPercent"], 25);
        let docs = [
            doc! {"additional_kwargs":{"contextWindow":bson::to_document(&window).unwrap()}},
            doc! {"additional_kwargs":{"contextWindow":{"model":"invalid"}}},
        ];
        assert_eq!(stored(&docs), Some(window));
    }
}
