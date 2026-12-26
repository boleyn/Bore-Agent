use super::{network, text};
use crate::Error;
use axum::http::StatusCode;
use reqwest::{Client, Response};
use serde_json::{Value, json};
use std::time::Duration;
use url::Url;

fn failed() -> Error {
    Error::new(
        StatusCode::BAD_GATEWAY,
        "无法连接 MCP 服务器，请检查服务器地址和认证设置。",
    )
}

async fn result(mut response: Response, id: u64) -> Result<Value, Error> {
    let sse = response
        .headers()
        .get("content-type")
        .and_then(|s| s.to_str().ok())
        .is_some_and(|s| s.starts_with("text/event-stream"));
    let mut data = Vec::new();
    let mut offset = 0;
    let mut frame = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| failed())? {
        if data.len() + bytes.len() > 2 * 1024 * 1024 {
            return Err(failed());
        }
        data.extend_from_slice(&bytes);
        if !sse {
            continue;
        }
        while let Some(end) = data[offset..].iter().position(|b| *b == b'\n') {
            let line = &data[offset..offset + end];
            offset += end + 1;
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if let Some(chunk) = line.strip_prefix(b"data:") {
                frame.extend_from_slice(chunk);
                frame.push(b'\n');
            } else if line.is_empty() && !frame.is_empty() {
                let event: Value = serde_json::from_slice(&frame).map_err(|_| failed())?;
                if event["id"] == id {
                    return event.get("result").cloned().ok_or_else(failed);
                }
                frame.clear();
            }
        }
    }
    let mut event: Value = serde_json::from_slice(&data).map_err(|_| failed())?;
    if event["id"] != id || !event["result"].is_object() {
        return Err(failed());
    }
    Ok(event["result"].take())
}

struct Session {
    client: Client,
    url: Url,
    key: String,
    id: Option<String>,
    protocol: String,
}
impl Session {
    fn request(&self, method: reqwest::Method) -> reqwest::RequestBuilder {
        let mut req = self
            .client
            .request(method, self.url.clone())
            .header("Accept", "application/json, text/event-stream");
        if let Some(id) = &self.id {
            req = req.header("Mcp-Session-Id", id);
        }
        if !self.key.is_empty() {
            req = req.header("Authorization", network::authorization(&self.key));
        }
        req.header("MCP-Protocol-Version", &self.protocol)
    }
    async fn post(&self, body: Value) -> Result<Response, Error> {
        let response = self
            .request(reqwest::Method::POST)
            .json(&body)
            .send()
            .await
            .map_err(|_| failed())?;
        if !response.status().is_success() {
            return Err(failed());
        }
        Ok(response)
    }
    async fn count(&mut self) -> Result<usize, Error> {
        let response=self.post(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":self.protocol,"capabilities":{},"clientInfo":{"name":"bore-server","version":env!("CARGO_PKG_VERSION")}
        }})).await?;
        self.id = response
            .headers()
            .get("mcp-session-id")
            .and_then(|s| s.to_str().ok())
            .map(str::to_owned);
        let init = result(response, 1).await?;
        if let Some(version) = init["protocolVersion"].as_str() {
            self.protocol = version.to_string();
        }
        self.post(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?;
        if init["capabilities"].get("tools").is_none() {
            return Ok(0);
        }
        let mut params = json!({});
        let mut count = 0;
        for id in 2..=21 {
            let response = self
                .post(json!({"jsonrpc":"2.0","id":id,"method":"tools/list","params":params}))
                .await?;
            let page = result(response, id).await?;
            count += page["tools"].as_array().ok_or_else(failed)?.len();
            let Some(cursor) = page["nextCursor"].as_str().filter(|c| !c.is_empty()) else {
                return Ok(count);
            };
            params["cursor"] = json!(cursor);
        }
        Err(failed())
    }
}
pub async fn probe(plugin: &Value) -> Result<usize, Error> {
    let fields = &plugin["configValues"];
    let endpoint = fields
        .get("endpointUrl")
        .and_then(Value::as_str)
        .unwrap_or(text(plugin, "endpointUrl"));
    let url = network::mcp_endpoint(endpoint)?;
    let client = network::client(&url, false).await.map_err(|_| failed())?;
    let mut session = Session {
        client,
        url,
        key: text(fields, "apiKey").to_owned(),
        id: None,
        protocol: "2025-03-26".into(),
    };
    let count = tokio::time::timeout(Duration::from_secs(20), session.count()).await;
    if session.id.is_some() {
        let _ = session
            .request(reqwest::Method::DELETE)
            .timeout(Duration::from_secs(2))
            .send()
            .await;
    }
    count.map_err(|_| failed())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::HeaderMap, response::IntoResponse, routing::post};
    #[tokio::test]
    async fn handshake_and_paginated_sse_discovery() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        let app = Router::new().route(
            "/mcp",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                if body["method"] == "initialize" {
                    return (
                        [("mcp-session-id", "abc")],
                        Json(json!({"id":1,"result":{"capabilities":{"tools":{}}}})),
                    )
                        .into_response();
                }
                assert_eq!(headers.get("mcp-session-id").unwrap(), "abc");
                if body["method"] == "notifications/initialized" {
                    return StatusCode::ACCEPTED.into_response();
                }
                let event = if body["params"]["cursor"] == "more" {
                    json!({"id":3,"result":{"tools":[{}]}})
                } else {
                    json!({"id":2,"result":{"tools":[{},{}],"nextCursor":"more"}})
                };
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {event}\r\n\r\n"),
                )
                    .into_response()
            }),
        );
        let task = tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
        let mut session = Session {
            client: Client::new(),
            url: Url::parse(&format!("http://{addr}/mcp")).unwrap(),
            key: String::new(),
            id: None,
            protocol: "2025-03-26".into(),
        };
        assert_eq!(session.count().await.unwrap(), 3);
        task.abort();
    }
}
