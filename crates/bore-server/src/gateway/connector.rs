use super::*;
use url::Url;

fn endpoint(raw: &str) -> Result<Url, Error> {
    let invalid = || Error::bad("Invalid connector URL");
    let mut url = Url::parse(raw).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    let root = url
        .path()
        .strip_suffix("/exec")
        .unwrap_or(url.path())
        .trim_end_matches('/');
    url.set_path(&format!("{root}/agent"));
    url.set_fragment(None);
    Ok(url)
}

async fn probe(s: &AppState, url: &str, token: Option<&str>) -> Result<bool, Error> {
    let url = endpoint(url)?;
    let failed = || Error::new(StatusCode::BAD_GATEWAY, "连接器未响应，请检查地址或令牌");
    // Local directory connectors can be explicitly configured on a LAN.
    // The client refuses redirects and receives no workspace credentials.
    let mut req = s.http.post(url).timeout(Duration::from_secs(60));
    if let Some(token) = token.map(str::trim).filter(|v| !v.is_empty()) {
        req = req.header("x-aistudio-connector-token", token);
    }
    let mut res=req.json(&json!({"protocolVersion":2,"runId":uuid::Uuid::new_v4().to_string(),"op":"rpc","frame":{"op":"stat","path":"/"}})).send().await.map_err(|_|failed())?;
    if !res.status().is_success() {
        return Err(failed());
    }
    let mut data = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| failed())? {
        if data.len() + chunk.len() > 65536 {
            return Err(failed());
        }
        data.extend_from_slice(&chunk);
    }
    let body: Value = serde_json::from_slice(&data).map_err(|_| failed())?;
    if body["ok"] != true || body["protocolVersion"] != 1 {
        return Err(failed());
    }
    Ok(body["exists"] == true)
}
pub(super) async fn test(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, Error> {
    auth::user(&s, &headers).await?;
    let Some(raw) = body["url"]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    else {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({"ok":false,"error":"connector url is required"})),
        )
            .into_response());
    };
    Ok(match probe(&s, raw, body["token"].as_str()).await {
        Ok(exists) => {
            Json(json!({"ok":true,"protocolVersion":2,"rootExists":exists})).into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok":false,"error":e.1})),
        )
            .into_response(),
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn probe_uses_agent_and_does_not_embed_credentials() {
        for u in [
            "http://localhost:6001/box",
            "http://localhost:6001/box/exec",
            "http://localhost:6001/box/",
        ] {
            assert_eq!(
                endpoint(u).unwrap().as_str(),
                "http://localhost:6001/box/agent"
            );
        }
        assert!(endpoint("file:///example").is_err());
        assert!(endpoint("https://name:password@localhost/").is_err());
    }
}
