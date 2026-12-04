//! Offline protocol peer shared by integration tests. All keys are synthetic fixtures.
#![allow(dead_code)]
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::IntoResponse,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use x25519_dalek::{PublicKey, StaticSecret};
#[derive(Default)]
pub struct Observed {
    pub handshakes: AtomicUsize,
    pub requests: AtomicUsize,
    pub slow_requests: AtomicUsize,
    pub renew_requests: AtomicUsize,
    pub metadata: Mutex<Vec<Value>>,
    pub payloads: Mutex<Vec<Value>>,
    pub nonces: Mutex<Vec<String>>,
    /// Modes: normal, renew, clock, both, repeat, bad-tag, expired, stalled-handshake, stalled-request.
    pub mode: Mutex<String>,
}
pub struct Fixture {
    pub base_url: String,
    pub observed: Arc<Observed>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Fixture {
    pub async fn start() -> Self {
        let observed = Arc::new(Observed::default());
        let app = Router::new().fallback(handler).with_state(observed.clone());
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", socket.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(socket, app).await.unwrap();
        });
        Self {
            base_url,
            observed,
            task,
        }
    }
    pub fn config(&self) -> Value {
        json!({"baseUrl":self.base_url,"keyVer":1,"serverPublicKey":hex::encode(PublicKey::from(&StaticSecret::from([0x42;32])).to_bytes()),"proofSecret":hex::encode([0x77;32]),"deviceId":"fixture-device"})
    }
    pub fn mode(&self, mode: &str) {
        *self.observed.mode.lock().unwrap() = mode.into();
    }
    pub fn handshakes(&self) -> usize {
        self.observed.handshakes.load(Ordering::SeqCst)
    }
    pub fn requests(&self) -> usize {
        self.observed.requests.load(Ordering::SeqCst)
    }
}
fn key(ikm: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    Hkdf::<Sha256>::new(Some(salt), ikm)
        .expand(info, &mut out)
        .unwrap();
    out
}
fn seal(key: &[u8; 32], nonce: &[u8; 12], body: &[u8], aad: &str) -> Vec<u8> {
    ChaCha20Poly1305::new(key.into())
        .encrypt(
            nonce.into(),
            Payload {
                msg: body,
                aad: aad.as_bytes(),
            },
        )
        .unwrap()
}
fn open(key: &[u8; 32], nonce: &[u8; 12], body: &[u8], aad: &str) -> Vec<u8> {
    ChaCha20Poly1305::new(key.into())
        .decrypt(
            nonce.into(),
            Payload {
                msg: body,
                aad: aad.as_bytes(),
            },
        )
        .unwrap()
}
fn decode<const N: usize>(v: &str) -> [u8; N] {
    STANDARD.decode(v).unwrap().try_into().unwrap()
}
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}
async fn handler(
    State(state): State<Arc<Observed>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> axum::response::Response {
    let mode = state.mode.lock().unwrap().clone();
    if uri.path() == "/app/handshake" {
        let generation = state.handshakes.fetch_add(1, Ordering::SeqCst) + 1;
        if mode == "handshake-clock" && generation == 1 {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"serverTime":now()+120000})),
            )
                .into_response();
        }
        if mode == "stalled-handshake" {
            std::future::pending::<()>().await;
        }
        let outer: Value = serde_json::from_slice(&body).unwrap();
        let public = decode::<32>(outer["clientPub"].as_str().unwrap());
        let nonce = decode::<12>(outer["nonce"].as_str().unwrap());
        let ts = outer["ts"].as_i64().unwrap();
        let shared = StaticSecret::from([0x42; 32]).diffie_hellman(&PublicKey::from(public));
        let mut salt = ts.to_be_bytes().to_vec();
        salt.extend_from_slice(&nonce);
        let req = key(shared.as_bytes(), &salt, b"ikun-app-v1-hs-req");
        let resp = key(shared.as_bytes(), &salt, b"ikun-app-v1-hs-resp");
        let aad = format!(
            "ikun-hs|v1|k1|t{ts}|{}|{}",
            hex::encode(public),
            hex::encode(nonce)
        );
        let plain = open(
            &req,
            &nonce,
            &STANDARD
                .decode(outer["ciphertext"].as_str().unwrap())
                .unwrap(),
            &aad,
        );
        let inner: Value = serde_json::from_slice(&plain).unwrap();
        let platform = baka_plugin_host::app_identity::installed_app_platform().unwrap();
        assert_eq!(inner["platform"], platform);
        assert_eq!(inner["envFlags"], 0);
        let msg = format!(
            "ikun-proof-v1|1|1|{ts}|{}|{}|{}|{platform}|{}|0",
            hex::encode(nonce),
            hex::encode(public),
            inner["deviceId"].as_str().unwrap(),
            inner["appVer"].as_str().unwrap()
        );
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&[0x77; 32]).unwrap();
        mac.update(msg.as_bytes());
        assert_eq!(inner["proof"], hex::encode(mac.finalize().into_bytes()));
        state.metadata.lock().unwrap().push(inner);
        let rn = [0x33; 12];
        let response = json!({"sessionId":hex::encode([generation as u8;16]),"sessionKey":STANDARD.encode([0x99;32]),"serverTime":now(),"expiresIn":if mode=="expired" {1}else{1800}});
        let aad = format!(
            "ikun-hs-resp|v1|k1|t{ts}|{}|{}",
            hex::encode(public),
            hex::encode(rn)
        );
        return axum::Json(json!({"code":200,"nonce":STANDARD.encode(rn),"ciphertext":STANDARD.encode(seal(&resp,&rn,&serde_json::to_vec(&response).unwrap(),&aad))})).into_response();
    }
    let count = state.requests.fetch_add(1, Ordering::SeqCst);
    if mode == "stalled-request" {
        std::future::pending::<()>().await;
    }
    let sid = headers["x-sid"].to_str().unwrap();
    let nonce = decode::<12>(headers["x-nonce"].to_str().unwrap());
    let ts = headers["x-ts"].to_str().unwrap();
    state.nonces.lock().unwrap().push(STANDARD.encode(nonce));
    let query = uri.query().unwrap_or("");
    let aad = format!(
        "ikun-req|v1|{method}|{}|{query}|{sid}|{ts}|{}",
        uri.path(),
        hex::encode(nonce)
    );
    let sid_bytes = hex::decode(sid).unwrap();
    let c2s = key(&[0x99; 32], &sid_bytes, b"ikun-app-v1-c2s");
    let ciphertext = if method == Method::GET {
        assert!(body.is_empty());
        STANDARD
            .decode(headers["x-auth-tag"].to_str().unwrap())
            .unwrap()
    } else {
        assert_eq!(headers["content-type"], "application/octet-stream");
        body.to_vec()
    };
    let plain = open(&c2s, &nonce, &ciphertext, &aad);
    let input = if plain.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&plain).unwrap()
    };
    state.payloads.lock().unwrap().push(input.clone());
    if ["late-response", "late401"].contains(&mode.as_str()) {
        if uri.path() == "/app/slow" && state.slow_requests.fetch_add(1, Ordering::SeqCst) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            if mode == "late401" {
                return (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(json!({"needHandshake":true,"serverTime":now()+120000})),
                )
                    .into_response();
            }
        }
        if uri.path() == "/app/renew" && state.renew_requests.fetch_add(1, Ordering::SeqCst) == 0 {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"needHandshake":true})),
            )
                .into_response();
        }
    }
    if mode == "clock-then-renew" && count < 2 {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"serverTime":now()+120000,"needHandshake":count==1})),
        )
            .into_response();
    }
    if (count == 0 && ["renew", "clock", "both"].contains(&mode.as_str())) || mode == "repeat" {
        let mut v = json!({"code":401});
        if mode != "clock" {
            v["needHandshake"] = json!(true);
        }
        if mode != "renew" {
            v["serverTime"] = json!(now() + 120000);
        }
        return (StatusCode::UNAUTHORIZED, axum::Json(v)).into_response();
    }
    if mode == "redirect" {
        return (
            StatusCode::TEMPORARY_REDIRECT,
            [("location", "http://127.0.0.1:1/private")],
            "{}",
        )
            .into_response();
    }
    if mode == "unencrypted-success" {
        return axum::Json(json!({"code":200})).into_response();
    }
    let status = if uri.path() == "/app/error" { 403 } else { 200 };
    let rn = [0x55; 12];
    let aad = format!(
        "ikun-resp|v1|{method}|{}|{query}|{sid}|{status}|{}",
        uri.path(),
        hex::encode(rn)
    );
    let s2c = key(&[0x99; 32], &sid_bytes, b"ikun-app-v1-s2c");
    let value = json!({"code":status,"echo":input,"query":query});
    let mut ct = seal(&s2c, &rn, &serde_json::to_vec(&value).unwrap(), &aad);
    if mode == "bad-tag" {
        ct[0] ^= 1;
    }
    (
        StatusCode::from_u16(status).unwrap(),
        [
            ("X-Encrypted", "1".to_string()),
            ("X-Nonce", STANDARD.encode(rn)),
        ],
        ct,
    )
        .into_response()
}
