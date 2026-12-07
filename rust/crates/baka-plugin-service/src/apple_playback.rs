//! Desktop adapter for provider-owned Apple sources. No source credentials enter RPC.
use baka_core::workspace::NetworkCapability;
use baka_plugin_host::{
    PluginHost, plugin_network::PluginNetwork, workspace_transport::WorkspaceRequestGuard,
};
use baka_proxy::{MediaProxy, apple::KeyProvider};
use futures_util::{FutureExt, future::BoxFuture};
use serde_json::{Value, json};
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tokio::sync::OnceCell;

pub struct PlaybackContext {
    active: AtomicBool,
    network: PluginNetwork,
    proxy_url: Option<String>,
    proxy: OnceCell<MediaProxy>,
}

impl PlaybackContext {
    pub fn new(network: PluginNetwork, proxy_url: Option<String>) -> Self {
        Self {
            active: AtomicBool::new(true),
            network,
            proxy_url,
            proxy: OnceCell::new(),
        }
    }

    pub fn stop(&self) {
        self.active.store(false, Ordering::Release);
        if let Some(proxy) = self.proxy.get() {
            proxy.clear();
        }
    }

    fn check(&self) -> Result<(), String> {
        if self.active.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err("apple_provider_retired".into())
        }
    }

    pub async fn resolve(
        self: &Arc<Self>,
        host: Arc<PluginHost>,
        source: Value,
        request: Value,
    ) -> Result<Value, String> {
        self.check()?;
        let manifest = host
            .manifest()
            .await
            .map_err(|_| "apple_provider_unavailable")?;
        if manifest["kind"] != "provider"
            || !manifest["capabilities"]
                .as_array()
                .is_some_and(|items| items.iter().any(|v| v == "media.license"))
        {
            return Err("apple_provider_missing_license_capability".into());
        }
        let admitted = self.network.admit(NetworkCapability::Stream)?;
        let guard = admitted.guard();
        let provider = Arc::new(Provider {
            revision: host.account_revision(),
            host,
            owner: Arc::downgrade(self),
            guard: guard.clone(),
            request,
        });
        let proxy = self
            .proxy
            .get_or_try_init(|| async {
                let proxy = MediaProxy::start().await?;
                proxy.configure(self.proxy_url.as_deref())?;
                Ok::<_, String>(proxy)
            })
            .await?;
        self.check()?;
        let result = admitted
            .run(proxy.resolve_apple(source, provider.clone(), &guard))
            .await?;
        if let Err(error) = provider.check() {
            if let Some(url) = result["url"].as_str() {
                proxy.release(url);
            }
            return Err(error);
        }
        Ok(result)
    }
}

struct Provider {
    owner: Weak<PlaybackContext>,
    host: Arc<PluginHost>,
    revision: u64,
    guard: WorkspaceRequestGuard,
    request: Value,
}
impl Provider {
    async fn call(&self, capability: &str, request: Value) -> Result<Value, String> {
        self.check()?;
        let followup = self.guard.admit_followup()?;
        let result = followup
            .run(async {
                tokio::time::timeout(
                    Duration::from_secs(15),
                    self.host.call_entry(capability, &[request]),
                )
                .await
                .map_err(|_| "apple_callback_timed_out".to_owned())?
                .map_err(|_| "apple_callback_failed".to_owned())
            })
            .await?;
        self.check()?;
        Ok(result)
    }
}
impl KeyProvider for Provider {
    fn key(&self, request: Value) -> BoxFuture<'_, Result<Value, String>> {
        self.call("media.license", json!({"payload":request}))
            .boxed()
    }
    fn refresh(&self) -> BoxFuture<'_, Result<Value, String>> {
        self.call("media.resolve", self.request.clone()).boxed()
    }
    fn check(&self) -> Result<(), String> {
        self.owner
            .upgrade()
            .ok_or("apple_provider_retired")?
            .check()?;
        if self.host.account_revision() != self.revision {
            return Err("apple_account_changed".into());
        }
        self.guard.publish(|| Ok(()))
    }
}
