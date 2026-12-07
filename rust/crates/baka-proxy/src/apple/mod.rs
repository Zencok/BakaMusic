//! Apple SAMPLE-AES streaming. Business API calls remain in the owning plugin.
mod prepare;
mod session;
use prepare::{build_data, range};
pub(crate) use session::{Layout, stream};
mod mp4;
mod playlist;

use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::TryStreamExt;
use futures_util::{future::BoxFuture, stream};
use serde::Deserialize;
use std::{collections::VecDeque, io, sync::RwLock};

use tokio::sync::mpsc;

const MAX_PLAYLIST: usize = 1024 * 1024;
const MAX_INIT: u64 = 8 * 1024 * 1024;
const MAX_FRAGMENT: u64 = 24 * 1024 * 1024;
const MAX_SAMPLE: u64 = 1024 * 1024;

/// No backend addresses, credentials or callback names come from a descriptor.
/// Implementations retain one registered plugin generation and request guard.
pub trait KeyProvider: Send + Sync {
    fn key(&self, request: Value) -> BoxFuture<'_, Result<Value>>;
    fn refresh(&self) -> BoxFuture<'_, Result<Value>>;
    fn check(&self) -> Result<()>;
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Spec {
    version: u8,
    playlist_url: String,
    adam_id: String,
    key_endpoint: String,
    #[serde(default)]
    codec: String,
    #[serde(default)]
    audio_group: String,
}
fn spec(source: &Value) -> Result<Spec> {
    if source["type"] != "apple-hls" {
        return Err("apple_invalid_media_type".into());
    }
    let s: Spec = serde_json::from_value(source["appleMusic"].clone())
        .map_err(|_| "apple_invalid_descriptor")?;
    if s.version != 1 {
        return Err("apple_unsupported_descriptor_version".into());
    }
    if s.adam_id.is_empty()
        || s.adam_id.len() > 32
        || !s.adam_id.bytes().all(|b| b.is_ascii_digit())
        || s.adam_id.starts_with('0')
        || s.key_endpoint.len() > 2048
        || s.codec.len() > 64
        || s.audio_group.len() > 256
    {
        return Err("apple_invalid_descriptor".into());
    }
    media_url(Url::parse(&s.playlist_url).map_err(|_| "apple_invalid_playlist_url")?)?;
    Ok(s)
}
pub fn is_source(source: &Value) -> bool {
    source["type"] == "apple-hls"
}
fn media_url(url: Url) -> Result<Url> {
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("apple_invalid_media_url".into());
    }
    Ok(url)
}

fn template(value: &Value) -> Result<temari::rounds::Template> {
    if !value.is_object() || value.to_string().len() > 256 * 1024 {
        return Err("apple_invalid_template".into());
    }
    for (name, min, max) in [("ctx", 0x8000, 0x10000), ("state", 0x2000, 0x8000)] {
        let text = value[name].as_str().ok_or("apple_invalid_template")?;
        if text.len() > max * 2 {
            return Err("apple_invalid_template".into());
        }
        let data = STANDARD
            .decode(text)
            .map_err(|_| "apple_invalid_template_base64")?;
        if !(min..=max).contains(&data.len()) {
            return Err("apple_invalid_template_length".into());
        }
    }
    // Validate and canonicalize register fields before the vendor's flat JSON parser.
    let mut canonical = serde_json::json!({"ctx":value["ctx"],"state":value["state"]});
    for name in ["rdx", "rcx", "rax", "r9", "rbp"] {
        let text = value[name]
            .as_str()
            .ok_or("apple_missing_template_register")?;
        let raw = text.strip_prefix("0x").unwrap_or(text);
        if raw.is_empty() || raw.len() > 16 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("apple_invalid_template_register".into());
        }
        canonical[name] = Value::String(format!("0x{raw}"));
    }
    temari::template::template_from_json(&canonical.to_string())
        .map_err(|_| "apple_invalid_template".into())
}

#[derive(Clone)]
struct Indexed {
    segment: playlist::Segment,
    fragment: mp4::Fragment,
    start: u64,
    len: u64,
}
struct Data {
    init: mp4::Init,
    header: Vec<u8>,
    total: u64,
    fragments: Vec<Indexed>,
    templates: HashMap<String, Arc<temari::rounds::Template>>,
}
struct Cache {
    entries: VecDeque<(usize, Arc<Vec<u8>>)>,
    bytes: usize,
    refreshed: bool,
}
struct Track {
    data: RwLock<Arc<Data>>,
    client: Client,
    provider: Arc<dyn KeyProvider>,
    guard: WorkspaceRequestGuard,
    closed: Arc<std::sync::atomic::AtomicBool>,
    decoders: Arc<tokio::sync::Semaphore>,
    cache: tokio::sync::Mutex<Cache>,
}
impl Track {
    fn current(&self) -> Result<Arc<Data>> {
        self.data
            .read()
            .map(|d| d.clone())
            .map_err(|_| "apple_state_poisoned".into())
    }
    fn check(&self) -> Result<()> {
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err("apple_session_released".into());
        }
        self.guard.publish(|| Ok(()))?;
        self.provider.check()
    }
    async fn read(&self, position: u64, size: usize) -> Result<Vec<u8>> {
        self.check()?;
        let data = self.current()?;
        let size = size
            .min(256 * 1024)
            .min(data.total.saturating_sub(position) as usize);
        let mut out = Vec::with_capacity(size);
        let mut pos = position;
        if pos < data.header.len() as u64 {
            let n = size.min(data.header.len() - pos as usize);
            out.extend_from_slice(&data.header[pos as usize..pos as usize + n]);
            pos += n as u64;
        }
        while out.len() < size {
            let index = data
                .fragments
                .partition_point(|s| s.start <= pos)
                .checked_sub(1)
                .ok_or("apple_invalid_virtual_offset")?;
            let fragment = data
                .fragments
                .get(index)
                .ok_or("apple_invalid_virtual_offset")?;
            let plain = self.load(index).await?;
            let at = usize::try_from(pos - fragment.start)
                .map_err(|_| "apple_invalid_virtual_offset")?;
            let n = (size - out.len()).min(plain.len().saturating_sub(at));
            if n == 0 {
                return Err("apple_truncated_virtual_fragment".into());
            }
            out.extend_from_slice(&plain[at..at + n]);
            pos += n as u64;
        }
        self.check()?;
        Ok(out)
    }
    async fn load(&self, index: usize) -> Result<Arc<Vec<u8>>> {
        // Serializes duplicate in-flight fragment requests and bounds decrypted memory.
        let mut cache = self.cache.lock().await;
        self.check()?;
        if let Some(at) = cache.entries.iter().position(|(i, _)| *i == index) {
            let entry = cache.entries.remove(at).unwrap();
            let result = entry.1.clone();
            cache.entries.push_back(entry);
            return Ok(result);
        }
        // Hold this budget through download and actual blocking completion. A
        // dropped HTTP future must not free capacity still used by its worker.
        let permit = self
            .decoders
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| "apple_decrypt_workers_closed")?;
        self.check()?;
        let data = self.current()?;
        let segment = &data.fragments[index].segment;
        let mut encrypted = range(&self.client, segment, &self.guard, self.provider.as_ref()).await;
        let mut active = data.clone();
        if encrypted
            .as_ref()
            .is_err_and(|e| e == "apple_upstream_expired")
            && !cache.refreshed
        {
            cache.refreshed = true;
            let descriptor = self
                .guard
                .admit_followup()?
                .run(self.provider.refresh())
                .await?;
            let refreshed = build_data(
                &descriptor,
                &self.client,
                &self.guard,
                self.provider.clone(),
            )
            .await?;
            if refreshed.header != data.header
                || refreshed.init.codec != data.init.codec
                || refreshed.total != data.total
                || refreshed.fragments.len() != data.fragments.len()
                || refreshed
                    .fragments
                    .iter()
                    .zip(&data.fragments)
                    .any(|(a, b)| {
                        a.start != b.start
                            || a.len != b.len
                            || a.fragment.samples.len() != b.fragment.samples.len()
                            || a.fragment
                                .samples
                                .iter()
                                .zip(&b.fragment.samples)
                                .any(|(a, b)| a.size != b.size || a.duration != b.duration)
                    })
            {
                return Err("apple_refreshed_audio_layout_changed".into());
            }
            active = Arc::new(refreshed);
            *self.data.write().map_err(|_| "apple_state_poisoned")? = active.clone();
            cache.entries.clear();
            cache.bytes = 0;
            encrypted = range(
                &self.client,
                &active.fragments[index].segment,
                &self.guard,
                self.provider.as_ref(),
            )
            .await;
        }
        let encrypted = encrypted?;
        let indexed = active.fragments[index].clone();
        // Verify refreshed or changing upstream headers before decoding any payload.
        if mp4::fragment(
            &encrypted,
            indexed.segment.start,
            indexed.segment.len,
            &active.init,
        )? != indexed.fragment
        {
            return Err("apple_fragment_changed".into());
        }
        let key = active
            .templates
            .get(&indexed.segment.key)
            .ok_or("apple_missing_template")?
            .clone();
        let guard = self.guard.clone();
        let provider = self.provider.clone();
        let plain = decrypt_job(permit, self.closed.clone(), move |check_cancelled| {
            check_cancelled()?;
            let mut plain = Vec::with_capacity(indexed.len as usize);
            for sample in indexed.fragment.samples {
                check_cancelled()?;
                guard.publish(|| Ok(()))?;
                provider.check()?;
                let cipher = encrypted
                    .get(sample.offset as usize..sample.offset as usize + sample.size as usize)
                    .ok_or("apple_sample_outside_fragment")?;
                if sample.patterns.is_empty() {
                    plain.extend(temari::rounds::decrypt(&key, cipher));
                } else {
                    let mut at = 0;
                    for (clear, protected) in sample.patterns {
                        check_cancelled()?;
                        plain.extend_from_slice(&cipher[at..at + clear as usize]);
                        at += clear as usize;
                        plain.extend(temari::rounds::decrypt(
                            &key,
                            &cipher[at..at + protected as usize],
                        ));
                        at += protected as usize;
                    }
                    plain.extend_from_slice(&cipher[at..]);
                }
            }
            check_cancelled()?;
            Ok::<_, String>(Arc::new(plain))
        })
        .await?;
        self.check()?;
        while cache.bytes + plain.len() > MAX_FRAGMENT as usize && !cache.entries.is_empty() {
            cache.bytes -= cache.entries.pop_front().unwrap().1.len();
        }
        cache.bytes += plain.len();
        cache.entries.push_back((index, plain.clone()));
        Ok(plain)
    }
}

/// The async owner's drop cancels detached blocking work. Its permit is owned
/// by the blocking closure until that closure actually finishes.
async fn decrypt_job<T: Send + 'static>(
    permit: tokio::sync::OwnedSemaphorePermit,
    closed: Arc<std::sync::atomic::AtomicBool>,
    work: impl FnOnce(&dyn Fn() -> Result<()>) -> Result<T> + Send + 'static,
) -> Result<T> {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct CancelOnDrop(Arc<AtomicBool>);
    impl Drop for CancelOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    let _cancel_on_drop = CancelOnDrop(cancelled.clone());
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work(&|| {
            if cancelled.load(Ordering::Acquire) || closed.load(Ordering::Acquire) {
                Err("apple_session_released".into())
            } else {
                Ok(())
            }
        })
    })
    .await
    .map_err(|_| "apple_decrypt_worker_failed")?
}

#[cfg(test)]
mod tests;
