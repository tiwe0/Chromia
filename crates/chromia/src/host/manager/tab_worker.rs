//! Dedicated 64 MiB V8 OS-thread event loop for a single tab inside a multi-tab
//! [`crate::tab_context::SharedBrowserContext`].
//!
//! Zero-idle-poll design: while idle, the thread parks cleanly in
//! `tokio::select!` awaiting either a host [`TabCmd`], shutdown signal, or a
//! race-free [`TabInbox::wait_for_event`] wake when another tab dispatches a
//! `StorageEvent`, `BroadcastChannel` message, or `WindowProxy.postMessage`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::host::manager::tab_handle::{ShutdownChannel, TabCmd, TabMetaSnapshot};
use crate::host::manager::tab_worker_cdp::{
    CdpNavArgs, CdpTabState, CdpWorkerEnv, build_html_page, handle_tab_cdp_cmd,
    navigate_with_init_scripts, poll_pending_cdp_evals,
};
use crate::host::manager::tab_worker_frames::handle_frame_cmd;
use crate::host::manager::tab_worker_interact::{InteractCtx, handle_interact_cmd};
use crate::host::manager::tab_worker_locator::handle_tab_locator_or_extract_cmd;
use crate::host::{HostError, PageSnapshot};
use crate::net::HttpClient;
use crate::net::proxy::redact_raw_proxy_url;
use crate::page_persistence::BeforeCommitHook;
use crate::page_spa::SpaWaitOptions;
use crate::stealth::StealthProfile;
use crate::tab_context::{NavigateTabOutcome, TabContextBinding, TabInbox};

/// Maximum zero-sleep microtask + cross-tab flush rounds after a completed
/// host command or incoming cross-tab wake. Bounds self-ping-pong loops while
/// flushing microtasks (`Promise.resolve().then(...)`) and immediate cross-tab
/// replies without sleeping on unrelated in-flight network fetches or timers.
const MAX_POST_CMD_FLUSH_ROUNDS: usize = 8;

/// Bounded wind-down grace granted ONLY after a navigation has already
/// committed (`BeforeCommitHook` fired) and the outer timeout elapsed, allowing
/// `build_page` / `wait_for_spa`'s internal `V8DeadlineWatcher` teardown to
/// finish and hand over its partial [`NavigateTabOutcome`] instead of being
/// aborted mid-teardown. Pre-commit hangs abort immediately with zero grace.
const POST_COMMIT_TIMEOUT_GRACE: Duration = Duration::from_millis(350);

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
            let mut cdp_state = CdpTabState::default();

            'outer: loop {
                if shutdown.is_signaled() || inbox.is_closed() {
                    break 'outer;
                }

                let has_pending_cdp = cdp_state.has_pending_evals();
                let cmd = tokio::select! {
                    biased;
                    _ = shutdown.wait() => break 'outer,
                    maybe_cmd = rx.recv() => match maybe_cmd {
                        Some(cmd) => cmd,
                        None => break 'outer,
                    },
                    _ = tokio::time::sleep(Duration::from_millis(10)), if has_pending_cdp => {
                        let env = CdpWorkerEnv {
                            profile: &profile,
                            client: &client,
                            binding: &binding,
                            inbox: &inbox,
                            meta: &meta,
                            shutdown: &shutdown,
                        };
                        poll_pending_cdp_evals(&mut current, &mut cdp_state, &env, true).await;
                        continue 'outer;
                    }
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

                        // Move any previously loaded `Page` into a local
                        // pre-commit holder instead of dropping it eagerly:
                        // pre-commit errors/timeouts restore it intact, while
                        // `before_commit` drops it strictly right before V8
                        // creates the new isolate (honoring V8 LIFO drop order).
                        let pending_prev: Rc<RefCell<Option<crate::Page>>> =
                            Rc::new(RefCell::new(current.take()));
                        let committed = Rc::new(Cell::new(false));
                        let prev_for_commit = Rc::clone(&pending_prev);
                        let committed_for_hook = Rc::clone(&committed);
                        let meta_for_commit = Arc::clone(&meta);
                        let binding_for_commit = binding.clone();
                        let before_commit: BeforeCommitHook =
                            Rc::new(RefCell::new(Some(Box::new(move || {
                                committed_for_hook.set(true);
                                if let Some(prev) = prev_for_commit.borrow_mut().take() {
                                    drop(prev);
                                }
                                clear_tab_meta(&meta_for_commit, &binding_for_commit);
                            }))));

                        let started_at = Instant::now();
                        let safe_url = redact_raw_proxy_url(&url);
                        let mut nav_task = spawn_nav_task(SpawnNavArgs {
                            url,
                            profile: cdp_state.effective_profile(&profile),
                            client: client.clone(),
                            binding: binding.clone(),
                            max_iter,
                            timeout,
                            wait,
                            before_commit,
                            init_scripts: cdp_state.main_world_init_scripts(),
                        });

                        let mut should_exit = false;
                        type NavJoinRes =
                            Result<Result<NavigateTabOutcome, String>, tokio::task::JoinError>;
                        enum NavSelect {
                            Shutdown,
                            CallerClosed,
                            TimedOut,
                            Joined(Box<NavJoinRes>),
                        }
                        let nav_event = tokio::select! {
                            biased;
                            _ = shutdown.wait() => NavSelect::Shutdown,
                            _ = reply_closed(&mut reply) => NavSelect::CallerClosed,
                            join_res = &mut nav_task => NavSelect::Joined(Box::new(join_res)),
                            _ = sleep_until_timeout(timeout) => {
                                if committed.get() {
                                    // Navigation already committed: let internal
                                    // V8DeadlineWatcher teardown return the partial
                                    // Page within a brief bounded grace window.
                                    tokio::select! {
                                        biased;
                                        _ = shutdown.wait() => NavSelect::Shutdown,
                                        _ = reply_closed(&mut reply) => NavSelect::CallerClosed,
                                        join_res = &mut nav_task => NavSelect::Joined(Box::new(join_res)),
                                        _ = tokio::time::sleep(POST_COMMIT_TIMEOUT_GRACE) => NavSelect::TimedOut,
                                    }
                                } else {
                                    NavSelect::TimedOut
                                }
                            }
                        };

                        match nav_event {
                            NavSelect::Shutdown => {
                                nav_task.abort();
                                let _ = nav_task.await;
                                drop(pending_prev.borrow_mut().take());
                                clear_tab_meta(&meta, &binding);
                                if let Some(tx) = reply.take() {
                                    let _ = tx.send(Err(HostError::Cancelled));
                                }
                                should_exit = true;
                            }
                            NavSelect::CallerClosed => {
                                nav_task.abort();
                                let _ = nav_task.await;
                                current = pending_prev.borrow_mut().take();
                                reconcile_preserved_state(current.as_ref(), &meta, &binding);
                            }
                            NavSelect::TimedOut => {
                                nav_task.abort();
                                let _ = nav_task.await;
                                current = pending_prev.borrow_mut().take();
                                reconcile_preserved_state(current.as_ref(), &meta, &binding);
                                if let Some(tx) = reply.take() {
                                    let ms = timeout.map(|d| d.as_millis()).unwrap_or(0);
                                    let _ = tx.send(Err(HostError::Timeout(format!(
                                        "navigation to {safe_url} timed out after {ms}ms"
                                    ))));
                                }
                            }
                            NavSelect::Joined(join_res) => {
                                let res = match *join_res {
                                    Ok(Ok(mut outcome)) => {
                                        // Always install a committed Page and update
                                        // TabMeta even on post-commit `wait_for_spa`,
                                        // build/drain, or boundary timeouts so
                                        // `/evaluate`, `/diagnostics`, `/content`,
                                        // and `/tabs` stay inspectable on the partial render.
                                        pump_cross_tab_events(&mut outcome.page, &meta, &binding).await;
                                        cdp_state.on_page_committed(&mut outcome.page);
                                        let snap = snapshot_and_record(&mut outcome.page, &meta, &binding);
                                        current = Some(outcome.page);

                                        if let Some(wait_err) = outcome.wait_error {
                                            classify_nav_error(
                                                &safe_url,
                                                timeout,
                                                started_at.elapsed(),
                                                wait_err.to_string(),
                                            )
                                        } else if let Some(limit) = timeout.filter(|&l| started_at.elapsed() >= l) {
                                            Err(HostError::Timeout(format!(
                                                "navigation to {safe_url} timed out after {}ms",
                                                limit.as_millis()
                                            )))
                                        } else {
                                            Ok(snap)
                                        }
                                    }
                                    Ok(Err(err_msg)) => {
                                        current = pending_prev.borrow_mut().take();
                                        reconcile_preserved_state(current.as_ref(), &meta, &binding);
                                        classify_nav_error(
                                            &safe_url,
                                            timeout,
                                            started_at.elapsed(),
                                            err_msg,
                                        )
                                    }
                                    Err(join_err) => {
                                        current = pending_prev.borrow_mut().take();
                                        reconcile_preserved_state(current.as_ref(), &meta, &binding);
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
                            cdp_state.effective_profile(&profile),
                            client.clone(),
                            binding.clone(),
                            cdp_state.main_world_init_scripts(),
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
                                    cdp_state.on_page_committed(&mut page);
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
                    TabCmd::Evaluate {
                        js,
                        await_promise,
                        timeout,
                        mut reply,
                    } => {
                        if reply.is_closed() {
                            continue;
                        }
                        let Some(page) = current.as_mut() else {
                            let _ = reply.send(Err(HostError::NoPage));
                            continue;
                        };
                        sync_http_cookies(page, &client).await;
                        pump_cross_tab_events(page, &meta, &binding).await;
                        if !await_promise && timeout.is_none() {
                            let out = page
                                .evaluate(&js)
                                .map_err(|e| HostError::Engine(e.to_string()));
                            if out.is_ok() && !shutdown.is_signaled() && !inbox.is_closed() {
                                flush_post_command(page, &meta, &binding).await;
                            }
                            let _ = reply.send(out);
                        } else {
                            let eval_timeout = timeout.unwrap_or(crate::DEFAULT_EVAL_TIMEOUT);
                            enum EvalSelect {
                                Shutdown,
                                CallerClosed,
                                Done(Result<String, HostError>),
                            }
                            let outcome = {
                                let eval_fut =
                                    page.evaluate_with_options(&js, await_promise, eval_timeout);
                                tokio::pin!(eval_fut);
                                tokio::select! {
                                    biased;
                                    _ = shutdown.wait() => EvalSelect::Shutdown,
                                    _ = reply.closed() => EvalSelect::CallerClosed,
                                    res = &mut eval_fut => EvalSelect::Done(res.map_err(|e| {
                                        let msg = e.to_string();
                                        if crate::is_eval_timeout_error(&msg) {
                                            HostError::EvaluateTimeout(msg)
                                        } else {
                                            HostError::Engine(msg)
                                        }
                                    })),
                                }
                            };
                            match outcome {
                                EvalSelect::Shutdown => {
                                    page.event_loop()
                                        .runtime_mut()
                                        .cancel_terminate_execution();
                                    page.clear_pending_eval_promise();
                                    let _ = reply.send(Err(HostError::Cancelled));
                                    break 'outer;
                                }
                                EvalSelect::CallerClosed => {
                                    page.event_loop()
                                        .runtime_mut()
                                        .cancel_terminate_execution();
                                    page.clear_pending_eval_promise();
                                    refresh_live_meta(page, &meta, &binding);
                                }
                                EvalSelect::Done(res) => {
                                    if res.is_ok() && !shutdown.is_signaled() && !inbox.is_closed()
                                    {
                                        flush_post_command(page, &meta, &binding).await;
                                    } else {
                                        refresh_live_meta(page, &meta, &binding);
                                    }
                                    let _ = reply.send(res);
                                }
                            }
                        }
                    }
                    TabCmd::Click { .. }
                    | TabCmd::TypeText { .. }
                    | TabCmd::Scroll { .. }
                    | TabCmd::WaitFor { .. }
                    | TabCmd::Hover { .. }
                    | TabCmd::Press { .. }
                    | TabCmd::SelectOption { .. }
                    | TabCmd::SetInputFiles { .. } => {
                        let ctx = InteractCtx::new(&client, &meta, &binding, &inbox, &shutdown);
                        if handle_interact_cmd(&mut current, &ctx, cmd).await {
                            break 'outer;
                        }
                    }
                    cmd @ (TabCmd::ListFrames { .. }
                    | TabCmd::FrameEvaluate { .. }
                    | TabCmd::FrameQueryText { .. }
                    | TabCmd::FrameClick { .. }
                    | TabCmd::FrameTypeText { .. }
                    | TabCmd::FrameScroll { .. }
                    | TabCmd::FrameWaitFor { .. }
                    | TabCmd::FrameHover { .. }
                    | TabCmd::FramePress { .. }
                    | TabCmd::FrameSelectOption { .. }
                    | TabCmd::FrameSetInputFiles { .. }) => {
                        let ctx = InteractCtx::new(&client, &meta, &binding, &inbox, &shutdown);
                        if handle_frame_cmd(&mut current, &ctx, cmd).await {
                            break 'outer;
                        }
                    }
                    TabCmd::Cdp(cdp_cmd) => {
                        let env = CdpWorkerEnv {
                            profile: &profile,
                            client: &client,
                            binding: &binding,
                            inbox: &inbox,
                            meta: &meta,
                            shutdown: &shutdown,
                        };
                        if handle_tab_cdp_cmd(&mut current, &mut cdp_state, &env, cdp_cmd).await {
                            break 'outer;
                        }
                    }
                    cmd @ (TabCmd::EvaluateJson { .. }
                    | TabCmd::Extract { .. }
                    | TabCmd::Locator(_)) => {
                        let ctx = InteractCtx::new(&client, &meta, &binding, &inbox, &shutdown);
                        if handle_tab_locator_or_extract_cmd(&mut current, &ctx, cmd).await {
                            break 'outer;
                        }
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

            // Explicitly cancel pending CDP evals and drop the Page inside the V8 thread.
            cdp_state.abort_pending_evals(current.as_mut(), HostError::Cancelled);
            drop(current.take());
        }),
    );
}

struct SpawnNavArgs {
    url: String,
    profile: StealthProfile,
    client: HttpClient,
    binding: TabContextBinding,
    max_iter: u8,
    timeout: Option<Duration>,
    wait: Option<SpaWaitOptions>,
    before_commit: BeforeCommitHook,
    init_scripts: Vec<String>,
}

#[inline(never)]
fn spawn_nav_task(
    args: SpawnNavArgs,
) -> tokio::task::JoinHandle<Result<NavigateTabOutcome, String>> {
    tokio::task::spawn_local(async move {
        let SpawnNavArgs {
            url,
            profile,
            client,
            binding,
            max_iter,
            timeout,
            wait,
            before_commit,
            init_scripts,
        } = args;
        navigate_with_init_scripts(CdpNavArgs {
            url,
            profile,
            client,
            binding,
            max_iter,
            timeout,
            wait,
            before_commit,
            init_scripts,
        })
        .await
    })
}

#[inline(never)]
fn spawn_blank_task(
    url: String,
    profile: StealthProfile,
    client: HttpClient,
    binding: TabContextBinding,
    init_scripts: Vec<String>,
) -> tokio::task::JoinHandle<Result<crate::Page, String>> {
    tokio::task::spawn_local(async move {
        if init_scripts.is_empty() {
            crate::Page::from_html_with_tab_context(
                "<!DOCTYPE html><html><head></head><body></body></html>",
                &url,
                Some(profile),
                Some(client),
                binding,
            )
            .await
            .map_err(|e| e.to_string())
        } else {
            build_html_page(
                "<!DOCTYPE html><html><head></head><body></body></html>",
                &url,
                profile,
                client,
                binding,
                init_scripts,
            )
            .await
        }
    })
}

pub(super) async fn sync_http_cookies(page: &mut crate::Page, client: &HttpClient) {
    let url = page.url().to_string();
    if url.starts_with("http://") || url.starts_with("https://") {
        crate::page_persistence::sync_js_cookies_from_client(page.event_loop(), client, &url).await;
    }
}

/// Flush ready microtasks and any queued cross-tab events after a completed
/// host command without sleeping on unrelated in-flight network fetches or
/// future timers, then refresh live tab metadata once.
pub(super) async fn flush_post_command(
    page: &mut crate::Page,
    meta: &RwLock<TabMetaSnapshot>,
    binding: &TabContextBinding,
) {
    let mut delivered_cross_tab = false;
    for _ in 0..MAX_POST_CMD_FLUSH_ROUNDS {
        let _ = page.event_loop().drain_ready().await;
        if page.drain_cross_tab_events() == 0 {
            break;
        }
        delivered_cross_tab = true;
    }
    if delivered_cross_tab {
        let _ = page.event_loop().drain_ready().await;
    }
    refresh_live_meta(page, meta, binding);
}

pub(super) async fn pump_cross_tab_events(
    page: &mut crate::Page,
    meta: &RwLock<TabMetaSnapshot>,
    binding: &TabContextBinding,
) {
    let mut delivered = false;
    for _ in 0..MAX_POST_CMD_FLUSH_ROUNDS {
        if page.drain_cross_tab_events() == 0 {
            break;
        }
        delivered = true;
        let _ = page.event_loop().drain_ready().await;
    }
    if delivered {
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

pub(super) fn refresh_live_meta(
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

/// Preserve tab metadata and thread-local document URL if a previously
/// committed `Page` survived a pre-commit navigation failure/timeout; clear
/// metadata only when no `Page` is installed.
fn reconcile_preserved_state(
    current: Option<&crate::Page>,
    meta: &RwLock<TabMetaSnapshot>,
    binding: &TabContextBinding,
) {
    if let Some(prev) = current {
        let url = prev.url().to_string();
        crate::js_runtime::module_loader::set_document_url(&url);
        binding.context.update_tab_location(&binding.tab_id, &url);
    } else {
        clear_tab_meta(meta, binding);
    }
}

fn classify_nav_error(
    safe_url: &str,
    timeout: Option<Duration>,
    elapsed: Duration,
    err_msg: String,
) -> Result<PageSnapshot, HostError> {
    if let Some(limit) = timeout {
        if elapsed >= limit || is_budget_timeout_error(&err_msg) {
            return Err(HostError::Timeout(format_nav_timeout_message(
                safe_url,
                Some(limit),
                &err_msg,
            )));
        }
        return Err(HostError::Engine(err_msg));
    }
    if is_budget_timeout_error(&err_msg) {
        Err(HostError::Timeout(format_nav_timeout_message(
            safe_url, None, &err_msg,
        )))
    } else {
        Err(HostError::Engine(err_msg))
    }
}

/// Format a single-layer, non-nested navigation timeout message so `"timed out"`
/// never repeats (e.g. `navigation to <url> timed out after 15000ms: <reason>`).
fn format_nav_timeout_message(safe_url: &str, limit: Option<Duration>, err_msg: &str) -> String {
    let prefix = match limit {
        Some(d) => format!(
            "navigation to {safe_url} timed out after {}ms",
            d.as_millis()
        ),
        None => format!("navigation to {safe_url} timed out"),
    };
    match extract_timeout_detail(err_msg) {
        Some(detail) => format!("{prefix}: {detail}"),
        None => prefix,
    }
}

/// Strip redundant inner `"navigation timed out after <N>ms"` /
/// `"navigation budget exhausted (<N>ms)"` wrappers from an engine error message,
/// returning only the concise underlying reason when present.
fn extract_timeout_detail(err_msg: &str) -> Option<&str> {
    let trimmed = err_msg.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if lower.starts_with("navigation timed out after ") {
        let after = &trimmed["navigation timed out after ".len()..];
        after.find("ms").map(|idx| &after[idx + 2..]).unwrap_or("")
    } else if lower.starts_with("navigation budget exhausted") {
        let after = &trimmed["navigation budget exhausted".len()..];
        if let Some(s) = after.trim_start().strip_prefix('(') {
            s.find(')').map(|idx| &s[idx + 1..]).unwrap_or("")
        } else {
            after
        }
    } else if lower.contains("timed out") {
        return None;
    } else {
        return Some(trimmed);
    };

    let detail = rest.trim().trim_start_matches(':').trim();
    let detail = detail
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(detail)
        .trim();
    if detail.is_empty() || detail.to_ascii_lowercase().contains("timed out") {
        None
    } else {
        Some(detail)
    }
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
#[path = "tab_worker_tests.rs"]
mod tests;
