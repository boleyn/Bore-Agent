use crate::ModelStream;
use reqwest::{Client, Response, Url};
use serde_json::Value;
use std::time::Duration;
use tokio::sync::mpsc;

// Enforce the bound per event, not for the lifetime of a long inference.
const FRAME_LIMIT: usize = 16 * 1024 * 1024;
type Sender = mpsc::Sender<Result<Value, String>>;

/// A host can use its own OpenAI-compatible endpoint instead of forwarding
/// model requests through the Web connection. Credentials never enter events.
pub async fn openai(base_url: &str, api_key: &str, mut body: Value) -> Result<ModelStream, String> {
    // Internal routing hint. Only a gateway should ever see this field.
    if let Some(object) = body.as_object_mut() {
        object.remove("bore_compaction");
    }
    let url = Url::parse(&format!(
        "{}/chat/completions",
        base_url.trim_end_matches('/')
    ))
    .map_err(|_| "invalid_model_endpoint")?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("invalid_model_endpoint".into());
    }
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(180))
        .build()
        .map_err(|_| "model_client_unavailable")?;
    let mut request = client
        .post(url)
        .json(&body)
        .header("Accept", "text/event-stream");
    if !api_key.is_empty() {
        request = request.bearer_auth(api_key);
    }
    let response = request.send().await.map_err(|e| {
        if e.is_timeout() {
            "model_timeout"
        } else {
            "model_connection_failed"
        }
    })?;
    if !response.status().is_success() {
        return Err(format!("model_http_{}", response.status().as_u16()));
    }
    Ok(model_stream(response))
}

/// Parse an authenticated OpenAI-compatible HTTP response. Dropping the
/// receiver closes the upstream connection, including a silent one.
pub fn model_stream(response: Response) -> ModelStream {
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(async move {
        // A dropped run must also stop reading a silent upstream connection.
        tokio::select! {
            _=tx.closed()=>{},
            result=pump(response,&tx)=>{
                if let Err(error)=result {
                    let _ = tx.send(Err(error)).await;
                }
            }
        }
    });
    rx
}

async fn pump(mut response: Response, tx: &Sender) -> Result<(), String> {
    // Some compatible providers ignore stream=true and return a single JSON
    // completion. Accept it only if it is a complete, well-formed object.
    let json_response = response
        .headers()
        .get("content-type")
        .and_then(|s| s.to_str().ok())
        .is_some_and(|s| s.starts_with("application/json"));
    let mut data = Vec::new();
    let mut parser = Events::default();
    let mut finished = false;
    while let Some(bytes) = response.chunk().await.map_err(|_| "model_read_failed")? {
        if json_response {
            if data.len() + bytes.len() > FRAME_LIMIT {
                return Err("model_response_too_large".into());
            }
            data.extend_from_slice(&bytes);
            continue;
        }
        for event in parser.push(&bytes)? {
            let Some(chunk) = event else { return Ok(()) };
            finished |= !chunk["choices"][0]["finish_reason"].is_null();
            if tx.send(Ok(chunk)).await.is_err() {
                return Ok(());
            }
        }
    }
    if json_response {
        let completion: Value =
            serde_json::from_slice(&data).map_err(|_| "invalid_model_response")?;
        let _ = tx.send(Ok(completion)).await;
        return Ok(());
    }
    // A broken HTTP stream must never commit a partially streamed tool call.
    if !finished || !parser.is_empty() {
        return Err("model_stream_interrupted".into());
    }
    Ok(())
}

/// Incremental SSE framing. Network chunks may split JSON, CRLF or UTF-8 scalars.
#[derive(Default)]
pub struct Events {
    line: Vec<u8>,
    data: Vec<u8>,
}

impl Events {
    pub fn is_empty(&self) -> bool {
        self.line.is_empty() && self.data.is_empty()
    }

    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Option<Value>>, String> {
        let mut out = Vec::new();
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            if self.line.len() + self.data.len() + part.len() > FRAME_LIMIT {
                return Err("model_event_too_large".into());
            }
            self.line.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                continue;
            }
            self.line.pop();
            let line = self.line.strip_suffix(b"\r").unwrap_or(&self.line);
            if let Some(payload) = line.strip_prefix(b"data:") {
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                self.data
                    .extend_from_slice(payload.strip_prefix(b" ").unwrap_or(payload));
            } else if line.is_empty() && !self.data.is_empty() {
                if self.data.trim_ascii() == b"[DONE]" {
                    out.push(None);
                    break;
                }
                let parsed =
                    serde_json::from_slice(&self.data).map_err(|_| "invalid_model_event")?;
                out.push(Some(parsed));
                self.data.clear();
            }
            self.line.clear();
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::time::timeout;

    #[test]
    fn events_survive_arbitrary_packet_boundaries() {
        let stream =
            ": keepalive\r\n\r\ndata: {\r\ndata: \"text\":\"你好\"}\r\n\r\ndata:[DONE]\n\n";
        for width in 1..=stream.len() {
            let mut parser = Events::default();
            let events: Vec<_> = stream
                .as_bytes()
                .chunks(width)
                .flat_map(|b| parser.push(b).unwrap())
                .collect();
            assert_eq!(events, vec![Some(json!({"text":"你好"})), None]);
        }
    }

    #[tokio::test]
    async fn drop_stream_cancels_inflight_http() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut socket, _) = server.accept().await.unwrap();
            let mut request = [0; 4096];
            let n = socket.read(&mut request).await.unwrap();
            assert!(request[..n].starts_with(b"POST /v1/chat/completions "));
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {\"ok\":1}\n\n").await.unwrap();
            let mut buf = Vec::new();
            socket.read_to_end(&mut buf).await.unwrap();
        });
        let mut stream = openai(&format!("http://{addr}/v1"), "", json!({}))
            .await
            .unwrap();
        assert_eq!(stream.recv().await.unwrap().unwrap()["ok"], 1);
        drop(stream);
        timeout(Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap();
    }
}
