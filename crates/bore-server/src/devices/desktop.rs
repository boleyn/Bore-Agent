//! One leased stdio process per workspace. The caller submits native JSON
//! values. The actor keeps sequence numbers, renewal and cancellation in
//! one place and never retries a write with an unknown outcome.
use super::*;
use socket::Peer;
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

const CHUNK: usize = 64 << 10;
const MAX: usize = 32 << 20;
fn closed() -> Error {
    Error::bad("agent_session_closed")
}
fn malformed() -> Error {
    Error::bad("agent_frame_invalid")
}
fn oversized() -> Error {
    Error::bad("agent_frame_too_large")
}

struct Frame {
    message: Value,
    reply: oneshot::Sender<Result<Value>>,
}

pub(crate) struct Session {
    tx: mpsc::Sender<Frame>,
    stop: CancellationToken,
    pub(crate) workdir: String,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Session {
    pub(super) async fn open<F: Future<Output = Result<Value>> + Send>(
        req: Value,
        authorize: impl Fn(Value) -> F + Send + Sync + 'static,
    ) -> Result<Self> {
        let grant = authorize(req.clone()).await?;
        let peer = socket::peer(
            field(&grant, "memberId", 128)?,
            field(&grant, "deviceId", 128)?,
        )?;
        if !peer.agent {
            return Err(Error::bad("agent_unavailable"));
        }
        grants::renew(&peer, &grant).await?;
        let workdir = field(&grant, "workdir", 4096)?.to_owned();
        let (tx, mut rx) = mpsc::channel::<Frame>(8);
        let (ready, opened) = oneshot::channel();
        let stop = CancellationToken::new();
        let session = Self {
            tx,
            stop: stop.clone(),
            workdir,
        };
        tokio::spawn(async move {
            let mut agent = Agent {
                peer: &peer,
                identity: json!({"operationId":id(),"grantId":grant["grantId"],"grantVersion":grant["version"]}),
                seq: 0,
            };
            let renew = async {
                loop {
                    tokio::time::sleep(Duration::from_secs(20)).await;
                    if authorize(req.clone()).await.is_ok_and(|live| live == grant)
                        && grants::renew(&peer, &grant).await.is_ok()
                    {
                        continue;
                    }
                    break;
                }
            };
            tokio::select! {
                _=peer.stop.cancelled()=>{},
                _=stop.cancelled()=>{},
                _=renew=>{},
                _=async {
                    let opened=agent.send("open",None).await.map(|_|());
                    let failed=opened.is_err();
                    if ready.send(opened).is_err() || failed {return;}
                    while let Some(Frame{message,mut reply})=rx.recv().await {
                        if reply.is_closed(){continue}
                        let result=tokio::select! {
                            result=agent.exchange(message)=>result,
                            _=reply.closed()=>return,
                        };
                        let failed=result.is_err();
                        if reply.send(result).is_err() || failed {return;}
                    }
                }=>{},
            }
            stop.cancel();
            let _ = timeout(Duration::from_secs(5), agent.send("close", None)).await;
            drop(rx);
        });
        opened.await.map_err(|_| closed())??;
        Ok(session)
    }

    pub(crate) async fn exchange(&self, message: Value) -> Result<Value> {
        let (reply, result) = oneshot::channel();
        tokio::select! {
            _=self.stop.cancelled()=>return Err(closed()),
            status=self.tx.send(Frame{message,reply})=>status.map_err(|_|closed())?,
        }
        result.await.map_err(|_| closed())?
    }

    pub(crate) async fn close(&self) {
        self.stop.cancel();
        self.tx.closed().await;
    }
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

    async fn exchange(&mut self, request: Value) -> Result<Value> {
        // A line on the desktop stdio channel must be exactly one object.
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
