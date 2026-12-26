use super::*;
use chrono::{Datelike, Local, Utc};
use std::collections::BTreeMap;

const SHANGHAI: &str = "Asia/Shanghai";
fn round(n: f64) -> f64 {
    (n * 10.).round() / 10.
}
fn trend_window(days: usize) -> Vec<String> {
    let today = Utc::now()
        .with_timezone(&chrono_tz::Asia::Shanghai)
        .date_naive();
    (0..days.clamp(7, 30))
        .rev()
        .map(|day| (today - chrono::Days::new(day as u64)).to_string())
        .collect()
}

pub(super) async fn overview(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, Error> {
    let uid = id(&auth::user(&state, &headers).await?)?;
    let col = |name: &str| state.db.collection::<Document>(name);
    let mut projects = col("projects")
        .find(doc! {"userId":&uid})
        .projection(doc! {"token":1,"createdAt":1})
        .await?;
    let month = Local::now().date_naive().with_day(1).unwrap();
    let (mut total, mut added) = (0, 0);
    let mut tokens = vec![];
    while let Some(project) = projects.try_next().await? {
        total += 1;
        if let Ok(token) = project.get_str("token") {
            tokens.push(token.to_owned());
        }
        let created = project
            .get_str("createdAt")
            .ok()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Local).date_naive())
            .or_else(|| {
                project
                    .get_datetime("createdAt")
                    .ok()
                    .and_then(|d| chrono::DateTime::from_timestamp_millis(d.timestamp_millis()))
                    .map(|d| d.with_timezone(&Local).date_naive())
            });
        if created.is_some_and(|d| d >= month) {
            added += 1
        }
    }
    let skills = col("skills");
    let all = skills.count_documents(doc! {"userId":&uid}).await?;
    let published = skills
        .count_documents(doc! {"userId":&uid,"publishedAt":{"$type":"string","$regex":"\\S"}})
        .await?;
    let filter = doc! {"token":{"$in":tokens},"chatId":{"$type":"string","$ne":""}};
    let mut active = filter.clone();
    active.insert("deleteTime", Bson::Null);
    let sessions = col("conversations").count_documents(active).await?;
    let messages = col("conversation_items").count_documents(filter).await?;
    Ok(Json(json!({
        "projects":{"total":total,"addedThisMonth":added},
        "skills":{"published":published,"pending":all.saturating_sub(published),"publishedRate":(100.*published as f64/all.max(1) as f64).round()},
        "sessions":{"totalSessions":sessions,"totalMessages":messages,"avgMessagesPerSession":if sessions>0{round(messages as f64/sessions as f64)}else{0.}},
        "generatedAt":Utc::now()
    })))
}

// Normalize all providers to one shape before aggregating. In particular,
// directUsage excludes child tasks whose usage was already persisted separately.
fn pipeline(tokens: &[String], dates: &[String], vision: bool) -> Vec<Document> {
    let mut pipeline = if vision {
        vec![
            doc! {"$match":{"token":{"$in":tokens.to_vec()},"source":"image_vision","modelId":{"$type":"string","$ne":""}}},
            doc! {"$project":{"model":"$modelId","calls":{"$literal":1},"used":"$usedTokens","percent":"$usedPercent","time":1}},
        ]
    } else {
        let usage = "$additional_kwargs.sdkMessage.message";
        vec![
            doc! {"$match":{"token":{"$in":tokens.to_vec()},"role":"assistant","additional_kwargs.contextWindow.model":{"$type":"string","$ne":""}}},
            doc! {"$project":{
                "model":"$additional_kwargs.contextWindow.model","time":1,"percent":"$additional_kwargs.contextWindow.usedPercent",
                "calls":{"$ifNull":[format!("{usage}.directUsage.calls"),format!("{usage}.runUsage.calls"),1]},
                "used":{"$ifNull":[format!("{usage}.directUsage.totalTokens"),format!("{usage}.runUsage.totalTokens"),"$additional_kwargs.contextWindow.usedTokens",0]}
            }},
            doc! {"$unionWith":{"coll":"model_usage_events","pipeline":[
                {"$match":{"source":"background_agent","token":{"$in":tokens.to_vec()},"modelId":{"$type":"string","$ne":""}}},
                {"$project":{"model":"$modelId","time":1,"calls":{"$ifNull":["$calls",1]},"used":"$usedTokens"}}
            ]}},
        ]
    };
    let aggregate = |id: Bson| {
        doc! {"$group":{
            "_id":id,"calls":{"$sum":"$calls"},"totalUsedTokens":{"$sum":"$used"},
            "avgUsedPercent":{"$avg":"$percent"},"lastUsedAt":{"$max":"$time"}
        }}
    };
    pipeline.push(doc!{"$facet":{
        "totals":[aggregate(Bson::String("$model".into()))],
        "byDay":[
            {"$addFields":{"day":{"$dateToString":{"format":"%Y-%m-%d","date":{"$convert":{"input":"$time","to":"date","onError":null,"onNull":null}},"timezone":SHANGHAI}}}},
            {"$match":{"day":{"$in":dates.to_vec()}}},
            aggregate(Bson::Document(doc!{"model":"$model","day":"$day"}))
        ]
    }});
    pipeline
}
fn metrics(row: Option<&Document>) -> Value {
    let numeric = |k: &str| match row.and_then(|d| d.get(k)) {
        Some(Bson::Int32(n)) => *n as f64,
        Some(Bson::Int64(n)) => *n as f64,
        Some(Bson::Double(n)) if n.is_finite() => *n,
        _ => 0.,
    };
    json!({"calls":numeric("calls") as u64,"totalUsedTokens":numeric("totalUsedTokens") as u64,
        "avgUsedPercent":round(numeric("avgUsedPercent").clamp(0.,100.))})
}
fn report(data: &Document, catalog: &Value, dates: &[String], vision: bool) -> Value {
    let mut definitions = BTreeMap::new();
    for m in catalog["models"].as_array().into_iter().flatten() {
        if let Some(id) = m["id"].as_str() {
            definitions.entry(id).or_insert(m);
        }
    }
    let mut rows: BTreeMap<&str, Option<&Document>> = BTreeMap::new();
    if !vision {
        for k in definitions.keys() {
            rows.insert(k, None);
        }
    }
    for row in data
        .get_array("totals")
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Bson::as_document)
    {
        if let Ok(id) = row.get_str("_id") {
            rows.insert(id, Some(row));
        }
    }
    let mut daily = HashMap::new();
    for row in data
        .get_array("byDay")
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Bson::as_document)
    {
        if let Ok(key) = row.get_document("_id")
            && let (Ok(id), Ok(day)) = (key.get_str("model"), key.get_str("day"))
        {
            daily.insert((id, day), row);
        }
    }
    let mut trends = json!({});
    let mut items = Vec::new();
    let (mut total, mut used, mut active) = (0u64, 0u64, 0u64);
    for (id, row) in rows {
        let mut item = metrics(row);
        let def = definitions.get(id).copied().unwrap_or(&Value::Null);
        item["modelId"] = json!(id);
        item["label"] = json!(def["label"].as_str().unwrap_or(id));
        item["scope"] = json!(def["scope"].as_str().unwrap_or("unknown"));
        if !def["icon"].is_null() {
            item["icon"] = def["icon"].clone();
        }
        if let Some(date) = row
            .and_then(|r| r.get_datetime("lastUsedAt").ok())
            .and_then(iso)
        {
            item["lastUsedAt"] = json!(date);
        }
        let calls = item["calls"].as_u64().unwrap();
        total = total.saturating_add(calls);
        used = used.saturating_add(item["totalUsedTokens"].as_u64().unwrap());
        active += u64::from(calls > 0);
        items.push(item);
        trends[id] = Value::Array(
            dates
                .iter()
                .map(|date| {
                    let mut point = metrics(daily.get(&(id, date.as_str())).copied());
                    point["date"] = json!(date);
                    point
                })
                .collect(),
        );
    }
    items.sort_by(|a, b| {
        b["calls"]
            .as_u64()
            .cmp(&a["calls"].as_u64())
            .then(
                b["totalUsedTokens"]
                    .as_u64()
                    .cmp(&a["totalUsedTokens"].as_u64()),
            )
            .then(a["label"].as_str().cmp(&b["label"].as_str()))
    });
    json!({"summary":{"totalCalls":total,"totalUsedTokens":used,"activeModels":active},"trendWindow":dates,"trends":trends,"items":items})
}
pub(super) async fn usage(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, Error> {
    let user = auth::user(&state, &headers).await?;
    let uid = id(&user)?;
    let catalog = models::catalog(&state, &user, "").await;
    let days = trend_window(query.get("days").and_then(|v| v.parse().ok()).unwrap_or(7));
    let mut tokens = Vec::new();
    for name in ["projects", "skills"] {
        let data = state
            .db
            .collection::<Document>(name)
            .distinct("token", doc! {"userId":&uid})
            .await?;
        tokens.extend(
            data.into_iter()
                .filter_map(|token| token.as_str().filter(|s| !s.is_empty()).map(str::to_owned)),
        );
    }
    let load = async |vision: bool| -> Result<Value, Error> {
        let table = if vision {
            "model_usage_events"
        } else {
            "conversation_items"
        };
        let results = if tokens.is_empty() {
            Document::new()
        } else {
            state
                .db
                .collection::<Document>(table)
                .aggregate(pipeline(&tokens, &days, vision))
                .await?
                .try_next()
                .await?
                .unwrap_or_default()
        };
        Ok(report(&results, &catalog, &days, vision))
    };
    let (mut main, tool) = tokio::try_join!(load(false), load(true))?;
    main["summary"]["generatedAt"] = json!(Utc::now());
    main["toolUsage"] = tool;
    Ok(Json(main))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_report_fills_gaps_and_keeps_unlisted_models() {
        let data = doc! {"totals":[{"_id":"old","calls":4,"totalUsedTokens":101,"avgUsedPercent":1000.0}],
        "byDay":[{"_id":{"model":"old","day":"day2"},"calls":1,"totalUsedTokens":22}]};
        let catalog = json!({"models":[{"id":"new","label":"custom","scope":"user"}]});
        let days = vec!["day1".to_owned(), "day2".to_owned()];
        let result = report(&data, &catalog, &days, false);
        assert_eq!(result["summary"]["activeModels"], 1);
        assert_eq!(result["items"][0]["scope"], "unknown");
        assert_eq!(result["items"][0]["avgUsedPercent"], 100.0);
        assert_eq!(result["items"][1]["scope"], "user");
        assert_eq!(result["trends"]["old"][0]["calls"], 0);
        assert_eq!(result["trends"]["old"][1]["calls"], 1);
        assert_eq!(
            report(&Document::new(), &catalog, &days, true)["items"],
            json!([])
        );
        assert_eq!(trend_window(100).len(), 30);
    }
}
