//! Production SDK session ownership through real encrypted HTTP and stalled TCP sockets.
#[path = "support/session_fixture.rs"]
mod session_fixture;

use baka_plugin_host::{
    PluginHost, plugin_network::PluginNetwork, workspace_transport::WorkspaceTransport,
};
use serde_json::{Value, json};
use session_fixture::Fixture;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::oneshot,
};

const DEADLINE: Duration = Duration::from_secs(5);

async fn host(network: PluginNetwork) -> Arc<PluginHost> {
    baka_plugin_host::app_identity::set_installed_app_version(Some("9.8.7+654")).unwrap();
    let host = PluginHost::new_with_network("org.example.session-lifecycle", network)
        .await
        .unwrap();
    host.load_v2_script(r#"// @baka-provider 2
module.exports={manifest:{apiVersion:2,kind:'provider',author:'Fixture',sourceId:'fixture.v1',id:'org.example.session-lifecycle',name:'Session lifecycle',version:'1.0.0',capabilities:['media.resolve']},handlers:{media:{resolve:async(r,sdk)=>{
 globalThis.session=sdk.session;
 switch(r.action){
 case 'init':return true;
 case 'open':return sdk.session.open(r.config);
 case 'request':return sdk.session.request(r.handle,r.request);
 case 'result':return await globalThis.result;
 case 'catchFollowup':
   try {await sdk.session.request(r.handle,r.request)} catch(error) {
     globalThis.firstFailure=String(error);
     try {await sdk.session.request(r.handle,r.request);globalThis.followup='unexpected success'}
     catch(error) {globalThis.followup=String(error)}
   }
   return true;
 }
}}}};"#).await.unwrap();
    host.call_entry("media.resolve", &[json!({"action":"init"})])
        .await
        .unwrap();
    Arc::new(host)
}
async fn call(host: &PluginHost, value: Value) -> Result<Value, String> {
    tokio::time::timeout(DEADLINE, host.call_entry("media.resolve", &[value]))
        .await
        .expect("SDK call deadline")
        .map_err(|e| e.to_string())
}
fn options() -> Value {
    json!({"method":"POST","path":"/app/echo","body":{"authst":"synthetic-lifecycle-account"}})
}
async fn open(host: &PluginHost, config: Value) -> Value {
    call(host, json!({"action":"open","config":config}))
        .await
        .unwrap()
}
async fn start_background(host: &PluginHost, handle: &Value) {
    host.eval_json(&format!("Boolean((()=>{{globalThis.task=session.start({},{});globalThis.result=task.promise.then(()=> 'unexpected success',error=>error.message)}})())",handle,options())).await.unwrap();
}

async fn start_until_arrived(host: &PluginHost, handle: &Value, peer: &mut HeldPeer) {
    let driver = tokio::spawn(host.background_driver());
    start_background(host, handle).await;
    peer.wait_arrived().await;
    // The cancellation assertions below run with the JS driver parked.
    driver.abort();
    let _ = driver.await;
}

/// Relays the real handshake, then consumes and holds a complete encrypted
/// business request. EOF/reset proves native socket disposal independently of
/// QuickJS promise polling. The listener remains alive to count forbidden retries.
struct HeldPeer {
    fixture: Fixture,
    config: Value,
    arrived: oneshot::Receiver<()>,
    closed: oneshot::Receiver<()>,
    received: Arc<AtomicUsize>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for HeldPeer {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl HeldPeer {
    async fn start() -> Self {
        let fixture = Fixture::start().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = fixture.config();
        config["baseUrl"] = json!(format!("http://{}", listener.local_addr().unwrap()));
        let upstream = fixture.base_url.clone();
        let (arrived, arrival) = oneshot::channel();
        let (closed, closure) = oneshot::channel();
        let received = Arc::new(AtomicUsize::new(0));
        let counter = received.clone();
        let server = tokio::spawn(async move {
            let mut arrived = Some(arrived);
            let mut closed = Some(closed);
            let mut handshake_sockets = Vec::new();
            let client = baka_plugin_host::http_client_builder()
                .no_proxy()
                .build()
                .unwrap();
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut data = Vec::new();
                let mut chunk = [0; 4096];
                let header_end = loop {
                    let n = socket.read(&mut chunk).await.unwrap();
                    assert!(n > 0, "request closed before headers");
                    data.extend_from_slice(&chunk[..n]);
                    if let Some(index) = data.windows(4).position(|v| v == b"\r\n\r\n") {
                        break index + 4;
                    }
                    assert!(data.len() < 16384, "request headers too large");
                };
                let headers = std::str::from_utf8(&data[..header_end]).unwrap();
                let path = headers
                    .lines()
                    .next()
                    .unwrap()
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .to_owned();
                let length = headers
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                    .map(|(_, value)| value.trim().parse::<usize>().unwrap())
                    .unwrap_or(0);
                assert!(length <= 1024 * 1024 + 16);
                while data.len() < header_end + length {
                    let n = socket.read(&mut chunk).await.unwrap();
                    assert!(n > 0, "request closed before body");
                    data.extend_from_slice(&chunk[..n]);
                }
                counter.fetch_add(1, Ordering::SeqCst);
                if path == "/app/handshake" {
                    let response = client
                        .post(format!("{upstream}/app/handshake"))
                        .header("content-type", "application/json")
                        .body(data[header_end..header_end + length].to_vec())
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(response.status(), 200);
                    let body = response.bytes().await.unwrap();
                    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).as_bytes()).await.unwrap();
                    socket.write_all(&body).await.unwrap();
                    // Keep the response socket alive while native consumes it.
                    // Connection: close prevents reuse without a close/read race.
                    handshake_sockets.push(socket);
                    continue;
                }
                if let Some(arrived) = arrived.take() {
                    let _ = arrived.send(());
                }
                let disposed = match socket.read(&mut [0]).await {
                    Ok(0) => true,
                    Err(error) => matches!(
                        error.kind(),
                        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                    ),
                    _ => false,
                };
                assert!(disposed, "cancelled session retained its socket");
                if let Some(closed) = closed.take() {
                    let _ = closed.send(());
                }
            }
        });
        Self {
            fixture,
            config,
            arrived: arrival,
            closed: closure,
            received,
            server,
        }
    }
    async fn wait_arrived(&mut self) {
        tokio::time::timeout(DEADLINE, &mut self.arrived)
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "encrypted business request never arrived: {error}; handshakes={}, received={}",
                    self.fixture.handshakes(),
                    self.received.load(Ordering::SeqCst)
                )
            })
            .unwrap();
        assert_eq!(self.fixture.handshakes(), 1);
    }
    async fn wait_closed(&mut self) {
        tokio::time::timeout(DEADLINE, &mut self.closed)
            .await
            .expect("cancelled native socket remained open")
            .unwrap();
    }
    fn assert_no_followup(&self) {
        assert_eq!(
            self.fixture.handshakes(),
            1,
            "cancelled owner renewed its session"
        );
        assert_eq!(
            self.received.load(Ordering::SeqCst),
            2,
            "cancelled owner opened another request"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_abort_and_close_dispose_inflight_sdk_transport_without_a_js_driver() {
    for close in [false, true] {
        let mut peer = HeldPeer::start().await;
        let host = host(PluginNetwork::default()).await;
        let handle = open(&host, peer.config.clone()).await;
        start_until_arrived(&host, &handle, &mut peer).await;
        host.eval_json(&if close {
            format!("Boolean(session.close({handle}))")
        } else {
            "Boolean(task.abort())".into()
        })
        .await
        .unwrap();
        peer.wait_closed().await;
        assert_eq!(
            call(&host, json!({"action":"result"})).await.unwrap(),
            "session_request_cancelled"
        );
        if close {
            let error = call(
                &host,
                json!({"action":"request","handle":handle,"request":options()}),
            )
            .await
            .unwrap_err();
            assert!(error.contains("invalid session handle"), "{error}");
        } else {
            // Repeated abort must remain harmless after native settlement.
            host.eval_json("Boolean(task.abort())").await.unwrap();
        }
        peer.assert_no_followup();
        host.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_the_entry_closes_transport_and_blocks_its_catch_followup() {
    let mut peer = HeldPeer::start().await;
    let host = host(PluginNetwork::default()).await;
    let handle = open(&host, peer.config.clone()).await;
    let caller = host.clone();
    let pending = tokio::spawn(async move {
        caller
            .call_entry(
                "media.resolve",
                &[json!({"action":"catchFollowup","handle":handle,"request":options()})],
            )
            .await
    });
    peer.wait_arrived().await;
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    peer.wait_closed().await;
    let driver = tokio::spawn(host.background_driver());
    tokio::time::timeout(DEADLINE, async {
        loop {
            if host
                .eval_json("typeof globalThis.followup === 'string'")
                .await
                .unwrap()
                == true
            {
                break;
            }
            futures_timer::Delay::new(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("retired catch continuation did not settle");
    let error = host.eval_json("globalThis.followup").await.unwrap();
    assert!(error.as_str().unwrap().contains("cancel"), "{error}");
    peer.assert_no_followup();
    host.shutdown();
    driver.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_shutdown_disposes_background_session_without_polling_js() {
    let mut peer = HeldPeer::start().await;
    let host = host(PluginNetwork::default()).await;
    let handle = open(&host, peer.config.clone()).await;
    start_until_arrived(&host, &handle, &mut peer).await;
    host.shutdown();
    peer.wait_closed().await;
    assert!(
        call(
            &host,
            json!({"action":"request","handle":handle,"request":options()})
        )
        .await
        .is_err()
    );
    peer.assert_no_followup();
}

fn command(workspace: &WorkspaceTransport, value: Value) -> Value {
    workspace
        .command(json!({"version":1,"command":value}))
        .unwrap()
}
fn transition(workspace: &WorkspaceTransport, value: Value) {
    let revision = command(workspace, json!({"op":"snapshot"}))["revision"].clone();
    command(
        workspace,
        json!({"op":"commit","revision":revision,"transition":value}),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_switch_revokes_inflight_session_and_blocks_new_handshakes() {
    let workspace = WorkspaceTransport::default();
    command(&workspace, json!({"op":"restore","preferences":null}));
    transition(&workspace, json!({"type":"unlock","confirmed":true}));
    transition(&workspace, json!({"type":"switch","mode":"online"}));
    let mut peer = HeldPeer::start().await;
    let host = host(PluginNetwork::with_workspace(workspace.clone())).await;
    let handle = open(&host, peer.config.clone()).await;
    start_until_arrived(&host, &handle, &mut peer).await;
    transition(&workspace, json!({"type":"switch","mode":"local"}));
    peer.wait_closed().await;
    let result = call(&host, json!({"action":"result"})).await.unwrap();
    assert!(
        result
            .as_str()
            .unwrap()
            .contains("workspace_request_cancelled"),
        "{result}"
    );
    // A newly opened handle also remains local; admission precedes its first handshake.
    let fresh = open(&host, peer.config.clone()).await;
    for handle in [handle, fresh] {
        let error = call(
            &host,
            json!({"action":"request","handle":handle,"request":options()}),
        )
        .await
        .unwrap_err();
        assert!(error.contains("workspace_"), "{error}");
    }
    peer.assert_no_followup();
    host.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn warm_sessions_follow_proxy_changes_and_recover_after_proxy_removal() {
    let fixture = Fixture::start().await;
    let network = PluginNetwork::default();
    let host = host(network.clone()).await;
    let handle = open(&host, fixture.config()).await;
    let request = json!({"action":"request","handle":handle,"request":options()});
    call(&host, request.clone()).await.unwrap();
    assert_eq!(fixture.handshakes(), 1);
    assert_eq!(fixture.requests(), 1);
    // Reserve the endpoint while configuring, then close it to guarantee a local refusal.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    network.configure(Some(&proxy), false).unwrap();
    drop(listener);
    let error = call(&host, request.clone()).await.unwrap_err();
    assert!(error.contains("Session transport failed"), "{error}");
    assert_eq!(
        fixture.requests(),
        1,
        "cached direct client bypassed the changed proxy"
    );
    assert_eq!(fixture.handshakes(), 1);
    network.configure(None, false).unwrap();
    assert_eq!(call(&host, request).await.unwrap()["status"], 200);
    assert_eq!(fixture.requests(), 2);
    assert_eq!(
        fixture.handshakes(),
        1,
        "transport failure discarded a valid session"
    );
    host.shutdown();
}
