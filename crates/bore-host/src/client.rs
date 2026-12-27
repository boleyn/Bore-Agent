//! A CLI session can chat with one cloud project. It is independent of the
//! device identity used by "connect" and of the local model configuration.
mod storage;
mod terminal;
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    time::Duration,
};
pub use storage::{home, load, remove, save};
pub use terminal::{read_line, read_secret};
use url::{Host, Url};

pub fn origin(raw: &str) -> Result<String> {
    ensure!(
        !raw.contains(['\\', '@', '?', '#']) && !raw.chars().any(char::is_whitespace),
        "请只填写服务器地址，不含凭证或参数"
    );
    let url = Url::parse(raw).context("需要完整服务器地址，例如 https://bore.example.org")?;
    let local = match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(addr)) => addr.is_loopback(),
        Some(Host::Ipv6(addr)) => addr.is_loopback(),
        None => false,
    };
    ensure!(
        url.has_host()
            && url.path() == "/"
            && (url.scheme() == "https" || (local && url.scheme() == "http")),
        "请输入 HTTPS 服务器根地址，仅回环地址允许 HTTP"
    );
    Ok(url.origin().ascii_serialization())
}

pub fn http() -> Result<Client> {
    Ok(Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(60))
        .user_agent(concat!("Bore-CLI/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

fn check(r: Response) -> Result<Response> {
    match r.status() {
        status if status.is_success() => Ok(r),
        StatusCode::UNAUTHORIZED => bail!("授权已失效，请重新执行 bore login <服务器地址>"),
        StatusCode::FORBIDDEN => bail!("当前项目未授权或已被移除"),
        StatusCode::TOO_MANY_REQUESTS => bail!("请求过于频繁，请稍后再试"),
        code => bail!("服务器返回 HTTP {code}，请核对地址和服务端版本"),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Authorization {
    device_code: String,
    user_code: String,
    expires_in: u64,
    interval: u64,
}

fn show_user(value: &Value) -> Result<()> {
    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).collect::<String>();
    let user = value["username"].as_str().context("缺少用户名")?;
    let project = value["project"].as_str().context("缺少云项目名称")?;
    let expires = value["expiresAt"].as_u64().context("缺少过期时间")?;
    let time = std::time::UNIX_EPOCH
        .checked_add(Duration::from_secs(expires))
        .filter(|_| expires < 253402300800)
        .context("无效的过期时间")?;
    eprintln!(
        "云端 · {} · 项目 {} · 有效至 {}",
        clean(user),
        clean(project),
        httpdate::fmt_http_date(time)
    );
    Ok(())
}

// Keep concurrent login and logout commands from replacing the selected
// server or leaving a second untracked session behind during approval.
fn session_lock() -> Result<std::fs::File> {
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(home()?.join("login.lock"))?;
    lock.try_lock()
        .context("另一终端正在登录或退出，请先完成或取消操作")?;
    Ok(lock)
}

pub async fn login(server: &str) -> Result<()> {
    let _lock = session_lock()?;
    let server = origin(server)?;
    let client = http()?;
    if let Some(current) = session()? {
        let r = current
            .request(&client, "me")
            .send()
            .await
            .context("无法核对现有登录，若需仅清除本机凭证请用 bore logout --local")?;
        if r.status() == StatusCode::FORBIDDEN {
            bail!("上次授权的项目已不可用。请使用 bore logout 撤销旧授权后再登录");
        }
        if r.status() != StatusCode::UNAUTHORIZED {
            show_user(&check(r)?.json().await?)?;
            bail!("已有登录，请先使用 bore logout 再切换服务器或项目");
        }
        remove("session")?;
    }
    let auth: Authorization = check(
        client
            .post(format!("{server}/api/cli/start"))
            .json(&json!({}))
            .send()
            .await?,
    )?
    .json()
    .await
    .context("无效的 CLI 授权响应")?;
    ensure!(
        auth.user_code.len() == 10
            && auth
                .user_code
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()),
        "服务器返回无效的登录码"
    );
    let expires = Duration::from_secs(auth.expires_in.min(600));
    let interval = Duration::from_secs(auth.interval.clamp(1, 30));
    let deadline = tokio::time::Instant::now() + expires;
    eprintln!("请在自己信任的浏览器中访问 {server}/account/devices");
    eprintln!(
        "登录码  {}-{}  （{} 秒内有效）",
        &auth.user_code[..5],
        &auth.user_code[5..],
        expires.as_secs()
    );
    eprintln!("只在上述地址输入此码，核对账号并选择一个云项目。此次授权不会共享本机。");
    loop {
        tokio::time::sleep(interval).await;
        ensure!(
            tokio::time::Instant::now() < deadline,
            "登录码已过期，请重新登录"
        );
        let r = client
            .post(format!("{server}/api/cli/token"))
            .json(&json!({"deviceCode":auth.device_code}))
            .send()
            .await?;
        if r.status() == StatusCode::TOO_MANY_REQUESTS {
            tokio::time::sleep(interval).await;
            continue;
        }
        let data: Value = check(r)?.json().await?;
        if data["pending"] == true {
            continue;
        }
        let token = data["token"]
            .as_str()
            .filter(|t| {
                t.starts_with("bore_cli_")
                    && t.len() == 52
                    && t.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
            })
            .context("登录码失效或已使用")?;
        let credentials = json!({"origin":server,"token":token});
        if let Err(e) = save("session", &credentials) {
            let _ = client
                .post(format!("{server}/api/cli/logout"))
                .bearer_auth(token)
                .json(&json!({}))
                .send()
                .await;
            return Err(e.context("登录凭证保存失败，请在网页检查授权"));
        }
        show_user(&data)?;
        eprintln!("已登录。执行 bore cloud 开始对话。");
        return Ok(());
    }
}

pub struct Session {
    server: String,
    token: String,
}
fn session() -> Result<Option<Session>> {
    let Some(data) = load("session")? else {
        return Ok(None);
    };
    Ok(Some(Session {
        server: origin(data["origin"].as_str().context("缺少服务器地址")?)?,
        token: data["token"].as_str().context("缺少授权凭证")?.to_owned(),
    }))
}

pub fn signed_in() -> Result<Session> {
    session()?.context("尚未登录，请执行 bore login <服务器地址>")
}
impl Session {
    pub async fn describe(&self) -> Result<()> {
        eprintln!("服务器 · {}", self.server);
        let data = check(self.request(&http()?, "me").send().await?)?
            .json()
            .await?;
        show_user(&data)
    }

    fn request(&self, client: &Client, path: &str) -> reqwest::RequestBuilder {
        let url = format!("{}/api/cli/{path}", self.server);
        (if path == "me" {
            client.get(url)
        } else {
            client.post(url)
        })
        .bearer_auth(&self.token)
    }

    pub async fn chat(&self, messages: &[Value]) -> Result<String> {
        let response = self
            .request(&http()?, "chat")
            .json(&json!({"messages":messages,"stream":true}))
            .send()
            .await
            .context("无法连接云项目")?;
        let mut chunks = bore_agent::model_stream(check(response)?);
        let mut text = String::new();
        let mut done = false;
        while let Some(item) = chunks.recv().await {
            let item = item.map_err(anyhow::Error::msg)?;
            ensure!(
                item["error"].is_null(),
                "云端执行失败，请在工作台检查模型与项目状态"
            );
            let choice = &item["choices"][0];
            if let Some(delta) = choice["delta"]["content"]
                .as_str()
                .or_else(|| choice["message"]["content"].as_str())
            {
                super::cli::print_text(delta)?;
                text.push_str(delta);
            }
            done |= choice["finish_reason"] == "stop";
        }
        writeln!(io::stdout())?;
        ensure!(done, "云端响应未完整结束");
        Ok(text)
    }
}

pub async fn status() -> Result<()> {
    if let Some(current) = session()? {
        current.describe().await?;
    } else {
        eprintln!("云端 · 未登录");
    }
    let paired = home()?.join("device").try_exists()?;
    eprintln!(
        "本机 · {}",
        if paired {
            "已有设备配对，仅在 bore connect 运行时共享"
        } else {
            "未配对"
        }
    );
    Ok(())
}

pub async fn logout(local_only: bool) -> Result<()> {
    let _lock = session_lock()?;
    if !local_only && let Some(current) = session()? {
        let res = current
            .request(&http()?, "logout")
            .json(&json!({}))
            .send()
            .await
            .context("无法撤销服务器授权，可在网页撤销并用 bore logout --local 清除本机凭证")?;
        if res.status() != StatusCode::UNAUTHORIZED {
            check(res)?;
        }
    }
    remove("session")?;
    if local_only {
        eprintln!("已清除本机登录凭证，请在原服务器的「CLI 登录」中撤销授权。");
    } else {
        eprintln!("已退出云端。设备配对独立管理，取消配对请用 bore disconnect。");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn servers_are_origins_not_redirects_or_plaintext_hosts() {
        for bad in [
            "http://bore.example",
            "https://user:password@example.org",
            "file:///tmp",
            "https://example.org/?secret",
            "https://example.org/track",
            "https://example.org#x",
            "http://localhost.fake.org",
        ] {
            assert!(origin(bad).is_err());
        }
        assert_eq!(
            origin("https://EXAMPLE.ORG:443/").unwrap(),
            "https://example.org"
        );
        assert_eq!(origin("http://[::1]:123").unwrap(), "http://[::1]:123");
        assert_eq!(
            origin("http://127.0.0.1:18367/").unwrap(),
            "http://127.0.0.1:18367"
        );
    }
}
