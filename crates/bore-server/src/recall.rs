//! Project-scoped recall. Search the same live records that the workspace
//! edits and removes, without maintaining another transcript in the sandbox.
use crate::{AppState, Error, auth, check_internal, id, projects};
use axum::{Json, extract::State, http::HeaderMap};
use futures_util::TryStreamExt;
use mongodb::bson::{Document, doc};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Search {
    project_token: String,
    chat_id: String,
    query: String,
    limit: Option<u8>,
}

impl Search {
    fn pipeline(&self) -> Result<Vec<Document>, Error> {
        let query = self.query.trim();
        let limit = self.limit.unwrap_or(5);
        if query.is_empty()
            || query.chars().count() > 120
            || query.chars().any(char::is_control)
            || !(1..=10).contains(&limit)
            || [&self.project_token, &self.chat_id]
                .iter()
                .any(|s| s.trim().is_empty() || s.len() > 512)
        {
            return Err(Error::bad("无效的会话检索参数"));
        }
        let token = &self.project_token;
        // Unwind handles both legacy strings and SDK block arrays. Explicitly
        // select text before matching, never serialise an entire SDK message.
        let visible = doc! {"$switch": {
            "branches": [
                {"case": {"$eq": [{"$type":"$content"}, "string"]}, "then":"$content"},
                {"case": {"$and":[
                    {"$eq":["$content.type", "text"]},
                    {"$eq":[{"$type":"$content.text"}, "string"]}
                ]}, "then":"$content.text"}
            ],
            "default":""
        }};
        let messages = vec![
            doc! {"$match":{
                "token":token, "deleteTime":null,
                "role":{"$in":["user","assistant"]},
                "type":{"$in":[null,"user","assistant"]},
                "message.role":{"$in":[null,"user","assistant"]},
                "is_sidechain":{"$ne":true}, "tool_call_id":null,
                "additional_kwargs.hiddenFromTimeline":{"$ne":true},
                "meta.hiddenFromTimeline":{"$ne":true}
            }},
            doc! {"$sort":{"time":-1}},
            doc! {"$project":{"_id":0,"role":1,"content":1}},
            doc! {"$unwind":"$content"},
            doc! {"$match":{
                "content.hidden":{"$ne":true}, "content.parent_agent_tool_use_id":null
            }},
            doc! {"$project":{"role":1,"text":visible}},
            doc! {"$set":{"hit":{"$regexFind":{
                "input":"$text", "regex":{"$literal":regex::escape(query)}, "options":"i"
            }}}},
            doc! {"$match":{"hit":{"$ne":null}}},
            // A short assistant confirmation can repeat the search phrase
            // without the value from the preceding user message.
            doc! {"$limit":3},
            // Mongo's match offset and substrCP both count Unicode codepoints.
            doc! {"$project":{"role":1,"excerpt":{"$substrCP":[
                "$text", {"$max":[0,{"$subtract":["$hit.idx",100]}]},360
            ]}}},
        ];
        Ok(vec![
            doc! {"$match":{
                "token":token, "deleteTime":null,
                "chatId":{"$type":"string", "$nin":["",&self.chat_id]}
            }},
            doc! {"$sort":{"updateTime":-1,"_id":-1}},
            doc! {"$lookup":{
                "from":"conversation_items", "localField":"chatId", "foreignField":"chatId",
                "pipeline":messages, "as":"result"
            }},
            doc! {"$match":{"result.0":{"$exists":true}}},
            doc! {"$limit":i32::from(limit)},
            doc! {"$project":{"_id":0,"chatId":1,"customTitle":1,"title":1,"result":1}},
        ])
    }
}

pub async fn search(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Search>,
) -> Result<Json<Value>, Error> {
    check_internal(&headers, &state)?;
    let uid = headers
        .get("x-bore-user")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(Error::unauthorized)?;
    let user = auth::by_id(&state, uid).await?;
    let pipeline = body.pipeline()?;
    projects::access(&state, &id(&user)?, &body.project_token).await?;
    let mut cursor = state
        .db
        .collection::<Document>("conversations")
        .aggregate(pipeline)
        .max_time(Duration::from_secs(3))
        .allow_disk_use(false)
        .await?;
    let mut results = Vec::new();
    while let Some(item) = cursor.try_next().await? {
        let hits = item.get_array("result").map_err(Error::internal)?;
        let title: String = ["customTitle", "title"]
            .iter()
            .find_map(|key| {
                item.get_str(key)
                    .ok()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
            })
            .unwrap_or("未命名会话")
            .chars()
            .take(100)
            .collect();
        results.push(json!({
            "chatId":item.get_str("chatId").map_err(Error::internal)?,
            "title":title,
            "matches":hits
        }));
    }
    Ok(Json(json!({"results":results})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::{Client, bson::oid::ObjectId};
    use uuid::Uuid;

    #[test]
    fn recall_is_bounded() {
        let mut input = Search {
            project_token: "p".into(),
            chat_id: "c".into(),
            query: "中文".repeat(60),
            limit: Some(10),
        };
        assert!(input.pipeline().is_ok());
        input.query.push('!');
        assert!(input.pipeline().is_err());
        for q in [" ", "a\0b"] {
            input.query = q.into();
            assert!(input.pipeline().is_err());
        }
        input.query = "abc".into();
        for n in [0, 11] {
            input.limit = Some(n);
            assert!(input.pipeline().is_err());
        }
    }

    #[tokio::test]
    #[ignore = "requires BORE_TEST_MONGODB_URI and a dummy AGENT_SANDBOX_EXEC_TOKEN"]
    async fn recall_mongo_round_trip() {
        let uri = std::env::var("BORE_TEST_MONGODB_URI").unwrap();
        let client = Client::with_uri_str(uri).await.unwrap();
        let db = client.database(&format!("bore_recall_test_{}", Uuid::new_v4().simple()));
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let state = AppState {
            db: db.clone(),
            root: std::env::current_dir().unwrap().into(),
            secret: "unused".into(),
            http: http.clone(),
            internal: Uuid::new_v4().to_string().into(),
            proxy: http.clone(),
            cloud: crate::cloud::Cloud::new().unwrap(),
        };
        let uid = ObjectId::new();
        let other = ObjectId::new();
        let col = |name| db.collection::<Document>(name);
        col("users")
            .insert_many([doc! {"_id":uid}, doc! {"_id":other}])
            .await
            .unwrap();
        col("projects")
            .insert_many([
                doc! {"token":"mine","userId":uid.to_hex()},
                doc! {"token":"other","userId":other.to_hex()},
            ])
            .await
            .unwrap();
        col("skills")
            .insert_one(doc! {"token":"skill","userId":uid.to_hex()})
            .await
            .unwrap();
        let meta = col("conversations");
        let items = col("conversation_items");
        meta.insert_many([
            doc!{"token":"mine","chatId":"current"},doc!{"token":"mine","chatId":"deleted","deleteTime":1},
            doc!{"token":"mine","chatId":"old","title":"first","customTitle":"已改名","updateTime":2},
            doc!{"token":"mine","chatId":"none"},doc!{"token":"mine","chatId":"older","updateTime":1},
            doc!{"token":"other","chatId":"old"},doc!{"token":"skill","chatId":"old"},
        ]).await.unwrap();
        let prefix = "猫😺".repeat(90);
        let secret = "机密内容";
        items.insert_many([
            doc!{"token":"mine","chatId":"old","role":"assistant","content":[
                {"type":"text","text":format!("{prefix}Sample.*{}", "文".repeat(600))},
                {"type":"thinking","text":secret},
                {"type":"tool_result","text":secret,"content":secret},
                {"type":"tool_use","input":{"arg":secret}}
            ]},
            doc!{"token":"mine","chatId":"none","role":"tool","content":secret},
            doc!{"token":"mine","chatId":"none","role":"assistant","message":{"role":"tool"},"content":secret},
            doc!{"token":"mine","chatId":"none","role":"user","additional_kwargs":{"hiddenFromTimeline":true},"content":secret},
            doc!{"token":"mine","chatId":"current","role":"user","content":secret},
            doc!{"token":"mine","chatId":"deleted","role":"user","content":secret},
            doc!{"token":"mine","chatId":"orphan","role":"user","content":secret},
            doc!{"token":"other","chatId":"old","role":"user","content":secret},
            doc!{"token":"mine","chatId":"older","role":"user","content":"sample plain"},
            doc!{"token":"mine","chatId":"older","role":"user","time":1,"content":"会议编号是蓝星34"},
            doc!{"token":"mine","chatId":"older","role":"assistant","time":2,"content":"已收到会议编号"},
            doc!{"token":"skill","chatId":"old","role":"user","content":"技能会话内容"},
        ]).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/recall", listener.local_addr().unwrap());
        let key = state.internal.clone();
        let router = axum::Router::new()
            .route("/recall", axum::routing::post(search))
            .with_state(state);
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let call = |user: ObjectId, token: &str, query: &str| {
            http.post(&url)
                .header("x-bore-user", user.to_hex())
                .json(&json!({"projectToken":token,"chatId":"current","query":query}))
        };
        assert_eq!(call(uid, "mine", "a").send().await.unwrap().status(), 401);
        let request = |user: ObjectId, token: &str, query: &str| {
            call(user, token, query).header("x-bore-internal", &*key)
        };
        assert_eq!(
            request(other, "mine", "a").send().await.unwrap().status(),
            403
        );
        let fetch = async |token: &str, query: &str| {
            let data = request(uid, token, query)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            data["results"].as_array().unwrap().clone()
        };
        assert!(fetch("mine", secret).await.is_empty());
        assert_eq!(fetch("mine", "sample").await.len(), 2);
        let paired = fetch("mine", "会议编号").await;
        assert_eq!(paired[0]["matches"][0]["role"], "assistant");
        assert_eq!(paired[0]["matches"][1]["excerpt"], "会议编号是蓝星34");
        let result = fetch("mine", "sample.*").await;
        assert_eq!(result.len(), 1);
        assert_eq!(result[0]["title"], "已改名");
        assert_eq!(
            result[0]["matches"][0]["excerpt"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            360
        );
        assert!(
            result[0]["matches"][0]["excerpt"]
                .as_str()
                .unwrap()
                .contains("Sample.*")
        );
        assert_eq!(fetch("skill", "会话").await.len(), 1);
        meta.update_one(
            doc! {"token":"mine","chatId":"old"},
            doc! {"$set":{"deleteTime":1}},
        )
        .await
        .unwrap();
        items.delete_many(doc! {"chatId":"older"}).await.unwrap();
        assert!(fetch("mine", "sample").await.is_empty());
        server.abort();
        db.drop().await.unwrap();
    }
}
