//! Browsers don't expose a cross-origin frame's load failure to its parent.
//! Check only public HTTPS response headers. Never proxy content or cookies.
use crate::{AppState, Error, auth, plugins::network};
use axum::{Json, extract::State, http::HeaderMap};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{sync::Semaphore, time::timeout};
use url::Url;

static PROBES: Semaphore = Semaphore::const_new(12);

#[derive(Deserialize)]
pub(super) struct Preview {
    url: String,
}

pub(super) async fn policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<Preview>,
) -> Result<Json<Value>, Error> {
    auth::user(&state, &headers).await?;
    let result = timeout(Duration::from_secs(4), check(&input.url)).await;
    Ok(Json(json!({ "embeddable": result.ok().flatten() })))
}

fn target(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.port().is_none()
        && url.domain()?.trim_end_matches('.').contains('.')
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

async fn check(raw: &str) -> Option<bool> {
    let url = target(raw)?;
    let _permit = PROBES.try_acquire().ok()?;
    // Validates and pins public addresses, with redirects and proxies disabled.
    let response = network::client(&url, false)
        .await
        .ok()?
        .head(url)
        .send()
        .await
        .ok()?;
    if restricted(response.headers()) {
        return Some(false);
    }
    response.status().is_success().then_some(true)
}

fn restricted(headers: &HeaderMap) -> bool {
    let values = |header: &'static str| {
        headers
            .get_all(header)
            .iter()
            .filter_map(|s| s.to_str().ok())
    };
    values("x-frame-options").any(|value| {
        value.split(',').any(|rule| {
            let rule = rule.trim();
            rule.eq_ignore_ascii_case("deny") || rule.eq_ignore_ascii_case("sameorigin")
        })
    }) || values("content-security-policy").any(|value| {
        value.split([';', ',']).any(|directive| {
            let mut words = directive.split_ascii_whitespace();
            words
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("frame-ancestors"))
                && !words.any(|source| source == "*")
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_https_domain_candidates_without_credentials_or_query() {
        for url in [
            "file:///tmp/a",
            "https://localhost/",
            "https://127.0.0.1",
            "https://[::1]/",
            "https://user:pass@example.com/",
            "http://example.com/",
            "https://example.com:8888/",
            "https://example.com/?token=abc",
            "https://example.com/#credentials",
        ] {
            assert!(target(url).is_none());
        }
        assert!(target("https://example.com/docs/").is_some());
    }

    #[test]
    fn honors_frame_denials_without_confusing_frame_src_or_report_only() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "content-security-policy",
            "frame-src 'self'; frame-ancestors *".parse().unwrap(),
        );
        headers.insert(
            "content-security-policy-report-only",
            "frame-ancestors 'none'".parse().unwrap(),
        );
        assert!(!restricted(&headers));
        headers.insert("x-frame-options", "SAMEORIGIN".parse().unwrap());
        assert!(restricted(&headers));
        headers.insert("x-frame-options", "deny".parse().unwrap());
        assert!(restricted(&headers));
        headers.remove("x-frame-options");
        headers.append(
            "content-security-policy",
            "default-src 'self'; frame-ancestors 'none'"
                .parse()
                .unwrap(),
        );
        assert!(restricted(&headers));
    }
}
