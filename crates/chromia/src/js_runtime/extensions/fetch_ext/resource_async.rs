//! Shared-pool asynchronous subresource loader (`op_fetch_resource_async`) for
//! dynamic `<script>` and `<link rel="stylesheet">` elements.
//!
//! Unlike [`super::op_net_fetch_sync`] (which spawns a blocking OS thread +
//! cold TLS pool per call and is capped at 30 fetches), this op reuses the
//! thread-local shared [`crate::net::HttpClient`] directly so dozens of
//! dynamic webpack/Vite script chunks multiplex concurrently over existing
//! HTTP/2 connections with Chrome-accurate `Sec-Fetch-*` headers, exact
//! `script-src-elem` / `style-src-elem` CSP enforcement (with nonce support),
//! ad/tracker filtering, `data:` / `blob:` fast paths, and bounded concurrency.

use super::{check_csp, fetch_client, tab_id_from_op_state, track_active_resource};
use crate::net::csp::Directive;
use crate::net::intercept_hooks::{self, HookMeta};
use crate::net::{PolicyDecision, ResourceType};
use deno_core::{OpState, op2};
use serde::Serialize;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use url::Url;

/// Per-page safety ceiling on async dynamic script/stylesheet fetches so
/// runaway retry loops cannot exhaust memory or descriptors while comfortably
/// accommodating large SPA bundles (e.g. 50–150+ webpack chunks).
pub const MAX_ASYNC_RESOURCES_PER_PAGE: usize = 512;

/// Maximum concurrent in-flight dynamic subresource requests per V8 isolate
/// thread so bursty chunk loaders fly over HTTP/2 without socket storms.
const MAX_CONCURRENT_ASYNC_RESOURCES: usize = 32;

/// Maximum decoded/downloaded body size per dynamic script or stylesheet (16 MiB).
const MAX_RESOURCE_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Maximum HTTP redirect hops followed for a single dynamic subresource.
const MAX_RESOURCE_REDIRECTS: u8 = 5;

/// Per-resource wall-clock timeout (covers concurrency permit wait + HTTP hops).
const RESOURCE_FETCH_TIMEOUT: Duration = Duration::from_secs(20);

thread_local! {
    static ASYNC_RESOURCE_COUNT: Cell<usize> = const { Cell::new(0) };
    static ASYNC_RESOURCE_GEN: Cell<u64> = const { Cell::new(0) };
    static ASYNC_RESOURCE_SEMAPHORE: RefCell<Arc<Semaphore>> =
        RefCell::new(Arc::new(Semaphore::new(MAX_CONCURRENT_ASYNC_RESOURCES)));
}

fn current_async_resource_gen() -> u64 {
    ASYNC_RESOURCE_GEN.with(Cell::get)
}

/// Reset the per-page async resource counter, bump the navigation generation
/// (so stale in-flight fetches bail before redirect/CSP evaluation), and
/// install a fresh concurrency semaphore. Called on both cold navigation and
/// warm page reuse via `reset_sync_fetch_count()`.
pub fn reset_async_resource_count() {
    ASYNC_RESOURCE_COUNT.with(|c| c.set(0));
    ASYNC_RESOURCE_GEN.with(|g| g.set(g.get().wrapping_add(1)));
    ASYNC_RESOURCE_SEMAPHORE.with(|s| {
        *s.borrow_mut() = Arc::new(Semaphore::new(MAX_CONCURRENT_ASYNC_RESOURCES));
    });
}

/// Parse an HTTP(S) `referer` via WHATWG URL parsing (stripping CR/LF/tab) and
/// remove any `#fragment` per RFC 9110 §10.1.3, returning `(origin, clean_url)`.
fn sanitize_referer(raw: &str) -> Option<(String, String)> {
    let mut parsed = Url::parse(raw).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    parsed.set_fragment(None);
    let origin = parsed.origin().ascii_serialization();
    Some((origin, parsed.as_str().to_string()))
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum ResourceKind {
    Script,
    Style,
}

impl ResourceKind {
    fn from_str(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("style") || trimmed.eq_ignore_ascii_case("stylesheet") {
            Self::Style
        } else {
            Self::Script
        }
    }

    fn csp_directive(self) -> Directive {
        match self {
            Self::Script => Directive::ScriptSrcElem,
            Self::Style => Directive::StyleSrcElem,
        }
    }

    fn blocker_hint(self) -> &'static str {
        match self {
            Self::Script => "script",
            Self::Style => "stylesheet",
        }
    }

    fn sec_fetch_dest(self) -> &'static str {
        match self {
            Self::Script => "script",
            Self::Style => "style",
        }
    }

    fn accept_header(self) -> &'static str {
        match self {
            Self::Script => "*/*",
            Self::Style => "text/css,*/*;q=0.1",
        }
    }

    fn policy_resource_type(self) -> ResourceType {
        match self {
            Self::Script => ResourceType::Script,
            Self::Style => ResourceType::Stylesheet,
        }
    }
}

/// Result returned to native `spa_loader` callbacks from [`op_fetch_resource_async`].
#[derive(Debug, Clone, Serialize)]
pub struct ResourceFetchResult {
    pub ok: bool,
    pub status: u16,
    pub body: String,
    pub final_url: String,
    pub blocked: bool,
}

impl ResourceFetchResult {
    fn ok(status: u16, body: String, final_url: String) -> Self {
        Self {
            ok: true,
            status,
            body,
            final_url,
            blocked: false,
        }
    }

    fn failed(status: u16, final_url: String) -> Self {
        Self {
            ok: false,
            status,
            body: String::new(),
            final_url,
            blocked: false,
        }
    }

    fn blocked(final_url: String) -> Self {
        Self {
            ok: false,
            status: 0,
            body: String::new(),
            final_url,
            blocked: true,
        }
    }
}

fn is_blob_uri(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.len() >= 5 && trimmed[..5].eq_ignore_ascii_case("blob:")
}

fn resolve_data_resource(
    url: &str,
    kind: ResourceKind,
    nonce: Option<&str>,
) -> ResourceFetchResult {
    let trimmed = url.trim();
    let csp_url = Url::parse(trimmed)
        .or_else(|_| Url::parse("data:,"))
        .expect("static data:, URL is valid");
    if let Err(violated) = check_csp(kind.csp_directive(), &csp_url, nonce, false) {
        tracing::debug!(
            url = %trimmed,
            directive = violated,
            "[op_fetch_resource_async] data: resource blocked by CSP"
        );
        return ResourceFetchResult::blocked(trimmed.to_string());
    }
    let decoded = match kind {
        ResourceKind::Script => crate::script_runner::decode_data_script_uri(trimmed),
        ResourceKind::Style => crate::script_runner::decode_data_uri(trimmed).map(|d| d.body),
    };
    match decoded {
        Some(body) if body.len() <= MAX_RESOURCE_BODY_BYTES => {
            ResourceFetchResult::ok(200, body, trimmed.to_string())
        }
        _ => ResourceFetchResult::failed(0, trimmed.to_string()),
    }
}

fn resolve_blob_resource(
    url: &str,
    kind: ResourceKind,
    nonce: Option<&str>,
) -> ResourceFetchResult {
    let trimmed = url.trim();
    let csp_url = Url::parse(trimmed)
        .or_else(|_| Url::parse("blob:null/0"))
        .expect("static blob URL is valid");
    if let Err(violated) = check_csp(kind.csp_directive(), &csp_url, nonce, false) {
        tracing::debug!(
            url = %trimmed,
            directive = violated,
            "[op_fetch_resource_async] blob: resource blocked by CSP"
        );
        return ResourceFetchResult::blocked(trimmed.to_string());
    }
    let Some((bytes, _content_type)) =
        crate::js_runtime::extensions::worker_ext::get_blob_bytes(trimmed)
    else {
        return ResourceFetchResult::failed(404, trimmed.to_string());
    };
    if bytes.len() > MAX_RESOURCE_BODY_BYTES {
        return ResourceFetchResult::failed(0, trimmed.to_string());
    }
    let body = String::from_utf8_lossy(&bytes).into_owned();
    ResourceFetchResult::ok(200, body, trimmed.to_string())
}

/// Asynchronously fetch a dynamic `<script>` or `<link rel="stylesheet">` over
/// the page's shared HTTP/2 `HttpClient` pool with exact `script-src-elem` /
/// `style-src-elem` CSP enforcement, ad/tracker filtering, `data:`/`blob:`
/// fast paths, per-page safety budget, and bounded stream concurrency.
#[op2(async(deferred), fast)]
#[serde]
pub async fn op_fetch_resource_async(
    state: Rc<RefCell<OpState>>,
    #[string] url: String,
    #[string] referer: String,
    #[string] kind: String,
    #[string] nonce: String,
) -> ResourceFetchResult {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::OpFetchResourceAsync);
    let tab_id = tab_id_from_op_state(&state.borrow());
    let res_kind = ResourceKind::from_str(&kind);
    let trimmed_nonce = nonce.trim();
    let nonce_opt = (!trimmed_nonce.is_empty()).then_some(trimmed_nonce);

    // 1. Inline `data:` URI fast path (zero HTTP, enforces CSP + 16 MiB cap).
    if crate::script_runner::is_data_uri(&url) {
        return resolve_data_resource(&url, res_kind, nonce_opt);
    }

    // 2. Local `blob:` URI fast path (zero HTTP, enforces CSP + 16 MiB cap).
    if is_blob_uri(&url) {
        return resolve_blob_resource(&url, res_kind, nonce_opt);
    }

    // 3. Resolve relative/absolute HTTP(S) URL against referer; reject other schemes.
    let Some(resolved_url) = crate::script_runner::resolve_http_url(&referer, &url) else {
        tracing::debug!(url = %url, referer = %referer, "[op_fetch_resource_async] bad URL");
        return ResourceFetchResult::failed(0, url);
    };

    // 4. Enforce exact `script-src-elem` / `style-src-elem` CSP (with nonce).
    let Ok(parsed) = Url::parse(&resolved_url) else {
        return ResourceFetchResult::failed(0, resolved_url);
    };
    if let Err(violated) = check_csp(res_kind.csp_directive(), &parsed, nonce_opt, false) {
        tracing::debug!(url = %resolved_url, directive = violated, "[op_fetch_resource_async] CSP blocked");
        return ResourceFetchResult::blocked(resolved_url);
    }

    // 5. Ad/tracker resource blocker check before acquiring a concurrency slot.
    let req_type =
        crate::net::blocker::classify_request_type(&resolved_url, Some(res_kind.blocker_hint()));
    if crate::net::blocker::should_block(&resolved_url, &referer, req_type) {
        tracing::debug!(url = %resolved_url, "[op_fetch_resource_async] adblock filtered");
        return ResourceFetchResult::blocked(resolved_url);
    }

    // 6. Enforce per-page async resource safety cap.
    let count = ASYNC_RESOURCE_COUNT.with(|c| {
        let cur = c.get();
        c.set(cur.saturating_add(1));
        cur
    });
    if count >= MAX_ASYNC_RESOURCES_PER_PAGE {
        tracing::warn!(limit = MAX_ASYNC_RESOURCES_PER_PAGE, url = %resolved_url, "[op_fetch_resource_async] page limit exceeded");
        return ResourceFetchResult::failed(0, resolved_url);
    }

    // 7. Clone the thread-local shared HttpClient (reuses warm HTTP/2 pools!).
    let client = match fetch_client() {
        Some(c) => c,
        None => match crate::net::HttpClient::new(&crate::stealth::chrome_160_linux()) {
            Ok(c) => c,
            Err(_) => return ResourceFetchResult::failed(0, resolved_url),
        },
    };
    let sanitized_ref = sanitize_referer(&referer);
    let origin = sanitized_ref.as_ref().map(|(o, _)| o.clone());
    let clean_referer = sanitized_ref
        .as_ref()
        .map(|(_, u)| u.clone())
        .unwrap_or_default();
    let mut extra_headers = vec![
        (
            "sec-fetch-dest".to_string(),
            res_kind.sec_fetch_dest().to_string(),
        ),
        ("sec-fetch-mode".to_string(), "no-cors".to_string()),
        ("accept".to_string(), res_kind.accept_header().to_string()),
    ];
    if !clean_referer.is_empty() {
        extra_headers.push(("referer".to_string(), clean_referer.clone()));
    }

    let policy_type = res_kind.policy_resource_type();
    match intercept_hooks::check_policy(&client, "GET", &resolved_url, policy_type) {
        PolicyDecision::Block => return ResourceFetchResult::blocked(resolved_url),
        PolicyDecision::Mock(payload) => {
            let mock_resp = intercept_hooks::response_from_mock(&resolved_url, payload);
            intercept_hooks::record_mock_capture(
                &client,
                tab_id.as_deref(),
                "GET",
                &resolved_url,
                Some(&extra_headers),
                None,
                &mock_resp,
            );
            return ResourceFetchResult::ok(mock_resp.status, mock_resp.text(), mock_resp.url);
        }
        PolicyDecision::Allow => {}
    }
    if let Some(cached) = intercept_hooks::try_subresource_cache_hit(
        &client,
        HookMeta {
            resource_type: Some(policy_type),
            tab_id: tab_id.as_deref(),
            skip_policy: true,
            skip_capture: false,
            skip_download_capture: true,
        },
        "GET",
        &resolved_url,
        &extra_headers,
    ) {
        return ResourceFetchResult::ok(
            cached.status,
            String::from_utf8_lossy(&cached.body).into_owned(),
            resolved_url,
        );
    }

    let semaphore = ASYNC_RESOURCE_SEMAPHORE.with(|s| s.borrow().clone());
    let start_gen = current_async_resource_gen();

    // Hold ActiveFetchGuard across semaphore wait + HTTP fetch + redirects so
    // `active_resource_count()` tracks every in-flight dynamic subresource.
    let _active_fetch_guard = track_active_resource();
    let nonce_owned = nonce_opt.map(str::to_owned);
    let url_for_timeout = resolved_url.clone();

    let fetched = tokio::time::timeout(RESOURCE_FETCH_TIMEOUT, async move {
        let Ok(_permit) = semaphore.acquire_owned().await else {
            return ResourceFetchResult::failed(0, resolved_url);
        };
        if current_async_resource_gen() != start_gen {
            return ResourceFetchResult::failed(0, resolved_url);
        }
        let mut current_url = resolved_url;
        for hop in 0..=MAX_RESOURCE_REDIRECTS {
            let resp = match client
                .send_fetch_with_meta(
                    "GET",
                    &current_url,
                    None,
                    &extra_headers,
                    origin.as_deref(),
                    HookMeta {
                        resource_type: Some(policy_type),
                        tab_id: tab_id.as_deref(),
                        skip_policy: true,
                        skip_capture: false,
                        skip_download_capture: true,
                    },
                )
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    tracing::debug!(url = %current_url, error = %e, "[op_fetch_resource_async] net error");
                    return ResourceFetchResult::failed(0, current_url);
                }
            };
            // Bail immediately if a navigation/warm-reuse rotated the page while
            // this fetch was in flight so stale redirects never evaluate CSP
            // against the new document's policy or pollute its violation queue.
            if current_async_resource_gen() != start_gen {
                return ResourceFetchResult::failed(0, current_url);
            }
            if matches!(resp.status, 301 | 302 | 303 | 307 | 308) && hop < MAX_RESOURCE_REDIRECTS
                && let Some(loc) = resp.headers.get("location") {
                    let Some(next_url) = crate::script_runner::resolve_http_url(&current_url, loc)
                    else {
                        return ResourceFetchResult::failed(0, current_url);
                    };
                    let Ok(next_parsed) = Url::parse(&next_url) else {
                        return ResourceFetchResult::failed(0, next_url);
                    };
                    if check_csp(
                        res_kind.csp_directive(),
                        &next_parsed,
                        nonce_owned.as_deref(),
                        false,
                    )
                    .is_err()
                    {
                        return ResourceFetchResult::blocked(next_url);
                    }
                    let hop_type = crate::net::blocker::classify_request_type(
                        &next_url,
                        Some(res_kind.blocker_hint()),
                    );
                    if crate::net::blocker::should_block(&next_url, &clean_referer, hop_type) {
                        return ResourceFetchResult::blocked(next_url);
                    }
                    match intercept_hooks::check_policy(&client, "GET", &next_url, policy_type) {
                        PolicyDecision::Block => return ResourceFetchResult::blocked(next_url),
                        PolicyDecision::Mock(payload) => {
                            let mock_resp = intercept_hooks::response_from_mock(&next_url, payload);
                            intercept_hooks::record_mock_capture(
                                &client,
                                tab_id.as_deref(),
                                "GET",
                                &next_url,
                                Some(&extra_headers),
                                None,
                                &mock_resp,
                            );
                            return ResourceFetchResult::ok(
                                mock_resp.status,
                                mock_resp.text(),
                                mock_resp.url,
                            );
                        }
                        PolicyDecision::Allow => {}
                    }
                    if let Some(cached) = intercept_hooks::try_subresource_cache_hit(
                        &client,
                        HookMeta {
                            resource_type: Some(policy_type),
                            tab_id: tab_id.as_deref(),
                            skip_policy: true,
                            skip_capture: false,
                            skip_download_capture: true,
                        },
                        "GET",
                        &next_url,
                        &extra_headers,
                    ) {
                        return ResourceFetchResult::ok(
                            cached.status,
                            String::from_utf8_lossy(&cached.body).into_owned(),
                            next_url,
                        );
                    }
                    current_url = next_url;
                    continue;
                }
            if resp.body.len() > MAX_RESOURCE_BODY_BYTES {
                tracing::warn!(url = %resp.url, bytes = resp.body.len(), "[op_fetch_resource_async] body > 16MiB");
                return ResourceFetchResult::failed(resp.status, resp.url);
            }
            if !resp.ok() {
                return ResourceFetchResult::failed(resp.status, resp.url);
            }
            return ResourceFetchResult::ok(resp.status, resp.text(), resp.url);
        }
        ResourceFetchResult::failed(0, current_url)
    })
    .await;

    match fetched {
        Ok(res) => res,
        Err(_) => {
            tracing::debug!(url = %url_for_timeout, "[op_fetch_resource_async] timed out");
            ResourceFetchResult::failed(0, url_for_timeout)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ASYNC_RESOURCE_COUNT, ResourceKind, current_async_resource_gen, is_blob_uri,
        reset_async_resource_count, sanitize_referer,
    };
    use crate::net::csp::Directive;

    #[test]
    fn resource_kind_maps_headers_and_csp_directives() {
        let script = ResourceKind::from_str("script");
        assert_eq!(script.csp_directive(), Directive::ScriptSrcElem);
        assert_eq!(script.sec_fetch_dest(), "script");
        assert_eq!(script.accept_header(), "*/*");

        let style = ResourceKind::from_str("style");
        assert_eq!(style.csp_directive(), Directive::StyleSrcElem);
        assert_eq!(style.sec_fetch_dest(), "style");
        assert_eq!(style.accept_header(), "text/css,*/*;q=0.1");

        assert!(is_blob_uri("blob:https://x.com/abc"));
        assert!(is_blob_uri("  BLOB:https://x.com/abc"));
        assert!(!is_blob_uri("https://x.com/blob.js"));
    }

    #[test]
    fn reset_async_resource_count_resets_budget_and_bumps_generation() {
        ASYNC_RESOURCE_COUNT.with(|c| c.set(500));
        let g0 = current_async_resource_gen();
        reset_async_resource_count();
        assert_eq!(ASYNC_RESOURCE_COUNT.with(|c| c.get()), 0);
        assert_eq!(current_async_resource_gen(), g0.wrapping_add(1));
    }

    #[test]
    fn sanitize_referer_strips_crlf_and_fragments_and_rejects_non_http() {
        let (origin, clean) =
            sanitize_referer("https://x.com/home\r\nX-Injected: 1#frag").expect("valid http(s)");
        assert_eq!(origin, "https://x.com");
        assert!(!clean.contains('\r') && !clean.contains('\n') && !clean.contains('#'));
        assert!(sanitize_referer("about:blank").is_none());
        assert!(sanitize_referer("javascript:alert(1)").is_none());
    }
}
