//! Navigation and HTML page builders for `tab_worker_cdp.rs`, keeping every
//! module in `crates/chromia/src/host/manager/` strictly under 800 lines.

use std::time::{Duration, Instant};

use crate::event_loop::BrowserEventLoop;
use crate::js_runtime::BrowserJsRuntime;
use crate::js_runtime::runtime::BrowserRuntimeOptions;
use crate::net::HttpClient;
use crate::page::{Page, is_secure_url};
use crate::page_persistence::{BeforeCommitHook, NavInitConfig};
use crate::page_spa::SpaWaitOptions;
use crate::profile_store::PersistedState;
use crate::script_runner;
use crate::stealth::StealthProfile;
use crate::stylesheet_collector;
use crate::tab_context::{NavigateTabOutcome, TabContextBinding};

/// Bundled parameters for [`navigate_with_init_scripts`].
pub(super) struct CdpNavArgs {
    pub(super) url: String,
    pub(super) profile: StealthProfile,
    pub(super) client: HttpClient,
    pub(super) binding: TabContextBinding,
    pub(super) max_iter: u8,
    pub(super) timeout: Option<Duration>,
    pub(super) wait: Option<SpaWaitOptions>,
    pub(super) before_commit: BeforeCommitHook,
    pub(super) init_scripts: Vec<String>,
}

/// Navigate a tab page with optional main-world `init_scripts` running BEFORE
/// HTML `<script>` tags execute.
pub(super) async fn navigate_with_init_scripts(
    args: CdpNavArgs,
) -> Result<NavigateTabOutcome, String> {
    let CdpNavArgs {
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
    if init_scripts.is_empty() {
        return Page::navigate_with_tab_context_with_options(
            &url,
            profile,
            client,
            binding,
            crate::tab_context::TabNavOptions {
                max_iterations: max_iter,
                nav_budget: timeout,
                wait_opts: wait.as_ref(),
                before_commit: Some(before_commit),
            },
        )
        .await
        .map_err(|e| e.to_string());
    }
    let started_at = Instant::now();
    let mut init_cfg = NavInitConfig::humanized()
        .with_tab_binding(binding.clone())
        .with_before_commit(before_commit)
        .with_spa_wait(wait.as_ref().is_some_and(|o| !o.is_empty()));
    init_cfg.init_scripts = init_scripts;

    let eff_client = {
        let c = client.with_tab_id(binding.tab_id.clone());
        if c.download_interceptor().is_some() {
            c
        } else {
            c.with_download_interceptor(std::sync::Arc::clone(
                binding.context.download_interceptor(),
            ))
        }
    };

    let mut outcome = Box::pin(Page::navigate_with_client_internal(
        &url,
        profile,
        eff_client,
        None,
        max_iter,
        init_cfg,
        Page::default_solvers(),
        timeout,
    ))
    .await
    .map_err(|e| e.to_string())?;

    binding
        .context
        .update_tab_location(&binding.tab_id, outcome.page.url());
    outcome.page.drain_cross_tab_events();

    if outcome.wait_error.is_none()
        && let Some(ref opts) = wait.filter(|o| !o.is_empty())
    {
        let wait_budget = crate::page_spa::compute_spa_wait_budget(timeout, started_at.elapsed());
        outcome.wait_error = Box::pin(outcome.page.wait_for_spa(opts, wait_budget))
            .await
            .err();
        outcome.page.drain_cross_tab_events();
    }

    Ok(outcome)
}

/// Build a fresh [`Page`] directly from HTML for `Page.setDocumentContent` or
/// lazy `about:blank` bootstrap, running main-world `init_scripts` BEFORE
/// inline `<script>` tags execute.
pub(super) async fn build_html_page(
    html: &str,
    url: &str,
    profile: StealthProfile,
    client: HttpClient,
    binding: TabContextBinding,
    init_scripts: Vec<String>,
) -> Result<Page, String> {
    binding.context.update_tab_location(&binding.tab_id, url);

    let dom = crate::html_parser::parse_html(html);
    let scripts = script_runner::find_scripts(&dom);
    let sheet_entries = stylesheet_collector::find_stylesheets(&dom);
    let stylesheets = stylesheet_collector::resolve_inline_only(&sheet_entries);

    let eff_client = {
        let c = client.with_tab_id(binding.tab_id.clone());
        if c.download_interceptor().is_some() {
            c
        } else {
            c.with_download_interceptor(std::sync::Arc::clone(
                binding.context.download_interceptor(),
            ))
        }
    };

    let runtime = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            base_url: url::Url::parse(url).ok(),
            stealth_profile: Some(profile),
            stylesheets,
            init_scripts,
            http_client: Some(eff_client.clone()),
            is_secure_context: is_secure_url(url),
            tab_binding: Some(binding.clone()),
            ..Default::default()
        },
    );
    let mut event_loop = BrowserEventLoop::new(runtime);

    let url_json = serde_json::to_string(url)
        .unwrap_or_else(|_| "\"about:blank\"".to_string())
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    let _ = event_loop.execute_script(&format!("location.href = {url_json};"));
    event_loop.reset_nav_pending();
    crate::js_runtime::module_loader::set_document_url(url);

    for (i, script) in scripts.iter().enumerate() {
        if script.is_nomodule {
            continue;
        }
        if let Some(src) = &script.src {
            if let Some(code) =
                script_runner::load_script_src_for_html(url, script, src, &eff_client).await
            {
                if script.is_module {
                    crate::page_spa::eval_module_script(
                        &mut event_loop,
                        url,
                        script,
                        i,
                        code,
                        Duration::from_secs(10),
                        "cdp_set_content",
                    )
                    .await;
                } else {
                    crate::page_spa::set_current_script(&mut event_loop, Some(script.node_id));
                    let _ = event_loop.execute_script(&code);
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
                    "cdp_set_content",
                )
                .await;
            } else {
                crate::page_spa::set_current_script(&mut event_loop, Some(script.node_id));
                let _ = event_loop.execute_script(&script.code);
                crate::page_spa::set_current_script(&mut event_loop, None);
            }
        }
    }

    event_loop.runtime_mut().fire_document_lifecycle_events();
    event_loop.runtime_mut().drain_cross_tab_events();
    let _ = event_loop.run_until_idle(Duration::from_secs(5)).await;

    Ok(Page {
        children: Vec::new(),
        event_loop,
        url: url.to_string(),
        solvers: std::sync::Arc::from([]),
        persisted_origins: PersistedState::default(),
    })
}
