//! Extracted navigation & page-build helpers keeping legacy `page.rs` compact
//! (net Δ `<= 0`) while supporting clean phase telemetry in `perf_profile`,
//! non-blocking inter-script microtask draining, and parallel resource-hint
//! preconnect / modulepreload / preload prefetching.

use crate::event_loop::BrowserEventLoop;
use crate::net::HttpClient;
use crate::net::policy::ResourceType;
use crate::page_persistence::NavBudget;
use crate::script_runner::ScriptInfo;
use crate::stealth::StealthProfile;
use crate::stylesheet_collector::{ResourceHints, StylesheetEntry};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::time::{Duration, Instant};

/// Upper bounds for speculative `<link>` hint work launched alongside
/// `build_subresource_fetch` (strictly capped so large pages never fan out
/// unbounded connections or bandwidth).
const MAX_PRECONNECTS: usize = 4;
const MAX_MODULEPRELOADS: usize = 16;
const MAX_PRELOAD_SCRIPTS: usize = 12;
const MAX_PRELOAD_STYLES: usize = 8;

/// Treat the document as an anti-bot challenge: the navigation waits for its
/// long timers, and the pointer moves now and then.
pub(crate) fn enter_challenge_mode(event_loop: &mut BrowserEventLoop) {
    let runtime = event_loop.runtime_mut();
    runtime.set_keep_long_timers_refed(true);
    runtime.with_scope(crate::stealth::humanize::start_soon_for_challenge);
}

/// Log known anti-bot vendor response markers for post-run observability.
pub(crate) fn log_challenge_response_markers(resp: &crate::net::Response) {
    let h = &resp.headers;
    for (hdr, tag) in [
        ("x-amzn-waf-action", "[challenge-detect] aws-waf"),
        ("cf-mitigated", "[challenge-detect] managed-mitigated"),
        ("x-iinfo", "[challenge-detect] edge-vendor-a"),
        ("x-perimeterx-id", "[challenge-detect] behavior-vendor"),
        ("x-sucuri-id", "[challenge-detect] edge-vendor-b"),
        ("x-akamai-transformed", "[challenge-detect] sensor-edge"),
        ("x-armor-shield-zone", "[challenge-detect] edge-vendor-c"),
    ] {
        if let Some(v) = h.get(hdr) {
            tracing::debug!(value = %v, url = %resp.url, "{tag}");
        }
    }
    if h.contains_key("x-datadome") {
        tracing::debug!(url = %resp.url, "[challenge-detect] interstitial-vendor");
    }
    if h.contains_key("x-wbaas-token") {
        tracing::debug!(url = %resp.url, "[challenge-detect] token-vendor");
    }
    if let Some(v) = h.get("cf-ray")
        && matches!(resp.status, 403 | 429 | 498 | 503)
    {
        tracing::debug!(cf_ray = %v, status = resp.status, url = %resp.url, "[challenge-detect] managed");
    }
    if h.get("x-cdn")
        .is_some_and(|v| v.to_ascii_lowercase().contains("imperva"))
    {
        tracing::debug!(url = %resp.url, "[challenge-detect] edge-vendor-a-cdn");
    }
    if h.keys()
        .any(|k| k.to_ascii_lowercase().starts_with("x-kpsdk"))
    {
        tracing::debug!(url = %resp.url, "[challenge-detect] script-vendor (x-kpsdk-*)");
    }
    if h.get("server")
        .is_some_and(|v| v.to_ascii_lowercase().contains("cloudflare"))
        && !h.contains_key("cf-mitigated")
        && !h.contains_key("cf-ray")
    {
        tracing::debug!(url = %resp.url, "[challenge-detect] managed-edge");
    }
    if h.get("via")
        .is_some_and(|v| v.to_ascii_lowercase().contains("varnish"))
    {
        tracing::debug!(url = %resp.url, "[challenge-detect] cdn-edge (via: varnish)");
    }
}

fn origin_key(url_str: &str) -> Option<(String, u16)> {
    let parsed = url::Url::parse(url_str).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let port = parsed.port_or_known_default()?;
    Some((host, port))
}

fn build_script_prefetch_headers(
    profile: &StealthProfile,
    doc_url: &str,
    cors_mode: bool,
) -> Vec<(String, String)> {
    let mut hdrs = crate::net::headers::nav_headers_for_url(profile, doc_url, false);
    hdrs.push(("referer".to_string(), doc_url.to_string()));
    hdrs.push(("accept".to_string(), "*/*".to_string()));
    hdrs.push(("sec-fetch-dest".to_string(), "script".to_string()));
    hdrs.push((
        "sec-fetch-mode".to_string(),
        if cors_mode { "cors" } else { "no-cors" }.to_string(),
    ));
    hdrs
}

/// Spawn non-blocking background prefetches for parser-discovered `<link>`
/// resource hints (`modulepreload`, `preload` for `script`/`style`, and
/// `preconnect`) so they overlap with `build_subresource_fetch`, V8 isolate
/// boot, and inline script execution without ever delaying critical CSS/JS if
/// a hint target is slow or unreachable.
///
/// Strictly enforces CSP (`script-src-elem` / `style-src-elem`), deduplicates
/// against already-scheduled stylesheet/script fetches, respects explicit
/// navigation budgets, and never increments `active_fetch_count` (so unused
/// speculative hints never stall `wait_for_network_idle_ms`).
pub(crate) fn spawn_resource_hint_prefetches(
    client: &HttpClient,
    profile: &StealthProfile,
    doc_url: &str,
    hints: &ResourceHints,
    stylesheets: &[StylesheetEntry],
    scripts: &[ScriptInfo],
    explicit_budget: Option<&NavBudget>,
    already_dispatched: Option<&HashSet<String>>,
) {
    if hints.is_empty() || explicit_budget.is_some_and(|b| b.is_exhausted()) {
        return;
    }

    let mut active_urls: HashSet<String> = already_dispatched.cloned().unwrap_or_default();
    let mut active_origins: HashSet<(String, u16)> = HashSet::new();
    if let Some(doc_origin) = origin_key(doc_url) {
        active_origins.insert(doc_origin);
    }
    for u in &active_urls {
        if let Some(orig) = origin_key(u) {
            active_origins.insert(orig);
        }
    }

    for entry in stylesheets {
        if let StylesheetEntry::External(href) = entry
            && let Some(full) = crate::script_runner::resolve_http_url(doc_url, href)
        {
            if let Some(orig) = origin_key(&full) {
                active_origins.insert(orig);
            }
            active_urls.insert(full);
        }
    }
    for script in scripts {
        if script.is_nomodule {
            continue;
        }
        if let Some(src) = script.src.as_deref()
            && !crate::script_runner::is_data_uri(src)
            && let Some(full) = crate::script_runner::resolve_http_url(doc_url, src)
        {
            if let Some(orig) = origin_key(&full) {
                active_origins.insert(orig);
            }
            active_urls.insert(full);
        }
    }

    let fetch_cap =
        crate::page_persistence::clamp_optional_budget(explicit_budget, Duration::from_secs(5));
    let preconnect_cap =
        crate::page_persistence::clamp_optional_budget(explicit_budget, Duration::from_secs(3));
    if fetch_cap.is_zero() {
        return;
    }

    // 1. `<link rel="modulepreload">` -> coalesced ES module prefetch cache
    //    (also warms H2 connection + `SubresourceCache`).
    let mut mod_count = 0usize;
    for (href, nonce) in &hints.modulepreloads {
        if mod_count >= MAX_MODULEPRELOADS {
            break;
        }
        let Some(full_url) = crate::script_runner::resolve_http_url(doc_url, href) else {
            continue;
        };
        if !active_urls.insert(full_url.clone()) {
            continue;
        }
        if let Ok(parsed) = url::Url::parse(&full_url)
            && crate::js_runtime::extensions::fetch_ext::check_csp(
                crate::net::csp::Directive::ScriptSrcElem,
                &parsed,
                nonce.as_deref(),
                true,
            )
            .is_err()
        {
            continue;
        }
        let Some(guard) =
            crate::js_runtime::module_loader::prefetch::reserve_pending(client, &full_url)
        else {
            continue;
        };
        if let Some(orig) = origin_key(&full_url) {
            active_origins.insert(orig);
        }
        mod_count += 1;
        let client_c = client.clone();
        let hdrs = build_script_prefetch_headers(profile, doc_url, true);
        tokio::spawn(async move {
            let res = tokio::time::timeout(
                fetch_cap,
                client_c.get_follow_with_headers(&full_url, &hdrs, 5),
            )
            .await;
            if let Ok(Ok(resp)) = res
                && resp.ok()
            {
                let text = resp.text();
                let trimmed = text.trim_start();
                if !trimmed.is_empty()
                    && !trimmed.starts_with("<!")
                    && !trimmed.starts_with("<html")
                {
                    guard.finish_ready(text);
                }
            }
        });
    }

    // 2. `<link rel="preload" as="script">` -> warm H2 + `SubresourceCache` +
    //    ES module prefetch cache (when not already fetched as a parser script).
    let mut script_count = 0usize;
    for (href, nonce) in &hints.script_preloads {
        if script_count >= MAX_PRELOAD_SCRIPTS {
            break;
        }
        let Some(full_url) = crate::script_runner::resolve_http_url(doc_url, href) else {
            continue;
        };
        if !active_urls.insert(full_url.clone()) {
            continue;
        }
        if let Ok(parsed) = url::Url::parse(&full_url)
            && crate::js_runtime::extensions::fetch_ext::check_csp(
                crate::net::csp::Directive::ScriptSrcElem,
                &parsed,
                nonce.as_deref(),
                true,
            )
            .is_err()
        {
            continue;
        }
        if let Some(orig) = origin_key(&full_url) {
            active_origins.insert(orig);
        }
        script_count += 1;
        let guard = crate::js_runtime::module_loader::prefetch::reserve_pending(client, &full_url);
        let client_c = client.clone();
        let hdrs = build_script_prefetch_headers(profile, doc_url, false);
        tokio::spawn(async move {
            let res = tokio::time::timeout(
                fetch_cap,
                client_c.get_follow_with_headers(&full_url, &hdrs, 5),
            )
            .await;
            if let Ok(Ok(resp)) = res
                && resp.ok()
                && let Some(g) = guard
            {
                let text = resp.text();
                let trimmed = text.trim_start();
                if !trimmed.is_empty()
                    && !trimmed.starts_with("<!")
                    && !trimmed.starts_with("<html")
                {
                    g.finish_ready(text);
                }
            }
        });
    }

    // 3. `<link rel="preload" as="style">` -> warm H2 + `SubresourceCache`
    //    under `ResourceType::Stylesheet`.
    let mut style_count = 0usize;
    for (href, nonce) in &hints.style_preloads {
        if style_count >= MAX_PRELOAD_STYLES {
            break;
        }
        let Some(full_url) = crate::script_runner::resolve_http_url(doc_url, href) else {
            continue;
        };
        if !active_urls.insert(full_url.clone()) {
            continue;
        }
        if let Ok(parsed) = url::Url::parse(&full_url)
            && crate::js_runtime::extensions::fetch_ext::check_csp(
                crate::net::csp::Directive::StyleSrcElem,
                &parsed,
                nonce.as_deref(),
                true,
            )
            .is_err()
        {
            continue;
        }
        if let Some(orig) = origin_key(&full_url) {
            active_origins.insert(orig);
        }
        style_count += 1;
        let client_c = client.clone();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(
                fetch_cap,
                client_c.get_as(&full_url, ResourceType::Stylesheet),
            )
            .await;
        });
    }

    // 4. `<link rel="preconnect">` -> warm TLS+H2 pool for distinct HTTPS
    //    origins not already covered by an active fetch (single-flight pooled).
    if !preconnect_cap.is_zero() {
        let mut pc_count = 0usize;
        for href in &hints.preconnects {
            if pc_count >= MAX_PRECONNECTS {
                break;
            }
            let Some(full_url) = crate::script_runner::resolve_http_url(doc_url, href) else {
                continue;
            };
            let Ok(parsed) = url::Url::parse(&full_url) else {
                continue;
            };
            if parsed.scheme() != "https" {
                continue;
            }
            let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
                continue;
            };
            let port = parsed.port_or_known_default().unwrap_or(443);
            if !active_origins.insert((host.clone(), port)) {
                continue;
            }
            pc_count += 1;
            let client_c = client.clone();
            tokio::spawn(async move {
                let _ =
                    tokio::time::timeout(preconnect_cap, client_c.preconnect(&host, port)).await;
            });
        }
    }
}

/// Seed already-fetched external `<script type="module" src="...">` payloads
/// into the per-client ES module prefetch cache so cross-module re-imports of
/// those URLs hit memory in `0 ms`.
pub(crate) fn seed_prefetched_module_scripts(
    client: &HttpClient,
    doc_url: &str,
    scripts: &[ScriptInfo],
    prefetched: &HashMap<usize, String>,
) {
    for (i, script) in scripts.iter().enumerate() {
        if !script.is_module || script.is_nomodule {
            continue;
        }
        let Some(src) = script.src.as_deref() else {
            continue;
        };
        if crate::script_runner::is_data_uri(src) {
            continue;
        }
        let Some(code) = prefetched.get(&i) else {
            continue;
        };
        if let Some(full_url) = crate::script_runner::resolve_http_url(doc_url, src) {
            crate::js_runtime::module_loader::prefetch::seed_ready(client, &full_url, code.clone());
        }
    }
}

/// Install navigation CSP from response headers plus `<meta>` CSP tags inside
/// an already-parsed `Dom` (eliminating duplicate full HTML parsing between
/// CSP extraction and page build). Returns the number of installed policies.
pub(crate) fn install_navigation_csp(
    dom: &crate::dom::Dom,
    resp_url: &str,
    csp_headers: &[String],
    csp_headers_ro: &[String],
    enforce_csp: bool,
    relax_csp: bool,
    debug_nav: bool,
) -> usize {
    let header_refs: Vec<&str> = csp_headers.iter().map(String::as_str).collect();
    let report_refs: Vec<&str> = csp_headers_ro.iter().map(String::as_str).collect();
    let policy_set =
        crate::csp_collector::collect_csp_with_report_only(&header_refs, &report_refs, dom);
    let env_bypass = std::env::var("CHROMIA_CSP_BYPASS").is_ok();
    let enforce = enforce_csp && !env_bypass && !relax_csp;
    if relax_csp && debug_nav {
        tracing::debug!("[solver] origin CSP not enforced for this challenge document");
    }
    let count = policy_set.policies.len();
    if let Ok(origin) = url::Url::parse(resp_url) {
        if !policy_set.is_empty() {
            if debug_nav {
                tracing::debug!(
                    total = count,
                    headers = csp_headers.len(),
                    meta = count.saturating_sub(csp_headers.len()),
                    enforce,
                    "[csp] installed navigation policies"
                );
            }
            crate::js_runtime::extensions::fetch_ext::set_csp_policy(
                std::sync::Arc::new(policy_set),
                origin,
                enforce,
            );
        } else {
            crate::js_runtime::extensions::fetch_ext::clear_csp_policy();
        }
    } else {
        crate::js_runtime::extensions::fetch_ext::clear_csp_policy();
    }
    count
}

/// Fetch external stylesheets and classic/module scripts for initial page build,
/// coalescing any in-flight handles already dispatched by
/// [`crate::net::streaming_html::LiveHtmlPreloader`] during `initial_html_fetch`
/// so each subresource hits the wire at most once.
#[allow(
    clippy::too_many_arguments,
    reason = "cohesive subresource fetch helper extracted from legacy page.rs"
)]
pub(crate) async fn fetch_build_subresources(
    url: &str,
    profile: &StealthProfile,
    client: &HttpClient,
    stylesheet_entries: &[StylesheetEntry],
    scripts: &[ScriptInfo],
    resource_hints: &ResourceHints,
    explicit_budget: Option<&NavBudget>,
    mut streaming_preloads: Option<crate::net::streaming_html::LiveHtmlPreloader>,
) -> Result<
    (
        Vec<String>,
        HashMap<usize, String>,
        Vec<crate::net::TimingStats>,
    ),
    deno_core::error::AnyError,
> {
    let mut stylesheet_nonces = resource_hints.stylesheet_nonces.iter();
    let mut inline_css = Vec::new();
    let css_futures: Vec<_> = stylesheet_entries
        .iter()
        .filter_map(|entry| match entry {
            StylesheetEntry::Inline(css) => {
                inline_css.push(css.clone());
                None
            }
            StylesheetEntry::External(href) => {
                let nonce = stylesheet_nonces.next().and_then(Option::as_deref);
                let full_url = crate::script_runner::resolve_http_url(url, href)?;
                let preloaded = streaming_preloads
                    .as_mut()
                    .and_then(|p| p.take_stylesheet(&full_url));
                if preloaded.is_none()
                    && !crate::net::streaming_html::csp_allows_subresource(
                        crate::net::csp::Directive::StyleSrcElem,
                        &full_url,
                        nonce,
                    )
                {
                    return None;
                }
                let client = client.clone();
                Some(async move {
                    if let Some(handle) = preloaded {
                        return handle.await.ok().flatten();
                    }
                    match client.get_as(&full_url, ResourceType::Stylesheet).await {
                        Ok(resp) if resp.ok() => {
                            let text = resp.text();
                            (!text.trim_start().starts_with("<!")).then_some((text, resp.timings))
                        }
                        _ => {
                            tracing::warn!(url = %full_url, "Failed to fetch stylesheet");
                            None
                        }
                    }
                })
            }
        })
        .collect();

    let mut prefetched = HashMap::new();
    let script_futures: Vec<_> = scripts
        .iter()
        .enumerate()
        .filter_map(|(i, script)| {
            if script.is_nomodule {
                return None;
            }
            let src = script.src.as_ref()?;
            if crate::script_runner::handle_data_script_prefetch(
                i,
                src,
                script.nonce.as_deref(),
                &mut prefetched,
                true,
            ) {
                return None;
            }
            let full_url = crate::script_runner::resolve_http_url(url, src)?;
            if !crate::net::streaming_html::csp_allows_subresource(
                crate::net::csp::Directive::ScriptSrcElem,
                &full_url,
                script.nonce.as_deref(),
            ) {
                return None;
            }
            let preloaded = streaming_preloads
                .as_mut()
                .and_then(|p| p.take_script(&full_url));
            let (client, profile, doc_url) = (client.clone(), profile.clone(), url.to_string());
            Some(async move {
                if let Some(handle) = preloaded {
                    return handle.await.ok().flatten().map(|(t, tm)| (i, t, tm));
                }
                let mut hdrs = crate::net::headers::nav_headers_for_url(&profile, &doc_url, false);
                hdrs.extend([
                    ("referer".to_string(), doc_url),
                    ("accept".to_string(), "*/*".to_string()),
                    ("sec-fetch-dest".to_string(), "script".to_string()),
                    ("sec-fetch-mode".to_string(), "no-cors".to_string()),
                    ("sec-fetch-site".to_string(), "cross-site".to_string()),
                ]);
                match client.get_follow_with_headers(&full_url, &hdrs, 5).await {
                    Ok(resp) if resp.ok() => {
                        let text = resp.text();
                        let t = text.trim_start();
                        (!t.starts_with("<!") && !t.starts_with("<html")).then_some((
                            i,
                            text,
                            resp.timings,
                        ))
                    }
                    _ => None,
                }
            })
        })
        .collect();

    if let Some(p) = streaming_preloads.as_mut() {
        p.disarm_drop_abort();
    }
    let already = streaming_preloads
        .as_ref()
        .map(crate::net::streaming_html::LiveHtmlPreloader::dispatched_urls);
    spawn_resource_hint_prefetches(
        client,
        profile,
        url,
        resource_hints,
        stylesheet_entries,
        scripts,
        explicit_budget,
        already,
    );

    let mut _p_subres = crate::perf_profile::PhaseGuard::start("build_subresource_fetch");
    let (fetched_css_results, fetched_scripts_results) =
        Box::pin(crate::page_persistence::join_subresources_with_budget(
            explicit_budget,
            css_futures,
            script_futures,
        ))
        .await?;
    _p_subres.set_detail_with(|| {
        format_subresource_profile_detail(&fetched_css_results, &fetched_scripts_results)
    });
    drop(_p_subres);

    let (mut all_timings, mut stylesheets) = (Vec::new(), inline_css);
    for (css, timings) in fetched_css_results.into_iter().flatten() {
        stylesheets.push(css);
        all_timings.push(timings);
    }
    for (i, text, timings) in fetched_scripts_results.into_iter().flatten() {
        prefetched.insert(i, text);
        all_timings.push(timings);
    }
    seed_prefetched_module_scripts(client, url, scripts, &prefetched);
    Ok((stylesheets, prefetched, all_timings))
}

/// Format subresource fetch telemetry summary for `CHROMIA_PROFILE`.
pub(crate) fn format_subresource_profile_detail(
    fetched_css: &[Option<(String, crate::net::TimingStats)>],
    fetched_scripts: &[Option<(usize, String, crate::net::TimingStats)>],
) -> String {
    let css_n = fetched_css.iter().flatten().count();
    let css_b: usize = fetched_css.iter().flatten().map(|(c, _)| c.len()).sum();
    let js_n = fetched_scripts.iter().flatten().count();
    let js_b: usize = fetched_scripts
        .iter()
        .flatten()
        .map(|(_, t, _)| t.len())
        .sum();
    format!(
        "css={css_n} ({}KB) js={js_n} ({}KB)",
        css_b / 1024,
        js_b / 1024
    )
}

/// Flush V8 microtasks, cross-tab events, and already-ready synchronous ops
/// between sequential parser `<script>` tags WITHOUT sleeping on in-flight
/// async network fetches or future timers (per HTML5 §8.1.5 microtask
/// checkpoint semantics).
async fn drain_ready_between_scripts(
    event_loop: &mut BrowserEventLoop,
) -> Result<(), deno_core::error::AnyError> {
    if event_loop.runtime_mut().has_pending_cross_tab_events() {
        event_loop.runtime_mut().drain_cross_tab_events();
    }
    for round in 0..2 {
        let poll_res = {
            let fut = event_loop.runtime_mut().run_event_loop();
            tokio::pin!(fut);
            std::future::poll_fn(|cx| match fut.as_mut().poll(cx) {
                std::task::Poll::Ready(res) => std::task::Poll::Ready(Some(res)),
                std::task::Poll::Pending => std::task::Poll::Ready(None),
            })
            .await
        };
        match poll_res {
            Some(Ok(())) => return Ok(()),
            Some(Err(e)) => return Err(e),
            None => {
                if round == 0 {
                    tokio::task::yield_now().await;
                }
            }
        }
    }
    Ok(())
}

/// Execute parser-collected `<script>` elements in document order using
/// pre-fetched external payloads, interleaving zero-sleep microtask checkpoints
/// and recording phase telemetry when `CHROMIA_PROFILE` is enabled.
pub(crate) async fn execute_build_scripts(
    event_loop: &mut BrowserEventLoop,
    url: &str,
    scripts: &[ScriptInfo],
    prefetched: &HashMap<usize, String>,
    explicit_budget: Option<&NavBudget>,
) {
    let mut _p_scripts = crate::perf_profile::PhaseGuard::start("build_scripts_loop");
    let mut prof_exec_us = 0u64;
    let mut prof_interleave_us = 0u64;
    let mut prof_ran = 0usize;
    let mut prof_nomodule = 0usize;
    let mut prof_missing = 0usize;
    let mut prof_modules = 0usize;

    for (i, script) in scripts.iter().enumerate() {
        if explicit_budget.is_some_and(|b| b.is_exhausted()) {
            break;
        }
        if script.is_nomodule {
            prof_nomodule += 1;
            continue;
        }
        let code = if script.src.is_some() {
            match prefetched.get(&i) {
                Some(code) => code.clone(),
                None => {
                    prof_missing += 1;
                    tracing::warn!(
                        script_index = i,
                        "Script not prefetched (fetch failed), skipping"
                    );
                    continue;
                }
            }
        } else {
            script.code.clone()
        };

        if code.trim().is_empty() {
            continue;
        }

        let name = script.src.as_deref().unwrap_or(url);
        let sc_prof = crate::perf_profile::ops_enabled();
        let sc_t0 = sc_prof.then(Instant::now);
        let sc_tc0 = if sc_prof {
            crate::perf_profile::thread_cpu_us()
        } else {
            0
        };
        let code_bytes = code.len();

        if script.is_module {
            prof_modules += 1;
            let module_timeout = crate::page_persistence::clamp_optional_budget(
                explicit_budget,
                Duration::from_secs(10),
            );
            crate::page_spa::eval_module_script(
                event_loop,
                url,
                script,
                i,
                code,
                module_timeout,
                "build",
            )
            .await;
        } else {
            crate::page_spa::set_current_script(event_loop, Some(script.node_id));
            if let Err(e) = event_loop.execute_script_with_name(&code, name) {
                tracing::warn!(script = %name, error = %e, "Script execution error");
                #[cfg(feature = "debug")]
                crate::page_diagnostics::record_script_error(event_loop, name, &e);
            }
            crate::page_spa::set_current_script(event_loop, None);
        }

        if let Some(t0) = sc_t0 {
            let w_us = t0.elapsed().as_micros() as u64;
            let c_us = crate::perf_profile::thread_cpu_us().saturating_sub(sc_tc0);
            prof_exec_us += w_us;
            prof_ran += 1;
            let label = script.src.as_deref().unwrap_or("<inline>");
            crate::perf_profile::record_init_script(label, code_bytes, w_us, c_us);
        }

        // Flush console logs for this script.
        {
            let logs = {
                let runtime = event_loop.runtime_mut().inner();
                let state = runtime.op_state();
                let mut state = state.borrow_mut();
                let dom_state = state.borrow_mut::<crate::js_runtime::state::DomState>();
                dom_state.take_console_output()
            };
            for log in logs {
                let prefix = match log.level {
                    crate::js_runtime::state::ConsoleLevel::Log => "[JS LOG]",
                    crate::js_runtime::state::ConsoleLevel::Warn => "[JS WARN]",
                    crate::js_runtime::state::ConsoleLevel::Error => "[JS ERROR]",
                    _ => "[JS INFO]",
                };
                tracing::debug!(
                    level = prefix,
                    message = %log.args.join(" "),
                    "JS console output"
                );
            }
        }

        let id_t0 = sc_prof.then(Instant::now);
        if let Err(e) = drain_ready_between_scripts(event_loop).await {
            #[cfg(feature = "debug")]
            crate::page_diagnostics::record_script_error(event_loop, name, &e);
            #[cfg(not(feature = "debug"))]
            let _ = e;
        }
        if let Some(t0) = id_t0 {
            prof_interleave_us += t0.elapsed().as_micros() as u64;
        }
    }

    _p_scripts.set_detail_with(|| {
        format!(
            "ran={prof_ran} mod={prof_modules} nomod={prof_nomodule} miss={prof_missing} exec={:.1}ms drain={:.1}ms",
            prof_exec_us as f64 / 1000.0,
            prof_interleave_us as f64 / 1000.0
        )
    });
}
