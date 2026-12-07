//! Lazy, per-configuration authenticated session transport. Keys never leave this module.
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, Zeroizing};

const BODY_CAP: usize = 1024 * 1024;
const RESPONSE_CAP: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionConfig {
    pub base_url: String,
    pub key_ver: u32,
    pub server_public_key: String,
    pub proof_secret: String,
    pub device_id: String,
}
impl Drop for SessionConfig {
    fn drop(&mut self) {
        self.proof_secret.zeroize();
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionRequest {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub body: Option<Value>,
    pub timeout_ms: Option<u64>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionResponse {
    pub status: u16,
    pub body: Value,
}

/// Injectable byte transport; implementations must reject redirects and bound response bodies.
pub trait SessionTransport: Send + Sync {
    fn send(
        &self,
        request: WireRequest,
    ) -> Pin<Box<dyn Future<Output = Result<WireResponse, String>> + Send + '_>>;
}
pub struct WireRequest {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}
pub struct WireResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}
impl WireResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}
struct NetworkTransport {
    network: crate::plugin_network::PluginNetwork,
    clients: std::sync::Mutex<Option<(Option<String>, reqwest::Client)>>,
}
impl SessionTransport for NetworkTransport {
    fn send(
        &self,
        request: WireRequest,
    ) -> Pin<Box<dyn Future<Output = Result<WireResponse, String>> + Send + '_>> {
        Box::pin(async move {
            let client = {
                let proxy = self.network.proxy_url();
                let mut clients = self
                    .clients
                    .lock()
                    .map_err(|_| "Session transport state unavailable")?;
                if clients
                    .as_ref()
                    .is_none_or(|(previous, _)| previous != &proxy)
                {
                    let mut builder =
                        crate::http_client_builder().redirect(reqwest::redirect::Policy::none());
                    if let Some(proxy) = &proxy {
                        builder = builder.proxy(
                            reqwest::Proxy::all(proxy).map_err(|_| "Invalid session proxy")?,
                        );
                    }
                    *clients = Some((
                        proxy,
                        builder
                            .build()
                            .map_err(|_| "Session transport initialization failed")?,
                    ));
                }
                clients
                    .as_ref()
                    .expect("initialized session transport")
                    .1
                    .clone()
            };
            let mut req = client
                .request(
                    reqwest::Method::from_bytes(request.method.as_bytes())
                        .map_err(|_| "Invalid session method")?,
                    request.url,
                )
                .timeout(Duration::from_secs(60))
                .body(request.body);
            for (name, value) in request.headers {
                req = req.header(name, value);
            }
            let mut response = req.send().await.map_err(|_| "Session transport failed")?;
            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.to_string(), v.to_owned())))
                .collect();
            if response
                .content_length()
                .is_some_and(|n| n > RESPONSE_CAP as u64)
            {
                return Err("Session response too large".into());
            }
            let mut body = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| "Session response read failed")?
            {
                if body.len().saturating_add(chunk.len()) > RESPONSE_CAP {
                    return Err("Session response too large".into());
                }
                body.extend_from_slice(&chunk);
            }
            Ok(WireResponse {
                status,
                headers,
                body,
            })
        })
    }
}
struct Session {
    sid: String,
    c2s: Zeroizing<[u8; 32]>,
    s2c: Zeroizing<[u8; 32]>,
    expires: i64,
    app_version: String,
}
#[derive(Default)]
struct State {
    active: Option<Arc<Session>>,
    skew: i64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandshakeSession {
    session_id: String,
    session_key: String,
    server_time: i64,
    expires_in: i64,
}
impl Drop for HandshakeSession {
    fn drop(&mut self) {
        self.session_key.zeroize();
    }
}
pub struct SessionClient {
    base: String,
    key_ver: u32,
    server: [u8; 32],
    proof: Zeroizing<[u8; 32]>,
    device: String,
    state: Mutex<State>,
    transport: Arc<dyn SessionTransport>,
    network: Option<crate::plugin_network::PluginNetwork>,
}
impl SessionClient {
    pub fn new(
        config: SessionConfig,
        network: crate::plugin_network::PluginNetwork,
    ) -> Result<Self, String> {
        let mut client = Self::with_transport(
            config,
            Arc::new(NetworkTransport {
                network: network.clone(),
                clients: std::sync::Mutex::new(None),
            }),
        )?;
        client.network = Some(network);
        Ok(client)
    }
    pub fn with_transport(
        config: SessionConfig,
        transport: Arc<dyn SessionTransport>,
    ) -> Result<Self, String> {
        let base = url::Url::parse(&config.base_url).map_err(|_| "Invalid session base URL")?;
        if !matches!(base.scheme(), "https" | "http")
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || base.path() != "/"
        {
            return Err("Session base URL must be an HTTP origin".into());
        }
        if config.key_ver == 0 {
            return Err("Invalid session key version".into());
        }
        let device = field(&config.device_id, 128)?;
        let server = hex_key(&config.server_public_key)?;
        let proof = Zeroizing::new(hex_key(&config.proof_secret)?);
        Ok(Self {
            base: base.as_str().trim_end_matches('/').to_owned(),
            key_ver: config.key_ver,
            server,
            proof,
            device,
            state: Mutex::new(State::default()),
            transport,
            network: None,
        })
    }
    pub async fn request(
        &self,
        request: SessionRequest,
        app_version: &str,
    ) -> Result<SessionResponse, String> {
        let app_version = field(app_version, 32)?;
        crate::app_identity::installed_app_platform()?;
        let timeout = request.timeout_ms.unwrap_or(20_000).clamp(1, 60_000);
        let operation = async {
            if let Some(network) = &self.network {
                network
                    .admit(baka_core::workspace::NetworkCapability::Plugin)?
                    .run(self.execute(request, &app_version))
                    .await
            } else {
                self.execute(request, &app_version).await
            }
        };
        futures_util::pin_mut!(operation);
        let deadline = futures_timer::Delay::new(Duration::from_millis(timeout));
        futures_util::pin_mut!(deadline);
        match futures_util::future::select(operation, deadline).await {
            futures_util::future::Either::Left((result, _)) => result,
            futures_util::future::Either::Right(_) => Err("Session request timed out".into()),
        }
    }
    async fn session(&self, version: &str) -> Result<Arc<Session>, String> {
        let platform = crate::app_identity::installed_app_platform()?;
        let mut state = self.state.lock().await;
        if let Some(active) = &state.active
            && active.expires.saturating_sub(60_000) > now().saturating_add(state.skew)
            && active.app_version == version
        {
            return Ok(active.clone());
        }
        // Holding the async mutex merges concurrent handshakes. Cancellation releases it.
        for attempt in 0..2 {
            let ts = now().saturating_add(state.skew);
            let secret = StaticSecret::from(random::<32>()?);
            let public = PublicKey::from(&secret).to_bytes();
            let shared = secret.diffie_hellman(&PublicKey::from(self.server));
            if !shared.was_contributory() {
                return Err("Invalid session server key".into());
            }
            let nonce = random::<12>()?;
            let (req_key, resp_key) = handshake_keys(shared.as_bytes(), ts, &nonce);
            let proof_message = format!(
                "ikun-proof-v1|1|{}|{}|{}|{}|{}|{platform}|{}|0",
                self.key_ver,
                ts,
                hex::encode(nonce),
                hex::encode(public),
                self.device,
                version
            );
            let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(self.proof.as_ref())
                .map_err(|_| "Session proof initialization failed")?;
            mac.update(proof_message.as_bytes());
            let proof = hex::encode(mac.finalize().into_bytes());
            let inner = Zeroizing::new(serde_json::to_vec(&json!({"deviceId":self.device,"platform":platform,"appVer":version,"envFlags":0,"proof":proof})).map_err(|_| "Session encoding failed")?);
            let aad = handshake_aad(false, self.key_ver, ts, &public, &nonce);
            let ct = seal(&req_key, &nonce, &inner, &aad)?;
            let body = serde_json::to_vec(&json!({"protoVer":1,"keyVer":self.key_ver,"ts":ts,"clientPub":STANDARD.encode(public),"nonce":STANDARD.encode(nonce),"ciphertext":STANDARD.encode(ct)})).map_err(|_| "Session encoding failed")?;
            let response = self
                .transport
                .send(WireRequest {
                    method: "POST".into(),
                    url: format!("{}/app/handshake", self.base),
                    headers: BTreeMap::from([(
                        "Content-Type".into(),
                        "application/json; charset=utf-8".into(),
                    )]),
                    body,
                })
                .await?;
            if response.body.len() > 32768 {
                return Err("Handshake response too large".into());
            }
            let outer: Value =
                serde_json::from_slice(&response.body).map_err(|_| "Invalid handshake response")?;
            if response.status != 200 {
                if response.status == 401
                    && attempt == 0
                    && let Some(time) = outer["serverTime"].as_i64()
                {
                    state.skew = time.saturating_sub(now());
                    continue;
                }
                return Err(format!(
                    "Session handshake rejected (HTTP {})",
                    response.status
                ));
            }
            let rn = decode_array::<12>(text(&outer, "nonce")?)?;
            let ct = decode(text(&outer, "ciphertext")?)?;
            if !(16..=16384).contains(&ct.len()) {
                return Err("Invalid handshake ciphertext length".into());
            }
            let plain = open(
                &resp_key,
                &rn,
                &ct,
                &handshake_aad(true, self.key_ver, ts, &public, &rn),
            )?;
            let value: HandshakeSession =
                serde_json::from_slice(&plain).map_err(|_| "Invalid handshake payload")?;
            let sid = &value.session_id;
            let sid_bytes = hex::decode(sid).map_err(|_| "Invalid session ID")?;
            if sid_bytes.len() != 16 || sid.len() != 32 {
                return Err("Invalid session ID".into());
            }
            let key = Zeroizing::new(decode_array::<32>(&value.session_key)?);
            let time = value.server_time;
            let ttl = value.expires_in;
            if ttl <= 0 || ttl > 31_536_000 {
                return Err("Invalid session expiry".into());
            }
            let (c2s, s2c) = session_keys(&key, &sid_bytes);
            let session = Arc::new(Session {
                sid: sid.to_ascii_lowercase(),
                c2s,
                s2c,
                expires: time.saturating_add(ttl * 1000),
                app_version: version.into(),
            });
            state.skew = time.saturating_sub(now());
            state.active = Some(session.clone());
            return Ok(session);
        }
        Err("Session handshake recovery exhausted".into())
    }
    async fn execute(
        &self,
        request: SessionRequest,
        version: &str,
    ) -> Result<SessionResponse, String> {
        let method = request.method.to_ascii_uppercase();
        if !matches!(method.as_str(), "GET" | "POST") {
            return Err("Session supports GET and POST".into());
        }
        if !request.path.starts_with("/app/")
            || request.path == "/app/handshake"
            || request.path.contains(['?', '#', '|', '\\'])
            || request.path.chars().any(char::is_control)
            || request.query.contains(['#', '|'])
            || request.query.chars().any(char::is_control)
        {
            return Err("Invalid session request target".into());
        }
        let target = format!(
            "{}{}{}{}",
            self.base,
            request.path,
            if request.query.is_empty() { "" } else { "?" },
            request.query
        );
        let parsed = url::Url::parse(&target).map_err(|_| "Invalid session target")?;
        if parsed.path() != request.path || parsed.query().unwrap_or("") != request.query {
            return Err("Session target must use canonical URL encoding".into());
        }
        if method == "GET" && request.body.is_some() {
            return Err("Session GET body must be absent".into());
        }
        let body = Zeroizing::new(match request.body {
            Some(body) => serde_json::to_vec(&body).map_err(|_| "Session body encoding failed")?,
            None => Vec::new(),
        });
        if body.len() > BODY_CAP {
            return Err("Session request body too large".into());
        }
        let (mut clock_retried, mut handshake_retried) = (false, false);
        for _ in 0..3 {
            let session = self.session(version).await?;
            let ts = now().saturating_add(self.state.lock().await.skew);
            let nonce = random::<12>()?;
            let aad = request_aad(
                &method,
                &request.path,
                &request.query,
                &session.sid,
                ts,
                &nonce,
            );
            let ct = seal(&session.c2s, &nonce, &body, &aad)?;
            let mut headers = BTreeMap::from([
                ("X-Proto-Ver".into(), "1".into()),
                ("X-Sid".into(), session.sid.clone()),
                ("X-Ts".into(), ts.to_string()),
                ("X-Nonce".into(), STANDARD.encode(nonce)),
            ]);
            let wire_body = if method == "GET" {
                headers.insert("X-Auth-Tag".into(), STANDARD.encode(ct));
                Vec::new()
            } else {
                headers.insert("Content-Type".into(), "application/octet-stream".into());
                ct
            };
            let response = self
                .transport
                .send(WireRequest {
                    method: method.clone(),
                    url: target.clone(),
                    headers,
                    body: wire_body,
                })
                .await?;
            if response.body.len() > RESPONSE_CAP {
                return Err("Session response too large".into());
            }
            let encrypted = response.header("X-Encrypted") == Some("1");
            let plain = if encrypted {
                let rn = decode_array::<12>(
                    response
                        .header("X-Nonce")
                        .ok_or("Missing session response nonce")?,
                )?;
                open(
                    &session.s2c,
                    &rn,
                    &response.body,
                    &response_aad(
                        &method,
                        &request.path,
                        &request.query,
                        &session.sid,
                        response.status,
                        &rn,
                    ),
                )?
            } else {
                Zeroizing::new(response.body.clone())
            };
            if !encrypted && (200..300).contains(&response.status) {
                return Err("Session response encryption required".into());
            }
            let value: Value =
                serde_json::from_slice(&plain).map_err(|_| "Invalid session response JSON")?;
            if !encrypted && response.status == 401 {
                let renew = value["needHandshake"].as_bool() == Some(true);
                let time = value["serverTime"].as_i64();
                // Consume both flags together; neither can create an unbounded retry loop.
                // A repeated clock hint must not consume an unused renewal.
                // Expiry replies normally include serverTime as well.
                if (renew && handshake_retried) || (!renew && time.is_some() && clock_retried) {
                    return Ok(SessionResponse {
                        status: response.status,
                        body: value,
                    });
                }
                if renew || time.is_some() {
                    let mut state = self.state.lock().await;
                    if let Some(time) = time {
                        if state
                            .active
                            .as_ref()
                            .is_some_and(|active| Arc::ptr_eq(active, &session))
                        {
                            state.skew = time.saturating_sub(now());
                        }
                        clock_retried = true;
                    }
                    if renew {
                        if state
                            .active
                            .as_ref()
                            .is_some_and(|active| Arc::ptr_eq(active, &session))
                        {
                            state.active = None;
                        }
                        handshake_retried = true;
                    }
                    continue;
                }
            }
            return Ok(SessionResponse {
                status: response.status,
                body: value,
            });
        }
        Err("Session recovery exhausted".into())
    }
}
fn field(raw: &str, max: usize) -> Result<String, String> {
    let value = raw.trim();
    if value.is_empty()
        || value.len() > max
        || value.contains('|')
        || value.chars().any(char::is_control)
    {
        Err("Invalid session identity field".into())
    } else {
        Ok(value.into())
    }
}
fn hex_key(raw: &str) -> Result<[u8; 32], String> {
    let bytes = Zeroizing::new(hex::decode(raw).map_err(|_| "Invalid session key encoding")?);
    bytes
        .as_slice()
        .try_into()
        .map_err(|_| "Session keys must have 32 bytes".into())
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}
fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| "Session randomness unavailable")?;
    Ok(bytes)
}
fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value[key]
        .as_str()
        .ok_or_else(|| "Invalid session response field".into())
}
fn decode(raw: &str) -> Result<Vec<u8>, String> {
    STANDARD
        .decode(raw)
        .or_else(|_| STANDARD_NO_PAD.decode(raw))
        .map_err(|_| "Invalid session Base64".into())
}
fn decode_array<const N: usize>(raw: &str) -> Result<[u8; N], String> {
    let bytes = Zeroizing::new(decode(raw)?);
    bytes
        .as_slice()
        .try_into()
        .map_err(|_| "Invalid session field length".into())
}
fn derive(key: &[u8], salt: &[u8], info: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut out = Zeroizing::new([0; 32]);
    Hkdf::<Sha256>::new(Some(salt), key)
        .expand(info, out.as_mut())
        .expect("fixed HKDF output length");
    out
}
fn handshake_keys(
    shared: &[u8; 32],
    ts: i64,
    nonce: &[u8; 12],
) -> (Zeroizing<[u8; 32]>, Zeroizing<[u8; 32]>) {
    let mut salt = [0; 20];
    salt[..8].copy_from_slice(&ts.to_be_bytes());
    salt[8..].copy_from_slice(nonce);
    (
        derive(shared, &salt, b"ikun-app-v1-hs-req"),
        derive(shared, &salt, b"ikun-app-v1-hs-resp"),
    )
}
fn session_keys(key: &[u8; 32], sid: &[u8]) -> (Zeroizing<[u8; 32]>, Zeroizing<[u8; 32]>) {
    (
        derive(key, sid, b"ikun-app-v1-c2s"),
        derive(key, sid, b"ikun-app-v1-s2c"),
    )
}
fn handshake_aad(
    response: bool,
    key_ver: u32,
    ts: i64,
    public: &[u8; 32],
    nonce: &[u8; 12],
) -> String {
    format!(
        "{}|v1|k{}|t{}|{}|{}",
        if response { "ikun-hs-resp" } else { "ikun-hs" },
        key_ver,
        ts,
        hex::encode(public),
        hex::encode(nonce)
    )
}
fn request_aad(
    method: &str,
    path: &str,
    query: &str,
    sid: &str,
    ts: i64,
    nonce: &[u8; 12],
) -> String {
    format!(
        "ikun-req|v1|{method}|{path}|{query}|{sid}|{ts}|{}",
        hex::encode(nonce)
    )
}
fn response_aad(
    method: &str,
    path: &str,
    query: &str,
    sid: &str,
    status: u16,
    nonce: &[u8; 12],
) -> String {
    format!(
        "ikun-resp|v1|{method}|{path}|{query}|{sid}|{status}|{}",
        hex::encode(nonce)
    )
}
fn seal(key: &[u8; 32], nonce: &[u8; 12], plain: &[u8], aad: &str) -> Result<Vec<u8>, String> {
    ChaCha20Poly1305::new(key.into())
        .encrypt(
            nonce.into(),
            Payload {
                msg: plain,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| "Session encryption failed".into())
}
fn open(
    key: &[u8; 32],
    nonce: &[u8; 12],
    ct: &[u8],
    aad: &str,
) -> Result<Zeroizing<Vec<u8>>, String> {
    ChaCha20Poly1305::new(key.into())
        .decrypt(
            nonce.into(),
            Payload {
                msg: ct,
                aad: aad.as_bytes(),
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| "Session response authentication failed".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn golden_protocol_vector_matches_reference() {
        let server = StaticSecret::from(
            hex_key("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a").unwrap(),
        );
        let client = StaticSecret::from(
            hex_key("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb").unwrap(),
        );
        let public = PublicKey::from(&client).to_bytes();
        let shared = client.diffie_hellman(&PublicKey::from(&server));
        assert_eq!(
            hex::encode(shared.as_bytes()),
            "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"
        );
        let nonce: [u8; 12] = hex::decode("070000004041424344454647")
            .unwrap()
            .try_into()
            .unwrap();
        let ts = 1796125000123;
        let (req, resp) = handshake_keys(shared.as_bytes(), ts, &nonce);
        assert_eq!(
            hex::encode(*req),
            "399e10ea1cdecc71c7eb7920fb59869c00e346cd04037353d5b45f66f96987cc"
        );
        assert_eq!(
            hex::encode(*resp),
            "8d877b83c6937210a52dc2f363b6660d2018d61abe818f8cbb5bcafe834429cb"
        );
        let proof =
            hex_key("0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20").unwrap();
        let msg = format!(
            "ikun-proof-v1|1|1|{ts}|{}|{}|dev-golden|windows|1.0.4|0",
            hex::encode(nonce),
            hex::encode(public)
        );
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&proof).unwrap();
        mac.update(msg.as_bytes());
        assert_eq!(
            hex::encode(mac.finalize().into_bytes()),
            "7a80131dc62b4252fc29609c5dfee9f85b4e43753498e10d117a994e4960c712"
        );
        let key =
            hex_key("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f").unwrap();
        let sid = "00112233445566778899aabbccddeeff";
        let (c2s, s2c) = session_keys(&key, &hex::decode(sid).unwrap());
        assert_eq!(
            hex::encode(*c2s),
            "d6c9d1a4186ca027cb1fe3932757faf79b7a65d9b763ca7a6b384f15cddf4f62"
        );
        assert_eq!(
            hex::encode(*s2c),
            "cdc78965e86262a25649079cce498c44fa8dc1d535c27fb24f60df2ed24d6956"
        );
        assert_eq!(
            hex::encode(
                seal(
                    &c2s,
                    &nonce,
                    br#"{"platform":"qq","musicId":"1","quality":"flac"}"#,
                    &request_aad("POST", "/app/getUrl", "", sid, ts, &nonce)
                )
                .unwrap()
            ),
            "a38fa93537dd159c51d9818babd767e1cb9b9ca92e6c57fa762e74f69124aad382b2d3178573379b79dafbc4180f1c55d07000fa6af43766356f2fd82624e825"
        );
        assert_eq!(
            hex::encode(
                seal(
                    &s2c,
                    &nonce,
                    br#"{"code":200,"url":"https://a.b/1.flac"}"#,
                    &response_aad("POST", "/app/getUrl", "", sid, 200, &nonce)
                )
                .unwrap()
            ),
            "b9f9c6531d5bfe63e51986decc09528e2227034cf08b88edbf56cff1f4a0a4874798d94429619864ddc1ad97d4809bb08a523013987a6a"
        );
    }
}
