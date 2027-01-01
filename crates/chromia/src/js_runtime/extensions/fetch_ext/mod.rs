mod active_tracker;
mod resource_async;
mod sync_xhr;

pub use active_tracker::{
    ActiveFetchGuard, LONG_POLL_EXEMPT_AGE, active_fetch_count, active_resource_count,
    active_short_lived_fetch_count, is_sse_request_headers, track_active_fetch,
    track_active_js_fetch, track_active_resource,
};
pub use resource_async::{
    MAX_ASYNC_RESOURCES_PER_PAGE, ResourceFetchResult, op_fetch_resource_async,
    reset_async_resource_count,
};
pub use sync_xhr::op_net_xhr_sync;

use crate::js_runtime::state::DomState;
use crate::net::intercept_hooks::{self, HookMeta};
use crate::net::{PolicyDecision, ResourceType};
use deno_core::OpState;
use deno_core::op2;
use serde::Serialize;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use url::Url;

pub(super) fn tab_id_from_op_state(state: &OpState) -> Option<String> {
    state
        .try_borrow::<crate::tab_context::TabContextBinding>()
        .map(|b| b.tab_id.clone())
}

/// Per-page sync-fetch chain ceiling. Without this, sites like
/// delta.com and taobao.com cascade nested document.write(<script src>)
/// + setTimeout-driven JSONP polls indefinitely, holding the V8 worker
/// thread for minutes and starving tokio of yield points.
///
/// 30 is comfortable: typical challenge/handshake script chains fit in
/// <10 sync fetches, leaving headroom for legitimate inline scripts.
const MAX_SYNC_FETCH_PER_PAGE: usize = 30;
thread_local! {
    static SYNC_FETCH_COUNT: Cell<usize> = const { Cell::new(0) };
}

/// Reset the per-page sync-fetch and async-resource counters. Called by
/// `Page::navigate_with_init` at the start of each navigation iteration.
pub fn reset_sync_fetch_count() {
    SYNC_FETCH_COUNT.with(|c| c.set(0));
    resource_async::reset_async_resource_count();
}

pub fn record_resource_timing(state: &mut OpState, timings: crate::net::TimingStats) {
    if let Some(dom_state) = state.try_borrow_mut::<DomState>() {
        dom_state.resource_timings.push(timings);
    }
}

/// HTTP client state stored in OpState.
pub struct FetchState {
    pub client: Option<crate::net::HttpClient>,
}

impl FetchState {
    pub fn new(client: Option<crate::net::HttpClient>) -> Self {
        Self { client }
    }

    pub fn with_profile(profile: &crate::stealth::StealthProfile) -> Self {
        Self {
            client: crate::net::HttpClient::new(profile).ok(),
        }
    }
}

// Per-thread fetch client, initialized from the stealth profile when a
// Page is constructed. Thread-local (not process-global) so concurrent
// `ParallelPager` workers don't clobber each other's HttpClient + cookie
// jar — each worker owns its own V8 isolate on a dedicated OS thread,
// and that's the natural scope for the fetch state too. Before this was
// a `OnceLock<HttpClient>`, two parallel workers caused the SECOND
// worker's JS `fetch()` to go through the FIRST worker's HttpClient
// (with the first site's cookies), which silently corrupted XHR-driven
// SPA hydration on yandex / reddit / amazon / zara / yandex-ru / etc.
thread_local! {
    static FETCH_CLIENT: RefCell<Option<crate::net::HttpClient>> = const { RefCell::new(None) };
}

// Per-thread active CSP policy + origin. Same thread-local rationale as
// FETCH_CLIENT: concurrent parallel workers were overwriting each other,
// so worker B's fetches were enforced against worker A's policy.
thread_local! {
    static ACTIVE_CSP: RefCell<Option<ActiveCsp>> = const { RefCell::new(None) };
}

#[derive(Clone)]
struct ActiveCsp {
    policy: std::sync::Arc<crate::net::csp::PolicySet>,
    origin: Url,
    enforce: bool,
}

/// Install a CSP policy + origin for the current navigation. `enforce`
/// is wired from `profile.enforce_csp` and the `CHROMIA_CSP_BYPASS=1`
/// escape hatch. Called by `Page::navigate_with_init` after parsing
/// the response headers + meta tags.
///
/// Drains the violation queue at install time — violations from the
/// previous document are no longer relevant once a new navigation
/// installs its own policy. Real Chrome resets the violation list per
/// top-level navigation; this matches that behaviour.
pub fn set_csp_policy(
    policy: std::sync::Arc<crate::net::csp::PolicySet>,
    origin: Url,
    enforce: bool,
) {
    CSP_VIOLATIONS.with(|q| q.borrow_mut().clear());
    ACTIVE_CSP.with(|c| {
        *c.borrow_mut() = Some(ActiveCsp {
            policy,
            origin,
            enforce,
        });
    });
}

/// Clear any active CSP. Called between top-level navigations so a
/// strict policy from site A doesn't leak into site B. Also drains
/// any queued violations — they belong to the previous document.
pub fn clear_csp_policy() {
    CSP_VIOLATIONS.with(|q| q.borrow_mut().clear());
    ACTIVE_CSP.with(|c| *c.borrow_mut() = None);
}

/// Returns `Err(blocked_directive)` when the active policy denies the
/// fetch; `Ok(())` when allowed (no policy installed, or matched).
/// On block, pushes a record onto the per-runtime violation queue so
/// JS can later dispatch `securitypolicyviolation` events for each.
pub fn check_csp(
    directive: crate::net::csp::Directive,
    url: &Url,
    nonce: Option<&str>,
    parser_inserted: bool,
) -> Result<(), &'static str> {
    let decision = ACTIVE_CSP.with(|c| {
        let guard = c.borrow();
        let active = guard.as_ref()?;
        if !active.enforce {
            return None;
        }
        let ctx = crate::net::csp::CheckCtx {
            directive,
            url,
            page_origin: &active.origin,
            nonce,
            parser_inserted,
        };
        Some(active.policy.allows(&ctx))
    });
    let Some(decision) = decision else {
        return Ok(());
    };
    if decision.allowed {
        Ok(())
    } else {
        let dir_name = decision.matched_directive.as_str();
        push_csp_violation(CspViolation {
            blocked_uri: url.as_str().to_string(),
            effective_directive: dir_name.to_string(),
            violated_directive: dir_name.to_string(),
            disposition: "enforce".to_string(),
        });
        Err(dir_name)
    }
}

// ---------------------------------------------------------------------
// Violation queue — the gates push, JS drains via `op_drain_csp_violations`
// and dispatches `securitypolicyviolation` events. We keep the queue
// process-global next to ACTIVE_CSP because the gates run from
// non-op call sites (page.rs build_page_with_scripts) where there's no
// OpState handle.
// ---------------------------------------------------------------------

#[derive(Clone, serde::Serialize)]
pub struct CspViolation {
    #[serde(rename = "blockedURI")]
    pub blocked_uri: String,
    #[serde(rename = "effectiveDirective")]
    pub effective_directive: String,
    #[serde(rename = "violatedDirective")]
    pub violated_directive: String,
    pub disposition: String,
}

thread_local! {
    static CSP_VIOLATIONS: RefCell<Vec<CspViolation>> = const { RefCell::new(Vec::new()) };
}

fn push_csp_violation(v: CspViolation) {
    CSP_VIOLATIONS.with(|q| {
        let mut q = q.borrow_mut();
        // Cap queue at 256 to avoid unbounded growth on pathological
        // scripts that retry blocked fetches in a loop.
        if q.len() < 256 {
            q.push(v);
        }
    });
}

/// Drain all queued CSP violation records for the current V8 isolate thread.
pub fn drain_csp_violations() -> Vec<CspViolation> {
    CSP_VIOLATIONS.with(|q| std::mem::take(&mut *q.borrow_mut()))
}

/// JS-callable drain. Returns the queue contents and clears it.
/// Caller iterates and dispatches one `securitypolicyviolation` event
/// per item on `document` and `window`.
#[op2]
#[serde]
pub fn op_drain_csp_violations() -> Vec<CspViolation> {
    drain_csp_violations()
}

/// Initialize the shared fetch client from a profile.
/// Call this once during runtime setup.
pub fn init_fetch_client(profile: &crate::stealth::StealthProfile) {
    if let Ok(client) = crate::net::HttpClient::new(profile) {
        FETCH_CLIENT.with(|c| *c.borrow_mut() = Some(client));
    }
}

/// Set the shared fetch client to an existing HttpClient.
/// Used by Page::navigate_with_init to share cookies between the
/// navigation client and the JS fetch() calls. Thread-local so each
/// ParallelPager worker thread has its own slot.
pub fn set_fetch_client(client: crate::net::HttpClient) {
    FETCH_CLIENT.with(|c| *c.borrow_mut() = Some(client));
}

/// Clone of the shared fetch client, if one has been installed.
/// Used by the worker `importScripts` synchronous fetch path in
/// `worker_ext::op_worker_sync_fetch`.
pub fn fetch_client() -> Option<crate::net::HttpClient> {
    FETCH_CLIENT.with(|c| c.borrow().clone())
}

/// What `look` finds in the client of this thread, if there is one.
pub(crate) fn with_fetch_client<T>(look: impl FnOnce(&crate::net::HttpClient) -> T) -> Option<T> {
    FETCH_CLIENT.with_borrow(|client| client.as_ref().map(look))
}

#[derive(Serialize)]
pub struct FetchResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: HashMap<String, String>,
    pub body: String,
    pub url: String,
    pub ok: bool,
}

/// Async fetch op. Uses the profile-configured client (with proxy, TLS
/// emulation, cookies) when available, falling back to a default Chrome 130.
///
/// The JS side sends the body as a base64 string in the `body` parameter to
/// preserve binary data (some challenge scripts POST
/// `application/octet-stream` with a raw byte payload). The first character
/// of `body` is a marker: 's' for plain UTF-8 string bodies, 'b' for
/// base64-encoded binary bodies. This keeps the op signature stable as a
/// `#[string]` while supporting binary POSTs.
// Use `async(deferred)`, not `async(lazy)`: `lazy` never eager-polls the
// future, so the JS promise only settles a full event-loop turn later. That
// extra turn shifts the observable timing of `fetch()` relative to real
// Chrome — pages that self-schedule work and measure `performance.now()`
// deltas see a different async-settle cadence. `deferred` eager-polls the
// future while staying off the synchronous fast path, matching Chrome's
// settle timing.
#[op2(async(deferred))]
#[serde]
pub async fn op_fetch(
    state: Rc<RefCell<OpState>>,
    #[string] url: String,
    #[string] method: String,
    #[serde] headers: HashMap<String, String>,
    #[string] body: String,
) -> Result<FetchResponse, deno_error::JsErrorBox> {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::OpFetch);
    let tab_id = tab_id_from_op_state(&state.borrow());
    // CSP `connect-src` enforcement — `window.fetch()` and XHR both
    // route through this op. Real Chrome blocks fetches that violate
    // the active policy by returning a 0-status, opaque, network-error
    // response. We mirror that shape so JS code's
    // `try { await fetch(...) } catch (e) { ... }` path fires the same
    // way it would in Chrome.
    let csp_url = Url::parse(&url).ok().or_else(|| {
        crate::script_runner::is_data_uri(&url)
            .then(|| Url::parse("data:,").ok())
            .flatten()
    });
    if let Some(parsed) = csp_url.as_ref()
        && let Err(violated) =
            check_csp(crate::net::csp::Directive::ConnectSrc, parsed, None, false)
    {
        tracing::debug!(url = %url, directive = %violated, "[csp] refused connect");
        return Ok(FetchResponse {
            status: 0,
            status_text: "".to_string(),
            headers: HashMap::new(),
            body: String::new(),
            url: url.clone(),
            ok: false,
        });
    }

    // Inline `data:` URI resolution (zero HTTP requests; enforces pre-allocation
    // size cap via `script_runner::decode_data_uri`).
    if crate::script_runner::is_data_uri(&url) {
        let Some(decoded) = crate::script_runner::decode_data_uri(&url) else {
            return Err(deno_error::JsErrorBox::generic(format!(
                "Failed to fetch: invalid or oversized data: URL '{url}'"
            )));
        };
        let mut resp_headers = HashMap::new();
        resp_headers.insert("content-type".to_string(), decoded.content_type);
        return Ok(FetchResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: resp_headers,
            body: decoded.body,
            url,
            ok: true,
        });
    }

    // Reject non-HTTP(S) schemes and mis-joined special-scheme paths before
    // hitting the network client (`blob:` is already short-circuited in JS).
    let Some(url) = crate::script_runner::resolve_http_url("", &url) else {
        return Err(deno_error::JsErrorBox::generic(format!(
            "Failed to fetch: unsupported or malformed URL '{url}'"
        )));
    };

    // Resource blocker — short-circuit ad/tracker requests before TLS+JS.
    // Empty source_url is OK; the JS layer doesn't currently pass the page
    // origin here, but adblock's first-party rules degrade gracefully.
    let request_type = crate::net::blocker::classify_request_type(
        &url,
        headers.get("x-chromia-request-type").map(|s| s.as_str()),
    );
    if crate::net::blocker::should_block(&url, "", request_type) {
        return Ok(FetchResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: HashMap::new(),
            body: String::new(),
            url: url.clone(),
            ok: true,
        });
    }

    // Clone the thread-local client out so we don't hold the RefCell borrow
    // across awaits below. Each ParallelPager worker has its own slot.
    let installed_client = FETCH_CLIENT.with(|c| c.borrow().clone());
    let default_client;
    let client = match installed_client.as_ref() {
        Some(c) => c,
        None => {
            let profile = crate::stealth::chrome_160_linux();
            default_client = crate::net::HttpClient::new(&profile)
                .map_err(|e| deno_error::JsErrorBox::generic(e.to_string()))?;
            &default_client
        }
    };

    // Pull JS-provided headers. JS may pass "x-chromia-origin" as a pseudo
    // header carrying the page's origin; strip it here and forward as the
    // origin context so the net layer can compute sec-fetch-site correctly.
    let mut extra_headers: Vec<(String, String)> = Vec::with_capacity(headers.len());
    let mut origin: Option<String> = None;
    let mut req_type_hint: Option<String> = None;
    for (k, v) in headers.into_iter() {
        let lk = k.to_ascii_lowercase();
        if lk == "x-chromia-origin" {
            origin = Some(v);
            continue;
        }
        if lk == "x-chromia-request-type" {
            req_type_hint = Some(v);
            continue;
        }
        extra_headers.push((lk, v));
    }
    let res_type = req_type_hint
        .as_deref()
        .and_then(ResourceType::from_hint)
        .unwrap_or(ResourceType::Fetch);

    // Decode the body marker. Legacy callers that don't set a marker send
    // plain UTF-8 strings; we treat those as 's' by default.
    let body_bytes: Vec<u8> = if let Some(rest) = body.strip_prefix("b:") {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(rest.as_bytes())
            .unwrap_or_default()
    } else if let Some(rest) = body.strip_prefix("s:") {
        rest.as_bytes().to_vec()
    } else {
        body.as_bytes().to_vec()
    };

    let method_upper = method.to_uppercase();
    let has_body = matches!(method_upper.as_str(), "POST" | "PUT" | "PATCH")
        || (!body_bytes.is_empty() && !matches!(method_upper.as_str(), "GET" | "HEAD"));
    let body_opt = has_body.then_some(body_bytes.as_slice());

    match intercept_hooks::check_policy(client, &method_upper, &url, res_type) {
        PolicyDecision::Block => {
            return Err(deno_error::JsErrorBox::generic(
                "Failed to fetch: blocked by network policy",
            ));
        }
        PolicyDecision::Mock(payload) => {
            let mock_resp = intercept_hooks::response_from_mock(&url, payload);
            intercept_hooks::record_mock_capture(
                client,
                tab_id.as_deref(),
                &method_upper,
                &url,
                Some(&extra_headers),
                body_opt,
                &mock_resp,
            );
            return Ok(FetchResponse {
                ok: mock_resp.ok(),
                status: mock_resp.status,
                status_text: mock_resp.status_text.clone(),
                headers: mock_resp.headers.clone(),
                body: mock_resp.text(),
                url: mock_resp.url,
            });
        }
        PolicyDecision::Allow => {}
    }

    // Apply a 30-second hard timeout so hanging connections (e.g. a server
    // that black-holes requests it dislikes) don't hold the V8 event loop
    // open indefinitely. SSE (`Accept: text/event-stream`) and long-poll
    // fetches open ≥ LONG_POLL_EXEMPT_AGE do not deadlock `networkidle`.
    let _active_fetch_guard = track_active_js_fetch(is_sse_request_headers(&extra_headers));
    let fetch_timeout = std::time::Duration::from_secs(30);
    let resp_result = tokio::time::timeout(
        fetch_timeout,
        client.send_fetch_with_meta(
            &method_upper,
            &url,
            body_opt,
            &extra_headers,
            origin.as_deref(),
            HookMeta {
                resource_type: Some(res_type),
                tab_id: tab_id.as_deref(),
                skip_policy: true,
                skip_capture: false,
                skip_download_capture: true,
            },
        ),
    )
    .await;
    let resp = match resp_result {
        Ok(r) => r,
        Err(_) => {
            return Err(deno_error::JsErrorBox::generic(format!(
                "fetch timeout after {}s: {}",
                fetch_timeout.as_secs(),
                url
            )));
        }
    };

    let resp = match resp {
        Ok(r) => r,
        Err(e) => return Err(deno_error::JsErrorBox::generic(e.to_string())),
    };

    let ok = resp.ok();
    let body_text = resp.text();

    let final_resp = FetchResponse {
        status: resp.status,
        status_text: resp.status_text.clone(),
        headers: resp.headers.clone(),
        body: body_text,
        url: resp.url.clone(),
        ok,
    };

    // record_resource_timing is sync (uses try_borrow_mut), so it's safe to call here.
    // However, op_fetch is an async op; we need access to OpState.
    // In deno_core 0.311, op2(async(lazy)) can't easily borrow &mut OpState from its future.
    // Instead, we use the process-global DomState if accessible, or we'll just return it.
    // For now, let's keep it simple: we need to find where the OpState is for this isolate.

    Ok(final_resp)
}

/// Get the JS-visible (`!http_only`) cookie string for a URL from the active
/// HTTP client's cookie jar. Returns `"name=value; name2=value2"` — the format
/// `document.cookie` expects, without leaking `HttpOnly` credentials to JS.
#[op2(async(lazy), fast)]
#[string]
pub async fn op_cookie_get(#[string] url: String) -> String {
    let Some(client) = FETCH_CLIENT.with(|c| c.borrow().clone()) else {
        return String::new();
    };
    let Ok(parsed) = Url::parse(&url) else {
        return String::new();
    };
    let cookies_arc = client.cookies();
    let jar = cookies_arc.lock().await;
    jar.js_cookies_for(&parsed).unwrap_or_default()
}

/// Set a cookie via a raw "name=value; path=/; ..." string, scoped to the URL's origin.
#[op2(async(lazy), fast)]
pub async fn op_cookie_set(#[string] url: String, #[string] cookie: String) {
    let Some(client) = FETCH_CLIENT.with(|c| c.borrow().clone()) else {
        return;
    };
    let Ok(parsed) = Url::parse(&url) else { return };
    client.set_cookie_str(&parsed, &cookie).await;
}

/// Synchronous `document.cookie` write.
/// The async `op_cookie_set` was called fire-and-forget by the
/// `document.cookie` setter, so a write issued in the last microtasks before
/// `location.reload()` (e.g. a challenge token) was torn down before
/// its future ran — the jar stayed empty and the reload re-fetched the stub.
/// This sync op persists immediately via `try_lock` (the jar is never held
/// across an await during synchronous JS execution); under genuine contention
/// it falls back to spawning the async write so nothing is lost.
#[op2(fast)]
pub fn op_cookie_set_sync(#[string] url: String, #[string] cookie: String) {
    let Some(client) = FETCH_CLIENT.with(|c| c.borrow().clone()) else {
        tracing::debug!("op_cookie_set_sync: no FETCH_CLIENT");
        return;
    };
    let Ok(parsed) = Url::parse(&url) else {
        tracing::debug!(url = %url, "op_cookie_set_sync: bad url");
        return;
    };
    let synced = client.set_cookie_str_sync(&parsed, &cookie);
    // Only mirror into the process-wide shared-session jar when the active
    // client is NOT isolated; isolated instances must never leak JS cookies
    // across environments into `shared_session()`.
    let shared_synced = if !client.is_isolated() {
        crate::net::set_shared_cookie_sync(&parsed, &cookie)
    } else {
        false
    };
    if std::env::var("CHROMIA_COOKIE_TRACE").is_ok() {
        let for_url = if !client.is_isolated() {
            crate::net::shared_session()
                .cookies
                .try_lock()
                .ok()
                .and_then(|j| j.cookies_for(&parsed))
                .unwrap_or_default()
        } else {
            String::new()
        };
        eprintln!(
            "[cookie-set-sync] url={url} isolated={} synced={synced} shared={shared_synced} shared_for_url='{}' cookie={}",
            client.is_isolated(),
            for_url.chars().take(60).collect::<String>(),
            cookie.chars().take(50).collect::<String>()
        );
    }
    if !synced {
        // Rare contention path: don't lose the write — defer to the async op.
        tokio::task::spawn(async move {
            client.set_cookie_str(&parsed, &cookie).await;
        });
    }
}

/// Synchronous fetch op. Blocks the V8 thread until the request completes.
/// Used by document.write and appendChild(script) when synchronous execution
/// is required.
#[op2]
#[string]
pub fn op_net_fetch_sync(
    state: &mut OpState,
    #[string] url: String,
    #[string] referer: String,
) -> String {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::OpNetFetchSync);
    let tab_id = tab_id_from_op_state(state);
    // Decode inline `data:` scripts directly without consuming the per-page
    // sync-fetch budget or spawning an HTTP thread, while enforcing CSP
    // (`script-src-elem`, `parser_inserted = false`).
    if crate::script_runner::is_data_uri(&url) {
        return match crate::script_runner::resolve_data_script_with_csp(&url, None, false) {
            crate::script_runner::DataScriptResolution::Decoded(code) => code,
            crate::script_runner::DataScriptResolution::BlockedByCsp(violated) => {
                tracing::debug!(url = %url, directive = %violated, "[csp] refused data script (sync-fetch)");
                String::new()
            }
            crate::script_runner::DataScriptResolution::Rejected
            | crate::script_runner::DataScriptResolution::NotDataUri => String::new(),
        };
    }

    // Reject non-HTTP(S) schemes and mis-joined special-scheme paths before
    // hitting `MAX_SYNC_FETCH_PER_PAGE` or spawning a network thread.
    let Some(url) = crate::script_runner::resolve_http_url(&referer, &url) else {
        tracing::debug!(
            url = %url,
            referer = %referer,
            "[op_net_fetch_sync] rejected non-HTTP(S) or special-scheme URL"
        );
        return String::new();
    };

    // CSP `script-src-elem` enforcement. Sync-fetch is the path
    // `document.write('<script src=...>')` and dynamic
    // `appendChild(script)` use. Real Chrome enforces CSP on these
    // identically to parser-injected scripts. Without a nonce on the
    // dynamically-inserted script (we don't track them today), under
    // strict-dynamic this fetch will block.
    if let Ok(parsed) = Url::parse(&url)
        && let Err(violated) = check_csp(
            crate::net::csp::Directive::ScriptSrcElem,
            &parsed,
            None,
            false,
        )
    {
        tracing::debug!(url = %url, directive = %violated, "[csp] refused script (sync-fetch)");
        return String::new();
    }

    // Resource blocker — return empty body for ad/tracker URLs without
    // doing any HTTP work. Tracker JS that loads via <script src=…>
    // (gtm.js, gpt.js, doubleclick) is the dominant time sink on
    // news/store sites; blocking these saves 1-3 s per site on average.
    if crate::net::blocker::should_block(
        &url,
        &referer,
        crate::net::blocker::classify_request_type(&url, Some("script")),
    ) {
        return String::new();
    }

    // Per-page chain ceiling — see MAX_SYNC_FETCH_PER_PAGE.
    let n = SYNC_FETCH_COUNT.with(|c| {
        let v = c.get();
        c.set(v + 1);
        v
    });
    if n >= MAX_SYNC_FETCH_PER_PAGE {
        tracing::debug!(limit = MAX_SYNC_FETCH_PER_PAGE, url = %url, "[op_net_fetch_sync] chain limit exceeded");
        return String::new();
    }

    tracing::debug!("[op_net_fetch_sync] fetching {}", url);

    // 1. Get a client instance.
    //
    // NOTE: we deliberately build a FRESH client here rather than reuse
    // FETCH_CLIENT. Reason: the V8 op runs on the main tokio runtime's
    // thread (synchronous from JS's perspective). It then std::thread::spawn
    // a new tokio runtime to do the await. If we used the shared
    // FETCH_CLIENT, its pooled HTTP/2 connections — whose reader/writer
    // tasks live on the MAIN runtime — would deadlock because the main
    // runtime is blocked waiting for this op to return. A fresh client
    // with its own connection pool fully owned by the spawned runtime
    // sidesteps the deadlock. We DO read the profile from FETCH_CLIENT
    // so cookies + stealth settings are consistent.
    let main_client = FETCH_CLIENT.with(|c| c.borrow().clone());
    if let Some(main) = main_client.as_ref() {
        match intercept_hooks::check_policy(main, "GET", &url, ResourceType::Script) {
            PolicyDecision::Block => return String::new(),
            PolicyDecision::Mock(payload) => {
                let mock_resp = intercept_hooks::response_from_mock(&url, payload);
                intercept_hooks::record_mock_capture(
                    main,
                    tab_id.as_deref(),
                    "GET",
                    &url,
                    None,
                    None,
                    &mock_resp,
                );
                return mock_resp.text();
            }
            PolicyDecision::Allow => {}
        }
    }
    let client_res = match main_client.as_ref() {
        Some(main) => main.clone_with_fresh_pool(),
        None => {
            let p = crate::stealth::presets::chrome_160_ru();
            crate::net::HttpClient::new(&p)
        }
    };
    let client = match client_res {
        Ok(c) => c,
        Err(_) => return String::new(),
    };

    // 2. Build browser-native headers for a script fetch
    let mut extra_headers = vec![
        ("referer".to_string(), referer.clone()),
        ("sec-fetch-dest".to_string(), "script".to_string()),
        ("sec-fetch-mode".to_string(), "no-cors".to_string()),
        ("sec-fetch-site".to_string(), "same-origin".to_string()),
    ];
    if let Ok(parsed) = Url::parse(&referer)
        && let Some(origin) = parsed.origin().ascii_serialization().into()
    {
        extra_headers.push(("origin".to_string(), origin));
    }

    let _active_fetch_guard = track_active_resource();
    let url_clone = url.clone();
    let result = std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                tracing::debug!(error = %e, "[op_net_fetch_sync] runtime build error");
                return String::new();
            }
        };
        rt.block_on(async move {
            match tokio::time::timeout(
                std::time::Duration::from_secs(30),
                client.get_with_headers_meta(
                    &url_clone,
                    &extra_headers,
                    HookMeta {
                        resource_type: Some(ResourceType::Script),
                        tab_id: tab_id.as_deref(),
                        skip_policy: true,
                        skip_capture: false,
                        skip_download_capture: true,
                    },
                ),
            )
            .await
            {
                Ok(Ok(resp)) => {
                    let body = resp.text();
                    if body.is_empty() {
                        tracing::debug!(url = %url_clone, status = resp.status, "[op_net_fetch_sync] empty body");
                    }
                    body
                }
                Ok(Err(e)) => {
                    tracing::debug!(url = %url_clone, error = %e, "[op_net_fetch_sync] failed fetch");
                    String::new()
                }
                Err(_) => {
                    tracing::debug!(url = %url_clone, "[op_net_fetch_sync] timeout fetching");
                    String::new()
                }
            }
        })
    })
    .join()
    .unwrap_or_default();

    tracing::debug!(bytes = result.len(), url = %url, "[op_net_fetch_sync] fetched");
    result
}

deno_core::extension!(
    fetch_extension,
    ops = [
        op_fetch,
        op_fetch_resource_async,
        op_cookie_get,
        op_cookie_set,
        op_cookie_set_sync,
        op_net_fetch_sync,
        op_net_xhr_sync,
        op_drain_csp_violations
    ],
);
