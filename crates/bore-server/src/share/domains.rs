use super::*;
use axum::http::Method;
use hickory_resolver::{TokioResolver, proto::rr::RData};
use mongodb::{IndexModel, options::IndexOptions};
use tokio::time::{Duration, timeout};
use url::Host;

fn hostname(input: &str) -> Result<String, Error> {
    let input = input.trim();
    if input.is_empty()
        || input
            .chars()
            .any(|c| c.is_whitespace() || "/:?#@%\\".contains(c))
    {
        return Err(Error::bad(
            "只需输入域名，例如 www.example.com，请去掉协议、端口和路径。",
        ));
    }
    let invalid = || Error::bad("请输入完整域名，例如 www.example.com。");
    let Ok(Host::Domain(host)) = Host::parse(input) else {
        return Err(invalid());
    };
    let host = host.strip_suffix('.').unwrap_or(&host);
    let (_, tld) = host.rsplit_once('.').ok_or_else(invalid)?;
    if host.len() > 253
        || tld.len() < 2
        || !(tld.starts_with("xn--") || tld.bytes().all(|c| c.is_ascii_lowercase()))
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return Err(invalid());
    }
    Ok(host.to_owned())
}

async fn filter(site: &Site) -> Result<Document, Error> {
    let ids = site
        .collection("share_links")
        .distinct("shareId", site.publications())
        .await?;
    Ok(doc! {"shareId":{"$in":ids}})
}

pub(super) async fn list(site: Site) -> Result<Json<Vec<Document>>, Error> {
    let records = site.collection("site_domains").aggregate(vec![
        doc!{"$match":filter(&site).await?},
        doc!{"$sort":{"verified":-1,"_id":1}},
        doc!{"$group":{"_id":"$host","challenge":{"$first":"$challenge"},"verified":{"$first":"$verified"}}},
        doc!{"$project":{"_id":0,"host":"$_id","challenge":1,"verified":1}},
        doc!{"$sort":{"host":1}}
    ]).await?.try_collect().await?;
    Ok(Json(records))
}

pub(super) async fn change(
    site: Site,
    method: Method,
    Json(body): Json<Value>,
) -> Result<StatusCode, Error> {
    let host = hostname(body["host"].as_str().unwrap_or_default())?;
    let domains = site.collection("site_domains");
    let mut matching = filter(&site).await?;
    matching.insert("host", &host);
    match method {
        Method::DELETE => {
            domains.delete_many(matching).await?;
        }
        Method::POST => {
            if domains
                .find_one(matching)
                .projection(doc! {"_id":1})
                .await?
                .is_none()
            {
                let key = json!([site.owner, site.project, host]).to_string();
                let challenge = hex::encode(rand::random::<[u8; 24]>());
                let record =
                    doc! {"shareId":site.link,"host":host,"challenge":challenge,"verified":false};
                domains
                    .update_one(doc! {"_id":key}, doc! {"$setOnInsert":record})
                    .upsert(true)
                    .await?;
            }
        }
        Method::PATCH => {
            let record = domains
                .find_one(matching)
                .sort(doc! {"verified":-1,"_id":1})
                .await?
                .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "找不到域名"))?;
            let challenge = record.get_str("challenge").map_err(Error::internal)?;
            verify(&host, challenge).await?;
            let options = IndexOptions::builder()
                .unique(true)
                .partial_filter_expression(doc! {"verified":true})
                .build();
            domains
                .create_index(
                    IndexModel::builder()
                        .keys(doc! {"host":1})
                        .options(options)
                        .build(),
                )
                .await?;
            // A concurrent delete and re-add issues a new challenge.
            let key = record.get("_id").ok_or_else(missing)?;
            let updated = domains
                .update_one(
                    doc! {"_id":key,"challenge":challenge},
                    doc! {"$set":{"verified":true}},
                )
                .await
                .map_err(|e| write_error(e, "此域名已绑定其他站点。"))?;
            if updated.matched_count == 0 {
                return Err(Error::new(StatusCode::CONFLICT, "域名已变化，请重新验证。"));
            }
        }
        _ => return Err(Error::new(StatusCode::METHOD_NOT_ALLOWED, "不支持此操作")),
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn verify(host: &str, challenge: &str) -> Result<(), Error> {
    let unavailable = || {
        Error::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "DNS 查询暂时失败，请稍后重新验证。",
        )
    };
    let resolver = TokioResolver::builder_tokio()
        .and_then(|builder| builder.build())
        .map_err(|_| unavailable())?;
    // Use a fully qualified name so local resolver search suffixes cannot
    // satisfy a challenge for a different domain.
    let lookup = timeout(
        Duration::from_secs(10),
        resolver.txt_lookup(format!("_bore-site.{host}.")),
    )
    .await
    .map_err(|_| unavailable())?
    .map_err(|e| {
        if e.is_no_records_found() {
            Error::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "尚未查到 TXT 记录。如果刚刚添加，请等待 DNS 更新后再验证。",
            )
        } else {
            unavailable()
        }
    })?;
    if !lookup
        .answers()
        .iter()
        .any(|answer| matches_challenge(&answer.data, challenge))
    {
        return Err(Error::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "已查到 TXT 记录，但记录值不匹配。请核对验证值后重试。",
        ));
    }
    Ok(())
}

fn matches_challenge(data: &RData, challenge: &str) -> bool {
    matches!(data, RData::TXT(txt) if txt.txt_data.concat() == challenge.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_resolver::proto::rr::rdata::TXT;

    #[test]
    fn validates_host_labels_and_idna() {
        assert_eq!(hostname("  EXAMPLE.com. ").unwrap(), "example.com");
        assert_eq!(hostname("bücher.de").unwrap(), "xn--bcher-kva.de");
        for raw in [
            "localhost",
            "127.0.0.1",
            "[::1]",
            "https://example.com",
            "example.com/",
            "example.com:443",
            "u@example.com",
            "%78.com",
            "-x.de",
            "a..de",
            "a.de..",
            "a.c",
            "a.b1",
            "a b.de",
            "*.example.com",
        ] {
            assert!(hostname(raw).is_err(), "{raw}");
        }
        assert!(hostname(&format!("{}.example", "x".repeat(64))).is_err());
    }

    #[test]
    fn txt_fragments_are_joined_within_a_single_record() {
        let txt = RData::TXT(TXT::try_new(["abc", "def"].into_iter().map(str::as_bytes)).unwrap());
        assert!(matches_challenge(&txt, "abcdef"));
        assert!(!matches_challenge(&txt, "abc"));
    }
}
