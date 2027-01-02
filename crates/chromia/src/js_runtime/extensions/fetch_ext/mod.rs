mod active_tracker;
pub(crate) mod blocking;
mod request;
mod resource_async;

pub use active_tracker::{
    ActiveFetchGuard, LONG_POLL_EXEMPT_AGE, active_fetch_count, active_resource_count,
    active_short_lived_fetch_count, is_sse_request_headers, track_active_fetch,
    track_active_js_fetch, track_active_resource,
};
pub(crate) use request::{Answer, Failure, Request};
pub use resource_async::{MAX_ASYNC_RESOURCES_PER_PAGE, reset_async_resource_count};
pub(crate) use resource_async::{Resource, ResourceKind};

use crate::js_runtime::state::DomState;
use crate::net::intercept_hooks::{self, HookMeta};
use crate::net::{HttpClient, PolicyDecision, ResourceType};
use deno_core::OpState;
use deno_core::op2;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;
use url::Url;

use crate::net::csp::{Directive, InlineScript};

pub(crate) fn tab_id_from_op_state(state: &OpState) -> Option<String> {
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

/// The HTTP client of a page, in the state of its runtime. All that its scripts ask
/// for goes through this client, with one cookie jar and one proxy. Clones show the
/// same one, also when another takes its place.
#[derive(Clone, Default)]
pub struct FetchState {
    client: Rc<RefCell<Option<HttpClient>>>,
}

impl FetchState {
    pub fn new(client: Option<HttpClient>) -> Self {
        Self {
            client: Rc::new(RefCell::new(client)),
        }
    }

    pub fn client(&self) -> Option<HttpClient> {
        self.client.borrow().clone()
    }

    /// From now on the page uses `client`.
    pub(crate) fn set_client(&self, client: HttpClient) {
        *self.client.borrow_mut() = Some(client);
    }
}

/// What `look` finds in the client of the page or worker with this `state`. If it
/// has none of its own, it uses that of its thread.
pub(crate) fn with_client_of<T>(state: &OpState, look: impl FnOnce(&HttpClient) -> T) -> Option<T> {
    if let Some(fetch) = state.try_borrow::<FetchState>()
        && let Some(client) = &*fetch.client.borrow()
    {
        return Some(look(client));
    }
    with_fetch_client(look)
}

/// The client of the page or worker with this `state`.
pub(crate) fn client_of(state: &OpState) -> Option<HttpClient> {
    with_client_of(state, HttpClient::clone)
}

// Per-thread fetch client, for runtimes that have none of their own and for what
// has no runtime at hand. Initialized from the stealth profile when a
// Page is constructed. Thread-local (not process-global) so concurrent
// `ParallelPager` workers don't clobber each other's HttpClient + cookie
// jar — each worker owns its own V8 isolate on a dedicated OS thread,
// and that's the natural scope for the fetch state too. Before this was
// a `OnceLock<HttpClient>`, two parallel workers caused the SECOND
// worker's JS `fetch()` to go through the FIRST worker's HttpClient
// (with the first site's cookies), which silently corrupted XHR-driven
// SPA hydration on yandex / reddit / amazon / zara / yandex-ru / etc.
thread_local! {
    static FETCH_CLIENT: RefCell<Option<HttpClient>> = const { RefCell::new(None) };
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

/// Whether the policy of the page lets `script` run. The page hears of it if not.
pub(crate) fn is_inline_script_allowed(script: InlineScript) -> bool {
    let is_allowed = ACTIVE_CSP.with(|active| {
        let active = active.borrow();
        let mut active = active.iter().filter(|active| active.enforce);
        active.all(|active| active.policy.allows_inline(script))
    });
    if !is_allowed {
        let directive = Directive::ScriptSrcElem.as_str();
        push_csp_violation(CspViolation {
            blocked_uri: "inline".to_string(),
            effective_directive: directive.to_string(),
            violated_directive: directive.to_string(),
            disposition: "enforce".to_string(),
        });
    }
    is_allowed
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

/// Set the shared fetch client to an existing HttpClient.
/// Used by Page::navigate_with_init to share cookies between the
/// navigation client and the JS fetch() calls. Thread-local so each
/// ParallelPager worker thread has its own slot.
pub fn set_fetch_client(client: HttpClient) {
    FETCH_CLIENT.with(|c| *c.borrow_mut() = Some(client));
}

/// Clone of the shared fetch client, if one has been installed.
pub fn fetch_client() -> Option<HttpClient> {
    FETCH_CLIENT.with(|c| c.borrow().clone())
}

/// What `look` finds in the client of this thread, if there is one.
pub(crate) fn with_fetch_client<T>(look: impl FnOnce(&HttpClient) -> T) -> Option<T> {
    FETCH_CLIENT.with_borrow(|client| client.as_ref().map(look))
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
    // that of the page. Reason: the V8 op runs on the main tokio runtime's
    // thread (synchronous from JS's perspective). It then std::thread::spawn
    // a new tokio runtime to do the await. If we used the page's
    // client, its pooled HTTP/2 connections — whose reader/writer
    // tasks live on the MAIN runtime — would deadlock because the main
    // runtime is blocked waiting for this op to return. A fresh client
    // with its own connection pool fully owned by the spawned runtime
    // sidesteps the deadlock. We DO read the profile from the page's client
    // so cookies + stealth settings are consistent.
    let main_client = client_of(state);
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
            HttpClient::new(&p)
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
    let address = url.clone();
    let result = blocking::wait_for(Duration::from_secs(30), async move || {
        let meta = HookMeta {
            resource_type: Some(ResourceType::Script),
            tab_id: tab_id.as_deref(),
            skip_policy: true,
            skip_capture: false,
            skip_download_capture: true,
        };
        let answer = client.get_with_headers_meta(&address, &extra_headers, meta);
        match answer.await {
            Ok(resp) => resp.text(),
            Err(error) => {
                tracing::debug!(url = %address, %error, "[op_net_fetch_sync] failed fetch");
                String::new()
            }
        }
    })
    .unwrap_or_default();

    tracing::debug!(bytes = result.len(), url = %url, "[op_net_fetch_sync] fetched");
    result
}

deno_core::extension!(
    fetch_extension,
    ops = [op_net_fetch_sync, op_drain_csp_violations],
);
