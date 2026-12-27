mod cli;
use super::*;
use axum::{http::header::SET_COOKIE, routing::patch};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use mongodb::{
    Collection, IndexModel,
    bson::{DateTime, oid::ObjectId},
    options::IndexOptions,
};
use serde::{Deserialize, Serialize};

const AVATAR: &str = "/icons/defaultAvatar.svg";
const TTL: i64 = 604800;
pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(cli::routes())
        .route("/api/auth/register", post(register))
        .route("/api/auth/login", post(login))
        .route("/api/auth/me", get(me))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/change-password", post(change_password))
        .route("/api/auth/profile", patch(profile))
        .route("/api/auth/primary-model", patch(primary_model))
        .route("/api/auth/feishu/config", get(feishu_config))
        .route("/api/auth/feishu/authorize", get(feishu_authorize))
        .route("/api/auth/feishu/login", post(feishu_login))
}
pub async fn ensure_indexes(db: &Database) -> anyhow::Result<()> {
    for (name, key) in [("users", "username"), ("projects", "token")] {
        let index = IndexModel::builder()
            .keys(doc! {(key):1})
            .options(IndexOptions::builder().unique(true).build())
            .build();
        db.collection::<Document>(name).create_index(index).await?;
    }
    cli::ensure_indexes(db).await?;
    Ok(())
}
pub fn users(s: &AppState) -> Collection<Document> {
    s.db.collection("users")
}
#[derive(Serialize, Deserialize)]
struct Claims {
    sub: String,
    username: String,
    iat: i64,
    exp: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    cli_epoch: String,
}
fn issue(key: &str, uid: String, username: String, cli_epoch: &str) -> Result<String, Error> {
    let now = chrono::Utc::now().timestamp();
    let claims = Claims {
        sub: uid,
        username,
        iat: now,
        exp: now + TTL,
        cli_epoch: cli_epoch.to_owned(),
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(key.as_bytes()),
    )
    .map_err(Error::internal)
}
fn claims(key: &str, headers: &HeaderMap) -> Result<Claims, Error> {
    let header = |n: &str| headers.get(n).and_then(|v| v.to_str().ok());
    let token = header("authorization")
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .or_else(|| header("x-auth-token"))
        .or_else(|| header("token"))
        .or_else(|| {
            header("cookie").and_then(|s| {
                s.split(';')
                    .find_map(|cookie| cookie.trim().strip_prefix("auth_token="))
            })
        })
        .ok_or_else(Error::unauthorized)?;
    let mut validation = Validation::new(Algorithm::HS256);
    validation.leeway = 0;
    decode::<Claims>(
        token,
        &DecodingKey::from_secret(key.as_bytes()),
        &validation,
    )
    .map(|v| v.claims)
    .map_err(|_| Error::unauthorized())
}
pub async fn by_id(s: &AppState, uid: &str) -> Result<Document, Error> {
    let key = ObjectId::parse_str(uid).map_err(|_| Error::unauthorized())?;
    users(s)
        .find_one(doc! {"_id":key})
        .await?
        .ok_or_else(Error::unauthorized)
}
pub async fn user(s: &AppState, h: &HeaderMap) -> Result<Document, Error> {
    by_id(s, &claims(&s.secret, h)?.sub).await
}
fn view(d: &Document) -> Result<Value, Error> {
    let name = d.get_str("username").map_err(Error::internal)?;
    let avatar = d
        .get_str("avatar")
        .ok()
        .filter(|s| !s.is_empty() && !s.starts_with("data:"))
        .unwrap_or(AVATAR);
    let mut out = json!({"id":id(d)?,"username":name,"displayName":d.get_str("displayName").unwrap_or(name),
 "avatar":avatar,"provider":d.get_str("provider").unwrap_or("password")});
    for k in ["primaryModel", "contact"] {
        if let Ok(value) = d.get_str(k) {
            out[k] = json!(value)
        }
    }
    Ok(out)
}
fn cookie(result: Value, token: &str) -> Response {
    let secure = match env::var("AUTH_COOKIE_SECURE").as_deref() {
        Ok("false") => false,
        Ok("true") => true,
        _ => env::var("NODE_ENV").as_deref() == Ok("production"),
    };
    let cookie = format!(
        "auth_token={token}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax{}",
        if token.is_empty() { 0 } else { TTL },
        if secure { "; Secure" } else { "" }
    );
    ([(SET_COOKIE, cookie)], Json(result)).into_response()
}
async fn authenticated(s: &AppState, d: Document) -> Result<Response, Error> {
    let uid = id(&d)?;
    let token = issue(
        &s.secret,
        uid.clone(),
        d.get_str("username").map_err(Error::internal)?.into(),
        cli::epoch(&d),
    )?;
    let host = cloud::warm(s, &uid).await;
    Ok(cookie(
        json!({"user":view(&d)?,"token":token,"host":host}),
        &token,
    ))
}
async fn create(s: &AppState, mut d: Document) -> Result<Response, Error> {
    let now = DateTime::now();
    d.insert("updatedAt", now);
    d.insert("createdAt", now);
    match users(s).insert_one(&d).await {
        Ok(res) => {
            d.insert("_id", res.inserted_id);
            authenticated(s, d).await
        }
        Err(e) if e.to_string().contains("E11000") => {
            Err(Error::new(StatusCode::CONFLICT, "账号已存在"))
        }
        Err(e) => Err(e.into()),
    }
}
async fn hash(password: &str) -> Result<String, Error> {
    if password.chars().count() < 6 || password.len() > 72 {
        return Err(Error::bad("密码至少 6 位，最长 72 字节"));
    }
    let owned = password.to_owned();
    tokio::task::spawn_blocking(move || bcrypt::hash(owned, 10))
        .await
        .map_err(Error::internal)?
        .map_err(Error::internal)
}
async fn verify(d: &Document, p: &str) -> Result<(), Error> {
    let password = p.to_owned();
    let hash = d.get_str("passwordHash").unwrap_or_default().to_owned();
    let correct =
        tokio::task::spawn_blocking(move || bcrypt::verify(password, &hash).unwrap_or(false))
            .await
            .map_err(Error::internal)?;
    if !correct || d.get_str("provider") == Ok("feishu") {
        return Err(Error::new(StatusCode::UNAUTHORIZED, "账号或密码错误"));
    }
    Ok(())
}
async fn register(State(s): State<AppState>, Json(b): Json<Value>) -> Result<Response, Error> {
    let name = param(&b, "username")?;
    if !(3..=200).contains(&name.chars().count()) {
        return Err(Error::bad("用户名长度应为 3 至 200 位"));
    }
    let mut d = doc! {"username":name,"displayName":name,"avatar":AVATAR,"provider":"password","passwordHash":hash(param(&b,"password")?).await?};
    if let Some(contact) = b["contact"].as_str() {
        d.insert("contact", contact);
    }
    create(&s, d).await
}
async fn login(State(s): State<AppState>, Json(b): Json<Value>) -> Result<Response, Error> {
    let d = users(&s)
        .find_one(doc! {"username":param(&b,"username")?})
        .await?
        .ok_or_else(|| Error::new(StatusCode::UNAUTHORIZED, "账号或密码错误"))?;
    verify(&d, param(&b, "password")?).await?;
    authenticated(&s, d).await
}
async fn me(State(s): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, Error> {
    Ok(Json(json!({"user":view(&user(&s,&headers).await?)?})))
}
async fn logout(State(s): State<AppState>, h: HeaderMap) -> Response {
    if let Ok(c) = claims(&s.secret, &h) {
        let _ = tokio::time::timeout(
            Duration::from_secs(3),
            cloud::control(&s, &c.sub, "release"),
        )
        .await;
    }
    cookie(json!({"ok":true}), "")
}
async fn update(s: &AppState, mut d: Document, mut fields: Document) -> Result<Document, Error> {
    fields.insert("updatedAt", DateTime::now());
    let filter = doc! {"_id":d.get_object_id("_id").map_err(Error::internal)?};
    let result = users(s).update_one(filter, doc! {"$set":&fields}).await?;
    if result.matched_count != 1 {
        return Err(Error::unauthorized());
    }
    d.extend(fields);
    Ok(d)
}
async fn primary_model(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let d = user(&s, &h).await?;
    let m = param(&body, "primaryModel")?.trim();
    if m.chars().count() > 200 {
        return Err(Error::bad("模型名称过长"));
    }
    update(&s, d, doc! {"primaryModel":m}).await?;
    Ok(Json(json!({"success":true,"primaryModel":m})))
}
async fn profile(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let d = user(&s, &h).await?;
    let display = param(&body, "displayName")?.trim();
    if display.chars().count() > 40 {
        return Err(Error::bad("名称最多 40 个字符"));
    }
    let a = body["avatar"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(AVATAR);
    if a.len() > 4096
        || !(a.starts_with('/') && !a.starts_with("//")
            || url::Url::parse(a).is_ok_and(|u| matches!(u.scheme(), "http" | "https")))
    {
        return Err(Error::bad("头像地址无效"));
    }
    let d = update(&s, d, doc! {"displayName":display,"avatar":a}).await?;
    Ok(Json(json!({"success":true,"user":view(&d)?})))
}
async fn change_password(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Error> {
    let d = user(&s, &h).await?;
    verify(&d, param(&body, "oldPassword")?).await?;
    let next = hash(param(&body, "newPassword")?).await?;
    // One user write invalidates issued CLI credentials, in-flight approvals
    // and the authority of old browser tokens to approve another login.
    update(
        &s,
        d,
        doc! {"passwordHash":next, "cliEpoch":uuid::Uuid::new_v4().to_string()},
    )
    .await?;
    Ok(Json(json!({"success":true})))
}
fn setting(name: &str) -> String {
    env::var(name).unwrap_or_default().trim().into()
}
async fn feishu_config() -> Json<Value> {
    let id = setting("FEISHU_APP_ID");
    let uri = setting("FEISHU_REDIRECT_URI");
    Json(json!({"enabled":!id.is_empty()&&!uri.is_empty(),"appId":id,"redirectUri":uri}))
}
fn callback(route: &str) -> Result<url::Url, Error> {
    let mut u = url::Url::parse(&setting("FEISHU_REDIRECT_URI"))
        .map_err(|_| Error::bad("飞书登录未配置"))?;
    let r = if route.starts_with('/') && !route.starts_with("//") && !route.contains('\\') {
        route
    } else {
        "/"
    };
    u.query_pairs_mut().append_pair("returnTo", r);
    Ok(u)
}
async fn feishu_authorize(
    axum::extract::Query(q): axum::extract::Query<Value>,
) -> Result<Response, Error> {
    let cb = callback(
        q["lastRoute"]
            .as_str()
            .or(q["returnTo"].as_str())
            .unwrap_or("/"),
    )?;
    let qr = q["format"] == "qr";
    let mut url = url::Url::parse(if qr {
        "https://passport.feishu.cn/suite/passport/oauth/authorize"
    } else {
        "https://accounts.feishu.cn/open-apis/authen/v1/authorize"
    })
    .unwrap();
    let nonce = uuid::Uuid::new_v4().to_string();
    url.query_pairs_mut()
        .append_pair("client_id", &setting("FEISHU_APP_ID"))
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", cb.as_str())
        .append_pair("state", &nonce);
    let state_cookie = format!("bore_feishu={nonce}; HttpOnly; Path=/; Max-Age=600; SameSite=Lax");
    if qr {
        return Ok((
            [(SET_COOKIE, state_cookie)],
            Json(json!({"url":url.as_str()})),
        )
            .into_response());
    }
    Ok((
        [(SET_COOKIE, state_cookie)],
        axum::response::Redirect::temporary(url.as_str()),
    )
        .into_response())
}
async fn feishu_login(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Response, Error> {
    let code = param(&b, "code")?;
    let expected = headers
        .get("cookie")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| {
            h.split(';')
                .find_map(|v| v.trim().strip_prefix("bore_feishu="))
        })
        .filter(|x| !x.is_empty())
        .ok_or_else(|| Error::bad("飞书登录状态已过期"))?;
    if b["state"] != expected {
        return Err(Error::bad("飞书登录状态已过期"));
    }
    let id = setting("FEISHU_APP_ID");
    let secret = setting("FEISHU_APP_SECRET");
    if id.is_empty() || secret.is_empty() {
        return Err(Error::bad("未配置飞书登录参数"));
    }
    let cb = callback(b["returnTo"].as_str().unwrap_or("/"))?;
    let result=s.http.post("https://open.feishu.cn/open-apis/authen/v2/oauth/token").timeout(Duration::from_secs(15))
 .json(&json!({"grant_type":"authorization_code","client_id":id,"client_secret":secret,"code":code,"redirect_uri":cb.as_str()})).send().await?.json::<Value>().await?;
    let token = result["access_token"]
        .as_str()
        .ok_or_else(Error::unauthorized)?;
    let info = s
        .http
        .get("https://open.feishu.cn/open-apis/authen/v1/user_info")
        .bearer_auth(token)
        .timeout(Duration::from_secs(15))
        .send()
        .await?
        .json::<Value>()
        .await?;
    let data = &info["data"];
    let open = param(data, "open_id")?;
    let union = data["union_id"].as_str().unwrap_or("");
    let mut ids = vec![doc! {"feishuOpenId":open}];
    if !union.is_empty() {
        ids.push(doc! {"feishuUnionId":union})
    }
    if let Some(d) = users(&s).find_one(doc! {"$or":ids}).await? {
        return authenticated(&s, d).await;
    }
    let phone: String = data["mobile"]
        .as_str()
        .unwrap_or("")
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    let email = data["email"]
        .as_str()
        .filter(|e| !e.is_empty())
        .or(data["enterprise_email"].as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let username = if phone.len() >= 11 {
        &phone[phone.len() - 11..]
    } else {
        email.as_str()
    };
    if username.is_empty() {
        return Err(Error::bad("飞书账号缺少手机号或邮箱"));
    }
    let d = doc! {"username":username,"provider":"feishu","displayName":data["name"].as_str().unwrap_or(username),
    "contact":username,"avatar":data["avatar_url"].as_str().unwrap_or(AVATAR),"feishuEmail":email.clone(),"feishuOpenId":open,"feishuUnionId":union};
    create(&s, d).await
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_compatibility() {
        let key = "test-secret";
        let token = issue(key, ObjectId::new().to_hex(), "plain".into(), "").unwrap();
        for (name, value) in [
            ("cookie", format!("other=1; auth_token={token}")),
            ("authorization", format!("Bearer {token}")),
            ("x-auth-token", token),
        ] {
            let mut h = HeaderMap::new();
            h.insert(name, value.parse().unwrap());
            assert_eq!(claims(key, &h).unwrap().username, "plain");
            assert!(claims("other", &h).is_err());
        }
    }
}
