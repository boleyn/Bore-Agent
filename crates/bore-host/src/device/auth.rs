use super::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as URL64;
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature::{Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, IsTerminal, Write},
    time::{SystemTime, UNIX_EPOCH},
};
use url::Url;

const PURPOSE: &str = "local-device-connect-v1";
const AUDIENCE: &str = "local-device-gateway-v1";

#[derive(Serialize, Deserialize)]
pub(super) struct Binding {
    pub origin: String,
    pub device: String,
    account: String,
    seed: String,
}
pub(super) struct Ticket {
    pub token: String,
    pub owner: String,
    pub expires: u64,
    pub deadline: Instant,
}

fn invite(raw: &str) -> Result<(String, String)> {
    let url = Url::parse(raw.trim()).context("邀请链接格式不正确")?;
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && matches!(url.path(), "/account/devices" | "/connector"),
        "请粘贴网页「连接电脑」生成的完整邀请链接"
    );
    let code = url
        .fragment()
        .and_then(|v| v.strip_prefix("connect="))
        .filter(|v| v.len() == 20 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("无效的邀请链接")?;
    Ok((
        client::origin(&url.origin().ascii_serialization())?,
        code.to_ascii_uppercase(),
    ))
}

async fn confirm(origin: &str, account: &str, root: &Path) -> Result<()> {
    ensure!(io::stdin().is_terminal(), "请在本机交互式终端确认授权");
    eprintln!("平台 {origin}\n账号 {account:?}\n工作目录 {root:?}");
    eprintln!(
        "连接期间，此账号的项目可读写上述目录及其子目录。命令以当前系统用户运行，仍可访问目录外的文件、凭据和网络。"
    );
    eprint!("只在信任该平台和账号时输入 yes 确认连接，其他输入取消  ");
    io::stderr().flush()?;
    let line = client::read_line().await?;
    ensure!(line.trim() == "yes", "已取消连接");
    Ok(())
}

async fn post(
    http: &reqwest::Client,
    origin: &str,
    route: &str,
    body: Value,
) -> Result<(Value, u64)> {
    let mut response = http
        .post(format!("{origin}/api/core/localDevice/{route}"))
        .timeout(Duration::from_secs(10))
        .json(&body)
        .send()
        .await
        .context("无法连接平台")?;
    let date = response
        .headers()
        .get("date")
        .and_then(|d| d.to_str().ok())
        .and_then(|d| httpdate::parse_http_date(d).ok())
        .unwrap_or_else(SystemTime::now)
        .duration_since(UNIX_EPOCH)?
        .as_millis() as u64;
    let mut bytes = Vec::new();
    while let Some(part) = response.chunk().await? {
        ensure!(bytes.len() + part.len() <= 16384, "平台回复过大");
        bytes.extend_from_slice(&part);
    }
    let data: Value = serde_json::from_slice(&bytes).context("设备服务回复格式不正确")?;
    if !response.status().is_success() {
        if body["action"] == "challenge" && data["error"] == "device_auth_failed" {
            bail!("设备已失效，请执行 bore disconnect 后重新配对")
        }
        if route == "invite" {
            bail!("邀请链接已过期或不可用，请重新生成")
        }
        bail!("设备服务拒绝了请求（{}）", response.status().as_u16());
    }
    Ok((data, date))
}

impl Binding {
    pub async fn pair(http: &reqwest::Client, root: &Path) -> Result<Self> {
        if let Some(value) = client::load("device")? {
            let binding: Self =
                serde_json::from_value(value).context("设备凭据无效，请先运行 bore disconnect")?;
            ensure!(
                client::origin(&binding.origin)? == binding.origin && valid_id(&binding.device),
                "设备凭据无效"
            );
            binding.key()?;
            confirm(&binding.origin, &binding.account, root).await?;
            return Ok(binding);
        }
        let (origin, code) = invite(&client::read_secret("请粘贴设备邀请链接").await?)?;
        let (preview, _) = post(
            http,
            &origin,
            "invite",
            json!({"action":"preview","code":code}),
        )
        .await?;
        let account = string(&preview, "account")?;
        ensure!(
            !account.is_empty() && account.len() <= 1024,
            "无法识别配对账号"
        );
        confirm(&origin, account, root).await?;
        let mut seed = [0u8; 32];
        SystemRandom::new()
            .fill(&mut seed)
            .map_err(|_| anyhow!("无法生成设备密钥"))?;
        let mut binding = Self {
            origin,
            account: account.to_owned(),
            device: String::new(),
            seed: URL64.encode(seed),
        };
        let key = binding.key()?;
        // RFC 8410 SubjectPublicKeyInfo for Ed25519, matching the desktop format.
        let mut der = vec![0x30, 0x2a, 0x30, 5, 6, 3, 0x2b, 0x65, 0x70, 3, 0x21, 0];
        der.extend_from_slice(key.public_key().as_ref());
        let pem = format!(
            "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
            B64.encode(der)
        );
        let platform = match std::env::consts::OS {
            "macos" => "darwin",
            p => p,
        };
        let (bound, _) = post(
            http,
            &binding.origin,
            "invite",
            json!({"action":"redeem","code":code,
            "publicKey":pem,"name":format!("Bore CLI · {platform}"),"platform":platform}),
        )
        .await?;
        binding.device = identifier(&bound, "deviceId")?.to_owned();
        client::save("device", &serde_json::to_value(&binding)?)?;
        Ok(binding)
    }
    fn key(&self) -> Result<Ed25519KeyPair> {
        Ed25519KeyPair::from_seed_unchecked(&URL64.decode(&self.seed)?)
            .map_err(|_| anyhow!("本地设备密钥无效"))
    }
    pub async fn discover(&self, http: &reqwest::Client) -> Result<String> {
        let (v, _) = post(http, &self.origin, "discovery", Value::Null).await?;
        let expected = format!(
            "{}/local-device/connect",
            self.origin.replacen("http", "ws", 1)
        );
        ensure!(
            v["available"] == true
                && v["protocolVersion"] == 1
                && Url::parse(string(&v, "gatewayUrl")?)? == Url::parse(&expected)?,
            "设备网关与所选平台不匹配，请检查平台地址与 HTTPS 配置"
        );
        Ok(expected)
    }
    pub async fn ticket(&self, http: &reqwest::Client) -> Result<Ticket> {
        let (v, now) = post(
            http,
            &self.origin,
            "connect",
            json!({"action":"challenge","deviceId":self.device}),
        )
        .await?;
        let p = &v["proof"];
        let challenge = string(p, "challengeId")?;
        let nonce = string(p, "nonce")?;
        let expires = p["expiresAt"].as_u64().context("无效的设备验证时限")?;
        ensure!(
            p["deviceId"] == self.device
                && p["purpose"] == PURPOSE
                && p["audience"] == AUDIENCE
                && challenge.len() == 32
                && URL64.decode(challenge)?.len() == 24
                && nonce.len() == 43
                && URL64.decode(nonce)?.len() == 32
                && (1..=62000).contains(&expires.saturating_sub(now)),
            "无效的设备验证请求"
        );
        let bytes = serde_json::to_vec(&json!([
            PURPOSE,
            challenge,
            nonce,
            self.device,
            AUDIENCE,
            expires
        ]))?;
        let signature = URL64.encode(self.key()?.sign(&bytes).as_ref());
        let start = Instant::now();
        let (v, now) = post(
            http,
            &self.origin,
            "connect",
            json!({"action":"exchange","deviceId":self.device,
            "challengeId":challenge,"signature":signature}),
        )
        .await?;
        let token = string(&v, "ticket")?;
        let owner = identifier(&v["profile"], "account")?;
        let expires = v["expiresAt"].as_u64().context("无效的设备凭据时限")?;
        let remaining = expires.saturating_sub(now);
        ensure!(
            token.len() == 43
                && URL64.decode(token)?.len() == 32
                && (1000..=302000).contains(&remaining),
            "设备票据无效"
        );
        Ok(Ticket {
            token: token.into(),
            owner: owner.into(),
            expires,
            deadline: start + Duration::from_millis(remaining),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invite_is_an_origin_bound_fragment() {
        let suffix = "/account/devices#connect=abcdabcdabcdabcdabcd";
        assert_eq!(
            invite(&format!("https://example.org{suffix}")).unwrap(),
            ("https://example.org".into(), "ABCDABCDABCDABCDABCD".into())
        );
        for url in [
            "https://user:foo@example.org",
            "https://example.org/sub",
            "http://example.org",
            "https://example.org?to=",
        ] {
            assert!(invite(&format!("{url}{suffix}")).is_err());
        }
        assert!(invite(&format!("https://example.org{suffix}&x=1")).is_err());
    }
}
