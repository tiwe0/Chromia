//! Iframe support for chromia.
//!
//! Each iframe with `srcdoc` gets its own DOM tree, V8 runtime, and event loop.
//! Communication between parent and child is via serialized postMessage.

use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};
use crate::event_loop::BrowserEventLoop;
use crate::js_runtime::BrowserJsRuntime;
use crate::js_runtime::runtime::BrowserRuntimeOptions;
use crate::js_runtime::webidl::builder::delete_private;
use crate::page_eval::{
    InitialEvalJsonOutcome, PollPromiseJsonOutcome, poll_stashed_promise_json,
    resolve_eval_timeout, run_initial_eval_json,
};
use crate::page_frames::DocUrlGuard;
use crate::page_frames_eval::PENDING_FRAME_EVAL_PROMISE_KEY;
use crate::page_spa::V8ActionGuard;
use std::time::{Duration, Instant};
use tracing;

const CHILD_ASYNC_POLL_WATCHER_GRACE: Duration = Duration::from_millis(100);

/// How long the page waits for the timers and requests of a frame from an
/// address. The frames of a page load one after the other, and most of them are
/// advertisements. What is left goes on when something is done in the frame.
const FIRST_TURN: Duration = Duration::from_millis(150);

/// Run the timers and requests of a new frame. Whatever its scripts do, the
/// frame is there.
async fn settle(event_loop: &mut BrowserEventLoop, limit: Duration) {
    if let Err(error) = event_loop.run_until_idle(limit).await {
        tracing::warn!(%error, "iframe event loop error");
    }
}

/// Info about an iframe found in the DOM.
pub struct IframeInfo {
    pub node_id: NodeId,
    pub srcdoc: Option<String>,
    pub src: Option<String>,
}

/// A child iframe with its own V8 runtime and DOM.
pub struct ChildIframe {
    pub node_id: NodeId,
    /// Live or initial URL of the iframe (`about:srcdoc` or resolved `src`).
    pub url: String,
    /// Raw HTML fetched for this iframe (reused to materialize native
    /// same-origin `v8::Context` realms without duplicate HTTP requests).
    pub(crate) raw_html: Option<String>,
    pub event_loop: BrowserEventLoop,
}

impl ChildIframe {
    /// Create a child iframe from srcdoc HTML, reusing the parent's `client`
    /// so its isolated CookieJar and proxy configuration are preserved on the
    /// thread-local `FETCH_CLIENT`.
    pub async fn from_srcdoc(
        node_id: NodeId,
        html: &str,
        profile: &crate::stealth::StealthProfile,
        client: &crate::net::HttpClient,
    ) -> Result<Self, deno_core::error::AnyError> {
        let mut dom = crate::html_parser::parse_html(html);
        let scripts = crate::script_runner::find_scripts(&mut dom);
        let stylesheet_entries = crate::stylesheet_collector::find_stylesheets(&dom);
        let stylesheets = crate::stylesheet_collector::resolve_inline_only(&stylesheet_entries);

        let runtime = BrowserJsRuntime::try_with_options(
            dom,
            BrowserRuntimeOptions {
                stealth_profile: Some(profile.clone()),
                stylesheets,
                http_client: Some(client.clone()),
                ..Default::default()
            },
        )?;
        let mut event_loop = BrowserEventLoop::new(runtime);

        // Execute scripts in the child's own V8 context. W2.7 — Chrome
        // reports `about:srcdoc` for srcdoc iframe stack frames.
        for (i, script) in scripts.iter().enumerate() {
            if script.src.is_some() {
                continue;
            } // Skip external scripts in srcdoc
            if script.code.trim().is_empty() {
                continue;
            }
            if let Err(e) = event_loop.execute_script_with_name(&script.code, "about:srcdoc") {
                tracing::warn!(script_index = i, error = %e, "iframe script error");
            }
        }

        settle(&mut event_loop, Duration::from_secs(5)).await;

        Ok(Self {
            node_id,
            url: "about:srcdoc".to_string(),
            raw_html: Some(html.to_string()),
            event_loop,
        })
    }

    /// Create a child iframe by fetching src URL via HTTP client.
    pub async fn from_url(
        node_id: NodeId,
        url: &str,
        client: &crate::net::HttpClient,
        stealth_profile: Option<&crate::stealth::StealthProfile>,
    ) -> Result<Self, deno_core::error::AnyError> {
        // CSP `frame-src` enforcement (falls back to child-src then
        // default-src). Real Chrome refuses to navigate iframes whose
        // src violates the parent's CSP, surfacing the same network-
        // error shape we return on op_fetch blocks.
        if let Ok(parsed_url) = url::Url::parse(url)
            && let Err(violated) = crate::js_runtime::extensions::fetch_ext::check_csp(
                crate::net::csp::Directive::FrameSrc,
                &parsed_url,
                None,
                false,
            )
        {
            tracing::debug!(url = %url, directive = %violated, "[csp] refused iframe");
            return Err(deno_core::error::AnyError::msg(format!(
                "iframe blocked by CSP: {}",
                url
            )));
        }

        let resp = client
            .get(url)
            .await
            .map_err(|e| deno_core::error::AnyError::msg(format!("iframe fetch error: {}", e)))?;

        if !resp.ok() {
            return Err(deno_core::error::AnyError::msg(format!(
                "iframe fetch {} returned {}",
                url, resp.status
            )));
        }

        let html = resp.text();
        // Skip if response looks like non-HTML (binary, error page)
        if html.trim().is_empty() {
            let effective_profile = stealth_profile.unwrap_or_else(|| client.profile());
            let mut child = Box::pin(Self::from_srcdoc(
                node_id,
                "<html><body></body></html>",
                effective_profile,
                client,
            ))
            .await?;
            child.url = url.to_string();
            return Ok(child);
        }

        let mut dom = crate::html_parser::parse_html(&html);
        let scripts = crate::script_runner::find_scripts(&mut dom);
        let stylesheet_entries = crate::stylesheet_collector::find_stylesheets(&dom);

        // Fetch external stylesheets
        let mut stylesheets = Vec::new();
        for entry in &stylesheet_entries {
            match entry {
                crate::stylesheet_collector::StylesheetEntry::Inline(css) => {
                    stylesheets.push(css.clone());
                }
                crate::stylesheet_collector::StylesheetEntry::External(href) => {
                    let full_url = if href.starts_with("http") {
                        href.clone()
                    } else if href.starts_with('/') {
                        if let Ok(base) = url::Url::parse(url) {
                            format!(
                                "{}://{}{}",
                                base.scheme(),
                                base.host_str().unwrap_or(""),
                                href
                            )
                        } else {
                            continue;
                        }
                    } else {
                        continue;
                    };
                    if let Ok(resp) = client.get(&full_url).await
                        && resp.ok()
                    {
                        let text = resp.text();
                        if !text.trim_start().starts_with("<!") {
                            stylesheets.push(text);
                        }
                    }
                }
            }
        }

        let mut options = BrowserRuntimeOptions {
            base_url: url::Url::parse(url).ok(),
            stylesheets,
            http_client: Some(client.clone()),
            is_secure_context: crate::page::is_secure_url(url),
            ..Default::default()
        };
        if let Some(profile) = stealth_profile {
            options.stealth_profile = Some(profile.clone());
        }

        let runtime = BrowserJsRuntime::try_with_options(dom, options)?;
        let mut event_loop = BrowserEventLoop::new(runtime);

        let _doc_url = DocUrlGuard::push(url);
        crate::page_spa::set_location(&mut event_loop, url);

        // Execute scripts, fetching external ones
        for (i, script) in scripts.iter().enumerate() {
            let code = if let Some(src) = &script.src {
                let full_url = if src.starts_with("http") {
                    src.clone()
                } else if src.starts_with('/') {
                    if let Ok(base) = url::Url::parse(url) {
                        format!(
                            "{}://{}{}",
                            base.scheme(),
                            base.host_str().unwrap_or(""),
                            src
                        )
                    } else {
                        continue;
                    }
                } else {
                    continue;
                };
                match client.get(&full_url).await {
                    Ok(resp) if resp.ok() => {
                        let text = resp.text();
                        if text.trim_start().starts_with("<!") {
                            continue;
                        }
                        text
                    }
                    _ => continue,
                }
            } else {
                script.code.clone()
            };

            if code.trim().is_empty() {
                continue;
            }
            // W2.7 — name scripts by their actual URL (external src or
            // the iframe document URL for inline). Chrome stack frames
            // are URL-tagged, not anonymous.
            let name = if let Some(src) = &script.src {
                src.clone()
            } else {
                url.to_string()
            };
            if let Err(e) = event_loop.execute_script_with_name(&code, &name) {
                tracing::warn!(script_index = i, error = %e, "iframe script error");
            }
        }

        settle(&mut event_loop, FIRST_TURN).await;

        Ok(Self {
            node_id,
            url: url.to_string(),
            raw_html: Some(html),
            event_loop,
        })
    }

    /// Evaluate JS in the child's V8 context.
    pub fn evaluate(&mut self, js: &str) -> Result<String, deno_core::error::AnyError> {
        self.event_loop.execute_script(js)
    }

    /// Evaluate JS synchronously in the child's V8 context and serialize the
    /// result natively via `v8::json::stringify` (zero JS wrapper strings).
    pub fn evaluate_json(&mut self, js: &str) -> Result<serde_json::Value, String> {
        let _url_guard = DocUrlGuard::push(&self.url);
        match self.event_loop.runtime_mut().with_scope(|scope| {
            let global = scope.get_current_context().global(scope);
            run_initial_eval_json(scope, global, PENDING_FRAME_EVAL_PROMISE_KEY, js, false)
        }) {
            InitialEvalJsonOutcome::Settled(res) => res,
            InitialEvalJsonOutcome::Terminated => Err("evaluate timed out".to_string()),
            InitialEvalJsonOutcome::Pending => {
                Err("unexpected pending Promise in synchronous evaluate_json".to_string())
            }
        }
    }

    /// Evaluate JS inside the child iframe's isolated V8 runtime with optional
    /// Promise awaiting and timeout, serializing the result natively in C++
    /// via `v8::json::stringify`.
    pub async fn evaluate_json_with_options(
        &mut self,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<serde_json::Value, String> {
        let effective_timeout = resolve_eval_timeout(await_promise, timeout);
        let url_guard = DocUrlGuard::push(&self.url);

        let t0 = Instant::now();
        let sync_guard = (!effective_timeout.is_zero()).then(|| {
            V8ActionGuard::new(
                self.event_loop.runtime_mut().isolate_handle(),
                effective_timeout,
            )
        });

        let initial = self.event_loop.runtime_mut().with_scope(|scope| {
            let global = scope.get_current_context().global(scope);
            run_initial_eval_json(
                scope,
                global,
                PENDING_FRAME_EVAL_PROMISE_KEY,
                js,
                await_promise,
            )
        });

        let _sync_fired = sync_guard.is_some_and(V8ActionGuard::finish);
        self.event_loop.runtime_mut().cancel_terminate_execution();
        drop(url_guard);

        match initial {
            InitialEvalJsonOutcome::Settled(res) => return res,
            InitialEvalJsonOutcome::Terminated => {
                return Err(format!(
                    "frame evaluate timed out after {}ms",
                    effective_timeout.as_millis()
                ));
            }
            InitialEvalJsonOutcome::Pending => {}
        }

        let rem0 = effective_timeout.saturating_sub(t0.elapsed());
        let mut async_guard = (!rem0.is_zero()).then(|| {
            V8ActionGuard::new(
                self.event_loop.runtime_mut().isolate_handle(),
                rem0.saturating_add(CHILD_ASYNC_POLL_WATCHER_GRACE),
            )
        });
        let mut settled: Option<Result<serde_json::Value, String>> = None;
        let mut terminated = false;

        loop {
            let rem = effective_timeout.saturating_sub(t0.elapsed());
            if rem.is_zero() || async_guard.as_ref().is_some_and(V8ActionGuard::was_fired) {
                break;
            }
            let tick_t0 = Instant::now();
            let step = Duration::from_millis(50).min(rem);
            let _tick_url = DocUrlGuard::push(&self.url);
            let _ = self.event_loop.run_until_idle(step).await;
            drop(_tick_url);

            match self.event_loop.runtime_mut().with_scope(|scope| {
                poll_stashed_promise_json(scope, PENDING_FRAME_EVAL_PROMISE_KEY)
            }) {
                PollPromiseJsonOutcome::Fulfilled(val) => {
                    settled = Some(Ok(val));
                    break;
                }
                PollPromiseJsonOutcome::Failed(reason) => {
                    settled = Some(Err(reason));
                    break;
                }
                PollPromiseJsonOutcome::Terminated => {
                    terminated = true;
                    break;
                }
                PollPromiseJsonOutcome::Pending => {}
            }

            let tick_elapsed = tick_t0.elapsed();
            let rem_after = effective_timeout.saturating_sub(t0.elapsed());
            if tick_elapsed < Duration::from_millis(15) && !rem_after.is_zero() {
                tokio::time::sleep(
                    Duration::from_millis(15)
                        .saturating_sub(tick_elapsed)
                        .min(rem_after),
                )
                .await;
            } else {
                tokio::task::yield_now().await;
            }
        }

        let async_fired = async_guard.take().is_some_and(V8ActionGuard::finish);
        self.event_loop.runtime_mut().cancel_terminate_execution();

        let final_outcome = self.event_loop.runtime_mut().with_scope(|scope| {
            let outcome = if let Some(res) = settled {
                Some(res)
            } else if terminated || async_fired {
                None
            } else {
                match poll_stashed_promise_json(scope, PENDING_FRAME_EVAL_PROMISE_KEY) {
                    PollPromiseJsonOutcome::Fulfilled(val) => Some(Ok(val)),
                    PollPromiseJsonOutcome::Failed(reason) => Some(Err(reason)),
                    PollPromiseJsonOutcome::Terminated | PollPromiseJsonOutcome::Pending => None,
                }
            };
            let global = scope.get_current_context().global(scope);
            delete_private(scope, global, PENDING_FRAME_EVAL_PROMISE_KEY);
            outcome
        });

        match final_outcome {
            Some(Ok(val)) => Ok(val),
            Some(Err(reason)) => Err(reason),
            None => Err(format!(
                "frame evaluate timed out awaiting Promise after {}ms",
                effective_timeout.as_millis()
            )),
        }
    }

    /// Query the child's DOM for text content of a selector match.
    pub fn query_text(&mut self, selector: &str) -> Option<String> {
        self.evaluate(&format!(
            r#"(() => {{ const el = document.querySelector("{}"); return el ? el.textContent : ""; }})()"#,
            selector.replace('"', "\\\"")
        )).ok().filter(|s| !s.is_empty())
    }

    /// Monotonic creation sequence ID of this iframe's `v8::OwnedIsolate`.
    pub(crate) fn isolate_seq(&self) -> u64 {
        self.event_loop.isolate_seq()
    }
}

/// Drop a list of [`ChildIframe`]s in strict reverse creation order (LIFO).
///
/// Rust's `Vec::clear()` and `Vec::drop()` destroy elements front-to-back
/// (FIFO), which aborts V8 whenever 2 or more child isolates are present.
pub(crate) fn drop_children_lifo(children: &mut Vec<ChildIframe>) {
    while children.pop().is_some() {}
}

/// RAII LIFO-dropping accumulator for [`ChildIframe`]s built across `.await`
/// points. Guarantees strict reverse creation-order destruction if the owning
/// async future is cancelled or returns early with `Err`.
#[derive(Default)]
pub(crate) struct ChildIframeStack {
    inner: Vec<ChildIframe>,
}

impl ChildIframeStack {
    pub(crate) fn new() -> Self {
        Self { inner: Vec::new() }
    }

    pub(crate) fn push(&mut self, child: ChildIframe) {
        self.inner.push(child);
    }

    pub(crate) fn into_vec(mut self) -> Vec<ChildIframe> {
        std::mem::take(&mut self.inner)
    }
}

impl Drop for ChildIframeStack {
    fn drop(&mut self) {
        drop_children_lifo(&mut self.inner);
    }
}

/// Find all `<iframe>` elements in the DOM.
pub fn find_iframes(dom: &Dom) -> Vec<IframeInfo> {
    let mut iframes = Vec::new();
    collect_iframes(dom, NodeId::DOCUMENT, &mut iframes);
    iframes
}

fn collect_iframes(dom: &Dom, node_id: NodeId, iframes: &mut Vec<IframeInfo>) {
    let children = dom.children(node_id);
    for child_id in children {
        if let Some(node) = dom.get(child_id) {
            if let NodeData::Element(elem) = &node.data
                && elem.name.local.eq_ignore_ascii_case("iframe")
            {
                let srcdoc = elem
                    .attrs
                    .iter()
                    .find(|a| a.name.local == "srcdoc")
                    .map(|a| a.value.clone());
                let src = elem
                    .attrs
                    .iter()
                    .find(|a| a.name.local == "src")
                    .map(|a| a.value.clone());
                iframes.push(IframeInfo {
                    node_id: child_id,
                    srcdoc,
                    src,
                });
            }
            collect_iframes(dom, child_id, iframes);
        }
    }
}
