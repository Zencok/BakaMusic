//! Explicit, runtime-local session handles. Installing/configuring never does I/O.
use super::cancellation::Cancellations;
use crate::session_protocol::{SessionClient, SessionConfig, SessionRequest};
use crate::{call_scope::CallScopes, plugin_network::PluginNetwork};
use futures_util::future::Abortable;
use rquickjs::{
    Ctx, Exception,
    function::{Async, Func},
};
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

struct Entry {
    client: SessionClient,
    requests: Cancellations,
}

fn failure(error: &str) -> String {
    json!({"ok":false,"error":error}).to_string()
}

pub(super) fn install(
    ctx: &Ctx<'_>,
    network: PluginNetwork,
    scopes: CallScopes,
) -> rquickjs::Result<()> {
    let registry = Arc::new(Mutex::new(HashMap::<String, Arc<Entry>>::new()));
    let baka: rquickjs::Object = ctx.globals().get("__baka")?;
    let handles = registry.clone();
    let sequence = AtomicU64::new(0);
    baka.set(
        "session_open",
        Func::from(move |ctx: Ctx<'_>, config: String| {
            let result = (|| -> Result<String, String> {
                if config.len() > 16 * 1024 {
                    return Err("session configuration too large".into());
                }
                let config: SessionConfig =
                    serde_json::from_str(&config).map_err(|_| "invalid session configuration")?;
                let mut handles = handles.lock().unwrap_or_else(|p| p.into_inner());
                if handles.len() >= 16 {
                    return Err("session handle limit reached".into());
                }
                let client = SessionClient::new(config, network.clone())?;
                let id = sequence
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
                    .map_err(|_| "session handle sequence exhausted")?
                    + 1;
                let handle = id.to_string();
                handles.insert(
                    handle.clone(),
                    Arc::new(Entry {
                        client,
                        requests: Cancellations::default(),
                    }),
                );
                Ok(handle)
            })();
            result.map_err(|e| Exception::throw_message(&ctx, &e))
        }),
    )?;
    let handles = registry.clone();
    baka.set(
        "session_close",
        Func::from(move |handle: String| {
            if let Some(entry) = handles
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&handle)
            {
                entry.requests.cancel_all();
            }
        }),
    )?;
    let handles = registry.clone();
    baka.set(
        "session_abort",
        Func::from(move |handle: String, id: String| {
            if let (Some(entry), Ok(id)) = (
                handles
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&handle),
                id.parse::<u64>(),
            ) {
                entry.requests.cancel(id);
            }
        }),
    )?;
    baka.set(
        "session_start",
        Func::from(Async(
            move |ctx: Ctx<'_>, handle: String, id: String, request: String| {
                // Registration happens before the promise is returned, including immediate abort.
                let entry = registry
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&handle)
                    .cloned();
                let task = entry.zip(id.parse::<u64>().ok()).map(|(entry, id)| {
                    let (guard, registration) = entry.requests.register(id);
                    scopes.start(&ctx, async move {
                        let _guard = guard;
                        Abortable::new(
                            async move {
                                if request.len() > 1024 * 1024 {
                                    return failure("session request too large");
                                }
                                let request = match serde_json::from_str::<SessionRequest>(&request)
                                {
                                    Ok(request) => request,
                                    Err(_) => return failure("invalid session request"),
                                };
                                let version = match crate::app_identity::installed_app_version() {
                                    Ok(version) => version,
                                    Err(error) => return failure(&error),
                                };
                                match entry.client.request(request, &version).await {
                                    Ok(response) => {
                                        json!({"ok":true,"response":response}).to_string()
                                    }
                                    Err(error) => failure(&error),
                                }
                            },
                            registration,
                        )
                        .await
                        .unwrap_or_else(|_| failure("session_request_cancelled"))
                    })
                });
                async move {
                    match task {
                        Some(task) => task.await.unwrap_or_else(failure),
                        None => failure("invalid session handle or request id"),
                    }
                }
            },
        )),
    )?;
    Ok(())
}
