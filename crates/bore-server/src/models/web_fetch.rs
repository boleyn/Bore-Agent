//! Fetch public documents for the WebFetch tool. Each redirect is a new
//! untrusted destination and receives its own pinned, proxy-free client.
use super::{AppState, HeaderMap, Json, State, Url, Value, json, network, text};
use crate::Error;
use htmd::{
    HtmlToMarkdown,
    options::{NestingDepthLimit, Options},
};
use reqwest::{Response, header};
use std::time::Duration;
use tokio::{sync::Semaphore, time::timeout};
use url::Host;

const LIMIT: usize = 8 * 1024 * 1024;
const TOO_LARGE: &str =
    "Response exceeds 8 MiB retrieval limit. Use a narrower endpoint or range request.";
static FETCHES: Semaphore = Semaphore::const_new(8);

pub async fn web_fetch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<Value>,
) -> Result<Json<Value>, Error> {
    crate::check_internal(&headers, &state)?;
    let result = timeout(Duration::from_secs(20), fetch(text(&input, "url")))
        .await
        .unwrap_or_else(|_| Err("WebFetch timed out".into()));
    Ok(Json(match result {
        Ok(content) => json!({"content":content}),
        Err(message) => json!({"content":message,"isError":true}),
    }))
}

fn target(url: Url) -> Result<Url, &'static str> {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Expected a public HTTP(S) URL without credentials");
    }
    let valid = match url.host() {
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            name.contains('.') && !name.ends_with(".local") && !name.ends_with(".localhost")
        }
        Some(Host::Ipv4(address)) => network::public_v4(address),
        _ => false,
    };
    if !valid {
        return Err("Refusing to fetch a private/local host");
    }
    Ok(url)
}

fn redirect(current: &Url, location: &str) -> Result<Url, &'static str> {
    target(current.join(location).map_err(|_| "Invalid redirect")?)
}

async fn fetch(raw: &str) -> Result<String, String> {
    let original = target(Url::parse(raw).map_err(|_| "Invalid URL")?)?;
    let mut url = original.clone();
    let permit = FETCHES
        .try_acquire()
        .map_err(|_| "WebFetch is busy. Please retry.")?;
    for _ in 0..=5 {
        let client = network::client(&url, false)
            .await
            .map_err(|_| "WebFetch could not resolve a public address")?;
        let response = client
            .get(url.clone())
            .header(header::USER_AGENT, "Bore-Agent/1.0")
            .send()
            .await
            .map_err(|_| "WebFetch request failed")?;
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("Missing redirect location")?;
            url = redirect(&url, location)?;
            continue;
        }
        if !response.status().is_success() {
            return Err(format!("HTTP {}", response.status()));
        }
        let (html, raw) = read(response).await?;
        let body = if html {
            tokio::task::spawn_blocking(move || {
                // Keep the slot until CPU work finishes, even after cancellation.
                let _permit = permit;
                markdown(&raw)
            })
            .await
            .map_err(|_| "WebFetch conversion failed")??
        } else {
            raw
        };
        return Ok(format!("URL: {original}\n\n{body}"));
    }
    Err("Too many redirects".into())
}

async fn read(mut response: Response) -> Result<(bool, String), &'static str> {
    let html = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.to_ascii_lowercase().contains("html"));
    if response.content_length().is_some_and(|n| n > LIMIT as u64) {
        return Err(TOO_LARGE);
    }
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "WebFetch response interrupted")?
    {
        if data.len() + chunk.len() > LIMIT {
            return Err(TOO_LARGE);
        }
        data.extend_from_slice(&chunk);
    }
    Ok((html, String::from_utf8_lossy(&data).into_owned()))
}

fn markdown(raw: &str) -> Result<String, &'static str> {
    let converter = HtmlToMarkdown::builder()
        .options(Options {
            nesting_depth_limit: NestingDepthLimit::Error(128),
            ..Default::default()
        })
        .skip_tags(vec!["script", "style", "noscript"])
        .build();
    let doc = converter
        .convert(raw)
        .map_err(|_| "Cannot convert HTML into Markdown")?;
    if doc.len() > LIMIT {
        return Err(TOO_LARGE);
    }
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_redirect_must_be_public_and_have_no_credentials() {
        let base = target(Url::parse("https://example.org/a/b").unwrap()).unwrap();
        assert_eq!(
            redirect(&base, "../page").unwrap().as_str(),
            "https://example.org/page"
        );
        for bad in [
            "http://localhost",
            "//127.0.0.1/",
            "http://10.1.1.1",
            "http://[::1]/",
            "http://private.local./",
            "https://a.localhost/",
            "https://u:p@example.org",
            "file:///etc/hosts",
            "data:text/plain,hi",
        ] {
            assert!(redirect(&base, bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn markdown_keeps_links_and_code_but_skips_non_visible_elements() {
        let output=markdown("<h1>报告</h1><script>secret()</script><style>hidden</style><noscript>ignored</noscript><a href='/more'>详情</a><pre><code>sample</code></pre>").unwrap();
        assert!(output.starts_with("# 报告"));
        assert!(output.contains("[详情](/more)") && output.contains("```"));
        for excluded in ["secret", "hidden", "ignored"] {
            assert!(!output.contains(excluded));
        }
    }
    #[tokio::test]
    async fn limits_apply_even_if_the_upstream_omits_content_length() {
        let chunks =
            futures_util::stream::iter([Ok::<_, std::io::Error>(vec![0; LIMIT]), Ok(vec![1])]);
        let response = axum::http::Response::new(reqwest::Body::wrap_stream(chunks));
        assert_eq!(read(response.into()).await.unwrap_err(), TOO_LARGE);
    }
}
