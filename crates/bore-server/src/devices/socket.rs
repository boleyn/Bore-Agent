use super::*;
use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    response::IntoResponse,
};
use std::sync::atomic::{AtomicI64, Ordering};
use tokio::{
    sync::{mpsc, oneshot},
    time::{interval, timeout},
};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod fixture;

static PEERS: LazyLock<Mutex<HashMap<String, Arc<Peer>>>> = LazyLock::new(Default::default);
const MAX_FRAME: usize = 1024 * 1024 + 4096;
type Answer = oneshot::Sender<Result<Value>>;
struct Request {
    frame: Value,
    answer: Answer,
}
pub(super) struct Peer {
    user: String,
    pub agent: bool,
    pub browser: bool,
    clock: bool,
    epoch: String,
    expires: AtomicI64,
    tx: mpsc::Sender<Request>,
    pub stop: CancellationToken,
}

pub(super) fn peer(uid: &str, device: &str) -> Result<Arc<Peer>> {
    let p = PEERS
        .lock()
        .unwrap()
        .get(device)
        .cloned()
        .ok_or_else(|| Error::bad("device_offline"))?;
    if p.user != uid {
        return Err(Error::bad("device_owner_mismatch"));
    }
    if p.expires.load(Ordering::Acquire) <= now() || p.stop.is_cancelled() {
        return Err(Error::bad("device_ticket_expired"));
    }
    Ok(p)
}

pub(super) fn disconnect(uid: &str, device: &str) {
    let mut peers = PEERS.lock().unwrap();
    if peers.get(device).is_some_and(|p| p.user == uid)
        && let Some(p) = peers.remove(device)
    {
        p.stop.cancel()
    }
}

pub(super) async fn upgrade(
    State(s): State<AppState>,
    h: HeaderMap,
    uri: axum::http::Uri,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse> {
    // This endpoint is for native clients. Reject browser-origin and URL
    // credentials before consuming a one-time ticket.
    if h.contains_key("origin") || uri.query().is_some() {
        return Err(Error::new(StatusCode::UNAUTHORIZED, "device_auth_failed"));
    }
    static UPGRADING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(64);
    let _permit = UPGRADING
        .try_acquire()
        .map_err(|_| Error::new(StatusCode::SERVICE_UNAVAILABLE, "device_request_limit"))?;
    let token = header(&h, "authorization")
        .and_then(|x| x.strip_prefix("Bearer "))
        .ok_or_else(|| Error::new(StatusCode::UNAUTHORIZED, "device_auth_failed"))?;
    let ticket = timeout(Duration::from_secs(5), identity::consume(&s, token))
        .await
        .map_err(|_| Error::new(StatusCode::UNAUTHORIZED, "device_auth_timeout"))??;
    let (p, rx) = Peer::new(&h, ticket.user.clone(), ticket.expires);
    Ok(ws
        .max_frame_size(MAX_FRAME)
        .max_message_size(MAX_FRAME)
        .on_upgrade(move |socket| p.connected(s, socket, rx, ticket)))
}

impl Peer {
    fn new(h: &HeaderMap, user: String, expires: i64) -> (Arc<Self>, mpsc::Receiver<Request>) {
        let (tx, rx) = mpsc::channel(8);
        let p = Arc::new(Peer {
            user,
            epoch: id(),
            tx,
            stop: CancellationToken::new(),
            clock: header(h, "x-fastgpt-clock") == Some("server-time-v1"),
            browser: header(h, "x-fastgpt-browser") == Some("v1"),
            agent: header(h, "x-bore-agent") == Some("stdio-v1"),
            expires: AtomicI64::new(expires),
        });
        (p, rx)
    }

    async fn connected(
        self: Arc<Self>,
        s: AppState,
        mut socket: WebSocket,
        rx: mpsc::Receiver<Request>,
        ticket: identity::Ticket,
    ) {
        let device = ticket.device.clone();
        {
            let mut peers = PEERS.lock().unwrap();
            if peers.len() >= 1024 && !peers.contains_key(&device) {
                return;
            }
            if let Some(old) = peers.insert(device.clone(), self.clone()) {
                old.stop.cancel()
            }
        }
        // Recheck after publication: removal during the HTTP upgrade must win.
        if identity::verify(&s, &ticket).await.is_ok() {
            tokio::select! {
                _=self.stop.cancelled()=>{
                    let frame=axum::extract::ws::CloseFrame{code:1008,reason:"device_disconnected".into()};
                    let _=timeout(Duration::from_secs(1),socket.send(Message::Close(Some(frame)))).await;
                },
                _=self.serve(&mut socket,rx,&device,|token| {
                    let s=s.clone();
                    async move { identity::consume(&s,&token).await }
                })=>{}
            }
        }
        self.stop.cancel();
        let mut peers = PEERS.lock().unwrap();
        if peers.get(&device).is_some_and(|p| Arc::ptr_eq(p, &self)) {
            peers.remove(&device);
        }
    }
}

fn lost() -> Error {
    Error::bad("execution_outcome_unknown")
}
impl Peer {
    async fn send(&self, ws: &mut WebSocket, mut frame: Value) -> Result<()> {
        frame["version"] = json!(1);
        frame["epoch"] = json!(self.epoch);
        if self.clock {
            frame["serverTime"] = json!(now())
        }
        let text = serde_json::to_string(&frame)?;
        if text.len() > MAX_FRAME {
            return Err(Error::bad("gateway_request_too_large"));
        }
        timeout(Duration::from_secs(10), ws.send(Message::Text(text.into())))
            .await
            .map_err(|_| lost())?
            .map_err(|_| lost())
    }

    async fn serve<F: Future<Output = Result<identity::Ticket>>>(
        &self,
        ws: &mut WebSocket,
        mut requests: mpsc::Receiver<Request>,
        device: &str,
        refresh: impl Fn(String) -> F,
    ) -> Result<()> {
        self.send(ws,json!({"type":"welcome","authExpiresAt":self.expires.load(Ordering::Acquire),"owner":{"teamId":self.user,"memberId":self.user,"deviceId":device}})).await?;
        let mut pending = HashMap::<String, Request>::new();
        let mut tick = interval(Duration::from_secs(1));
        let mut ping_at = now() + 20000;
        let mut waiting = false;
        loop {
            tokio::select! {
                _=tick.tick()=>{
                    if now()>=self.expires.load(Ordering::Acquire){return Err(lost())}
                    if now()>=ping_at {
                        if waiting{return Err(lost())}
                        timeout(Duration::from_secs(5),ws.send(Message::Ping(Default::default()))).await.map_err(|_|lost())?.map_err(|_|lost())?;
                        waiting=true;
                        ping_at=now()+10000;
                    }
                    let mut cancelled=vec![];
                    pending.retain(|request,entry|{
                        if !entry.answer.is_closed(){return true}
                        let cancel=match entry.frame["type"].as_str(){
                            Some("exec_start")=>Some("exec_cancel"), Some("browser_start")=>Some("browser_cancel"), _=>None
                        };
                        if let Some(kind)=cancel{cancelled.push(json!({"type":kind,"requestId":request,"operationId":entry.frame["operationId"]}))}
                        false
                    });
                    for cancel in cancelled {self.send(ws,cancel).await?;}
                },
                Some(mut r)=requests.recv()=>{
                    if r.answer.is_closed(){continue}
                    if pending.len()>=8 {let _=r.answer.send(Err(Error::bad("device_request_limit")));continue}
                    let request=id();
                    r.frame["requestId"]=json!(request);
                    self.send(ws,r.frame.clone()).await?;
                    pending.insert(request,r);
                },
                message=ws.recv()=>{
                    let data=match message{
                        Some(Ok(Message::Pong(_)))=>{waiting=false;ping_at=now()+20000;continue}
                        Some(Ok(Message::Ping(_)))=>continue,
                        Some(Ok(Message::Text(text)))=>text,
                        _=>return Err(lost()),
                    };
                    let frame:Value=serde_json::from_str(&data)?;
                    if frame["version"]!=1 || frame["epoch"]!=self.epoch{return Err(invalid())}
                    let request=identifier(&frame,"requestId")?;
                    if frame["type"]=="auth_refresh"{
                        let next=refresh(field(&frame,"authTicket",43)?.to_owned()).await?;
                        let previous=self.expires.load(Ordering::Acquire);
                        if next.device!=device|| next.user!=self.user || previous<=now() || next.expires<=previous{return Err(invalid())}
                        self.expires.store(next.expires,Ordering::Release);
                        self.send(ws,json!({"type":"auth_refreshed","requestId":request,"authExpiresAt":next.expires})).await?;
                        continue;
                    }
                    let Some(r)=pending.remove(&request) else{continue};
                    if frame["operationId"]!=r.frame["operationId"] || frame["grantId"]!=r.frame["grantId"] {return Err(invalid())}
                    let (success,failure,field_name)=match r.frame["type"].as_str(){
                        Some("agent")=>("agent_result","agent_error","agentResult"),
                        Some("browser_start")=>("browser_result","browser_error","browserResult"),
                        Some("exec_output_query")=>("exec_output","exec_error","output"),
                        Some("grant_request"|"grant_renew"|"grant_revoke")=>("grant_result","grant_error","grant"),
                        _=>("exec_result","exec_error","record"),
                    };
                    let result=if frame["type"]==failure{
                        let code=identifier(&frame,"error")?;
                        Err(Error::bad(code))
                    }else if frame["type"]==success && frame.get(field_name).is_some(){
                        Ok(frame[field_name].clone())
                    }else{return Err(invalid())};
                    let _=r.answer.send(result);
                }
            }
        }
    }

    pub async fn call(&self, frame: Value) -> Result<Value> {
        if self.stop.is_cancelled() || self.expires.load(Ordering::Acquire) <= now() {
            return Err(Error::bad("device_offline"));
        }
        let seconds = match frame["type"].as_str() {
            Some("grant_request") => 130,
            Some("browser_start") => 65,
            Some("exec_start") => 610,
            Some("agent") if frame["agentRequest"]["final"] == true => 610,
            _ => 10,
        };
        let (answer, rx) = oneshot::channel();
        self.tx
            .try_send(Request { frame, answer })
            .map_err(|_| Error::bad("device_request_limit"))?;
        timeout(Duration::from_secs(seconds), rx)
            .await
            .map_err(|_| lost())?
            .map_err(|_| lost())?
    }
}

// Only reachable via the authenticated internal extension bridge. The request
// type is mapped here: extensions cannot inject raw socket control frames.
pub async fn dispatch(_state: &AppState, v: Value) -> Result<Value> {
    dispatch_frame(v).await
}

async fn dispatch_frame(v: Value) -> Result<Value> {
    let action = field(&v, "action", 32)?;
    let uid = identifier(&v["principal"], "memberId")?;
    if v["principal"]["teamId"] != uid {
        return Err(Error::bad("device_owner_mismatch"));
    }
    if action == "presence" {
        let mut devices = vec![];
        for item in v["deviceIds"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 50)
            .ok_or_else(invalid)?
        {
            let p = peer(&uid, item.as_str().ok_or_else(invalid)?).ok();
            let mut state = json!({"deviceId":item,"online":p.is_some()});
            if p.is_some_and(|p| p.browser) {
                state["browserSupported"] = json!(true)
            }
            devices.push(state);
        }
        return Ok(json!({"data":devices}));
    }
    let device = identifier(&v, "deviceId")?;
    let connection = peer(&uid, &device);
    if action == "status" {
        return Ok(json!({"data":{"online":connection.is_ok()}}));
    }
    if action == "disconnect" {
        disconnect(&uid, &device);
        return Ok(json!({"data":{"disconnected":true}}));
    }
    let p = connection?;
    let frame = match action {
        "grant_request" | "grant_revoke" | "grant_renew" => {
            let grant = &v["grant"];
            if grant["memberId"] != uid || grant["teamId"] != uid || grant["deviceId"] != device {
                return Err(Error::bad("device_owner_mismatch"));
            }
            if grant.get("browserMode").is_some() && !p.browser {
                return Err(Error::bad("browser_unavailable"));
            }
            let mut frame =
                json!({"type":action,"grantId":identifier(grant,"grantId")?,"grant":grant});
            if action == "grant_renew" {
                frame["leaseExpiresAt"] = v["leaseExpiresAt"].clone()
            }
            frame
        }
        _ => {
            let (kind, key, payload) = match action {
                "agent" if !p.agent => return Err(Error::bad("agent_unavailable")),
                "agent" => ("agent", "agentRequest", "agentRequest"),
                "browser_execute" if !p.browser => return Err(Error::bad("browser_unavailable")),
                "browser_execute" => ("browser_start", "browserRequest", "browserOperation"),
                "execute" => ("exec_start", "request", "operation"),
                "output" => ("exec_output_query", "outputQuery", "outputQuery"),
                "query" => ("exec_query", "query", "query"),
                "cancel" => ("exec_cancel_query", "query", "query"),
                _ => return Err(invalid()),
            };
            let body = &v[payload];
            if action == "browser_execute" && body["deadline"].as_i64().unwrap_or(0) <= now() {
                return Err(Error::bad("operation_expired"));
            }
            let mut frame = json!({"type":kind,"operationId":identifier(body,"operationId")?});
            frame[key] = body.clone();
            frame
        }
    };
    Ok(json!({"data":p.call(frame).await?}))
}
