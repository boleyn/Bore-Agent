use super::*;
mod worker;
use chrono::{DateTime, Datelike, Days, Months, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use serde::Deserialize;
pub(crate) use worker::tick;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Spec {
    title: String,
    prompt: String,
    timezone: String,
    first_at: DateTime<chrono::FixedOffset>,
    repeat: String,
    weekdays: Option<Vec<u32>>,
    interval: Option<u32>,
    end_date: Option<NaiveDate>,
    model: Option<String>,
    reasoning_effort: Option<String>,
    new_chat_each_run: Option<bool>,
}
fn invalid() -> Error {
    Error::bad("任务参数或时间格式无效")
}
fn conflict() -> Error {
    Error::new(
        StatusCode::CONFLICT,
        "任务状态已变化或正在运行，请刷新后重试",
    )
}
fn tasks(s: &AppState) -> Collection<Document> {
    s.db.collection("conversation_schedules")
}
fn check(v: &str, max: usize) -> bool {
    !v.trim().is_empty() && v.chars().count() <= max
}
fn validate(value: &Value) -> Result<Spec, Error> {
    let s: Spec = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
    if s.timezone.parse::<Tz>().is_err()
        || !check(&s.title, 100)
        || !check(&s.prompt, 4000)
        || s.model.as_deref().is_some_and(|m| !check(m, 256))
        || s.reasoning_effort
            .as_deref()
            .is_some_and(|v| !matches!(v, "low" | "medium" | "high"))
        || !matches!(
            s.repeat.as_str(),
            "once" | "daily" | "weekdays" | "weekly" | "monthly" | "hourly" | "yearly"
        )
        || s.weekdays
            .as_ref()
            .is_some_and(|v| !(1..=7).contains(&v.len()) || v.iter().any(|n| !(1..=7).contains(n)))
        || !(1..=999).contains(&s.interval.unwrap_or(1))
        || value.as_object().unwrap().values().any(Value::is_null)
    {
        return Err(invalid());
    }
    Ok(s)
}

impl Spec {
    fn next(&self, now: i64) -> Option<i64> {
        let tz = self.timezone.parse::<Tz>().ok()?;
        let first = self.first_at.with_timezone(&tz);
        let start = first.date_naive();
        let today = DateTime::from_timestamp_millis(now.max(first.timestamp_millis()))?
            .with_timezone(&tz)
            .date_naive();
        let step = self.interval.unwrap_or(1);
        let at = |date: NaiveDate| {
            // Advance a skipped wall-clock hour in the spring DST transition.
            let wall = date.and_time(first.time());
            tz.from_local_datetime(&wall).earliest().or_else(|| {
                tz.from_local_datetime(&wall.checked_add_signed(chrono::Duration::hours(1))?)
                    .earliest()
            })
        };
        let days = (today - start).num_days() as u64;
        let mut candidate = if self.repeat == "weekly" && self.weekdays.is_some() {
            let anchor =
                start.checked_sub_days(Days::new(start.weekday().num_days_from_monday() as u64))?;
            let stride = u64::from(step) * 7;
            let offset = (today - anchor).num_days() as u64 / stride * stride;
            let mut weekdays = self.weekdays.clone()?;
            weekdays.sort_unstable();
            [offset, offset + stride]
                .into_iter()
                .flat_map(|base| weekdays.iter().map(move |day| base + u64::from(*day) - 1))
                .filter_map(|d| at(anchor.checked_add_days(Days::new(d))?))
                .find(|date| date >= &first && date.timestamp_millis() > now)?
        } else if first.timestamp_millis() > now {
            first
        } else {
            match self.repeat.as_str() {
                "once" => return None,
                "hourly" => {
                    let stride = i64::from(step) * 3600000;
                    let delta = (now - first.timestamp_millis()) / stride + 1;
                    first.checked_add_signed(chrono::Duration::try_milliseconds(
                        delta.checked_mul(stride)?,
                    )?)?
                }
                "monthly" | "yearly" => {
                    let stride = if self.repeat == "yearly" {
                        step * 12
                    } else {
                        step
                    };
                    let months = ((today.year() - start.year()) * 12 + today.month() as i32
                        - start.month() as i32) as u32;
                    let base = months / stride * stride;
                    let t = at(start.checked_add_months(Months::new(base))?)?;
                    if t.timestamp_millis() > now {
                        t
                    } else {
                        at(start.checked_add_months(Months::new(base + stride))?)?
                    }
                }
                _ => {
                    let stride = u64::from(step) * if self.repeat == "weekly" { 7 } else { 1 };
                    let offset = days / stride * stride;
                    let t = at(start.checked_add_days(Days::new(offset))?)?;
                    if t.timestamp_millis() > now {
                        t
                    } else {
                        at(start.checked_add_days(Days::new(offset + stride))?)?
                    }
                }
            }
        };
        if self.repeat == "weekdays" && candidate.weekday().number_from_monday() > 5 {
            let jump = 8 - candidate.weekday().number_from_monday();
            candidate = at(candidate
                .date_naive()
                .checked_add_days(Days::new(u64::from(jump)))?)?;
        }
        if self.repeat != "once"
            && self
                .end_date
                .is_some_and(|end| candidate.date_naive() > end)
        {
            return None;
        }
        Some(candidate.timestamp_millis())
    }
}
fn spec_fields(body: &Value) -> Result<(Document, Spec), Error> {
    let spec = validate(body)?;
    let mut fields = bson::to_document(body)?;
    fields.insert("title", spec.title.trim());
    fields.insert("prompt", spec.prompt.trim());
    if let Some(model) = &spec.model {
        fields.insert("model", model.trim());
    }
    if let Some(flag) = spec.new_chat_each_run {
        fields.insert("newChatEachRun", flag);
    }
    Ok((fields, spec))
}
fn stored_spec(record: &Document) -> Document {
    record
        .iter()
        .filter(|(k, v)| {
            !matches!(v, Bson::Null)
                && matches!(
                    k.as_str(),
                    "title"
                        | "prompt"
                        | "firstAt"
                        | "repeat"
                        | "timezone"
                        | "interval"
                        | "weekdays"
                        | "endDate"
                        | "model"
                        | "reasoningEffort"
                        | "newChatEachRun"
                )
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}
pub(crate) async fn draft(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let uid = id(&crate::internal_user(&s, &headers).await?)?;
    let token = param(&body, "token")?;
    let chat = param(&body, "chatId")?;
    if !check(token, 128) || !check(chat, 128) {
        return Err(invalid());
    }
    // The tool may run before the first messages are persisted. Activation checks the conversation.
    projects::code::load(&s, &uid, token, false).await?;
    let key = insert(&s, &uid, token, chat, &body["spec"], "paused").await?;
    Ok(Json(key))
}
async fn insert(
    s: &AppState,
    uid: &str,
    token: &str,
    chat: &str,
    input: &Value,
    state: &str,
) -> Result<Value, Error> {
    let (mut fields, spec) = spec_fields(input)?;
    let next = spec
        .next(Utc::now().timestamp_millis())
        .ok_or_else(|| Error::bad("请选择未来的执行时间"))?;
    let key = Uuid::new_v4().to_string();
    fields.extend(
        doc! {"owner":uid,"token":token,"chatId":chat,"_id":&key,"state":state,"nextAt":next},
    );
    tasks(s).insert_one(fields).await?;
    Ok(json!({"id":key,"state":state,"nextAt":next}))
}
async fn scope(s: &AppState, uid: &str, token: &str, chat: &str) -> Result<(), Error> {
    if !check(token, 128) || !check(chat, 128) {
        return Err(invalid());
    }
    projects::access(s, uid, token).await?;
    let exists =
        s.db.collection::<Document>("conversations")
            .find_one(doc! {"token":token,"chatId":chat,"deleteTime":null})
            .projection(doc! {"_id":1})
            .await?;
    if exists.is_none() {
        return Err(Error::bad("请先在项目中保存一段对话"));
    }
    Ok(())
}
pub(super) async fn list(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, Error> {
    let user = auth::user(&s, &headers).await?;
    let uid = id(&user)?;
    let mut filter = doc! {"owner":&uid};
    let mut response = json!({});
    if let Some(site) = params.get("siteId") {
        if !check(site, 128) {
            return Err(invalid());
        }
        let share =
            s.db.collection::<Document>("share_links")
                .find_one(doc! {"shareId":site,"ownerUserId":&uid,"mode":"preview"})
                .projection(doc! {"projectToken":1})
                .await?
                .ok_or_else(Error::missing)?;
        let token = share
            .get_str("projectToken")
            .map_err(|_| Error::missing())?;
        projects::access(&s, &uid, token).await?;
        filter.insert("token", token);
        let chats = crate::history::list(&s, token).await?;
        let catalog = models::catalog(&s, &user, "").await;
        response["token"] = json!(token);
        response["chats"] = Value::Array(
            chats
                .iter()
                .map(|v| json!({"id":v["id"],"title":v["title"]}))
                .collect(),
        );
        response["models"] = Value::Array(
            catalog["models"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|m| m["scope"] == "system")
                .map(|m| json!({"id":m["id"],"label":m["label"],"reasoning":m["reasoning"]}))
                .collect(),
        );
    }
    let rows = tasks(&s)
        .find(filter)
        .projection(doc! {"owner":0,"runId":0,"claimedAt":0})
        .sort(doc! {"nextAt":1})
        .await?
        .try_collect::<Vec<_>>()
        .await?;
    response["tasks"] = json!(rows);
    Ok(Json(response))
}

pub(super) async fn change(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), Error> {
    let uid = id(&auth::user(&s, &headers).await?)?;
    let table = tasks(&s);
    let now = Utc::now().timestamp_millis();
    let future = || Error::bad("请选择未来的执行时间");
    let action = param(&body, "action")?;
    let valid: &[&str] = match action {
        "create" => &["action", "token", "chatId", "spec"],
        "edit" => &["action", "id", "spec"],
        "pause" | "resume" | "delete" => &["action", "id"],
        _ => return Err(invalid()),
    };
    if body
        .as_object()
        .unwrap()
        .keys()
        .any(|k| !valid.contains(&k.as_str()))
    {
        return Err(invalid());
    }
    if action == "create" {
        let token = param(&body, "token")?;
        let chat = param(&body, "chatId")?;
        scope(&s, &uid, token, chat).await?;
        let task = insert(&s, &uid, token, chat, &body["spec"], "active").await?;
        return Ok((StatusCode::CREATED, Json(json!({"id":task["id"]}))));
    }
    let mut filter = doc! {"_id":uuid(&body,"id")?,"owner":&uid};
    let record = table
        .find_one(filter.clone())
        .await?
        .ok_or_else(Error::missing)?;
    let state = record.get_str("state").map_err(Error::internal)?;
    if state == "running" {
        return Err(conflict());
    }
    filter.insert("state", state);
    filter.insert("nextAt", record.get("nextAt").ok_or_else(invalid)?.clone());
    filter.insert(
        "revision",
        record
            .get("revision")
            .cloned()
            .unwrap_or_else(|| Bson::Document(doc! {"$exists":false})),
    );
    if action == "delete" {
        if table.delete_one(filter).await?.deleted_count == 0 {
            return Err(conflict());
        }
    } else {
        let mut patch = Document::new();
        let mut next_state = "paused";
        if action != "pause" {
            scope(
                &s,
                &uid,
                record.get_str("token").map_err(Error::internal)?,
                record.get_str("chatId").map_err(Error::internal)?,
            )
            .await?;
            // The compact editor only submits title, prompt and the basic recurrence.
            // Derive nextAt from the full task so site-specific settings survive that edit.
            let mut fields = stored_spec(&record);
            if action == "edit" {
                patch = spec_fields(&body["spec"])?.0;
                fields.extend(patch.clone());
            }
            let spec = validate(&json!(fields))?;
            patch.insert("nextAt", spec.next(now).ok_or_else(future)?);
            if action == "resume" || state == "active" {
                next_state = "active";
            }
        }
        patch.insert("state", next_state);
        let update = doc! {"$set":&patch,"$inc":{"revision":1}};
        if table.update_one(filter, update).await?.matched_count == 0 {
            return Err(conflict());
        }
    }
    Ok((StatusCode::OK, Json(json!({"ok":true}))))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ms(s: &str) -> i64 {
        DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis()
    }

    #[test]
    fn timezone_recurrence_keeps_wall_clock_and_handles_short_months() {
        let mut spec=validate(&json!({"title":"x","prompt":"x","timezone":"America/New_York","repeat":"daily","firstAt":"2026-03-07T09:00:00-05:00"})).unwrap();
        assert_eq!(
            spec.next(ms("2026-03-07T16:00:00Z")),
            Some(ms("2026-03-08T09:00:00-04:00"))
        );
        spec.repeat = "weekly".into();
        assert_eq!(
            spec.next(ms("2026-03-14T14:00:00Z")),
            Some(ms("2026-03-21T13:00:00Z"))
        );
        spec.repeat = "once".into();
        assert_eq!(spec.next(ms("2026-03-09T14:00:00Z")), None);
        spec.repeat = "monthly".into();
        spec.first_at = DateTime::parse_from_rfc3339("2026-01-31T09:00:00-05:00").unwrap();
        assert_eq!(
            spec.next(ms("2026-02-01T00:00:00Z")),
            Some(ms("2026-02-28T09:00:00-05:00"))
        );
    }

    #[test]
    fn rejects_ambiguous_dates_unknown_zones_and_forged_identity() {
        for (key, v) in [
            ("owner", "another"),
            ("firstAt", "2026-11-19T16:00"),
            ("timezone", "bad-zone"),
        ] {
            let mut input = json!({"title":"x","prompt":"x","timezone":"America/New_York","repeat":"daily","firstAt":"2026-03-07T09:00:00-05:00"});
            input[key] = json!(v);
            assert!(validate(&input).is_err());
        }
    }
    #[test]
    fn weekly_days_and_deadline_follow_original_schedule() {
        let mut input = json!({"title":"x","prompt":"x","timezone":"Asia/Shanghai","repeat":"weekly","interval":2,"weekdays":[1,3],
            "firstAt":"2026-04-06T09:00:00+08:00"});
        let now = ms("2026-04-09T00:00:00Z");
        assert_eq!(
            validate(&input).unwrap().next(now),
            Some(ms("2026-04-20T09:00:00+08:00"))
        );
        input["endDate"] = json!("2026-04-19");
        assert_eq!(validate(&input).unwrap().next(now), None);
        input["owner"] = json!("forged");
        assert!(validate(&input).is_err());
    }
}
