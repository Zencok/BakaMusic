#[path = "support/session_fixture.rs"]
mod session_fixture;
use baka_plugin_host::{
    plugin_network::PluginNetwork,
    session_protocol::{SessionClient, SessionConfig, SessionRequest},
};
use serde_json::{Value, json};
use session_fixture::Fixture;
fn client(f: &Fixture) -> SessionClient {
    SessionClient::new(
        serde_json::from_value(f.config()).unwrap(),
        PluginNetwork::default(),
    )
    .unwrap()
}
fn request(method: &str, path: &str) -> SessionRequest {
    serde_json::from_value(json!({"method":method,"path":path,"query":"","timeoutMs":5000}))
        .unwrap()
}
#[tokio::test]
async fn lazy_reuse_get_post_and_encrypted_errors() {
    let f = Fixture::start().await;
    let c = client(&f);
    assert_eq!(f.handshakes(), 0);
    let mut r = request("GET", "/app/status");
    r.query = "source=am&x=%2F&x=2".into();
    let value = c.request(r, "9.8.7").await.unwrap();
    assert_eq!(value.body["query"], "source=am&x=%2F&x=2");
    let mut r = request("POST", "/app/echo");
    r.body = Some(json!({"authst":"synthetic-account","unicode":"音楽"}));
    assert_eq!(
        c.request(r, "9.8.7").await.unwrap().body["echo"]["unicode"],
        "音楽"
    );
    let error = c
        .request(request("POST", "/app/error"), "9.8.7")
        .await
        .unwrap();
    assert_eq!(error.status, 403);
    assert_eq!(error.body["code"], 403);
    assert_eq!(f.handshakes(), 1);
    assert_eq!(f.requests(), 3);
    assert_eq!(f.observed.metadata.lock().unwrap()[0]["appVer"], "9.8.7");
    let nonces = f.observed.nonces.lock().unwrap();
    assert_eq!(
        nonces
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        3
    );
}
#[tokio::test]
async fn concurrent_requests_share_one_lazy_handshake() {
    let f = Fixture::start().await;
    let c = client(&f);
    let (a, b, d) = tokio::join!(
        c.request(request("GET", "/app/status"), "2.1"),
        c.request(request("POST", "/app/echo"), "2.1"),
        c.request(request("POST", "/app/error"), "2.1")
    );
    assert!(a.is_ok() && b.is_ok() && d.is_ok());
    assert_eq!(f.handshakes(), 1);
    assert_eq!(f.requests(), 3);
}
#[tokio::test]
async fn recovery_is_bounded_including_simultaneous_flags() {
    for (mode, handshakes, requests) in [
        ("renew", 2, 2),
        ("clock", 1, 2),
        ("both", 2, 2),
        ("clock-then-renew", 2, 3),
        ("handshake-clock", 2, 1),
        ("repeat", 2, 2),
    ] {
        let f = Fixture::start().await;
        f.mode(mode);
        let c = client(&f);
        let value = c
            .request(request("GET", "/app/status"), "1.0")
            .await
            .unwrap();
        assert_eq!(
            value.status,
            if mode == "repeat" { 401 } else { 200 },
            "{mode}"
        );
        assert_eq!(f.handshakes(), handshakes, "{mode}");
        assert_eq!(f.requests(), requests, "{mode}");
    }
}
#[tokio::test]
async fn keys_are_isolated_expiry_and_installed_version_renew() {
    let f = Fixture::start().await;
    let a = client(&f);
    let b = client(&f);
    a.request(request("GET", "/app/status"), "1.0")
        .await
        .unwrap();
    b.request(request("GET", "/app/status"), "1.0")
        .await
        .unwrap();
    assert_eq!(f.handshakes(), 2);
    a.request(request("GET", "/app/status"), "1.1")
        .await
        .unwrap();
    assert_eq!(f.handshakes(), 3);
    let expired = Fixture::start().await;
    expired.mode("expired");
    let c = client(&expired);
    c.request(request("GET", "/app/status"), "1").await.unwrap();
    c.request(request("GET", "/app/status"), "1").await.unwrap();
    assert_eq!(expired.handshakes(), 2);
}
#[tokio::test]
async fn authentication_failure_does_not_retry_or_leak_and_redirects_stay_local() {
    let f = Fixture::start().await;
    f.mode("bad-tag");
    let c = client(&f);
    let error = c
        .request(request("POST", "/app/echo"), "1")
        .await
        .unwrap_err();
    assert_eq!(error, "Session response authentication failed");
    assert_eq!(f.requests(), 1);
    f.mode("redirect");
    assert_eq!(
        c.request(request("GET", "/app/status"), "1")
            .await
            .unwrap()
            .status,
        307
    );
    assert_eq!(f.requests(), 2);
    f.mode("unencrypted-success");
    assert_eq!(
        c.request(request("GET", "/app/status"), "1")
            .await
            .unwrap_err(),
        "Session response encryption required"
    );
    assert_eq!(f.requests(), 3);
}
#[tokio::test]
async fn concurrent_rollover_keeps_response_snapshot_and_ignores_stale_invalidation() {
    for mode in ["late-response", "late401"] {
        let f = Fixture::start().await;
        f.mode(mode);
        let c = client(&f);
        let slow = c.request(request("GET", "/app/slow"), "1");
        let fast = async {
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                while f.requests() == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            c.request(request("POST", "/app/renew"), "1").await
        };
        let (slow, fast) = tokio::join!(slow, fast);
        assert_eq!(slow.unwrap().status, 200, "{mode}");
        assert_eq!(fast.unwrap().status, 200, "{mode}");
        assert_eq!(f.handshakes(), 2, "{mode}");
    }
}
#[tokio::test]
async fn cancelled_handshake_releases_singleflight_and_can_retry() {
    let f = Fixture::start().await;
    f.mode("stalled-handshake");
    let c = client(&f);
    let mut pending = Box::pin(c.request(request("GET", "/app/status"), "1"));
    tokio::select! {
        result = &mut pending => panic!("stalled handshake unexpectedly settled: {result:?}"),
        _ = async {
            tokio::time::timeout(std::time::Duration::from_secs(4),async {
                while f.handshakes() == 0 {tokio::task::yield_now().await;}
            }).await.unwrap();
        } => {}
    }
    drop(pending);
    assert_eq!(f.handshakes(), 1);
    f.mode("normal");
    assert_eq!(
        c.request(request("GET", "/app/status"), "1")
            .await
            .unwrap()
            .status,
        200
    );
    assert_eq!(f.handshakes(), 2);
    f.mode("stalled-request");
    let mut r = request("GET", "/app/status");
    r.timeout_ms = Some(80);
    assert_eq!(
        c.request(r, "1").await.unwrap_err(),
        "Session request timed out"
    );
}
#[tokio::test]
async fn invalid_targets_and_overrides_do_not_perform_io() {
    let f = Fixture::start().await;
    let c = client(&f);
    for (method, path) in [
        ("PUT", "/app/test"),
        ("GET", "//example.com/app/test"),
        ("GET", "/app/../outside"),
        ("GET", "/app/test?x=1"),
        ("GET", "/app/handshake"),
    ] {
        assert!(c.request(request(method, path), "1").await.is_err());
    }
    assert!(c.request(request("GET", "/app/status"), "").await.is_err());
    let mut config = f.config();
    config["platform"] = json!("windows");
    assert!(serde_json::from_value::<SessionConfig>(config).is_err());
    let mut config = f.config();
    config["serverPublicKey"] = json!("00");
    assert!(
        SessionClient::new(
            serde_json::from_value(config).unwrap(),
            PluginNetwork::default()
        )
        .is_err()
    );
    assert_eq!(f.handshakes(), 0);
    let mut r = request("POST", "/app/echo");
    r.body = Some(Value::String("x".repeat(1024 * 1024)));
    assert!(c.request(r, "1").await.is_err());
    assert_eq!(f.handshakes(), 0);
}
