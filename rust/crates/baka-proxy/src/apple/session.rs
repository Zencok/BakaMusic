use super::*;

#[derive(Clone)]
pub(crate) struct Layout {
    track: Arc<Track>,
}
impl Layout {
    pub(crate) fn check(&self) -> Result<()> {
        self.track.check()
    }
    pub(crate) fn close(&self) {
        self.track
            .closed
            .store(true, std::sync::atomic::Ordering::Release);
    }
}
impl MediaProxy {
    pub async fn resolve_apple(
        &self,
        mut source: Value,
        provider: Arc<dyn KeyProvider>,
        guard: &WorkspaceRequestGuard,
    ) -> Result<Value> {
        // Reject unsupported descriptors before making any requests.
        spec(&source)?;
        provider.check()?;
        let (proxy, epoch) = {
            let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            (state.proxy.clone(), state.epoch)
        };
        let redirect_guard = guard.clone();
        let redirect_provider = provider.clone();
        let mut builder = baka_plugin_host::http_client_builder()
            .no_proxy()
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                if !redirect_guard.is_current() || redirect_provider.check().is_err() {
                    return attempt.error("apple_request_expired");
                }
                if attempt.previous().len() >= 5 || media_url(attempt.url().clone()).is_err() {
                    return attempt.error("apple_invalid_redirect");
                }
                attempt.follow()
            }));
        if let Some(proxy) = proxy {
            builder = builder.proxy(reqwest::Proxy::all(proxy).map_err(|_| "apple_invalid_proxy")?);
        }
        let client = builder.build().map_err(|_| "apple_client_unavailable")?;
        let data = {
            let prepare = build_data(&source, &client, guard, provider.clone());
            tokio::pin!(prepare);
            let mut timer = tokio::time::interval(Duration::from_millis(25));
            let data = loop {
                tokio::select! {
                    biased;
                    _ = timer.tick() => {
                        provider.check()?;
                        guard.publish(|| Ok(()))?;
                        if self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).epoch != epoch { return Err("apple_session_released".into()); }
                    }
                    result = &mut prepare => break result?,
                }
            };
            data
        };
        // Supported codecs retain their original encoded samples.
        let codec = data.init.codec.clone();
        let total = data.total;
        let track = Arc::new(Track {
            data: RwLock::new(Arc::new(data)),
            client,
            provider: provider.clone(),
            guard: guard.clone(),
            closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            decoders: self.shared.decoders.clone(),
            cache: tokio::sync::Mutex::new(Cache {
                entries: VecDeque::new(),
                bytes: 0,
                refreshed: false,
            }),
        });
        source.as_object_mut().ok_or("apple_invalid_source")?.insert("audioInfo".into(),serde_json::json!({"codec":match codec.as_str() {"mp4a" => "aac", "ec-3" => "eac3", "ac-4" => "ac4", _ => codec.as_str()},"decoder":"rust-native","outputVerified":false}));
        provider.check()?;
        guard.publish(|| self.register(source, Layout { track }, total, epoch))
    }
}
pub(crate) async fn stream(
    shared: Arc<Shared>,
    layout: Layout,
    start: u64,
    end: u64,
) -> Result<Body> {
    layout.check()?;
    let permit = shared
        .workers
        .clone()
        .try_acquire_owned()
        .map_err(|_| "apple_workers_busy")?;
    let (sender, receiver) = mpsc::channel::<io::Result<Bytes>>(2);
    tokio::spawn(async move {
        let _permit = permit;
        let output = async {
            let mut position = start;
            while position <= end {
                layout.check()?;
                let bytes = layout
                    .track
                    .read(position, (end - position + 1).min(64 * 1024) as usize)
                    .await?;
                if bytes.is_empty() {
                    return Err("apple_unexpected_eof".to_owned());
                }
                position += bytes.len() as u64;
                sender
                    .send(Ok(Bytes::from(bytes)))
                    .await
                    .map_err(|_| "apple_consumer_cancelled".to_owned())?;
            }
            Ok::<(), String>(())
        };
        tokio::pin!(output);
        let mut timer = tokio::time::interval(Duration::from_millis(25));
        let result = loop {
            tokio::select! {
                biased;
                _ = sender.closed() => return,
                _ = timer.tick() => { if let Err(error) = layout.check() { break Err(error); } }
                result = &mut output => break result,
            }
        };
        // Never block revocation behind a paused consumer's bounded queue.
        if let Err(error) = result {
            let _ = sender.try_send(Err(io::Error::other(error)));
        }
    });
    Ok(Body::from_stream(futures_util::stream::unfold(
        receiver,
        |mut receiver| async { receiver.recv().await.map(|item| (item, receiver)) },
    )))
}
