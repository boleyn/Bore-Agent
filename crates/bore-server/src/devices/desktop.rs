//! A loopback WebSocket owns one leased desktop subprocess. The caller sends
//! complete JSON frames. Reassembly, sequence numbers and close stay here so a
//! disconnect can cancel even a long-running, silent command.
use super::*;
use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    response::IntoResponse,
};
use socket::Peer;
use tokio::time::timeout;

const CHUNK: usize = 64 << 10;
const MAX: usize = 32 << 20;

pub(super) fn upgrade<F: Future<Output = Result<Value>> + Send>(
    ws: WebSocketUpgrade,
    authorize: impl Fn(Value) -> F + Send + Sync + 'static,
) -> impl IntoResponse {
    ws.max_frame_size(MAX)
        .max_message_size(MAX)
        .on_upgrade(move |mut client| async move {
            if let Err(e) = serve(&mut client, authorize).await {
                let _ = reply(&mut client, json!({"error":e.1})).await;
            }
            let _ = client.send(Message::Close(None)).await;
        })
}

async fn reply(client: &mut WebSocket, data: Value) -> Result<()> {
    timeout(
        Duration::from_secs(10),
        client.send(Message::Text(data.to_string().into())),
    )
    .await
    .map_err(|_| closed())?
    .map_err(|_| closed())
}
fn closed() -> Error {
    Error::bad("agent_session_closed")
}
fn malformed() -> Error {
    Error::bad("agent_frame_invalid")
}
fn oversized() -> Error {
    Error::bad("agent_frame_too_large")
}

async fn serve<F: Future<Output = Result<Value>>>(
    client: &mut WebSocket,
    authorize: impl Fn(Value) -> F,
) -> Result<()> {
    let Some(Ok(Message::Text(raw))) = timeout(Duration::from_secs(10), client.recv())
        .await
        .map_err(|_| closed())?
    else {
        return Err(closed());
    };
    if raw.len() > 16384 {
        return Err(invalid());
    }
    let req: Value = serde_json::from_str(&raw).map_err(|_| invalid())?;
    let grant = authorize(req.clone()).await?;
    let peer = socket::peer(
        field(&grant, "memberId", 128)?,
        field(&grant, "deviceId", 128)?,
    )?;
    if !peer.agent {
        return Err(Error::bad("agent_unavailable"));
    }
    grants::renew(&peer, &grant).await?;
    let mut agent = Agent {
        peer: &peer,
        identity: json!({"operationId":id(),"grantId":grant["grantId"],"grantVersion":grant["version"]}),
        seq: 0,
    };
    let result = tokio::select! {
        result=agent.run(client)=>result,
        _=peer.stop.cancelled()=>Err(closed()),
        failed=async {loop {
            tokio::time::sleep(Duration::from_secs(20)).await;
            if authorize(req.clone()).await?!=grant {return Err(runtime::denied())}
            grants::renew(&peer,&grant).await?;
        }}=>failed,
    };
    // The native connector accepts close during an in-flight write and
    // cancels the whole process group. Never replay a failed write.
    let _ = agent.send("close", None).await;
    result
}

struct Agent<'a> {
    peer: &'a Peer,
    identity: Value,
    seq: u32,
}

fn append(bytes: &mut Vec<u8>, response: &Value) -> Result<bool> {
    let data = response["data"]
        .as_str()
        .filter(|d| !d.is_empty() && d.len() <= CHUNK.div_ceil(3) * 4)
        .ok_or_else(malformed)?;
    let part = B64.decode(data).map_err(|_| malformed())?;
    if part.is_empty() || part.len() > CHUNK || bytes.len() + part.len() > MAX {
        return Err(oversized());
    }
    let more = match response.get("more") {
        None => false,
        Some(v) => v.as_bool().ok_or_else(malformed)?,
    };
    bytes.extend(part);
    Ok(more)
}

impl Agent<'_> {
    async fn send(&mut self, op: &str, write: Option<(&[u8], bool)>) -> Result<Value> {
        let mut req = self.identity.clone();
        req["op"] = json!(op);
        req["seq"] = json!(self.seq);
        self.seq = self.seq.checked_add(1).ok_or_else(malformed)?;
        if let Some((chunk, last)) = write {
            req["data"] = json!(B64.encode(chunk));
            req["final"] = json!(last);
        }
        self.peer
            .call(json!({"type":"agent","operationId":req["operationId"],"agentRequest":req}))
            .await
    }

    async fn exchange(&mut self, frame: &[u8]) -> Result<Value> {
        // A line on the desktop stdio channel must be exactly one object.
        let request: Value = serde_json::from_slice(frame).map_err(|_| malformed())?;
        if !request.is_object() {
            return Err(malformed());
        }
        let data = serde_json::to_vec(&request)?;
        if data.len() > MAX {
            return Err(oversized());
        }
        let mut result = Value::Null;
        let mut chunks = data.chunks(CHUNK).peekable();
        while let Some(chunk) = chunks.next() {
            result = self
                .send("write", Some((chunk, chunks.peek().is_none())))
                .await?;
        }
        let mut bytes = Vec::new();
        while append(&mut bytes, &result)? {
            result = self.send("pull", None).await?;
        }
        let reply: Value = serde_json::from_slice(&bytes).map_err(|_| malformed())?;
        if !reply.is_object() {
            return Err(malformed());
        }
        Ok(reply)
    }

    async fn run(&mut self, client: &mut WebSocket) -> Result<()> {
        self.send("open", None).await?;
        reply(client, json!({"ready":true})).await?;
        while let Some(Ok(Message::Text(raw))) = client.recv().await {
            let answer = tokio::select! {
                result=self.exchange(raw.as_bytes())=>result?,
                // Stdio allows exactly one outstanding frame. A close here
                // cancels the write rather than waiting for the child process.
                _=client.recv()=>return Ok(()),
            };
            reply(client, json!({"data":answer})).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binary_chunks_are_bounded_before_reassembly() {
        let mut data = vec![];
        assert!(
            append(
                &mut data,
                &json!({"data":B64.encode([0;CHUNK]),"more":true})
            )
            .unwrap()
        );
        assert!(!append(&mut data, &json!({"data":"AQ=="})).unwrap());
        assert_eq!(data.len(), CHUNK + 1);
        for invalid in [
            json!({"more":true}),
            json!({"data":"!"}),
            json!({"data":"AQ==","more":1}),
            json!({"data":B64.encode([0;CHUNK+1])}),
        ] {
            assert!(append(&mut data, &invalid).is_err());
        }
    }
}
