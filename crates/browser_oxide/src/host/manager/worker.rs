//! Dedicated V8 OS-thread event loop for a single isolated browser instance.

use std::sync::{Arc, RwLock};

use tokio::sync::mpsc;

use crate::host::manager::handle::InstanceCmd;
use crate::host::manager::types::InstanceInfo;
use crate::host::{HostError, PageSnapshot};
use crate::net::HttpClient;
use crate::profile_store::PersistedState;
use crate::stealth::StealthProfile;

/// Main event loop for a single isolated browser instance OS thread.
pub(super) fn instance_thread_loop(
    profile: StealthProfile,
    client: HttpClient,
    mut cached_state: PersistedState,
    info: Arc<RwLock<InstanceInfo>>,
    mut rx: mpsc::UnboundedReceiver<InstanceCmd>,
) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to build instance Tokio runtime");
    let local = tokio::task::LocalSet::new();

    // Heap-box the outer loop future AND inner Page::navigate future so debug-
    // build async state machines never push SP past V8's ~984 KB central-stack
    // guard before JsRuntime::new() initializes the isolate.
    local.block_on(
        &rt,
        Box::pin(async move {
            let mut current: Option<crate::Page> = None;

            while let Some(cmd) = rx.recv().await {
                match cmd {
                    InstanceCmd::Shutdown => {
                        // Explicitly drop the Page inside the V8 thread before exit.
                        drop(current.take());
                        break;
                    }
                    InstanceCmd::Navigate {
                        url,
                        max_iter,
                        reply,
                    } => {
                        // Capture the complete multi-origin state (including any
                        // localStorage.clear() or IndexedDB deletions) before
                        // dropping the previous V8 isolate.
                        if let Some(mut prev) = current.take() {
                            cached_state = Box::pin(prev.export_persisted_state(&client)).await;
                            drop(prev);
                        }

                        let res = match Box::pin(crate::Page::navigate_with_client_and_state(
                            &url,
                            profile.clone(),
                            client.clone(),
                            Some(&cached_state),
                            max_iter,
                        ))
                        .await
                        {
                            Ok(mut page) => {
                                let verdict = page.challenge_verdict();
                                let snap = PageSnapshot {
                                    url: page.url().to_string(),
                                    title: page.title(),
                                    html: page.content(),
                                    text: page.text_content(),
                                    verdict: verdict.as_str().to_string(),
                                    is_challenge: verdict.is_challenge(),
                                };
                                {
                                    let mut meta = info.write().unwrap_or_else(|e| e.into_inner());
                                    meta.current_url = Some(snap.url.clone());
                                    meta.verdict = Some(snap.verdict.clone());
                                }
                                current = Some(page);
                                Ok(snap)
                            }
                            Err(e) => {
                                let mut meta = info.write().unwrap_or_else(|e| e.into_inner());
                                meta.current_url = None;
                                meta.verdict = None;
                                Err(HostError::Engine(e.to_string()))
                            }
                        };
                        let _ = reply.send(res);
                    }
                    InstanceCmd::Evaluate { js, reply } => {
                        let res = match current.as_mut() {
                            Some(page) => page
                                .evaluate(&js)
                                .map_err(|e| HostError::Engine(e.to_string())),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    InstanceCmd::Content { reply } => {
                        let res = match current.as_mut() {
                            Some(page) => Ok(page.content()),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    InstanceCmd::QueryText { selector, reply } => {
                        let res = match current.as_mut() {
                            Some(page) => Ok(page.text_of(&selector)),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    InstanceCmd::ExportState { reply } => {
                        if let Some(page) = current.as_mut() {
                            cached_state = Box::pin(page.export_persisted_state(&client)).await;
                        } else {
                            let cookies_arc = client.cookies();
                            let jar = cookies_arc.lock().await;
                            cached_state.cookies = jar.export_cookies();
                        }
                        let _ = reply.send(Ok(cached_state.clone()));
                    }
                    InstanceCmd::ImportState { state, reply } => {
                        let res = if let Some(page) = current.as_mut() {
                            let mut merged = Box::pin(page.export_persisted_state(&client)).await;
                            merged.cookies.extend(state.cookies);
                            for (origin, kv) in state.local_storage {
                                if kv.is_empty() {
                                    merged.local_storage.remove(&origin);
                                } else {
                                    merged.local_storage.insert(origin, kv);
                                }
                            }
                            for (origin, snap) in state.indexed_db {
                                if is_empty_idb_snapshot(&snap) {
                                    merged.indexed_db.remove(&origin);
                                } else {
                                    merged.indexed_db.insert(origin, snap);
                                }
                            }
                            match Box::pin(page.import_persisted_state(&client, &merged)).await {
                                Ok(()) => {
                                    cached_state =
                                        Box::pin(page.export_persisted_state(&client)).await;
                                    Ok(())
                                }
                                Err(e) => Err(HostError::Engine(e.to_string())),
                            }
                        } else {
                            {
                                let cookies_arc = client.cookies();
                                let mut jar = cookies_arc.lock().await;
                                jar.import_cookies(&state.cookies);
                                cached_state.cookies = jar.export_cookies();
                            }
                            for (origin, kv) in state.local_storage {
                                if kv.is_empty() {
                                    cached_state.local_storage.remove(&origin);
                                } else {
                                    cached_state.local_storage.insert(origin, kv);
                                }
                            }
                            for (origin, snap) in state.indexed_db {
                                if is_empty_idb_snapshot(&snap) {
                                    cached_state.indexed_db.remove(&origin);
                                } else {
                                    cached_state.indexed_db.insert(origin, snap);
                                }
                            }
                            Ok(())
                        };
                        let _ = reply.send(res);
                    }
                }
            }
        }),
    );
}

fn is_empty_idb_snapshot(val: &serde_json::Value) -> bool {
    match val {
        serde_json::Value::Null => true,
        serde_json::Value::Object(map) => match map.get("databases") {
            Some(serde_json::Value::Array(arr)) => arr.is_empty(),
            None => map.is_empty(),
            _ => false,
        },
        _ => false,
    }
}
