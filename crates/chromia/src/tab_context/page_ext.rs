//! Multi-tab [`Page`] construction and cross-tab event pumping helpers.
//!
//! Kept in a dedicated submodule so `page.rs` never grows (net Δ ≤ 0).

use std::time::{Duration, Instant};

use crate::event_loop::BrowserEventLoop;
use crate::js_runtime::BrowserJsRuntime;
use crate::js_runtime::runtime::BrowserRuntimeOptions;
use crate::net::HttpClient;
use crate::page::{Page, is_secure_url};
use crate::page_persistence::{BeforeCommitHook, NavInitConfig, StorageAreas};
use crate::page_spa::{SpaWaitOptions, compute_spa_wait_budget};
use crate::profile_store::PersistedState;
use crate::script_runner;
use crate::stealth::StealthProfile;
use crate::stylesheet_collector;
use crate::tab_context::TabContextBinding;

/// Outcome of [`Page::navigate_with_tab_context_outcome`], preserving the
/// loaded [`Page`] even when a post-navigation [`SpaWaitOptions`] predicate
/// timed out so callers (such as `BrowserHost` / `TabWorker`) can keep the
/// partially-hydrated document installed for subsequent `evaluate` /
/// `screenshot` / inspection calls while still surfacing the wait error.
pub struct NavigateTabOutcome {
    /// The loaded page (populated even when `wait_error` is `Some`).
    pub page: Page,
    /// `Some(err)` if post-commit page build/drain/poll or [`Page::wait_for_spa`]
    /// timed out after the document committed, or if the scripts used up their
    /// memory.
    pub wait_error: Option<deno_core::error::AnyError>,
    /// Whether the navigation has already waited for what its caller wants.
    pub(crate) has_waited: bool,
}

impl NavigateTabOutcome {
    pub(crate) fn ok(mut page: Page) -> Self {
        let wait_error = page.memory_error();
        Self {
            page,
            wait_error,
            has_waited: false,
        }
    }

    pub(crate) fn waited(page: Page, met: Result<(), deno_core::error::AnyError>) -> Self {
        let mut outcome = Self::ok(page);
        outcome.wait_error = outcome.wait_error.or(met.err());
        outcome.has_waited = true;
        outcome
    }

    /// Wait for what the caller of a navigation wants if that is still to do. A
    /// page that took too long to load is not waited for.
    pub(crate) async fn wait(
        &mut self,
        options: Option<&SpaWaitOptions>,
        nav_budget: Option<Duration>,
        started_at: Instant,
    ) {
        if let Some(options) = options.filter(|options| !options.is_empty())
            && self.wait_error.is_none()
            && !self.has_waited
        {
            let budget = compute_spa_wait_budget(nav_budget, started_at.elapsed());
            let met = Box::pin(self.page.wait_for_spa(options, budget)).await;
            self.wait_error = met.err();
            self.has_waited = true;
        }
    }

    pub(crate) fn timed_out(page: Page, err: deno_core::error::AnyError) -> Self {
        Self {
            page,
            wait_error: Some(err),
            has_waited: false,
        }
    }

    pub(crate) fn into_page(self) -> Result<Page, deno_core::error::AnyError> {
        match self.wait_error {
            Some(err) => Err(err),
            None => Ok(self.page),
        }
    }
}

/// Bundle of per-navigation inputs passed from `page.rs` to build
/// [`BrowserRuntimeOptions`] without growing `page.rs`.
pub(crate) struct PageRuntimeBuild<'a> {
    pub(crate) url: &'a str,
    pub(crate) profile: &'a StealthProfile,
    pub(crate) stylesheets: Vec<String>,
    pub(crate) storage: Option<StorageAreas>,
    pub(crate) indexed_db: Option<serde_json::Value>,
    pub(crate) client: &'a HttpClient,
    pub(crate) init_cfg: &'a NavInitConfig,
}

impl<'a> PageRuntimeBuild<'a> {
    pub(crate) fn into_options(self) -> BrowserRuntimeOptions {
        if let Some(ref hook) = self.init_cfg.before_commit
            && let Some(cb) = hook.borrow_mut().take()
        {
            cb();
        }
        if let Some(ref binding) = self.init_cfg.tab_binding {
            binding
                .context
                .update_tab_location(&binding.tab_id, self.url);
        }
        BrowserRuntimeOptions {
            base_url: url::Url::parse(self.url).ok(),
            stealth_profile: Some(self.profile.clone()),
            stylesheets: self.stylesheets,
            init_scripts: self.init_cfg.init_scripts.clone(),
            storage: self.storage,
            indexed_db: self.indexed_db,
            http_client: Some(self.client.clone()),
            is_secure_context: is_secure_url(self.url),
            enable_humanize: self.init_cfg.enable_humanize,
            tab_binding: self.init_cfg.tab_binding.clone(),
            ..Default::default()
        }
    }
}

/// Options bundle for [`Page::navigate_with_tab_context_with_options`].
pub(crate) struct TabNavOptions<'a> {
    pub(crate) max_iterations: u8,
    pub(crate) nav_budget: Option<Duration>,
    pub(crate) wait_opts: Option<&'a SpaWaitOptions>,
    pub(crate) before_commit: Option<BeforeCommitHook>,
    /// Run in each new document before its own scripts.
    pub(crate) init_scripts: Vec<String>,
}

impl Page {
    /// Internal variant of [`Page::navigate`] that accepts a one-shot
    /// [`BeforeCommitHook`] invoked strictly after pre-commit HTTP/subresource
    /// fetches succeed and strictly before V8 creates the new `OwnedIsolate`.
    ///
    /// Used by single-page host workers (such as [`crate::host::EngineHandle`])
    /// to drop any previously loaded [`Page`] in strict V8 LIFO isolate order
    /// while preserving it intact when navigation fails before commit.
    pub(crate) async fn navigate_with_before_commit(
        url: &str,
        profile: StealthProfile,
        max_iterations: u8,
        before_commit: BeforeCommitHook,
    ) -> Result<Self, deno_core::error::AnyError> {
        let client = HttpClient::shared(&profile)
            .map_err(|e| deno_core::error::AnyError::msg(e.to_string()))?;
        let init_cfg = NavInitConfig::humanized().with_before_commit(before_commit);
        Box::pin(Self::navigate_with_client_internal(
            url,
            profile,
            client,
            None,
            max_iterations,
            init_cfg,
            Self::default_solvers(),
            None,
        ))
        .await?
        .into_page()
    }

    /// Navigate using an isolated [`HttpClient`] bound to a shared multi-tab
    /// [`TabContextBinding`], returning [`NavigateTabOutcome`] so the loaded
    /// [`Page`] is preserved even if a post-navigation [`SpaWaitOptions`]
    /// predicate times out.
    ///
    /// Live `localStorage` and `IndexedDB` are served directly from
    /// `binding.context` (never overwritten with a stale `PersistedState`
    /// snapshot), while `sessionStorage` remains strictly per-tab.
    pub async fn navigate_with_tab_context_outcome(
        url: &str,
        profile: StealthProfile,
        client: HttpClient,
        binding: TabContextBinding,
        max_iterations: u8,
        nav_budget: Option<Duration>,
        wait_opts: Option<&SpaWaitOptions>,
    ) -> Result<NavigateTabOutcome, deno_core::error::AnyError> {
        Box::pin(Self::navigate_with_tab_context_with_options(
            url,
            profile,
            client,
            binding,
            TabNavOptions {
                max_iterations,
                nav_budget,
                wait_opts,
                before_commit: None,
                init_scripts: Vec::new(),
            },
        ))
        .await
    }

    /// Internal variant of [`Page::navigate_with_tab_context_outcome`] that
    /// accepts an optional one-shot `before_commit` hook invoked strictly after
    /// pre-commit HTTP/subresource fetches succeed and strictly before creating
    /// the new `v8::OwnedIsolate`. When `before_commit` is `Some`, `TabInbox`
    /// location updates are deferred until commit so pre-commit failures never
    /// overwrite the previously committed tab URL.
    pub(crate) async fn navigate_with_tab_context_with_options(
        url: &str,
        profile: StealthProfile,
        client: HttpClient,
        binding: TabContextBinding,
        opts: TabNavOptions<'_>,
    ) -> Result<NavigateTabOutcome, deno_core::error::AnyError> {
        let TabNavOptions {
            max_iterations,
            nav_budget,
            wait_opts,
            before_commit,
            init_scripts,
        } = opts;
        let started_at = Instant::now();
        if before_commit.is_none() {
            binding.context.update_tab_location(&binding.tab_id, url);
        }

        let mut init_cfg = NavInitConfig::humanized()
            .with_tab_binding(binding.clone())
            .with_wait(wait_opts);
        init_cfg.init_scripts = init_scripts;
        if let Some(hook) = before_commit {
            init_cfg = init_cfg.with_before_commit(hook);
        }

        let client = {
            let c = client.with_tab_id(binding.tab_id.clone());
            if c.download_interceptor().is_some() {
                c
            } else {
                c.with_download_interceptor(std::sync::Arc::clone(
                    binding.context.download_interceptor(),
                ))
            }
        };

        let mut outcome = Box::pin(Self::navigate_with_client_internal(
            url,
            profile,
            client,
            None,
            max_iterations,
            init_cfg,
            Self::default_solvers(),
            nav_budget,
        ))
        .await?;

        // Sync final URL (post-redirect) into TabInbox and drain any cross-tab
        // events queued while this tab was loading.
        binding
            .context
            .update_tab_location(&binding.tab_id, &outcome.page.url());
        outcome.page.drain_cross_tab_events();
        outcome.wait(wait_opts, nav_budget, started_at).await;
        outcome.page.drain_cross_tab_events();
        Ok(outcome)
    }

    /// Navigate using an isolated [`HttpClient`] bound to a shared multi-tab
    /// [`TabContextBinding`].
    ///
    /// Delegates to [`Page::navigate_with_tab_context_outcome`] and converts
    /// any post-navigation wait timeout into `Err`.
    pub async fn navigate_with_tab_context(
        url: &str,
        profile: StealthProfile,
        client: HttpClient,
        binding: TabContextBinding,
        max_iterations: u8,
        nav_budget: Option<Duration>,
        wait_opts: Option<&SpaWaitOptions>,
    ) -> Result<Self, deno_core::error::AnyError> {
        let outcome = Box::pin(Self::navigate_with_tab_context_outcome(
            url,
            profile,
            client,
            binding,
            max_iterations,
            nav_budget,
            wait_opts,
        ))
        .await?;
        outcome.into_page()
    }

    /// Construct a live [`Page`] directly from HTML bound to a shared multi-tab
    /// [`TabContextBinding`] (useful for `about:blank` popups spawned via
    /// `window.open()` and deterministic offline multi-tab tests).
    pub async fn from_html_with_tab_context(
        html: &str,
        url: &str,
        profile: Option<StealthProfile>,
        client: Option<HttpClient>,
        binding: TabContextBinding,
    ) -> Result<Self, deno_core::error::AnyError> {
        Self::from_html_in_tab(html, url, profile, client, binding, Vec::new()).await
    }

    /// The same with `init_scripts`, which run before those of the page.
    pub(crate) async fn from_html_in_tab(
        html: &str,
        url: &str,
        profile: Option<StealthProfile>,
        client: Option<HttpClient>,
        binding: TabContextBinding,
        init_scripts: Vec<String>,
    ) -> Result<Self, deno_core::error::AnyError> {
        binding.context.update_tab_location(&binding.tab_id, url);

        let mut dom = crate::html_parser::parse_html(html);
        let scripts = script_runner::find_scripts(&mut dom, url);
        let stylesheet_entries = stylesheet_collector::find_stylesheets(&dom, url);
        let stylesheets = stylesheet_collector::resolve_inline_only(&stylesheet_entries);

        let effective_client = {
            let c = match client {
                Some(c) => c,
                None => {
                    let p = profile
                        .clone()
                        .unwrap_or_else(crate::stealth::presets::chrome_160_ru);
                    HttpClient::new(&p)
                        .map_err(|e| deno_core::error::AnyError::msg(e.to_string()))?
                }
            }
            .with_tab_id(binding.tab_id.clone());
            if c.download_interceptor().is_some() {
                c
            } else {
                c.with_download_interceptor(std::sync::Arc::clone(
                    binding.context.download_interceptor(),
                ))
            }
        };

        let runtime = BrowserJsRuntime::try_with_options(
            dom,
            BrowserRuntimeOptions {
                base_url: url::Url::parse(url).ok(),
                stealth_profile: profile,
                stylesheets,
                init_scripts,
                http_client: Some(effective_client.clone()),
                is_secure_context: is_secure_url(url),
                tab_binding: Some(binding.clone()),
                ..Default::default()
            },
        )?;
        let mut event_loop = BrowserEventLoop::new(runtime);

        crate::page_spa::begin_first_document(&mut event_loop, url);

        for (i, script) in scripts.iter().enumerate() {
            if script.is_nomodule {
                continue;
            }
            if let Some(src) = &script.src {
                if let Some(code) =
                    script_runner::load_script_src_for_html(url, script, src, &effective_client)
                        .await
                {
                    if script.is_module {
                        crate::page_spa::eval_module_script(
                            &mut event_loop,
                            url,
                            script,
                            i,
                            code,
                            Duration::from_secs(10),
                            "from_html_tab",
                        )
                        .await;
                    } else {
                        crate::page_spa::set_current_script(&mut event_loop, Some(script.node_id));
                        if let Err(e) = event_loop.execute_script(&code) {
                            tracing::warn!(script_src = %src, error = %e, "Script error in external script");
                        }
                        crate::page_spa::set_current_script(&mut event_loop, None);
                    }
                }
            } else if !script.code.is_empty() {
                if script.is_module {
                    crate::page_spa::eval_module_script(
                        &mut event_loop,
                        url,
                        script,
                        i,
                        script.code.clone(),
                        Duration::from_secs(10),
                        "from_html_tab",
                    )
                    .await;
                } else {
                    crate::page_spa::set_current_script(&mut event_loop, Some(script.node_id));
                    if let Err(e) = event_loop.execute_script(&script.code) {
                        tracing::warn!(script_index = i, error = %e, "Script error in inline script");
                    }
                    crate::page_spa::set_current_script(&mut event_loop, None);
                }
            }
        }

        event_loop.runtime_mut().fire_document_lifecycle_events();

        // Drain any cross-tab events buffered before this tab finished setup,
        // then run microtasks/timers until idle.
        event_loop.runtime_mut().drain_cross_tab_events();
        let limit = Duration::from_secs(8);
        let _ = crate::page_spa::come_to_rest(&mut event_loop, limit, None).await;

        Ok(Page {
            children: Vec::new(),
            event_loop,
            url: url.to_string(),
            solvers: std::sync::Arc::from([]),
            persisted_origins: PersistedState::default(),
        })
    }

    /// Drain any queued cross-tab events (`StorageEvent`, `BroadcastChannel`,
    /// `WindowProxy.postMessage`) into this page's V8 isolate.
    pub fn drain_cross_tab_events(&mut self) -> usize {
        self.event_loop.runtime_mut().drain_cross_tab_events()
    }
}
