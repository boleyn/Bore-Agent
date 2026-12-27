use super::*;

pub(super) fn wire(d: &Document) -> Result<Value> {
    let mut v = json!({
        "grantId":text(d,"grantId")?, "version":number(d,"version")?,
        "appId":text(d,"appId")?, "chatId":text(d,"chatId")?, "sourceTarget":text(d,"sourceTarget")?,
        "teamId":text(d,"teamId")?, "memberId":text(d,"memberId")?,
        "deviceId":text(d,"deviceId")?, "expiresAt":number(d,"expiresAt")?,
        "workdir":text(d,"workdir")?, "revoked":d.get_bool("revoked").unwrap_or(true)
    });
    if let Ok(mode) = d.get_str("browserMode") {
        v["browserMode"] = json!(mode)
    }
    Ok(v)
}

pub(super) async fn renew(peer: &socket::Peer, grant: &Value) -> Result<()> {
    let expiry = grant["expiresAt"].as_i64().ok_or_else(invalid)?;
    let lease = now() + 50000;
    let lease = if expiry > 0 { expiry.min(lease) } else { lease };
    if lease <= now() {
        return Err(Error::bad("grant_expired"));
    }
    peer.call(json!({"type":"grant_renew","grantId":grant["grantId"],"grant":grant,"leaseExpiresAt":lease})).await?;
    Ok(())
}

pub async fn grant_project(
    state: &AppState,
    user: &Document,
    token: &str,
    name: &str,
    device_id: &str,
    workdir: Option<&str>,
) -> Result<Value> {
    let grant = request(state, user, token, name, device_id, workdir, None).await?;
    Ok(
        json!({"kind":"connector","deviceId":device_id,"grantId":grant["grantId"],"workdir":grant["workdir"]}),
    )
}

async fn request(
    s: &AppState,
    user: &Document,
    app: &str,
    name: &str,
    device: &str,
    workdir: Option<&str>,
    chat: Option<&str>,
) -> Result<Value> {
    indexes(s).await?;
    let uid = owner(user)?;
    let mut filter = scope(&uid, device);
    if store(s, DEVICES).find_one(filter.clone()).await?.is_none() {
        return Err(missing("device_not_found"));
    }
    let peer = socket::peer(&uid, device)?;
    let chat = chat
        .map(str::to_owned)
        .unwrap_or_else(|| format!("project_{app}"));
    let source = format!("project:{app}");
    let workdir = workdir.filter(|d| !d.is_empty());
    for value in [app, chat.as_str()] {
        if value.is_empty()
            || value.len() > 128
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(invalid());
        }
    }
    filter.extend(doc!{"appId":app,"chatId":&chat,"sourceTarget":&source,"locallyApproved":true,
        "capabilities":"exec","browserMode":{"$exists":false},"$or":[{"expiresAt":0},{"expiresAt":{"$gt":now()}}]});
    if let Some(path) = workdir {
        if path.len() > 4096 || path.contains('\0') {
            return Err(invalid());
        }
        filter.insert("workdir", path);
    }
    if let Some(existing) = store(s, GRANTS)
        .find_one(filter)
        .sort(doc! {"createdAt":-1})
        .await?
    {
        let grant = wire(&existing)?;
        match renew(&peer, &grant).await {
            Ok(()) => return Ok(grant),
            // A scoped CLI can reconnect with another approved directory.
            // Ask the device for the new picker root. Never silently change
            // an existing project's directory or other authorization.
            Err(e)
                if peer.scoped
                    && app == "workspace-directory-picker"
                    && e.1 == "grant_scope_mismatch" => {}
            Err(e) => return Err(e),
        }
    }
    let member = user
        .get_str("displayName")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| user.get_str("username").ok())
        .unwrap_or(&uid);
    let short = |v: &str| v.chars().take(200).collect::<String>();
    let mut display = json!({"teamName":"AI Studio","memberName":short(member),"appName":short(name),"chatTitle":short(name)});
    if let Some(path) = workdir {
        display["initialWorkdir"] = json!(path)
    }
    let grant_id = id();
    let mut grant = json!({"grantId":grant_id,"version":1,"appId":app,"chatId":chat,
        "teamId":uid,"memberId":uid,"deviceId":device,"sourceTarget":source,
        "expiresAt":0,"revoked":false,"workdir":workdir.unwrap_or(""),"display":display});
    let approved = peer
        .call(json!({"type":"grant_request","grantId":grant_id,"grant":grant}))
        .await?;
    // Only the local directory is chosen by the connector. It cannot replace
    // the server's account, project, permission kind, lifetime, or version.
    grant.as_object_mut().unwrap().remove("display");
    if approved.get("browserMode").is_some()
        || grant
            .as_object()
            .unwrap()
            .iter()
            .any(|(k, v)| k != "workdir" && approved[k] != *v)
    {
        return Err(Error::bad("grant_permission_conflict"));
    }
    let dir = field(&approved, "workdir", 4096)?;
    grant["workdir"] = json!(dir);
    if store(s, DEVICES)
        .find_one(scope(&uid, device))
        .await?
        .is_none()
    {
        return Err(missing("device_not_found"));
    }
    let mut record = bson::to_document(&grant)?;
    record
        .extend(doc! {"capabilities":["exec"],"locallyApproved":true,"createdAt":DateTime::now()});
    store(s, GRANTS).insert_one(record).await?;
    Ok(grant)
}

pub(super) async fn api(State(s): State<AppState>, h: HeaderMap, Json(v): Json<Value>) -> Response {
    let user = auth::user(&s, &h).await?;
    let uid = owner(&user)?;
    let grants = store(&s, GRANTS);
    let action = field(&v, "action", 16)?;
    if action == "revoke" {
        let gid = identifier(&v, "grantId")?;
        // Connectors compare the original permission fields, including the version and
        // revoked flag. Invalidate the database first, then send the pre-image.
        let old = grants
            .find_one_and_update(
                doc! {"grantId":&gid,"teamId":&uid,"memberId":&uid},
                doc! {"$set":{"revoked":true},"$inc":{"version":1}},
            )
            .await?
            .ok_or_else(|| missing("grant_not_found"))?;
        if let Ok(peer) = socket::peer(&uid, text(&old, "deviceId")?) {
            let _ = peer
                .call(json!({"type":"grant_revoke","grantId":gid,"grant":wire(&old)?}))
                .await;
        }
        return Ok(Json(json!({"success":true})));
    }
    let app = identifier(&v, "appId")?;
    if action == "list" {
        let mut filter =
            doc! {"teamId":&uid,"memberId":&uid,"appId":&app,"revoked":false,"capabilities":"exec"};
        if v.get("deviceId").is_some() {
            filter.insert("deviceId", identifier(&v, "deviceId")?);
        }
        let mut cursor = grants.find(filter).sort(doc! {"createdAt":-1}).await?;
        let mut values = vec![];
        while let Some(d) = cursor.try_next().await? {
            let mut value = wire(&d)?;
            value["locallyApproved"] = json!(d.get_bool("locallyApproved").unwrap_or(false));
            value["capabilities"] = json!(["exec"]);
            value["createdAt"] = json!(
                d.get_datetime("createdAt")
                    .ok()
                    .and_then(|t| t.try_to_rfc3339_string().ok())
            );
            values.push(value);
        }
        return Ok(Json(json!({"grants":values})));
    }
    if action != "request" {
        return Err(invalid());
    }
    let device = identifier(&v, "deviceId")?;
    let project = store(&s, "projects")
        .find_one(doc! {"token":&app,"userId":uid})
        .projection(doc! {"name":1})
        .await?
        .ok_or_else(|| Error::new(StatusCode::FORBIDDEN, "无权访问该项目"))?;
    let grant = request(
        &s,
        &user,
        &app,
        project.get_str("name").unwrap_or(&app),
        &device,
        v["initialWorkdir"].as_str(),
        v["chatId"].as_str(),
    )
    .await?;
    Ok(Json(json!({"grant":grant,"delivered":true})))
}

fn parent_of(path: &str, windows: bool) -> Option<String> {
    let sep = if windows { '\\' } else { '/' };
    let mut clean = path.trim_end_matches(sep);
    if windows && clean.ends_with(':') {
        return Some(String::new());
    }
    if clean.is_empty() {
        return None;
    }
    clean = clean.rsplit_once(sep)?.0;
    if clean.is_empty() || (windows && clean.ends_with(':')) {
        Some(format!("{clean}{sep}"))
    } else {
        Some(clean.into())
    }
}
pub(super) async fn directories(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(v): Json<Value>,
) -> Response {
    let user = auth::user(&s, &h).await?;
    let uid = owner(&user)?;
    let device = identifier(&v, "deviceId")?;
    let record = store(&s, DEVICES)
        .find_one(scope(&uid, &device))
        .await?
        .ok_or_else(|| missing("device_not_found"))?;
    let windows = text(&record, "platform")? == "windows";
    let grant = request(
        &s,
        &user,
        "workspace-directory-picker",
        "工作目录选择",
        &device,
        None,
        None,
    )
    .await?;
    let peer = socket::peer(&uid, &device)?;
    let root = field(&grant, "workdir", 4096)?;
    let current = v["directory"].as_str().unwrap_or(root);
    if peer.scoped && current != root {
        let sep = if windows { '\\' } else { '/' };
        let relative = current
            .strip_prefix(root.trim_end_matches(sep))
            .and_then(|part| part.strip_prefix(sep))
            .ok_or_else(invalid)?;
        if relative.split(sep).any(|s| matches!(s, "" | "." | "..")) {
            return Err(invalid());
        }
    }
    let drives = windows && current.is_empty();
    if current.len() > 4096
        || current.contains('\0')
        || (!drives
            && !(if windows {
                current.as_bytes().get(1..3) == Some(b":\\") || current.starts_with("\\\\")
            } else {
                current.starts_with('/')
            }))
    {
        return Err(invalid());
    }
    renew(&peer, &grant).await?;
    // The native directory marker avoids shell interpolation for all paths.
    let command = if drives {
        "Get-PSDrive -PSProvider FileSystem | ForEach-Object { $_.Root }".to_owned()
    } else {
        format!(
            "exit 97\n# ai-studio-directories-v1 {}",
            B64.encode(current)
        )
    };
    let op = id();
    let result = peer
        .call(json!({"type":"exec_start","operationId":op,"request":{
            "operationId":op,"grantId":grant["grantId"],"grantVersion":grant["version"],
            "deadline":now()+15000,"timeoutMs":15000,"command":command,"workdir":grant["workdir"],
        }}))
        .await?;
    let result = &result["result"];
    let incomplete = || Error::bad("incomplete_listing");
    if result["exitCode"] != 0 || result["outputTruncated"] == true {
        return Err(incomplete());
    }
    let out = result["stdout"].as_str().ok_or_else(incomplete)?;
    let mut children: Vec<String> = if drives {
        out.lines()
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(String::from)
            .collect()
    } else {
        let listing = String::from_utf8(B64.decode(out.trim()).map_err(|_| incomplete())?)
            .map_err(|_| incomplete())?;
        if !listing.is_empty() && !listing.ends_with('\0') {
            return Err(incomplete());
        }
        let separator = if windows { "\\" } else { "/" };
        let base = current.trim_end_matches(separator);
        listing
            .split_terminator('\0')
            .filter(|s| !s.is_empty())
            .map(|s| format!("{base}{separator}{s}"))
            .collect()
    };
    children.sort();
    let parent = if peer.scoped && current == root {
        None
    } else {
        parent_of(current, windows)
    };
    Ok(Json(
        json!({"current":current,"parent":parent,"children":children}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parent_paths_respect_device_os() {
        assert_eq!(parent_of("/", false), None);
        assert_eq!(parent_of("/tmp", false).as_deref(), Some("/"));
        assert_eq!(parent_of(r"C:\Users", true).as_deref(), Some(r"C:\"));
        assert_eq!(parent_of(r"C:\", true).as_deref(), Some(""));
    }
}
