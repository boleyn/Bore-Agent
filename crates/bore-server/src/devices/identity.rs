use super::*;
use mongodb::options::ReturnDocument;
use rand::{Rng, RngCore, rngs::OsRng};
use ring::signature::{ED25519, UnparsedPublicKey};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const AUDIENCE: &str = "local-device-gateway-v1";
const PURPOSE: &str = "local-device-connect-v1";

fn auth_error() -> Error {
    Error::new(StatusCode::UNAUTHORIZED, "device_auth_failed")
}
fn token<const N: usize>() -> String {
    let mut bytes = [0; N];
    OsRng.fill_bytes(&mut bytes);
    URL64.encode(bytes)
}
fn digest(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}
fn limit(h: &HeaderMap, action: &str, key: Option<&str>, max: u32) -> Result<()> {
    static LIMITS: LazyLock<Mutex<HashMap<String, (i64, u32)>>> = LazyLock::new(Default::default);
    let who = key
        .or_else(|| header(h, "x-forwarded-for").and_then(|x| x.split(',').next()))
        .unwrap_or("unknown");
    let mut table = LIMITS.lock().unwrap();
    let t = now();
    if table.len() > 4096 {
        table.retain(|_, (end, _)| *end > t)
    }
    let blocked = || {
        Error::new(
            StatusCode::TOO_MANY_REQUESTS,
            if action.starts_with("auth") {
                "device_auth_rate_limited"
            } else {
                "device_pair_rate_limited"
            },
        )
    };
    if table.len() > 16_384 {
        return Err(blocked());
    }
    let slot = table
        .entry(format!("{action}:{}", digest(who)))
        .or_insert((t + 60000, 0));
    if slot.0 <= t {
        *slot = (t + 60000, 0)
    }
    if slot.1 >= max {
        return Err(blocked());
    }
    slot.1 += 1;
    Ok(())
}

// RFC 8410 Ed25519 SubjectPublicKeyInfo, with absent AlgorithmIdentifier
// parameters. Keep the DER fingerprint compatible with node:crypto.
fn public_key(pem: &str) -> Result<Vec<u8>> {
    const PREFIX: [u8; 12] = [0x30, 0x2a, 0x30, 5, 6, 3, 0x2b, 0x65, 0x70, 3, 0x21, 0];
    let bad = || Error::bad("invalid_device_public_key");
    let data = pem
        .trim_end()
        .strip_prefix("-----BEGIN PUBLIC KEY-----")
        .and_then(|s| s.strip_suffix("-----END PUBLIC KEY-----"))
        .ok_or_else(bad)?;
    let der = B64
        .decode(data.split_whitespace().collect::<String>())
        .map_err(|_| bad())?;
    if der.len() != 44 || !der.starts_with(&PREFIX) {
        return Err(bad());
    }
    Ok(der)
}
fn description(v: &Value) -> Result<Document> {
    let name = field(v, "name", 120)?.trim();
    let platform = field(v, "platform", 10)?;
    if name.is_empty() || !matches!(platform, "darwin" | "linux" | "windows") {
        return Err(invalid());
    }
    let key = public_key(field(v, "publicKey", 1024)?)?;
    Ok(
        doc! {"name":name,"platform":platform,"fingerprint":URL64.encode(Sha256::digest(&key)),
        "publicKey":format!("-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",B64.encode(key))},
    )
}
async fn register(
    s: &AppState,
    desc: &Document,
    device: &str,
    uid: &str,
    label: Option<&str>,
) -> Result<()> {
    let record = doc! {"deviceId":device,"teamId":uid,"memberId":uid,
    "name":label.unwrap_or(text(desc,"name")?), "platform":text(desc,"platform")?,
    "publicKey":text(desc,"publicKey")?,"fingerprint":text(desc,"fingerprint")?,
    "version":1,"revoked":false,"createdAt":DateTime::now()};
    store(s, DEVICES)
        .update_one(doc! {"deviceId":device}, doc! {"$setOnInsert":record})
        .upsert(true)
        .await?;
    Ok(())
}
pub(super) async fn pair(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(v): Json<Value>,
) -> Response {
    let action = field(&v, "action", 12)?;
    limit(
        &h,
        &format!("pair:{action}"),
        None,
        if action == "start" { 10 } else { 120 },
    )?;
    indexes(&s).await?;
    let records = store(&s, PAIRS);
    let unavailable = || Error::bad("pairing_unavailable");
    if action == "start" {
        let mut record = description(&v)?;
        let pair = token::<24>();
        let poll = token::<32>();
        let confirmation = format!("{:06}", OsRng.gen_range(0..1000000));
        let expires = now() + 300000;
        record.extend(doc!{"pairingId":&pair,"pollTokenHash":digest(&poll),"confirmationCode":&confirmation,"deviceId":id(),"status":"pending","expiresAt":DateTime::from_millis(expires)});
        records.insert_one(record).await?;
        return Ok(Json(
            json!({"action":"start","pairingId":pair,"pollToken":poll,"confirmationCode":confirmation,"expiresAt":expires}),
        ));
    }
    let pair = identifier(&v, "pairingId")?;
    let mut filter = doc! {"pairingId":&pair,"expiresAt":{"$gt":DateTime::now()}};
    let result = match action {
        "poll" => {
            limit(&h, "pair_id", Some(&pair), 30)?;
            let record = records.find_one(filter).await?.ok_or_else(unavailable)?;
            let expected = text(&record, "pollTokenHash")?;
            if !bool::from(
                digest(field(&v, "pollToken", 256)?)
                    .as_bytes()
                    .ct_eq(expected.as_bytes()),
            ) {
                return Err(unavailable());
            }
            let mut result = json!({"status":text(&record,"status")?});
            if result["status"] == "confirmed" {
                result["deviceId"] = json!(text(&record, "deviceId")?)
            }
            json!({"action":"poll","result":result})
        }
        "confirm" => {
            let uid = owner(&auth::user(&s, &h).await?)?;
            limit(&h, "confirm_id", Some(&pair), 10)?;
            let code = field(&v, "confirmationCode", 6)?;
            if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            let label = v["deviceLabel"].as_str().map(str::trim);
            if label.is_some_and(|l| l.is_empty() || l.chars().count() > 120) {
                return Err(invalid());
            }
            filter.extend(doc!{"confirmationCode":code,"$or":[{"status":"pending"},{"status":"confirmed","teamId":&uid,"memberId":&uid}]});
            let record = records
                .find_one_and_update(
                    filter,
                    doc! {"$set":{"status":"confirmed","teamId":&uid,"memberId":&uid}},
                )
                .return_document(ReturnDocument::After)
                .await?
                .ok_or_else(unavailable)?;
            let device = text(&record, "deviceId")?;
            register(&s, &record, device, &uid, label).await?;
            json!({"action":"confirm","deviceId":device})
        }
        _ => return Err(invalid()),
    };
    Ok(Json(result))
}

pub(super) async fn invite(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(v): Json<Value>,
) -> Response {
    let action = field(&v, "action", 12)?;
    limit(&h, &format!("invite:{action}"), None, 30)?;
    indexes(&s).await?;
    let records = store(&s, INVITES);
    if action == "create" {
        let user = auth::user(&s, &h).await?;
        let uid = owner(&user)?;
        let mut bytes = [0; 10];
        OsRng.fill_bytes(&mut bytes);
        let code = hex::encode_upper(bytes);
        records.insert_one(doc!{"_id":digest(&code),"account":user.get_str("username").unwrap_or(&uid),"owner":&uid,"deviceId":id(),"expiresAt":DateTime::from_millis(now()+600000)}).await?;
        return Ok(Json(json!({"code":code})));
    }
    let code = field(&v, "code", 20)?;
    if code.len() != 20 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let mut filter =
        doc! {"_id":digest(&code.to_ascii_uppercase()),"expiresAt":{"$gt":DateTime::now()}};
    if action == "preview" {
        filter.insert("fingerprint", doc! {"$exists":false});
        let record = records
            .find_one(filter)
            .await?
            .ok_or_else(|| missing("device_invite_unavailable"))?;
        let account = text(&record, "account")?;
        return Ok(Json(
            json!({"account":account,"team":"伯仁","profile":{"memberName":account}}),
        ));
    }
    if action != "redeem" {
        return Err(invalid());
    }
    let desc = description(&v)?;
    let fp = text(&desc, "fingerprint")?;
    filter.insert(
        "$or",
        vec![
            doc! {"fingerprint":{"$exists":false}},
            doc! {"fingerprint":fp},
        ],
    );
    let record = records
        .find_one_and_update(filter, doc! {"$set":{"fingerprint":fp}})
        .return_document(ReturnDocument::After)
        .await?
        .ok_or_else(|| Error::new(StatusCode::CONFLICT, "device_invite_unavailable"))?;
    let device = text(&record, "deviceId")?;
    register(&s, &desc, device, text(&record, "owner")?, None).await?;
    Ok(Json(json!({"deviceId":device})))
}

pub(super) struct Ticket {
    pub device: String,
    pub user: String,
    pub expires: i64,
    version: i64,
}
struct Challenge {
    nonce: String,
    device: String,
    expires: i64,
}
static TICKETS: LazyLock<Mutex<HashMap<String, Ticket>>> = LazyLock::new(Default::default);
static CHALLENGES: LazyLock<Mutex<HashMap<String, Challenge>>> = LazyLock::new(Default::default);

pub(super) async fn connect(
    State(s): State<AppState>,
    h: HeaderMap,
    Json(v): Json<Value>,
) -> Response {
    let device = identifier(&v, "deviceId")?;
    limit(&h, "auth_ip", None, 120)?;
    limit(&h, "auth_device", Some(&device), 20)?;
    let record = store(&s, DEVICES)
        .find_one(doc! {"deviceId":&device,"revoked":false})
        .await?
        .ok_or_else(auth_error)?;
    let user = text(&record, "memberId")?;
    if user != text(&record, "teamId")? {
        return Err(auth_error());
    }
    match field(&v, "action", 16)? {
        "challenge" => {
            let challenge = token::<24>();
            let proof = Challenge {
                nonce: token::<32>(),
                expires: now() + 60000,
                device: device.clone(),
            };
            let result = json!({"action":"challenge","proof":{"purpose":PURPOSE,"challengeId":challenge,"nonce":proof.nonce,"deviceId":device,"audience":AUDIENCE,"expiresAt":proof.expires}});
            let mut cache = CHALLENGES.lock().unwrap();
            cache.retain(|_, x| x.expires > now());
            cache.insert(challenge, proof);
            Ok(Json(result))
        }
        "exchange" => {
            let challenge = field(&v, "challengeId", 32)?;
            let proof = CHALLENGES
                .lock()
                .unwrap()
                .remove(challenge)
                .ok_or_else(auth_error)?;
            if proof.device != device || proof.expires <= now() {
                return Err(auth_error());
            }
            let payload = serde_json::to_vec(&json!([
                PURPOSE,
                challenge,
                proof.nonce,
                device,
                AUDIENCE,
                proof.expires
            ]))?;
            let signature = URL64
                .decode(field(&v, "signature", 86)?)
                .map_err(|_| auth_error())?;
            let key = public_key(text(&record, "publicKey")?)?;
            UnparsedPublicKey::new(&ED25519, &key[12..])
                .verify(&payload, &signature)
                .map_err(|_| auth_error())?;
            let ticket = token::<32>();
            let expires = now() + 300000;
            let mut cache = TICKETS.lock().unwrap();
            cache.retain(|_, t| t.expires > now());
            cache.insert(
                digest(&ticket),
                Ticket {
                    device,
                    user: user.into(),
                    expires,
                    version: number(&record, "version")?,
                },
            );
            Ok(Json(
                json!({"action":"exchange","ticket":ticket,"expiresAt":expires,"profile":{"account":user,"team":"AI Studio"}}),
            ))
        }
        _ => Err(invalid()),
    }
}
pub(super) async fn consume(s: &AppState, raw: &str) -> Result<Ticket> {
    if raw.len() != 43 {
        return Err(auth_error());
    }
    let ticket = TICKETS
        .lock()
        .unwrap()
        .remove(&digest(raw))
        .ok_or_else(auth_error)?;
    verify(s, &ticket).await?;
    Ok(ticket)
}
pub(super) async fn verify(s: &AppState, t: &Ticket) -> Result<()> {
    let mut filter = scope(&t.user, &t.device);
    filter.insert("version", t.version);
    if t.expires <= now() || store(s, DEVICES).find_one(filter).await?.is_none() {
        return Err(auth_error());
    }
    Ok(())
}
