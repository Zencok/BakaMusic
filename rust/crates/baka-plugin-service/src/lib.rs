//! In-process desktop orchestration for strict V2 QuickJS plugins, LX imports,
//! and provider-owned Apple HLS loopback streams.

mod apple_playback;
mod encrypted_proxy;
mod lx_adapter_refresh;
mod lx_v2_migration;
pub mod remote_fetch;

use baka_core::BakaError;
use baka_plugin_host::{PluginHost, plugin_network::PluginNetwork};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use thiserror::Error;
use tokio::sync::OnceCell;

pub const RUNTIME_NAME: &str = "rust-quickjs-v2";
pub const PROTOCOL_VERSION: u32 = 2;
pub const DEFAULT_SEARCH_LIMIT: u64 = 30;

/// Register the desktop application's installed package version for V2 `sdk.session` handshakes.
pub fn set_installed_app_version(version: Option<&str>) -> std::result::Result<(), String> {
    baka_plugin_host::app_identity::set_installed_app_version(version)
}
const MAX_SOURCE_BYTES: usize = baka_plugin_host::limits::PLUGIN_SOURCE_BYTES;
const STANDARD_INVOKE_TIMEOUT_SECS: u64 = 30;
const LX_INVOKE_TIMEOUT_SECS: u64 = 130;

#[derive(Debug, Clone, Serialize, Deserialize, Error)]
#[error("{message}")]
pub struct PluginServiceError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_code: Option<String>,
}

impl PluginServiceError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: baka_logging::redact(&message.into()),
            failure_code: None,
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_params", message)
    }

    pub fn not_loaded(plugin_id: &str) -> Self {
        Self::new("not_loaded", format!("Plugin '{plugin_id}' is not loaded"))
    }
}

impl From<BakaError> for PluginServiceError {
    fn from(error: BakaError) -> Self {
        match error {
            BakaError::PluginFailure { code } => Self {
                code: "plugin_failure".into(),
                message: format!("Plugin capability failed ({code})"),
                failure_code: Some(code),
            },
            BakaError::Js { message, .. } if message == "plugin_host_stopped" => {
                Self::new("host_stopped", "Plugin context was stopped")
            }
            other => Self::new("plugin_error", other.to_string()),
        }
    }
}

pub type Result<T> = std::result::Result<T, PluginServiceError>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginDescriptor {
    pub id: String,
    pub manifest: Value,
    pub protocol_version: u32,
    pub runtime: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadPluginRequest {
    pub plugin_id: String,
    pub code: String,
    #[serde(default = "default_object")]
    pub settings: Value,
    pub storage_root: PathBuf,
    #[serde(default)]
    pub proxy_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRequest {
    pub plugin_id: String,
    pub query: String,
    pub kind: String,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u64>,
    #[serde(default)]
    pub context: Option<Value>,
}

fn default_object() -> Value {
    json!({})
}

fn converted_lx(manifest: &Value) -> bool {
    manifest["kind"] == "resolver"
        && manifest["conversion"]["format"] == "lx-to-v2"
        && manifest["conversion"]["version"] == 1
}

fn make_descriptor(id: impl Into<String>, manifest: Value) -> PluginDescriptor {
    PluginDescriptor {
        id: id.into(),
        manifest,
        protocol_version: PROTOCOL_VERSION,
        runtime: RUNTIME_NAME.into(),
    }
}

#[derive(Default)]
struct ImportState {
    stopped: bool,
    hosts: Vec<Weak<PluginHost>>,
}

#[derive(Default)]
pub(crate) struct ImportScope(Mutex<ImportState>);

impl ImportScope {
    pub(crate) fn observe(&self, host: &Arc<PluginHost>) -> std::result::Result<(), String> {
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if state.stopped {
            host.shutdown();
            return Err("Plugin import was retired".into());
        }
        state.hosts.push(Arc::downgrade(host));
        Ok(())
    }

    pub(crate) fn stop(&self) {
        let mut state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        state.stopped = true;
        for host in std::mem::take(&mut state.hosts)
            .into_iter()
            .filter_map(|host| host.upgrade())
        {
            host.shutdown();
        }
    }
}

pub(crate) struct Provisional(pub(crate) Option<Arc<PluginHost>>);

impl Drop for Provisional {
    fn drop(&mut self) {
        if let Some(host) = self.0.take() {
            host.shutdown();
        }
    }
}

struct ImportGuard(Arc<ImportScope>);

impl Drop for ImportGuard {
    fn drop(&mut self) {
        self.0.stop();
    }
}

#[derive(Default)]
struct Registry {
    hosts: HashMap<String, Arc<PluginHost>>,
    descriptors: HashMap<String, PluginDescriptor>,
    playback: HashMap<String, Arc<apple_playback::PlaybackContext>>,
    loading: HashMap<String, Weak<PluginHost>>,
    generations: HashMap<String, u64>,
    imports: Vec<Weak<ImportScope>>,
    next_generation: u64,
}

#[derive(Default)]
pub struct PluginService {
    registry: Mutex<Registry>,
    encrypted_proxy: OnceCell<Arc<encrypted_proxy::EncryptedStreamProxy>>,
}

impl PluginService {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn inspect(&self, code: &str, settings: Value) -> Result<PluginDescriptor> {
        if !settings.is_object() {
            return Err(PluginServiceError::invalid("Settings must be an object"));
        }
        if code.len() > MAX_SOURCE_BYTES {
            return Err(PluginServiceError::invalid("Plugin exceeds 32 MB"));
        }
        let source = lx_adapter_refresh::refresh(code);
        let manifest = PluginHost::inspect_source(&source, settings).await?;
        let id = manifest["id"]
            .as_str()
            .ok_or_else(|| PluginServiceError::invalid("Validated manifest missing id"))?
            .to_owned();
        Ok(make_descriptor(id, manifest))
    }

    pub async fn prepare_import(&self, request: &Value) -> Result<Value> {
        let scope = Arc::new(ImportScope::default());
        {
            let mut reg = self.registry.lock().unwrap_or_else(|p| p.into_inner());
            reg.imports.retain(|weak| weak.strong_count() > 0);
            reg.imports.push(Arc::downgrade(&scope));
        }
        let _guard = ImportGuard(scope.clone());
        let network = PluginNetwork::default();
        let proxy = request.get("proxyUrl");
        if proxy.is_some_and(|value| !value.is_null() && !value.is_string()) {
            return Err(PluginServiceError::invalid("Proxy URL must be a string"));
        }
        network
            .configure(proxy.and_then(Value::as_str), false)
            .map_err(PluginServiceError::invalid)?;
        lx_v2_migration::prepare_import(request, network, &scope)
            .await
            .map_err(|message| PluginServiceError::new("plugin_import", message))
    }

    pub async fn load(&self, input: LoadPluginRequest) -> Result<PluginDescriptor> {
        if !input.settings.is_object() {
            return Err(PluginServiceError::invalid("Settings must be an object"));
        }
        if input.code.len() > MAX_SOURCE_BYTES {
            return Err(PluginServiceError::invalid("Plugin exceeds 32 MB"));
        }
        if !Path::new(&input.storage_root).is_absolute() {
            return Err(PluginServiceError::invalid("Storage root must be absolute"));
        }

        let generation = self.begin_load(&input.plugin_id);
        let network = PluginNetwork::default();
        network
            .configure(input.proxy_url.as_deref(), false)
            .map_err(PluginServiceError::invalid)?;

        let host = Arc::new(
            PluginHost::new_with_network(input.plugin_id.clone(), network.clone()).await?,
        );
        let playback = Arc::new(apple_playback::PlaybackContext::new(
            network,
            input.proxy_url,
        ));
        let mut provisional = Provisional(Some(host.clone()));
        self.observe_load(&input.plugin_id, generation, &host)?;

        host.configure_storage(&input.storage_root).await?;
        host.eval(&format!("globalThis.env={};", input.settings))
            .await?;
        let source = lx_adapter_refresh::refresh(&input.code);
        host.load_v2_script(&source).await?;
        host.eval("delete globalThis.env").await?;
        let manifest = host.manifest().await?;
        let manifest_id = manifest["id"].as_str().unwrap_or_default();
        if manifest_id != input.plugin_id {
            return Err(PluginServiceError::invalid(format!(
                "Loaded manifest id '{manifest_id}' does not match '{}'",
                input.plugin_id
            )));
        }

        let descriptor = make_descriptor(input.plugin_id.clone(), manifest);
        self.publish(
            &input.plugin_id,
            generation,
            host.clone(),
            descriptor.clone(),
            playback,
        )?;
        provisional.0 = None;
        tokio::spawn(host.background_driver());
        Ok(descriptor)
    }

    pub fn list_loaded(&self) -> Vec<PluginDescriptor> {
        let reg = self.registry.lock().unwrap_or_else(|p| p.into_inner());
        let mut list: Vec<_> = reg.descriptors.values().cloned().collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }

    pub async fn invoke(
        &self,
        plugin_id: &str,
        capability: &str,
        request: Value,
    ) -> Result<Value> {
        if !request.is_object() {
            return Err(PluginServiceError::invalid(
                "Capability request must be an object",
            ));
        }
        let host = self.host(plugin_id)?;
        let manifest = host.manifest().await?;
        let budget = if converted_lx(&manifest) {
            LX_INVOKE_TIMEOUT_SECS
        } else {
            STANDARD_INVOKE_TIMEOUT_SECS
        };

        let mut result = host
            .call_entry_with_budget(
                capability,
                &[request.clone()],
                Duration::from_secs(budget),
            )
            .await?;

        if capability == "media.resolve" && baka_proxy::apple::is_source(&result) {
            let playback = {
                let reg = self.registry.lock().unwrap_or_else(|p| p.into_inner());
                if !reg
                    .hosts
                    .get(plugin_id)
                    .is_some_and(|current| Arc::ptr_eq(current, &host))
                {
                    return Err(PluginServiceError::new(
                        "host_stopped",
                        "Plugin context was replaced",
                    ));
                }
                reg.playback.get(plugin_id).cloned().ok_or_else(|| {
                    PluginServiceError::new("host_stopped", "Plugin context was retired")
                })?
            };
            result = playback
                .resolve(host.clone(), result, request)
                .await
                .map_err(|message| PluginServiceError::new("apple_playback", message))?;
        }

        Ok(result)
    }

    /// Typed V2 search entrypoint aligned with BakaMusicFlutter (`limit: 30` default).
    pub async fn search(&self, req: SearchRequest) -> Result<Value> {
        let limit = req.limit.unwrap_or(DEFAULT_SEARCH_LIMIT).clamp(1, 100);
        let mut payload = json!({
            "query": req.query,
            "kind": req.kind,
            "cursor": req.cursor,
            "limit": limit,
        });
        if let Some(ctx) = req.context {
            payload["context"] = ctx;
        }
        self.invoke(&req.plugin_id, "search", payload).await
    }

    /// Resolve a playable media source for a track, honoring bound resolvers,
    /// Apple HLS proxy, and pure-Rust QMC2/CENC decryption loopback proxy.
    pub async fn resolve_media(
        &self,
        provider_id: &str,
        resolver_id: Option<&str>,
        entity: Value,
        quality: String,
        proxy_url: Option<String>,
    ) -> Result<Value> {
        let mut resolved = if let Some(res_id) = resolver_id {
            let provider_desc = self
                .registry
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .descriptors
                .get(provider_id)
                .cloned()
                .ok_or_else(|| PluginServiceError::not_loaded(provider_id))?;
            let source_id = provider_desc
                .manifest
                .get("sourceId")
                .and_then(Value::as_str)
                .ok_or_else(|| PluginServiceError::invalid("Provider missing sourceId"))?
                .to_owned();
            let prepared = self
                .invoke(
                    provider_id,
                    "media.prepare",
                    json!({ "entity": entity.clone(), "quality": quality.clone() }),
                )
                .await?;
            let prepared_entity = prepared
                .get("entity")
                .cloned()
                .unwrap_or_else(|| entity.clone());
            let context = prepared.get("context").cloned().unwrap_or(prepared);
            self.invoke(
                res_id,
                "media.resolve",
                json!({
                    "providerId": provider_id,
                    "sourceId": source_id,
                    "entity": prepared_entity,
                    "quality": quality,
                    "context": context,
                }),
            )
            .await?
        } else {
            self.invoke(
                provider_id,
                "media.resolve",
                json!({ "entity": entity, "quality": quality }),
            )
            .await?
        };

        if let Some(obj) = resolved.as_object_mut() {
            let upstream_url = obj
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned();
            let headers: HashMap<String, String> = obj
                .get("headers")
                .and_then(Value::as_object)
                .map(|map| {
                    map.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                        .collect()
                })
                .unwrap_or_default();

            if let Some(ekey) = obj.get("ekey").and_then(Value::as_str).map(str::to_owned) {
                if !upstream_url.is_empty() && !ekey.trim().is_empty() {
                    let proxy = self.ensure_encrypted_proxy().await?;
                    let local_url = proxy
                        .register_qmc2(upstream_url, &ekey, headers, proxy_url.clone())
                        .map_err(|msg| PluginServiceError::new("qmc_proxy", msg))?;
                    obj.insert("url".into(), Value::String(local_url));
                    obj.remove("ekey");
                    obj.remove("headers");
                }
            } else if let Some(cek) = obj.get("cek").and_then(Value::as_str).map(str::to_owned) {
                if !upstream_url.is_empty() && !cek.trim().is_empty() {
                    let proxy = self.ensure_encrypted_proxy().await?;
                    let local_url = proxy
                        .register_cenc(upstream_url, &cek, headers, proxy_url)
                        .map_err(|msg| PluginServiceError::new("cenc_proxy", msg))?;
                    obj.insert("url".into(), Value::String(local_url));
                    obj.remove("cek");
                    obj.remove("headers");
                }
            }
        }

        Ok(resolved)
    }

    pub async fn register_qmc2_stream(
        &self,
        upstream_url: String,
        ekey: &str,
        headers: HashMap<String, String>,
        proxy_url: Option<String>,
    ) -> Result<String> {
        let proxy = self.ensure_encrypted_proxy().await?;
        proxy
            .register_qmc2(upstream_url, ekey, headers, proxy_url)
            .map_err(|msg| PluginServiceError::new("qmc_proxy", msg))
    }

    pub async fn register_cenc_stream(
        &self,
        upstream_url: String,
        cek: &str,
        headers: HashMap<String, String>,
        proxy_url: Option<String>,
    ) -> Result<String> {
        let proxy = self.ensure_encrypted_proxy().await?;
        proxy
            .register_cenc(upstream_url, cek, headers, proxy_url)
            .map_err(|msg| PluginServiceError::new("cenc_proxy", msg))
    }

    async fn ensure_encrypted_proxy(&self) -> Result<Arc<encrypted_proxy::EncryptedStreamProxy>> {
        self.encrypted_proxy
            .get_or_try_init(|| async {
                encrypted_proxy::EncryptedStreamProxy::start()
                    .await
                    .map(Arc::new)
                    .map_err(|msg| PluginServiceError::new("encrypted_proxy", msg))
            })
            .await
            .cloned()
    }

    pub fn unload(&self, plugin_id: &str) {
        let previous = {
            let mut reg = self.registry.lock().unwrap_or_else(|p| p.into_inner());
            reg.generations.remove(plugin_id);
            reg.descriptors.remove(plugin_id);
            if let Some(playback) = reg.playback.remove(plugin_id) {
                playback.stop();
            }
            if let Some(loading) = reg.loading.remove(plugin_id).and_then(|h| h.upgrade()) {
                loading.shutdown();
            }
            reg.hosts.remove(plugin_id)
        };
        if let Some(previous) = previous {
            previous.shutdown();
        }
    }

    pub fn clear(&self) {
        let hosts = {
            let mut reg = self.registry.lock().unwrap_or_else(|p| p.into_inner());
            reg.generations.clear();
            reg.descriptors.clear();
            for playback in std::mem::take(&mut reg.playback).into_values() {
                playback.stop();
            }
            for scope in std::mem::take(&mut reg.imports)
                .into_iter()
                .filter_map(|scope| scope.upgrade())
            {
                scope.stop();
            }
            for loading in std::mem::take(&mut reg.loading)
                .into_values()
                .filter_map(|h| h.upgrade())
            {
                loading.shutdown();
            }
            std::mem::take(&mut reg.hosts)
        };
        for host in hosts.into_values() {
            host.shutdown();
        }
    }

    fn host(&self, plugin_id: &str) -> Result<Arc<PluginHost>> {
        self.registry
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .hosts
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| PluginServiceError::not_loaded(plugin_id))
    }

    fn begin_load(&self, plugin_id: &str) -> u64 {
        let mut reg = self.registry.lock().unwrap_or_else(|p| p.into_inner());
        reg.next_generation = reg
            .next_generation
            .checked_add(1)
            .expect("plugin generation exhausted");
        let generation = reg.next_generation;
        reg.generations.insert(plugin_id.into(), generation);
        if let Some(previous) = reg.loading.remove(plugin_id).and_then(|h| h.upgrade()) {
            previous.shutdown();
        }
        generation
    }

    fn observe_load(&self, plugin_id: &str, generation: u64, host: &Arc<PluginHost>) -> Result<()> {
        let mut reg = self.registry.lock().unwrap_or_else(|p| p.into_inner());
        if reg.generations.get(plugin_id) != Some(&generation) {
            return Err(PluginServiceError::new(
                "host_stopped",
                "Plugin load was retired",
            ));
        }
        reg.loading
            .insert(plugin_id.into(), Arc::downgrade(host));
        Ok(())
    }

    fn publish(
        &self,
        plugin_id: &str,
        generation: u64,
        host: Arc<PluginHost>,
        descriptor: PluginDescriptor,
        playback: Arc<apple_playback::PlaybackContext>,
    ) -> Result<()> {
        let previous = {
            let mut reg = self.registry.lock().unwrap_or_else(|p| p.into_inner());
            if reg.generations.get(plugin_id) != Some(&generation) {
                return Err(PluginServiceError::new(
                    "host_stopped",
                    "Plugin load was retired",
                ));
            }
            reg.loading.remove(plugin_id);
            if let Some(prev_pb) = reg.playback.insert(plugin_id.into(), playback) {
                prev_pb.stop();
            }
            reg.descriptors.insert(plugin_id.into(), descriptor);
            reg.hosts.insert(plugin_id.into(), host)
        };
        if let Some(previous) = previous {
            previous.shutdown();
        }
        Ok(())
    }
}

impl Drop for PluginService {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_V2_PLUGIN: &str = r#"// @baka-provider 2
const manifest = {
  apiVersion: 2,
  kind: "provider",
  sourceId: "test.v1",
  id: "cc.baka.test.search",
  name: "Test Search Provider",
  author: "BakaMusic",
  version: "1.0.0",
  supportedSearchType: ["music", "album", "artist", "sheet", "lyric"],
  capabilities: ["search"]
};
const handlers = {
  search: async (req) => ({
    items: [{ id: req.kind + "-1", title: req.query + " (" + req.kind + ")", kind: req.kind }],
    nextCursor: null,
    total: 1
  })
};
module.exports = { manifest, handlers };
"#;

    #[tokio::test]
    async fn inspect_load_and_search_all_categories() {
        let service = PluginService::new();
        let inspected = service.inspect(SAMPLE_V2_PLUGIN, json!({})).await.unwrap();
        assert_eq!(inspected.id, "cc.baka.test.search");

        let dir = tempfile::tempdir().unwrap();
        service
            .load(LoadPluginRequest {
                plugin_id: inspected.id.clone(),
                code: SAMPLE_V2_PLUGIN.into(),
                settings: json!({}),
                storage_root: dir.path().to_path_buf(),
                proxy_url: None,
            })
            .await
            .unwrap();

        assert_eq!(service.list_loaded().len(), 1);
        for kind in ["music", "album", "artist", "sheet", "lyric"] {
            let page = service
                .search(SearchRequest {
                    plugin_id: "cc.baka.test.search".into(),
                    query: "周杰伦".into(),
                    kind: kind.into(),
                    cursor: None,
                    limit: None,
                    context: None,
                })
                .await
                .unwrap();
            let items = page["items"].as_array().unwrap();
            assert_eq!(items.len(), 1, "expected item for kind {kind}");
            assert_eq!(items[0]["id"], format!("{kind}-1"));
        }

        service.unload("cc.baka.test.search");
        assert!(service.list_loaded().is_empty());
    }
}
