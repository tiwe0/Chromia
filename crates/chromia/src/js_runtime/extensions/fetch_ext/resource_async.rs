//! Shared-pool asynchronous subresource loader ([`Resource`]) for dynamic
//! `<script>` and `<link rel="stylesheet">` elements.
//!
//! Unlike [`super::op_net_fetch_sync`] (which spawns a blocking OS thread +
//! cold TLS pool per call and is capped at 30 fetches), this reuses the
//! thread-local shared [`crate::net::HttpClient`] directly so dozens of
//! dynamic webpack/Vite script chunks multiplex concurrently over existing
//! HTTP/2 connections with Chrome-accurate `Sec-Fetch-*` headers, exact
//! `script-src-elem` / `style-src-elem` CSP enforcement (with nonce support),
//! ad/tracker filtering, `data:` / `blob:` fast paths, and bounded concurrency.

use super::{check_csp, track_active_resource};
use crate::js_runtime::extensions::worker_ext::get_blob_bytes;
use crate::net::csp::Directive;
use crate::net::intercept_hooks::{self, HookMeta};
use crate::net::{HttpClient, PolicyDecision, ResourceType};
use crate::script_runner::{DecodedDataUri, decode_data_script_uri, decode_data_uri, is_data_uri};
use std::cell::{Cell, RefCell};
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
pub(crate) enum ResourceKind {
    Script,
    Style,
}

impl ResourceKind {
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

fn is_blob_uri(raw: &str) -> bool {
    let scheme = raw.trim().get(..5);
    scheme.is_some_and(|scheme| scheme.eq_ignore_ascii_case("blob:"))
}

/// A script or style sheet that an element of the page asks for.
pub(crate) struct Resource {
    pub(crate) kind: ResourceKind,
    pub(crate) url: String,
    /// The address of the page.
    pub(crate) referer: String,
    pub(crate) nonce: String,
    pub(crate) tab_id: Option<String>,
    /// The client of the page.
    pub(crate) client: Option<HttpClient>,
}

impl Resource {
    /// Its text if that needs no request, as it is in a `data:` or `blob:` address.
    /// An `Err` if it is not there, or if the policy of the page forbids it.
    pub(crate) fn at_hand(&self) -> Option<Result<String, ()>> {
        let url = self.url.trim();
        let is_data = is_data_uri(url);
        if !is_data && !is_blob_uri(url) {
            return None;
        }
        let Ok(parsed) = Url::parse(url) else {
            return Some(Err(()));
        };
        if !self.is_allowed(&parsed) {
            return Some(Err(()));
        }
        let text = match (is_data, self.kind) {
            (true, ResourceKind::Script) => decode_data_script_uri(url),
            (true, ResourceKind::Style) => decode_data_uri(url).map(DecodedDataUri::into_text),
            (false, _) => get_blob_bytes(url)
                .filter(|(bytes, _)| bytes.len() <= MAX_RESOURCE_BODY_BYTES)
                .map(|(bytes, _)| String::from_utf8_lossy(&bytes).into_owned()),
        };
        Some(
            text.filter(|text| text.len() <= MAX_RESOURCE_BODY_BYTES)
                .ok_or(()),
        )
    }

    /// Whether `script-src-elem` / `style-src-elem` allows it to come from `url`.
    /// The page hears of it if not.
    fn is_allowed(&self, url: &Url) -> bool {
        let nonce = Some(self.nonce.trim()).filter(|nonce| !nonce.is_empty());
        let allowed = check_csp(self.kind.csp_directive(), url, nonce, false);
        if let Err(directive) = allowed {
            tracing::debug!(%url, directive, "[resource] blocked by CSP");
        }
        allowed.is_ok()
    }

    /// Whether the blocker for ads and trackers filters a request for `url`.
    fn is_filtered(&self, url: &str, referer: &str) -> bool {
        let hint = Some(self.kind.blocker_hint());
        let kind = crate::net::blocker::classify_request_type(url, hint);
        let is_filtered = crate::net::blocker::should_block(url, referer, kind);
        if is_filtered {
            tracing::debug!(url, "[resource] adblock filtered");
        }
        is_filtered
    }

    /// Fetch its text over the page's shared HTTP/2 `HttpClient` pool with CSP
    /// enforcement, ad/tracker filtering, per-page safety budget, and bounded
    /// stream concurrency.
    pub(crate) async fn load(self) -> Result<String, ()> {
        let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::ResourceFetch);

        // 1. Resolve relative/absolute HTTP(S) URL against referer; reject other schemes.
        let Some(resolved_url) = crate::script_runner::resolve_http_url(&self.referer, &self.url)
        else {
            tracing::debug!(url = %self.url, referer = %self.referer, "[resource] bad URL");
            return Err(());
        };

        // 2. Enforce exact `script-src-elem` / `style-src-elem` CSP (with nonce).
        let parsed = Url::parse(&resolved_url).map_err(drop)?;
        if !self.is_allowed(&parsed) {
            return Err(());
        }

        // 3. Ad/tracker resource blocker check before acquiring a concurrency slot.
        if self.is_filtered(&resolved_url, &self.referer) {
            return Err(());
        }

        // 4. Enforce per-page async resource safety cap.
        let count = ASYNC_RESOURCE_COUNT.with(|c| {
            let cur = c.get();
            c.set(cur.saturating_add(1));
            cur
        });
        if count >= MAX_ASYNC_RESOURCES_PER_PAGE {
            tracing::warn!(limit = MAX_ASYNC_RESOURCES_PER_PAGE, url = %resolved_url, "[resource] page limit exceeded");
            return Err(());
        }

        // 5. The client of the page has warm HTTP/2 connections.
        let client = match &self.client {
            Some(client) => client,
            None => &HttpClient::new(&crate::stealth::chrome_160_linux()).map_err(drop)?,
        };
        let semaphore = ASYNC_RESOURCE_SEMAPHORE.with(|s| s.borrow().clone());
        let start_gen = current_async_resource_gen();

        // Hold ActiveFetchGuard across semaphore wait + HTTP fetch + redirects so
        // `active_resource_count()` tracks every in-flight dynamic subresource.
        let _active_fetch_guard = track_active_resource();
        let fetched = tokio::time::timeout(
            RESOURCE_FETCH_TIMEOUT,
            self.follow(client, resolved_url.clone(), &semaphore, start_gen),
        )
        .await;
        fetched.unwrap_or_else(|_| {
            tracing::debug!(url = %resolved_url, "[resource] timed out");
            Err(())
        })
    }

    /// The text at `url`, or where the server leads from there.
    async fn follow(
        &self,
        client: &HttpClient,
        mut url: String,
        semaphore: &Semaphore,
        start_gen: u64,
    ) -> Result<String, ()> {
        let sanitized_ref = sanitize_referer(&self.referer);
        let (origin, clean_referer) = sanitized_ref.unzip();
        let clean_referer = clean_referer.unwrap_or_default();
        let mut extra_headers = vec![
            (
                "sec-fetch-dest".to_string(),
                self.kind.sec_fetch_dest().to_string(),
            ),
            ("sec-fetch-mode".to_string(), "no-cors".to_string()),
            ("accept".to_string(), self.kind.accept_header().to_string()),
        ];
        if !clean_referer.is_empty() {
            extra_headers.push(("referer".to_string(), clean_referer.clone()));
        }
        let meta = HookMeta {
            resource_type: Some(self.kind.policy_resource_type()),
            tab_id: self.tab_id.as_deref(),
            skip_policy: true,
            skip_capture: false,
            skip_download_capture: true,
        };

        let mut permit = None;
        for hop in 0..=MAX_RESOURCE_REDIRECTS {
            if let Some(text) = self.without_network(client, &url, meta, &extra_headers)? {
                return Ok(text);
            }
            if permit.is_none() {
                permit = Some(semaphore.acquire().await.map_err(drop)?);
            }
            if current_async_resource_gen() != start_gen {
                return Err(());
            }
            let answer = client.send_fetch_with_meta(
                "GET",
                &url,
                None,
                &extra_headers,
                origin.as_deref(),
                meta,
            );
            let answer = answer.await.map_err(|error| {
                tracing::debug!(%url, %error, "[resource] net error");
            })?;
            // Bail immediately if a navigation/warm-reuse rotated the page while
            // this fetch was in flight so stale redirects never evaluate CSP
            // against the new document's policy or pollute its violation queue.
            if current_async_resource_gen() != start_gen {
                return Err(());
            }
            let is_redirect = matches!(answer.status, 301 | 302 | 303 | 307 | 308);
            let location = answer.headers.get("location").filter(|_| is_redirect);
            if let Some(location) = location
                && hop < MAX_RESOURCE_REDIRECTS
            {
                let next = crate::script_runner::resolve_http_url(&url, location).ok_or(())?;
                let parsed = Url::parse(&next).map_err(drop)?;
                if !self.is_allowed(&parsed) || self.is_filtered(&next, &clean_referer) {
                    return Err(());
                }
                url = next;
                continue;
            }
            if answer.body.len() > MAX_RESOURCE_BODY_BYTES {
                tracing::warn!(url = %answer.url, bytes = answer.body.len(), "[resource] body > 16MiB");
                return Err(());
            }
            return answer.ok().then(|| answer.text()).ok_or(());
        }
        Err(())
    }

    /// The text at `url` if nobody has to be asked for it: a mocked answer, or one
    /// in the cache. An `Err` if the request is blocked.
    fn without_network(
        &self,
        client: &HttpClient,
        url: &str,
        meta: HookMeta<'_>,
        extra_headers: &[(String, String)],
    ) -> Result<Option<String>, ()> {
        let policy_type = self.kind.policy_resource_type();
        match intercept_hooks::check_policy(client, "GET", url, policy_type) {
            PolicyDecision::Block => return Err(()),
            PolicyDecision::Mock(payload) => {
                let answer = intercept_hooks::response_from_mock(url, payload);
                intercept_hooks::record_mock_capture(
                    client,
                    self.tab_id.as_deref(),
                    "GET",
                    url,
                    Some(extra_headers),
                    None,
                    &answer,
                );
                return Ok(Some(answer.text()));
            }
            PolicyDecision::Allow => {}
        }
        let cached =
            intercept_hooks::try_subresource_cache_hit(client, meta, "GET", url, extra_headers);
        Ok(cached.map(|cached| String::from_utf8_lossy(&cached.body).into_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ASYNC_RESOURCE_COUNT, Resource, ResourceKind, current_async_resource_gen, is_blob_uri,
        reset_async_resource_count, sanitize_referer,
    };
    use crate::net::csp::Directive;

    #[test]
    fn resource_kind_maps_headers_and_csp_directives() {
        let script = ResourceKind::Script;
        assert_eq!(script.csp_directive(), Directive::ScriptSrcElem);
        assert_eq!(script.sec_fetch_dest(), "script");
        assert_eq!(script.accept_header(), "*/*");

        let style = ResourceKind::Style;
        assert_eq!(style.csp_directive(), Directive::StyleSrcElem);
        assert_eq!(style.sec_fetch_dest(), "style");
        assert_eq!(style.accept_header(), "text/css,*/*;q=0.1");

        assert!(is_blob_uri("blob:https://x.com/abc"));
        assert!(is_blob_uri("  BLOB:https://x.com/abc"));
        assert!(!is_blob_uri("https://x.com/blob.js"));
    }

    #[test]
    fn only_what_is_in_the_address_is_at_hand() {
        let at_hand = |kind, url: &str| {
            let resource = Resource {
                kind,
                url: url.into(),
                referer: "https://x.com/".into(),
                nonce: String::new(),
                tab_id: None,
                client: None,
            };
            resource.at_hand()
        };
        let script = at_hand(ResourceKind::Script, " data:text/javascript,go()");
        assert_eq!(script, Some(Ok("go()".into())));
        let style = at_hand(ResourceKind::Style, "data:text/css;base64,cHt9");
        assert_eq!(style, Some(Ok("p{}".into())));
        assert_eq!(
            at_hand(ResourceKind::Script, "blob:https://x.com/nobody-knows-it"),
            Some(Err(()))
        );
        assert_eq!(at_hand(ResourceKind::Script, "https://x.com/a.js"), None);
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
