//! Multi-tab [`Page`] construction and cross-tab event pumping helpers.
//!
//! Kept in a dedicated submodule so `page.rs` never grows (net Δ ≤ 0).

use std::time::Duration;

use crate::event_loop::BrowserEventLoop;
use crate::js_runtime::BrowserJsRuntime;
use crate::js_runtime::runtime::BrowserRuntimeOptions;
use crate::net::HttpClient;
use crate::page::{Page, is_secure_url};
use crate::page_persistence::{NavInitConfig, StorageAreas};
use crate::page_spa::{DEFAULT_SPA_WAIT_BUDGET, SpaWaitOptions};
use crate::profile_store::PersistedState;
use crate::script_runner;
use crate::stealth::StealthProfile;
use crate::stylesheet_collector;
use crate::tab_context::TabContextBinding;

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

impl Page {
    /// Navigate using an isolated [`HttpClient`] bound to a shared multi-tab
    /// [`TabContextBinding`].
    ///
    /// Live `localStorage` and `IndexedDB` are served directly from
    /// `binding.context` (never overwritten with a stale `PersistedState`
    /// snapshot), while `sessionStorage` remains strictly per-tab.
    pub async fn navigate_with_tab_context(
        url: &str,
        profile: StealthProfile,
        client: HttpClient,
        binding: TabContextBinding,
        max_iterations: u8,
        nav_budget: Option<Duration>,
        wait_opts: Option<&SpaWaitOptions>,
    ) -> Result<Self, deno_core::error::AnyError> {
        let started_at = std::time::Instant::now();
        binding.context.update_tab_location(&binding.tab_id, url);

        let mut page = Box::pin(Self::navigate_with_client_internal(
            url,
            profile,
            client,
            None,
            max_iterations,
            NavInitConfig::humanized().with_tab_binding(binding.clone()),
            Self::default_solvers(),
            nav_budget,
        ))
        .await?;

        // Sync final URL (post-redirect) into TabInbox and drain any cross-tab
        // events queued while this tab was loading.
        binding
            .context
            .update_tab_location(&binding.tab_id, page.url());
        page.drain_cross_tab_events();

        if let Some(opts) = wait_opts.filter(|o| !o.is_empty()) {
            let wait_budget = match nav_budget {
                Some(total) => {
                    let rem = total.saturating_sub(started_at.elapsed());
                    if opts.has_explicit_predicate() {
                        rem
                    } else {
                        rem.saturating_sub(Duration::from_millis(150))
                    }
                }
                None => DEFAULT_SPA_WAIT_BUDGET,
            };
            Box::pin(page.wait_for_spa(opts, wait_budget)).await?;
            page.drain_cross_tab_events();
        }

        Ok(page)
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
        binding.context.update_tab_location(&binding.tab_id, url);

        let dom = crate::html_parser::parse_html(html);
        let scripts = script_runner::find_scripts(&dom);
        let stylesheet_entries = stylesheet_collector::find_stylesheets(&dom);
        let stylesheets = stylesheet_collector::resolve_inline_only(&stylesheet_entries);

        let effective_client = match client {
            Some(c) => c,
            None => {
                let p = profile
                    .clone()
                    .unwrap_or_else(crate::stealth::presets::chrome_160_ru);
                HttpClient::new(&p).map_err(|e| deno_core::error::AnyError::msg(e.to_string()))?
            }
        };

        let runtime = BrowserJsRuntime::with_options(
            dom,
            BrowserRuntimeOptions {
                base_url: url::Url::parse(url).ok(),
                stealth_profile: profile,
                stylesheets,
                http_client: Some(effective_client.clone()),
                is_secure_context: is_secure_url(url),
                tab_binding: Some(binding.clone()),
                ..Default::default()
            },
        );
        let mut event_loop = BrowserEventLoop::new(runtime);

        let url_js = url.replace('\\', "\\\\").replace('\'', "\\'");
        event_loop
            .execute_script(&format!("location.href = '{}';", url_js))
            .ok();
        event_loop.reset_nav_pending();
        crate::js_runtime::module_loader::set_document_url(url);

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

        event_loop
            .execute_script(
                "globalThis._chromia.__documentReadyState = 'interactive'; \
                 document.dispatchEvent(new Event('DOMContentLoaded', {bubbles: true})); \
                 window.dispatchEvent(new Event('load')); \
                 globalThis._chromia.__documentReadyState = 'complete';",
            )
            .ok();

        // Drain any cross-tab events buffered before this tab finished setup,
        // then run microtasks/timers until idle.
        event_loop.runtime_mut().drain_cross_tab_events();
        let _ = event_loop.run_until_idle(Duration::from_secs(8)).await;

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
