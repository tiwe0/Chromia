//! Coalescing per-navigation live HTML `<head>` preloader.
//!
//! Wraps Wave 1's [`HtmlPreloadScanner`] with `<head>`-complete CSP gating and
//! retains spawned stylesheet/script [`JoinHandle`]s so
//! `page_build_helpers::fetch_build_subresources` awaits them with exact 1 wire hit.

use super::HtmlChunkSink;
use crate::net::policy::ResourceType;
use crate::net::{HttpClient, TimingStats, headers};
use crate::stealth::StealthProfile;
use crate::stylesheet_collector::html_preload_scanner::{HtmlPreloadScanner, ScannedResourceKind};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;
use tokio::task::JoinHandle;
use url::Url;

/// Caps per resource class: `[preconnect, module, preload-script, preload-style, stylesheet, script]`.
const LIVE_PRELOAD_CAPS: [usize; 6] = [4, 16, 12, 8, 12, 12];

fn origin_key(url_str: &str) -> Option<(String, u16)> {
    let parsed = Url::parse(url_str).ok()?;
    Some((
        parsed.host_str()?.to_ascii_lowercase(),
        parsed.port_or_known_default()?,
    ))
}

/// Coalescing per-navigation live HTML preloader built on Wave 1's
/// [`HtmlPreloadScanner`].
pub(crate) struct LiveHtmlPreloader {
    scanner: HtmlPreloadScanner,
    client: HttpClient,
    profile: StealthProfile,
    doc_url: String,
    doc_origin: Option<Url>,
    csp_headers: Vec<String>,
    csp_headers_ro: Vec<String>,
    enforce_csp: bool,
    fetch_cap: Duration,
    preconnect_cap: Duration,
    dispatched_urls: HashSet<String>,
    dispatched_origins: HashSet<(String, u16)>,
    cached_policy: Option<crate::net::csp::PolicySet>,
    stylesheets: HashMap<String, JoinHandle<Option<(String, TimingStats)>>>,
    scripts: HashMap<String, JoinHandle<Option<(String, TimingStats)>>>,
    counts: [usize; 6],
    handed_off: bool,
}

impl Drop for LiveHtmlPreloader {
    fn drop(&mut self) {
        // Abort in-flight stylesheet/script/modulepreload tasks only when
        // dropped early (redirect, retry, timeout, or error) before handoff to
        // `fetch_build_subresources`. After handoff, any unconsumed
        // `<link rel="preload"|"modulepreload">` hints stay detached so they
        // finish warming `SubresourceCache` and `module_loader::prefetch`.
        if self.handed_off {
            return;
        }
        for (_, handle) in self.stylesheets.drain() {
            handle.abort();
        }
        for (_, handle) in self.scripts.drain() {
            handle.abort();
        }
    }
}

impl LiveHtmlPreloader {
    pub(crate) fn new(
        doc_url: &str,
        client: HttpClient,
        profile: StealthProfile,
        csp_headers: Vec<String>,
        csp_headers_ro: Vec<String>,
        enforce_csp: bool,
        fetch_cap: Duration,
    ) -> Self {
        let mut dispatched_origins = HashSet::new();
        if let Some(orig) = origin_key(doc_url) {
            dispatched_origins.insert(orig);
        }
        Self {
            scanner: HtmlPreloadScanner::new(doc_url),
            client,
            profile,
            doc_url: doc_url.to_string(),
            doc_origin: Url::parse(doc_url).ok(),
            csp_headers,
            csp_headers_ro,
            enforce_csp,
            fetch_cap,
            preconnect_cap: fetch_cap.min(Duration::from_secs(3)),
            dispatched_urls: HashSet::new(),
            dispatched_origins,
            cached_policy: None,
            stylesheets: HashMap::new(),
            scripts: HashMap::new(),
            counts: [0; 6],
            handed_off: false,
        }
    }

    pub(crate) fn disarm_drop_abort(&mut self) {
        self.handed_off = true;
    }

    pub(crate) fn take_stylesheet(
        &mut self,
        full_url: &str,
    ) -> Option<JoinHandle<Option<(String, TimingStats)>>> {
        self.stylesheets.remove(full_url)
    }

    pub(crate) fn take_script(
        &mut self,
        full_url: &str,
    ) -> Option<JoinHandle<Option<(String, TimingStats)>>> {
        self.scripts.remove(full_url)
    }

    pub(crate) fn dispatched_urls(&self) -> &HashSet<String> {
        &self.dispatched_urls
    }

    fn admit_url(
        &mut self,
        directive: crate::net::csp::Directive,
        full_url: &str,
        nonce: Option<&str>,
    ) -> bool {
        if self.enforce_csp
            && let Some(origin) = self.doc_origin.clone()
        {
            let Ok(parsed) = Url::parse(full_url) else {
                return false;
            };
            let policy = self.cached_policy.get_or_insert_with(|| {
                let enf: Vec<&str> = self.csp_headers.iter().map(String::as_str).collect();
                let ro: Vec<&str> = self.csp_headers_ro.iter().map(String::as_str).collect();
                crate::csp_collector::collect_csp_from_meta_strings(
                    &enf,
                    &ro,
                    self.scanner.meta_csp_policies(),
                )
            });
            let allowed = policy
                .allows(&crate::net::csp::CheckCtx {
                    directive,
                    url: &parsed,
                    page_origin: &origin,
                    nonce,
                    parser_inserted: true,
                })
                .allowed;
            if !allowed {
                return false;
            }
        }
        if !self.dispatched_urls.insert(full_url.to_string()) {
            return false;
        }
        if let Some(orig) = origin_key(full_url) {
            self.dispatched_origins.insert(orig);
        }
        true
    }

    fn spawn_script(
        &mut self,
        full_url: String,
        cors: bool,
        guard: Option<crate::js_runtime::module_loader::prefetch::PrefetchSlotGuard>,
        retain_handle: bool,
    ) {
        let client_c = self.client.clone();
        let mut hdrs = headers::nav_headers_for_url(&self.profile, &self.doc_url, false);
        hdrs.push(("referer".to_string(), self.doc_url.clone()));
        hdrs.push(("accept".to_string(), "*/*".to_string()));
        hdrs.push(("sec-fetch-dest".to_string(), "script".to_string()));
        hdrs.push((
            "sec-fetch-mode".to_string(),
            if cors { "cors" } else { "no-cors" }.to_string(),
        ));
        if !cors {
            hdrs.push(("sec-fetch-site".to_string(), "cross-site".to_string()));
        }
        let cap = self.fetch_cap;
        let url_key = full_url.clone();
        let handle = tokio::spawn(async move {
            let r =
                tokio::time::timeout(cap, client_c.get_follow_with_headers(&full_url, &hdrs, 5))
                    .await;
            if let Ok(Ok(resp)) = r
                && resp.ok()
            {
                let text = resp.text();
                let trimmed = text.trim_start();
                if !trimmed.is_empty()
                    && !trimmed.starts_with("<!")
                    && !trimmed.starts_with("<html")
                {
                    if let Some(g) = guard {
                        g.finish_ready(text.clone());
                    }
                    return Some((text, resp.timings));
                }
            }
            None
        });
        if retain_handle {
            self.scripts.insert(url_key, handle);
        }
    }

    fn spawn_stylesheet(&mut self, full_url: String) {
        let client_c = self.client.clone();
        let cap = self.fetch_cap;
        let url_key = full_url.clone();
        let handle = tokio::spawn(async move {
            let r = tokio::time::timeout(cap, client_c.get_as(&full_url, ResourceType::Stylesheet))
                .await;
            if let Ok(Ok(resp)) = r
                && resp.ok()
            {
                let text = resp.text();
                if !text.trim_start().starts_with("<!") {
                    return Some((text, resp.timings));
                }
            }
            None
        });
        self.stylesheets.insert(url_key, handle);
    }

    fn flush_dispatches(&mut self) {
        use crate::net::csp::Directive;
        if self.fetch_cap.is_zero() {
            return;
        }
        for res in self.scanner.take_post_head_resources() {
            let Some(full_url) = res.resolved_url else {
                continue;
            };
            match res.kind {
                ScannedResourceKind::Preconnect => {
                    if self.counts[0] >= LIVE_PRELOAD_CAPS[0] || self.preconnect_cap.is_zero() {
                        continue;
                    }
                    let Ok(parsed) = Url::parse(&full_url) else {
                        continue;
                    };
                    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
                        continue;
                    };
                    let port = parsed.port_or_known_default().unwrap_or(443);
                    if parsed.scheme() != "https"
                        || !self.dispatched_origins.insert((host.clone(), port))
                    {
                        continue;
                    }
                    self.counts[0] += 1;
                    let (client_c, cap) = (self.client.clone(), self.preconnect_cap);
                    tokio::spawn(async move {
                        let _ = tokio::time::timeout(cap, client_c.preconnect(&host, port)).await;
                    });
                }
                ScannedResourceKind::ModulePreload => {
                    if self.counts[1] >= LIVE_PRELOAD_CAPS[1]
                        || !self.admit_url(
                            Directive::ScriptSrcElem,
                            &full_url,
                            res.nonce.as_deref(),
                        )
                    {
                        continue;
                    }
                    let Some(guard) = crate::js_runtime::module_loader::prefetch::reserve_pending(
                        &self.client,
                        &full_url,
                    ) else {
                        continue;
                    };
                    self.counts[1] += 1;
                    self.spawn_script(full_url, true, Some(guard), true);
                }
                ScannedResourceKind::ModuleScript
                | ScannedResourceKind::PreloadScript
                | ScannedResourceKind::ClassicScript => {
                    let (slot, cors, reserve_mod) = match res.kind {
                        ScannedResourceKind::ModuleScript => (1, true, true),
                        ScannedResourceKind::PreloadScript => (2, false, true),
                        _ => (5, false, false),
                    };
                    if self.counts[slot] >= LIVE_PRELOAD_CAPS[slot]
                        || !self.admit_url(
                            Directive::ScriptSrcElem,
                            &full_url,
                            res.nonce.as_deref(),
                        )
                    {
                        continue;
                    }
                    let guard = reserve_mod
                        .then(|| {
                            crate::js_runtime::module_loader::prefetch::reserve_pending(
                                &self.client,
                                &full_url,
                            )
                        })
                        .flatten();
                    self.counts[slot] += 1;
                    self.spawn_script(full_url, cors, guard, true);
                }
                ScannedResourceKind::PreloadStyle | ScannedResourceKind::Stylesheet => {
                    let slot = if res.kind == ScannedResourceKind::PreloadStyle {
                        3
                    } else {
                        4
                    };
                    if self.counts[slot] >= LIVE_PRELOAD_CAPS[slot]
                        || !self.admit_url(Directive::StyleSrcElem, &full_url, res.nonce.as_deref())
                    {
                        continue;
                    }
                    self.counts[slot] += 1;
                    self.spawn_stylesheet(full_url);
                }
            }
        }
    }
}

impl HtmlChunkSink for LiveHtmlPreloader {
    fn on_html_chunk(&mut self, chunk: &[u8]) {
        self.scanner.push_bytes(chunk);
        if self.scanner.head_ended() {
            self.flush_dispatches();
        }
    }

    fn finish(&mut self) {
        self.scanner.finish();
        self.flush_dispatches();
    }
}

/// Collect optional `nonce` attributes for every `<link rel="stylesheet" href>`
/// in `dom` in document order (skipping `<template>` and `<noscript>` subtrees,
/// matching `stylesheet_collector::collect_head_resources`), keyed by resolved
/// HTTP(S) URL so fallback `StyleSrcElem` CSP checks honor nonce-authenticated
/// stylesheets whenever `LiveHtmlPreloader` did not preload an entry.
pub(crate) fn collect_stylesheet_nonces(
    dom: &crate::dom::Dom,
    doc_url: &str,
) -> HashMap<String, VecDeque<Option<String>>> {
    fn walk(
        dom: &crate::dom::Dom,
        node_id: crate::dom::NodeId,
        doc_url: &str,
        out: &mut HashMap<String, VecDeque<Option<String>>>,
    ) {
        for child_id in dom.children(node_id) {
            let Some(node) = dom.get(child_id) else {
                continue;
            };
            let mut skip_children = false;
            if let crate::dom::NodeData::Element(elem) = &node.data {
                if elem.name.local.eq_ignore_ascii_case("template")
                    || elem.name.local.eq_ignore_ascii_case("noscript")
                {
                    skip_children = true;
                }
                if elem.name.local.eq_ignore_ascii_case("link")
                    && let Some(rel) = elem
                        .attrs
                        .iter()
                        .find(|a| a.name.local.eq_ignore_ascii_case("rel"))
                        .map(|a| a.value.as_str())
                    && rel.to_ascii_lowercase().contains("stylesheet")
                    && let Some(href) = elem
                        .attrs
                        .iter()
                        .find(|a| a.name.local.eq_ignore_ascii_case("href"))
                        .map(|a| a.value.as_str())
                    && !href.trim().is_empty()
                    && let Some(full_url) = crate::script_runner::resolve_http_url(doc_url, href)
                {
                    let nonce = elem
                        .attrs
                        .iter()
                        .find(|a| a.name.local.eq_ignore_ascii_case("nonce"))
                        .map(|a| a.value.trim())
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string);
                    out.entry(full_url).or_default().push_back(nonce);
                }
            }
            if !skip_children {
                walk(dom, child_id, doc_url, out);
            }
        }
    }
    let mut out = HashMap::new();
    walk(dom, crate::dom::NodeId::DOCUMENT, doc_url, &mut out);
    out
}

/// Check document CSP for a parser-inserted subresource URL and optional nonce.
pub(crate) fn csp_allows_subresource(
    directive: crate::net::csp::Directive,
    full_url: &str,
    nonce: Option<&str>,
) -> bool {
    if let Ok(parsed_url) = Url::parse(full_url)
        && let Err(violated) =
            crate::js_runtime::extensions::fetch_ext::check_csp(directive, &parsed_url, nonce, true)
    {
        tracing::debug!(url = %full_url, directive = %violated, "[csp] refused subresource");
        return false;
    }
    true
}
