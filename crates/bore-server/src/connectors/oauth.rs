use super::*;
use axum::response::Redirect;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use ring::aead::{self, Aad, LessSafeKey, Nonce, Tag, UnboundKey};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::Url;

const RENAME: &str = "https://www.googleapis.com/auth/drive.metadata";

fn hex_id(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Connector {
    fn aad(&self, owner: &str) -> String {
        if self.provider == Google {
            owner.into()
        } else {
            format!("{}:{owner}", self.provider.name())
        }
    }

    fn token_key(&self) -> Result<LessSafeKey, Error> {
        let key = self
            .key
            .as_ref()
            .ok_or_else(|| self.provider.unavailable())?;
        UnboundKey::new(&aead::AES_256_GCM, key)
            .map(LessSafeKey::new)
            .map_err(Error::internal)
    }

    // Keep the persisted Node envelope: base64(12-byte nonce || 16-byte tag || ciphertext).
    pub(super) fn seal(&self, owner: &str, refresh: &str) -> Result<String, Error> {
        let iv = rand::random::<[u8; 12]>();
        let mut ciphertext = refresh.as_bytes().to_vec();
        let tag = self
            .token_key()?
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(iv),
                Aad::from(self.aad(owner)),
                &mut ciphertext,
            )
            .map_err(Error::internal)?;
        Ok(STANDARD.encode([iv.as_slice(), tag.as_ref(), &ciphertext].concat()))
    }

    pub(super) fn open(&self, owner: &str, token: &str) -> Result<String, Error> {
        let bad = |_| self.provider.unavailable();
        let mut bytes = STANDARD
            .decode(token)
            .map_err(|_| self.provider.unavailable())?;
        if bytes.len() <= 28 {
            return Err(self.provider.unavailable());
        }
        let (prefix, ciphertext) = bytes.split_at_mut(28);
        let plain = self
            .token_key()?
            .open_in_place_separate_tag(
                Nonce::try_assume_unique_for_key(&prefix[..12]).map_err(bad)?,
                Aad::from(self.aad(owner)),
                Tag::try_from(&prefix[12..]).map_err(bad)?,
                ciphertext,
                0..,
            )
            .map_err(bad)?;
        String::from_utf8(plain.to_vec()).map_err(|_| self.provider.unavailable())
    }

    fn verifier(&self, owner: &str, state: &str) -> Result<String, Error> {
        let key = self
            .key
            .as_ref()
            .ok_or_else(|| self.provider.unavailable())?;
        let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(Error::internal)?;
        mac.update(format!("sharepoint-pkce:{owner}:{state}").as_bytes());
        Ok(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
    }

    fn cookie(&self, value: &str, age: i32) -> String {
        let provider = self.provider.name();
        let secure = if self.redirect.starts_with("https:") {
            "; Secure"
        } else {
            ""
        };
        format!(
            "library_{provider}_state={value}; Max-Age={age}; Path=/api/library/connectors/{provider}; HttpOnly; SameSite=Lax{secure}"
        )
    }

    pub(super) fn authorize(&self, owner: &str, body: &Value) -> Reply {
        let (endpoint, scope) = match self.provider {
            Google => (
                "https://accounts.google.com/o/oauth2/v2/auth",
                "https://www.googleapis.com/auth/drive.readonly",
            ),
            Dropbox => (
                "https://www.dropbox.com/oauth2/authorize",
                "files.metadata.read files.content.read",
            ),
            Box => (
                "https://account.box.com/api/oauth2/authorize",
                "root_readonly",
            ),
            SharePoint => (
                "https://login.microsoftonline.com/organizations/oauth2/v2.0/authorize",
                "offline_access https://graph.microsoft.com/Files.Read.All",
            ),
        };
        let mut state = hex::encode(rand::random::<[u8; 32]>());
        if self.provider == Google
            && let Some(site) = body.get("siteId")
        {
            let site = site
                .as_str()
                .filter(|v| hex_id(v, 24))
                .ok_or_else(|| Error::bad("无效的站点"))?;
            state.push('.');
            state.push_str(site);
        } else if body["returnTo"] == "plugins" {
            state.push_str(".plugins");
        }
        let scope = if self.provider == Google && body["allowRename"] == true {
            format!("{scope} {RENAME}")
        } else {
            scope.into()
        };
        let mut url = Url::parse(endpoint).map_err(Error::internal)?;
        url.query_pairs_mut()
            .append_pair("client_id", &self.client_id)
            .append_pair("redirect_uri", &self.redirect)
            .append_pair("response_type", "code")
            .append_pair("scope", &scope)
            .append_pair("state", &state);
        match self.provider {
            Google => {
                url.query_pairs_mut()
                    .append_pair("access_type", "offline")
                    .append_pair("prompt", "consent");
            }
            Dropbox => {
                url.query_pairs_mut()
                    .append_pair("token_access_type", "offline");
            }
            SharePoint => {
                let challenge =
                    URL_SAFE_NO_PAD.encode(Sha256::digest(self.verifier(owner, &state)?));
                url.query_pairs_mut()
                    .append_pair("code_challenge_method", "S256")
                    .append_pair("code_challenge", &challenge);
            }
            Box => {}
        }
        let cookie = self.cookie(&format!("{owner}.{state}"), 600);
        Ok((
            [(header::SET_COOKIE, cookie)],
            Json(json!({"url":url.as_str()})),
        )
            .into_response())
    }

    async fn tokens(&self, s: &AppState, fields: &[(&str, &str)]) -> Result<Value, Error> {
        let mut data = vec![
            ("client_id", self.client_id.as_str()),
            ("client_secret", self.secret.as_str()),
        ];
        data.extend_from_slice(fields);
        let response = s
            .http
            .post(&self.token_url)
            .form(&data)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|_| self.provider.unavailable())?;
        if !response.status().is_success() {
            return Ok(Value::Null);
        }
        response
            .json()
            .await
            .map_err(|_| self.provider.unavailable())
    }

    async fn connect(
        &self,
        s: &AppState,
        owner: &str,
        state: &str,
        code: &str,
    ) -> Result<(), Error> {
        let mut fields = vec![
            ("code", code),
            ("grant_type", "authorization_code"),
            ("redirect_uri", &self.redirect),
        ];
        let verifier;
        if self.provider == SharePoint {
            verifier = self.verifier(owner, state)?;
            fields.push(("code_verifier", &verifier));
        }
        let tokens = self.tokens(s, &fields).await?;
        let refresh = tokens["refresh_token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| self.provider.unavailable())?;
        let can_rename = self.provider == Google
            && tokens["scope"]
                .as_str()
                .is_some_and(|v| v.split_whitespace().any(|scope| scope == RENAME));
        self.provider.collection(s).update_one(doc!{"_id":owner},
            doc!{"$set":{"token":self.seal(owner,refresh)?,"canRename":can_rename},"$unset":{"refreshingUntil":""}})
            .upsert(true).await?;
        Ok(())
    }

    fn callback_target(&self, owner: &str, headers: &HeaderMap, state: &str) -> Option<String> {
        let provider = self.provider.name();
        let name = format!("library_{provider}_state=");
        let saved = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|s| s.to_str().ok())
            .flat_map(|s| s.split(';'))
            .find_map(|pair| pair.trim().strip_prefix(&name))?;
        if !bool::from(
            saved
                .as_bytes()
                .ct_eq(format!("{owner}.{state}").as_bytes()),
        ) {
            return None;
        }
        let (nonce, suffix) = state.split_once('.').unwrap_or((state, ""));
        if !hex_id(nonce, 64) {
            return None;
        }
        match suffix {
            "" => Some(self.library_target()),
            "plugins" => Some(format!("/plugins?connector={provider}&connection=")),
            site if self.provider == Google && hex_id(site, 24) => {
                Some(format!("/share/preview/{site}?libraryConnectors="))
            }
            _ => None,
        }
    }
    fn library_target(&self) -> String {
        let provider = if self.provider == Google {
            String::new()
        } else {
            format!("{}-", self.provider.name())
        };
        format!("/?view=library&libraryConnectors={provider}")
    }

    async fn refresh(
        &self,
        s: &AppState,
        owner: &str,
        lock: &Document,
        row: &Document,
    ) -> Result<String, Error> {
        let unavailable = || self.provider.unavailable();
        let refresh = self.open(owner, row.get_str("token").map_err(|_| unavailable())?)?;
        let tokens = self
            .tokens(
                s,
                &[("grant_type", "refresh_token"), ("refresh_token", &refresh)],
            )
            .await?;
        let rotated = tokens["refresh_token"].as_str().filter(|v| !v.is_empty());
        let access = tokens["access_token"]
            .as_str()
            .filter(|v| !v.is_empty() && (self.provider != Box || rotated.is_some()))
            .ok_or_else(|| {
                Error::new(
                    StatusCode::BAD_GATEWAY,
                    match self.provider {
                        Google => "Google Drive 授权不可用，请重新连接",
                        Box => "Box 授权刷新失败，请重新连接。",
                        Dropbox => "无法读取 Dropbox 授权，请重新连接。",
                        SharePoint => "SharePoint 授权已不可用，请重新连接。",
                    },
                )
            })?;
        if matches!(self.provider, Box | SharePoint)
            && let Some(new) = rotated
        {
            let result = self
                .provider
                .collection(s)
                .update_one(
                    lock.clone(),
                    doc! {
                        "$set":{"token":self.seal(owner,new)?},"$unset":{"refreshingUntil":""}
                    },
                )
                .await?;
            if result.matched_count == 0 {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    if self.provider == Box {
                        "Box 连接已更改，请重试。"
                    } else {
                        "SharePoint 连接已更改，请重试。"
                    },
                ));
            }
        }
        Ok(access.into())
    }

    pub(super) async fn access(
        &self,
        s: &AppState,
        owner: &str,
        rename: bool,
        empty_search: bool,
    ) -> Result<Access, Error> {
        let connections = self.provider.collection(s);
        let filter = doc! {"_id":owner};
        let mut lock = filter.clone();
        let current = if self.provider == Box {
            // Box refresh tokens are single use; a dropped request must not cancel rotation.
            let now = DateTime::now();
            let lease = DateTime::from_millis(now.timestamp_millis() + 45_000);
            lock.insert("refreshingUntil", lease);
            connections.find_one_and_update(
                doc!{"_id":owner,"$or":[{"refreshingUntil":{"$exists":false}},{"refreshingUntil":{"$lte":now}}]},
                doc!{"$set":{"refreshingUntil":lease}},
            ).return_document(ReturnDocument::After).await?
        } else {
            connections.find_one(filter.clone()).await?
        };
        let Some(row) = current else {
            let message = match self.provider {
                Google => "请先连接 Google Drive",
                Dropbox => "请先连接 Dropbox。",
                SharePoint => "请先连接 SharePoint。",
                Box if connections
                    .find_one(filter)
                    .projection(doc! {"_id":1})
                    .await?
                    .is_some() =>
                {
                    "Box 正在刷新连接，请重试。"
                }
                Box => "请先连接 Box。",
            };
            return Err(Error::new(StatusCode::CONFLICT, message));
        };
        if self.provider == Google && rename && row.get_bool("canRename") != Ok(true) {
            return Ok(Access::NeedsRenameScope);
        }
        if self.provider == SharePoint && empty_search {
            return Ok(Access::Empty);
        }
        lock.insert("token", row.get_str("token").unwrap_or_default());
        let result = self.refresh(s, owner, &lock, &row).await;
        if self.provider == Box && result.is_err() {
            connections
                .update_one(lock, doc! {"$unset":{"refreshingUntil":""}})
                .await?;
        }
        result.map(Access::Token)
    }
}

pub(super) enum Access {
    Token(String),
    NeedsRenameScope,
    Empty,
}

pub(super) async fn handle(
    State(s): State<AppState>,
    Extension(connector): Extension<Arc<Connector>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Reply {
    let owner = id(&auth::user(&s, &headers).await?)?;
    let query = params(&uri)?;
    let configured = connector.configured();
    if method == Method::GET && query.get("status").is_some_and(|v| v == "1") {
        let connected = connector
            .provider
            .collection(&s)
            .find_one(doc! {"_id":&owner})
            .projection(doc! {"_id":1})
            .await?
            .is_some();
        return Ok(Json(json!({"connected":connected,"configured":configured})).into_response());
    }
    if !configured {
        return Err(Error::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "尚未配置此文件服务的连接",
        ));
    }
    if method == Method::POST {
        return connector.authorize(&owner, &payload(&body)?);
    }
    if method != Method::GET {
        return Ok(not_allowed("GET, POST"));
    }
    let state = query.get("state").map(String::as_str).unwrap_or_default();
    let Some(target) = connector.callback_target(&owner, &headers, state) else {
        // Do not clear a more recent tab's cookie on a stale callback.
        return Ok(
            Redirect::to(&format!("{}invalid-session", connector.library_target())).into_response(),
        );
    };
    let result = match query.get("code") {
        Some(code) if connector.connect(&s, &owner, state, code).await.is_ok() => "connected",
        None if query.get("error").is_some_and(|v| v == "access_denied") => "cancelled",
        _ => "error",
    };
    Ok((
        [(header::SET_COOKIE, connector.cookie("", 0))],
        Redirect::to(&format!("{target}{result}")),
    )
        .into_response())
}
