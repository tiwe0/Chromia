//! Dedicated V8 OS-thread event loop for a single isolated browser instance.

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::host::manager::handle::{InstanceCmd, ShutdownChannel};
use crate::host::manager::types::InstanceInfo;
use crate::host::{HostError, PageSnapshot};
use crate::net::proxy::redact_raw_proxy_url;
use crate::net::HttpClient;
use crate::page_spa::SpaWaitOptions;
use crate::profile_store::PersistedState;
use crate::stealth::StealthProfile;

/// Main event loop for a single isolated browser instance OS thread.
pub(super) fn instance_thread_loop(
    profile: StealthProfile,
    client: HttpClient,
    mut cached_state: PersistedState,
    info: Arc<RwLock<InstanceInfo>>,
    shutdown: Arc<ShutdownChannel>,
    mut rx: mpsc::UnboundedReceiver<InstanceCmd>,
) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to build instance Tokio runtime");
    let local = tokio::task::LocalSet::new();

    // Heap-box the outer loop future so its state machine lives on the heap.
    // Navigations run in a dedicated `spawn_local` task so neither
    // `instance_thread_loop` nor `tokio::select!` stack frames sit underneath
    // `JsRuntime::new()` (staying well inside V8's ~984 KB central-stack guard).
    local.block_on(
        &rt,
        Box::pin(async move {
            let mut current: Option<crate::Page> = None;

            'outer: loop {
                if shutdown.is_signaled() {
                    break 'outer;
                }

                let cmd = tokio::select! {
                    biased;
                    _ = shutdown.wait() => break 'outer,
                    maybe_cmd = rx.recv() => match maybe_cmd {
                        Some(cmd) => cmd,
                        None => break 'outer,
                    },
                };

                match cmd {
                    InstanceCmd::Shutdown => break 'outer,
                    InstanceCmd::Navigate {
                        url,
                        max_iter,
                        timeout,
                        wait,
                        mut reply,
                    } => {
                        // Skip work entirely if caller already disconnected before
                        // this command reached the front of the queue.
                        if reply.is_closed() {
                            continue;
                        }

                        // Capture the complete multi-origin state (including any
                        // localStorage.clear() or IndexedDB deletions) before
                        // dropping the previous V8 isolate.
                        if let Some(mut prev) = current.take() {
                            cached_state = Box::pin(prev.export_persisted_state(&client)).await;
                            drop(prev);
                            clear_page_meta(&info);
                        }

                        let started_at = Instant::now();
                        let safe_url = redact_raw_proxy_url(&url);

                        // Run navigation as an independent `spawn_local` task on
                        // this V8 thread's `LocalSet` so its stack is decoupled
                        // from `instance_thread_loop` / `tokio::select!`. On
                        // cancel/timeout/shutdown we call `abort()` and await the
                        // handle so sockets and any partial `Page` are guaranteed
                        // dropped on this thread before moving on.
                        let mut nav_task = spawn_nav_task(
                            url,
                            profile.clone(),
                            client.clone(),
                            cached_state.clone(),
                            max_iter,
                            timeout,
                            wait,
                        );

                        let mut should_exit = false;
                        tokio::select! {
                            biased;
                            _ = shutdown.wait() => {
                                nav_task.abort();
                                let _ = nav_task.await;
                                clear_page_meta(&info);
                                let _ = reply.send(Err(HostError::Cancelled));
                                should_exit = true;
                            }
                            _ = reply.closed() => {
                                // Caller dropped the navigate future (e.g. HTTP
                                // client disconnected). Abort `nav_task` to close
                                // stalled sockets and keep `cached_state` intact.
                                nav_task.abort();
                                let _ = nav_task.await;
                                clear_page_meta(&info);
                            }
                            _ = sleep_until_timeout(timeout) => {
                                nav_task.abort();
                                let _ = nav_task.await;
                                clear_page_meta(&info);
                                let ms = timeout.map(|d| d.as_millis()).unwrap_or(0);
                                let _ = reply.send(Err(HostError::Timeout(format!(
                                    "navigation to {safe_url} timed out after {ms}ms"
                                ))));
                            }
                            join_res = &mut nav_task => {
                                let res = match join_res {
                                    Ok(Ok(mut page)) => {
                                        if let Some(limit) = timeout.filter(|&l| started_at.elapsed() >= l) {
                                            drop(page);
                                            clear_page_meta(&info);
                                            Err(HostError::Timeout(format!(
                                                "navigation to {safe_url} timed out after {}ms",
                                                limit.as_millis()
                                            )))
                                        } else {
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
                                                let mut meta = info
                                                    .write()
                                                    .unwrap_or_else(|e| e.into_inner());
                                                meta.current_url = Some(snap.url.clone());
                                                meta.verdict = Some(snap.verdict.clone());
                                            }
                                            current = Some(page);
                                            Ok(snap)
                                        }
                                    }
                                    Ok(Err(err_msg)) => {
                                        clear_page_meta(&info);
                                        if let Some(limit) = timeout {
                                            if started_at.elapsed() >= limit
                                                || is_budget_timeout_error(&err_msg)
                                            {
                                                Err(HostError::Timeout(format!(
                                                    "navigation to {safe_url} timed out after {}ms ({err_msg})",
                                                    limit.as_millis()
                                                )))
                                            } else {
                                                Err(HostError::Engine(err_msg))
                                            }
                                        } else if is_budget_timeout_error(&err_msg) {
                                            Err(HostError::Timeout(format!(
                                                "navigation to {safe_url} timed out ({err_msg})"
                                            )))
                                        } else {
                                            Err(HostError::Engine(err_msg))
                                        }
                                    }
                                    Err(join_err) => {
                                        clear_page_meta(&info);
                                        Err(HostError::Engine(format!(
                                            "navigation task failed: {join_err}"
                                        )))
                                    }
                                };
                                let _ = reply.send(res);
                            }
                        }

                        if should_exit {
                            break 'outer;
                        }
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
                    #[cfg(feature = "debug")]
                    InstanceCmd::Diagnostics {
                        max_layout_boxes,
                        reply,
                    } => {
                        let res = match current.as_mut() {
                            Some(page) => Ok(page.diagnostics(max_layout_boxes)),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                }
            }

            // Graceful exit hook: if `destroy_instance(_, true)` requested a
            // final state export, ship either the live page's state or the
            // preserved `cached_state` (with up-to-date client cookies) before
            // dropping the V8 isolate.
            let final_tx = shutdown
                .final_state_tx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(reply_tx) = final_tx {
                if let Some(page) = current.as_mut() {
                    cached_state = Box::pin(page.export_persisted_state(&client)).await;
                } else {
                    let cookies_arc = client.cookies();
                    let jar = cookies_arc.lock().await;
                    cached_state.cookies = jar.export_cookies();
                }
                let _ = reply_tx.send(cached_state);
            }

            // Explicitly drop the Page inside the V8 thread before exit.
            drop(current.take());
        }),
    );
}

/// Spawn a navigation on the V8 thread's `LocalSet` so its future is heap-
/// allocated by Tokio's task harness and polled directly at the top of the
/// `LocalSet` tick with minimal stack depth.
#[inline(never)]
fn spawn_nav_task(
    url: String,
    profile: StealthProfile,
    client: HttpClient,
    initial_state: PersistedState,
    max_iter: u8,
    timeout: Option<Duration>,
    wait: Option<SpaWaitOptions>,
) -> tokio::task::JoinHandle<Result<crate::Page, String>> {
    tokio::task::spawn_local(async move {
        crate::Page::navigate_with_client_state_budget_and_wait(
            &url,
            profile,
            client,
            Some(&initial_state),
            max_iter,
            timeout,
            wait.as_ref(),
        )
        .await
        .map_err(|e| e.to_string())
    })
}

fn clear_page_meta(info: &RwLock<InstanceInfo>) {
    let mut meta = info.write().unwrap_or_else(|e| e.into_inner());
    meta.current_url = None;
    meta.verdict = None;
}

/// Sleep for `dur` when `timeout` is `Some(dur)`, or pend forever when `None`.
async fn sleep_until_timeout(timeout: Option<Duration>) {
    match timeout {
        Some(dur) => tokio::time::sleep(dur).await,
        None => std::future::pending::<()>().await,
    }
}

/// Returns `true` when an inner navigation error originated from an explicit
/// navigation budget timeout (even if Tokio's 1 ms timer wheel fired slightly
/// before `started_at.elapsed() >= limit`).
fn is_budget_timeout_error(err_msg: &str) -> bool {
    let lower = err_msg.to_ascii_lowercase();
    lower.contains("navigation timed out") || lower.contains("navigation budget exhausted")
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

#[cfg(test)]
mod tests {
    use super::is_budget_timeout_error;

    #[test]
    fn budget_timeout_error_matcher_distinguishes_budget_and_transport_errors() {
        assert!(is_budget_timeout_error(
            "navigation timed out after 400ms (initial fetch)"
        ));
        assert!(is_budget_timeout_error(
            "navigation timed out after 15000ms (SPA wait condition not met: selector '#missing')"
        ));
        assert!(is_budget_timeout_error(
            "Navigation Budget Exhausted before iter=1"
        ));
        assert!(!is_budget_timeout_error("connection refused"));
        assert!(!is_budget_timeout_error(
            "DNS lookup failed for example.invalid"
        ));
    }
}
