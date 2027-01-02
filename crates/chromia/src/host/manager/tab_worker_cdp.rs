//! Tab-worker CDP state, re-entrant `awaitPromise` polling, persistent init
//! scripts / bindings / viewport overrides, `Page.setDocumentContent`, and
//! click/JS-triggered navigation follow.
//!
//! Keeps `tab_worker.rs` strictly below 800 lines while guaranteeing zero
//! deadlock on re-entrant Playwright `page.exposeFunction` binding callbacks.
//! The page is only polled while a client waits for it or while it loads, see
//! [`CdpTabState::is_waiting`].

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::RwLock;
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};

use crate::cdp::runtime::{
    PendingEvalHandle, StartEvalOutcome, add_binding, apply_user_agent_override,
    apply_viewport_override, cancel_pending_eval, crash_of, create_isolated_world, is_loading,
    list_execution_contexts, next_context_id_on_page, poll_pending_eval, remove_binding,
    run_script_in_isolated_world, start_call_function_on, start_evaluate,
};
use crate::cdp::{
    CdpEventOut, CdpInitScript, CdpTabCmd, CdpTabResponse, ExecutionContextDesc, ViewportOverride,
};
use crate::host::HostError;
use crate::host::manager::tab_handle::{ShutdownChannel, TabMetaSnapshot};
use crate::host::manager::tab_handle_cdp::TabCdpCmd;
use crate::host::manager::tab_worker::{
    BLANK_PAGE, flush_post_command, pump_cross_tab_events, refresh_live_meta, sync_http_cookies,
};
use crate::net::HttpClient;
use crate::page::Page;
use crate::page_persistence::BeforeCommitHook;
use crate::stealth::StealthProfile;
use crate::tab_context::{TabContextBinding, TabInbox, TabNavOptions};

const MAX_INIT_SCRIPTS: usize = 256;
const MAX_PERSISTENT_BINDINGS: usize = 256;

#[derive(Debug, Clone)]
struct PersistentBinding {
    name: String,
    execution_context_name: Option<String>,
}

#[derive(Debug, Clone)]
struct UaOverride {
    user_agent: String,
    accept_language: Option<String>,
    platform: Option<String>,
}

struct PendingTabCdpEval {
    handle: PendingEvalHandle,
    reply: oneshot::Sender<Result<CdpTabResponse, HostError>>,
}

/// Persistent tab-level CDP state surviving across document navigations.
pub(super) struct CdpTabState {
    event_sink: Option<mpsc::UnboundedSender<CdpEventOut>>,
    init_scripts: Vec<CdpInitScript>,
    next_script_seq: u64,
    bindings: Vec<PersistentBinding>,
    viewport_override: Option<ViewportOverride>,
    ua_override: Option<UaOverride>,
    next_context_id: i64,
    pending_evals: Vec<PendingTabCdpEval>,
    /// The address of the page that the client knows.
    known_url: String,
    /// Whether the page has used up its memory, and there is no other one yet.
    has_crashed: bool,
}

impl Default for CdpTabState {
    fn default() -> Self {
        Self {
            event_sink: None,
            init_scripts: Vec::new(),
            next_script_seq: 1,
            bindings: Vec::new(),
            viewport_override: None,
            ua_override: None,
            next_context_id: 1,
            pending_evals: Vec::new(),
            known_url: String::new(),
            has_crashed: false,
        }
    }
}

impl CdpTabState {
    /// Whether the client waits for the page: for a promise, or for the `load` event
    /// of a document that it has written, or that has met the condition of a
    /// navigation before that (enables the short pump branch in `tab_worker`). Each
    /// document counts as loaded after some time.
    pub(super) fn is_waiting(&self, current: Option<&mut Page>) -> bool {
        !self.pending_evals.is_empty() || current.is_some_and(is_loading)
    }

    /// The page has used up its memory and is closed.
    pub(super) fn on_page_crashed(&mut self) {
        self.abort_pending_evals(None, HostError::Engine("Target crashed".into()));
        self.has_crashed = true;
        self.emit_event(CdpEventOut::TargetCrashed);
    }

    /// Clone `base` with any active CDP viewport and user-agent overrides applied.
    pub(super) fn effective_profile(&self, base: &StealthProfile) -> StealthProfile {
        let mut p = base.clone();
        if let Some(vp) = self.viewport_override {
            let w = vp.width.max(1);
            let h = vp.height.max(1);
            p.inner_width = w;
            p.inner_height = h;
            p.outer_width = w;
            p.outer_height = h;
            p.screen_width = w;
            p.screen_height = h;
            if vp.device_scale_factor.is_finite() && vp.device_scale_factor > 0.0 {
                p.device_pixel_ratio = vp.device_scale_factor;
            }
        }
        if let Some(ref ua) = self.ua_override {
            if !ua.user_agent.is_empty() {
                p.user_agent = ua.user_agent.clone();
            }
            if let Some(ref lang) = ua.accept_language {
                let primary = lang.split(',').next().unwrap_or(lang).trim();
                if !primary.is_empty() {
                    p.language = primary.to_string();
                }
            }
            if let Some(ref plat) = ua.platform
                && !plat.is_empty()
            {
                p.platform = plat.clone();
            }
        }
        p
    }

    /// Collect main-world `addScriptToEvaluateOnNewDocument` script sources.
    pub(super) fn main_world_init_scripts(&self) -> Vec<String> {
        self.init_scripts
            .iter()
            .filter(|s| {
                s.world_name.as_deref().unwrap_or("").is_empty() && !s.source.trim().is_empty()
            })
            .map(|s| s.source.clone())
            .collect()
    }

    fn emit_event(&mut self, ev: CdpEventOut) {
        if let Some(ref tx) = self.event_sink
            && tx.send(ev).is_err()
        {
            self.event_sink = None;
        }
    }

    /// Cancel all in-flight pending CDP Promises with `err` (on navigation or shutdown).
    pub(super) fn abort_pending_evals(&mut self, current: Option<&mut Page>, reason: HostError) {
        let pending = std::mem::take(&mut self.pending_evals);
        let msg = reason.to_string();
        if let Some(page) = current {
            for item in &pending {
                cancel_pending_eval(page, item.handle.eval_id);
            }
        }
        for item in pending {
            let err = match &reason {
                HostError::Cancelled => HostError::Cancelled,
                _ => HostError::Engine(msg.clone()),
            };
            let _ = item.reply.send(Err(err));
        }
    }

    /// Synchronize a freshly committed [`Page`] with persistent CDP state:
    /// fresh monotonic `default_context_id`, event sink + native hooks,
    /// viewport/UA overrides, persistent bindings, and isolated-world init scripts.
    pub(super) fn on_page_committed(&mut self, page: &mut Page) -> Vec<ExecutionContextDesc> {
        self.abort_pending_evals(
            None,
            HostError::Engine("Execution context was destroyed.".into()),
        );

        self.known_url = page.url();
        self.has_crashed = false;
        let default_id = self.next_context_id;
        self.next_context_id += 1;
        page.init_cdp_default_context(default_id);
        page.set_cdp_event_sink(self.event_sink.clone());

        if let Some(vp) = self.viewport_override {
            apply_viewport_override(page, Some(vp));
        }
        if let Some(ref ua) = self.ua_override {
            apply_user_agent_override(
                page,
                &ua.user_agent,
                ua.accept_language.as_deref(),
                ua.platform.as_deref(),
            );
        }

        // 1. Pre-create isolated worlds declared by `addScriptToEvaluateOnNewDocument`
        //    so persistent bindings targeting those worlds can attach before init scripts run.
        for script in &self.init_scripts {
            if let Some(wn) = script.world_name.as_deref().filter(|s| !s.is_empty()) {
                let _ = create_isolated_world(page, Some(wn), None);
            }
        }

        // 2. Re-install persistent `Runtime.addBinding` bindings on main world and
        //    any already-existing isolated worlds (never creates phantom worlds).
        for b in &self.bindings {
            let _ = add_binding(page, &b.name, None, b.execution_context_name.as_deref());
        }

        // 3. Execute isolated-world `addScriptToEvaluateOnNewDocument` scripts.
        for script in &self.init_scripts {
            if let Some(wn) = script.world_name.as_deref().filter(|s| !s.is_empty()) {
                let _ = run_script_in_isolated_world(page, &script.source, wn, None);
            }
        }

        self.sync_next_context_id(page);
        list_execution_contexts(page)
    }

    fn sync_next_context_id(&mut self, page: &mut Page) {
        let next_on_page = next_context_id_on_page(page);
        if next_on_page > self.next_context_id {
            self.next_context_id = next_on_page;
        }
    }
}

/// Borrowed tab-worker environment passed to CDP command handlers.
pub(super) struct CdpWorkerEnv<'a> {
    pub(super) profile: &'a StealthProfile,
    pub(super) client: &'a HttpClient,
    pub(super) binding: &'a TabContextBinding,
    pub(super) inbox: &'a TabInbox,
    pub(super) meta: &'a RwLock<TabMetaSnapshot>,
    pub(super) shutdown: &'a ShutdownChannel,
}

async fn ensure_page_loaded(
    current: &mut Option<Page>,
    cdp: &mut CdpTabState,
    env: &CdpWorkerEnv<'_>,
) -> Result<(), HostError> {
    if current.is_some() {
        return Ok(());
    }
    if cdp.has_crashed {
        return Err(HostError::Engine("Target crashed".into()));
    }
    let profile = cdp.effective_profile(env.profile);
    let init_scripts = cdp.main_world_init_scripts();
    let mut page = Page::from_html_in_tab(
        BLANK_PAGE,
        "about:blank",
        Some(profile),
        Some(env.client.clone()),
        env.binding.clone(),
        init_scripts,
    )
    .await
    .map_err(|e| HostError::Engine(e.to_string()))?;
    cdp.on_page_committed(&mut page);
    refresh_live_meta(&mut page, env.meta, env.binding);
    *current = Some(page);
    Ok(())
}

/// Detect and execute any link-click / form-submit / JS `pending_navigation`
/// or same-document URL update (`history.pushState` / hash) triggered by a
/// CDP command.
async fn check_and_follow_navigation(
    current: &mut Option<Page>,
    cdp: &mut CdpTabState,
    env: &CdpWorkerEnv<'_>,
) {
    let pending_opt = current
        .as_mut()
        .and_then(|p| p.event_loop().runtime_mut().take_pending_navigation());

    if let Some(pending) = pending_opt {
        let url = pending.url;
        if url.starts_with("http://") || url.starts_with("https://") {
            cdp.emit_event(CdpEventOut::FrameStartedLoading { url: url.clone() });

            let pending_prev: Rc<RefCell<Option<Page>>> = Rc::new(RefCell::new(current.take()));
            let prev_for_commit = Rc::clone(&pending_prev);
            let before_commit: BeforeCommitHook =
                Rc::new(RefCell::new(Some(Box::new(move || {
                    drop(prev_for_commit.borrow_mut().take());
                }))));

            let profile = cdp.effective_profile(env.profile);
            let init_scripts = cdp.main_world_init_scripts();
            let nav_res = Box::pin(Page::navigate_with_tab_context_with_options(
                &url,
                profile,
                env.client.clone(),
                env.binding.clone(),
                TabNavOptions {
                    max_iterations: 3,
                    nav_budget: Some(Duration::from_secs(30)),
                    wait_opts: None,
                    before_commit: Some(before_commit),
                    init_scripts,
                },
            ))
            .await;

            match nav_res {
                Ok(mut outcome) => {
                    pump_cross_tab_events(&mut outcome.page, env.meta, env.binding).await;
                    let contexts = cdp.on_page_committed(&mut outcome.page);
                    let final_url = outcome.page.url();
                    let final_title = outcome.page.title();
                    refresh_live_meta(&mut outcome.page, env.meta, env.binding);
                    *current = Some(outcome.page);
                    cdp.emit_event(CdpEventOut::FrameNavigated {
                        url: final_url,
                        title: final_title,
                        contexts,
                    });
                }
                Err(err) => {
                    tracing::debug!(error = %err, "CDP triggered navigation failed");
                    *current = pending_prev.borrow_mut().take();
                }
            }
            return;
        }
    }

    if let Some(page) = current.as_mut() {
        let url = page.url();
        if url != cdp.known_url {
            cdp.known_url.clone_from(&url);
            refresh_live_meta(page, env.meta, env.binding);
            cdp.emit_event(CdpEventOut::NavigatedWithinDocument { url });
        }
    }
}

/// Poll all pending `awaitPromise: true` CDP evaluations, after pumping the
/// event loop for one bounded tick if `pump_event_loop` says so (never blocking
/// incoming `TabCmd`s).
pub(super) async fn poll_pending_cdp_evals(
    current: &mut Option<Page>,
    cdp: &mut CdpTabState,
    env: &CdpWorkerEnv<'_>,
    pump_event_loop: bool,
) {
    if cdp.pending_evals.is_empty() && !pump_event_loop {
        return;
    }
    let Some(page) = current.as_mut() else {
        cdp.abort_pending_evals(None, HostError::NoPage);
        return;
    };

    if pump_event_loop {
        let _ = page
            .event_loop
            .run_until_idle(Duration::from_millis(20))
            .await;
        pump_cross_tab_events(page, env.meta, env.binding).await;
    } else {
        let _ = page.event_loop.drain_ready().await;
    }

    let now = Instant::now();
    let mut still_pending = Vec::with_capacity(cdp.pending_evals.len());
    let mut any_settled = false;

    for item in std::mem::take(&mut cdp.pending_evals) {
        if item.reply.is_closed() {
            cancel_pending_eval(page, item.handle.eval_id);
            continue;
        }
        if let Some(res) = poll_pending_eval(page, &item.handle) {
            let _ = item.reply.send(res.map(CdpTabResponse::Evaluate));
            any_settled = true;
            continue;
        }
        if now >= item.handle.deadline {
            cancel_pending_eval(page, item.handle.eval_id);
            let _ = item.reply.send(Err(HostError::EvaluateTimeout(
                "evaluate timed out awaiting Promise".into(),
            )));
            continue;
        }
        still_pending.push(item);
    }
    cdp.pending_evals = still_pending;

    if any_settled {
        refresh_live_meta(page, env.meta, env.binding);
    }
    // The page may have led to another one while it went on.
    if any_settled || pump_event_loop {
        check_and_follow_navigation(current, cdp, env).await;
    }
}

/// Top-level dispatcher for [`TabCdpCmd`] inside `tab_worker.rs`.
pub(super) async fn handle_tab_cdp_cmd(
    current: &mut Option<Page>,
    cdp: &mut CdpTabState,
    env: &CdpWorkerEnv<'_>,
    cmd: TabCdpCmd,
) -> bool {
    match cmd {
        TabCdpCmd::SetEventSink { sink } => {
            cdp.event_sink = sink.clone();
            if let Some(page) = current.as_mut() {
                page.set_cdp_event_sink(sink);
            }
            false
        }
        TabCdpCmd::SetInitScripts { scripts, reply } => {
            if scripts.len() > MAX_INIT_SCRIPTS {
                let _ = reply.send(Err(HostError::InvalidConfig(format!(
                    "init script count exceeds maximum of {MAX_INIT_SCRIPTS}"
                ))));
                return false;
            }
            cdp.init_scripts = scripts;
            let _ = reply.send(Ok(()));
            false
        }
        TabCdpCmd::Call { cmd, reply } => {
            if reply.is_closed() {
                return false;
            }
            handle_cdp_call(current, cdp, env, cmd, reply).await;
            env.shutdown.is_signaled()
        }
    }
}

async fn handle_cdp_call(
    current: &mut Option<Page>,
    cdp: &mut CdpTabState,
    env: &CdpWorkerEnv<'_>,
    cmd: CdpTabCmd,
    reply: oneshot::Sender<Result<CdpTabResponse, HostError>>,
) {
    // Commands that update tab-persistent state even before a Page exists.
    match cmd {
        CdpTabCmd::AddScriptToEvaluateOnNewDocument { source, world_name } => {
            if cdp.init_scripts.len() >= MAX_INIT_SCRIPTS {
                let _ = reply.send(Err(HostError::InvalidConfig(format!(
                    "init script limit ({MAX_INIT_SCRIPTS}) reached"
                ))));
                return;
            }
            let seq = cdp.next_script_seq;
            cdp.next_script_seq += 1;
            let identifier = format!("cdp-init-{seq}");
            cdp.init_scripts.push(CdpInitScript {
                identifier: identifier.clone(),
                source,
                world_name,
            });
            let _ = reply.send(Ok(CdpTabResponse::ScriptIdentifier { identifier }));
        }
        CdpTabCmd::RemoveScriptToEvaluateOnNewDocument { identifier } => {
            cdp.init_scripts.retain(|s| s.identifier != identifier);
            let _ = reply.send(Ok(CdpTabResponse::Empty));
        }
        CdpTabCmd::SetDeviceMetricsOverride(vp) => {
            cdp.viewport_override = Some(vp);
            if let Some(page) = current.as_mut() {
                apply_viewport_override(page, Some(vp));
            }
            let _ = reply.send(Ok(CdpTabResponse::Empty));
        }
        CdpTabCmd::ClearDeviceMetricsOverride => {
            cdp.viewport_override = None;
            if let Some(page) = current.as_mut() {
                let base = env.profile;
                apply_viewport_override(
                    page,
                    Some(ViewportOverride {
                        width: base.inner_width,
                        height: base.inner_height,
                        device_scale_factor: base.device_pixel_ratio,
                        mobile: false,
                    }),
                );
            }
            let _ = reply.send(Ok(CdpTabResponse::Empty));
        }
        CdpTabCmd::SetUserAgentOverride {
            user_agent,
            accept_language,
            platform,
        } => {
            cdp.ua_override = Some(UaOverride {
                user_agent: user_agent.clone(),
                accept_language: accept_language.clone(),
                platform: platform.clone(),
            });
            if let Some(page) = current.as_mut() {
                apply_user_agent_override(
                    page,
                    &user_agent,
                    accept_language.as_deref(),
                    platform.as_deref(),
                );
            }
            let _ = reply.send(Ok(CdpTabResponse::Empty));
        }
        CdpTabCmd::SetDocumentContent { html } => {
            let keep_url = current
                .as_ref()
                .map(Page::url)
                .unwrap_or_else(|| "about:blank".to_string());
            cdp.abort_pending_evals(
                current.as_mut(),
                HostError::Engine("Execution context was destroyed.".into()),
            );
            // Drop prior Page strictly BEFORE creating new V8 isolate (LIFO order).
            drop(current.take());

            let profile = cdp.effective_profile(env.profile);
            let init_scripts = cdp.main_world_init_scripts();
            let new_page = Page::from_html_in_tab(
                &html,
                &keep_url,
                Some(profile),
                Some(env.client.clone()),
                env.binding.clone(),
                init_scripts,
            );
            match new_page.await {
                Ok(mut page) => {
                    let contexts = cdp.on_page_committed(&mut page);
                    let url = page.url();
                    let title = page.title();
                    refresh_live_meta(&mut page, env.meta, env.binding);
                    *current = Some(page);
                    let _ = reply.send(Ok(CdpTabResponse::PageLoaded {
                        url,
                        title,
                        contexts,
                    }));
                }
                Err(e) => {
                    let _ = reply.send(Err(HostError::Engine(e.to_string())));
                }
            }
        }
        CdpTabCmd::RuntimeAddBinding {
            name,
            execution_context_id,
            execution_context_name,
        } => {
            if name.trim().is_empty() {
                let _ = reply.send(Err(HostError::InvalidConfig(
                    "binding name must be non-empty".into(),
                )));
                return;
            }
            if execution_context_id.is_none()
                && cdp.bindings.len() < MAX_PERSISTENT_BINDINGS
                && !cdp
                    .bindings
                    .iter()
                    .any(|b| b.name == name && b.execution_context_name == execution_context_name)
            {
                cdp.bindings.push(PersistentBinding {
                    name: name.clone(),
                    execution_context_name: execution_context_name.clone(),
                });
            }
            if let Err(e) = ensure_page_loaded(current, cdp, env).await {
                let _ = reply.send(Err(e));
                return;
            }
            let page = current.as_mut().expect("page ensured");
            let res = add_binding(
                page,
                &name,
                execution_context_id,
                execution_context_name.as_deref(),
            )
            .map(|()| CdpTabResponse::Empty);
            cdp.sync_next_context_id(page);
            let _ = reply.send(res);
        }
        CdpTabCmd::RuntimeRemoveBinding { name } => {
            cdp.bindings.retain(|b| b.name != name);
            if let Some(page) = current.as_mut() {
                remove_binding(page, &name);
            }
            let _ = reply.send(Ok(CdpTabResponse::Empty));
        }
        other => {
            if let Err(e) = ensure_page_loaded(current, cdp, env).await {
                let _ = reply.send(Err(e));
                return;
            }
            let page = current.as_mut().expect("page ensured");
            sync_http_cookies(page, env.client).await;
            pump_cross_tab_events(page, env.meta, env.binding).await;

            match other {
                CdpTabCmd::RuntimeEvaluate(params) => match start_evaluate(page, &params) {
                    StartEvalOutcome::Settled(res) => {
                        let res = *res;
                        if res.is_ok() && !env.shutdown.is_signaled() && !env.inbox.is_closed() {
                            flush_post_command(page, env.meta, env.binding).await;
                        }
                        let _ = reply.send(res.map(CdpTabResponse::Evaluate));
                        poll_pending_cdp_evals(current, cdp, env, false).await;
                        check_and_follow_navigation(current, cdp, env).await;
                    }
                    StartEvalOutcome::Pending(handle) => {
                        cdp.pending_evals.push(PendingTabCdpEval { handle, reply });
                        // Do an immediate zero-sleep microtask drain + check so
                        // `Promise.resolve().then(...)` settles instantaneously!
                        poll_pending_cdp_evals(current, cdp, env, false).await;
                    }
                },
                CdpTabCmd::RuntimeCallFunctionOn(params) => {
                    match start_call_function_on(page, &params) {
                        StartEvalOutcome::Settled(res) => {
                            let res = *res;
                            if res.is_ok() && !env.shutdown.is_signaled() && !env.inbox.is_closed()
                            {
                                flush_post_command(page, env.meta, env.binding).await;
                            }
                            let _ = reply.send(res.map(CdpTabResponse::Evaluate));
                            poll_pending_cdp_evals(current, cdp, env, false).await;
                            check_and_follow_navigation(current, cdp, env).await;
                        }
                        StartEvalOutcome::Pending(handle) => {
                            cdp.pending_evals.push(PendingTabCdpEval { handle, reply });
                            poll_pending_cdp_evals(current, cdp, env, false).await;
                        }
                    }
                }
                CdpTabCmd::CreateIsolatedWorld { world_name, .. } => {
                    let res = create_isolated_world(page, world_name.as_deref(), None).map(
                        |(execution_context_id, context, created)| {
                            if created
                                && let Some(wn) = world_name.as_deref().filter(|s| !s.is_empty())
                            {
                                for b in &cdp.bindings {
                                    if b.execution_context_name.as_deref() == Some(wn) {
                                        let _ = add_binding(
                                            page,
                                            &b.name,
                                            Some(execution_context_id),
                                            None,
                                        );
                                    }
                                }
                            }
                            CdpTabResponse::IsolatedWorld {
                                execution_context_id,
                                context,
                                created,
                            }
                        },
                    );
                    cdp.sync_next_context_id(page);
                    let _ = reply.send(res);
                }
                rest => {
                    let res = page.execute_cdp_cmd(rest).await;
                    let res = crash_of(page).map_or(res, Err);
                    if res.is_ok() && !env.shutdown.is_signaled() && !env.inbox.is_closed() {
                        flush_post_command(page, env.meta, env.binding).await;
                    }
                    cdp.sync_next_context_id(page);
                    // Follow link-click / form-submit navigation BEFORE replying to
                    // `Input.dispatchMouseEvent` / `Input.dispatchKeyEvent` so callers
                    // observe the new page deterministically with zero race window.
                    check_and_follow_navigation(current, cdp, env).await;
                    let _ = reply.send(res);
                    poll_pending_cdp_evals(current, cdp, env, false).await;
                }
            }
        }
    }
}
