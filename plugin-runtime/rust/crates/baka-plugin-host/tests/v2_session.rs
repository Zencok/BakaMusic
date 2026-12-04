use baka_plugin_host::PluginHost;
use serde_json::{Value, json};
#[path = "support/session_fixture.rs"]
mod session_fixture;

async fn session_host(id: &str) -> PluginHost {
    let host = PluginHost::new(id).await.unwrap();
    host.load_v2_script(&format!(r#"// @baka-provider 2
module.exports={{manifest:{{apiVersion:2,kind:'provider',author:'Fixture',sourceId:'fixture.v1',id:{id:?},name:'Session fixture',version:'1.0.0',capabilities:['media.resolve']}},handlers:{{media:{{resolve:async(r,sdk)=>{{
switch(r.action) {{
case 'open': return sdk.session.open(r.config);
case 'close': sdk.session.close(r.handle); return true;
case 'request': return sdk.session.request(r.handle,r.request);
case 'abort': {{ const task=sdk.session.start(r.handle,r.request);task.abort();return task.promise; }}
case 'closePending': {{ const task=sdk.session.start(r.handle,r.request);sdk.session.close(r.handle);return task.promise; }}
case 'shape': return {{frozen:Object.isFrozen(sdk.session),version:sdk.session.protocolVersion}};
}}
}}}}}}}};"#)).await.unwrap();
    host
}

async fn call(host: &PluginHost, request: Value) -> Result<Value, String> {
    host.call_entry("media.resolve", &[request])
        .await
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn session_sdk_is_lazy_isolated_and_cancellable_before_polling() {
    // No server consumes connections: every operation below must remain local.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let config = json!({"baseUrl":origin,"keyVer":1,"serverPublicKey":"09".to_owned()+&"00".repeat(31),"proofSecret":"21".repeat(32),"deviceId":"fixture-device"});
    let host = session_host("org.example.session-lazy").await;
    assert_eq!(
        call(&host, json!({"action":"shape"})).await.unwrap(),
        json!({"frozen":true,"version":1})
    );
    let handle = call(&host, json!({"action":"open","config":config}))
        .await
        .unwrap();
    let request = json!({"method":"POST","path":"/app/getUrl","body":{"authst":"fixture-user"}});

    // Actual metadata is mandatory; opening a handle does not need it.
    let error = call(
        &host,
        json!({"action":"request","handle":handle,"request":request}),
    )
    .await
    .unwrap_err();
    assert!(
        error.contains("installed_app_version_unavailable"),
        "{error}"
    );
    baka_plugin_host::app_identity::set_installed_app_version(Some("9.8.7+654")).unwrap();
    for action in ["abort", "closePending"] {
        let error = call(
            &host,
            json!({"action":action,"handle":handle,"request":request}),
        )
        .await
        .unwrap_err();
        assert!(error.contains("cancelled"), "{error}");
    }
    assert!(
        call(
            &host,
            json!({"action":"request","handle":handle,"request":request})
        )
        .await
        .unwrap_err()
        .contains("invalid session handle")
    );
    let other = session_host("org.example.session-other").await;
    let handle = call(&host, json!({"action":"open","config":config}))
        .await
        .unwrap();
    assert!(
        call(
            &other,
            json!({"action":"request","handle":handle,"request":request})
        )
        .await
        .unwrap_err()
        .contains("invalid session handle")
    );
    assert!(
        listener.accept().is_err(),
        "unexpected eager network activity"
    );

    for field in ["platform", "appVer"] {
        let mut invalid = config.clone();
        invalid[field] = json!("override");
        assert!(
            call(&host, json!({"action":"open","config":invalid}))
                .await
                .is_err()
        );
    }
    call(&host, json!({"action":"close","handle":handle}))
        .await
        .unwrap();
    let mut handles = Vec::new();
    for _ in 0..16 {
        handles.push(
            call(&host, json!({"action":"open","config":config}))
                .await
                .unwrap(),
        );
    }
    assert!(
        call(&host, json!({"action":"open","config":config}))
            .await
            .unwrap_err()
            .contains("handle limit")
    );
    for handle in handles {
        call(&host, json!({"action":"close","handle":handle}))
            .await
            .unwrap();
    }
    assert!(listener.accept().is_err());

    // Exercise the real encrypted peer through the lean production SDK.
    let fixture = session_fixture::Fixture::start().await;
    let handle = call(&host, json!({"action":"open","config":fixture.config()}))
        .await
        .unwrap();
    assert_eq!(fixture.handshakes(), 0);
    let response = call(
        &host,
        json!({"action":"request","handle":handle,"request":request}),
    )
    .await
    .unwrap();
    assert_eq!(response["body"]["echo"]["authst"], "fixture-user");
    assert_eq!(fixture.handshakes(), 1);
    let metadata = fixture.observed.metadata.lock().unwrap()[0].clone();
    assert_eq!(metadata["platform"], baka_plugin_host::app_identity::installed_app_platform().unwrap());
    assert_eq!(metadata["appVer"], "9.8.7+654");
    let response = call(&host,json!({"action":"request","handle":handle,"request":{"method":"GET","path":"/app/status","query":"source=am&name=a%2Bb"}})).await.unwrap();
    assert_eq!(response["body"]["query"], "source=am&name=a%2Bb");
    assert_eq!(fixture.handshakes(), 1, "warm requests reuse the session");
    let response = call(&host,json!({"action":"request","handle":handle,"request":{"method":"POST","path":"/app/error","body":{}}})).await.unwrap();
    assert_eq!(
        response["status"], 403,
        "authenticated HTTP errors remain visible to plugin business handling"
    );
    fixture.mode("bad-tag");
    assert!(
        call(
            &host,
            json!({"action":"request","handle":handle,"request":request})
        )
        .await
        .unwrap_err()
        .contains("authentication failed")
    );
    call(&host, json!({"action":"close","handle":handle}))
        .await
        .unwrap();

    // Unload while the native handshake is blocked must terminate promptly.
    let stalled = session_fixture::Fixture::start().await;
    stalled.mode("stalled-handshake");
    let handle = call(&host, json!({"action":"open","config":stalled.config()}))
        .await.unwrap();
    let pending = call(&host, json!({"action":"request","handle":handle,"request":request}));
    let stop = async {
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while stalled.handshakes() == 0 { tokio::task::yield_now().await; }
        }).await.unwrap();
        host.shutdown();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(pending, stop)
    }).await.expect("host unload must cancel session transport");
    assert!(result.is_err());
    assert!(call(&host, json!({"action":"open","config":stalled.config()})).await.is_err());
}
