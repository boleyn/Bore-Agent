//! Additional devices are chosen by the authenticated chat request. Model
//! arguments may specify an operation, never a device, grant or owner.
use super::*;

pub(super) fn grant(token: &str, selected: &Value) -> Result<Value, Error> {
    let mut grant = json!({
        "projectToken":token,
        "deviceId":param(selected,"deviceId")?,
        "grantId":param(selected,"grantId")?,
    });
    if let Some(path) = selected["workdir"].as_str() {
        grant["workdir"] = json!(path);
    }
    Ok(grant)
}

enum Extra {
    Same,
    Desktop(Value),
    Cloud,
}

pub(super) struct Access {
    ctx: Context,
    extra: Option<Extra>,
    browser: Option<Value>,
    mode: Mutex<Option<String>>,
}

impl Access {
    pub(super) fn new(
        ctx: &Context,
        connector: Option<&Value>,
        selected: &Value,
    ) -> Result<Self, Error> {
        let current = connector
            .map(|entry| grant(&ctx.token, entry))
            .transpose()?;
        let (extra, browser) = match selected["kind"].as_str() {
            Some("connector") => {
                let req = grant(&ctx.token, selected)?;
                let same = current.as_ref().is_some_and(|grant| {
                    grant["deviceId"] == req["deviceId"] && grant["grantId"] == req["grantId"]
                });
                (
                    Some(if same {
                        Extra::Same
                    } else {
                        Extra::Desktop(req.clone())
                    }),
                    Some(req),
                )
            }
            Some("remote-vm") => (Some(Extra::Cloud), None),
            _ if selected.is_null() => (None, current),
            _ => return Err(Error::bad("设备访问配置无效")),
        };
        Ok(Self {
            ctx: ctx.detached(),
            extra,
            browser,
            mode: Mutex::new(None),
        })
    }

    async fn additional(&self, host: &Arc<Host>) -> Result<(Arc<Host>, bool), Error> {
        let ctx = &self.ctx;
        let other = match self.extra.as_ref().ok_or_else(Error::forbidden)? {
            Extra::Same => return Ok((host.clone(), false)),
            Extra::Desktop(req) => {
                Host::Desktop(devices::desktop_session(&ctx.s, &ctx.uid, req.clone()).await?)
            }
            Extra::Cloud => {
                let cloud = Host::Cloud(cloud::AgentHost::device(&ctx.s, &ctx.uid).await?);
                cloud.seed(&Value::Null, vec![]).await?;
                cloud
            }
        };
        Ok((Arc::new(other), true))
    }

    pub(super) async fn bash(&self, host: &Arc<Host>, args: &Value) -> Result<Value, Error> {
        let command = param(args, "command")?.trim();
        let default = std::env::var("AGENT_BASH_TIMEOUT_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(120_000);
        let timeout = args["timeout"]
            .as_f64()
            .filter(|&n| n != 0.)
            .map(|n| n as u64)
            .unwrap_or(default)
            .clamp(1000, 600000);
        let cwd = files::path(args["cwd"].as_str().unwrap_or("/"))?;
        let (host, additional) = self.additional(host).await?;
        let request = Uuid::new_v4().to_string();
        let mut pending = Pending(Some((host.clone(), request.clone())));
        let result=host.rpc(json!({"op":"exec","requestId":request,"command":command,"cwd":cwd,"timeoutMs":timeout})).await;
        if result.is_ok() {
            pending.0 = None;
        }
        drop(pending);
        if additional {
            host.close().await;
        }
        let reply = result?;
        let prefix = match host.as_ref() {
            Host::Desktop(desktop) => Some(desktop.workdir.as_str()),
            Host::Cloud(_) => None,
        };
        Ok(output(&reply, prefix))
    }

    pub(super) async fn browser(
        &self,
        workspace: &Workspace,
        args: &Value,
        id: &str,
    ) -> Result<Value, Error> {
        let mut req = self.browser.clone().ok_or_else(Error::forbidden)?;
        let action = &args["operation"];
        let mode = browser_mode(&self.mode, args["mode"].as_str())?;
        req["chatId"] = json!(self.ctx.chat);
        req["operationKey"] = json!(format!("{}:{id}", self.ctx.run_id));
        req["mode"] = json!(mode);
        req["action"] = action.clone();
        let result = devices::browser(&self.ctx.s, &self.ctx.uid, &req).await?;
        if result["ok"] == false {
            return Ok(json!({"content":result.to_string(),"isError":true}));
        }
        if action["action"] != "screenshot" {
            return Ok(json!({"content":result.to_string()}));
        }
        let bytes = screenshot(&result)?;
        let path = format!("/browser-screenshots/{}.jpg", Uuid::new_v4());
        workspace
            .rpc(json!({"op":"mkdir","path":"/browser-screenshots"}))
            .await?;
        workspace.write(&path, &bytes).await?;
        let metadata = json!({"path":path,"mimeType":"image/jpeg"});
        Ok(json!({"content":metadata.to_string(),"changedPaths":[path]}))
    }
}

// Dropping a tool future must also end its native command. On stdio a
// session close interrupts the outstanding frame, including grandchildren.
struct Pending(Option<(Arc<Host>, String)>);
impl Drop for Pending {
    fn drop(&mut self) {
        if let Some((host, request)) = self.0.take()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            rt.spawn(async move {
                match host.as_ref() {
                    Host::Cloud(_) => {
                        let _ = host.rpc(json!({"op":"cancel","requestId":request})).await;
                    }
                    Host::Desktop(_) => host.close().await,
                }
            });
        }
    }
}

fn output(reply: &Value, dir: Option<&str>) -> Value {
    let text = |key: &str| {
        let raw = reply[key].as_str().unwrap_or_default().trim_end();
        match dir.filter(|dir| !dir.is_empty()) {
            Some(path) => raw
                .replace(&format!("{path}/"), "/")
                .replace(&format!("{path}\\"), "/"),
            None => raw.to_string(),
        }
    };
    let code = reply["code"].as_i64().unwrap_or(1);
    let mut parts = Vec::new();
    let stdout = text("stdout");
    let stderr = text("stderr");
    if !stdout.is_empty() {
        parts.push(stdout);
    }
    if !stderr.is_empty() {
        parts.push(format!("[stderr]\n{stderr}"));
    }
    parts.push(format!("[exit code: {code}]"));
    json!({"content":parts.join("\n"),"isError":code!=0})
}

fn browser_mode(slot: &Mutex<Option<String>>, requested: Option<&str>) -> Result<String, Error> {
    let mut current = slot.lock().unwrap();
    let mode = requested.or(current.as_deref()).unwrap_or("dedicated");
    if !matches!(mode, "dedicated" | "sharedTab") {
        return Err(Error::bad("invalid_browser_mode"));
    }
    if current.as_deref().is_some_and(|v| v != mode) {
        return Err(Error::bad(
            "The browser mode is fixed for this turn. Start a new message to switch modes.",
        ));
    }
    let mode = mode.to_owned();
    *current = Some(mode.clone());
    Ok(mode)
}

fn screenshot(reply: &Value) -> Result<Vec<u8>, Error> {
    let invalid = || Error::bad("invalid_browser_screenshot");
    let input = reply["data"]
        .as_str()
        .filter(|v| v.len() <= 768 * 1024)
        .ok_or_else(invalid)?;
    let bytes = B64.decode(input).map_err(|_| invalid())?;
    if bytes.len() < 4 || !bytes.starts_with(&[0xff, 0xd8]) || !bytes.ends_with(&[0xff, 0xd9]) {
        return Err(invalid());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn browser_mode_is_fixed_and_screenshots_require_a_bounded_jpeg() {
        let mode = Mutex::new(None);
        assert_eq!(browser_mode(&mode, None).unwrap(), "dedicated");
        assert!(browser_mode(&mode, Some("sharedTab")).is_err());
        assert!(screenshot(&json!({"data":"YQ=="})).is_err());
        let raw = [255, 216, 42, 255, 217];
        assert_eq!(screenshot(&json!({"data":B64.encode(raw)})).unwrap(), raw);
    }
    #[test]
    fn additional_device_uses_bound_grant_and_hides_local_output_root() {
        let request=grant("project",&json!({"deviceId":"desktop","grantId":"lease","projectToken":"forged","userId":"other"})).unwrap();
        assert_eq!(
            request,
            json!({"deviceId":"desktop","grantId":"lease","projectToken":"project"})
        );
        let reply = json!({"code":1,"stdout":"/private/work/file\n","stderr":"failed\n"});
        assert_eq!(
            output(&reply, Some("/private/work")),
            json!({"content":"/file\n[stderr]\nfailed\n[exit code: 1]","isError":true})
        );
    }
}
