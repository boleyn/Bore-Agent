use super::*;
use axum::extract::Path;

pub async fn page(
    State(s): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(view): Json<Value>,
) -> Result<Response, Error> {
    let key = env::var("BORE_VIEW_TOKEN").unwrap_or_default();
    let actual = headers
        .get("x-bore-page")
        .map(|v| v.as_bytes())
        .unwrap_or_default();
    if key.len() < 32 || !bool::from(key.as_bytes().ct_eq(actual)) {
        return Err(Error::unauthorized());
    }
    match name.as_str() {
        "account" | "models" | "usage" => {
            let result = match auth::user(&s, &headers).await {
                Err(e) if e.0 == StatusCode::UNAUTHORIZED => {
                    let url = view["resolvedUrl"].as_str().unwrap_or("/");
                    let query = url::form_urlencoded::Serializer::new(String::new())
                        .append_pair("lastRoute", url)
                        .finish();
                    json!({"redirect":{"destination":format!("/login?{query}"),"permanent":false}})
                }
                Err(e) => return Err(e),
                Ok(_) if name == "usage" => {
                    json!({"redirect":{"destination":"/models?tab=usage","permanent":false}})
                }
                Ok(_) => json!({"props":{}}),
            };
            Ok(Json(result).into_response())
        }
        "home" | "project" | "preview" | "slug" | "edit" | "analytics" => {
            let mut req = s
                .proxy
                .post(format!("http://127.0.0.1:3002/_bore/view/{name}"))
                .header("x-bore-internal", &*s.internal)
                .json(&view);
            if let Some(cookie) = headers.get("cookie") {
                req = req.header("cookie", cookie)
            }
            Ok(gateway::stream(
                req.timeout(Duration::from_secs(90)).send().await?,
            ))
        }
        _ => Err(Error::missing()),
    }
}
