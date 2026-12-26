//! Resolve untrusted endpoints once and pin the validated addresses for TLS.
use crate::Error;
use reqwest::Client;
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::{net::lookup_host, time::timeout};
use url::Url;

pub(crate) fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_documentation()
        && a != 0
        && a < 224
        && !matches!(
            (a, b, c),
            (100, 64..=127, _) | (192, 0, 0) | (192, 88, 99) | (198, 18..=19, _)
        )
}

pub fn mcp_endpoint(raw: &str) -> Result<Url, Error> {
    Url::parse(raw.trim())
        .ok()
        .filter(|u| {
            u.scheme() == "https"
                && u.username().is_empty()
                && u.password().is_none()
                && u.fragment().is_none()
                && u.domain()
                    .is_some_and(|host| host.trim_end_matches('.').contains('.'))
        })
        .ok_or_else(|| Error::bad("请输入公开的 HTTPS MCP 服务器地址。"))
}

pub async fn client(url: &Url, trusted: bool) -> Result<Client, Error> {
    pinned_client(url, trusted, false).await
}

pub(super) async fn mcp_client(url: &Url) -> Result<Client, Error> {
    pinned_client(url, false, true).await
}

fn all_fake(addresses: &[SocketAddr]) -> bool {
    !addresses.is_empty()
        && addresses.iter().all(
            |addr| matches!(addr.ip(), IpAddr::V4(ip) if matches!(ip.octets(), [198,18..=19,_,_])),
        )
}

fn dns_answers(data: &[u8], port: u16) -> Option<Vec<SocketAddr>> {
    let response: serde_json::Value = serde_json::from_slice(data).ok()?;
    if response["Status"] != 0 {
        return None;
    }
    response["Answer"]
        .as_array()?
        .iter()
        .filter(|record| record["type"] == 1)
        .map(|record| {
            let ip = record["data"].as_str()?.parse::<Ipv4Addr>().ok()?;
            Some(SocketAddr::new(IpAddr::V4(ip), port))
        })
        .collect()
}

// A DNS proxy may return only 198.18.0.0/15 placeholders. Verify the name
// independently over TLS and apply the same public-IP checks before pinning.
async fn resolve_public(host: &str, port: u16) -> Option<Vec<SocketAddr>> {
    let mut response = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .resolve_to_addrs(
            "cloudflare-dns.com",
            &[
                SocketAddr::from(([1, 1, 1, 1], 443)),
                SocketAddr::from(([1, 0, 0, 1], 443)),
            ],
        )
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?
        .get("https://cloudflare-dns.com/dns-query")
        .query(&[("name", host), ("type", "A")])
        .header("accept", "application/dns-json")
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut data = Vec::new();
    while let Some(bytes) = response.chunk().await.ok()? {
        if data.len() + bytes.len() > 65536 {
            return None;
        }
        data.extend_from_slice(&bytes);
    }
    dns_answers(&data, port)
}

async fn pinned_client(url: &Url, trusted: bool, mcp: bool) -> Result<Client, Error> {
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(180));
    if !trusted {
        let host = url.host_str().ok_or_else(|| Error::bad("无效的主机地址"))?;
        let port = url
            .port_or_known_default()
            .ok_or_else(|| Error::bad("无效的服务端口"))?;
        let dns_error = || Error::bad("无法解析服务器地址。");
        let mut addresses: Vec<SocketAddr> =
            timeout(Duration::from_secs(5), lookup_host((host, port)))
                .await
                .map_err(|_| dns_error())?
                .map_err(|_| dns_error())?
                .filter(SocketAddr::is_ipv4)
                .collect();
        if mcp && all_fake(&addresses) {
            addresses = resolve_public(host, port)
                .await
                .ok_or_else(|| Error::bad("代理返回了 Fake IP，公网 DNS 复查失败。"))?;
        }
        if addresses.is_empty()
            || addresses
                .iter()
                .any(|s| !matches!(s.ip(),IpAddr::V4(ip) if public_v4(ip)))
        {
            return Err(Error::bad("服务器域名解析到了私有或保留地址，无法连接。"));
        }
        builder = builder.no_proxy().resolve_to_addrs(host, &addresses);
    }
    Ok(builder.build()?)
}

pub fn authorization(key: &str) -> String {
    let key = key.trim();
    if key
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("bearer "))
    {
        key.to_owned()
    } else {
        format!("Bearer {key}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fake_ip_recheck_is_limited_to_unanimous_fake_results() {
        let fake = SocketAddr::from(([198, 18, 0, 1], 8443));
        let private = SocketAddr::from(([127, 0, 0, 1], 8443));
        let public = SocketAddr::from(([8, 8, 8, 8], 8443));
        assert!(all_fake(&[fake, SocketAddr::from(([198, 19, 1, 1], 8443))]));
        assert!(!all_fake(&[]));
        assert!(!all_fake(&[fake, private]));
        assert!(!all_fake(&[fake, public]));
        let answers = dns_answers(br#"{"Status":0,"Answer":[{"type":5,"data":"alias.test."},{"type":1,"data":"8.8.8.8"},{"type":1,"data":"127.0.0.1"}]}"#,8443).unwrap();
        // A private answer cannot be silently filtered out of a mixed response.
        assert_eq!(answers, vec![public, private]);
        assert!(dns_answers(br#"{"Status":2,"Answer":[]}"#, 443).is_none());
        assert!(
            dns_answers(
                br#"{"Status":0,"Answer":[{"type":1,"data":"not an IP"}]}"#,
                443
            )
            .is_none()
        );
    }
    #[test]
    fn rejects_internal_addresses_and_unsafe_imports() {
        for ip in [
            "127.0.0.1",
            "100.64.0.1",
            "169.254.169.254",
            "10.11.12.13",
            "172.16.0.1",
            "192.168.0.1",
            "198.19.1.2",
            "224.8.0.1",
        ] {
            assert!(!public_v4(ip.parse().unwrap()));
        }
        assert!(public_v4(Ipv4Addr::new(8, 8, 8, 8)));
        for raw in [
            "http://example.org",
            "https://user:pw@example.org",
            "https://127.0.0.1",
            "https://[::1]",
            "https://localhost",
            "https://example.org#test",
        ] {
            assert!(mcp_endpoint(raw).is_err());
        }
        assert!(mcp_endpoint("https://example.org/mcp").is_ok());
    }
}
