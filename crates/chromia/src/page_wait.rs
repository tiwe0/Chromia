//! Waiting for a page, or for one of its frames, to be as the caller wants it.

use std::time::{Duration, Instant};

use deno_core::v8;

use crate::js_runtime::extensions::fetch_ext;
use crate::js_runtime::internal_state;
use crate::js_runtime::webidl::dom::iframe_realm::frame_bridge::with_same_origin_chain;
use crate::page::Page;
use crate::page_frames::{DocUrlGuard, FrameError, ResolvedFrame};
use crate::page_frames_actions::{validate_selector, validate_timeout_ms};
use crate::page_interact::{DEFAULT_WAIT_FOR_TIMEOUT_MS, WaitForOptions, WaitForResult};
use crate::page_spa::SpaWaitOptions;
use crate::stealth::humanize::actions::{self, ActionError};

/// What a caller waits for.
pub(crate) struct Conditions<'a> {
    selector: Option<&'a str>,
    function: Option<&'a str>,
    /// For how long the network has to be quiet.
    quiet: Option<Duration>,
    /// As many requests of scripts do not count.
    max_requests: usize,
    quiet_since: Option<Instant>,
    /// Which of the three the last check has found: the element, the function
    /// and the quiet network.
    found: [bool; 3],
}

impl<'a> Conditions<'a> {
    pub(crate) fn after_navigation(options: &'a SpaWaitOptions) -> Self {
        Self {
            selector: options.wait_for_selector.as_deref(),
            function: options.wait_for_function.as_deref(),
            quiet: options.wait_for_network_idle_ms.map(Duration::from_millis),
            max_requests: options.network_idle_max_inflight.unwrap_or(0),
            quiet_since: None,
            found: [false; 3],
        }
    }

    fn of(options: &'a WaitForOptions) -> Result<Self, FrameError> {
        let invalid = |message: &str| Err(FrameError::InvalidOptions(message.to_string()));
        let selector = options.selector.as_deref();
        let selector = selector.map(validate_selector).transpose()?;
        let function = options.function.as_deref();
        if function.is_some_and(|function| function.trim().is_empty()) {
            return invalid("function must be non-empty");
        }
        if options.network_idle_ms == Some(0) {
            return invalid("network_idle_ms must be greater than 0");
        }
        if selector.is_none() && function.is_none() && options.network_idle_ms.is_none() {
            return invalid("at least one of selector, function, or network_idle_ms must be set");
        }
        Ok(Self {
            selector,
            function,
            quiet: options.network_idle_ms.map(Duration::from_millis),
            max_requests: options.network_idle_max_inflight.unwrap_or(0),
            quiet_since: None,
            found: [false; 3],
        })
    }

    /// The names of the conditions, of those that the last check has `found` or
    /// not found.
    pub(crate) fn names(&self, found: bool) -> Vec<String> {
        let selector = self
            .selector
            .map(|selector| format!("selector '{selector}'"));
        let function = self.function.map(|_| "function".to_string());
        let quiet = self.quiet.map(|quiet| quiet.as_millis());
        let quiet = quiet.map(|quiet| format!("network_idle({quiet}ms)"));
        let names = [selector, function, quiet].into_iter().zip(self.found);
        let names = names.filter(|&(_, is_found)| is_found == found);
        names.filter_map(|(name, _)| name).collect()
    }

    /// Look at the page or the frame that `scope` is in. `None` if something is
    /// missing.
    pub(crate) fn check(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<Result<(), ActionError>> {
        let has_work = fetch_ext::active_resource_count() > 0
            || internal_state::pending_scripts(scope) > 0
            || fetch_ext::active_short_lived_fetch_count(fetch_ext::LONG_POLL_EXEMPT_AGE)
                > self.max_requests;
        if has_work {
            self.quiet_since = None;
        } else {
            self.quiet_since.get_or_insert_with(Instant::now);
        }
        let quiet_for = self.quiet_since.map(|since| since.elapsed());

        let element = self.selector.map(|s| actions::query_selector(scope, s));
        let has_element = match element {
            None | Some(Ok(_)) => true,
            Some(Err(ActionError::NotFound(_))) => false,
            Some(Err(error)) => return Some(Err(error)),
        };
        self.found = [
            has_element,
            self.function.is_none_or(|function| holds(scope, function)),
            self.quiet.is_none_or(|quiet| quiet_for >= Some(quiet)),
        ];
        (self.found == [true; 3]).then_some(Ok(()))
    }
}

/// Whether `function`, an expression or a function without parameters, is true.
fn holds(scope: &mut v8::PinScope<'_, '_>, function: &str) -> bool {
    let function = serde_json::Value::from(function);
    let script = format!(
        "((source) => {{
            try {{
                const value = (0, eval)('(' + source + ')');
                return Boolean(typeof value === 'function' ? value() : value);
            }} catch {{
                return Boolean((0, eval)(source));
            }}
        }})({function})"
    );
    v8::tc_scope!(let scope, scope);
    v8::String::new(scope, &script)
        .and_then(|source| v8::Script::compile(scope, source, None))
        .and_then(|script| script.run(scope))
        .is_some_and(|value| value.is_true())
}

impl Page {
    /// Go on with the page until `check` brings something in `frame`, or in the
    /// page itself if that is `None`. After `limit`, it is `None`.
    pub(crate) async fn wait_in<T>(
        &mut self,
        frame: Option<&ResolvedFrame>,
        limit: Duration,
        mut check: impl FnMut(&mut v8::PinScope<'_, '_>) -> Option<T>,
    ) -> Result<Option<T>, FrameError> {
        let gone = || FrameError::FrameNotFound("the frame is no longer attached".to_string());
        let _url_guard = DocUrlGuard::push(frame.map_or(&self.url, |frame| frame.url()));
        let (event_loop, frames) = self.event_loop_of(frame).ok_or_else(gone)?;
        let found = event_loop.wait_until(limit, |runtime| {
            let found = runtime
                .with_scope(|scope| with_same_origin_chain(scope, frames, |scope| check(scope)));
            match found {
                Some(found) => found.map(Ok),
                None => Some(Err(gone())),
            }
        });
        found.await.transpose()
    }

    /// Wait until `selector` matches an element, for `limit` at most.
    pub(crate) async fn wait_for_element(
        &mut self,
        frame: Option<&ResolvedFrame>,
        selector: &str,
        limit: Duration,
    ) -> Result<(), FrameError> {
        let found = self.wait_in(frame, limit, |scope| {
            match actions::query_selector(scope, selector) {
                Ok(_) => Some(Ok(())),
                Err(ActionError::NotFound(_)) => None,
                Err(error) => Some(Err(error)),
            }
        });
        match found.await? {
            Some(found) => Ok(found?),
            None => Err(FrameError::ElementNotFound(format!(
                "element not found for selector '{selector}' within {}ms",
                limit.as_millis()
            ))),
        }
    }

    /// Wait for what `options` ask for.
    pub(crate) async fn wait_for_conditions(
        &mut self,
        frame: Option<&ResolvedFrame>,
        options: &WaitForOptions,
    ) -> Result<WaitForResult, FrameError> {
        let started = Instant::now();
        let mut conditions = Conditions::of(options)?;
        let limit = validate_timeout_ms(options.timeout_ms)?;
        let limit = limit.unwrap_or(Duration::from_millis(DEFAULT_WAIT_FOR_TIMEOUT_MS));
        let met = self.wait_in(frame, limit, |scope| conditions.check(scope));
        match met.await? {
            Some(met) => met?,
            None => {
                return Err(FrameError::WaitTimeout(format!(
                    "wait_for timed out after {}ms: {}",
                    limit.as_millis(),
                    conditions.names(false).join(", ")
                )));
            }
        }
        Ok(WaitForResult {
            matched: true,
            elapsed_ms: started.elapsed().as_millis() as u64,
            reason: conditions.names(true).join(" + "),
        })
    }
}
