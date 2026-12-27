//! Control state lives with the HTTP stream. Dropping a stream releases
//! pending approvals, even when the client disappears during a tool call.
use super::*;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) struct Scope {
    pub user: String,
    pub token: String,
    pub chat: String,
}

struct Pending {
    info: Value,
    reply: oneshot::Sender<Value>,
}
struct Active {
    id: Uuid,
    cancel: CancellationToken,
    pending: HashMap<String, Pending>,
}

static RUNS: LazyLock<Mutex<HashMap<Scope, Active>>> = LazyLock::new(Mutex::default);

pub(super) struct Run {
    pub scope: Scope,
    pub id: Uuid,
    pub cancel: CancellationToken,
}

impl Run {
    pub fn start(scope: Scope) -> Self {
        let id = Uuid::new_v4();
        let cancel = CancellationToken::new();
        let prev = RUNS.lock().unwrap().insert(
            scope.clone(),
            Active {
                id,
                cancel: cancel.clone(),
                pending: HashMap::new(),
            },
        );
        if let Some(old) = prev {
            old.cancel.cancel();
        }
        Self { scope, id, cancel }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let mut runs = RUNS.lock().unwrap();
        if runs.get(&self.scope).is_some_and(|r| r.id == self.id) {
            runs.remove(&self.scope);
        }
    }
}
struct Question<'a> {
    scope: &'a Scope,
    run: Uuid,
    key: String,
}
impl Drop for Question<'_> {
    fn drop(&mut self) {
        if let Some(active) = RUNS
            .lock()
            .unwrap()
            .get_mut(self.scope)
            .filter(|r| r.id == self.run)
        {
            active.pending.remove(&self.key);
        }
    }
}

async fn wait(scope: &Scope, id: Uuid, mut info: Value) -> Result<Value, Error> {
    let key = param(&info, "toolUseId")?.to_owned();
    info["requestId"] = json!(key);
    info["createdAt"] = json!(chrono::Utc::now().timestamp_millis());
    let (reply, rx) = oneshot::channel();
    {
        let mut runs = RUNS.lock().unwrap();
        let active = runs
            .get_mut(scope)
            .filter(|r| r.id == id && !r.cancel.is_cancelled())
            .ok_or_else(Error::missing)?;
        if active.pending.contains_key(&key) {
            return Err(Error::bad("重复的工具请求"));
        }
        active.pending.insert(key.clone(), Pending { info, reply });
    }
    let _guard = Question {
        scope,
        run: id,
        key,
    };
    Ok(rx.await.unwrap_or_default())
}

pub(crate) async fn interaction(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(mut body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let user = id(&internal_user(&s, &h).await?)?;
    let scope = Scope {
        user,
        token: param(&body, "token")?.into(),
        chat: param(&body, "chatId")?.into(),
    };
    let id = Uuid::parse_str(param(&body, "runId")?).map_err(|_| Error::bad("无效会话"))?;
    let info = body["interaction"].take();
    let kind = param(&info, "kind")?.to_owned();
    let decision = wait(&scope, id, info).await?;
    Ok(Json(crate::planning::with_result(&kind, decision)))
}

fn pending(scope: &Scope) -> Vec<Value> {
    let runs = RUNS.lock().unwrap();
    let mut rows: Vec<_> = runs
        .get(scope)
        .into_iter()
        .flat_map(|r| r.pending.values())
        .map(|q| q.info.clone())
        .collect();
    rows.sort_by_key(|row| row["createdAt"].as_i64());
    rows
}
fn resolve(scope: &Scope, key: &str, body: &Value) -> bool {
    let reply = RUNS
        .lock()
        .unwrap()
        .get_mut(scope)
        .and_then(|r| r.pending.remove(key));
    let Some(q) = reply else { return false };
    let mut result = json!({"decision":if body["decision"]=="approve"{"approve"}else{"reject"}});
    if let Some(answers) = body["answers"].as_object() {
        let mut answers = answers.clone();
        answers.retain(|k, v| !k.is_empty() && v.is_string());
        result["answers"] = Value::Object(answers);
    }
    if body["note"].is_string() {
        result["note"] = body["note"].clone();
    }
    if let Some(input) = body.get("updatedInput") {
        result["updatedInput"] = input.clone();
    }
    q.reply.send(result).is_ok()
}

pub(super) async fn control(
    s: &AppState,
    u: &Document,
    scope: Scope,
    path: &str,
    body: &Value,
) -> Result<Response, Error> {
    let result = match path.rsplit('/').next() {
        Some("pending-interactions") => json!({"interactions":pending(&scope)}),
        Some("stop") => {
            let old = RUNS.lock().unwrap().remove(&scope);
            if let Some(run) = &old {
                run.cancel.cancel();
            }
            json!({"success":true,"stopped":old.is_some()})
        }
        Some("resolve-interaction") => {
            let key = param(body, "requestId")?.trim();
            if !matches!(body["decision"].as_str(), Some("approve" | "reject")) {
                return Err(Error::bad("请选择批准或拒绝"));
            }
            let resolved = resolve(&scope, key, body);
            if resolved
                && history::submitted(s, u, &scope.token, &scope.chat, key, &body["decision"])
                    .await
                    .is_err()
            {
                eprintln!("chat: could not update approval receipt");
            }
            json!({"success":true,"resolved":resolved})
        }
        _ => return Err(Error::missing()),
    };
    Ok(Json(result).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scope() -> Scope {
        Scope {
            user: "user".into(),
            token: Uuid::new_v4().to_string(),
            chat: "chat".into(),
        }
    }
    #[tokio::test]
    async fn approvals_are_scoped_one_shot_and_released_on_disconnect() {
        let scope = scope();
        let run = Run::start(scope.clone());
        let info = json!({"toolUseId":"tool","kind":"plan_question"});
        let mut answer = Box::pin(wait(&scope, run.id, info.clone()));
        assert!(futures_util::poll!(&mut answer).is_pending());
        let decision = json!({"decision":"approve","answers":{"question":"yes"}});
        assert_eq!(pending(&scope)[0]["requestId"], "tool");
        let other = Scope {
            user: "other".into(),
            ..scope.clone()
        };
        assert!(!resolve(&other, "tool", &decision));
        assert!(resolve(&scope, "tool", &decision));
        assert!(!resolve(&scope, "tool", &decision));
        assert_eq!(answer.await.unwrap(), decision);
        let mut aborted = Box::pin(wait(&scope, run.id, info));
        assert!(futures_util::poll!(&mut aborted).is_pending());
        drop(aborted);
        assert!(pending(&scope).is_empty());
    }
    #[tokio::test]
    async fn superseded_runs_cannot_remove_or_approve_new_requests() {
        let scope = scope();
        let old = Run::start(scope.clone());
        let current = Run::start(scope.clone());
        assert!(old.cancel.is_cancelled());
        let info = json!({"toolUseId":"k"});
        assert!(wait(&scope, old.id, info.clone()).await.is_err());
        drop(old);
        let mut response = Box::pin(wait(&scope, current.id, info));
        assert!(futures_util::poll!(&mut response).is_pending());
        drop(current);
        assert_eq!(response.await.unwrap(), Value::Null);
    }
}
