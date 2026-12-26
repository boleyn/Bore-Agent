//! Only authenticated internal callers can request a device session. A caller
//! supplies opaque identifiers. The server supplies identity, versions, local
//! directory, browser approval and lease expiry from its own records.
use super::*;
use axum::{extract::ws::WebSocketUpgrade, response::IntoResponse};
use sha2::{Digest, Sha256};

pub(super) fn denied() -> Error {
    Error::bad("local_device_grant_unavailable")
}

pub(super) fn verify(uid: &str, req: &Value, d: &Document) -> Result<Value> {
    let grant = grants::wire(d).map_err(|_| denied())?;
    let expires = number(d, "expiresAt")?;
    if grant["teamId"] != uid
        || grant["memberId"] != uid
        || grant["grantId"] != req["grantId"]
        || grant["deviceId"] != req["deviceId"]
        || grant["appId"] != req["projectToken"]
        || grant["revoked"] != false
        || grant.get("browserMode").is_some()
        || number(d, "version")? <= 0
        || expires != 0 && expires <= now()
        || d.get_bool("locallyApproved") != Ok(true)
        || !d
            .get_array("capabilities")
            .is_ok_and(|a| a.iter().any(|k| k.as_str() == Some("exec")))
        || field(&grant, "workdir", 4096).is_err()
        || req.get("workdir").is_some_and(|v| v != &grant["workdir"])
    {
        return Err(denied());
    }
    Ok(grant)
}

async fn execution(s: &AppState, uid: &str, req: &Value) -> Result<Value> {
    let device = identifier(req, "deviceId")?;
    let app = identifier(req, "projectToken")?;
    let gid = identifier(req, "grantId")?;
    let mut query = scope(uid, &device);
    query.extend(doc! {"appId":&app,"grantId":gid});
    let (project, device, grant) = tokio::try_join!(
        async {
            Ok::<_, Error>(
                store(s, "projects")
                    .find_one(doc! {"token":app,"userId":uid})
                    .projection(doc! {"_id":1})
                    .await?,
            )
        },
        async {
            Ok::<_, Error>(
                store(s, DEVICES)
                    .find_one(scope(uid, &device))
                    .projection(doc! {"_id":1})
                    .await?,
            )
        },
        async { Ok::<_, Error>(store(s, GRANTS).find_one(query).await?) }
    )?;
    if device.is_none() || project.is_none() {
        return Err(denied());
    }
    verify(uid, req, &grant.ok_or_else(denied)?)
}

pub(crate) async fn connect(
    State(s): State<AppState>,
    h: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse> {
    let uid = owner(&crate::internal_user(&s, &h).await?)?;
    Ok(desktop::upgrade(ws, move |req| {
        let s = s.clone();
        let uid = uid.clone();
        async move { execution(&s, &uid, &req).await }
    }))
}

pub(crate) async fn rpc(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(req): Json<Value>,
) -> Response {
    let uid = owner(&crate::internal_user(&s, &h).await?)?;
    let grant = execution(&s, &uid, &req).await?;
    match req["op"].as_str() {
        Some("workdir") => Ok(Json(json!({"workdir":grant["workdir"]}))),
        Some("browser") => {
            let peer = socket::peer(&uid, field(&grant, "deviceId", 128)?)?;
            if !peer.browser {
                return Err(Error::bad("browser_unavailable"));
            }
            let browser = approve(&s, &peer, &uid, &grant, &req).await?;
            let run = browser_call(&peer, &browser, &req, || async {
                if execution(&s, &uid, &req).await? != grant {
                    return Err(denied());
                }
                Ok(())
            })
            .await;
            if let Err(error) = &run
                && (matches!(
                    error.1.as_str(),
                    "browser_grant_missing"
                        | "grant_expired"
                        | "grant_revoked"
                        | "grant_unavailable"
                ) || (browser["browserMode"] == "sharedTab"
                    && error.1 == "browser_unavailable"))
            {
                store(&s,GRANTS).update_one(doc!{"grantId":field(&browser,"grantId",128)?,"teamId":&uid,"memberId":&uid,"revoked":false},
                    doc!{"$set":{"revoked":true},"$inc":{"version":1}}).await?;
                let _ = peer
                    .call(
                        json!({"type":"grant_revoke","grantId":browser["grantId"],"grant":browser}),
                    )
                    .await;
            }
            Ok(Json(json!({"data":run?})))
        }
        _ => Err(invalid()),
    }
}

fn browser_scope(execution: &Value, req: &Value) -> Result<Value> {
    let mode = match req["mode"].as_str() {
        Some(m @ ("dedicated" | "sharedTab")) => m,
        _ => return Err(invalid()),
    };
    let app = field(execution, "appId", 128)?;
    let chat = identifier(req, "chatId")?;
    Ok(
        json!({"appId":app,"deviceId":execution["deviceId"],"teamId":execution["teamId"],"memberId":execution["memberId"],
        "browserMode":mode,"chatId":chat,"sourceTarget":format!("browser:{app}:{mode}"),"workdir":"","revoked":false}),
    )
}

async fn approve(
    s: &AppState,
    peer: &socket::Peer,
    uid: &str,
    exec: &Value,
    req: &Value,
) -> Result<Value> {
    let mut grant = browser_scope(exec, req)?;
    let mut filter = bson::to_document(&grant)?;
    filter.extend(doc!{"locallyApproved":true,"capabilities":"browser","$or":[{"expiresAt":0},{"expiresAt":{"$gt":now()}}]});
    let grants = store(s, GRANTS);
    if let Some(existing) = grants.find_one(filter).sort(doc! {"createdAt":-1}).await? {
        return grants::wire(&existing);
    }
    let name = store(s, "projects")
        .find_one(doc! {"userId":uid,"token":field(exec,"appId",128)?})
        .projection(doc! {"name":1})
        .await?
        .ok_or_else(denied)?;
    let title: String = name
        .get_str("name")
        .unwrap_or(field(exec, "appId", 128)?)
        .chars()
        .take(200)
        .collect();
    grant["grantId"] = json!(id());
    grant["version"] = json!(1);
    grant["expiresAt"] = exec["expiresAt"].clone();
    grant["display"] =
        json!({"teamName":"AI Studio","memberName":uid,"appName":title,"chatTitle":title});
    let approved = peer
        .call(json!({"type":"grant_request","grantId":grant["grantId"],"grant":grant}))
        .await?;
    grant.as_object_mut().ok_or_else(invalid)?.remove("display");
    if grant
        .as_object()
        .ok_or_else(invalid)?
        .iter()
        .any(|(k, v)| approved[k] != *v)
    {
        return Err(Error::bad("grant_permission_conflict"));
    }
    // The desktop may have kept its approval dialog open for two minutes.
    if execution(s, uid, req).await? != *exec {
        return Err(denied());
    }
    let mut record = bson::to_document(&grant)?;
    record.extend(
        doc! {"capabilities":["browser"],"locallyApproved":true,"createdAt":DateTime::now()},
    );
    grants.insert_one(record).await?;
    Ok(grant)
}

pub(super) async fn browser_call<F: Future<Output = Result<()>>>(
    peer: &socket::Peer,
    grant: &Value,
    req: &Value,
    check: impl Fn() -> F,
) -> Result<Value> {
    let key = field(req, "operationKey", 512)?;
    let _ = field(&req["action"], "action", 64)?;
    let op = hex::encode(Sha256::digest(serde_json::to_vec(&json!([
        grant["grantId"],
        key
    ]))?));
    grants::renew(peer, grant).await?;
    let request = json!({"type":"browser_start","operationId":op,"browserRequest":{
        "operationId":op,"grantId":grant["grantId"],"grantVersion":grant["version"],
        "deadline":now()+60000,"browserAction":req["action"]
    }});
    tokio::select! {
        result=peer.call(request)=>result,
        _=tokio::time::sleep(Duration::from_secs(60))=>Err(Error::bad("execution_outcome_unknown")),
        failed=async {loop {
            tokio::time::sleep(Duration::from_secs(20)).await;
            check().await?;
            grants::renew(peer,grant).await?;
        }}=>failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_matching_live_local_execution_approvals_authorize_sessions() {
        let record = doc! {"deviceId":"desktop","teamId":"u","memberId":"u","grantId":"g","version":1,"appId":"app",
        "chatId":"c","sourceTarget":"project:app","workdir":"/workspace","expiresAt":0_i64,
        "capabilities":["exec"],"locallyApproved":true,"revoked":false};
        let req =
            json!({"deviceId":"desktop","grantId":"g","projectToken":"app","workdir":"/workspace"});
        let grant = verify("u", &req, &record).unwrap();
        for patch in [
            doc! {"revoked":true},
            doc! {"expiresAt":now()-1},
            doc! {"locallyApproved":false},
            doc! {"capabilities":["browser"]},
            doc! {"browserMode":"dedicated"},
            doc! {"memberId":"x"},
            doc! {"teamId":"x"},
            doc! {"deviceId":"x"},
            doc! {"workdir":"/other"},
            doc! {"appId":"other"},
            doc! {"grantId":"other"},
        ] {
            let mut changed = record.clone();
            changed.extend(patch);
            assert!(verify("u", &req, &changed).is_err());
        }
        let scope = browser_scope(
            &grant,
            &json!({"mode":"sharedTab","chatId":"abc","workdir":"/other"}),
        )
        .unwrap();
        assert_eq!(scope["workdir"], "");
        assert_eq!(scope["sourceTarget"], "browser:app:sharedTab");
        assert_eq!(scope["chatId"], "abc");
        assert!(browser_scope(&grant, &json!({"mode":"bad","chatId":"abc"})).is_err());
    }
}
