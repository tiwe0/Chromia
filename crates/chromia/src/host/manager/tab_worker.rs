//! Dedicated 64 MiB V8 OS-thread event loop for a single tab inside a multi-tab
//! [`crate::tab_context::SharedBrowserContext`].
//!
//! Zero-idle-poll design: while idle, the thread parks cleanly in
//! `tokio::select!` awaiting either a host [`TabCmd`], shutdown signal, or a
//! race-free [`TabInbox::wait_for_event`] wake when another tab dispatches a
//! `StorageEvent`, `BroadcastChannel` message, or `WindowProxy.postMessage`.

use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::host::manager::tab_handle::{ShutdownChannel, TabCmd, TabMetaSnapshot};
use crate::host::{HostError, PageSnapshot};
use crate::net::HttpClient;
use crate::net::proxy::redact_raw_proxy_url;
use crate::page_spa::SpaWaitOptions;
use crate::stealth::StealthProfile;
use crate::tab_context::{TabContextBinding, TabInbox};

/// Short bounded pump duration after draining cross-tab events on an idle tab
/// so async microtasks or `event.source.postMessage(...)` replies flush
/// promptly without pinning idle tabs.
const CROSS_TAB_PUMP_BUDGET: Duration = Duration::from_millis(50);

/// Main event loop for a single tab's dedicated V8 OS thread.
pub(super) fn tab_thread_loop(
    profile: StealthProfile,
    client: HttpClient,
    binding: TabContextBinding,
    inbox: Arc<TabInbox>,
    meta: Arc<RwLock<TabMetaSnapshot>>,
    shutdown: Arc<ShutdownChannel>,
    mut rx: mpsc::UnboundedReceiver<TabCmd>,
) {
    // Ensure thread-local fetch client is installed before any Page exists.
    crate::js_runtime::extensions::fetch_ext::set_fetch_client(client.clone());

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to build tab Tokio runtime");
    let local = tokio::task::LocalSet::new();

    // Heap-box the outer loop future so its state machine lives on the heap.
    // Navigations run in a dedicated `spawn_local` task so neither
    // `tab_thread_loop` nor `tokio::select!` stack frames sit underneath
    // `JsRuntime::new()` (staying well inside V8's ~984 KB central-stack guard).
    local.block_on(
        &rt,
        Box::pin(async move {
            let mut current: Option<crate::Page> = None;

            'outer: loop {
                if shutdown.is_signaled() || inbox.is_closed() {
                    break 'outer;
                }

                let cmd = tokio::select! {
                    biased;
                    _ = shutdown.wait() => break 'outer,
                    maybe_cmd = rx.recv() => match maybe_cmd {
                        Some(cmd) => cmd,
                        None => break 'outer,
                    },
                    _ = inbox.wait_for_event(), if current.is_some() => {
                        if inbox.is_closed() {
                            break 'outer;
                        }
                        if let Some(page) = current.as_mut() {
                            pump_cross_tab_events(page, &meta, &binding).await;
                        }
                        continue 'outer;
                    }
                };

                match cmd {
                    TabCmd::Shutdown => break 'outer,
                    TabCmd::Navigate {
                        url,
                        max_iter,
                        timeout,
                        wait,
                        mut reply,
                    } => {
                        if reply.as_ref().is_some_and(|r| r.is_closed()) {
                            continue;
                        }

                        if let Some(prev) = current.take() {
                            drop(prev);
                            clear_tab_meta(&meta, &binding);
                        }

                        let started_at = Instant::now();
                        let safe_url = redact_raw_proxy_url(&url);
                        let mut nav_task = spawn_nav_task(
                            url,
                            profile.clone(),
                            client.clone(),
                            binding.clone(),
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
                                clear_tab_meta(&meta, &binding);
                                if let Some(tx) = reply.take() {
                                    let _ = tx.send(Err(HostError::Cancelled));
                                }
                                should_exit = true;
                            }
                            _ = reply_closed(&mut reply) => {
                                nav_task.abort();
                                let _ = nav_task.await;
                                clear_tab_meta(&meta, &binding);
                            }
                            _ = sleep_until_timeout(timeout) => {
                                nav_task.abort();
                                let _ = nav_task.await;
                                clear_tab_meta(&meta, &binding);
                                if let Some(tx) = reply.take() {
                                    let ms = timeout.map(|d| d.as_millis()).unwrap_or(0);
                                    let _ = tx.send(Err(HostError::Timeout(format!(
                                        "navigation to {safe_url} timed out after {ms}ms"
                                    ))));
                                }
                            }
                            join_res = &mut nav_task => {
                                let res = match join_res {
                                    Ok(Ok(mut page)) => {
                                        if let Some(limit) = timeout.filter(|&l| started_at.elapsed() >= l) {
                                            drop(page);
                                            clear_tab_meta(&meta, &binding);
                                            Err(HostError::Timeout(format!(
                                                "navigation to {safe_url} timed out after {}ms",
                                                limit.as_millis()
                                            )))
                                        } else {
                                            pump_cross_tab_events(&mut page, &meta, &binding).await;
                                            let snap = snapshot_and_record(&mut page, &meta, &binding);
                                            current = Some(page);
                                            Ok(snap)
                                        }
                                    }
                                    Ok(Err(err_msg)) => {
                                        clear_tab_meta(&meta, &binding);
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
                                        clear_tab_meta(&meta, &binding);
                                        Err(HostError::Engine(format!(
                                            "navigation task failed: {join_err}"
                                        )))
                                    }
                                };
                                if let Some(tx) = reply.take() {
                                    let _ = tx.send(res);
                                }
                            }
                        }

                        if should_exit {
                            break 'outer;
                        }
                    }
                    TabCmd::LoadBlank { url, reply } => {
                        if let Some(prev) = current.take() {
                            drop(prev);
                            clear_tab_meta(&meta, &binding);
                        }
                        let mut blank_task = spawn_blank_task(
                            url,
                            profile.clone(),
                            client.clone(),
                            binding.clone(),
                        );
                        let res = tokio::select! {
                            biased;
                            _ = shutdown.wait() => {
                                blank_task.abort();
                                let _ = blank_task.await;
                                if let Some(tx) = reply {
                                    let _ = tx.send(Err(HostError::Cancelled));
                                }
                                break 'outer;
                            }
                            join_res = &mut blank_task => match join_res {
                                Ok(Ok(mut page)) => {
                                    pump_cross_tab_events(&mut page, &meta, &binding).await;
                                    let snap = snapshot_and_record(&mut page, &meta, &binding);
                                    current = Some(page);
                                    Ok(snap)
                                }
                                Ok(Err(err_msg)) => Err(HostError::Engine(err_msg)),
                                Err(join_err) => Err(HostError::Engine(format!(
                                    "blank page task failed: {join_err}"
                                ))),
                            }
                        };
                        if let Some(tx) = reply {
                            let _ = tx.send(res);
                        }
                    }
                    TabCmd::Evaluate { js, reply } => {
                        let res = match current.as_mut() {
                            Some(page) => {
                                sync_http_cookies(page, &client).await;
                                pump_cross_tab_events(page, &meta, &binding).await;
                                let out = page
                                    .evaluate(&js)
                                    .map_err(|e| HostError::Engine(e.to_string()));
                                if out.is_ok() && !shutdown.is_signaled() && !inbox.is_closed() {
                                    let _ = page
                                        .event_loop()
                                        .run_until_idle(CROSS_TAB_PUMP_BUDGET)
                                        .await;
                                    pump_cross_tab_events(page, &meta, &binding).await;
                                    refresh_live_meta(page, &meta, &binding);
                                }
                                out
                            }
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    TabCmd::Content { reply } => {
                        let res = match current.as_mut() {
                            Some(page) => {
                                pump_cross_tab_events(page, &meta, &binding).await;
                                Ok(page.content())
                            }
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    TabCmd::QueryText { selector, reply } => {
                        let res = match current.as_mut() {
                            Some(page) => {
                                pump_cross_tab_events(page, &meta, &binding).await;
                                Ok(page.text_of(&selector))
                            }
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    TabCmd::Snapshot { reply } => {
                        let res = match current.as_mut() {
                            Some(page) => {
                                pump_cross_tab_events(page, &meta, &binding).await;
                                Ok(snapshot_and_record(page, &meta, &binding))
                            }
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    TabCmd::SyncJsCookies { reply } => {
                        if let Some(page) = current.as_mut() {
                            sync_http_cookies(page, &client).await;
                        }
                        let _ = reply.send(());
                    }
                    #[cfg(feature = "debug")]
                    TabCmd::Diagnostics {
                        max_layout_boxes,
                        reply,
                    } => {
                        let res = match current.as_mut() {
                            Some(page) => {
                                pump_cross_tab_events(page, &meta, &binding).await;
                                Ok(page.diagnostics(max_layout_boxes))
                            }
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                }
            }

            // Explicitly drop the Page inside the V8 thread before exit.
            drop(current.take());
        }),
    );
}

#[inline(never)]
fn spawn_nav_task(
    url: String,
    profile: StealthProfile,
    client: HttpClient,
    binding: TabContextBinding,
    max_iter: u8,
    timeout: Option<Duration>,
    wait: Option<SpaWaitOptions>,
) -> tokio::task::JoinHandle<Result<crate::Page, String>> {
    tokio::task::spawn_local(async move {
        crate::Page::navigate_with_tab_context(
            &url,
            profile,
            client,
            binding,
            max_iter,
            timeout,
            wait.as_ref(),
        )
        .await
        .map_err(|e| e.to_string())
    })
}

#[inline(never)]
fn spawn_blank_task(
    url: String,
    profile: StealthProfile,
    client: HttpClient,
    binding: TabContextBinding,
) -> tokio::task::JoinHandle<Result<crate::Page, String>> {
    tokio::task::spawn_local(async move {
        crate::Page::from_html_with_tab_context(
            "<!DOCTYPE html><html><head></head><body></body></html>",
            &url,
            Some(profile),
            Some(client),
            binding,
        )
        .await
        .map_err(|e| e.to_string())
    })
}

async fn sync_http_cookies(page: &mut crate::Page, client: &HttpClient) {
    let url = page.url().to_string();
    if url.starts_with("http://") || url.starts_with("https://") {
        crate::page_persistence::sync_js_cookies_from_client(page.event_loop(), client, &url).await;
    }
}

async fn pump_cross_tab_events(
    page: &mut crate::Page,
    meta: &RwLock<TabMetaSnapshot>,
    binding: &TabContextBinding,
) {
    if page.drain_cross_tab_events() > 0 {
        let _ = page
            .event_loop()
            .run_until_idle(CROSS_TAB_PUMP_BUDGET)
            .await;
        refresh_live_meta(page, meta, binding);
    }
}

fn snapshot_and_record(
    page: &mut crate::Page,
    meta: &RwLock<TabMetaSnapshot>,
    binding: &TabContextBinding,
) -> PageSnapshot {
    let verdict = page.challenge_verdict();
    let snap = PageSnapshot {
        url: page.url().to_string(),
        title: page.title(),
        html: page.content(),
        text: page.text_content(),
        verdict: verdict.as_str().to_string(),
        is_challenge: verdict.is_challenge(),
    };
    binding
        .context
        .update_tab_location(&binding.tab_id, &snap.url);
    {
        let mut guard = meta.write().unwrap_or_else(|e| e.into_inner());
        guard.url = Some(snap.url.clone());
        guard.title = Some(snap.title.clone());
        guard.verdict = Some(snap.verdict.clone());
    }
    snap
}

fn refresh_live_meta(
    page: &mut crate::Page,
    meta: &RwLock<TabMetaSnapshot>,
    binding: &TabContextBinding,
) {
    let url = page.url().to_string();
    let title = page.title();
    binding.context.update_tab_location(&binding.tab_id, &url);
    let mut guard = meta.write().unwrap_or_else(|e| e.into_inner());
    guard.url = Some(url);
    guard.title = Some(title);
}

fn clear_tab_meta(meta: &RwLock<TabMetaSnapshot>, binding: &TabContextBinding) {
    binding.context.update_tab_location(&binding.tab_id, "");
    let mut guard = meta.write().unwrap_or_else(|e| e.into_inner());
    guard.url = None;
    guard.title = None;
    guard.verdict = None;
}

async fn reply_closed<T>(reply: &mut Option<tokio::sync::oneshot::Sender<T>>) {
    match reply.as_mut() {
        Some(tx) => tx.closed().await,
        None => std::future::pending::<()>().await,
    }
}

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
