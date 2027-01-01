#[path = "html_preload_scanner.rs"]
pub mod html_preload_scanner;

use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};

/// A stylesheet entry — either inline CSS or an external URL to fetch.
#[derive(Debug, Clone)]
pub enum StylesheetEntry {
    /// CSS text from a `<style>` block.
    Inline(String),
    /// href URL from `<link rel="stylesheet" href="...">`.
    External(String),
}

/// Parser-discovered `<link>` resource hints (`preconnect`, `modulepreload`,
/// `preload`) collected alongside stylesheets during initial HTML parsing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceHints {
    /// `<link rel="preconnect" href="...">` origins/URLs in document order.
    pub preconnects: Vec<String>,
    /// `<link rel="modulepreload" href="...">` `(href, optional_nonce)` pairs.
    pub modulepreloads: Vec<(String, Option<String>)>,
    /// `<link rel="preload" as="script" href="...">` `(href, optional_nonce)` pairs.
    pub script_preloads: Vec<(String, Option<String>)>,
    /// `<link rel="preload" as="style" href="...">` `(href, optional_nonce)` pairs.
    pub style_preloads: Vec<(String, Option<String>)>,
    /// The `nonce` of each external stylesheet, in document order.
    pub stylesheet_nonces: Vec<Option<String>>,
}

impl ResourceHints {
    /// Returns `true` when no resource hints were discovered in the document.
    pub fn is_empty(&self) -> bool {
        self.preconnects.is_empty()
            && self.modulepreloads.is_empty()
            && self.script_preloads.is_empty()
            && self.style_preloads.is_empty()
    }
}

/// Find all stylesheets of the document at `address`: `<style>` blocks and
/// `<link rel="stylesheet">` tags. Returns entries in document order. Mirrors the
/// `script_runner::find_scripts` pattern.
pub fn find_stylesheets(dom: &Dom, address: &str) -> Vec<StylesheetEntry> {
    let mut entries = Vec::new();
    let absolute = dom.absolute_addresses(address);
    collect_resources(dom, NodeId::DOCUMENT, &absolute, &mut entries, None);
    entries
}

/// Collect both stylesheets and `<link>` resource hints (`preconnect`,
/// `modulepreload`, `preload` for `script`/`style`) in a single DOM traversal.
pub fn collect_head_resources(dom: &Dom, address: &str) -> (Vec<StylesheetEntry>, ResourceHints) {
    let mut entries = Vec::new();
    let mut hints = ResourceHints::default();
    let absolute = dom.absolute_addresses(address);
    collect_resources(
        dom,
        NodeId::DOCUMENT,
        &absolute,
        &mut entries,
        Some(&mut hints),
    );
    (entries, hints)
}

fn attr_ci<'a>(attrs: &'a [crate::dom::node::Attribute], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|a| a.name.local.eq_ignore_ascii_case(name))
        .map(|a| a.value.as_str())
}

fn collect_resources(
    dom: &Dom,
    node_id: NodeId,
    absolute: &impl Fn(&str) -> String,
    entries: &mut Vec<StylesheetEntry>,
    mut hints: Option<&mut ResourceHints>,
) {
    let children = dom.children(node_id);
    for child_id in children {
        if let Some(node) = dom.get(child_id) {
            let mut skip_children = false;
            if let NodeData::Element(elem) = &node.data {
                if elem.name.local.eq_ignore_ascii_case("template")
                    || elem.name.local.eq_ignore_ascii_case("noscript")
                {
                    skip_children = true;
                }

                // <style> blocks
                if elem.name.local.eq_ignore_ascii_case("style") {
                    let type_attr = elem
                        .attrs
                        .iter()
                        .find(|a| a.name.local == "type")
                        .map(|a| a.value.as_str());
                    match type_attr {
                        None | Some("text/css") | Some("") => {
                            let css = dom.text_content(child_id);
                            if !css.trim().is_empty() {
                                entries.push(StylesheetEntry::Inline(css));
                            }
                        }
                        _ => {}
                    }
                }

                // <link ... href="...">
                if elem.name.local.eq_ignore_ascii_case("link")
                    && let Some(rel_raw) = attr_ci(&elem.attrs, "rel")
                    && let Some(href_raw) = attr_ci(&elem.attrs, "href")
                    && !href_raw.trim().is_empty()
                {
                    let href = absolute(href_raw);
                    let is_stylesheet = rel_raw.to_ascii_lowercase().contains("stylesheet");
                    if is_stylesheet {
                        entries.push(StylesheetEntry::External(href.clone()));
                    }
                    if let Some(ref mut h) = hints {
                        let nonce = attr_ci(&elem.attrs, "nonce")
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string);
                        if is_stylesheet {
                            h.stylesheet_nonces.push(nonce.clone());
                        }
                        let mut has_preconnect = false;
                        let mut has_modulepreload = false;
                        let mut has_preload = false;
                        for tok in rel_raw.split_ascii_whitespace() {
                            if tok.eq_ignore_ascii_case("preconnect") {
                                has_preconnect = true;
                            } else if tok.eq_ignore_ascii_case("modulepreload") {
                                has_modulepreload = true;
                            } else if tok.eq_ignore_ascii_case("preload") {
                                has_preload = true;
                            }
                        }
                        if has_preconnect {
                            h.preconnects.push(href.clone());
                        }
                        if has_modulepreload {
                            h.modulepreloads.push((href.clone(), nonce.clone()));
                        }
                        if has_preload && let Some(as_raw) = attr_ci(&elem.attrs, "as") {
                            let as_val = as_raw.trim();
                            if as_val.eq_ignore_ascii_case("script") {
                                h.script_preloads.push((href, nonce));
                            } else if as_val.eq_ignore_ascii_case("style") {
                                h.style_preloads.push((href, nonce));
                            }
                        }
                    }
                }
            }
            if !skip_children {
                collect_resources(dom, child_id, absolute, entries, hints.as_deref_mut());
            }
        }
    }
}

/// Resolve inline entries into CSS strings, leaving externals as-is.
/// For use in contexts without an HTTP client (from_html, with_profile).
pub fn resolve_inline_only(entries: &[StylesheetEntry]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|e| match e {
            StylesheetEntry::Inline(css) => Some(css.clone()),
            StylesheetEntry::External(_) => None,
        })
        .collect()
}

// Cap speculative streaming prefetches per resource class:
// [preconnect, modulepreload/module, preload-script, preload-style, stylesheet, classic-script]
const STREAM_PRELOAD_CAPS: [usize; 6] = [4, 16, 12, 8, 12, 12];

fn origin_key(url_str: &str) -> Option<(String, u16)> {
    let parsed = url::Url::parse(url_str).ok()?;
    Some((
        parsed.host_str()?.to_ascii_lowercase(),
        parsed.port_or_known_default()?,
    ))
}

/// Wave-2-ready chunk-streaming preload dispatcher built on
/// [`html_preload_scanner::HtmlPreloadScanner`].
///
/// Enforces a strict `<head>`-complete CSP barrier (headers + all `<meta>` CSPs
/// in `<head>`, before or after `<link>`/`<script>`) and deduplicates fetches
/// via `SubresourceCache`, `ConnectionPool::preconnect`, and
/// `module_loader::prefetch`.
pub struct StreamingPreloadController {
    scanner: html_preload_scanner::HtmlPreloadScanner,
    client: crate::net::HttpClient,
    profile: crate::stealth::StealthProfile,
    doc_url: String,
    doc_origin: Option<url::Url>,
    csp_headers: Vec<String>,
    csp_headers_ro: Vec<String>,
    enforce_csp: bool,
    fetch_cap: std::time::Duration,
    preconnect_cap: std::time::Duration,
    dispatched_urls: std::collections::HashSet<String>,
    dispatched_origins: std::collections::HashSet<(String, u16)>,
    cached_policy: Option<crate::net::csp::PolicySet>,
    inflight: Vec<tokio::task::JoinHandle<()>>,
    counts: [usize; 6],
}

impl StreamingPreloadController {
    /// Construct a new streaming controller for an incoming HTML navigation.
    pub fn new(
        doc_url: &str,
        client: crate::net::HttpClient,
        profile: crate::stealth::StealthProfile,
        csp_headers: Vec<String>,
        csp_headers_ro: Vec<String>,
        enforce_csp: bool,
        fetch_cap: std::time::Duration,
    ) -> Self {
        let mut dispatched_origins = std::collections::HashSet::new();
        if let Some(orig) = origin_key(doc_url) {
            dispatched_origins.insert(orig);
        }
        Self {
            scanner: html_preload_scanner::HtmlPreloadScanner::new(doc_url),
            client,
            profile,
            doc_url: doc_url.to_string(),
            doc_origin: url::Url::parse(doc_url).ok(),
            csp_headers,
            csp_headers_ro,
            enforce_csp,
            fetch_cap,
            preconnect_cap: fetch_cap.min(std::time::Duration::from_secs(3)),
            dispatched_urls: std::collections::HashSet::new(),
            dispatched_origins,
            cached_policy: None,
            inflight: Vec::new(),
            counts: [0; 6],
        }
    }

    /// Feed an incoming HTML response chunk; dispatches once `<head>` closes.
    pub fn on_html_chunk(&mut self, chunk: &[u8]) {
        self.scanner.push_bytes(chunk);
        if self.scanner.head_ended() {
            self.flush_dispatches();
        }
    }

    /// Flush EOF and dispatch remaining head resources (when no explicit `</head>`).
    pub fn finish(&mut self) {
        self.scanner.finish();
        self.flush_dispatches();
    }

    /// Await all dispatched speculative prefetch tasks up to `timeout`.
    pub async fn join_inflight(&mut self, timeout: std::time::Duration) {
        let handles = std::mem::take(&mut self.inflight);
        let _ = tokio::time::timeout(timeout, async move {
            for h in handles {
                let _ = h.await;
            }
        })
        .await;
    }

    /// Access the underlying [`html_preload_scanner::HtmlPreloadScanner`] state.
    pub fn scanner(&self) -> &html_preload_scanner::HtmlPreloadScanner {
        &self.scanner
    }

    /// Number of unique speculative resource URLs dispatched so far.
    pub fn dispatched_url_count(&self) -> usize {
        self.dispatched_urls.len()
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
            let Ok(parsed) = url::Url::parse(full_url) else {
                return false;
            };
            if self.cached_policy.is_none() {
                let enf: Vec<&str> = self.csp_headers.iter().map(String::as_str).collect();
                let ro: Vec<&str> = self.csp_headers_ro.iter().map(String::as_str).collect();
                self.cached_policy = Some(crate::csp_collector::collect_csp_from_meta_strings(
                    &enf,
                    &ro,
                    self.scanner.meta_csp_policies(),
                ));
            }
            let allowed = self
                .cached_policy
                .as_ref()
                .expect("cached_policy populated")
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

    fn spawn_script_fetch(
        &mut self,
        full_url: String,
        cors: bool,
        guard: Option<crate::js_runtime::module_loader::prefetch::PrefetchSlotGuard>,
    ) {
        let client_c = self.client.clone();
        let mut hdrs =
            crate::net::headers::nav_headers_for_url(&self.profile, &self.doc_url, false);
        hdrs.push(("referer".to_string(), self.doc_url.clone()));
        hdrs.push(("accept".to_string(), "*/*".to_string()));
        hdrs.push(("sec-fetch-dest".to_string(), "script".to_string()));
        hdrs.push((
            "sec-fetch-mode".to_string(),
            if cors { "cors" } else { "no-cors" }.to_string(),
        ));
        let cap = self.fetch_cap;
        self.inflight.push(tokio::spawn(async move {
            let r =
                tokio::time::timeout(cap, client_c.get_follow_with_headers(&full_url, &hdrs, 5))
                    .await;
            if let Ok(Ok(resp)) = r
                && resp.ok()
                && let Some(g) = guard
            {
                let text = resp.text();
                let t = text.trim_start();
                if !t.is_empty() && !t.starts_with("<!") && !t.starts_with("<html") {
                    g.finish_ready(text);
                }
            }
        }));
    }

    fn dispatch_preconnect(&mut self, full_url: &str) {
        if self.counts[0] >= STREAM_PRELOAD_CAPS[0] || self.preconnect_cap.is_zero() {
            return;
        }
        let Ok(parsed) = url::Url::parse(full_url) else {
            return;
        };
        if parsed.scheme() != "https" {
            return;
        }
        let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
            return;
        };
        let port = parsed.port_or_known_default().unwrap_or(443);
        if !self.dispatched_origins.insert((host.clone(), port)) {
            return;
        }
        self.counts[0] += 1;
        let client_c = self.client.clone();
        let cap = self.preconnect_cap;
        self.inflight.push(tokio::spawn(async move {
            let _ = tokio::time::timeout(cap, client_c.preconnect(&host, port)).await;
        }));
    }

    fn flush_dispatches(&mut self) {
        use crate::net::csp::Directive;
        use crate::net::policy::ResourceType;
        use html_preload_scanner::ScannedResourceKind as Kind;

        if self.fetch_cap.is_zero() {
            return;
        }
        let batch = self.scanner.take_post_head_resources();
        let has_cache = self.client.subresource_cache().is_some();
        for res in batch {
            let Some(full_url) = res.resolved_url else {
                continue;
            };
            match res.kind {
                Kind::Preconnect => self.dispatch_preconnect(&full_url),
                Kind::ModulePreload => {
                    if self.counts[1] >= STREAM_PRELOAD_CAPS[1]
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
                    self.spawn_script_fetch(full_url, true, Some(guard));
                }
                Kind::ModuleScript | Kind::PreloadScript | Kind::ClassicScript => {
                    let (slot, cors, reserve_mod) = match res.kind {
                        Kind::ModuleScript => (1, true, true),
                        Kind::PreloadScript => (2, false, true),
                        _ => (5, false, false),
                    };
                    if !has_cache
                        || self.counts[slot] >= STREAM_PRELOAD_CAPS[slot]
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
                    self.spawn_script_fetch(full_url, cors, guard);
                }
                Kind::PreloadStyle | Kind::Stylesheet => {
                    let slot = if res.kind == Kind::PreloadStyle { 3 } else { 4 };
                    if !has_cache
                        || self.counts[slot] >= STREAM_PRELOAD_CAPS[slot]
                        || !self.admit_url(Directive::StyleSrcElem, &full_url, res.nonce.as_deref())
                    {
                        continue;
                    }
                    self.counts[slot] += 1;
                    let client_c = self.client.clone();
                    let cap = self.fetch_cap;
                    self.inflight.push(tokio::spawn(async move {
                        let _ = tokio::time::timeout(
                            cap,
                            client_c.get_as(&full_url, ResourceType::Stylesheet),
                        )
                        .await;
                    }));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDRESS: &str = "https://a.example/deep/link";

    #[test]
    fn finds_inline_style() {
        let dom = crate::html_parser::parse_html(
            "<html><head><style>.a { color: red; }</style></head><body></body></html>",
        );
        let entries = find_stylesheets(&dom, ADDRESS);
        assert_eq!(entries.len(), 1);
        assert!(matches!(&entries[0], StylesheetEntry::Inline(css) if css.contains("color: red")));
    }

    #[test]
    fn finds_link_stylesheet() {
        let dom = crate::html_parser::parse_html(
            r#"<html><head><link rel="stylesheet" href="/style.css"></head><body></body></html>"#,
        );
        let entries = find_stylesheets(&dom, ADDRESS);
        assert_eq!(entries.len(), 1);
        assert!(
            matches!(&entries[0], StylesheetEntry::External(href) if href == "https://a.example/style.css")
        );
    }

    #[test]
    fn finds_both_in_order() {
        let dom = crate::html_parser::parse_html(
            r#"<html><head>
                <base href="//cdn.example/app/">
                <link rel="stylesheet" href="/a.css">
                <style>.b { color: blue; }</style>
                <link rel="stylesheet" href="c.css">
            </head><body></body></html>"#,
        );
        let entries = find_stylesheets(&dom, ADDRESS);
        assert_eq!(entries.len(), 3);
        assert!(
            matches!(&entries[0], StylesheetEntry::External(h) if h == "https://cdn.example/a.css")
        );
        assert!(matches!(&entries[1], StylesheetEntry::Inline(_)));
        assert!(
            matches!(&entries[2], StylesheetEntry::External(h) if h == "https://cdn.example/app/c.css")
        );
    }

    #[test]
    fn ignores_non_stylesheet_links() {
        let dom = crate::html_parser::parse_html(
            r#"<html><head><link rel="icon" href="/favicon.ico"></head><body></body></html>"#,
        );
        let entries = find_stylesheets(&dom, ADDRESS);
        assert!(entries.is_empty());
    }

    #[test]
    fn resolve_inline_only_skips_external() {
        let entries = vec![
            StylesheetEntry::External("/a.css".into()),
            StylesheetEntry::Inline(".b { color: blue }".into()),
            StylesheetEntry::External("/c.css".into()),
        ];
        let resolved = resolve_inline_only(&entries);
        assert_eq!(resolved.len(), 1);
        assert!(resolved[0].contains("color: blue"));
    }

    #[test]
    fn collects_preconnect_modulepreload_and_script_style_preloads() {
        let dom = crate::html_parser::parse_html(
            r#"<html><head>
                <link rel="preconnect" href="https://api.example.com" crossorigin>
                <link rel="dns-prefetch preconnect" href="https://cdn.example.com">
                <link rel="modulepreload" href="/chunks/a.mjs" nonce="n1">
                <link rel="preload" as="script" href="/bundles/main.js" nonce="n2">
                <link rel="preload" as="style" href="/styles/theme.css">
                <link rel="preload" as="image" href="/hero.png">
                <link rel="stylesheet" href="/styles/base.css">
                <template><link rel="modulepreload" href="/inert.mjs"></template>
            </head><body></body></html>"#,
        );
        let (styles, hints) = collect_head_resources(&dom, ADDRESS);
        let at = |path| format!("https://a.example{path}");
        assert_eq!(styles.len(), 1);
        assert_eq!(
            hints.preconnects,
            vec!["https://api.example.com/", "https://cdn.example.com/"]
        );
        assert_eq!(
            hints.modulepreloads,
            vec![(at("/chunks/a.mjs"), Some("n1".to_string()))]
        );
        assert_eq!(
            hints.script_preloads,
            vec![(at("/bundles/main.js"), Some("n2".to_string()))]
        );
        assert_eq!(hints.style_preloads, vec![(at("/styles/theme.css"), None)]);
    }
}
