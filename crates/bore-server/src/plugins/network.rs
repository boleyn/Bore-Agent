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
        let addresses: Vec<SocketAddr> = timeout(Duration::from_secs(5), lookup_host((host, port)))
            .await
            .map_err(|_| dns_error())?
            .map_err(|_| dns_error())?
            .filter(SocketAddr::is_ipv4)
            .collect();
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
